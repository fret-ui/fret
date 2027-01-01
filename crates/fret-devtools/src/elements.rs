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
    skin::{Panel, count, validate_row},
};

const ROW_FIELDS: [&str; 5] = ["label", "depth", "branch", "expanded", "selected"];

/// A logical hierarchy item. `node` is independent of the recycled row's identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementRow {
    pub(crate) node: NodeId,
    pub(crate) occupant: OccupantId,
    pub(crate) depth: usize,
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
        let origin = tree.node_debug_origin(self.node)?;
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
        let label = if self.origin.is_some() {
            row.label
                .rsplit_once(" · ")
                .map_or(row.label.as_str(), |(label, _)| label)
        } else {
            row.label.as_str()
        };
        self.occupant == row.occupant
            && self.depth == row.depth
            && self.branch == row.branch
            && self.expanded == row.expanded
            && match self.key {
                Some(key) => {
                    label
                        .strip_prefix(self.kind)
                        .and_then(|suffix| suffix.strip_prefix(" #"))
                        == Some(key)
                }
                None => label == self.kind,
            }
    }

    fn into_element(self, selected: Option<OccupantId>) -> ElementRow {
        let mut label = element_label(self.kind, self.key);
        if let Some(origin) = self.origin {
            label = smol_str::format_smolstr!("{label} · {origin}");
        }
        ElementRow {
            node: self.occupant.node(),
            occupant: self.occupant,
            depth: self.depth,
            label,
            branch: self.branch,
            expanded: self.expanded,
            selected: selected == Some(self.occupant),
        }
    }
}

#[derive(Default)]
pub(crate) struct Elements {
    rows: Vec<ElementRow>,
    search_entries: Vec<Entry>,
    pending: Vec<PendingNode>,
    query: SmolStr,
    revision: Option<u64>,
    source_revision: u64,
}

impl Elements {
    pub fn rows(&self) -> &[ElementRow] {
        &self.rows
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
        for row in self
            .rows
            .iter_mut()
            .filter(|row| Some(row.occupant) == previous || Some(row.occupant) == selected)
        {
            row.selected = Some(row.occupant) == selected;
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
            self.rows.extend(
                self.search_entries
                    .iter()
                    .zip(included)
                    .filter(|&(_, include)| include)
                    .map(|(entry, _)| entry.row.clone()),
            );
        } else {
            self.rows
                .extend(rows.map(|(row, _)| row.into_element(selected)));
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
        while let Some((node, parent, depth)) = pending.pop() {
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
                    origin: tree.node_debug_origin(node),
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
        };
        if let Err(error) = rows.add_slot(tree, store) {
            let _ = tree.remove_subtree(canvas);
            return Err(error);
        }
        Ok(rows)
    }

    pub(crate) fn component(&self) -> &str {
        &self.component
    }

    fn add_slot(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<(), DevToolsError> {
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
                self.slots.push(ResidentRow {
                    mount,
                    fields,
                    subject: None,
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
    ) -> Result<(), DevToolsError> {
        let axis = VirtualAxis::new(
            rows.len(),
            1,
            SizeModel::Uniform(f64::from(self.row_height)),
        )
        .ok_or(DevToolsError::RowGeometry)?;
        let extent = tree
            .scroll_viewport_rect(self.viewport)
            .map(|rect| rect.height)
            .filter(|&height| height > 0.0)
            .or_else(|| match tree.style(self.viewport)?.height {
                Length::Px(height) if height > 0.0 => Some(height),
                _ => None,
            })
            .unwrap_or(self.row_height);
        let [x, offset] = tree.scroll_offset(self.viewport);
        let frame = axis.begin_frame(
            if reset_scroll { 0.0 } else { f64::from(offset) },
            f64::from(extent),
            ScrollAnchor::Start,
        );
        let plan = axis.plan(&frame, 0, &[], &[]);
        if plan.visible.len() > self.capacity {
            return Err(VirtualRowPoolError::Capacity(self.capacity).into());
        }
        while self.slots.len() < plan.visible.len() {
            self.add_slot(tree, store)?;
        }

        let projected = &rows[plan.visible.clone()];
        for slot in &mut self.slots {
            if slot
                .subject
                .is_some_and(|subject| !projected.iter().any(|row| row.occupant == subject))
            {
                slot.mount.hard_reset_state(tree, store)?;
                tree.retire_occupant(slot.mount.root());
                tree.set_control_hidden(slot.mount.root(), true);
                slot.subject = None;
            }
        }
        tree.node_mut(self.canvas)?
            .edit_style(|style| style.height = Length::Px(axis.total_size() as f32))?;
        for (index, row) in plan.visible.clone().zip(projected) {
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
                let _ = slot.mount.take_delta(store);
            }
            tree.node_mut(root)?.edit_style(|style| {
                style.position = Position::Absolute;
                style.inset.top = Length::Px(axis.prefix(index) as f32);
                style.inset.start = Length::Px(0.0);
                style.width = Length::Percent(100.0);
                style.height = Length::Px(self.row_height);
                style.overflow_anchor = OverflowAnchor::None;
                style.pointer_filter = PointerFilter::IgnoreSelf;
            })?;
            tree.set_control_hidden(root, false);
            slot.subject = Some(row.occupant);
        }
        if (plan.scroll_offset as f32) != offset {
            let _ = tree.set_scroll_offset(self.viewport, [x, plan.scroll_offset as f32]);
        }
        Ok(())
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
