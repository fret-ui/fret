use std::{collections::HashMap, iter::successors, sync::Arc, time::Duration};

use fret_base::{
    BaseRuntime, ControlEvent, ControlId, ControlInput, ControlInputSnapshot, RowKey, TreeDelta,
    TreeDeltaStats, TreeRow, TreeRowFlags, TreeView,
};
use fret_core::{
    ChangeSource, InputEvent, InputResponse, KeyCode, NavDirection, NodeId, NodeKind, PseudoState,
    SeatId, UiAction, UiTree,
    layout::{LayoutDirection, Length},
    paint::{PaintOverlay, PaintOverlayContext},
    semantics::SemanticActionRequest,
    text::{FontWeight, RichText, TextSpan},
};
use fret_data::{
    DataStore, PathId, UiValue,
    patch::{CompiledModule, EnvironmentScope, MountOptions, MountedBlueprint},
};
use fret_host::session::HostedSurface;
use fret_render::{Color, DrawList, Rect};

use super::model::{Document, RowChange, hierarchy::Destination};
use super::{Result, output_color};
use fret_inspector::TargetId;

const INDENT: f32 = 12.0;
const DROP_ACTION: &str = "editor.outliner_drop";
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Work {
    pub reset_count: usize,
    pub delta_commit_count: usize,
    pub projected_rows: usize,
    pub slot_validations: usize,
}

pub(super) struct Hierarchy {
    module: Arc<CompiledModule>,
    restore_scroll: Option<[f32; 2]>,
    pub work: Work,
    pub mount: MountedBlueprint,
    pub outline: NodeId,
    pub panel: NodeId,
    sticky: NodeId,
    sticky_label: NodeId,
    surface: NodeId,
    query: PathId,
    selection_path: PathId,
    control: ControlId,
    base: BaseRuntime,
    document: Option<fret_inspector::DocumentId>,
    pub last_delta: TreeDeltaStats,
    expansion: Vec<Option<bool>>,
    capabilities: fret_core::AttrChannel,

    input: Option<ControlInputSnapshot>,
    pending_keyboard_follow: Option<(Option<RowKey>, SeatId)>,
    tick: u64,
    view_geometry: Option<(Option<Rect>, [f32; 2])>,
    pub paint: GuidePaint,
}

impl Hierarchy {
    pub fn mount(
        ui: &mut HostedSurface,
        parent: NodeId,
        module: Arc<CompiledModule>,
        document: &mut Document,
    ) -> Result<Self> {
        let query = ui.store.path("editor.outliner_query");
        let _ = ui.store.set(query, "".into());
        let selection_path = ui.store.path("editor.outliner_selection");
        let _ = ui
            .store
            .set(selection_path, UiValue::List(Default::default()));
        let mount = module.mount(
            &mut ui.tree,
            &mut ui.store,
            "EditorOutliner",
            MountOptions {
                environment: EnvironmentScope::Shared(ui.root),
                track_changes: true,
                ..MountOptions::default()
            },
        )?;
        ui.tree.node_mut(mount.root())?.edit_style(|style| {
            style.width = Length::Percent(100.0);
            style.height = Length::Percent(100.0);
            style.min_width = Length::Px(0.0);
            style.min_height = Length::Px(0.0);
        })?;
        let find = |key| {
            ui.tree
                .find_by_key(mount.root(), key)
                .ok_or("Outliner skin part missing")
        };
        let (outline, panel, sticky) = (find("outline")?, find("rows")?, find("outline-sticky")?);
        let sticky_label = find("sticky-label")?;
        ui.tree.append_child(parent, mount.root())?;
        let mut base = BaseRuntime::default();
        base.attach(&mut ui.tree, &mut ui.store, &mount)?;
        let control = base.control(outline).ok_or("Outliner controller missing")?;
        let mut hierarchy = Self {
            mount,
            outline,
            panel,
            sticky,
            sticky_label,
            surface: ui.root,
            query,
            selection_path,
            control,
            base,
            document: None,
            module,
            work: Work::default(),
            restore_scroll: document.outliner_scroll,
            last_delta: TreeDeltaStats::default(),
            expansion: Vec::new(),
            capabilities: ui.tree.intern_state_attr_channel("outliner-capabilities"),

            input: None,
            pending_keyboard_follow: None,
            tick: 0,
            view_geometry: None,
            paint: GuidePaint::default(),
        };
        ui.tree.set_control_hidden(sticky, true);
        hierarchy.sync_document(ui, document)?;
        let selection = document.selection.iter().map(|id| id.0.into()).collect();
        let _ = ui.store.set(selection_path, UiValue::List(selection));
        hierarchy.flush(&mut ui.tree, &mut ui.store)?;
        Ok(hierarchy)
    }

    pub fn view(&self) -> &TreeView {
        self.base.tree_view(self.control).expect("mounted Outliner")
    }

    pub fn row(&self, key: usize) -> Option<NodeId> {
        self.view().row_node_by_key(&RowKey::Uint(key as u64))
    }

    pub fn row_part(&self, key: &RowKey, name: &str) -> Option<NodeId> {
        let mount = self.view().row_mount(&key.focus_key())?;
        mount
            .live_nodes()
            .find(|&node| mount.part(node) == Some(name))
    }

    pub fn sync_document(&mut self, ui: &mut HostedSurface, document: &mut Document) -> Result<()> {
        let targets = &document.targets;
        if self.document != Some(targets.document) {
            self.expansion = std::mem::take(&mut document.expansion);
            self.reset_rows(ui, document)?;
            self.document = Some(targets.document);
        } else if document.changes.is_empty() {
            return Ok(());
        } else {
            self.expansion.resize(targets.objects.len(), None);
            let (tree, store, control) = (&mut ui.tree, &mut ui.store, self.control);
            self.last_delta = if let [change] = document.changes.as_slice() {
                match self.delta(change) {
                    TreeDelta::Label(key, name) => {
                        self.base.update_row_label(tree, store, control, key, name)
                    }
                    TreeDelta::Flags(key, flags) => {
                        self.base.update_row_flags(tree, store, control, key, flags)
                    }
                    TreeDelta::Move(key, parent, index) => {
                        self.base
                            .move_subtree(tree, store, control, key, (parent, index))
                    }
                    TreeDelta::Remove(key) => self.base.remove_subtree(tree, store, control, key),
                    TreeDelta::Insert(row, index) => {
                        self.base.insert_row(tree, store, control, row, index)
                    }
                    delta => self.base.commit_tree_deltas(tree, store, control, [delta]),
                }
            } else {
                let batch: Vec<_> = document
                    .changes
                    .iter()
                    .map(|change| self.delta(change))
                    .collect();
                self.base.commit_tree_deltas(tree, store, control, batch)
            }?;
            self.work.delta_commit_count += 1;
            self.work.slot_validations += self.last_delta.slot_validations();
            self.work.projected_rows += self.last_delta.projected();
        }
        let removed = document
            .changes
            .iter()
            .any(|change| matches!(change, RowChange::Remove(_)));
        document.changes.clear();
        if removed
            && let Some(selection) = ui.store.get(self.selection_path).and_then(UiValue::as_list)
        {
            let live = |key: &&UiValue| {
                key.as_u64()
                    .and_then(|k| targets.objects.get(k as usize))
                    .is_some_and(|o| o.alive)
            };
            let retained: Vec<_> = selection.iter().filter(live).cloned().collect();
            if retained.len() != selection.len() {
                let _ = ui
                    .store
                    .set(self.selection_path, UiValue::List(retained.into()));
                self.flush(&mut ui.tree, &mut ui.store)?;
            }
        }
        Ok(())
    }

    fn delta(&mut self, change: &RowChange) -> TreeDelta {
        let key = |id: usize| RowKey::Uint(id as u64);
        match change {
            RowChange::Label(id, name) => TreeDelta::Label(key(*id), name.as_str().into()),
            RowChange::Flags(id, locked) => {
                // Visibility and layer are accessories projected by project().
                // Hiding a scene object must leave its eye button reachable.
                let mut flags = TreeRowFlags::default();
                flags.locked = *locked;
                TreeDelta::Flags(key(*id), flags)
            }
            RowChange::Move(id, parent, index) => {
                TreeDelta::Move(key(*id), parent.map(key), *index)
            }
            RowChange::Remove(ids) => {
                for &id in ids {
                    if let Some(row) = self.view().row(&key(id).focus_key()) {
                        self.expansion[id] = Some(row.expanded);
                    }
                }
                TreeDelta::Remove(key(ids[0]))
            }
            RowChange::Insert {
                id,
                parent,
                index,
                name,
                branch,
            } => {
                let mut row = TreeRow::new_typed(key(*id), name.as_str());
                row.parent = parent.map(key);
                row.expanded = self.expansion[*id].unwrap_or(*branch);
                TreeDelta::Insert(row, *index)
            }
        }
    }

    fn reset_rows(&mut self, ui: &mut HostedSurface, document: &Document) -> Result<()> {
        let targets = &document.targets;
        self.work.reset_count += 1;
        self.last_delta = TreeDeltaStats::default();
        self.expansion.resize(targets.objects.len(), None);
        let mut rows = Vec::with_capacity(targets.objects.len());
        let mut pending: Vec<_> = targets.roots.iter().rev().copied().collect();
        let mut locked = Vec::new();
        while let Some(id) = pending.pop() {
            let object = &targets.objects[id];
            let key = RowKey::Uint(id as u64);
            if object.locked {
                locked.push(key.clone());
            }
            let expanded = self.expansion[id].unwrap_or(!object.children.is_empty());
            let mut row = TreeRow::new_typed(key, object.name.as_str());
            row.parent = object.parent.map(|id| RowKey::Uint(id as u64));
            row.expanded = expanded;
            rows.push(row);
            pending.extend(object.children.iter().rev().copied());
        }
        self.work.projected_rows += rows.len();
        self.base
            .set_tree_view_rows_by_key(&mut ui.tree, &mut ui.store, self.control, rows)?;
        let _ = self
            .base
            .set_tree_view_locked_rows(&mut ui.tree, self.control, locked);
        self.view_geometry = None;
        Ok(())
    }

    pub fn leave_document(&mut self, ui: &mut HostedSurface, document: &mut Document) {
        document.outliner_scroll = Some(ui.tree.scroll_offset(self.panel));
        for (id, object) in document.targets.objects.iter().enumerate() {
            if !object.children.is_empty()
                && let Some(row) = self.view().row(&RowKey::Uint(id as u64).focus_key())
            {
                self.expansion[id] = Some(row.expanded);
            }
        }
        document.expansion = std::mem::take(&mut self.expansion);
        self.pending_keyboard_follow = None;
        self.input = None;
        // Retire rename, drag leases and row occupants together. Identical RowKeys in
        // the next document must never inherit an old controller or action source.
        ui.tree.cancel_gestures_for_node(self.outline, true);
        self.base
            .unmount(&mut ui.tree, &mut ui.store, &mut self.mount);
    }

    pub fn select_document(
        &mut self,
        ui: &mut HostedSurface,
        document: &mut Document,
    ) -> Result<()> {
        let parent = super::find(ui, "outliner_mount")?;
        let mut next = Self::mount(ui, parent, self.module.clone(), document)?;
        next.work.reset_count += self.work.reset_count;
        next.work.delta_commit_count += self.work.delta_commit_count;
        next.work.slot_validations += self.work.slot_validations;
        next.work.projected_rows += self.work.projected_rows;
        *self = next;
        Ok(())
    }

    pub fn flush(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> std::result::Result<(), fret_data::BlueprintError> {
        self.base.flush(tree, store, &mut self.mount)
    }

    pub fn controller_mount(&mut self) -> (&mut MountedBlueprint, &mut BaseRuntime) {
        (&mut self.mount, &mut self.base)
    }

    pub fn controls(&mut self) -> &mut BaseRuntime {
        &mut self.base
    }

    pub fn prepare(&mut self, ui: &mut HostedSurface, elapsed: Duration) -> Result<()> {
        self.tick += 1;
        self.base
            .advance(&mut ui.tree, &mut ui.store, self.tick, elapsed);
        self.sync(ui)
    }

    fn sync(&mut self, ui: &mut HostedSurface) -> Result<()> {
        if ui.tree.scroll_limit(self.panel)[1] > 0.
            && let Some(offset) = self.restore_scroll.take()
        {
            let _ = ui.tree.set_scroll_offset(self.panel, offset);
        }
        let geometry = (
            ui.tree.scroll_viewport_rect(self.panel),
            ui.tree.scroll_offset(self.panel),
        );
        let revealing = ui.tree.focused_seats().any(|(seat, node)| {
            node == self.outline && self.view().pending_focus_row_key(seat).is_some()
        });
        if self.view_geometry != Some(geometry) || revealing {
            self.base
                .refresh_tree_view(&mut ui.tree, &mut ui.store, self.control)?;
            self.view_geometry = Some(geometry);
        }
        Ok(())
    }

    pub fn before_input(&mut self, ui: &mut HostedSurface, event: &InputEvent) {
        self.input = Some(self.base.capture_input(&ui.tree, event));
    }

    /// Lets base controls see the native dispatch result, including focus and IME changes.
    pub fn input(
        &mut self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
        document: &Document,
    ) {
        let Some(state) = self.input.take() else {
            return;
        };
        if let InputEvent::KeyDown { stroke, .. } = event
            && stroke.key == KeyCode::Function(2)
            && let Some(focus) = ui.tree.focused()
            && (focus == self.outline || self.view().row_typed_key(focus).is_some())
            && !ui.tree.is_text_editing(focus)
        {
            let target = self
                .view()
                .row_typed_key(focus)
                .or_else(|| self.view().pending_focus_row_key(SeatId::PRIMARY))
                .or_else(|| self.active_key(&ui.tree));
            if !target
                .and_then(object_index)
                .is_some_and(|id| document.can_rename(id))
            {
                unavailable(ui);
                response.consumed = true;
                return;
            }
        }
        let previous = self.active_key(&ui.tree).cloned();
        let accessory_click = matches!((event, response.target),
            (InputEvent::PointerDown { .. } | InputEvent::PointerUp { .. }, Some(target))
                if accessory(&ui.tree, target));
        if !accessory_click {
            self.base
                .route_input(&mut ui.tree, &mut ui.store, ui.root, event, state, response);
        }
        let InputEvent::KeyDown { stroke, .. } = event else {
            return;
        };
        // TreeView submits range selection when its focus request resolves.
        let extends_range = stroke.modifiers.shift
            && matches!(
                stroke.key,
                KeyCode::Arrow(NavDirection::Up | NavDirection::Down)
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::PageUp
                    | KeyCode::PageDown
            );
        if !stroke.modifiers.alt
            && !stroke.modifiers.shortcut()
            && !extends_range
            && matches!(
                stroke.key,
                KeyCode::Home
                    | KeyCode::End
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Arrow(_)
            )
            && ui
                .tree
                .focused_for_seat(event.explicit_seat().unwrap_or(fret_core::SeatId::PRIMARY))
                == Some(self.outline)
            && self
                .base
                .state(self.control)
                .is_some_and(|state| state.edit_key().is_none())
        {
            let seat = event.explicit_seat().unwrap_or(fret_core::SeatId::PRIMARY);
            if let Some(current) = self.active_key(&ui.tree)
                && Some(current) != previous.as_ref()
                && let Some(target) = self.view().row_node_by_key(current)
            {
                self.pending_keyboard_follow = None;
                self.base.handle(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    ControlInput {
                        target,
                        source: ChangeSource::Keyboard,
                        seat,
                        event: ControlEvent::Activate,
                    },
                );
            } else {
                // Async offscreen reveals (such as Left jumping to a scrolled-out parent)
                // settle after layout/scroll; commit selection once the target row mounts.
                self.pending_keyboard_follow = Some((previous, seat));
            }
        } else {
            self.pending_keyboard_follow = None;
        }
    }

    pub fn sync_settled_navigation(&mut self, ui: &mut HostedSurface) {
        let Some((previous, seat)) = self.pending_keyboard_follow.clone() else {
            return;
        };
        if ui.tree.focused_for_seat(seat) != Some(self.outline)
            || !self
                .base
                .state(self.control)
                .is_some_and(|state| state.edit_key().is_none())
        {
            self.pending_keyboard_follow = None;
            return;
        }
        if let Some(current) = self.active_key(&ui.tree)
            && Some(current) != previous.as_ref()
            && let Some(target) = self.view().row_node_by_key(current)
        {
            self.pending_keyboard_follow = None;
            self.base.handle(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                ControlInput {
                    target,
                    source: ChangeSource::Keyboard,
                    seat,
                    event: ControlEvent::Activate,
                },
            );
        }
    }

    pub fn selection_change(
        &self,
        selected: &[TargetId],
        document: &Document,
    ) -> Option<Vec<TargetId>> {
        let accepted = self.base.state(self.control)?.accepted_value().as_list()?;
        let live_id = |value: &UiValue| {
            let id = value.as_u64()?;
            document
                .targets
                .objects
                .get(usize::try_from(id).ok()?)?
                .alive
                .then_some(id)
        };
        // Selection order can differ from the viewport's sorted set of stable IDs.
        if selected.len() == accepted.len()
            && accepted.iter().zip(selected).all(|(key, target)| {
                live_id(key).is_some_and(|id| {
                    id == target.0 || selected.binary_search_by_key(&id, |t| t.0).is_ok()
                })
            })
        {
            return None;
        }
        let live = accepted.iter().filter_map(live_id);
        let mut ids: Vec<_> = live.map(TargetId).collect();
        ids.sort_unstable_by_key(|id| id.0);
        (ids != selected).then_some(ids)
    }

    pub fn semantic(&mut self, ui: &mut HostedSurface, request: SemanticActionRequest) -> bool {
        self.base
            .dispatch_semantic(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                SeatId::PRIMARY,
                request,
            )
            .is_some()
    }

    pub fn set_query(&mut self, ui: &mut HostedSurface, path: PathId) -> Result<()> {
        if path == self.query {
            let query = ui
                .store
                .get(self.query)
                .and_then(UiValue::as_str)
                .unwrap_or_default()
                .to_owned();
            self.base
                .set_tree_view_filter(&mut ui.tree, &mut ui.store, self.control, &query)?;
        }
        Ok(())
    }

    pub fn active_key<'a>(&'a self, tree: &UiTree) -> Option<&'a RowKey> {
        self.view()
            .row_typed_key(tree.semantic_node(self.outline)?.active_descendant?)
    }

    pub fn active_id(&self, tree: &UiTree) -> Option<usize> {
        object_index(self.active_key(tree)?)
    }

    pub fn start_rename(&mut self, ui: &mut HostedSurface, key: &RowKey, document: &Document) {
        if !object_index(key).is_some_and(|id| document.can_rename(id)) {
            unavailable(ui);
            return;
        }
        self.base.rename_tree_row_by_key(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            self.control,
            key,
            SeatId::PRIMARY,
        );
    }

    pub fn apply_drop(
        &self,
        ui: &HostedSurface,
        action: &UiAction,
        document: &mut Document,
    ) -> Result<bool> {
        let UiAction::Trigger {
            source,
            action,
            payload: Some(payload),
            surface,
            ..
        } = action
        else {
            return Ok(false);
        };
        if *source != self.outline
            || *surface != ui.surface_origin()
            || ui.store.action_interner().resolve(*action) != Some(DROP_ACTION)
        {
            return Ok(false);
        }
        let Some(payload) = payload.as_object() else {
            return Ok(false);
        };
        let (Some(sources), Some(target), Some(zone)) = (
            payload.get("sources").and_then(UiValue::as_list),
            payload.get("target").and_then(UiValue::as_u64),
            payload.get("zone").and_then(UiValue::as_str),
        ) else {
            return Ok(false);
        };
        let zone = match zone {
            "before" => Destination::Before,
            "after" => Destination::After,
            "inside" => Destination::Inside,
            _ => return Ok(false),
        };
        let Some(sources) = sources
            .iter()
            .map(|v| usize::try_from(v.as_u64()?).ok())
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(false);
        };
        document.reparent(&sources, target as usize, zone)
    }

    pub fn project(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        document: &Document,
    ) -> Result<()> {
        let ink = output_color(&self.mount, "match_color")?;
        self.paint.color = output_color(&self.mount, "guide_color")?;
        self.paint.rtl = tree
            .style(self.outline)
            .is_some_and(|style| style.direction == LayoutDirection::Rtl);
        self.paint.rows.clear();
        let view = self.base.tree_view(self.control).expect("mounted Outliner");
        for (address, item) in view.mounted_rows() {
            let Some(key) = view.row_typed_key(item) else {
                continue;
            };
            let Some(info) = view.row_info_by_key(key) else {
                continue;
            };
            if info.depth > 0
                && let Some(slot) = tree.find_by_key(item, "indent-guides")
                && let Some(guides) = view.indent_guides(address)
            {
                self.paint.rows.insert(slot, (info.depth, guides));
            }
            let Some(index) = object_index(key) else {
                continue;
            };
            let object = &document.targets.objects[index];
            for (name, enabled) in [
                ("editor.rename", document.can_rename(index)),
                ("editor.delete", document.can_delete(&[index])),
            ] {
                tree.set_state_attr(item, self.capabilities, name, enabled.then_some("enabled"));
            }
            let bits = [!object.visible, object.locked, object.layer != 1];
            let mount = view.row_mount(address).ok_or("Missing mounted row")?;
            for ((id, field), checked) in [
                ("outline-eye", "hidden"),
                ("outline-lock", "locked"),
                ("outline-layer", "layered"),
            ]
            .into_iter()
            .zip(bits)
            {
                if let Some(path) = mount.local_path(mount.root_instance(), field)
                    && store.get(path).and_then(UiValue::as_bool) != Some(checked)
                {
                    let _ = store.set(path, checked.into());
                }
                if let Some(button) = tree.find_by_key(item, id) {
                    tree.set_pseudo_state(button, PseudoState::CHECKED, checked);
                    if id == "outline-layer" {
                        tree.set_pseudo_state(
                            button,
                            PseudoState::DISABLED,
                            !document.can_change_layer(index),
                        );
                    }
                }
            }
            if let Some(node) = self.row_part(key, "label") {
                let editing = tree.state_attr(item, "data-editing") == Some("true");
                tree.set_control_hidden(node, editing);
                if let Some(matched) = info.matched {
                    let spans = matched.byte_ranges.iter().cloned().map(|range| TextSpan {
                        range,
                        color: Some(ink),
                        weight: Some(FontWeight::SEMI_BOLD),
                        ..Default::default()
                    });
                    if !matches!(tree.kind(node), Some(NodeKind::RichText(old))
                        if old.text == info.row.label && old.spans.iter().cloned().eq(spans.clone()))
                    {
                        tree.node_mut(node)?
                            .set_kind(NodeKind::RichText(Arc::new(RichText {
                                text: info.row.label.clone(),
                                spans: spans.collect(),
                                inline_boxes: Vec::new(),
                            })))?;
                    }
                } else if let Some(NodeKind::RichText(old)) = tree.kind(node)
                    // The template also owns an unstyled span. Clearing that span on
                    // every flush invalidates the retained text and glyph uploads.
                    && old.spans.iter().any(|span| span.weight == Some(FontWeight::SEMI_BOLD) && span.color.is_some())
                {
                    // Keep the authored rich-text node kind so pooled rows remain compatible.
                    tree.node_mut(node)?
                        .set_kind(NodeKind::RichText(Arc::new(RichText {
                            text: info.row.label.clone(),
                            spans: Vec::new(),
                            inline_boxes: Vec::new(),
                        })))?;
                }
            }
        }
        if let Some(sticky) = view.sticky_parent() {
            tree.node_mut(self.sticky_label)?
                .set_text(sticky.label.as_str())?;
            let top = Length::Px(sticky.offset as f32);
            let scale = store
                .surface_environment_path(tree.id(), self.surface, "$env.scale")
                .and_then(|path| store.get(path))
                .and_then(UiValue::as_f64)
                .unwrap_or(1.0) as f32;
            let start = Length::Px((16.0 + INDENT * sticky.depth as f32) * scale);
            if tree.style(self.sticky).is_some_and(|style| {
                style.inset.top != top || style.padding.start != start || style.opacity != 1.0
            }) {
                tree.node_mut(self.sticky)?.edit_style(|style| {
                    style.inset.top = top;
                    style.padding.start = start;
                    style.opacity = 1.0;
                })?;
            }
            tree.set_control_hidden(self.sticky, false);
        } else {
            tree.set_control_hidden(self.sticky, true);
        }
        Ok(())
    }
}

fn accessory(tree: &UiTree, node: NodeId) -> bool {
    successors(Some(node), |node| tree.parent(*node))
        .take_while(|&node| tree.key(node) != Some("outline-row"))
        .any(|node| {
            matches!(
                tree.key(node),
                Some("outline-eye" | "outline-lock" | "outline-layer")
            )
        })
}

#[derive(Default)]
pub(super) struct GuidePaint {
    rows: HashMap<NodeId, (usize, fret_base::IndentGuides)>,
    color: Color,
    rtl: bool,
}

impl PaintOverlay for GuidePaint {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (bounds.width >= 1.0 && self.rows.contains_key(&node)).then_some(bounds)
    }

    fn paint(&mut self, _tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        let (depth, guides) = &self.rows[&context.node];
        let bounds = context.bounds;
        let step = bounds.width / *depth as f32;
        for guide in &guides.spans {
            let from_start = (step * (guide.depth as f32 + 0.5)).clamp(0.0, bounds.width - 1.0);
            let x = if self.rtl {
                bounds.x + bounds.width - from_start - 1.0
            } else {
                bounds.x + from_start
            };
            out.push_quad(
                Rect::new(
                    x,
                    bounds.y + bounds.height * guide.span.start,
                    1.0,
                    bounds.height * (guide.span.end - guide.span.start),
                ),
                self.color,
                Default::default(),
                context.opacity,
                Default::default(),
            );
        }
    }
}

pub(super) fn unavailable(ui: &mut HostedSurface) {
    super::set_label(
        &mut ui.store,
        "editor.status",
        "Object is locked or unavailable",
    );
}

pub(super) fn object_index(key: &RowKey) -> Option<usize> {
    match key {
        RowKey::Uint(id) => usize::try_from(*id).ok(),
        _ => None,
    }
}
