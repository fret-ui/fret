//! Editable story source sandbox. The mount owns layout, focus and chrome. The editor owns text geometry and edits.
mod commands;
use super::{
    DataStore, Entry, GalleryTheme, HostedSurface, SurfaceId, UiSurfaceRuntime, code_highlight,
    set_bool, set_str,
};
use fret_core::{
    DirtyFlags, NodeId, UiTree, UiValue,
    text::{TextA11ySource, TextLayoutCache},
};
use fret_data::patch::MountDelta;
use fret_editor::{
    ChangeSet, EditorView, EditorViewConfig, FretGrammar, HistoryGroupKind, LineEnding,
    SearchQuery, SelectionSet, TextEdit,
};
#[cfg(test)]
pub(super) use fret_host::text_surface::MAX_PASTE_BYTES;
use fret_host::{TextSurfaceHostBridge, text_surface::normalize_lf};
pub(super) const QUERY: &str = "showcase.inspector.query";
pub(super) const MODIFIED: &str = "showcase.inspector.modified";
pub(super) const ERROR: &str = "showcase.inspector.error";
pub(super) struct Inspector {
    pub(super) node: NodeId,
    pub(super) surface: EditorView,
    canonical_source: String,
    canonical_matches_saved: bool,
    last_modified_rev: u64,
    last_modified_value: bool,
    pub(super) bridge: TextSurfaceHostBridge,
    reveal: bool,
    theme: GalleryTheme,
    query: String,
    no_matches_shown: bool,
    transient_error: Option<&'static str>,
    last_published_error: Option<&'static str>,
    position: Option<(usize, usize, usize, usize)>,
    modified: Option<bool>,
}
pub(super) fn sync_mount(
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
                saved.reattach(tree, node);
                saved.sync_canonical_source_detached(source);
                saved
            }
            Entry::Vacant(_) => Inspector::mount(tree, node, source, theme),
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

impl Inspector {
    fn mount(tree: &mut UiTree, node: NodeId, source: &str, theme: GalleryTheme) -> Box<Self> {
        let mut bridge = TextSurfaceHostBridge::new(node);
        bridge.mount(tree);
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
            bridge,
            reveal: false,
            theme,
            query: String::new(),
            no_matches_shown: false,
            transient_error: None,
            last_published_error: None,
            position: None,
            modified: None,
        })
    }
    pub(super) fn has_preserved_session(&mut self) -> bool {
        !self.query.is_empty() || self.has_edits()
    }
    fn has_edits(&mut self) -> bool {
        self.is_modified()
            || self
                .surface
                .try_document()
                .is_some_and(|d| d.history().can_undo() || d.history().can_redo())
    }

    fn detach(&mut self, tree: &mut UiTree) {
        self.bridge.detach(tree, &mut self.surface);
        self.surface.set_focused(false, tree.frame_monotonic_ns());
    }
    fn reattach(&mut self, tree: &mut UiTree, node: NodeId) {
        self.node = node;
        self.bridge = TextSurfaceHostBridge::new(node);
        self.bridge.mount(tree);
        self.position = None;
        self.modified = None;
        self.last_published_error = None;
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
                self.last_modified_value = self.surface.rope() != self.canonical_source.as_str();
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
        let before = self.surface.revision();
        self.sync_canonical_source_detached(source);
        if self.surface.revision() != before {
            tree.mark_dirty(self.node, DirtyFlags::PAINT);
        }
        self.publish_status(store);
    }
    pub(super) fn reset(&mut self, ui: &mut HostedSurface, text: &mut TextLayoutCache) -> bool {
        if !self.has_edits() && self.canonical_matches_saved {
            return false;
        }

        let bounds = self.surface.layout_regions().surface_bounds;
        let mut rebuilt = EditorView::with_grammar(
            &self.canonical_source,
            Box::new(FretGrammar),
            self.surface.config().clone(),
            *self.surface.theme(),
        );
        if !self.query.is_empty() {
            let _ = rebuilt.set_search_query(SearchQuery::regex(&self.query, Default::default()));
        }
        rebuilt.set_focused(self.surface.is_focused(), ui.tree.frame_monotonic_ns());
        rebuilt.set_bounds(bounds);
        self.bridge.detach(&mut ui.tree, &mut self.surface);
        self.surface = rebuilt;
        self.canonical_matches_saved = true;
        self.last_modified_rev = self.surface.revision();
        self.last_modified_value = false;
        self.no_matches_shown = false;
        self.transient_error = None;
        self.bridge.invalidate_geometry();
        self.bridge.release_tab(&mut ui.tree, false);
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
            self.bridge.invalidate_geometry();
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
        if self.surface.layout_regions().surface_bounds != bounds {
            self.bridge.invalidate_geometry();
        }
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
        self.prepare_projection(frame.text);
        self.bridge.sync_wake(
            frame.tree,
            root,
            self.surface.wake_demand(frame.tree.frame_monotonic_ns()),
        );
    }

    pub(super) fn prepare_projection(&mut self, text: &mut TextLayoutCache) {
        if std::mem::take(&mut self.reveal) {
            self.surface.ensure_primary_caret_visible(text);
        }
        self.surface
            .prepare_frame(self.surface.layout_regions().surface_bounds, text);
    }
    pub(super) fn refresh(&mut self, ui: &mut HostedSurface, reveal: bool) -> bool {
        self.reveal |= reveal;
        ui.tree.mark_dirty(self.node, DirtyFlags::PAINT);
        self.publish_status(&mut ui.store);
        true
    }
    fn sync_focus(&mut self, tree: &mut UiTree, root: NodeId) {
        let previous = self.bridge.active_seat();
        if self.bridge.sync_focus(tree, root, &mut self.surface) {
            self.surface.pointer_up();
        }
        let seat = self.bridge.active_seat();
        if seat.is_some() != self.surface.is_focused() {
            self.surface
                .set_focused(seat.is_some(), tree.frame_monotonic_ns());
        }
        if let Some(seat) = seat {
            let mut stamp = self.surface.a11y_meta().target_stamp();
            if previous != Some(seat) || stamp.seat != seat {
                stamp.seat = seat;
                stamp.session_gen += 1;
                self.surface.attach_input(stamp);
            }
        }
    }
    pub(super) fn sync_custom_ime(&mut self, ui: &mut HostedSurface, text: &mut TextLayoutCache) {
        self.sync_focus(&mut ui.tree, ui.root);
        self.prepare_projection(text);
        let scroll = self.surface.scroll_offset();
        self.bridge
            .set_multi_cursor(!self.surface.selection().is_single());
        self.bridge.sync_ime(ui, &mut self.surface, scroll);
    }
    pub(super) fn tick_drag(&mut self, runtime: &mut UiSurfaceRuntime<'_>, root: NodeId) {
        let frame = &mut runtime.frame;
        let now = frame.tree.frame_monotonic_ns();
        if let Some(elapsed) = self.bridge.drag_elapsed_ms(now) {
            self.sync_focus(frame.tree, root);
            if self
                .surface
                .tick_drag_edge_scroll(elapsed, frame.text)
                .needs_repaint
            {
                frame.tree.mark_dirty(self.node, DirtyFlags::PAINT);
            }
        }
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
        let status = self.surface.status_snapshot();
        let (line, column) = (status.line, status.column);
        let (selected_chars, selection_count) = (status.selected_chars, status.selection_count);
        if self.position.is_none() {
            let eol_label = match status.eol {
                LineEnding::CrLf => "CRLF",
                LineEnding::Cr => "CR",
                _ => "LF",
            };
            let format = format!(
                "{}   {eol_label}   @{}(1)",
                status.encoding, status.language_id
            );
            set_str(store, "showcase.inspector.format", &format);
        }
        let next = (line, column, selected_chars, selection_count);
        if self.position != Some(next) {
            use std::fmt::Write;
            self.position = Some(next);
            let mut label = format!("Ln {line}, Col {column}");
            if selection_count > 1 || selected_chars > 0 {
                label.push_str(" (");
                if selection_count > 1 {
                    let _ = write!(label, "{selection_count} cursors");
                }
                if selected_chars > 0 {
                    if selection_count > 1 {
                        label.push_str(", ");
                    }
                    let _ = write!(label, "{selected_chars} selected");
                }
                label.push(')');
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
}
