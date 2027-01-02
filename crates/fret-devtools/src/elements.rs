use std::{collections::HashSet, iter::successors, sync::Arc};

use fret_base::{ScrollAnchor, SizeModel, VirtualAxis};
use fret_core::{
    NodeId, NodeKind, NodeStyle, OccupantId, PathId, PointerFilter, UiAction, UiTree,
    layout::{Length, OverflowAnchor, Position},
    semantics::SemanticsFlags,
};
use fret_data::{
    DataStore, UiValue, VirtualRowPoolError,
    patch::{CompiledModule, EnvironmentScope, MountOptions},
    runtime::MountedBundle,
    store::StoreId,
};
use smol_str::SmolStr;

use crate::{
    DevToolsError, DevToolsSkin,
    skin::{Panel, count, register_subtree_occupants, validate_row},
};

const ROW_FIELDS: [&str; 5] = ["label", "depth", "branch", "expanded", "selected"];
const MAX_HIERARCHY_ROWS: usize = 65_536;

/// A logical hierarchy item. `node` is independent of the recycled row's identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementRow {
    pub(crate) node: NodeId,
    pub(crate) occupant: OccupantId,
    pub(crate) depth: usize,
    pub(crate) kind: &'static str,
    pub(crate) key: Option<SmolStr>,
    pub(crate) origin: Option<SmolStr>,
    pub(crate) label: SmolStr,
    pub(crate) branch: bool,
    pub(crate) expanded: bool,
    pub(crate) selected: bool,
}

impl ElementRow {
    /// Subject node represented by this hierarchy row.
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Identity used to detect reuse of the subject's node slot.
    pub const fn occupant(&self) -> OccupantId {
        self.occupant
    }

    /// Nesting level used to indent the row.
    pub const fn depth(&self) -> usize {
        self.depth
    }

    /// Display text derived from the inspected element.
    pub const fn label(&self) -> &SmolStr {
        &self.label
    }

    /// Whether the row has children that can be expanded.
    pub const fn branch(&self) -> bool {
        self.branch
    }

    /// Whether the hierarchy currently exposes the branch's children.
    pub const fn expanded(&self) -> bool {
        self.expanded
    }

    /// Whether the row represents the current inspection target.
    pub const fn selected(&self) -> bool {
        self.selected
    }

    /// Resolve the current source revision only while this row's occupant is live.
    pub fn source_origin(&self, tree: &UiTree) -> Option<SmolStr> {
        if !self.occupant.is_live_in(tree) {
            return None;
        }
        let origin = public_origin(tree, self.node)?;
        Some(smol_str::format_smolstr!("{origin}"))
    }

    fn values(&self) -> [UiValue; ROW_FIELDS.len()] {
        [
            self.label.clone().into(),
            count(self.depth),
            self.branch.into(),
            self.expanded.into(),
            self.selected.into(),
        ]
    }
}

struct Entry {
    row: ElementRow,
    parent: Option<usize>,
}

type PendingNode = (NodeId, Option<usize>, usize);

struct HierarchyRow<'a> {
    occupant: OccupantId,
    depth: usize,
    kind: &'static str,
    key: Option<&'a str>,
    origin: Option<fret_core::NodeDebugOrigin<'a>>,
    branch: bool,
    expanded: bool,
}

impl HierarchyRow<'_> {
    fn matches(&self, row: &ElementRow) -> bool {
        self.occupant == row.occupant
            && self.depth == row.depth
            && self.kind == row.kind
            && self.key == row.key.as_deref()
            && self.branch == row.branch
            && self.expanded == row.expanded
            && match (self.origin, row.origin.as_deref()) {
                (None, None) => true,
                (Some(origin), Some(cached)) => origin_matches_str(origin, cached),
                _ => false,
            }
    }

    fn into_element(self, selected: Option<OccupantId>) -> ElementRow {
        let mut label = element_label(self.kind, self.key);
        let origin = self
            .origin
            .map(|origin| smol_str::format_smolstr!("{origin}"));
        if let Some(origin_text) = &origin {
            label = smol_str::format_smolstr!("{label} · {origin_text}");
        }
        ElementRow {
            node: self.occupant.node(),
            occupant: self.occupant,
            depth: self.depth,
            kind: self.kind,
            key: self.key.map(SmolStr::from),
            origin,
            label,
            branch: self.branch,
            expanded: self.expanded,
            selected: selected == Some(self.occupant),
        }
    }
}

fn origin_matches_str(origin: fret_core::NodeDebugOrigin<'_>, cached: &str) -> bool {
    struct StrEq<'a> {
        rest: &'a str,
        matched: bool,
    }

    impl std::fmt::Write for StrEq<'_> {
        fn write_str(&mut self, part: &str) -> std::fmt::Result {
            if self.matched {
                if let Some(rest) = self.rest.strip_prefix(part) {
                    self.rest = rest;
                } else {
                    self.matched = false;
                }
            }
            Ok(())
        }
    }

    let mut matcher = StrEq {
        rest: cached,
        matched: true,
    };
    let _ = std::fmt::write(&mut matcher, format_args!("{origin}"));
    matcher.matched && matcher.rest.is_empty()
}

#[derive(Default)]
pub(crate) struct Elements {
    rows: Vec<ElementRow>,
    search_entries: Vec<Entry>,
    pending: Vec<PendingNode>,
    query: SmolStr,
    selected_label: Option<SmolStr>,
    revision: Option<u64>,
    source_revision: u64,
}

impl Elements {
    pub fn rows(&self) -> &[ElementRow] {
        &self.rows
    }

    pub fn selected_label(&self) -> Option<&SmolStr> {
        self.selected_label.as_ref()
    }

    pub fn toggle(&mut self, occupant: OccupantId, collapsed: &mut HashSet<OccupantId>) {
        if self
            .rows
            .iter()
            .any(|row| row.occupant == occupant && row.branch)
        {
            if !collapsed.remove(&occupant) {
                collapsed.insert(occupant);
            }
            self.revision = None;
        }
    }

    pub fn select(&mut self, previous: Option<OccupantId>, selected: Option<OccupantId>) {
        self.selected_label = None;
        for row in self
            .rows
            .iter_mut()
            .filter(|row| Some(row.occupant) == previous || Some(row.occupant) == selected)
        {
            row.selected = Some(row.occupant) == selected;
            if row.selected {
                self.selected_label = Some(row.label.clone());
            }
        }
    }

    pub fn hierarchy_matches(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        collapsed: &HashSet<OccupantId>,
    ) -> bool {
        // An overflow loses the candidate IDs. Walk only the inspected hierarchy and
        // compare its inputs before replacing any rows or touching the row pool.
        let searching = !self.query.trim().is_empty();
        let mut visible = self.rows.iter();
        let mut search = self.search_entries.iter();
        let same = hierarchy_rows(tree, surface, collapsed, searching, &mut self.pending).all(
            |(row, _)| {
                let cached = if searching {
                    search.next().map(|entry| &entry.row)
                } else {
                    visible.next()
                };
                cached.is_some_and(|cached| row.matches(cached))
            },
        );
        same && if searching {
            search.next().is_none()
        } else {
            visible.next().is_none()
        }
    }

    pub fn sync(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        selected: Option<OccupantId>,
        revision: u64,
        query: &str,
        collapsed: &HashSet<OccupantId>,
    ) -> bool {
        if self.revision == Some(revision)
            && self.query == query
            && self.source_revision == tree.node_source_revision()
        {
            return false;
        }
        let query_changed = self.query != query;
        self.revision = Some(revision);
        self.source_revision = tree.node_source_revision();
        self.query = query.into();
        let query = query.trim().to_lowercase();
        let searching = !query.is_empty();
        let rows = hierarchy_rows(tree, surface, collapsed, searching, &mut self.pending);
        self.rows.clear();
        self.search_entries.clear();
        self.selected_label = None;
        if searching {
            self.search_entries.extend(rows.map(|(row, parent)| Entry {
                row: row.into_element(selected),
                parent,
            }));
            let mut included = vec![false; self.search_entries.len()];
            for (index, entry) in self.search_entries.iter().enumerate().rev() {
                included[index] |= entry.row.label.to_lowercase().contains(&query)
                    || node_label(entry.row.node).to_lowercase().contains(&query);
                if included[index]
                    && let Some(parent) = entry.parent
                {
                    included[parent] = true;
                }
            }
            for (entry, include) in self.search_entries.iter().zip(included) {
                if include {
                    if entry.row.selected {
                        self.selected_label = Some(entry.row.label.clone());
                    }
                    self.rows.push(entry.row.clone());
                }
            }
        } else {
            self.search_entries.shrink_to_fit();
            for (row, _) in rows {
                let element = row.into_element(selected);
                if element.selected {
                    self.selected_label = Some(element.label.clone());
                }
                self.rows.push(element);
            }
        }
        query_changed
    }
}

fn hierarchy_rows<'a>(
    tree: &'a UiTree,
    surface: NodeId,
    collapsed: &'a HashSet<OccupantId>,
    searching: bool,
    pending: &'a mut Vec<PendingNode>,
) -> impl Iterator<Item = (HierarchyRow<'a>, Option<usize>)> {
    pending.clear();
    pending.push((surface, None, 0));
    let mut index = 0;
    std::iter::from_fn(move || {
        while index < MAX_HIERARCHY_ROWS
            && let Some((node, parent, depth)) = pending.pop()
        {
            if is_debug_root(tree, node) {
                continue;
            }
            let Some((kind, occupant)) = tree.kind(node).zip(tree.occupant_id(node)) else {
                continue;
            };
            let expanded = searching || !collapsed.contains(&occupant);
            let layers = (node == surface).then(|| {
                tree.layers()
                    .paint_order_in(surface)
                    .map(|layer| layer.root)
                    .filter(|&root| !is_debug_root(tree, root))
            });
            let mut children = tree
                .children(node)
                .iter()
                .copied()
                .filter(|&child| tree.layer_surface(child).is_none() && !is_debug_root(tree, child))
                .chain(layers.into_iter().flatten())
                .peekable();
            let branch = children.peek().is_some();
            if expanded {
                let start = pending.len();
                pending.extend(children.map(|child| (child, Some(index), depth + 1)));
                pending[start..].reverse();
            }
            index += 1;
            return Some((
                HierarchyRow {
                    occupant,
                    depth,
                    kind: kind_label(kind),
                    origin: public_origin(tree, node),
                    key: public_key(tree, node),
                    branch,
                    expanded: branch && expanded,
                },
                parent,
            ));
        }
        None
    })
}

pub(crate) fn is_debug_root(tree: &UiTree, node: NodeId) -> bool {
    tree.authored_semantics(node)
        .is_some_and(|sem| sem.flags.contains(SemanticsFlags::DEBUG_OVERLAY))
}

pub(crate) fn is_subject(tree: &UiTree, surface: NodeId, node: NodeId) -> bool {
    tree.kind(node).is_some()
        && successors(Some(node), |&node| {
            tree.layer_surface(node).or_else(|| tree.parent(node))
        })
        .take_while(|&id| !is_debug_root(tree, id))
        .any(|id| id == surface)
}

pub(crate) fn node_label(node: NodeId) -> String {
    format!("{node:?}")
}

pub(crate) fn public_origin(tree: &UiTree, node: NodeId) -> Option<fret_core::NodeDebugOrigin<'_>> {
    (!tree.semantic_flags(node).contains(SemanticsFlags::SECRET))
        .then(|| tree.node_debug_origin(node))
        .flatten()
}

fn public_key(tree: &UiTree, node: NodeId) -> Option<&str> {
    tree.key(node)
        .filter(|_| !tree.semantic_flags(node).contains(SemanticsFlags::SECRET))
}

fn element_label(kind: &str, key: Option<&str>) -> SmolStr {
    key.map_or_else(
        || kind.into(),
        |key| smol_str::format_smolstr!("{kind} #{key}"),
    )
}

#[cfg(feature = "workbench-inspector")]
pub(crate) fn fallback_label(tree: &UiTree, node: NodeId) -> Option<SmolStr> {
    Some(element_label(
        kind_label(tree.kind(node)?),
        public_key(tree, node),
    ))
}

fn kind_label(kind: &NodeKind) -> &'static str {
    match kind {
        NodeKind::Box => "box",
        NodeKind::Text(_) => "text",
        NodeKind::RichText(_) => "rich-text",
        NodeKind::Icon(_) => "icon",
        NodeKind::Sprite { .. } => "sprite",
        NodeKind::Viewport { .. } => "viewport",
        NodeKind::RenderSlot { .. } => "render-slot",
        NodeKind::Custom { .. } => "custom-material",
    }
}

/// An element action captured while both the rendered row and subject were live.
#[derive(Debug)]
pub struct GuardedElementAction {
    action: UiAction,
    row: OccupantId,
    subject: OccupantId,
}

struct ResidentRow {
    mount: MountedBundle,
    fields: [PathId; ROW_FIELDS.len()],
    subject: Option<OccupantId>,
    top: Option<f32>,
    visible: bool,
}

pub(crate) struct ElementRows {
    module: Arc<CompiledModule>,
    component: SmolStr,
    slots: Vec<ResidentRow>,
    store: StoreId,
    canvas: NodeId,
    viewport: NodeId,
    row_height: f32,
    capacity: usize,
    canvas_height: Option<f32>,
}

impl ElementRows {
    pub fn mount(
        tree: &mut UiTree,
        store: &mut DataStore,
        panel: &Panel,
        skin: &DevToolsSkin,
    ) -> Result<Self, DevToolsError> {
        if skin.row_capacity == 0 || !skin.row_height.is_finite() || skin.row_height <= 0.0 {
            return Err(DevToolsError::RowGeometry);
        }
        let viewport = panel.parts.element_viewport(tree)?;
        let component = panel
            .mount
            .resolve_entry_template(panel.parts.panel, &skin.element_row)
            .unwrap_or(&skin.element_row);
        let canvas = tree.spawn_child(
            panel.parts.element_rows,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.flex_shrink = 0.0;
                style.overflow_anchor = OverflowAnchor::None;
                style.pointer_filter = PointerFilter::IgnoreSelf;
            }),
        )?;
        let mut rows = Self {
            module: skin.module.clone(),
            component: component.into(),
            slots: Vec::new(),
            store: store.id(),
            canvas,
            viewport,
            row_height: skin.row_height,
            capacity: skin.row_capacity,
            canvas_height: None,
        };
        if let Err(error) = rows.add_slot(tree, store, &mut |_| {}) {
            let _ = tree.remove_subtree(canvas);
            return Err(error);
        }
        Ok(rows)
    }

    pub(crate) fn component(&self) -> &str {
        &self.component
    }

    pub(crate) fn viewport(&self) -> NodeId {
        self.viewport
    }

    pub(crate) fn viewport_extent(&self, tree: &UiTree) -> f32 {
        tree.scroll_viewport_rect(self.viewport)
            .map(|rect| rect.height)
            .filter(|&height| height > 0.0)
            .or_else(|| match tree.style(self.viewport)?.height {
                Length::Px(height) if height > 0.0 => Some(height),
                _ => None,
            })
            .unwrap_or(self.row_height)
    }

    pub(crate) fn register_occupants(&self, tree: &UiTree, mut register: impl FnMut(OccupantId)) {
        register_subtree_occupants(tree, self.canvas, &mut register);
    }

    fn add_slot(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        on_panel_occupant: &mut impl FnMut(OccupantId),
    ) -> Result<(), DevToolsError> {
        let mut mount = self.module.mount_row_template(
            tree,
            store,
            &self.component,
            MountOptions::default().with(|options| {
                options.environment = EnvironmentScope::Shared(tree.interaction_root(self.canvas));
                options.track_changes = true;
            }),
        )?;
        let root = mount.root();
        let result = (|| {
            validate_row(tree, &mount)?;
            let mut paths = [PathId(0); ROW_FIELDS.len()];
            for (path, name) in paths.iter_mut().zip(ROW_FIELDS) {
                *path = mount
                    .state_path(None, name)
                    .filter(|&path| {
                        store
                            .inspect_path(path)
                            .is_some_and(|field| field.writable())
                    })
                    .ok_or(DevToolsError::InvalidPort(name))?;
            }
            tree.append_child(self.canvas, root)?;
            tree.set_control_hidden(root, true);
            Ok(paths)
        })();
        match result {
            Ok(fields) => {
                register_subtree_occupants(tree, root, on_panel_occupant);
                self.slots.push(ResidentRow {
                    mount,
                    fields,
                    subject: None,
                    top: None,
                    visible: false,
                });
                Ok(())
            }
            Err(error) => {
                mount.unmount(tree, store);
                Err(error)
            }
        }
    }

    pub fn sync(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        rows: &[ElementRow],
        reset_scroll: bool,
        reveal_index: Option<usize>,
        mut on_panel_occupant: impl FnMut(OccupantId),
    ) -> Result<bool, DevToolsError> {
        let axis = VirtualAxis::new(
            rows.len(),
            1,
            SizeModel::Uniform(f64::from(self.row_height)),
        )
        .ok_or(DevToolsError::RowGeometry)?;
        let extent = self.viewport_extent(tree);
        let [x, offset] = tree.scroll_offset(self.viewport);
        let desired_offset = if reset_scroll {
            0.0
        } else if let Some(index) = reveal_index {
            let top = axis.prefix(index);
            let bottom = top + f64::from(self.row_height);
            let extent = f64::from(extent);
            let current = f64::from(offset);
            let max_offset = (axis.total_size() - extent).max(0.0);
            if top < current {
                top.clamp(0.0, max_offset)
            } else if bottom > current + extent {
                (bottom - extent).clamp(0.0, max_offset)
            } else {
                current.clamp(0.0, max_offset)
            }
        } else {
            f64::from(offset)
        };
        let frame = axis.begin_frame(desired_offset, f64::from(extent), ScrollAnchor::Start);
        let plan = axis.plan(&frame, 0, &[], &[]);
        let visible_end = plan
            .visible
            .start
            .saturating_add(plan.visible.len().min(self.capacity))
            .min(rows.len());
        let visible = plan.visible.start..visible_end;
        while self.slots.len() < visible.len() {
            self.add_slot(tree, store, &mut on_panel_occupant)?;
        }

        let projected = &rows[visible.clone()];
        for slot in &mut self.slots {
            if slot
                .subject
                .is_some_and(|subject| !projected.iter().any(|row| row.occupant == subject))
            {
                slot.mount.hard_reset_state(tree, store)?;
                let root = slot.mount.root();
                tree.retire_occupant(root);
                if let Some(occupant) = tree.occupant_id(root) {
                    on_panel_occupant(occupant);
                }
                tree.set_control_hidden(root, true);
                slot.subject = None;
                slot.top = None;
                slot.visible = false;
            }
        }
        let canvas_height = axis.total_size() as f32;
        if self.canvas_height.map(f32::to_bits) != Some(canvas_height.to_bits()) {
            tree.node_mut(self.canvas)?
                .edit_style(|style| style.height = Length::Px(canvas_height))?;
            self.canvas_height = Some(canvas_height);
        }
        for (index, row) in visible.clone().zip(projected) {
            let slot_index = self
                .slots
                .iter()
                .position(|slot| slot.subject == Some(row.occupant))
                .or_else(|| self.slots.iter().position(|slot| slot.subject.is_none()))
                .ok_or(VirtualRowPoolError::Detached)?;
            let slot = &mut self.slots[slot_index];
            let mut changed = slot.subject != Some(row.occupant);
            for (path, value) in slot.fields.into_iter().zip(row.values()) {
                changed |= store.set(path, value);
            }
            let root = slot.mount.root();
            if changed {
                slot.mount.flush(tree, store)?;
                let delta = slot.mount.take_delta(store);
                for &node in &delta.spawned {
                    register_subtree_occupants(tree, node, &mut on_panel_occupant);
                }
            }
            let top = axis.prefix(index) as f32;
            if slot.top.map(f32::to_bits) != Some(top.to_bits()) {
                tree.node_mut(root)?.edit_style(|style| {
                    style.position = Position::Absolute;
                    style.inset.top = Length::Px(top);
                    style.inset.start = Length::Px(0.0);
                    style.width = Length::Percent(100.0);
                    style.height = Length::Px(self.row_height);
                    style.overflow_anchor = OverflowAnchor::None;
                    style.pointer_filter = PointerFilter::IgnoreSelf;
                })?;
                slot.top = Some(top);
            }
            if !slot.visible {
                tree.set_control_hidden(root, false);
                slot.visible = true;
            }
            slot.subject = Some(row.occupant);
        }
        let target_scroll = plan.scroll_offset as f32;
        if target_scroll != offset {
            let _ = tree.set_scroll_offset(self.viewport, [x, target_scroll]);
        }
        let committed = tree.scroll_offset(self.viewport)[1];
        let revealed = reveal_index.is_some() && (committed - target_scroll).abs() <= 0.5;
        Ok(revealed)
    }

    fn slot_for_source(&self, tree: &UiTree, source: NodeId) -> Option<&ResidentRow> {
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.mount.is_live_node(source))?;
        (tree.parent(slot.mount.root()) == Some(self.canvas) && tree.is_available(source))
            .then_some(slot)
    }

    pub fn target(&self, tree: &UiTree, source: NodeId) -> Option<OccupantId> {
        self.slot_for_source(tree, source)?.subject
    }

    pub fn guard_action(
        &self,
        tree: &UiTree,
        store: &DataStore,
        action: UiAction,
    ) -> Option<GuardedElementAction> {
        if store.id() != self.store || action.surface().tree() != tree.id() {
            return None;
        }
        let UiAction::Trigger { source, .. } = action else {
            return None;
        };
        let slot = self.slot_for_source(tree, source)?;
        Some(GuardedElementAction {
            row: tree.occupant_id(slot.mount.root())?,
            subject: slot.subject.filter(|subject| subject.is_live_in(tree))?,
            action,
        })
    }

    pub fn validate_action(
        &self,
        tree: &UiTree,
        guarded: GuardedElementAction,
    ) -> Option<UiAction> {
        let UiAction::Trigger { source, .. } = guarded.action else {
            return None;
        };
        let slot = self.slot_for_source(tree, source)?;
        (guarded.row.node() == slot.mount.root()
            && guarded.row.is_live_in(tree)
            && guarded.subject.is_live_in(tree)
            && slot.subject == Some(guarded.subject))
        .then_some(guarded.action)
    }

    pub fn row_root(&self, node: NodeId) -> Option<NodeId> {
        Some(self.row_mount(node)?.root())
    }

    pub fn row_node(&self, node: NodeId, handle: &str) -> Option<NodeId> {
        self.row_mount(node)?.named_node(handle)
    }

    fn row_mount(&self, node: NodeId) -> Option<&MountedBundle> {
        self.slots
            .iter()
            .find(|slot| slot.subject.is_some_and(|subject| subject.node() == node))
            .map(|slot| &slot.mount)
    }

    pub fn resident_slots(&self) -> usize {
        self.slots.len()
    }

    pub fn unmount(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        for mut slot in self.slots.drain(..) {
            slot.mount.unmount(tree, store);
        }
        let _ = tree.remove_subtree(self.canvas);
    }
}

#[cfg(all(test, feature = "workbench-inspector"))]
#[test]
fn source_rows_and_inspector_resolve_the_live_occupant() {
    use crate::workbench::inspector::InspectorSnapshot;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let module =
        fret_data::parse_blueprint("@fret(1)\nexport component Main() {\n  frame &tank {}\n}")
            .unwrap();
    let module = module.compile(&[]).unwrap();
    let bundle = module.bundle().unwrap();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let id = mount.named_node("tank").unwrap();
    let mut elements = Elements::default();
    elements.sync(&tree, mount.root(), None, 0, "", &HashSet::new());
    let row = elements.rows().iter().find(|row| row.node == id).unwrap();
    let expected = "Main(&tank) @ src/blueprint.fret:3:3";
    assert_eq!(row.source_origin(&tree).as_deref(), Some(expected));
    assert!(row.label.contains(expected));
    let mut snapshot = InspectorSnapshot::new(0, Default::default());
    snapshot.inspect_node(&tree, id);
    assert_eq!(snapshot.source_origin(), Some(expected));
    let bare = fret_data::runtime::FretBundle::from_fretb(
        module.fretb_bytes().unwrap(),
        &Default::default(),
    )
    .unwrap();
    mount
        .reload(&bare, "Main", &mut tree, &mut store, Default::default())
        .unwrap();
    assert_eq!(mount.named_node("tank"), Some(id));
    assert!(mount.node_debug_origin(id).is_none());
    assert!(tree.node_source_span(id).is_none());
    assert!(row.source_origin(&tree).is_none());
    snapshot.inspect_node(&tree, id);
    assert!(snapshot.source_origin().is_none());
    elements.sync(&tree, mount.root(), None, 0, "", &HashSet::new());
    let row = elements.rows().iter().find(|row| row.node == id).unwrap();
    assert_eq!(snapshot.node_label(), Some(row.label.as_str()));
    assert!(!row.label.contains(" @ "));
}

#[test]
fn hierarchy_row_matches_structured_key_containing_separator() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let child = tree
        .spawn_child(root, NodeKind::Box, Default::default())
        .unwrap();
    tree.node_mut(child)
        .unwrap()
        .set_key("left · right")
        .unwrap();
    let collapsed = HashSet::new();
    let mut elements = Elements::default();
    elements.sync(&tree, root, None, 1, "", &collapsed);
    assert!(elements.hierarchy_matches(&tree, root, &collapsed));
    // Changing key must be detected cleanly even with ` · ` present.
    tree.node_mut(child)
        .unwrap()
        .set_key("left · other")
        .unwrap();
    assert!(!elements.hierarchy_matches(&tree, root, &collapsed));
}
