//! Read-only story editor. The mount owns layout, focus and chrome. The editor owns text geometry.
use super::{
    ClipboardService, DataStore, Entry, GalleryTheme, HostedSurface, SurfaceId, UiSurfaceRuntime,
    code_highlight, set_str,
};
use fret_core::{
    DirtyFlags, InputEvent, InputResponse, KeyCode, KeyStroke, NavDirection, NodeId, PointerButton,
    UiTree, UiValue,
    input::{ControlKeys, PointerLease, PointerRoute},
    paint::{PaintOverlay, PaintOverlayContext},
    text::TextLayoutCache,
};
use fret_data::patch::MountDelta;
use fret_editor::{
    ChangeSet, EditorModifiers, EditorSurfaceConfig, EditorViewportSurface, FretGrammar,
    LineEnding, SearchQuery, SelectionRange, SelectionSet,
};
use fret_render::{DrawList, Rect};

pub(super) const QUERY: &str = "showcase.inspector.query";
const ERROR: &str = "showcase.inspector.error";

pub(super) struct Inspector {
    pub(super) node: NodeId,
    pub(super) surface: EditorViewportSurface,
    capture: Option<PointerLease>,
    theme: GalleryTheme,
    query: String,
    last_tick: u64,
    position: Option<(usize, usize, usize)>,
}

pub(super) fn sync_mount(
    entry: Entry<'_, SurfaceId, Box<Inspector>>,
    tree: &mut UiTree,
    delta: &MountDelta,
    source: &str,
    theme: GalleryTheme,
) {
    if let Some(&node) = delta
        .spawned
        .iter()
        .find(|&&node| tree.key(node) == Some("story_code_viewport"))
    {
        let editor = Inspector::mount(tree, node, source, theme);
        entry.insert_entry(editor);
    } else if let Entry::Occupied(slot) = entry
        && delta.removed.contains(&slot.get().node)
    {
        slot.remove();
    }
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
                | ControlKeys::SELECT_ALL,
        );
        let config = EditorSurfaceConfig::default().with(|c| {
            c.font_family = "JetBrains Mono, monospace".into();
            c.word_wrap = true;
            // A steady caret keeps even a focused read-only view parked between inputs.
            c.caret_blink_interval_ms = 0;
        });
        // Preserve the original file for Copy source. The editor uses canonical LF offsets.
        let normalized;
        let source = if source.contains("\r\n") {
            normalized = source.replace("\r\n", "\n");
            &normalized
        } else {
            source
        };
        let palette = code_highlight::editor_theme(theme, tree.style(node).unwrap().background);
        Box::new(Self {
            node,
            surface: EditorViewportSurface::with_grammar(
                source,
                Box::new(FretGrammar),
                config,
                palette,
            ),
            capture: None,
            theme,
            last_tick: 0,
            query: String::new(),
            position: None,
        })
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
        let status = self.surface.status_snapshot();
        if self.position.is_none() {
            let eol = match status.eol {
                LineEnding::CrLf => "CRLF",
                LineEnding::Cr => "CR",
                _ => "LF",
            };
            let format = format!("{}   {eol}   @{}(1)", status.encoding, status.language_id);
            set_str(store, "showcase.inspector.format", &format);
        }
        let next = (status.line, status.column, status.selected_chars);
        if self.position != Some(next) {
            self.position = Some(next);
            let mut label = format!("Ln {}, Col {}", status.line, status.column);
            if status.selected_chars > 0 {
                use std::fmt::Write;
                let _ = write!(label, " ({} selected)", status.selected_chars);
            }
            set_str(store, "showcase.inspector.position", &label);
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
        set_str(&mut ui.store, ERROR, if found { "" } else { "No matches" });
        self.publish_status(&mut ui.store);
        ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
    }

    pub(super) fn input(
        &mut self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
        clipboard: &mut ClipboardService,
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
                let modifiers = EditorModifiers::new(
                    mods.shift,
                    tree.shortcut_platform().is_primary(mods),
                    mods.alt,
                );
                self.surface
                    .pointer_down(point, count, modifiers, tree.frame_monotonic_ns(), text)
                    .needs_repaint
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
            InputEvent::KeyDown { ref stroke, .. }
                if tree.focused_for_seat(response.seat) == Some(self.node)
                    && !route.is_cleanup_only() =>
            {
                if !self.key(tree, stroke, clipboard, text) {
                    return;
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

    fn key(
        &mut self,
        tree: &UiTree,
        stroke: &KeyStroke,
        clipboard: &mut ClipboardService,
        text: &mut TextLayoutCache,
    ) -> bool {
        use NavDirection::{Down, Left, Right, Up};
        let platform = tree.shortcut_platform();
        let extend = stroke.modifiers.shift;
        if stroke.primary_letter_for(platform, b'c') {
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
            if !selected.is_empty() {
                let _ = clipboard.set_text(&selected);
            }
            return true;
        }
        if stroke.primary_letter_for(platform, b'a') {
            self.select(0, self.surface.rope().len_bytes());
            return true;
        }
        if stroke.modifiers.shortcut() {
            return false;
        }
        match stroke.key {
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
                let rope = self.surface.rope();
                let primary = self.surface.selection().primary();
                let line = rope.byte_to_line(primary.head);
                let Some(range) = rope.line_content_range(line) else {
                    return false;
                };
                let head = if stroke.key == KeyCode::Home {
                    range.start
                } else {
                    range.end
                };
                self.select(if extend { primary.anchor } else { head }, head);
            }
            _ => return false,
        }
        self.surface.ensure_primary_caret_visible(text);
        true
    }

    // An empty transaction updates the selection without changing the rope, revision or undo stack.
    fn select(&mut self, anchor: usize, head: usize) {
        let unchanged = ChangeSet::empty(self.surface.rope().len_bytes());
        let selection = SelectionSet::single(SelectionRange::new(anchor, head));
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
