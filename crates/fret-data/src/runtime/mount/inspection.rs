use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use fret_core::{NodeId, PathId, PseudoState, UiTree};
use fret_loader::{
    OP_HAS_SLOT, OP_IS_PROVIDED, OP_LOAD_CONTAINER, OP_LOAD_CONTEXT, OP_LOAD_EXTERN, OP_LOAD_I18N,
    OP_LOAD_PARAM, OP_LOAD_PSEUDO_STATE, OP_LOAD_SCROLL_CAN_SCROLL, OP_LOAD_SCROLL_PROGRESS,
    OP_LOAD_STATE, OP_LOAD_TOKEN,
};
use fret_render::Rect;
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    BundleError, DataStore, MountedBundle, Retained, UiValue, WriteTarget, build::VirtualWindow,
    ports, rom, style,
};
use crate::{
    ValueKey,
    patch::{VirtualAdapterSnapshot, VirtualAxis, VirtualItemKey},
};

/// Zero-allocation read-only projection of one active `@virtual` viewport.
pub struct VirtualViewportSummary<'a> {
    container: NodeId,
    adapter: &'a str,
    window: &'a VirtualWindow,
    snapshot: &'a VirtualAdapterSnapshot,
    nodes: &'a super::Slots<Retained>,
    tree: &'a UiTree,
    viewport_size: [f32; 2],
    row_axis: Option<usize>,
}

impl std::fmt::Debug for VirtualViewportSummary<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VirtualViewportSummary")
            .field("container", &self.container)
            .field("adapter", &self.adapter)
            .field("total_count", &self.total_count())
            .field("visible", &self.visible())
            .field("mounted_row_count", &self.mounted_row_count())
            .finish()
    }
}

impl<'a> VirtualViewportSummary<'a> {
    /// Returns the retained scroll container node owning this `@virtual` window.
    pub fn container(&self) -> NodeId {
        self.container
    }

    /// Returns the adapter extern name backing this `@virtual` window.
    pub fn adapter(&self) -> &'a str {
        self.adapter
    }

    /// Returns the provider generation pinned by the active snapshot.
    pub fn provider_generation(&self) -> u64 {
        self.snapshot.generation()
    }

    /// Returns the snapshot revision currently projected onto this viewport.
    pub fn snapshot_revision(&self) -> u64 {
        self.snapshot.revision()
    }

    /// Returns a monotonic version that advances whenever this viewport's projected geometry,
    /// measurements, or adapter revision changes.
    pub fn geometry_version(&self) -> u64 {
        self.window.geometry.geometry_version()
    }

    /// Reports whether this `@virtual` window projects a two-dimensional cell grid.
    pub fn is_two_dimensional(&self) -> bool {
        self.window.budget.columns.is_some()
    }

    /// Reports whether this viewport resolves horizontal inline coordinates in RTL direction.
    pub fn is_rtl(&self) -> bool {
        self.window.geometry.is_rtl()
    }

    /// Returns the primary row scroll axis (`Some(0)` horizontal, `Some(1)` vertical).
    pub fn row_axis(&self) -> Option<usize> {
        self.row_axis
    }

    /// Returns the total logical item count in the adapter snapshot.
    pub fn total_count(&self) -> usize {
        self.snapshot.row_count()
    }

    /// Returns the committed visible row index range.
    pub fn visible(&self) -> Range<usize> {
        self.snapshot.visible()
    }

    /// Reports whether logical row `index` belongs to a frozen, sticky, or pinned band.
    pub fn is_pinned_or_sticky(&self, index: usize) -> bool {
        index < self.window.budget.frozen_rows
            || self
                .snapshot
                .as_window()
                .and_then(|window| window.axis(VirtualAxis::Row))
                .is_some_and(|axis| {
                    axis.sticky.binary_search(&index).is_ok()
                        || axis.pinned.binary_search(&index).is_ok()
                })
    }

    /// Returns the number of currently mounted rows in this window.
    pub fn mounted_row_count(&self) -> usize {
        self.window.rows.len()
    }

    /// Visits each live, public mounted row root without allocating.
    pub fn visit_mounted_rows(&self, mut visit: impl FnMut(usize, &ValueKey, NodeId)) {
        for row in &self.window.rows {
            if let Some(root) = self.row_root_node(row) {
                let key = match &row.occupant.key {
                    VirtualItemKey::Row(key) | VirtualItemKey::Cell { row: key, .. } => key,
                };
                visit(row.occupant.row, key, root);
            }
        }
    }

    /// Returns the retained row root node for logical index `index` if currently mounted.
    pub fn row_node(&self, index: usize) -> Option<NodeId> {
        if self.is_two_dimensional() {
            return None;
        }
        let slot = self
            .window
            .rows
            .binary_search_by_key(&index, |row| row.occupant.row)
            .ok()?;
        self.row_root_node(&self.window.rows[slot])
    }

    /// Reports whether `node` is a mounted row root managed by this `@virtual` window.
    pub fn is_virtual_row_node(&self, node: NodeId) -> bool {
        self.window
            .rows
            .iter()
            .any(|row| self.row_root_node(row) == Some(node))
    }

    /// Returns the stable logical key at `index`, using mounted rows before querying the snapshot.
    pub fn row_key(&self, index: usize) -> Option<ValueKey> {
        if index >= self.total_count() {
            return None;
        }
        if !self.is_two_dimensional()
            && let Ok(slot) = self
                .window
                .rows
                .binary_search_by_key(&index, |row| row.occupant.row)
        {
            return Some(match &self.window.rows[slot].occupant.key {
                VirtualItemKey::Row(key) | VirtualItemKey::Cell { row: key, .. } => key.clone(),
            });
        }
        if let Some(key) = self.snapshot.key_at(index) {
            return Some(key.clone());
        }
        self.snapshot
            .as_window()?
            .key_at(VirtualAxis::Row, index)
            .ok()
            .flatten()
    }

    /// Returns estimated or measured logical bounds `[x0, y0, x1, y1]` for logical index `index`
    /// in container content coordinates using full `f64` precision (avoiding `f32` loss at huge
    /// scroll offsets and honoring horizontal RTL mirroring).
    pub fn item_bounds_f64(&self, index: usize) -> Option<[f64; 4]> {
        if index >= self.total_count() {
            return None;
        }
        let start =
            self.window
                .geometry
                .offset_for_inspection(self.snapshot, VirtualAxis::Row, index)?;
        let extent = f64::from(self.window.geometry.size_for_inspection(
            self.snapshot,
            VirtualAxis::Row,
            index,
        )?);
        match self.row_axis {
            Some(1) => Some([0.0, start, f64::from(self.viewport_size[0]), start + extent]),
            Some(0) if self.is_rtl() => {
                let right = f64::from(self.viewport_size[0]) - start;
                let left = right - extent;
                Some([left, 0.0, right, f64::from(self.viewport_size[1])])
            }
            Some(0) => Some([start, 0.0, start + extent, f64::from(self.viewport_size[1])]),
            _ => None,
        }
    }

    /// Returns estimated or measured logical bounds for logical index `index` in container
    /// content coordinates, suitable for unrealized accessibility stubs.
    pub fn item_rect(&self, index: usize) -> Option<Rect> {
        let [x0, y0, x1, y1] = self.item_bounds_f64(index)?;
        Some(Rect::new(
            x0 as f32,
            y0 as f32,
            (x1 - x0) as f32,
            (y1 - y0) as f32,
        ))
    }

    fn row_root_node(&self, row: &super::build::VirtualRow) -> Option<NodeId> {
        self.nodes.range(row.nodes.clone()).find_map(|retained| {
            (retained.parent == self.window.parent
                && !retained.exiting
                && !retained.secret
                && self.tree.parent(retained.node) == Some(self.container))
            .then_some(retained.node)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StyleOrigin {
    Skin,
    Inline,
    Caller,
    Mod,
}

impl StyleOrigin {
    fn name(self) -> &'static str {
        match self {
            Self::Skin => "skin",
            Self::Inline => "inline",
            Self::Caller => "caller",
            Self::Mod => "mod",
        }
    }
}

#[derive(PartialEq)]
pub(super) struct PropertySample {
    pub(super) key: SmolStr,
    pub(super) name: SmolStr,
    pub(super) published: PublishedValue,
}

const _: () = assert!(size_of::<PropertySample>() <= 96);

// The mutable traversal stack is deliberately separate from the retained value.
// A frame-relative read is used only for immutable, source-free resting slots.
#[derive(PartialEq)]
pub(super) enum PublishedReads {
    None,
    Global(u32),
    Frame(usize, u32),
    Local(u32),
    Many(Box<PropertyReads>),
}

// Keep the traversal stack and retired sample buffers across flushes. The
// stack can spill independently when guards nest more than four levels deep.
#[derive(Default)]
pub(super) struct ReadScratch {
    pub(super) guards: PropertyReads,
    pub(super) pool: ReadPool,
}

#[derive(Default)]
pub(super) struct ReadPool(SmallVec<[Box<PropertyReads>; 1]>);

impl ReadPool {
    pub(super) fn recycle(&mut self, reads: PublishedReads) {
        if let PublishedReads::Many(mut buf) = reads
            && self.0.len() < 64
        {
            buf.clear();
            self.0.push(buf);
        }
    }
}

impl FromIterator<(Option<usize>, u32)> for PublishedReads {
    fn from_iter<I: IntoIterator<Item = (Option<usize>, u32)>>(reads: I) -> Self {
        Self::from_iter_pooled(reads.into_iter(), &mut ReadPool::default())
    }
}

impl PublishedReads {
    pub(super) fn from_iter_pooled(
        mut reads: impl Iterator<Item = (Option<usize>, u32)>,
        pool: &mut ReadPool,
    ) -> Self {
        let Some(first) = reads.next() else {
            return Self::None;
        };
        if let Some(second) = reads.next() {
            let mut buf = pool.0.pop().unwrap_or_default();
            buf.extend([first, second].into_iter().chain(reads));
            return Self::Many(buf);
        }
        match first {
            (Some(frame), dag) => Self::Frame(frame, dag),
            (None, dag) => Self::Global(dag),
        }
    }

    // Controller entries survive successive projections. Reuse the existing
    // guard list when a control is repeatedly sampled under several guards.
    pub(super) fn update(&mut self, reads: impl Iterator<Item = (Option<usize>, u32)>) {
        if let Self::Many(storage) = self {
            storage.clear();
            storage.extend(reads);
        } else {
            *self = reads.collect();
        }
    }

    pub(super) fn expand(&self, frame: usize) -> PropertyReads {
        match self {
            Self::None => PropertyReads::new(),
            Self::Global(dag) => smallvec::smallvec![(None, *dag)],
            Self::Frame(id, dag) => smallvec::smallvec![(Some(*id), *dag)],
            Self::Local(dag) => smallvec::smallvec![(Some(frame), *dag)],
            Self::Many(reads) => (**reads).clone(),
        }
    }
}

// Slots follow first occurrence order, even when a later inline declaration
// replaces a skin winner. Only the dynamic winners need per-node storage.
pub(super) enum SampleSlot {
    Static(PropertySample),
    Dynamic(usize),
}

#[derive(Default)]
pub(super) struct Samples {
    pub(super) slots: Option<Arc<[SampleSlot]>>,
    pub(super) values: Vec<PropertySample>,
}

impl From<Vec<PropertySample>> for Samples {
    fn from(values: Vec<PropertySample>) -> Self {
        Self {
            slots: None,
            values,
        }
    }
}

impl Samples {
    pub(super) fn len(&self) -> usize {
        self.slots
            .as_ref()
            .map_or(self.values.len(), |slots| slots.len())
    }

    pub(super) fn get(&self, i: usize) -> &PropertySample {
        match self.slots.as_ref().map(|slots| &slots[i]) {
            Some(SampleSlot::Static(sample)) => sample,
            Some(SampleSlot::Dynamic(slot)) => &self.values[*slot],
            None => &self.values[i],
        }
    }

    pub(super) fn dynamic_index(&self, i: usize) -> Option<usize> {
        match self.slots.as_ref().map(|slots| &slots[i]) {
            Some(SampleSlot::Static(_)) => None,
            Some(SampleSlot::Dynamic(slot)) => Some(*slot),
            None => Some(i),
        }
    }

    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = &PropertySample> {
        (0..self.len()).map(|i| self.get(i))
    }

    pub(super) fn active_values_match(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self.iter().zip(other.iter()).all(|(a, b)| {
                a.key == b.key
                    && a.published.value == b.published.value
                    && a.published.known == b.published.known
            })
    }

    #[cfg(all(test, feature = "source"))]
    pub(super) fn matches(&self, frame: usize, other: &Self, other_frame: usize) -> bool {
        self.active_values_match(other)
            && self.iter().zip(other.iter()).all(|(a, b)| {
                a.name == b.name
                    && a.published.origin == b.published.origin
                    && a.published.reads.expand(frame) == b.published.reads.expand(other_frame)
            })
    }
}

#[derive(PartialEq)]
pub(super) struct PublishedValue {
    pub(super) value: Option<UiValue>,
    pub(super) origin: StyleOrigin,
    pub(super) reads: PublishedReads,
    pub(super) known: bool,
}

pub(super) struct ControlProperty {
    pub(super) key: SmolStr,
    pub(super) active: bool,
    pub(super) previous: Option<Option<UiValue>>,
    pub(super) published: PublishedValue,
}

pub(super) type PropertyReads = SmallVec<[(Option<usize>, u32); 4]>;

pub(super) struct Origins {
    pub(super) targets: SmallVec<[WriteTarget; 4]>,
    pub(super) native_outputs: SmallVec<[ports::PortSlot; 4]>,
    pub(super) virtual_rows: SmallVec<[usize; 4]>,
    pub(super) theme_schemas: [u64; 4],
    known: bool,
}

impl PublishedValue {
    fn public<'a>(
        &'a self,
        store: &DataStore,
        known: bool,
        paths: &[PathId],
    ) -> Option<&'a UiValue> {
        self.value.as_ref().filter(|_| {
            self.known
                && known
                && paths
                    .iter()
                    .all(|&path| !store.is_diagnostic_redacted(path))
        })
    }
}

impl MountedBundle {
    pub(crate) fn apply_transition_value(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        node: NodeId,
        property: &str,
        value: Option<UiValue>,
    ) -> bool {
        use fret_loader::{
            NULLABLE_TYPE_BIT, TY_ANGLE_ID, TY_COLOR_ID, TY_LENGTH_ID, TY_NUMBER_ID,
            schema::AnimProp,
        };
        let Some(index) = self.live_node_index(node) else {
            return false;
        };
        if tree.is_exiting_snapshot(node) || self.bundle.nodes[index].secret {
            return false;
        }
        let property = crate::schema::canonical_property(&self.bundle.nodes[index].tag, property);
        let property = match property {
            "background" => "bg",
            "text-color" | "text_color" => "color",
            "border-color" => "border_color",
            "box-shadow" => "box_shadow",
            "scale-x" => "scale_x",
            "scale-y" => "scale_y",
            "origin-x" => "origin_x",
            "origin-y" => "origin_y",
            name => name,
        };
        let Some(prop) = AnimProp::from_name(property) else {
            return false;
        };
        let next =
            if let Some(mut value) = value {
                let ty =
                    match prop {
                        AnimProp::Bg | AnimProp::BorderColor | AnimProp::Color | AnimProp::Tint => {
                            TY_COLOR_ID
                        }
                        AnimProp::Rotate
                        | AnimProp::RotateX
                        | AnimProp::RotateY
                        | AnimProp::SkewX
                        | AnimProp::SkewY => TY_ANGLE_ID,
                        AnimProp::X | AnimProp::Y | AnimProp::Perspective => {
                            if let Some(px) = value.as_f64() {
                                value = UiValue::Length(fret_core::layout::Length::Px(px as f32));
                            }
                            TY_LENGTH_ID
                        }
                        AnimProp::Transform | AnimProp::Pivot | AnimProp::BoxShadow => {
                            let Some(ty) = self.bundle.nodes[index].props().iter().rev().find_map(
                                |property| {
                                    (self.bundle.program.string(property.binding.name)
                                        == Some(prop.as_str()))
                                    .then(|| {
                                        self.bundle
                                            .program
                                            .dag(property.binding.dag)
                                            .map(|dag| dag.result_ty)
                                    })
                                    .flatten()
                                },
                            ) else {
                                return false;
                            };
                            ty
                        }
                        _ => TY_NUMBER_ID,
                    } | NULLABLE_TYPE_BIT;
                if matches!(ty & !NULLABLE_TYPE_BIT, TY_NUMBER_ID | TY_ANGLE_ID)
                    && let Some(number) = value.as_f64()
                {
                    value = UiValue::F64(number);
                }
                if !super::vm::accepts_ui(
                    &self.bundle.program,
                    &super::events::RecordFields(&self.bundle.record_fields),
                    ty,
                    &value,
                ) {
                    return false;
                }
                Some((prop, ty, value))
            } else {
                None
            };
        match next {
            Some(next) => {
                let values = self
                    .bundle
                    .lifecycle
                    .tables
                    .transition_values
                    .entry(node)
                    .or_default();
                if let Some(current) = values.iter_mut().find(|(key, _, _)| *key == prop) {
                    if *current == next {
                        return false;
                    }
                    *current = next;
                } else {
                    values.push(next);
                }
            }
            None => {
                use std::collections::hash_map::Entry;
                let Entry::Occupied(mut entry) =
                    self.bundle.lifecycle.tables.transition_values.entry(node)
                else {
                    return false;
                };
                let values = entry.get_mut();
                let Some(position) = values.iter().position(|(key, _, _)| *key == prop) else {
                    return false;
                };
                values.remove(position);
                if values.is_empty() {
                    entry.remove();
                }
            }
        }
        self.refresh_transition_node(tree, store, index).is_ok()
    }
    #[doc(hidden)]
    pub fn visit_pending_control_bindings(
        &self,
        store: &DataStore,
        include: impl FnMut(NodeId, &str) -> bool,
        visit: impl FnMut(NodeId),
    ) {
        if self.host.store == store.id()
            && let Some(dirty) = &self.bundle.lifecycle.invalidation
        {
            dirty.pending_controls(store, include, visit);
        }
    }

    pub(super) fn control_binding_readers<'a>(
        &'a self,
        nodes: impl Iterator<Item = &'a Retained>,
    ) -> rustc_hash::FxHashMap<PathId, BTreeSet<(NodeId, SmolStr)>> {
        let mut readers = rustc_hash::FxHashMap::<_, BTreeSet<_>>::default();
        for node in nodes {
            let controller = node.captures_control_properties();
            let mut register = |key: SmolStr, reads: PropertyReads| {
                for path in self.property_reads(reads).1 {
                    readers
                        .entry(path)
                        .or_default()
                        .insert((node.node, key.clone()));
                }
            };
            for prop in node.props() {
                if prop.directive.is_some() {
                    continue;
                }
                let Some(name) = prop.binding.property_name(&self.bundle.program) else {
                    continue;
                };
                // Ordinary ancestors can also invalidate a descendant controller's target.
                if !controller && !matches!(name, "disabled" | "display") {
                    continue;
                }
                let mut reads: PropertyReads = node
                    .gates
                    .iter()
                    .chain(&prop.guards)
                    .map(|guard| (Some(guard.instance), guard.dag))
                    .collect();
                reads.push((Some(node.prop_instance(prop)), prop.binding.dag));
                register(style::property_key(&node.tag, name), reads);
            }
            for property in self
                .bundle
                .lifecycle
                .tables
                .control_properties
                .get(&node.node)
                .into_iter()
                .flatten()
            {
                register(
                    property.key.clone(),
                    property.published.reads.expand(node.instance),
                );
            }
        }
        readers
    }

    pub(crate) fn property_is_bound(&self, id: NodeId, name: &str) -> bool {
        self.node_index(id).is_some_and(|index| {
            let node = &self.bundle.nodes[index];
            node.props()
                .iter()
                .rev()
                .find(|prop| {
                    prop.binding
                        .property_name(&self.bundle.program)
                        .is_some_and(|key| {
                            style::property_matches(&node.tag, key, name)
                                || style::property_matches(&node.tag, name, key)
                        })
                })
                .is_some_and(|prop| {
                    super::rom::literal(&self.bundle.program, prop.binding.dag).is_none()
                })
        })
    }

    pub(crate) fn control_property_names(&self, id: NodeId) -> impl Iterator<Item = &str> + '_ {
        let captured = self.bundle.lifecycle.tables.properties.get(&id);
        let control = self
            .bundle
            .lifecycle
            .tables
            .control_properties
            .get(&id)
            .filter(|_| captured.is_none());
        captured
            .into_iter()
            .flat_map(Samples::iter)
            .map(|sample| sample.key.as_str())
            .chain(
                control
                    .into_iter()
                    .flatten()
                    .filter(|sample| sample.active)
                    .map(|sample| sample.key.as_str()),
            )
            .chain(
                self.deferred_display(id)
                    .into_iter()
                    .flat_map(style::InitialPlan::names),
            )
    }
    pub(crate) fn virtual_row(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<(&str, u64, &crate::patch::VirtualItemKey)> {
        let row = self.virtual_row_root(tree, node)?;
        Some((&row.adapter, row.generation, &row.occupant.key))
    }

    fn virtual_row_root(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<&super::build::VirtualRowRoot> {
        let index = self.live_node_index(node)?;
        let parent = self.bundle.nodes[index]
            .parent
            .map_or(self.bundle.root, |index| self.bundle.nodes[index].node);
        (self.host.tree == tree.id() && tree.parent(node) == Some(parent)).then_some(())?;
        self.bundle.virtual_row_roots.get(&index)
    }

    /// Returns the region occupied by a live virtual cell in its owning tree.
    pub fn virtual_cell_region(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<crate::patch::VirtualRegion> {
        self.virtual_row_root(tree, node)?.region
    }

    pub(crate) fn node_write_bindings(
        &self,
        node: NodeId,
    ) -> impl Iterator<Item = fret_core::WriteBinding> + '_ {
        self.live_node_index(node)
            .into_iter()
            .flat_map(|index| &self.bundle.nodes[index].writebacks)
            .filter_map(|(_, channel)| self.resolve_channel(channel))
    }

    pub(crate) fn leased_write_scope(
        &self,
        tree: &UiTree,
        store: &DataStore,
        source: NodeId,
        lease: crate::patch::VirtualRowLease,
        path: PathId,
    ) -> Option<crate::patch::VirtualWriteScope> {
        (store.id() == self.host.store
            && self
                .node_write_bindings(source)
                .any(|binding| binding.path() == path))
        .then_some(())?;
        let row = self.virtual_row_root(tree, lease.occupant().node())?;
        let snapshot = self.host.virtual_adapters.get(&row.adapter)?.as_window()?;
        let fields = &snapshot.item(row.occupant.row, row.occupant.column)?.fields;
        crate::patch::VirtualWriteScope::capture(
            store,
            lease,
            &row.occupant.key,
            fields,
            (source, tree.occupant_epoch(source)?.get(), path),
        )
    }

    /// Returns the published snapshot when this node has a single virtual provider.
    pub fn virtual_viewport_snapshot(
        &self,
        node: NodeId,
    ) -> Option<&super::VirtualAdapterSnapshot> {
        let index = self.live_node_index(node)?;
        let mut adapters = self.bundle.virtual_budgets.get(&index)?.keys();
        let adapter = adapters.next()?;
        if adapters.next().is_some() {
            return None;
        }
        self.host.virtual_adapters.get(adapter)
    }

    /// Visits every live `@virtual` viewport in this mount without allocating.
    pub fn visit_virtual_viewports(
        &self,
        tree: &UiTree,
        mut visit: impl FnMut(VirtualViewportSummary<'_>),
    ) {
        if self.bundle.root == NodeId::default()
            || self.host.tree != tree.id()
            || self.bundle.virtual_windows.is_empty()
        {
            return;
        }
        for (adapter, windows) in &self.bundle.virtual_windows {
            let Some(snapshot) = self.host.virtual_adapters.get(adapter) else {
                continue;
            };
            for window in windows {
                let Some(parent_index) = window.parent else {
                    continue;
                };
                let container = self.bundle.nodes[parent_index].node;
                if tree.kind(container).is_none() || self.bundle.nodes[parent_index].exiting {
                    continue;
                }
                let viewport_size = tree
                    .scroll_viewport_rect(container)
                    .or_else(|| tree.local_bounds(container))
                    .map_or([0.0; 2], |rect| [rect.width, rect.height]);
                let mapping = window.scroll_axes(&self.bundle.nodes, tree);
                let row_axis = mapping
                    .mapping_axes()
                    .iter()
                    .position(|axis| *axis == Some(crate::patch::VirtualAxis::Row));
                visit(VirtualViewportSummary {
                    container,
                    adapter: adapter.as_str(),
                    window,
                    snapshot,
                    nodes: &self.bundle.nodes,
                    tree,
                    viewport_size,
                    row_axis,
                });
            }
        }
    }

    /// Returns the public row key of the nearest enclosing authored loop.
    pub fn authored_row_key(&self, store: &DataStore, node: NodeId) -> Option<u64> {
        self.ensure_mounted(store).ok()?;
        let mut instance = self.bundle.nodes[self.live_node_index(node)?].instance;
        loop {
            let frame = self.bundle.instances.get(instance)?;
            if let Some(inputs) = &frame.loop_inputs {
                let &(dag, crate::ValueKey::U64(key)) = inputs.row_key.as_ref()? else {
                    return None;
                };
                let (known, paths) =
                    self.property_reads(smallvec::smallvec![(Some(instance), dag)]);
                return (known
                    && paths
                        .iter()
                        .all(|&path| !store.is_diagnostic_redacted(path)))
                .then_some(key);
            }
            instance = frame.caller?.0;
        }
    }

    /// Captures active declarations for one inspected occupant, including on untracked mounts.
    pub fn inspect_style(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        node: Option<NodeId>,
    ) -> Result<(), BundleError> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store).map_err(BundleError::Sandbox)?;
        let occupant = node
            .filter(|&id| self.tag(id).is_some())
            .and_then(|id| tree.occupant_id(id));
        if self.bundle.lifecycle.tables.inspected_node == occupant {
            return Ok(());
        }
        let previous =
            std::mem::replace(&mut self.bundle.lifecycle.tables.inspected_node, occupant);
        if !self.host.inputs.capture_properties
            && let Some(previous) = previous
        {
            self.bundle
                .lifecycle
                .tables
                .properties
                .remove(&previous.node());
        }
        if let Some(occupant) = occupant {
            self.capture_inspected_node(tree, store, occupant.node())?;
        }
        self.finish_control_update(store);
        Ok(())
    }

    /// Returns the last published public value for a property on a tracked node or host control.
    pub fn active_property(&self, store: &DataStore, id: NodeId, name: &str) -> Option<&UiValue> {
        if self.host.store != store.id() {
            return None;
        }
        let published = self.active_sample(id, name)?;
        let (known, paths) = self.property_reads(
            published
                .reads
                .expand(self.bundle.nodes[self.node_index(id)?].instance),
        );
        published.public(store, known, &paths)
    }

    /// Returns the lexical provider of a property that reads a single supplied context.
    pub fn property_context_provider(
        &self,
        tree: &UiTree,
        node: NodeId,
        name: &str,
    ) -> Option<fret_core::OccupantId> {
        if self.host.tree != tree.id() || !self.is_live_node(node) {
            return None;
        }
        let reads = self
            .active_sample(node, name)?
            .reads
            .expand(self.bundle.nodes[self.node_index(node)?].instance);
        let [(instance, dag)] = reads.as_slice() else {
            return None;
        };
        let dag = self.bundle.program.dag(*dag)?;
        let mut sources = dag.sources();
        let source = sources.next()?;
        if source.opcode != OP_LOAD_CONTEXT || sources.next().is_some() {
            return None;
        }
        let slot = source.a;
        let frame = &self.bundle.instances[self.value_slot(*instance, OP_LOAD_CONTEXT, slot).0?];
        if !frame.provided.contains(&slot) {
            return None;
        }
        let provider = frame
            .live_bindings
            .iter()
            .find_map(|binding| match binding {
                super::LiveBinding::Context {
                    slot: target,
                    theme_parent,
                    ..
                } if *target == slot => *theme_parent,
                _ => None,
            })?;
        let provider = self.bundle.nodes.get(provider)?;
        (!provider.exiting)
            .then(|| tree.occupant_id(provider.node))
            .flatten()
    }

    pub(super) fn published_presence(&self, index: usize) -> Option<bool> {
        // The verified property sample is already projected when the replacement's
        // Store paths are still being assigned. Compare those two published samples.
        let node = &self.bundle.nodes[index];
        let sample = self.active_sample(node.node, node.tag_spec(self)?.presence_property()?)?;
        sample
            .known
            .then_some(sample.value.as_ref()?.as_bool())
            .flatten()
    }

    pub(super) fn candidate_property(
        &self,
        previous: Option<&super::reload::PriorState<'_>>,
        store: &DataStore,
        id: NodeId,
        name: &str,
    ) -> Option<&UiValue> {
        let published = self.active_sample(id, name)?;
        self.candidate_sample(previous, store, id, published)
    }

    pub(super) fn candidate_sample<'a>(
        &self,
        previous: Option<&super::reload::PriorState<'_>>,
        store: &DataStore,
        id: NodeId,
        published: &'a PublishedValue,
    ) -> Option<&'a UiValue> {
        let origins = self.walk_property_reads(
            &mut published
                .reads
                .expand(self.bundle.nodes[self.node_index(id)?].instance),
        );
        let public = origins.known
            && origins.targets.into_iter().all(|target| {
                let path = match target {
                    WriteTarget::Extern(path) => Some(path),
                    _ => previous.and_then(|previous| {
                        super::reload::prior_diagnostic_path(self, previous, target)
                    }),
                };
                path.is_none_or(|path| !store.is_diagnostic_redacted(path))
            });
        published.public(store, public, &[])
    }

    pub(crate) fn a11y_wins_hidden(&self, id: NodeId) -> bool {
        self.bundle
            .lifecycle
            .tables
            .properties
            .get(&id)
            .is_some_and(|samples| {
                samples
                    .iter()
                    .rev()
                    .find(|sample| matches!(sample.key.as_str(), "a11y" | "aria-hidden"))
                    .is_some_and(|sample| sample.key == "a11y")
            })
    }

    fn active_sample(&self, id: NodeId, name: &str) -> Option<&PublishedValue> {
        let tag = self.tag(id)?;
        self.bundle
            .lifecycle
            .tables
            .properties
            .get(&id)
            .and_then(|samples| {
                samples
                    .iter()
                    .find(|sample| style::property_matches(tag, name, &sample.key))
            })
            .map(|sample| &sample.published)
            .or_else(|| {
                self.bundle
                    .lifecycle
                    .tables
                    .control_properties
                    .get(&id)?
                    .iter()
                    .find(|property| {
                        property.active && style::property_matches(tag, name, &property.key)
                    })
                    .map(|property| &property.published)
            })
    }

    /// Reports whether the mount has an active declaration even when its value is unavailable.
    pub fn has_active_property(&self, id: NodeId, name: &str) -> bool {
        let Some(tag) = self.tag(id) else {
            return false;
        };
        if let Some(plan) = self.deferred_display(id) {
            return plan
                .names()
                .any(|key| style::property_matches(tag, name, key));
        }
        self.bundle
            .lifecycle
            .tables
            .properties
            .get(&id)
            .is_some_and(|samples| {
                samples
                    .iter()
                    .any(|sample| style::property_matches(tag, name, &sample.key))
            })
            || self
                .bundle
                .lifecycle
                .tables
                .control_properties
                .get(&id)
                .is_some_and(|properties| {
                    properties.iter().any(|property| {
                        property.active && style::property_matches(tag, name, &property.key)
                    })
                })
    }

    /// Returns the last evaluated property name, value, origin and reactive reads.
    /// Private or diagnostically redacted values are omitted.
    pub fn style_trace<'a>(
        &'a self,
        tree: &UiTree,
        store: &'a DataStore,
        node: NodeId,
    ) -> Option<impl Iterator<Item = (&'a str, Option<&'a UiValue>, &'static str, Vec<PathId>)>>
    {
        self.check_owner(tree, store).ok()?;
        self.ensure_mounted(store).ok()?;
        tree.kind(node)?;
        self.tag(node)?;
        if tree.is_exiting_snapshot(node) {
            return None;
        }
        let samples = self
            .bundle
            .lifecycle
            .tables
            .preview_properties
            .get(&node)
            .or_else(|| self.bundle.lifecycle.tables.properties.get(&node))?;
        let frame = self.bundle.nodes[self.node_index(node)?].instance;
        Some(samples.iter().map(move |sample| {
            let (known, dependencies) = self.property_reads(sample.published.reads.expand(frame));
            let value = sample.published.public(store, known, &dependencies);
            (
                sample.name.as_str(),
                value,
                sample.published.origin.name(),
                dependencies.into_vec(),
            )
        }))
    }

    fn property_reads(&self, mut reads: PropertyReads) -> (bool, SmallVec<[PathId; 4]>) {
        let origins = self.walk_property_reads(&mut reads);
        let mut known = origins.known;
        let mut paths: SmallVec<[_; 4]> = origins
            .targets
            .into_iter()
            .filter_map(|target| {
                let path = self.diagnostic_target_path(target);
                known &= path.is_some();
                path
            })
            .collect();
        paths.sort_unstable();
        paths.dedup();
        (known, paths)
    }

    pub(super) fn public_property_sample<'a>(
        &self,
        store: &DataStore,
        frame: usize,
        sample: &'a PropertySample,
    ) -> Option<&'a UiValue> {
        let (known, paths) = self.property_reads(sample.published.reads.expand(frame));
        sample.published.public(store, known, &paths)
    }

    pub(super) fn walk_property_reads(&self, pending: &mut PropertyReads) -> Origins {
        let mut origins = Origins {
            targets: SmallVec::new(),
            native_outputs: SmallVec::new(),
            virtual_rows: SmallVec::new(),
            theme_schemas: [0; 4],
            known: true,
        };
        // Forwarded row-template defaults can cross several component and slot scopes.
        // Common single-property walks must stay allocation-free. Promote
        // once when a structural batch exceeds the inline set.
        let mut inline = SmallVec::<[_; 16]>::new();
        let mut visited = rustc_hash::FxHashSet::default();
        while let Some(key @ (instance, id)) = pending.pop() {
            if inline.len() < inline.inline_size() {
                if inline.contains(&key) {
                    continue;
                }
                inline.push(key);
            } else {
                if visited.is_empty() {
                    visited.extend(inline.iter().copied());
                }
                if !visited.insert(key) {
                    continue;
                }
            }
            pending.extend(
                self.bundle
                    .rom
                    .split_lets(&self.bundle.program, id)
                    .iter()
                    .map(|chunk| (instance, chunk.dag)),
            );
            let Some(dag) = self.bundle.program.dag(id) else {
                origins.known = false;
                continue;
            };
            for source in dag.sources() {
                if source.opcode == OP_LOAD_TOKEN && (2..256).contains(&source.a) {
                    let schema = usize::from(source.a);
                    origins.theme_schemas[schema / 64] |= 1 << (schema % 64);
                }
                let known =
                    self.trace_source(instance, source.opcode, source.a, pending, &mut origins);
                origins.known &= known;
            }
        }
        origins
    }

    pub(super) fn walk_structural_reads(&self, reads: &PropertyReads) -> Origins {
        let mut origins = self.walk_property_reads(&mut reads.clone());
        if !origins.known {
            // An unresolved dependency cannot prove that any of the input
            // frames is independent of its occupant, even for an empty arm.
            origins
                .virtual_rows
                .extend(reads.iter().filter_map(|&(frame, _)| frame));
        }
        origins
    }

    pub(super) fn collect_structure_reads(
        &mut self,
        dags: impl IntoIterator<Item = (usize, u32)>,
    ) -> BTreeSet<WriteTarget> {
        let reads: PropertyReads = dags
            .into_iter()
            .map(|(instance, dag)| (Some(instance), dag))
            .collect();
        let origins = self.walk_structural_reads(&reads);
        self.bundle
            .port_schedule
            .watch_native(origins.native_outputs);
        self.bundle
            .structural_virtual_rows
            .extend(origins.virtual_rows);
        self.extend_structural_theme_schemas(origins.theme_schemas);
        origins.targets.into_iter().collect()
    }

    pub(super) fn extend_structural_theme_schemas(&mut self, schemas: [u64; 4]) {
        for (mask, schemas) in self.bundle.structural_theme_schemas.iter_mut().zip(schemas) {
            *mask |= schemas;
        }
    }

    fn trace_source(
        &self,
        mut instance: Option<usize>,
        opcode: u8,
        slot: u16,
        pending: &mut PropertyReads,
        origins: &mut Origins,
    ) -> bool {
        match opcode {
            OP_LOAD_EXTERN => {
                let Some(path) = self.extern_path(slot) else {
                    return false;
                };
                origins.targets.push(WriteTarget::Extern(path));
                return true;
            }
            OP_LOAD_CONTAINER | OP_LOAD_SCROLL_PROGRESS | OP_LOAD_SCROLL_CAN_SCROLL => {
                origins.virtual_rows.extend(instance);
                return true;
            }
            OP_LOAD_TOKEN | OP_LOAD_PSEUDO_STATE | OP_LOAD_I18N | OP_IS_PROVIDED | OP_HAS_SLOT => {
                return true;
            }
            OP_LOAD_PARAM | OP_LOAD_STATE | OP_LOAD_CONTEXT => {}
            _ => return false,
        }
        instance = self.value_slot(instance, opcode, slot).0;
        while let Some(index) = instance {
            let Some(frame) = self.bundle.instances.get(index) else {
                return false;
            };
            if opcode == OP_LOAD_PARAM {
                if let Some(read) = self.bundle.port_schedule.read(index, slot) {
                    match &read.output {
                        ports::Output::Component(binding) => {
                            pending.push((Some(read.instance), binding.dag))
                        }
                        ports::Output::Native(output) => {
                            origins.native_outputs.push((index, slot));
                            origins
                                .targets
                                .extend(output.paths().map(WriteTarget::Extern));
                            pending.extend(
                                output
                                    .reads(self)
                                    .map(|(instance, dag)| (Some(instance), dag)),
                            );
                        }
                    }
                    pending.extend(
                        read.guards
                            .iter()
                            .map(|guard| (Some(guard.instance), guard.dag)),
                    );
                    return true;
                }
                if let Some(loop_inputs) = &frame.loop_inputs
                    && [loop_inputs.item, loop_inputs.index].contains(&Some(slot))
                {
                    if let Some(dag) = loop_inputs.source {
                        pending.push((Some(loop_inputs.parent), dag));
                    } else {
                        origins.virtual_rows.push(loop_inputs.frame);
                    }
                    return true;
                }
                if let Some(actual) = frame.actuals.iter().find(|actual| actual.slot == slot) {
                    pending.push((Some(actual.source), actual.binding.dag));
                    return true;
                }
                if let Some(channel) = frame.channels.get(&slot)
                    && let WriteTarget::Backing {
                        instance: backing,
                        slot,
                    } = channel.target
                {
                    origins.targets.push(channel.target);
                    let owner = &self.bundle.rom.owners[&self.bundle.instances[backing].owner];
                    let Some((_, _, Some(default), _)) =
                        super::build::parameters(&self.bundle.program, owner)
                            .ok()
                            .and_then(|parameters| {
                                parameters.into_iter().find(|&(key, ..)| key == slot)
                            })
                    else {
                        return false;
                    };
                    pending.push((Some(backing), default.dag));
                    return true;
                }
                if frame.host_parameters.contains(&slot) {
                    return true;
                }
            } else if let Some(live) = frame
                .live_bindings
                .iter()
                .copied()
                .find(|binding| binding.target() == Some((opcode, slot)))
            {
                let (origin, _, binding) = live.input(Some(index));
                pending.push((origin, binding.dag));
                return true;
            }
            if opcode == OP_LOAD_PARAM {
                if let Some(parent) = frame.lexical_parent {
                    instance = Some(parent);
                    continue;
                }
                return self.absent_output(index, slot).is_some();
            }
            if opcode == OP_LOAD_STATE {
                let owner = &self.bundle.rom.owners[&frame.owner];
                if let Some(binding) = owner
                    .records
                    .iter()
                    .filter(|record| record.tag == rom::STATE)
                    .flat_map(|record| owner.refs(record))
                    .find(|binding| binding.slot == Some(slot))
                {
                    origins.targets.push(WriteTarget::State {
                        instance: frame.state_scope,
                        slot,
                    });
                    pending.push((Some(index), binding.dag));
                    return true;
                }
            }
            break;
        }
        if opcode == OP_LOAD_STATE {
            for owner in self
                .bundle
                .rom
                .globals
                .iter()
                .map(|id| &self.bundle.rom.owners[id])
            {
                let record = &owner.records[0];
                if matches!(record.tag, rom::STATE | rom::COMPUTED)
                    && let Some(binding) = owner
                        .refs(record)
                        .find(|binding| binding.slot == Some(slot))
                {
                    if record.tag == rom::STATE {
                        // State targets fall back to the shared global slot.
                        origins.targets.push(WriteTarget::State {
                            instance: usize::MAX,
                            slot,
                        });
                    }
                    pending.push((None, binding.dag));
                    return true;
                }
            }
        }
        false
    }

    /// Forces presentation predicates for an authored node until cleared.
    pub fn force_pseudo(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        node: NodeId,
        mask: Option<PseudoState>,
    ) -> Result<bool, BundleError> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store).map_err(BundleError::Sandbox)?;
        let Some(occupant) = tree
            .occupant_id(node)
            .filter(|_| self.tag(node).is_some() && !tree.is_exiting_snapshot(node))
        else {
            return Ok(false);
        };
        let next = mask
            .filter(|mask| !mask.is_empty())
            .map(|mask| (occupant, mask));
        let previous = self.bundle.lifecycle.tables.pseudo_previews.remove(&node);
        self.bundle
            .lifecycle
            .tables
            .pseudo_previews
            .extend(next.map(|preview| (node, preview)));
        if previous != next
            && let Err(error) = self.refresh_pseudo_preview(tree, store)
        {
            self.bundle.lifecycle.tables.pseudo_previews.remove(&node);
            self.bundle
                .lifecycle
                .tables
                .pseudo_previews
                .extend(previous.map(|preview| (node, preview)));
            return Err(error);
        }
        self.finish_control_update(store);
        Ok(true)
    }

    pub(super) fn preview_pseudo(&self, tree: &UiTree, node: NodeId) -> PseudoState {
        self.bundle
            .lifecycle
            .tables
            .pseudo_previews
            .get(&node)
            .filter(|(occupant, _)| occupant.is_live_in(tree))
            .map_or_else(PseudoState::empty, |(_, mask)| *mask)
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use crate::{
        DataStore,
        runtime::{BundleMountOptions, FretBundle, ModArchive},
    };
    use fret_compiler::{CompileOptions, HostTypes, MemoryPackageFs, compile_package};
    use fret_core::UiTree;
    use fret_loader::MountProfile;

    fn app_and_mod(source: &str, patch: &str) -> (FretBundle, ModArchive, HostTypes) {
        let mut fs = MemoryPackageFs::new();
        for (name, source) in [
            ("fret.toml", "[workspace]\nmembers = ['host', 'patch']\n"),
            (
                "host/fret.toml",
                "[package]\nname = 'inspection_app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n",
            ),
            ("host/src/main.fret", source),
            (
                "patch/fret.toml",
                "[package]\nname = 'inspection_patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'inspection_app'\ntarget_version = '>=1.0, <2.0'\n",
            ),
            ("patch/src/main.fret", patch),
        ] {
            fs.insert_text(name, source);
        }
        let app = compile_package(&fs, "host", None, &CompileOptions::default());
        let app_bytes = app.fretb.unwrap_or_else(|| panic!("{:?}", app.diagnostics));
        let bundle = FretBundle::from_fretb(&app_bytes, &MountProfile::default()).unwrap();
        let patch = compile_package(
            &fs,
            "patch",
            None,
            &CompileOptions::default().with_pack_mod(true),
        );
        let bytes = patch
            .fretpak
            .unwrap_or_else(|| panic!("{:?}", patch.diagnostics));
        (
            bundle,
            ModArchive::from_fretpak(&bytes, &MountProfile::default()).unwrap(),
            app.host_types,
        )
    }

    #[test]
    fn bounded_recursion_preserves_survivor_names_and_broadcasts_mod_parts() {
        let compile = |depth| {
            let source = format!(
                r#"@fret(1)
export component App() @max_depth({depth}, remaining as rem) {{
    state snapshot: Int = rem
    col &level(opacity: snapshot == 0 ? 0.125 : 0.25) as export part level: Skin<Paint> {{
        if rem > 0 {{ App() }}
    }}
}}
"#
            );
            app_and_mod(
                &source,
                "@fret(1)\n@mod override App { part level { opacity: 0.75 } }",
            )
        };
        let (bundle, archive, _) = compile(4);
        let (replacement, _, _) = compile(5);
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let options = || BundleMountOptions {
            package: Some("inspection_app"),
            ..Default::default()
        };
        let mut mount = bundle
            .mount("App", &mut tree, &mut store, options())
            .unwrap();
        let survivor_hashes = |mount: &super::MountedBundle| {
            mount
                .bundle
                .rom
                .survivors
                .keys()
                .map(|(_, hash, _)| *hash)
                .collect::<Vec<_>>()
        };
        let levels = |tree: &UiTree, root| {
            std::iter::successors(Some(root), |node| tree.children(*node).first().copied())
                .collect::<Vec<_>>()
        };
        let hashes = survivor_hashes(&mount);
        let original = levels(&tree, mount.named_node("level").unwrap());
        assert_eq!(hashes.len(), 4);
        assert_eq!(original.len(), 4);
        assert_eq!(tree.style(original[3]).unwrap().opacity, 0.125);

        assert!(
            mount
                .mount_mod(&archive, &mut tree, &mut store)
                .unwrap()
                .id
                .is_some()
        );
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(
            original
                .iter()
                .all(|&node| tree.style(node).unwrap().opacity == 0.75)
        );

        mount
            .reload_streaming(&replacement, "App", &mut tree, &mut store, options())
            .unwrap();
        let expanded = levels(&tree, mount.named_node("level").unwrap());
        let expanded_hashes = survivor_hashes(&mount);
        assert_eq!(expanded_hashes.len(), 5);
        assert!(hashes.iter().all(|hash| expanded_hashes.contains(hash)));
        assert_eq!(expanded.len(), 5);
        assert_eq!(expanded[..original.len()], original);
        assert!(
            expanded
                .iter()
                .all(|&node| tree.style(node).unwrap().opacity == 0.75)
        );
    }
}

#[test]
fn published_reads_preserve_full_width_frames_and_guard_order() {
    #[cfg(target_pointer_width = "64")]
    assert_eq!(size_of::<PropertySample>(), 96);
    let reads = [
        (Some(usize::MAX), 7),
        (None, 0),
        (Some(3), 1),
        (Some(42), u32::MAX),
        (Some(1), 9),
        (Some(3), 1),
        (None, 0),
    ];
    for len in 0..=reads.len() {
        let compact: PublishedReads = reads[..len].iter().copied().collect();
        assert_eq!(compact.expand(4).as_slice(), &reads[..len]);
        let mut pool = ReadPool::default();
        pool.recycle(compact);
        let measured = allocation_counter::measure(|| {
            for _ in 0..16 {
                let sample =
                    PublishedReads::from_iter_pooled(reads[..len].iter().copied(), &mut pool);
                if len >= 2 {
                    assert!(
                        matches!(&sample, PublishedReads::Many(buf) if buf.as_slice() == &reads[..len])
                    );
                }
                pool.recycle(sample);
            }
        });
        assert_eq!(measured.bytes_total, 0, "{len} reads: {measured:?}");
    }
}
