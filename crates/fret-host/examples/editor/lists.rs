use std::{collections::HashMap, iter::successors, sync::Arc, time::Duration};

use fret_base::{
    BaseRuntime, ControlEvent, ControlId, ControlInput, ControlInputSnapshot, RowKey, TreeRow,
    TreeView,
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

use super::model::{Destination, Document, SceneObject};
use super::{Result, output_color};

const INDENT: f32 = 12.0;
const DROP_ACTION: &str = "editor.outliner_drop";
pub(super) struct Hierarchy {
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
    revision: Option<u64>,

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
        document: &Document,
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
            revision: None,

            input: None,
            pending_keyboard_follow: None,
            tick: 0,
            view_geometry: None,
            paint: GuidePaint::default(),
        };
        ui.tree.set_control_hidden(sticky, true);
        hierarchy.sync_document(ui, document)?;
        let selection = document.targets.roots.first().map(|&id| (id as u64).into());
        let _ = ui.store.set(
            selection_path,
            UiValue::List(selection.into_iter().collect()),
        );
        hierarchy.flush(&mut ui.tree, &mut ui.store)?;
        Ok(hierarchy)
    }

    pub fn view(&self) -> &TreeView {
        self.base.tree_view(self.control).expect("mounted Outliner")
    }

    #[cfg(test)]
    pub fn row(&self, key: usize) -> Option<NodeId> {
        self.view().row_node_by_key(&RowKey::Uint(key as u64))
    }

    pub fn row_part(&self, key: &RowKey, name: &str) -> Option<NodeId> {
        let mount = self.view().row_mount(&key.focus_key())?;
        mount
            .live_nodes()
            .find(|&node| mount.part(node) == Some(name))
    }

    pub fn sync_document(&mut self, ui: &mut HostedSurface, document: &Document) -> Result<()> {
        if self.revision == Some(document.hierarchy_revision) {
            return Ok(());
        }
        let targets = &document.targets;
        let mut rows = Vec::with_capacity(targets.objects.len());
        let mut pending: Vec<_> = targets.roots.iter().rev().copied().collect();
        let mut locked = Vec::new();
        while let Some(id) = pending.pop() {
            let object = &targets.objects[id];
            let key = RowKey::Uint(id as u64);
            if object.locked {
                locked.push(key.clone());
            }
            let expanded = self
                .view()
                .row(&key.focus_key())
                .map_or(!object.children.is_empty(), |row| row.expanded);
            let mut row = TreeRow::new_typed(key, object.name.as_str());
            row.parent = object.parent.map(|id| RowKey::Uint(id as u64));
            row.expanded = expanded;
            rows.push(row);
            pending.extend(object.children.iter().rev().copied());
        }
        self.base
            .set_tree_view_rows_by_key(&mut ui.tree, &mut ui.store, self.control, rows)?;
        let _ = self
            .base
            .set_tree_view_locked_rows(&mut ui.tree, self.control, locked);
        if let Some(selection) = ui.store.get(self.selection_path).and_then(UiValue::as_list) {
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
        self.revision = Some(document.hierarchy_revision);
        self.view_geometry = None;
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
    ) {
        let Some(state) = self.input.take() else {
            return;
        };
        let previous = self.active_key(&ui.tree).cloned();
        let accessory_click = matches!((event, response.target),
            (InputEvent::PointerDown { .. } | InputEvent::PointerUp { .. }, Some(target))
                if accessory(&ui.tree, target));
        let drop_release = matches!(event, InputEvent::PointerUp { .. })
            && ui.tree.pending_actions().iter().any(|action| {
                matches!(action, UiAction::DragDrop { target, .. } if self.view().row_typed_key(*target).is_some())
            });
        if !accessory_click || drop_release {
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

    pub fn selection_since(&self, previous: Option<&UiValue>) -> Option<(UiValue, Vec<usize>)> {
        let accepted = self.base.state(self.control)?.accepted_value();
        (Some(accepted) != previous).then(|| (accepted.clone(), Self::selection_ids(accepted)))
    }

    fn selection_ids(selection: &UiValue) -> Vec<usize> {
        let mut ids: Vec<_> = selection
            .as_list()
            .unwrap_or_default()
            .iter()
            .filter_map(UiValue::as_u64)
            .filter_map(|key| usize::try_from(key).ok())
            .collect();
        ids.sort_unstable();
        ids
    }

    pub fn semantic(
        &mut self,
        ui: &mut HostedSurface,
        request: SemanticActionRequest,
    ) -> Option<Vec<usize>> {
        self.base.dispatch_semantic(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            SeatId::PRIMARY,
            request,
        )?;
        Some(Self::selection_ids(
            self.base.state(self.control)?.accepted_value(),
        ))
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

    pub fn start_rename(&mut self, ui: &mut HostedSurface, key: &RowKey) {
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
        objects: &[SceneObject],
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
            let Some(object) = object_index(key).and_then(|id| objects.get(id)) else {
                continue;
            };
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
                }
            }
            if let Some(node) = self.row_part(key, "label") {
                let editing = tree.state_attr(item, "data-editing") == Some("true");
                tree.set_control_hidden(node, editing);
                if let Some(matched) = info.matched {
                    let rich = RichText {
                        text: info.row.label.clone(),
                        spans: matched
                            .byte_ranges
                            .iter()
                            .cloned()
                            .map(|range| TextSpan {
                                range,
                                color: Some(ink),
                                weight: Some(FontWeight::SEMI_BOLD),
                                ..Default::default()
                            })
                            .collect(),
                        inline_boxes: Vec::new(),
                    };
                    if !matches!(tree.kind(node), Some(NodeKind::RichText(old)) if **old == rich) {
                        tree.node_mut(node)?
                            .set_kind(NodeKind::RichText(Arc::new(rich)))?;
                    }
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
            let start = Length::Px(16.0 + INDENT * scale * sticky.depth as f32);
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

pub(super) fn object_index(key: &RowKey) -> Option<usize> {
    match key {
        RowKey::Uint(id) => usize::try_from(*id).ok(),
        _ => None,
    }
}
