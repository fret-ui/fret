//! Editable story source sandbox. The mount owns layout, focus and chrome. The editor owns text geometry and edits.
use std::{borrow::Cow, ops::Range};

use super::{
    ClipboardService, DataStore, Entry, GalleryTheme, HostedSurface, SurfaceId, UiSurfaceRuntime,
    code_highlight, set_bool, set_str,
};
use fret_core::{
    DirtyFlags, InputEvent, InputResponse, KeyCode, KeyStroke, NavDirection, NodeId, PhysicalKey,
    PointerButton, ShortcutPlatform, UiTree, UiValue,
    input::{ControlKeys, PointerLease, PointerRoute},
    paint::{PaintOverlay, PaintOverlayContext},
    text::{BeforeInputKind, TextDirection, TextLayoutCache},
};
use fret_data::patch::MountDelta;
use fret_editor::{
    ActivePreedit, ChangeSet, EditorModifiers, EditorView, EditorViewConfig, FretGrammar,
    HistoryGroupKind, LineEnding, Rope, SearchQuery, SelectionRange, SelectionSet, TextEdit,
    WindowedA11yProjection,
};
use fret_host::{CustomImeSnapshot, a11y::Accessibility};
use fret_render::{DrawList, Rect};

pub(super) const QUERY: &str = "showcase.inspector.query";
pub(super) const MODIFIED: &str = "showcase.inspector.modified";
pub(super) const ERROR: &str = "showcase.inspector.error";
pub(super) const MAX_PASTE_BYTES: usize = 1024 * 1024;
const ALT_DRAG_SLOP_SQ: f32 = 16.0;
const CUSTOM_A11Y_RUN_TAG: u64 = 0xC000_0000_0000_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ClipboardRead {
    Ok(String),
    OverLimit {
        actual_bytes: usize,
        max_bytes: usize,
    },
    Error,
}

pub(super) trait ClipboardPort {
    fn read_text(&mut self, max_bytes: usize) -> ClipboardRead;
    fn set_text(&mut self, text: &str) -> bool;
}

impl ClipboardPort for ClipboardService {
    fn read_text(&mut self, max_bytes: usize) -> ClipboardRead {
        match ClipboardService::get_text(self) {
            Ok(text) if text.len() > max_bytes => ClipboardRead::OverLimit {
                actual_bytes: text.len(),
                max_bytes,
            },
            Ok(text) => ClipboardRead::Ok(text),
            Err(_) => ClipboardRead::Error,
        }
    }

    fn set_text(&mut self, text: &str) -> bool {
        ClipboardService::set_text(self, text).is_ok()
    }
}

#[cfg(test)]
#[derive(Debug, Default)]
pub(super) struct MockClipboard {
    pub(super) text: String,
    pub(super) fail_read: bool,
    pub(super) fail_write: bool,
}

#[cfg(test)]
impl ClipboardPort for MockClipboard {
    fn read_text(&mut self, max_bytes: usize) -> ClipboardRead {
        if self.fail_read {
            return ClipboardRead::Error;
        }
        if self.text.len() > max_bytes {
            return ClipboardRead::OverLimit {
                actual_bytes: self.text.len(),
                max_bytes,
            };
        }
        ClipboardRead::Ok(self.text.clone())
    }

    fn set_text(&mut self, text: &str) -> bool {
        if self.fail_write {
            return false;
        }
        self.text.clear();
        self.text.push_str(text);
        true
    }
}

enum KeyOutcome {
    Handled,
    AcceptText,
    Unhandled,
}

#[derive(Clone, Copy)]
struct AltClickPending {
    origin: [f32; 2],
    down_ns: u64,
    column_armed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ImeSyncKey {
    node: NodeId,
    doc_rev: u64,
    ime_epoch: u64,
    sel_anchor: usize,
    sel_head: usize,
    composing: bool,
    preedit_len: usize,
    scroll_x_bits: u64,
    scroll_y_bits: u64,
    bounds_bits: [u32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct A11yStamp {
    target_access_id: u64,
    doc_rev: u64,
    ime_epoch: u64,
    sel_anchor: usize,
    sel_head: usize,
    composing: bool,
    scroll_x_bits: u64,
    scroll_y_bits: u64,
    bounds_bits: [u32; 4],
    focused: bool,
}

struct PublishedRun {
    id: accesskit::NodeId,
    doc_line: usize,
    visual_line: usize,
    window_bytes: Range<usize>,
    character_lengths: Vec<u8>,
    node: accesskit::Node,
}

struct A11yState {
    surface_id: SurfaceId,
    next_seq: u32,
    target_access_id: Option<accesskit::NodeId>,
    base_node: Option<accesskit::Node>,
    last_stamp: Option<A11yStamp>,
    last_projection: Option<WindowedA11yProjection>,
    runs: Vec<PublishedRun>,
}

impl A11yState {
    fn new(surface_id: SurfaceId) -> Self {
        Self {
            surface_id,
            next_seq: 0,
            target_access_id: None,
            base_node: None,
            last_stamp: None,
            last_projection: None,
            runs: Vec::new(),
        }
    }

    fn reset_mount(&mut self) {
        self.target_access_id = None;
        self.base_node = None;
        self.last_stamp = None;
        self.last_projection = None;
        self.runs.clear();
    }

    fn next_run_id(&mut self) -> accesskit::NodeId {
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        let surface_bits = (self.surface_id.0 & 0x3FFF_FFFF) << 32;
        accesskit::NodeId(CUSTOM_A11Y_RUN_TAG | surface_bits | u64::from(self.next_seq))
    }
}

pub(super) struct Inspector {
    pub(super) node: NodeId,
    pub(super) surface: EditorView,
    canonical_source: String,
    canonical_matches_saved: bool,
    last_modified_rev: u64,
    last_modified_value: bool,
    capture: Option<PointerLease>,
    alt_click: Option<AltClickPending>,
    theme: GalleryTheme,
    query: String,
    no_matches_shown: bool,
    transient_error: Option<&'static str>,
    last_published_error: Option<&'static str>,
    last_tick: u64,
    position: Option<(usize, usize, usize, usize)>,
    modified: Option<bool>,
    focused_before_key: bool,
    tab_escape_armed: bool,
    ime_epoch: u64,
    last_ime_sync: Option<ImeSyncKey>,
    a11y: A11yState,
}

pub(super) fn sync_mount(
    surface_id: SurfaceId,
    active: Entry<'_, SurfaceId, Box<Inspector>>,
    parked: Entry<'_, SurfaceId, Box<Inspector>>,
    tree: &mut UiTree,
    delta: &MountDelta,
    source: &str,
    theme: GalleryTheme,
) -> bool {
    if let Some(&node) = delta
        .spawned
        .iter()
        .find(|&&node| tree.key(node) == Some("story_code_viewport"))
    {
        let mut editor = match parked {
            Entry::Occupied(saved) => {
                let mut saved = saved.remove();
                saved.reattach(tree, node, theme);
                saved.sync_canonical_source_detached(source);
                saved
            }
            Entry::Vacant(_) => Inspector::mount(surface_id, tree, node, source, theme),
        };
        editor.last_published_error = None;
        active.insert_entry(editor);
        false
    } else if let Entry::Occupied(slot) = active
        && delta.removed.contains(&slot.get().node)
    {
        let mut editor = slot.remove();
        editor.detach(tree);
        if editor.has_preserved_session() {
            parked.insert_entry(editor);
        }
        true
    } else {
        false
    }
}

fn editor_control_keys(claim_tab: bool) -> ControlKeys {
    let base = ControlKeys::SELF_ONLY
        | ControlKeys::HORIZONTAL
        | ControlKeys::VERTICAL
        | ControlKeys::EDGES
        | ControlKeys::PAGE
        | ControlKeys::SELECT_ALL
        | ControlKeys::ENTER
        | ControlKeys::SPACE
        | ControlKeys::BACKSPACE
        | ControlKeys::DELETE
        | ControlKeys::TYPEAHEAD;
    if claim_tab {
        base | ControlKeys::TAB
    } else {
        base
    }
}

fn normalize_lf(source: &str) -> Cow<'_, str> {
    if source.contains('\r') {
        Cow::Owned(source.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(source)
    }
}

fn rope_equals_str(rope: &Rope, expected: &str) -> bool {
    if rope.len_bytes() != expected.len() {
        return false;
    }
    let Ok(chunks) = rope.chunks_in(0..rope.len_bytes()) else {
        return false;
    };
    let expected_bytes = expected.as_bytes();
    let mut offset = 0usize;
    for chunk in chunks {
        let end = offset + chunk.len();
        if end > expected_bytes.len() || chunk.as_bytes() != &expected_bytes[offset..end] {
            return false;
        }
        offset = end;
    }
    offset == expected_bytes.len()
}

fn utf16_to_utf8(text: &str, units: usize) -> usize {
    let mut seen = 0usize;
    for (idx, ch) in text.char_indices() {
        if seen >= units {
            return idx;
        }
        seen += ch.len_utf16();
    }
    text.len()
}

fn matches_ascii_key(stroke: &KeyStroke, ascii: u8) -> bool {
    match &stroke.key {
        KeyCode::Character(text) if text.is_ascii() => {
            text.as_bytes().eq_ignore_ascii_case(&[ascii])
        }
        KeyCode::Character(_) | KeyCode::Unidentified => {
            stroke.physical_key.is_some() && stroke.physical_key == PhysicalKey::from_ascii(ascii)
        }
        _ => false,
    }
}

fn primary_shifted_letter(stroke: &KeyStroke, platform: ShortcutPlatform, letter: u8) -> bool {
    platform.is_primary(stroke.modifiers)
        && stroke.modifiers.shift
        && matches_ascii_key(stroke, letter)
}

fn is_printable_text_key(stroke: &KeyStroke, platform: ShortcutPlatform) -> bool {
    let mods = stroke.modifiers;
    if mods.ctrl || mods.meta || (mods.alt && platform != ShortcutPlatform::MacOs) {
        return false;
    }
    matches!(
        stroke.key,
        KeyCode::Character(_)
            | KeyCode::Space
            | KeyCode::Dead(_)
            | KeyCode::Numpad0
            | KeyCode::Numpad1
            | KeyCode::Numpad2
            | KeyCode::Numpad3
            | KeyCode::Numpad4
            | KeyCode::Numpad5
            | KeyCode::Numpad6
            | KeyCode::Numpad7
            | KeyCode::Numpad8
            | KeyCode::Numpad9
            | KeyCode::NumpadAdd
            | KeyCode::NumpadSubtract
            | KeyCode::NumpadMultiply
            | KeyCode::NumpadDivide
            | KeyCode::NumpadDecimal
    )
}

fn rect_bits(rect: Rect) -> [u32; 4] {
    [
        rect.x.to_bits(),
        rect.y.to_bits(),
        rect.width.to_bits(),
        rect.height.to_bits(),
    ]
}

fn run_text_position(run: &PublishedRun, window_byte: usize) -> accesskit::TextPosition {
    let clamped = window_byte.clamp(run.window_bytes.start, run.window_bytes.end);
    let mut byte = run.window_bytes.start;
    let mut character_index = 0usize;
    for &len in &run.character_lengths {
        let next = byte + usize::from(len);
        if next > clamped {
            break;
        }
        byte = next;
        character_index += 1;
    }
    accesskit::TextPosition {
        node: run.id,
        character_index,
    }
}

impl Inspector {
    fn mount(
        surface_id: SurfaceId,
        tree: &mut UiTree,
        node: NodeId,
        source: &str,
        theme: GalleryTheme,
    ) -> Box<Self> {
        tree.set_control_keys(node, editor_control_keys(true));
        let config = EditorViewConfig::default().with(|c| {
            c.font_family = "JetBrains Mono, monospace".into();
            c.word_wrap = true;
            // A steady caret keeps focused and unfocused idle frames parked with 0 B allocs.
            c.caret_blink_interval_ms = 0;
        });
        let canonical_source = normalize_lf(source).into_owned();
        let palette = code_highlight::editor_theme(theme, tree.style(node).unwrap().background);
        let surface =
            EditorView::with_grammar(&canonical_source, Box::new(FretGrammar), config, palette);
        let rev = surface.revision();
        Box::new(Self {
            node,
            surface,
            canonical_source,
            canonical_matches_saved: true,
            last_modified_rev: rev,
            last_modified_value: false,
            capture: None,
            alt_click: None,
            theme,
            last_tick: 0,
            query: String::new(),
            no_matches_shown: false,
            transient_error: None,
            last_published_error: None,
            position: None,
            modified: None,
            focused_before_key: false,
            tab_escape_armed: false,
            ime_epoch: 1,
            last_ime_sync: None,
            a11y: A11yState::new(surface_id),
        })
    }

    fn apply_control_keys(&self, tree: &mut UiTree) {
        tree.set_control_keys(self.node, editor_control_keys(!self.tab_escape_armed));
    }

    fn set_tab_escape(&mut self, tree: &mut UiTree, armed: bool) {
        if self.tab_escape_armed != armed {
            self.tab_escape_armed = armed;
            self.apply_control_keys(tree);
        }
    }

    pub(super) fn observe_pre_dispatch(&mut self, tree: &UiTree, event: &InputEvent) {
        if let InputEvent::KeyDown { .. } = event {
            let seat = event.explicit_seat().unwrap_or(fret_core::SeatId::PRIMARY);
            self.focused_before_key = tree.focused_for_seat(seat) == Some(self.node);
        }
    }

    pub(super) fn has_preserved_session(&mut self) -> bool {
        self.is_modified()
            || self
                .surface
                .try_document()
                .is_some_and(|d| d.history().can_undo())
            || self
                .surface
                .try_document()
                .is_some_and(|d| d.history().can_redo())
            || !self.query.is_empty()
    }

    pub(super) fn detach(&mut self, tree: &mut UiTree) {
        if let Some(lease) = self.capture.take() {
            lease.release(tree);
        }
        self.alt_click = None;
        self.surface.pointer_up();
        if self.surface.active_preedit().is_some() {
            let _ = self.surface.ime_set_preedit(None);
            self.ime_epoch = self.ime_epoch.wrapping_add(1);
        }
        self.surface.set_focused(false, tree.frame_monotonic_ns());
        self.tab_escape_armed = false;
        self.focused_before_key = false;
        self.last_ime_sync = None;
        self.a11y.reset_mount();
    }

    pub(super) fn reattach(&mut self, tree: &mut UiTree, node: NodeId, theme: GalleryTheme) {
        self.node = node;
        self.tab_escape_armed = false;
        self.focused_before_key = false;
        self.apply_control_keys(tree);
        let background = tree.style(node).unwrap().background;
        if self.theme != theme || self.surface.theme().background != background {
            self.surface
                .set_theme(code_highlight::editor_theme(theme, background));
            self.theme = theme;
        }
        self.position = None;
        self.modified = None;
        self.last_published_error = None;
        self.last_ime_sync = None;
        self.a11y.reset_mount();
        tree.mark_dirty(self.node, DirtyFlags::PAINT);
    }

    pub(super) fn current_source(&self) -> String {
        self.surface.rope().to_string()
    }

    pub(super) fn is_modified(&mut self) -> bool {
        if self.canonical_matches_saved {
            self.surface.status_snapshot().is_dirty
        } else {
            let rev = self.surface.revision();
            if rev != self.last_modified_rev {
                self.last_modified_value =
                    !rope_equals_str(self.surface.rope(), &self.canonical_source);
                self.last_modified_rev = rev;
            }
            self.last_modified_value
        }
    }

    pub(super) fn sync_canonical_source_detached(&mut self, source: &str) {
        let normalized = normalize_lf(source);
        if normalized.as_ref() == self.canonical_source {
            return;
        }
        let was_modified = self.is_modified();
        self.canonical_source.clear();
        self.canonical_source.push_str(&normalized);
        if !was_modified {
            let len = self.surface.rope().len_bytes();
            let edit = TextEdit::replace(0, len, &self.canonical_source);
            if let Ok(changes) = ChangeSet::from_edits(len, [edit]) {
                let _ = self.surface.apply_change_set(
                    &changes,
                    SelectionSet::caret(0),
                    0,
                    HistoryGroupKind::Isolated,
                );
                self.surface.mark_saved();
                self.surface.search_mut().set_active_match(None);
                self.canonical_matches_saved = true;
                self.last_modified_rev = self.surface.revision();
                self.last_modified_value = false;
            }
        } else {
            self.canonical_matches_saved = false;
            self.last_modified_rev = 0;
        }
    }

    pub(super) fn sync_canonical_source(
        &mut self,
        source: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        let normalized = normalize_lf(source);
        if normalized.as_ref() == self.canonical_source {
            return;
        }
        let was_modified = self.is_modified();
        self.canonical_source.clear();
        self.canonical_source.push_str(&normalized);
        if !was_modified {
            let len = self.surface.rope().len_bytes();
            let edit = TextEdit::replace(0, len, &self.canonical_source);
            if let Ok(changes) = ChangeSet::from_edits(len, [edit]) {
                let now_ms = tree.frame_monotonic_ns() / 1_000_000;
                let _ = self.surface.apply_change_set(
                    &changes,
                    SelectionSet::caret(0),
                    now_ms,
                    HistoryGroupKind::Isolated,
                );
                self.surface.mark_saved();
                self.surface.search_mut().set_active_match(None);
                self.canonical_matches_saved = true;
                self.last_modified_rev = self.surface.revision();
                self.last_modified_value = false;
                self.last_ime_sync = None;
                self.a11y.last_stamp = None;
                tree.mark_dirty(self.node, DirtyFlags::PAINT);
            }
        } else {
            self.canonical_matches_saved = false;
            self.last_modified_rev = 0;
        }
        self.publish_status(store);
    }

    pub(super) fn reset(&mut self, ui: &mut HostedSurface, text: &mut TextLayoutCache) -> bool {
        let modified = self.is_modified();
        if !modified
            && self.canonical_matches_saved
            && !self
                .surface
                .try_document()
                .is_some_and(|d| d.history().can_undo())
            && !self
                .surface
                .try_document()
                .is_some_and(|d| d.history().can_redo())
        {
            return false;
        }
        let config = self.surface.config().clone();
        let palette = *self.surface.theme();
        let bounds = self.surface.layout_regions().surface_bounds;
        let focused = self.surface.is_focused();
        let mut rebuilt = EditorView::with_grammar(
            &self.canonical_source,
            Box::new(FretGrammar),
            config,
            palette,
        );
        if !self.query.is_empty() {
            let _ = rebuilt.set_search_query(SearchQuery::regex(&self.query, Default::default()));
        }
        rebuilt.set_focused(focused, ui.tree.frame_monotonic_ns());
        rebuilt.set_bounds(bounds);
        rebuilt.prepare_frame(bounds, text);
        self.surface = rebuilt;
        self.canonical_matches_saved = true;
        self.last_modified_rev = self.surface.revision();
        self.last_modified_value = false;
        self.no_matches_shown = false;
        self.transient_error = None;
        self.set_tab_escape(&mut ui.tree, false);
        self.ime_epoch = self.ime_epoch.wrapping_add(1);
        self.last_ime_sync = None;
        self.a11y.last_stamp = None;
        self.a11y.last_projection = None;
        ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
        self.publish_status(&mut ui.store);
        self.sync_custom_ime(ui, text);
        true
    }

    pub(super) fn prepare(
        &mut self,
        runtime: &mut UiSurfaceRuntime<'_>,
        root: NodeId,
        theme: GalleryTheme,
    ) {
        let frame = &mut runtime.frame;
        let Some(bounds) = frame.tree.visual_bounds(self.node) else {
            return;
        };
        let scale = |name| {
            frame
                .store
                .surface_environment_path(frame.tree.id(), root, name)
                .and_then(|path| frame.store.get(path))
                .and_then(UiValue::as_f64)
                .unwrap_or(1.0) as f32
        };
        let text_scale = scale("$env.font-scale");
        let scale_factor = scale("$env.scale");
        let config = self.surface.config();
        if config.text_scale != text_scale || config.scale_factor != scale_factor {
            self.surface.set_config(config.clone().with(|c| {
                c.text_scale = text_scale;
                c.scale_factor = scale_factor;
            }));
            frame.tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        let background = frame.tree.style(self.node).unwrap().background;
        if self.theme != theme || self.surface.theme().background != background {
            self.surface
                .set_theme(code_highlight::editor_theme(theme, background));
            self.theme = theme;
            frame.tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        self.sync_focus(frame.tree, root);
        self.surface.set_bounds(bounds);
        if self.surface.background_pending() {
            if self
                .surface
                .advance_background_work(fret_editor::StepBudget::new(256, 65536, 65536))
            {
                frame.tree.request_anim_frame(self.node);
            }
            frame.tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        self.surface.prepare_frame(bounds, frame.text);
    }

    fn sync_focus(&mut self, tree: &mut UiTree, root: NodeId) {
        let focused =
            tree.window_has_focus(root) && tree.focused_seats().any(|(_, node)| node == self.node);
        if self.surface.is_focused() != focused {
            self.surface.set_focused(focused, tree.frame_monotonic_ns());
            if !focused {
                self.alt_click = None;
                self.set_tab_escape(tree, false);
                if self.surface.active_preedit().is_some() {
                    let _ = self.surface.ime_set_preedit(None);
                    self.ime_epoch = self.ime_epoch.wrapping_add(1);
                }
            }
            self.last_ime_sync = None;
            tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        if self
            .capture
            .is_some_and(|lease| !focused || !lease.has_capture(tree))
        {
            self.alt_click = None;
            self.surface.pointer_up();
            if let Some(lease) = self.capture.take() {
                lease.release(tree);
            }
        }
    }

    pub(super) fn sync_custom_ime(&mut self, ui: &mut HostedSurface, text: &mut TextLayoutCache) {
        if ui.take_custom_ime_discard() == Some(self.node) {
            if self.surface.active_preedit().is_some() {
                let _ = self.surface.ime_set_preedit(None);
                self.ime_epoch = self.ime_epoch.wrapping_add(1);
                ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
            }
            self.last_ime_sync = None;
        }
        let focused = ui.tree.window_has_focus(ui.root)
            && ui.tree.focused_seats().any(|(_, node)| node == self.node);
        if !focused {
            if self.last_ime_sync.is_some()
                || ui
                    .custom_ime()
                    .is_some_and(|snapshot| snapshot.node() == self.node)
            {
                ui.set_custom_ime(None);
                self.last_ime_sync = None;
            }
            return;
        }
        let primary = self.surface.selection().primary();
        let (scroll_x, scroll_y) = self.surface.scroll_offset();
        let preedit = self.surface.active_preedit();
        let bounds = self.surface.layout_regions().surface_bounds;
        let key = ImeSyncKey {
            node: self.node,
            doc_rev: self.surface.revision(),
            ime_epoch: self.ime_epoch,
            sel_anchor: primary.anchor,
            sel_head: primary.head,
            composing: preedit.is_some(),
            preedit_len: preedit.map_or(0, |p| p.text.len()),
            scroll_x_bits: scroll_x.to_bits(),
            scroll_y_bits: scroll_y.to_bits(),
            bounds_bits: rect_bits(bounds),
        };
        if self.last_ime_sync == Some(key) {
            return;
        }
        let proj = self.surface.project_windowed_ime(text);
        let (surr_text, sel_start, sel_end) = proj.surrounding_text(256, 256);
        let (anchor, cursor) = if primary.anchor > primary.head {
            (sel_end, sel_start)
        } else {
            (sel_start, sel_end)
        };
        let code_rect = self.surface.layout_regions().code_rect;
        let active_rect = proj.composition_rect().unwrap_or_else(|| proj.caret_rect());
        let clipped = active_rect.y + active_rect.height < code_rect.y
            || active_rect.y > code_rect.y + code_rect.height;
        let snapshot = CustomImeSnapshot::new(
            self.node,
            proj.doc_revision(),
            self.ime_epoch,
            proj.caret_rect(),
        )
        .with_composition(
            self.surface.active_preedit().is_some(),
            proj.composition_rect(),
        )
        .with_clipped(clipped)
        .with_surrounding(surr_text, anchor, cursor);
        ui.set_custom_ime(Some(snapshot));
        self.last_ime_sync = Some(key);
    }

    fn current_a11y_stamp(&self, target_access_id: accesskit::NodeId) -> A11yStamp {
        let primary = self.surface.selection().primary();
        let (scroll_x, scroll_y) = self.surface.scroll_offset();
        let bounds = self.surface.layout_regions().surface_bounds;
        A11yStamp {
            target_access_id: target_access_id.0,
            doc_rev: self.surface.revision(),
            ime_epoch: self.ime_epoch,
            sel_anchor: primary.anchor,
            sel_head: primary.head,
            composing: self.surface.active_preedit().is_some(),
            scroll_x_bits: scroll_x.to_bits(),
            scroll_y_bits: scroll_y.to_bits(),
            bounds_bits: rect_bits(bounds),
            focused: self.surface.is_focused(),
        }
    }

    pub(super) fn needs_a11y_update(
        &self,
        target_access_id: accesskit::NodeId,
        emitted_base: Option<&accesskit::Node>,
    ) -> bool {
        if emitted_base.is_some() {
            return true;
        }
        let stamp = self.current_a11y_stamp(target_access_id);
        self.a11y.last_stamp != Some(stamp)
    }

    pub(super) fn build_a11y_update(
        &mut self,
        ui: &HostedSurface,
        text: &mut TextLayoutCache,
        target_access_id: accesskit::NodeId,
        emitted_base: Option<&accesskit::Node>,
        focus: accesskit::NodeId,
    ) -> accesskit::TreeUpdate {
        if let Some(base) = emitted_base {
            self.a11y.base_node = Some(base.clone());
        }
        let target_changed = self.a11y.target_access_id != Some(target_access_id);
        let proj = self.surface.project_windowed_a11y(text);
        let node_bounds = ui
            .tree
            .visual_bounds(self.node)
            .unwrap_or_else(|| self.surface.layout_regions().surface_bounds);
        let origin_x = node_bounds.x;
        let origin_y = node_bounds.y;
        let win_text = proj.ime().window_text();

        let previous_runs = std::mem::take(&mut self.a11y.runs);
        let mut prior = previous_runs.into_iter().peekable();
        let mut new_runs: Vec<PublishedRun> = Vec::with_capacity(proj.runs().len());
        let mut nodes: Vec<(accesskit::NodeId, accesskit::Node)> =
            Vec::with_capacity(proj.runs().len() + 1);
        let mut last: Option<(PublishedRun, Option<accesskit::Node>)> = None;

        for run in proj.runs() {
            let run_text = win_text.get(run.window_bytes.clone()).unwrap_or_default();
            while prior
                .next_if(|old| (old.doc_line, old.visual_line) < (run.doc_line, run.visual_line))
                .is_some()
            {}
            let old = prior.next_if(|old| {
                !target_changed
                    && old.doc_line == run.doc_line
                    && old.visual_line == run.visual_line
                    && old.node.value() == Some(run_text)
                    && old.character_lengths == run.character_lengths
            });
            let id = old
                .as_ref()
                .map_or_else(|| self.a11y.next_run_id(), |old| old.id);
            let mut node = accesskit::Node::new(accesskit::Role::TextRun);
            node.set_value(run_text);
            let lx = f64::from(run.bounds.x - origin_x);
            let ly = f64::from(run.bounds.y - origin_y);
            let lw = f64::from(run.bounds.width.max(0.0));
            let lh = f64::from(run.bounds.height.max(0.0));
            node.set_bounds(accesskit::Rect::new(lx, ly, lx + lw, ly + lh));
            node.set_text_direction(match run.direction {
                TextDirection::Rtl => accesskit::TextDirection::RightToLeft,
                _ => accesskit::TextDirection::LeftToRight,
            });
            node.set_character_lengths(run.character_lengths.clone());
            node.set_character_positions(run.character_positions.clone());
            node.set_character_widths(run.character_widths.clone());
            node.set_word_starts(run.word_starts.clone());

            if let Some((mut prev, prev_old)) = last.take() {
                if prev.doc_line == run.doc_line && prev.visual_line == run.visual_line {
                    prev.node.set_next_on_line(id);
                    node.set_previous_on_line(prev.id);
                }
                if target_changed || prev_old.as_ref() != Some(&prev.node) {
                    nodes.push((prev.id, prev.node.clone()));
                }
                new_runs.push(prev);
            }
            last = Some((
                PublishedRun {
                    id,
                    doc_line: run.doc_line,
                    visual_line: run.visual_line,
                    window_bytes: run.window_bytes.clone(),
                    character_lengths: run.character_lengths.clone(),
                    node,
                },
                old.map(|old| old.node),
            ));
        }
        if let Some((run, old_node)) = last {
            if target_changed || old_node.as_ref() != Some(&run.node) {
                nodes.push((run.id, run.node.clone()));
            }
            new_runs.push(run);
        }

        let mut parent = self.a11y.base_node.clone().unwrap_or_else(|| {
            let mut fallback = accesskit::Node::new(accesskit::Role::MultilineTextInput);
            fallback.set_label("Editable story source sandbox");
            fallback
        });
        parent.set_role(accesskit::Role::MultilineTextInput);
        parent.add_action(accesskit::Action::Focus);
        parent.add_action(accesskit::Action::SetTextSelection);
        parent.add_action(accesskit::Action::ReplaceSelectedText);
        parent.add_action(accesskit::Action::SetValue);
        parent.set_children(new_runs.iter().map(|run| run.id).collect::<Vec<_>>());
        if let (Some(anchor_idx), Some(focus_idx), Some(anchor_byte), Some(focus_byte)) = (
            proj.anchor_run_index(),
            proj.focus_run_index(),
            proj.ime().selection_anchor_window_byte(),
            proj.ime().selection_focus_window_byte(),
        ) && let (Some(anchor_run), Some(focus_run)) =
            (new_runs.get(anchor_idx), new_runs.get(focus_idx))
        {
            parent.set_text_selection(accesskit::TextSelection {
                anchor: run_text_position(anchor_run, anchor_byte),
                focus: run_text_position(focus_run, focus_byte),
            });
        } else {
            parent.clear_text_selection();
        }
        nodes.push((target_access_id, parent));

        self.a11y.target_access_id = Some(target_access_id);
        self.a11y.last_stamp = Some(self.current_a11y_stamp(target_access_id));
        self.a11y.last_projection = Some(proj);
        self.a11y.runs = new_runs;

        accesskit::TreeUpdate {
            nodes,
            tree: None,
            tree_id: ui.accessibility_tree_id(),
            focus,
        }
    }

    fn resolve_a11y_position(&self, pos: accesskit::TextPosition) -> Option<usize> {
        let proj = self.a11y.last_projection.as_ref()?;
        let run = self.a11y.runs.iter().find(|run| run.id == pos.node)?;
        let slice = run.character_lengths.get(..pos.character_index)?;
        let delta: usize = slice.iter().map(|&len| usize::from(len)).sum();
        let window_byte = run.window_bytes.start.checked_add(delta)?;
        let rope_byte = proj.ime().window_byte_to_rope_byte(window_byte)?;
        Some(rope_byte.min(self.surface.rope().len_bytes()))
    }

    pub(super) fn handle_a11y_action(
        &mut self,
        ui: &mut HostedSurface,
        bridge: &Accessibility,
        request: &accesskit::ActionRequest,
    ) -> bool {
        if request.target_tree != ui.accessibility_tree_id() {
            return false;
        }
        let target_id = bridge
            .published_id(self.node)
            .or(self.a11y.target_access_id);
        let targets_editor = target_id == Some(request.target_node)
            || self
                .a11y
                .runs
                .iter()
                .any(|run| run.id == request.target_node);
        if !targets_editor {
            return false;
        }
        let now_ms = ui.tree.frame_monotonic_ns() / 1_000_000;
        match request.action {
            accesskit::Action::Focus => {
                let _ = ui.tree.set_focus_in(ui.root, self.node);
                self.set_tab_escape(&mut ui.tree, false);
                self.sync_focus(&mut ui.tree, ui.root);
                ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
                true
            }
            accesskit::Action::SetTextSelection => {
                let Some(accesskit::ActionData::SetTextSelection(sel)) = request.data.as_ref()
                else {
                    return false;
                };
                let (Some(anchor), Some(focus)) = (
                    self.resolve_a11y_position(sel.anchor),
                    self.resolve_a11y_position(sel.focus),
                ) else {
                    return false;
                };
                self.select(anchor, focus);
                self.last_ime_sync = None;
                ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
                self.publish_status(&mut ui.store);
                true
            }
            accesskit::Action::ReplaceSelectedText => {
                let Some(accesskit::ActionData::Value(val)) = request.data.as_ref() else {
                    return false;
                };
                let normalized = normalize_lf(val);
                if normalized.len() > MAX_PASTE_BYTES {
                    self.transient_error = Some("Paste rejected: text exceeds 1 MiB limit");
                    self.publish_status(&mut ui.store);
                    return true;
                }
                if self.surface.active_preedit().is_some() {
                    let _ = self.surface.ime_set_preedit(None);
                    self.ime_epoch = self.ime_epoch.wrapping_add(1);
                }
                if self
                    .surface
                    .insert_text(&normalized, BeforeInputKind::InsertReplacement, now_ms)
                    .unwrap_or(false)
                {
                    self.transient_error = None;
                    self.surface.search_mut().set_active_match(None);
                    self.last_ime_sync = None;
                    ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
                    self.publish_status(&mut ui.store);
                }
                true
            }
            accesskit::Action::SetValue => {
                let Some(accesskit::ActionData::Value(val)) = request.data.as_ref() else {
                    return false;
                };
                let normalized = normalize_lf(val);
                if normalized.len() > MAX_PASTE_BYTES {
                    self.transient_error = Some("SetValue rejected: text exceeds 1 MiB limit");
                    self.publish_status(&mut ui.store);
                    return true;
                }
                if self.surface.active_preedit().is_some() {
                    let _ = self.surface.ime_set_preedit(None);
                    self.ime_epoch = self.ime_epoch.wrapping_add(1);
                }
                let len = self.surface.rope().len_bytes();
                if let Ok(changes) =
                    ChangeSet::from_edits(len, [TextEdit::replace(0, len, &normalized)])
                    && self
                        .surface
                        .apply_change_set(
                            &changes,
                            SelectionSet::caret(normalized.len()),
                            now_ms,
                            HistoryGroupKind::Isolated,
                        )
                        .is_ok()
                {
                    self.transient_error = None;
                    self.surface.search_mut().set_active_match(None);
                    self.last_ime_sync = None;
                    ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
                    self.publish_status(&mut ui.store);
                }
                true
            }
            _ => false,
        }
    }

    // Tick only held edge drags. An ordinary caret or stationary selection needs no timer.
    pub(super) fn tick_drag(&mut self, runtime: &mut UiSurfaceRuntime<'_>, root: NodeId) {
        if self.capture.is_none() {
            return;
        }
        let frame = &mut runtime.frame;
        self.sync_focus(frame.tree, root);
        let now = frame.tree.frame_monotonic_ns();
        if self.capture.is_some()
            && self.surface.wake_demand(now) == fret_core::WakeDemand::ContinuousFrame
        {
            let elapsed = now.saturating_sub(self.last_tick) as f32 * 1e-6;
            if self
                .surface
                .tick_drag_edge_scroll(elapsed.min(50.0), frame.text)
                .needs_repaint
            {
                frame.tree.request_anim_frame(self.node);
                frame.tree.mark_dirty(self.node, DirtyFlags::PAINT);
            }
        }
        self.last_tick = now;
    }

    pub(super) fn publish(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        self.sync_query(tree, store);
        self.publish_status(store);
    }

    fn active_error_text(&self) -> &'static str {
        if let Some(msg) = self.transient_error {
            msg
        } else if self.surface.search().regex_error().is_some() {
            "Invalid regular expression"
        } else if self.no_matches_shown {
            "No matches"
        } else {
            ""
        }
    }

    fn publish_status(&mut self, store: &mut DataStore) {
        let (line, column, selected_chars, selection_count, eol, encoding, language_id) = {
            let status = self.surface.status_snapshot();
            (
                status.line,
                status.column,
                status.selected_chars,
                status.selection_count,
                status.eol,
                status.encoding,
                status.language_id,
            )
        };
        if self.position.is_none() {
            let eol_label = match eol {
                LineEnding::CrLf => "CRLF",
                LineEnding::Cr => "CR",
                _ => "LF",
            };
            let format = format!("{encoding}   {eol_label}   @{language_id}(1)");
            set_str(store, "showcase.inspector.format", &format);
        }
        let next = (line, column, selected_chars, selection_count);
        if self.position != Some(next) {
            use std::fmt::Write;
            self.position = Some(next);
            let mut label = format!("Ln {line}, Col {column}");
            match (selection_count > 1, selected_chars > 0) {
                (true, true) => {
                    let _ = write!(
                        label,
                        " ({selection_count} cursors, {selected_chars} selected)"
                    );
                }
                (true, false) => {
                    let _ = write!(label, " ({selection_count} cursors)");
                }
                (false, true) => {
                    let _ = write!(label, " ({selected_chars} selected)");
                }
                (false, false) => {}
            }
            set_str(store, "showcase.inspector.position", &label);
        }
        let is_modified = self.is_modified();
        if self.modified != Some(is_modified) {
            self.modified = Some(is_modified);
            set_bool(store, MODIFIED, is_modified);
        }
        if self.no_matches_shown
            && self.surface.search().is_active()
            && !self.surface.search().window_matches().is_empty()
        {
            self.no_matches_shown = false;
        }
        let error_text = self.active_error_text();
        if self.last_published_error != Some(error_text) {
            self.last_published_error = Some(error_text);
            set_str(store, ERROR, error_text);
        }
    }

    fn sync_query(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        let pattern = store
            .find_path(QUERY)
            .and_then(|path| store.get(path))
            .and_then(UiValue::as_str)
            .unwrap_or_default();
        if pattern == self.query {
            return;
        }
        pattern.clone_into(&mut self.query);
        let query = SearchQuery::regex(pattern, Default::default());
        let _ = self.surface.set_search_query(query);
        self.no_matches_shown = false;
        self.transient_error = None;
        self.last_published_error = None;
        tree.mark_dirty(self.node, DirtyFlags::PAINT);
    }

    pub(super) fn find(
        &mut self,
        ui: &mut HostedSurface,
        forward: bool,
        text: &mut TextLayoutCache,
    ) {
        self.sync_query(&mut ui.tree, &mut ui.store);
        if !self.surface.search().is_active() {
            return;
        }
        let found = if forward {
            self.surface.find_next_match(text)
        } else {
            self.surface.find_prev_match(text)
        };
        self.transient_error = None;
        self.no_matches_shown = !found;
        self.publish_status(&mut ui.store);
        self.sync_custom_ime(ui, text);
        ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
    }

    pub(super) fn input(
        &mut self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
        clipboard: &mut impl ClipboardPort,
        text: &mut TextLayoutCache,
    ) {
        let route = PointerRoute::from_response(ui.root, event, response);
        if let Some(lease) = self.capture
            && lease.matches_cancel(route)
            && !lease.is_stale_termination(&ui.tree, route)
        {
            lease.release(&mut ui.tree);
            self.capture = None;
            self.alt_click = None;
            self.surface.pointer_up();
            ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        let captured = self.capture.is_some_and(|lease| {
            lease.matches_input(route) && !lease.is_stale_termination(&ui.tree, route)
        });
        let target = route.target() == Some(self.node) && !route.is_cleanup_only();
        let focused = ui.tree.focused_for_seat(response.seat) == Some(self.node);
        let repaint = match *event {
            InputEvent::PointerDown {
                id,
                point,
                button: PointerButton::Primary,
            } if target && self.capture.is_none() => {
                let Some(mut lease) = PointerLease::new_pointer_with_button(
                    &ui.tree,
                    route,
                    self.node,
                    PointerButton::Primary,
                ) else {
                    return;
                };
                let count = ui
                    .tree
                    .pointer_press_count_for_device(route.device(), id)
                    .unwrap_or(1);
                let mods = ui
                    .tree
                    .pointer_press_modifiers_for_device(route.device(), id)
                    .unwrap_or_default();
                // Keep the implicit press so Core can finish and count double/triple clicks.
                if !lease.claim_press(&mut ui.tree) {
                    return;
                }
                self.capture = Some(lease);
                self.alt_click = None;
                self.set_tab_escape(&mut ui.tree, false);
                let now_ns = ui.tree.frame_monotonic_ns();
                self.last_tick = now_ns;
                let _ = ui.tree.set_focus_for_seat(ui.root, route.seat(), self.node);
                let is_primary = ui.tree.shortcut_platform().is_primary(mods);
                let alt_multi_cursor = mods.alt && !mods.shift && !is_primary && count == 1;
                if alt_multi_cursor {
                    // Toggle cursor on down without arming column drag until pointer moves past drag slop.
                    let prior = self.surface.selection().clone();
                    let outcome = self.surface.pointer_down(
                        point,
                        1,
                        EditorModifiers::new(false, false, false),
                        now_ns,
                        text,
                    );
                    self.surface.pointer_up();
                    if outcome.selection_changed
                        && self.surface.selection().is_single()
                        && self.surface.selection().primary().is_collapsed()
                    {
                        let hit = self.surface.selection().primary();
                        let toggled =
                            prior.toggle_cursor_at(self.surface.rope(), hit.head, hit.goal_x);
                        self.set_selection(toggled);
                    }
                    self.alt_click = Some(AltClickPending {
                        origin: point,
                        down_ns: now_ns,
                        column_armed: false,
                    });
                    outcome.needs_repaint
                } else {
                    let modifiers = if mods.alt && mods.shift && !is_primary {
                        EditorModifiers::new(false, false, true)
                    } else {
                        EditorModifiers::new(mods.shift, is_primary, mods.alt)
                    };
                    self.surface
                        .pointer_down(point, count, modifiers, now_ns, text)
                        .needs_repaint
                }
            }
            InputEvent::PointerMove { point, .. } if captured && !route.is_cleanup_only() => {
                if let Some(mut alt) = self.alt_click {
                    if !alt.column_armed {
                        let dx = point[0] - alt.origin[0];
                        let dy = point[1] - alt.origin[1];
                        if dx * dx + dy * dy < ALT_DRAG_SLOP_SQ {
                            false
                        } else {
                            alt.column_armed = true;
                            self.alt_click = Some(alt);
                            let _ = self.surface.pointer_down(
                                alt.origin,
                                1,
                                EditorModifiers::new(false, false, true),
                                alt.down_ns,
                                text,
                            );
                            self.surface.pointer_move(point, text).needs_repaint
                        }
                    } else {
                        self.surface.pointer_move(point, text).needs_repaint
                    }
                } else {
                    self.surface.pointer_move(point, text).needs_repaint
                }
            }
            InputEvent::PointerMove { point, .. }
                if self.capture.is_none() && !route.is_cleanup_only() =>
            {
                if self.surface.pointer_move(point, text).needs_repaint {
                    ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
                }
                return;
            }
            InputEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } if captured => {
                self.capture = None;
                self.alt_click = None;
                self.surface.pointer_up();
                true
            }
            InputEvent::Wheel { delta, .. } | InputEvent::TrackpadScroll { delta, .. }
                if target =>
            {
                self.surface
                    .scroll_by(f64::from(delta[0]), f64::from(delta[1]));
                true
            }
            InputEvent::KeyDown { ref stroke, .. } if focused && !route.is_cleanup_only() => {
                let was_focused = std::mem::take(&mut self.focused_before_key);
                if !was_focused {
                    // Focus arrived during this KeyDown (e.g. Tab traversal entering the editor).
                    self.sync_focus(&mut ui.tree, ui.root);
                    self.sync_custom_ime(ui, text);
                    return;
                }
                if stroke.key == KeyCode::Tab && self.tab_escape_armed {
                    // Escape armed Tab exit, and UiTree stayed on this boundary node (e.g. last
                    // focusable control on a non-trapped surface); wrap cleanly out of the editor.
                    let order = ui.tree.sequential_focus_order(ui.root, response.seat);
                    let target = if stroke.modifiers.shift {
                        order.last()
                    } else {
                        order.first()
                    }
                    .copied()
                    .filter(|&node| node != self.node);
                    if let Some(target) = target {
                        let _ = ui
                            .tree
                            .navigate_focus_for_seat(ui.root, response.seat, target);
                    } else {
                        ui.tree.clear_focus_for_seat(response.seat);
                    }
                    self.set_tab_escape(&mut ui.tree, false);
                    self.sync_focus(&mut ui.tree, ui.root);
                    self.sync_custom_ime(ui, text);
                    response.consumed = true;
                    return;
                }
                if self.surface.active_preedit().is_some() {
                    if stroke.key == KeyCode::Escape {
                        let _ = self.surface.ime_set_preedit(None);
                        self.ime_epoch = self.ime_epoch.wrapping_add(1);
                        self.last_ime_sync = None;
                        true
                    } else {
                        // Suppress Rope mutations and text acceptance while OS IME owns composition.
                        response.consumed = true;
                        return;
                    }
                } else {
                    match self.key(&mut ui.tree, stroke, clipboard, text) {
                        KeyOutcome::Handled => true,
                        KeyOutcome::AcceptText => {
                            self.set_tab_escape(&mut ui.tree, false);
                            response.accepts_text = true;
                            response.consumed = true;
                            return;
                        }
                        KeyOutcome::Unhandled => return,
                    }
                }
            }
            InputEvent::TextCommit(ref committed) if focused && !route.is_cleanup_only() => {
                let now_ms = ui.tree.frame_monotonic_ns() / 1_000_000;
                self.set_tab_escape(&mut ui.tree, false);
                let had_preedit = self.surface.active_preedit().is_some();
                let changed = if had_preedit {
                    self.ime_epoch = self.ime_epoch.wrapping_add(1);
                    self.last_ime_sync = None;
                    self.surface.ime_commit(committed, now_ms).unwrap_or(false)
                } else if !committed.is_empty() {
                    let normalized = normalize_lf(committed);
                    self.surface
                        .insert_text(&normalized, BeforeInputKind::InsertText, now_ms)
                        .unwrap_or(false)
                } else {
                    false
                };
                if changed {
                    self.transient_error = None;
                    self.surface.search_mut().set_active_match(None);
                    self.surface.ensure_primary_caret_visible(text);
                }
                changed || had_preedit
            }
            InputEvent::ImePreedit {
                text: ref preedit_text,
                selection_utf16,
            } if ui.tree.window_has_focus(ui.root) && focused => {
                self.set_tab_escape(&mut ui.tree, false);
                if preedit_text.is_empty() {
                    if self.surface.active_preedit().is_some() {
                        let _ = self.surface.ime_set_preedit(None);
                        self.ime_epoch = self.ime_epoch.wrapping_add(1);
                    }
                } else {
                    let anchor = self.surface.selection().primary().from();
                    let cursor = match selection_utf16 {
                        Some(range) => {
                            let s = utf16_to_utf8(preedit_text, range.start);
                            let e = utf16_to_utf8(preedit_text, range.end).max(s);
                            s..e
                        }
                        None => preedit_text.len()..preedit_text.len(),
                    };
                    if self
                        .surface
                        .ime_set_preedit(Some(ActivePreedit::new(
                            anchor,
                            preedit_text.as_str(),
                            cursor,
                        )))
                        .is_err()
                    {
                        return;
                    }
                }
                self.last_ime_sync = None;
                true
            }
            _ => {
                self.sync_focus(&mut ui.tree, ui.root);
                self.sync_custom_ime(ui, text);
                return;
            }
        };
        response.consumed = true;
        if repaint {
            ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
            self.publish_status(&mut ui.store);
        }
        self.sync_focus(&mut ui.tree, ui.root);
        self.sync_custom_ime(ui, text);
    }

    fn selected_text(&self) -> String {
        let mut selected = String::new();
        for range in self
            .surface
            .selection()
            .iter()
            .filter(|r| !r.is_collapsed())
        {
            if !selected.is_empty() {
                selected.push('\n');
            }
            if let Ok(chunks) = self.surface.rope().chunks_in(range.from()..range.to()) {
                selected.extend(chunks);
            }
        }
        selected
    }

    fn key(
        &mut self,
        tree: &mut UiTree,
        stroke: &KeyStroke,
        clipboard: &mut impl ClipboardPort,
        text: &mut TextLayoutCache,
    ) -> KeyOutcome {
        use NavDirection::{Down, Left, Right, Up};
        let platform = tree.shortcut_platform();
        let extend = stroke.modifiers.shift;
        let now_ms = tree.frame_monotonic_ns() / 1_000_000;
        let tab_width = self.surface.config().tab_width.clamp(1, 16);

        if stroke.primary_letter_for(platform, b'c') {
            let selected = self.selected_text();
            if !selected.is_empty() {
                if clipboard.set_text(&selected) {
                    self.transient_error = None;
                } else {
                    self.transient_error = Some("Clipboard unavailable: copy failed");
                }
            }
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'x') {
            let selected = self.selected_text();
            if !selected.is_empty() {
                if !clipboard.set_text(&selected) {
                    self.transient_error = Some("Clipboard unavailable: cut cancelled");
                    return KeyOutcome::Handled;
                }
                self.set_tab_escape(tree, false);
                if self
                    .surface
                    .insert_text("", BeforeInputKind::DeleteByCut, now_ms)
                    .unwrap_or(false)
                {
                    self.transient_error = None;
                    self.surface.search_mut().set_active_match(None);
                    self.surface.ensure_primary_caret_visible(text);
                }
            }
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'v') {
            match clipboard.read_text(MAX_PASTE_BYTES) {
                ClipboardRead::Ok(raw) if !raw.is_empty() => {
                    self.set_tab_escape(tree, false);
                    let pasted = normalize_lf(&raw);
                    match self.surface.paste(&pasted, now_ms) {
                        Ok(true) => {
                            self.transient_error = None;
                            self.surface.search_mut().set_active_match(None);
                            self.surface.ensure_primary_caret_visible(text);
                        }
                        Ok(false) => {
                            self.transient_error =
                                Some("Paste rejected: expanded size exceeds editor limit");
                        }
                        Err(_) => {
                            self.transient_error = Some("Paste failed");
                        }
                    }
                }
                ClipboardRead::Ok(_) => {}
                ClipboardRead::OverLimit { .. } => {
                    self.transient_error = Some("Paste rejected: clipboard exceeds 1 MiB limit");
                }
                ClipboardRead::Error => {
                    self.transient_error = Some("Clipboard unavailable: paste failed");
                }
            }
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'z') {
            self.set_tab_escape(tree, false);
            if self.surface.undo().unwrap_or(false) {
                self.transient_error = None;
                self.surface.search_mut().set_active_match(None);
                self.surface.ensure_primary_caret_visible(text);
            }
            return KeyOutcome::Handled;
        }
        if primary_shifted_letter(stroke, platform, b'z')
            || stroke.primary_letter_for(platform, b'y')
        {
            self.set_tab_escape(tree, false);
            if self.surface.redo().unwrap_or(false) {
                self.transient_error = None;
                self.surface.search_mut().set_active_match(None);
                self.surface.ensure_primary_caret_visible(text);
            }
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'a') {
            self.set_tab_escape(tree, false);
            self.select(0, self.surface.rope().len_bytes());
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'd') {
            self.set_tab_escape(tree, false);
            self.surface.select_next_occurrence();
            self.surface.ensure_primary_caret_visible(text);
            return KeyOutcome::Handled;
        }
        if primary_shifted_letter(stroke, platform, b'l') {
            self.set_tab_escape(tree, false);
            self.surface.select_all_occurrences();
            self.surface.ensure_primary_caret_visible(text);
            return KeyOutcome::Handled;
        }
        if platform.is_primary(stroke.modifiers)
            && !stroke.modifiers.shift
            && matches_ascii_key(stroke, b'/')
        {
            self.set_tab_escape(tree, false);
            if self.surface.toggle_line_comment(now_ms).unwrap_or(false) {
                self.transient_error = None;
                self.surface.search_mut().set_active_match(None);
                self.surface.ensure_primary_caret_visible(text);
            }
            return KeyOutcome::Handled;
        }
        if is_printable_text_key(stroke, platform) {
            return KeyOutcome::AcceptText;
        }
        if stroke.modifiers.shortcut() {
            return KeyOutcome::Unhandled;
        }

        match stroke.key {
            KeyCode::Backspace => {
                self.set_tab_escape(tree, false);
                if self.surface.backspace(now_ms).unwrap_or(false) {
                    self.transient_error = None;
                    self.surface.search_mut().set_active_match(None);
                }
            }
            KeyCode::Delete => {
                self.set_tab_escape(tree, false);
                if self.surface.delete_forward(now_ms).unwrap_or(false) {
                    self.transient_error = None;
                    self.surface.search_mut().set_active_match(None);
                }
            }
            KeyCode::Enter | KeyCode::NumpadEnter => {
                self.set_tab_escape(tree, false);
                let indent_unit = " ".repeat(tab_width);
                if self
                    .surface
                    .smart_newline(&indent_unit, now_ms)
                    .unwrap_or(false)
                {
                    self.transient_error = None;
                    self.surface.search_mut().set_active_match(None);
                }
            }
            KeyCode::Tab => {
                if self.tab_escape_armed || tree.input_control_key() != Some(self.node) {
                    return KeyOutcome::Unhandled;
                }
                if stroke.modifiers.shift {
                    if let Ok(edit) = self
                        .surface
                        .selection()
                        .build_outdent(self.surface.rope(), tab_width)
                    {
                        let (changes, selection) = edit.into_parts();
                        if !changes.is_empty()
                            && self
                                .surface
                                .apply_change_set(
                                    &changes,
                                    selection,
                                    now_ms,
                                    HistoryGroupKind::Isolated,
                                )
                                .is_ok()
                        {
                            self.transient_error = None;
                            self.surface.search_mut().set_active_match(None);
                        }
                    }
                } else {
                    let indent_unit = " ".repeat(tab_width);
                    let has_selection = self.surface.selection().iter().any(|r| !r.is_collapsed());
                    let edited = if has_selection {
                        self.surface
                            .selection()
                            .build_indent(self.surface.rope(), &indent_unit)
                            .ok()
                            .is_some_and(|edit| {
                                let (changes, selection) = edit.into_parts();
                                !changes.is_empty()
                                    && self
                                        .surface
                                        .apply_change_set(
                                            &changes,
                                            selection,
                                            now_ms,
                                            HistoryGroupKind::Isolated,
                                        )
                                        .is_ok()
                            })
                    } else {
                        self.surface
                            .insert_text(&indent_unit, BeforeInputKind::InsertText, now_ms)
                            .unwrap_or(false)
                    };
                    if edited {
                        self.transient_error = None;
                        self.surface.search_mut().set_active_match(None);
                    }
                }
            }
            KeyCode::Escape => {
                if self.surface.active_preedit().is_some() {
                    let _ = self.surface.ime_set_preedit(None);
                    self.ime_epoch = self.ime_epoch.wrapping_add(1);
                    self.last_ime_sync = None;
                } else if self.surface.selection().len() > 1 {
                    self.surface.collapse_to_primary();
                } else if !self.surface.selection().primary().is_collapsed() {
                    let head = self.surface.selection().primary().head;
                    self.select(head, head);
                } else {
                    // Release Tab capture so the next Tab / Shift+Tab traverses focus out cleanly.
                    self.set_tab_escape(tree, true);
                }
            }
            KeyCode::Arrow(Left | Right) => {
                self.set_tab_escape(tree, false);
                self.surface
                    .move_horizontal(stroke.key == KeyCode::Arrow(Right), extend);
            }
            KeyCode::Arrow(Up | Down) => {
                self.set_tab_escape(tree, false);
                self.surface.move_vertical(
                    if stroke.key == KeyCode::Arrow(Up) {
                        -1
                    } else {
                        1
                    },
                    extend,
                    text,
                );
            }
            KeyCode::PageUp | KeyCode::PageDown => {
                self.set_tab_escape(tree, false);
                let height = self.surface.layout_regions().code_rect.height;
                let line_height = self.surface.viewport().extents().default_line_height();
                let page = (height / line_height).floor().max(1.0) as isize;
                self.surface.move_vertical(
                    if stroke.key == KeyCode::PageUp {
                        -page
                    } else {
                        page
                    },
                    extend,
                    text,
                );
            }
            KeyCode::Home | KeyCode::End => {
                self.set_tab_escape(tree, false);
                let is_home = stroke.key == KeyCode::Home;
                let rope = self.surface.rope();
                let primary_index = self.surface.selection().primary_index();
                let mut updated = Vec::with_capacity(self.surface.selection().len());
                for range in self.surface.selection().iter() {
                    let line = rope.byte_to_line(range.head);
                    let Some(content) = rope.line_content_range(line) else {
                        return KeyOutcome::Unhandled;
                    };
                    let head = if is_home { content.start } else { content.end };
                    updated.push(SelectionRange::new(
                        if extend { range.anchor } else { head },
                        head,
                    ));
                }
                let selection = SelectionSet::from_ranges(updated, primary_index, rope);
                self.set_selection(selection);
            }
            _ => return KeyOutcome::Unhandled,
        }
        self.surface.ensure_primary_caret_visible(text);
        KeyOutcome::Handled
    }

    // An empty transaction updates the selection without changing the rope, revision or undo stack.
    fn select(&mut self, anchor: usize, head: usize) {
        self.set_selection(SelectionSet::single(SelectionRange::new(anchor, head)));
    }

    fn set_selection(&mut self, selection: SelectionSet) {
        let unchanged = ChangeSet::empty(self.surface.rope().len_bytes());
        self.surface
            .apply_change_set(&unchanged, selection, 0, Default::default())
            .expect("selection in current source");
    }
}

impl PaintOverlay for Inspector {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.node).then_some(bounds)
    }

    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        self.surface.mount_overlay(self.node);
        PaintOverlay::paint(&mut self.surface, tree, context, out);
    }
}
