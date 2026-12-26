//! Editable story source sandbox. The mount owns layout, focus and chrome. The editor owns text geometry and edits.
use std::borrow::Cow;

use super::{
    ClipboardService, DataStore, Entry, GalleryTheme, HostedSurface, SurfaceId, UiSurfaceRuntime,
    code_highlight, set_bool, set_str,
};
use fret_core::{
    DirtyFlags, InputEvent, InputResponse, KeyCode, KeyStroke, NavDirection, NodeId, PhysicalKey,
    PointerButton, ShortcutPlatform, UiTree, UiValue,
    input::{ControlKeys, PointerLease, PointerRoute},
    paint::{PaintOverlay, PaintOverlayContext},
    text::{BeforeInputKind, TextLayoutCache},
};
use fret_data::patch::MountDelta;
use fret_editor::{
    ActivePreedit, ChangeSet, EditorModifiers, EditorSurfaceConfig, EditorViewportSurface,
    FretGrammar, HistoryGroupKind, LineEnding, Rope, SearchQuery, SelectionRange, SelectionSet,
    TextEdit,
};
use fret_render::{DrawList, Rect};

pub(super) const QUERY: &str = "showcase.inspector.query";
pub(super) const MODIFIED: &str = "showcase.inspector.modified";
const ERROR: &str = "showcase.inspector.error";
const MAX_PASTE_BYTES: usize = 1024 * 1024;

pub(super) trait ClipboardPort {
    fn get_text(&mut self) -> Option<String>;
    fn set_text(&mut self, text: &str) -> bool;
}

impl ClipboardPort for ClipboardService {
    fn get_text(&mut self) -> Option<String> {
        self.get_text_limited(MAX_PASTE_BYTES).ok()
    }

    fn set_text(&mut self, text: &str) -> bool {
        ClipboardService::set_text(self, text).is_ok()
    }
}

#[cfg(test)]
impl ClipboardPort for String {
    fn get_text(&mut self) -> Option<String> {
        Some(self.clone())
    }

    fn set_text(&mut self, text: &str) -> bool {
        self.clear();
        self.push_str(text);
        true
    }
}

enum KeyOutcome {
    Handled,
    AcceptText,
    Unhandled,
}

pub(super) struct Inspector {
    pub(super) node: NodeId,
    pub(super) surface: EditorViewportSurface,
    canonical_source: String,
    canonical_matches_saved: bool,
    last_modified_rev: u64,
    last_modified_value: bool,
    capture: Option<PointerLease>,
    theme: GalleryTheme,
    query: String,
    no_matches_shown: bool,
    last_tick: u64,
    position: Option<(usize, usize, usize, usize)>,
    modified: Option<bool>,
}

pub(super) fn sync_mount(
    entry: Entry<'_, SurfaceId, Box<Inspector>>,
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
        let editor = Inspector::mount(tree, node, source, theme);
        entry.insert_entry(editor);
        false
    } else if let Entry::Occupied(slot) = entry
        && delta.removed.contains(&slot.get().node)
    {
        slot.remove();
        true
    } else {
        false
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

impl Inspector {
    fn mount(tree: &mut UiTree, node: NodeId, source: &str, theme: GalleryTheme) -> Box<Self> {
        tree.set_control_keys(
            node,
            ControlKeys::SELF_ONLY
                | ControlKeys::HORIZONTAL
                | ControlKeys::VERTICAL
                | ControlKeys::EDGES
                | ControlKeys::PAGE
                | ControlKeys::SELECT_ALL
                | ControlKeys::TAB
                | ControlKeys::ENTER
                | ControlKeys::SPACE
                | ControlKeys::BACKSPACE
                | ControlKeys::DELETE
                | ControlKeys::TYPEAHEAD,
        );
        let config = EditorSurfaceConfig::default().with(|c| {
            c.font_family = "JetBrains Mono, monospace".into();
            c.word_wrap = true;
            // A steady caret keeps focused and unfocused idle frames parked with 0 B allocs.
            c.caret_blink_interval_ms = 0;
        });
        let canonical_source = normalize_lf(source).into_owned();
        let palette = code_highlight::editor_theme(theme, tree.style(node).unwrap().background);
        let surface = EditorViewportSurface::with_grammar(
            &canonical_source,
            Box::new(FretGrammar),
            config,
            palette,
        );
        let rev = surface.document().revision();
        Box::new(Self {
            node,
            surface,
            canonical_source,
            canonical_matches_saved: true,
            last_modified_rev: rev,
            last_modified_value: false,
            capture: None,
            theme,
            last_tick: 0,
            query: String::new(),
            no_matches_shown: false,
            position: None,
            modified: None,
        })
    }

    pub(super) fn current_source(&self) -> String {
        self.surface.rope().to_string()
    }

    pub(super) fn is_modified(&mut self) -> bool {
        if self.canonical_matches_saved {
            self.surface.status_snapshot().is_dirty
        } else {
            let rev = self.surface.document().revision();
            if rev != self.last_modified_rev {
                self.last_modified_value =
                    !rope_equals_str(self.surface.rope(), &self.canonical_source);
                self.last_modified_rev = rev;
            }
            self.last_modified_value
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
                self.last_modified_rev = self.surface.document().revision();
                self.last_modified_value = false;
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
        if !modified && self.canonical_matches_saved {
            return false;
        }
        let len = self.surface.rope().len_bytes();
        let edit = TextEdit::replace(0, len, &self.canonical_source);
        let Ok(changes) = ChangeSet::from_edits(len, [edit]) else {
            return false;
        };
        let now_ms = ui.tree.frame_monotonic_ns() / 1_000_000;
        if self
            .surface
            .apply_change_set(
                &changes,
                SelectionSet::caret(0),
                now_ms,
                HistoryGroupKind::Isolated,
            )
            .is_err()
        {
            return false;
        }
        self.surface.mark_saved();
        self.canonical_matches_saved = true;
        self.last_modified_rev = self.surface.document().revision();
        self.last_modified_value = false;
        self.surface.search_mut().set_active_match(None);
        self.surface.set_scroll(0.0, 0.0);
        self.surface.ensure_primary_caret_visible(text);
        if self.no_matches_shown {
            self.no_matches_shown = false;
            set_str(&mut ui.store, ERROR, "");
        }
        ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
        self.publish_status(&mut ui.store);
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
        self.surface.prepare_frame(bounds, frame.text);
    }

    fn sync_focus(&mut self, tree: &mut UiTree, root: NodeId) {
        let focused =
            tree.window_has_focus(root) && tree.focused_seats().any(|(_, node)| node == self.node);
        if self.surface.is_focused() != focused {
            self.surface.set_focused(focused, tree.frame_monotonic_ns());
            tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        if self
            .capture
            .is_some_and(|lease| !focused || !lease.has_capture(tree))
        {
            self.surface.pointer_up();
            if let Some(lease) = self.capture.take() {
                lease.release(tree);
            }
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
            set_str(store, ERROR, "");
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
        let error = self.surface.set_search_query(query).is_err();
        self.no_matches_shown = false;
        set_str(
            store,
            ERROR,
            if error {
                "Invalid regular expression"
            } else {
                ""
            },
        );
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
        self.no_matches_shown = !found;
        set_str(&mut ui.store, ERROR, if found { "" } else { "No matches" });
        self.publish_status(&mut ui.store);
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
        let tree = &mut ui.tree;
        if let Some(lease) = self.capture
            && lease.matches_cancel(route)
            && !lease.is_stale_termination(tree, route)
        {
            lease.release(tree);
            self.capture = None;
            self.surface.pointer_up();
            tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        let captured = self.capture.is_some_and(|lease| {
            lease.matches_input(route) && !lease.is_stale_termination(tree, route)
        });
        let target = route.target() == Some(self.node) && !route.is_cleanup_only();
        let focused = tree.focused_for_seat(response.seat) == Some(self.node);
        let repaint = match *event {
            InputEvent::PointerDown {
                id,
                point,
                button: PointerButton::Primary,
            } if target && self.capture.is_none() => {
                let Some(mut lease) = PointerLease::new_pointer_with_button(
                    tree,
                    route,
                    self.node,
                    PointerButton::Primary,
                ) else {
                    return;
                };
                let count = tree
                    .pointer_press_count_for_device(route.device(), id)
                    .unwrap_or(1);
                let mods = tree
                    .pointer_press_modifiers_for_device(route.device(), id)
                    .unwrap_or_default();
                // Keep the implicit press so Core can finish and count double/triple clicks.
                if !lease.claim_press(tree) {
                    return;
                }
                self.capture = Some(lease);
                self.last_tick = tree.frame_monotonic_ns();
                let _ = tree.set_focus_for_seat(ui.root, route.seat(), self.node);
                let is_primary = tree.shortcut_platform().is_primary(mods);
                let alt_multi_cursor = mods.alt && !mods.shift && !is_primary && count == 1;
                if alt_multi_cursor {
                    // Alt+Click toggles/adds a cursor while keeping Alt+Drag column selection armed.
                    let prior = self.surface.selection().clone();
                    let outcome = self.surface.pointer_down(
                        point,
                        1,
                        EditorModifiers::new(false, false, true),
                        tree.frame_monotonic_ns(),
                        text,
                    );
                    if outcome.selection_changed
                        && self.surface.selection().is_single()
                        && self.surface.selection().primary().is_collapsed()
                    {
                        let hit = self.surface.selection().primary();
                        let toggled =
                            prior.toggle_cursor_at(self.surface.rope(), hit.head, hit.goal_x);
                        self.set_selection(toggled);
                    }
                    outcome.needs_repaint
                } else {
                    let modifiers = if mods.alt && mods.shift && !is_primary {
                        EditorModifiers::new(false, false, true)
                    } else {
                        EditorModifiers::new(mods.shift, is_primary, mods.alt)
                    };
                    self.surface
                        .pointer_down(point, count, modifiers, tree.frame_monotonic_ns(), text)
                        .needs_repaint
                }
            }
            InputEvent::PointerMove { point, .. } if captured && !route.is_cleanup_only() => {
                self.surface.pointer_move(point, text).needs_repaint
            }
            InputEvent::PointerMove { point, .. }
                if self.capture.is_none() && !route.is_cleanup_only() =>
            {
                if self.surface.pointer_move(point, text).needs_repaint {
                    tree.mark_dirty(self.node, DirtyFlags::PAINT);
                }
                return;
            }
            InputEvent::PointerUp {
                button: PointerButton::Primary,
                ..
            } if captured => {
                self.capture = None;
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
                match self.key(tree, stroke, clipboard, text) {
                    KeyOutcome::Handled => true,
                    KeyOutcome::AcceptText => {
                        response.accepts_text = true;
                        response.consumed = true;
                        return;
                    }
                    KeyOutcome::Unhandled => return,
                }
            }
            InputEvent::TextCommit(ref committed) if focused && !route.is_cleanup_only() => {
                let now_ms = tree.frame_monotonic_ns() / 1_000_000;
                let changed = if self.surface.active_preedit().is_some() {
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
                    self.surface.search_mut().set_active_match(None);
                    self.surface.ensure_primary_caret_visible(text);
                }
                changed
            }
            InputEvent::ImePreedit {
                text: ref preedit_text,
                selection_utf16,
            } if tree.window_has_focus(ui.root) && focused => {
                if preedit_text.is_empty() {
                    self.surface.ime_set_preedit(None);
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
                    self.surface.ime_set_preedit(Some(ActivePreedit::new(
                        anchor,
                        preedit_text.as_str(),
                        cursor,
                    )));
                }
                true
            }
            _ => {
                self.sync_focus(tree, ui.root);
                return;
            }
        };
        response.consumed = true;
        if repaint {
            tree.mark_dirty(self.node, DirtyFlags::PAINT);
            self.publish_status(&mut ui.store);
        }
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
        tree: &UiTree,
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
                let _ = clipboard.set_text(&selected);
            }
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'x') {
            let selected = self.selected_text();
            if !selected.is_empty() {
                let _ = clipboard.set_text(&selected);
                if self
                    .surface
                    .insert_text("", BeforeInputKind::DeleteByCut, now_ms)
                    .unwrap_or(false)
                {
                    self.surface.search_mut().set_active_match(None);
                    self.surface.ensure_primary_caret_visible(text);
                }
            }
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'v') {
            if let Some(raw) = clipboard.get_text()
                && !raw.is_empty()
            {
                let pasted = normalize_lf(&raw);
                if self.surface.paste(&pasted, now_ms).unwrap_or(false) {
                    self.surface.search_mut().set_active_match(None);
                    self.surface.ensure_primary_caret_visible(text);
                }
            }
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'z') {
            if self.surface.undo().unwrap_or(false) {
                self.surface.search_mut().set_active_match(None);
                self.surface.ensure_primary_caret_visible(text);
            }
            return KeyOutcome::Handled;
        }
        if primary_shifted_letter(stroke, platform, b'z')
            || stroke.primary_letter_for(platform, b'y')
        {
            if self.surface.redo().unwrap_or(false) {
                self.surface.search_mut().set_active_match(None);
                self.surface.ensure_primary_caret_visible(text);
            }
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'a') {
            self.select(0, self.surface.rope().len_bytes());
            return KeyOutcome::Handled;
        }
        if stroke.primary_letter_for(platform, b'd') {
            self.surface.select_next_occurrence();
            self.surface.ensure_primary_caret_visible(text);
            return KeyOutcome::Handled;
        }
        if primary_shifted_letter(stroke, platform, b'l') {
            self.surface.select_all_occurrences();
            self.surface.ensure_primary_caret_visible(text);
            return KeyOutcome::Handled;
        }
        if platform.is_primary(stroke.modifiers)
            && !stroke.modifiers.shift
            && matches_ascii_key(stroke, b'/')
        {
            if self.surface.toggle_line_comment(now_ms).unwrap_or(false) {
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
                if self.surface.backspace(now_ms).unwrap_or(false) {
                    self.surface.search_mut().set_active_match(None);
                }
            }
            KeyCode::Delete => {
                if self.surface.delete_forward(now_ms).unwrap_or(false) {
                    self.surface.search_mut().set_active_match(None);
                }
            }
            KeyCode::Enter | KeyCode::NumpadEnter => {
                let indent_unit = " ".repeat(tab_width);
                if self
                    .surface
                    .smart_newline(&indent_unit, now_ms)
                    .unwrap_or(false)
                {
                    self.surface.search_mut().set_active_match(None);
                }
            }
            KeyCode::Tab => {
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
                        self.surface.search_mut().set_active_match(None);
                    }
                }
            }
            KeyCode::Escape => {
                if self.surface.active_preedit().is_some() {
                    self.surface.ime_set_preedit(None);
                } else if self.surface.selection().len() > 1 {
                    self.surface.collapse_to_primary();
                } else if !self.surface.selection().primary().is_collapsed() {
                    let head = self.surface.selection().primary().head;
                    self.select(head, head);
                } else {
                    return KeyOutcome::Unhandled;
                }
            }
            KeyCode::Arrow(Left | Right) => self
                .surface
                .move_horizontal(stroke.key == KeyCode::Arrow(Right), extend),
            KeyCode::Arrow(Up | Down) => self.surface.move_vertical(
                if stroke.key == KeyCode::Arrow(Up) {
                    -1
                } else {
                    1
                },
                extend,
                text,
            ),
            KeyCode::PageUp | KeyCode::PageDown => {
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
        self.surface
            .prepared_overlay(self.node)
            .paint(tree, context, out);
    }
}
