//! Controller attachment metadata for a verified mount.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use fret_core::UiTree;
use fret_core::input::{CueSpec, HapticKind};
use fret_loader::blake3_64;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use super::{BundleError, DataStore, MountedBundle, NodeId, dirty::Features};
use crate::{
    UiValue,
    patch::{InstanceId, MountDelta, TagSpec},
    schema::READ_ONLY_PROPERTY,
    store::next_id,
};

impl MountedBundle {
    /// Returns the winning authored read-only state, including the `readonly` alias.
    pub fn is_authored_read_only(&self, store: &DataStore, node: NodeId) -> bool {
        self.active_property(store, node, READ_ONLY_PROPERTY)
            .and_then(UiValue::as_bool)
            == Some(true)
    }
}

pub(super) struct ControlChanges {
    instance: InstanceId,
    nodes: FxHashMap<NodeId, u32>,
    candidates: FxHashSet<NodeId>,
    known_portals: FxHashSet<NodeId>,
    known_portals_overflow: bool,
    // Legacy shared handles can drain with &self. All publication writes use get_mut.
    pending: Mutex<Pending>,
    authored_ranks: FxHashMap<usize, usize>,
    reorder_scratch: Vec<(usize, usize)>,
}

// Until the first drain the public spawn set is implicit in the live index.
// Attachment establishes a baseline for controllers without materializing it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Baseline {
    #[default]
    Cold,
    Attached,
    Drained,
}

// The controller observes a projection before the entire batch can commit.
// Keep the public baseline and the actual order history until then. The last
// publication handle either drops on success or returns the rejected delta.
#[derive(Default)]
struct Staged {
    retry: Arc<OnceLock<MountDelta>>,
    baseline: Option<Baseline>,
    acknowledged: FxHashSet<NodeId>,
    controller_removals: FxHashSet<NodeId>,
    structure: StructureChanges,
}

#[derive(Default)]
pub(super) struct Pending {
    baseline: Baseline,
    staged: Option<Box<Staged>>,
    // Base can observe an entering node before its external delivery. If it
    // leaves before delivery, only Base needs the retirement.
    controller_removals: FxHashSet<NodeId>,
    // Late attachment after a public drain can also acknowledge incremental spawns.
    acknowledged: FxHashSet<NodeId>,
    spawned: FxHashSet<NodeId>,
    removed: FxHashSet<NodeId>,
    pub(super) structure: StructureChanges,
    pub(super) changed_properties: FxHashSet<NodeId>,
    pub(super) changed_parts: FxHashSet<NodeId>,
    pub(super) reset_sessions: FxHashSet<NodeId>,
}

const LIVE: u32 = 1 << 31;

#[derive(Debug, Default)]
pub(crate) struct StructureChanges {
    // Each entry carries the baseline and latest state across publications until drain.
    parents: FxHashMap<NodeId, (Option<NodeId>, Option<NodeId>)>,
    // Active slice is `orders[..active_orders]`; tail slots retain inner Vec capacity (`0 B` steady state).
    orders: Vec<(NodeId, Vec<NodeId>, Vec<NodeId>)>,
    active_orders: usize,
    order_index: FxHashMap<NodeId, usize>,
    // A short baseline cannot reorder, even if a later flush grows it. Keep only
    // the latest order in reusable slots for merging into an earlier, longer baseline.
    short_orders: Vec<(NodeId, Vec<NodeId>)>,
    active_short_orders: usize,
    short_order_index: FxHashMap<NodeId, usize>,
    original_positions: FxHashMap<NodeId, usize>,
}

impl StructureChanges {
    pub(super) fn is_empty(&self) -> bool {
        self.parents.is_empty() && self.order_index.is_empty() && self.short_order_index.is_empty()
    }

    pub(super) fn clear_preserving_capacity(&mut self) {
        self.parents.clear();
        self.order_index.clear();
        self.short_order_index.clear();
        for (_, original, current) in &mut self.orders[..self.active_orders] {
            original.clear();
            current.clear();
        }
        self.active_orders = 0;
        for (_, current) in &mut self.short_orders[..self.active_short_orders] {
            current.clear();
        }
        self.active_short_orders = 0;
    }

    pub(super) fn reserve_parent_changes(&mut self, additional: usize) {
        self.parents.reserve(additional);
    }

    pub(super) fn record_parent(
        &mut self,
        child: NodeId,
        original: Option<NodeId>,
        current: Option<NodeId>,
    ) {
        if original != current {
            self.parents.entry(child).or_insert((original, current)).1 = current;
        }
    }

    pub(super) fn record_order(
        &mut self,
        parent: NodeId,
        original: impl Iterator<Item = NodeId> + Clone,
        current: impl Iterator<Item = NodeId> + Clone,
    ) {
        if original.clone().eq(current.clone()) {
            return;
        }
        self.update_order(parent, original, current);
    }

    fn update_order(
        &mut self,
        parent: NodeId,
        original: impl Iterator<Item = NodeId> + Clone,
        current: impl Iterator<Item = NodeId>,
    ) {
        if let Some(&index) = self.order_index.get(&parent) {
            let latest = &mut self.orders[index].2;
            latest.clear();
            latest.extend(current);
            return;
        }
        if let Some(&index) = self.short_order_index.get(&parent) {
            let latest = &mut self.short_orders[index].1;
            latest.clear();
            latest.extend(current);
            return;
        }
        if original.clone().nth(1).is_none() {
            let index = self.active_short_orders;
            self.short_order_index.insert(parent, index);
            self.active_short_orders += 1;
            if index == self.short_orders.len() {
                self.short_orders.push((parent, current.collect()));
            } else {
                let slot = &mut self.short_orders[index];
                slot.0 = parent;
                slot.1.extend(current);
            }
            return;
        }
        let index = self.active_orders;
        self.order_index.insert(parent, index);
        self.active_orders += 1;
        if index == self.orders.len() {
            self.orders
                .push((parent, original.collect(), current.collect()));
        } else {
            let slot = &mut self.orders[index];
            slot.0 = parent;
            slot.1.extend(original);
            slot.2.extend(current);
        }
    }

    pub(crate) fn merge(&mut self, next: Self) {
        for (child, (original, current)) in next.parents {
            self.parents.entry(child).or_insert((original, current)).1 = current;
        }
        // The common first publication can take ownership of the batch without
        // cloning sibling lists. Preserve already-warmed buffers on later drains.
        if self.orders.is_empty() && self.short_orders.is_empty() {
            self.orders = next.orders;
            self.active_orders = next.active_orders;
            self.order_index = next.order_index;
            self.short_orders = next.short_orders;
            self.active_short_orders = next.active_short_orders;
            self.short_order_index = next.short_order_index;
            return;
        }
        for (parent, original, current) in next.orders.into_iter().take(next.active_orders) {
            self.update_order(parent, original.iter().copied(), current.into_iter());
        }
        for (parent, current) in next.short_orders.into_iter().take(next.active_short_orders) {
            self.update_order(parent, std::iter::empty(), current.into_iter());
        }
    }

    pub(crate) fn cancel_unpublished_removal(&mut self, child: NodeId) {
        if self
            .parents
            .get(&child)
            .is_some_and(|&(_, current)| current.is_none())
        {
            self.parents.remove(&child);
            if let Some(pos) = self.short_order_index.remove(&child) {
                self.active_short_orders -= 1;
                self.short_orders.swap(pos, self.active_short_orders);
                if pos != self.active_short_orders {
                    self.short_order_index.insert(self.short_orders[pos].0, pos);
                }
                self.short_orders[self.active_short_orders].1.clear();
            }
            if let Some(pos) = self.order_index.remove(&child) {
                self.active_orders -= 1;
                self.orders.swap(pos, self.active_orders);
                if pos != self.active_orders {
                    self.order_index.insert(self.orders[pos].0, pos);
                }
                self.orders[self.active_orders].1.clear();
                self.orders[self.active_orders].2.clear();
            }
        }
    }

    fn project_into(
        &mut self,
        is_present: impl Fn(NodeId) -> bool,
        is_spawned: impl Fn(NodeId) -> bool,
        delta: &mut MountDelta,
    ) {
        let parents = &self.parents;
        let is_present = |parent| {
            is_present(parent)
                && parents
                    .get(&parent)
                    .is_none_or(|&(_, current)| current.is_some())
        };

        for &(original, current) in parents.values() {
            if original != current {
                if let Some(parent) = original
                    && !is_spawned(parent)
                    && is_present(parent)
                {
                    delta.dirty_parents.push(parent);
                }
                if let Some(parent) = current
                    && !is_spawned(parent)
                    && is_present(parent)
                {
                    delta.dirty_parents.push(parent);
                }
            }
        }
        delta
            .reordered
            .extend(self.orders[..self.active_orders].iter().filter_map(
                |&(parent, ref original, ref current)| {
                    if !is_present(parent)
                        || original == current
                        || original.len().min(current.len()) < 2
                    {
                        return None;
                    }
                    // With no parent changes the two orders are permutations.
                    // Keep the order buffers warm across controller delta drains.
                    if parents.is_empty() && original.len() == current.len() {
                        return Some(parent);
                    }
                    // Entering and departing children affect membership. Compare only
                    // children that the parent owned at both drains to test order.
                    let positions = &mut self.original_positions;
                    positions.clear();
                    positions.extend(original.iter().enumerate().map(|(i, &node)| (node, i)));
                    let retained = current.iter().filter_map(|node| positions.get(node));
                    (!retained.is_sorted()).then_some(parent)
                },
            ));
    }

    fn drain_into(
        &mut self,
        is_present: impl Fn(NodeId) -> bool,
        is_spawned: impl Fn(NodeId) -> bool,
        delta: &mut MountDelta,
    ) {
        self.project_into(is_present, is_spawned, delta);
        self.clear_preserving_capacity();
    }
}

impl Default for ControlChanges {
    fn default() -> Self {
        Self {
            instance: InstanceId(next_id()),
            nodes: FxHashMap::default(),
            candidates: FxHashSet::default(),
            known_portals: FxHashSet::default(),
            known_portals_overflow: false,
            pending: Mutex::default(),
            authored_ranks: FxHashMap::default(),
            reorder_scratch: Vec::new(),
        }
    }
}

impl ControlChanges {
    pub(super) fn pending(&mut self) -> &mut Pending {
        let pending = self
            .pending
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        pending.restore();
        pending
    }

    fn take_delta_into(&self, root: NodeId, delta: &mut MountDelta) {
        let mut guard = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        guard.restore();
        let Pending {
            staged,
            controller_removals: _,
            baseline,
            acknowledged,
            spawned,
            removed,
            structure,
            changed_properties,
            changed_parts,
            reset_sessions,
        } = &mut *guard;
        let initial = std::mem::replace(baseline, Baseline::Drained) != Baseline::Drained;
        let is_spawned = |node| {
            if initial {
                self.nodes.get(&node).is_some_and(|index| index & LIVE != 0)
            } else {
                (!spawned.is_empty() && spawned.contains(&node))
                    || (!acknowledged.is_empty() && acknowledged.contains(&node))
            }
        };
        let present = |node| {
            (removed.is_empty() || !removed.contains(&node))
                && (node == root || self.nodes.contains_key(&node))
        };
        if let Some(stage) = staged.as_mut().filter(|s| s.baseline.is_some()) {
            structure.project_into(present, is_spawned, delta);
            if !structure.is_empty() {
                if stage.structure.is_empty() {
                    std::mem::swap(structure, &mut stage.structure);
                } else {
                    // Resuming suspended bindings can drain twice in one batch.
                    stage.structure.merge(std::mem::take(structure));
                }
            }
        } else {
            structure.drain_into(present, is_spawned, delta);
        }
        let surviving = |node: &NodeId| {
            self.nodes.get(node).is_some_and(|index| index & LIVE != 0) && !is_spawned(*node)
        };
        if !changed_properties.is_empty() {
            delta
                .props_changed
                .extend(changed_properties.drain().filter(surviving));
        }
        if !changed_parts.is_empty() {
            delta
                .parts_changed
                .extend(changed_parts.drain().filter(surviving));
        }
        if !reset_sessions.is_empty() {
            delta
                .sessions_reset
                .extend(reset_sessions.drain().filter(surviving));
        }
        if initial {
            delta.spawned.reserve(self.nodes.len());
            delta.spawned.extend(
                self.nodes
                    .iter()
                    .filter_map(|(&id, &entry)| (entry & LIVE != 0).then_some(id)),
            );
            spawned.clear();
            acknowledged.clear();
        } else {
            delta.spawned.reserve(spawned.len() + acknowledged.len());
            delta.spawned.extend(spawned.drain());
            delta.spawned.extend(acknowledged.drain());
        }
        delta.removed.reserve(removed.len());
        delta.removed.extend(removed.drain());
        for ids in [
            &mut delta.spawned,
            &mut delta.removed,
            &mut delta.props_changed,
            &mut delta.parts_changed,
            &mut delta.sessions_reset,
            &mut delta.dirty_parents,
            &mut delta.reordered,
        ] {
            ids.sort_unstable();
            ids.dedup();
        }
    }

    pub(crate) fn node_index(&self, node: NodeId) -> Option<usize> {
        Some((*self.nodes.get(&node)? & !LIVE) as usize)
    }
}

impl MountedBundle {
    /// Establishes the live attachment baseline without draining the public snapshot.
    #[doc(hidden)]
    pub fn checkpoint_controls(&self) {
        let mut pending = self
            .bundle
            .lifecycle
            .control_changes
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        pending.restore();
        if pending.baseline == Baseline::Cold {
            pending.baseline = Baseline::Attached;
            // Initial properties were already sampled by attachment. Later writes
            // must no longer be coalesced into the initial spawn.
            pending.changed_properties.clear();
        } else {
            let Pending {
                acknowledged,
                spawned,
                ..
            } = &mut *pending;
            acknowledged.extend(spawned.drain());
        }
    }

    /// Drains changes relative to attachment, including store invalidations.
    #[doc(hidden)]
    pub fn take_attached_delta_into(&mut self, store: &mut DataStore, delta: &mut MountDelta) {
        if self.store_id() == store.id() {
            let pending = self.bundle.lifecycle.control_changes.pending();
            if pending.baseline == Baseline::Attached {
                pending.baseline = Baseline::Drained;
            }
            pending.acknowledged.clear();
        }
        self.take_delta_into(store, delta);
        if self.store_id() == store.id() {
            let pending = self.bundle.lifecycle.control_changes.pending();
            if !pending.controller_removals.is_empty() {
                delta.removed.extend(pending.controller_removals.drain());
                delta.removed.sort_unstable();
                delta.removed.dedup();
            }
        }
    }

    /// Stages a controller drain. Return the owned delta to the cell if the
    /// enclosing publication aborts, or drop the handle on successful delivery.
    #[doc(hidden)]
    pub fn stage_attached_delta_into(
        &mut self,
        store: &mut DataStore,
        delta: &mut MountDelta,
    ) -> Arc<OnceLock<MountDelta>> {
        let pending = self.bundle.lifecycle.control_changes.pending();
        let stage = pending.staged.get_or_insert_with(Box::default);
        debug_assert!(stage.baseline.is_none());
        stage.baseline = Some(pending.baseline);
        std::mem::swap(&mut stage.acknowledged, &mut pending.acknowledged);
        std::mem::swap(
            &mut stage.controller_removals,
            &mut pending.controller_removals,
        );
        let retry = Arc::clone(&stage.retry);
        self.take_attached_delta_into(store, delta);
        let pending = self.bundle.lifecycle.control_changes.pending();
        if let Some(stage) = &pending.staged
            && !stage.controller_removals.is_empty()
        {
            delta
                .removed
                .extend(stage.controller_removals.iter().copied());
            delta.removed.sort_unstable();
            delta.removed.dedup();
        }
        retry
    }

    /// Projects the successful controller drain onto the public consumer's
    /// baseline. Only an external receiver needs the full initial snapshot.
    #[doc(hidden)]
    pub fn publish_attached_delta(&self, delta: &mut MountDelta) {
        let changes = &self.bundle.lifecycle.control_changes;
        let pending = changes
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(stage) = pending.staged.as_ref() else {
            return;
        };
        if !stage.controller_removals.is_empty() {
            delta
                .removed
                .retain(|node| !stage.controller_removals.contains(node));
        }
        if stage.baseline == Some(Baseline::Attached) {
            delta.spawned.clear();
            delta.spawned.extend(self.live_nodes());
        } else if !stage.acknowledged.is_empty() {
            delta.spawned.extend(
                stage
                    .acknowledged
                    .iter()
                    .copied()
                    .filter(|&id| self.is_live_node(id)),
            );
        } else {
            return;
        }
        delta.spawned.sort_unstable();
        delta.spawned.dedup();
        let surviving = |node: &NodeId| delta.spawned.binary_search(node).is_err();
        delta.props_changed.retain(surviving);
        delta.parts_changed.retain(surviving);
        delta.sessions_reset.retain(surviving);
        delta.dirty_parents.retain(surviving);
    }

    pub(crate) fn coalesce_unmount(&mut self) {
        // Host containers can have external children even before the first drain.
        let ControlChanges { nodes, pending, .. } = &mut self.bundle.lifecycle.control_changes;
        let pending = pending.get_mut().unwrap_or_else(PoisonError::into_inner);
        let host = |index: u32| self.bundle.nodes[(index & !LIVE) as usize].host_container;
        pending.restore();
        if pending.baseline != Baseline::Drained {
            // The final public delta reports only host containers when the
            // initial snapshot was never drained, even after Base attached.
            pending.baseline = Baseline::Cold;
            pending.acknowledged.clear();
            pending.acknowledged.extend(
                nodes
                    .iter()
                    .filter_map(|(&id, &index)| host(index).then_some(id)),
            );
        } else {
            pending.spawned.extend(pending.acknowledged.drain());
        }
        pending
            .spawned
            .retain(|id| !nodes.get(id).is_some_and(|&index| host(index)));
    }

    pub(crate) fn record_session_reset(&mut self) {
        let changes = &mut self.bundle.lifecycle.control_changes;
        changes
            .pending
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .reset_sessions
            .extend(changes.nodes.keys().copied());
    }

    /// Identifies this attachment across structural updates and compatible reloads.
    pub fn root_instance(&self) -> InstanceId {
        self.bundle.lifecycle.control_changes.instance
    }

    /// Validates the live tree and store that own this mount.
    pub fn check_control_owner(&self, tree: &UiTree, store: &DataStore) -> Result<(), BundleError> {
        self.check_owner(tree, store)
    }

    /// Enumerates authored nodes available for controller attachment, excluding exit snapshots.
    pub fn live_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.bundle
            .lifecycle
            .control_changes
            .nodes
            .iter()
            .filter_map(|(&node, &index)| (index & LIVE != 0).then_some(node))
    }

    /// Enumerates live control roots, parts, editors and other watched sites.
    #[doc(hidden)]
    pub fn control_candidates(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.bundle
            .lifecycle
            .control_changes
            .candidates
            .iter()
            .copied()
            .filter(|&id| self.is_live_node(id))
    }

    /// Whether this authored node participates in controller discovery.
    #[doc(hidden)]
    pub fn is_control_candidate(&self, node: NodeId) -> bool {
        self.bundle
            .lifecycle
            .control_changes
            .candidates
            .contains(&node)
    }

    /// Number of authored nodes currently participating in controller discovery.
    #[doc(hidden)]
    pub fn control_candidate_count(&self) -> usize {
        self.bundle.lifecycle.control_changes.candidates.len()
    }

    /// Appends every node in `spawned` that is a live control candidate.
    /// When `sorted` is true and `spawned` is far larger than the sparse
    /// candidate set, intersects from the candidate side via binary search.
    #[doc(hidden)]
    pub fn collect_spawned_control_candidates(
        &self,
        spawned: &[NodeId],
        sorted: bool,
        out: &mut SmallVec<[NodeId; 8]>,
    ) {
        let candidates = &self.bundle.lifecycle.control_changes.candidates;
        if candidates.is_empty() || spawned.is_empty() {
            return;
        }
        if sorted && spawned.len() > 64 && spawned.len() > candidates.len().saturating_mul(8) {
            let start = out.len();
            for &id in candidates {
                if spawned.binary_search(&id).is_ok() {
                    out.push(id);
                }
            }
            out[start..].sort_unstable();
        } else {
            out.extend(spawned.iter().copied().filter(|id| candidates.contains(id)));
        }
    }

    /// Whether this mount has ever registered or currently holds portal placements.
    #[doc(hidden)]
    pub fn may_have_portal_placements(&self) -> bool {
        let changes = &self.bundle.lifecycle.control_changes;
        changes.known_portals_overflow
            || !changes.known_portals.is_empty()
            || !self.bundle.lifecycle.tables.portal_bindings.is_empty()
    }

    /// Visits removed nodes that may have registered controlled portal placements.
    #[doc(hidden)]
    pub fn for_each_removed_portal_candidate(
        &self,
        removed: &[NodeId],
        sorted: bool,
        mut visit: impl FnMut(NodeId),
    ) {
        if removed.is_empty() {
            return;
        }
        let changes = &self.bundle.lifecycle.control_changes;
        if changes.known_portals_overflow {
            for &id in removed {
                visit(id);
            }
            return;
        }
        let bindings = &self.bundle.lifecycle.tables.portal_bindings;
        let known_count = changes.known_portals.len() + bindings.len();
        if known_count == 0 {
            return;
        }
        if sorted && removed.len() > 64 && removed.len() > known_count.saturating_mul(8) {
            let mut matched = SmallVec::<[NodeId; 8]>::new();
            for &id in changes.known_portals.iter().chain(bindings.keys()) {
                if removed.binary_search(&id).is_ok() {
                    matched.push(id);
                }
            }
            matched.sort_unstable();
            matched.dedup();
            for id in matched {
                visit(id);
            }
        } else {
            for &id in removed {
                if changes.known_portals.contains(&id) || bindings.contains_key(&id) {
                    visit(id);
                }
            }
        }
    }

    /// Reports whether the mount currently owns an authored node for interaction.
    pub fn is_live_node(&self, node: NodeId) -> bool {
        self.live_node_index(node).is_some()
    }

    pub(crate) fn node_index(&self, node: NodeId) -> Option<usize> {
        self.bundle.lifecycle.control_changes.node_index(node)
    }

    pub(super) fn live_node_index(&self, node: NodeId) -> Option<usize> {
        let index = *self.bundle.lifecycle.control_changes.nodes.get(&node)?;
        (index & LIVE != 0).then_some((index & !LIVE) as usize)
    }

    /// Returns the tag of a node available for controller attachment.
    pub fn live_tag(&self, node: NodeId) -> Option<&str> {
        Some(
            self.bundle
                .nodes
                .get(self.live_node_index(node)?)?
                .tag
                .as_str(),
        )
    }

    /// Returns the authored part name of a node available for controller attachment.
    pub fn live_part(&self, node: NodeId) -> Option<&str> {
        self.bundle
            .nodes
            .get(self.live_node_index(node)?)?
            .part_name
            .as_deref()
    }

    /// Returns the part role a live `wraps headless::*` control root declares for itself.
    pub fn live_self_part(&self, node: NodeId) -> Option<&str> {
        self.bundle
            .nodes
            .get(self.live_node_index(node)?)?
            .self_part
            .as_deref()
    }

    pub(super) fn record_control_node(&mut self, node: NodeId, index: usize, live: bool) {
        let changes = &mut self.bundle.lifecycle.control_changes;
        let entry = index as u32 | if live { LIVE } else { 0 };
        let was_live = changes
            .nodes
            .insert(node, entry)
            .is_some_and(|old| old & LIVE != 0);
        if live == was_live {
            return;
        }
        let changes = changes.pending();
        if live {
            if !changes.controller_removals.is_empty() && changes.controller_removals.remove(&node)
            {
                changes.acknowledged.insert(node);
                changes.changed_parts.insert(node);
                changes.reset_sessions.insert(node);
            } else if !changes.removed.is_empty() && changes.removed.remove(&node) {
                changes.changed_parts.insert(node);
                changes.reset_sessions.insert(node);
            } else if changes.baseline != Baseline::Cold {
                changes.spawned.insert(node);
            }
        } else if !changes.cancel_spawn(node) {
            changes.removed.insert(node);
        }
    }

    pub(super) fn reindex_nodes(&mut self) {
        self.bundle
            .lifecycle
            .control_changes
            .nodes
            .reserve(self.bundle.nodes.live_len());
        self.bundle.lifecycle.structure.may_have_hud_scale = false;
        self.bundle.lifecycle.structure.focus_sites.clear();
        self.bundle.lifecycle.structure.focus_policy_sites.clear();
        for (index, node) in self.bundle.nodes.indexed() {
            self.bundle.lifecycle.control_changes.attach(node, index);
            self.bundle.lifecycle.structure.may_have_hud_scale |= node.has_hud_scale();
            if node.features.has(Features::FOCUS_REQUEST) {
                self.bundle
                    .lifecycle
                    .structure
                    .focus_sites
                    .push(index as u32);
            }
            if node.features.has(Features::FOCUS_POLICY) {
                self.bundle
                    .lifecycle
                    .structure
                    .focus_policy_sites
                    .push(index as u32);
            }
        }
    }
}
impl Pending {
    fn restore(&mut self) {
        let Some(stage) = self.staged.as_mut() else {
            return;
        };
        let Some(baseline) = stage.baseline else {
            return;
        };
        let Some(outcome) = Arc::get_mut(&mut stage.retry) else {
            return;
        };
        stage.baseline = None;
        if let Some(mut delta) = outcome.take() {
            self.baseline = baseline;
            // Reconciliation already installed these controllers. Retrying
            // their public spawns must never cancel a subsequent retirement.
            self.acknowledged.extend(stage.acknowledged.drain());
            self.acknowledged.extend(delta.spawned);
            delta
                .removed
                .retain(|node| !stage.controller_removals.contains(node));
            self.controller_removals
                .extend(stage.controller_removals.drain());
            self.removed.extend(delta.removed);
            self.changed_properties.extend(delta.props_changed);
            self.changed_parts.extend(delta.parts_changed);
            self.reset_sessions.extend(delta.sessions_reset);
            if !stage.structure.is_empty() {
                std::mem::swap(&mut self.structure, &mut stage.structure);
                if !stage.structure.is_empty() {
                    self.structure.merge(std::mem::take(&mut stage.structure));
                }
            }
        } else {
            stage.acknowledged.clear();
            stage.controller_removals.clear();
            if !stage.structure.is_empty() {
                stage.structure.clear_preserving_capacity();
                if self.structure.is_empty() {
                    std::mem::swap(&mut self.structure, &mut stage.structure);
                }
            }
        }
    }

    pub(super) fn record_property_change(&mut self, node: NodeId) {
        if self.baseline != Baseline::Cold
            && (self.spawned.is_empty() || !self.spawned.contains(&node))
        {
            self.changed_properties.insert(node);
        }
    }

    fn cancel_spawn(&mut self, node: NodeId) -> bool {
        if !self.acknowledged.is_empty() && self.acknowledged.remove(&node) {
            if self.baseline == Baseline::Cold {
                return false;
            }
            self.controller_removals.insert(node);
            return true;
        }
        self.baseline == Baseline::Cold || (!self.spawned.is_empty() && self.spawned.remove(&node))
    }
}

impl ControlChanges {
    const MAX_TRACKED_PORTALS: usize = 256;

    pub(super) fn record_known_portal(&mut self, node: NodeId) {
        if self.known_portals_overflow || self.known_portals.contains(&node) {
            return;
        }
        if self.known_portals.len() < Self::MAX_TRACKED_PORTALS {
            self.known_portals.insert(node);
        } else {
            self.known_portals_overflow = true;
            self.known_portals.clear();
        }
    }

    pub(super) fn reserve_insertions(&mut self, count: usize) {
        self.nodes.reserve(count);
        let pending = self.pending();
        if pending.baseline != Baseline::Cold {
            pending.spawned.reserve(count);
        }
        pending.structure.reserve_parent_changes(count);
    }

    pub(super) fn prepare_pending(&mut self) {
        let _ = self.pending();
    }

    pub(super) fn reserve_removals(&mut self, count: usize) {
        let pending = self
            .pending
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        if count > 1 && pending.baseline != Baseline::Cold {
            pending.removed.reserve(count);
        }
    }

    pub(super) fn clear_pending_node_flags(&mut self, id: NodeId) {
        let pending = self
            .pending
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        if !pending.changed_properties.is_empty() {
            pending.changed_properties.remove(&id);
        }
        if !pending.changed_parts.is_empty() {
            pending.changed_parts.remove(&id);
        }
        if !pending.reset_sessions.is_empty() {
            pending.reset_sessions.remove(&id);
        }
    }

    pub(super) fn attach(&mut self, site: &super::Retained, index: usize) {
        let node = site.node;
        if site.features.has(Features::PORTAL) {
            self.record_known_portal(node);
        }
        if !matches!(
            site.tag.as_str(),
            "row" | "col" | "frame" | "text" | "stack"
        ) || site.registered_tag.is_some()
            || site.captures_control_properties()
            || site.self_part.is_some()
            || site.wire.is_present()
            || !site.parts.is_empty()
            || !site.visual_sources.is_empty()
            || site.input_role.is_some()
            || !site.writebacks.is_empty()
            || site.defaults.editor.is_some()
            || site.defaults.style.focus_mode != fret_core::FocusMode::None
            || site.portal_host
            || site.features.has(
                Features::CONTROL
                    | Features::DISABLED
                    | Features::PORTAL
                    | Features::FOCUS_POLICY
                    | Features::FOCUS_REQUEST,
            )
        {
            self.candidates.insert(node);
        } else {
            self.candidates.remove(&node);
        }
        let entry = self.nodes.entry(node).or_default();
        *entry = (*entry & LIVE) | index as u32;
    }
    pub(super) fn retire_node(&mut self, node: NodeId, host_children: bool) {
        let changes = self;
        if !changes.candidates.is_empty() {
            changes.candidates.remove(&node);
        }
        let old = changes.nodes.remove(&node);
        if !changes.authored_ranks.is_empty()
            && let Some(index) = old
        {
            changes.authored_ranks.remove(&((index & !LIVE) as usize));
        }
        let was_live = old.is_some_and(|index| index & LIVE != 0);
        let changes = changes.pending();
        if changes.cancel_spawn(node) && !host_children {
            changes.structure.cancel_unpublished_removal(node);
        } else if was_live {
            changes.removed.insert(node);
        }
    }

    // Retirement has already recorded the final removals. Keep that delta
    // available to the host after the mount's root disappears.
    pub(super) fn clear_index(&mut self) {
        self.nodes.clear();
        self.candidates.clear();
        self.known_portals.clear();
        self.known_portals_overflow = false;
        self.pending().acknowledged.clear();
        self.pending().spawned.clear();
        self.pending().structure.clear_preserving_capacity();
        self.authored_ranks.clear();
    }
}

impl MountedBundle {
    pub(super) fn clear_control_nodes(&mut self) {
        let changes = &mut self.bundle.lifecycle.control_changes;
        changes.clear_index();
        changes.pending().removed.clear();
    }

    pub(super) fn inherit_control_changes(
        &mut self,
        previous: &mut Self,
        structure: StructureChanges,
    ) {
        std::mem::swap(
            &mut self.bundle.lifecycle.control_changes,
            &mut previous.bundle.lifecycle.control_changes,
        );
        let changes = &mut self.bundle.lifecycle.control_changes;
        changes.authored_ranks.clear();
        let pending = changes.pending();
        pending.structure.merge(structure);
        let candidate = previous.bundle.lifecycle.control_changes.pending();
        pending
            .changed_parts
            .extend(candidate.changed_parts.drain());
        pending
            .reset_sessions
            .extend(candidate.reset_sessions.drain());
    }

    /// Drains deduplicated authored presence changes for controller settlement.
    #[doc(hidden)]
    pub fn take_presence_changes(&mut self) -> SmallVec<[NodeId; 4]> {
        let mut changed = std::mem::take(&mut self.scratch.presence_changes);
        changed.sort_unstable();
        changed.dedup();
        changed
    }
}
impl ControlChanges {
    pub(super) fn record_scope_order(
        &mut self,
        parent: NodeId,
        before: &[NodeId],
        after: &[NodeId],
    ) {
        self.pending().structure.record_order(
            parent,
            before.iter().copied(),
            after.iter().copied(),
        );
        for (rank, &id) in after.iter().enumerate() {
            if let Some(i) = self.node_index(id) {
                self.authored_ranks.insert(i, rank);
            }
        }
    }
    pub(super) fn record_loop_reorder(
        &mut self,
        parent: NodeId,
        before: &[NodeId],
        after: &[NodeId],
    ) {
        let changes = self;
        let authored = |node: &NodeId| changes.nodes.contains_key(node);
        changes
            .pending
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .structure
            .record_order(
                parent,
                before.iter().copied().filter(authored),
                after.iter().copied().filter(authored),
            );
        if before.len() != after.len() || before.iter().any(|id| !authored(id)) {
            changes
                .authored_ranks
                .reserve(after.len().saturating_sub(before.len()));
            for (rank, &node) in after.iter().enumerate() {
                if let Some(index) = changes.node_index(node) {
                    changes.authored_ranks.insert(index, rank);
                }
            }
            return;
        }
        let mut ranks = std::mem::take(&mut changes.reorder_scratch);
        ranks.extend(
            before
                .iter()
                .zip(after)
                .filter(|(old, new)| old != new)
                .filter_map(|(&old, &new)| {
                    let old = changes.node_index(old)?;
                    let new = changes.node_index(new)?;
                    let rank = changes.authored_ranks.get(&old).copied().unwrap_or(old);
                    Some((new, rank))
                }),
        );
        for (index, rank) in ranks.drain(..) {
            if index == rank {
                changes.authored_ranks.remove(&index);
            } else {
                changes.authored_ranks.insert(index, rank);
            }
        }
        changes.reorder_scratch = ranks;
    }
}
impl MountedBundle {
    pub(super) fn has_authored_reorder(&self) -> bool {
        !self
            .bundle
            .lifecycle
            .control_changes
            .authored_ranks
            .is_empty()
    }

    pub(super) fn authored_order_key(&self, index: usize) -> SmallVec<[usize; 8]> {
        let ranks = &self.bundle.lifecycle.control_changes.authored_ranks;
        let mut order: SmallVec<_> =
            std::iter::successors(Some(index), |&index| self.bundle.nodes[index].parent)
                .map(|index| ranks.get(&index).copied().unwrap_or(index))
                .collect();
        order.reverse();
        order
    }

    /// Drains coalesced attachment and property changes in node ID order.
    pub(crate) fn take_control_delta(&mut self) -> MountDelta {
        let mut delta = MountDelta::default();
        self.drain_control_changes(&mut delta);
        delta
    }

    /// Replaces a previously drained delta, retaining all output buffers.
    pub(crate) fn drain_control_changes(&self, delta: &mut MountDelta) {
        delta.clear();
        self.bundle
            .lifecycle
            .control_changes
            .take_delta_into(self.bundle.root, delta);
    }

    /// Lets controllers release node state without consuming the host's final delta.
    #[doc(hidden)]
    pub fn pending_removals(&mut self) -> impl Iterator<Item = NodeId> + '_ {
        self.bundle
            .lifecycle
            .control_changes
            .pending()
            .removed
            .iter()
            .copied()
    }

    pub(super) fn take_pending_removals(&mut self) -> FxHashSet<NodeId> {
        std::mem::take(&mut self.bundle.lifecycle.control_changes.pending().removed)
    }

    pub(super) fn restore_retired_removals(
        &mut self,
        mut prior: FxHashSet<NodeId>,
        retired: Option<MountDelta>,
    ) {
        if let Some(retired) = retired {
            prior.extend(retired.removed);
        }
        self.bundle.lifecycle.control_changes.pending().removed = prior;
    }

    pub(crate) fn discard_control_changes(&mut self) {
        let pending = self.bundle.lifecycle.control_changes.pending();
        pending.baseline = Baseline::Drained;
        pending.controller_removals.clear();
        pending.acknowledged.clear();
        pending.spawned.clear();
        pending.removed.clear();
        pending.changed_properties.clear();
        pending.changed_parts.clear();
        pending.reset_sessions.clear();
        pending.structure.clear_preserving_capacity();
    }

    pub(crate) fn clear_initial_properties(&mut self) {
        self.bundle
            .lifecycle
            .control_changes
            .pending()
            .changed_properties
            .clear();
    }

    /// Returns the host's tag descriptors used to admit this bundle.
    pub fn registered_tags(&self) -> &[TagSpec] {
        &self.bundle.tags
    }

    /// Resolves the verified cue asset and optional haptic configured on a controller.
    pub fn authored_cue(&self, store: &DataStore, node: NodeId) -> Option<CueSpec> {
        let asset = self.active_property(store, node, "cue_asset")?.as_u64()?;
        let cue = self.bundle.program.cue_id(u32::try_from(asset).ok()?)?;
        let haptic = self.active_property(store, node, "cue_haptic");
        let haptic = [
            ("light", HapticKind::Light),
            ("medium", HapticKind::Medium),
            ("heavy", HapticKind::Heavy),
            ("selection", HapticKind::Selection),
            ("success", HapticKind::Success),
            ("warning", HapticKind::Warning),
            ("error", HapticKind::Error),
        ]
        .into_iter()
        .find_map(|(name, kind)| {
            let value = haptic?;
            (value.as_str() == Some(name) || value.as_u64() == Some(blake3_64(name.as_bytes())))
                .then_some(kind)
        })
        .unwrap_or_default();
        Some(CueSpec::new(cue).with_haptic(haptic))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{NodeKind, NodeStyle};

    #[cfg(feature = "source")]
    #[test]
    fn public_snapshot_and_attached_drain_have_distinct_baselines() {
        use crate::runtime::{BundleMountOptions, FretBundle};
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
export component Main() { col { row { text("hello") }; frame &target() } }
"#,
        )
        .unwrap();
        for attached in [false, true] {
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let mut mount = bundle
                .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
                .unwrap();
            let mut live: Vec<_> = mount.live_nodes().collect();
            live.sort_unstable();
            assert_eq!(live.len(), 4);
            assert!(
                mount
                    .bundle
                    .lifecycle
                    .control_changes
                    .pending()
                    .spawned
                    .is_empty()
            );
            if attached {
                mount.checkpoint_controls();
            }
            assert_eq!(mount.take_delta(&mut store).spawned, live);
            assert_eq!(mount.take_delta(&mut store), MountDelta::default());
        }
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
            .unwrap();
        mount.checkpoint_controls();
        let target = mount.named_node("target").unwrap();
        let pending = mount.bundle.lifecycle.control_changes.pending();
        pending.changed_parts.insert(target);
        pending.changed_properties.insert(target);
        pending.reset_sessions.insert(target);
        let mut delta = MountDelta::default();
        let retry = mount.stage_attached_delta_into(&mut store, &mut delta);
        assert!(delta.spawned.is_empty());
        assert_eq!(delta.parts_changed, [target]);
        assert_eq!(delta.sessions_reset, [target]);
        assert_eq!(delta.props_changed, [target]);
        retry.set(delta).unwrap();
        drop(retry);
        let mut retried = MountDelta::default();
        mount.take_attached_delta_into(&mut store, &mut retried);
        assert_eq!(retried.parts_changed, [target]);
        assert_eq!(retried.sessions_reset, [target]);
        assert_eq!(retried.props_changed, [target]);
        assert!(retried.spawned.is_empty());
        mount.take_attached_delta_into(&mut store, &mut retried);
        assert_eq!(retried, MountDelta::default());
    }

    #[cfg(feature = "source")]
    #[test]
    fn rejected_order_and_membership_edits_coalesce_against_the_last_success() {
        use crate::runtime::{BundleMountOptions, FretBundle};
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col &list { for item in items key item { text(f"{item}") } } }
"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let path = store.path("items");
        let items = |keys: &[i64]| {
            UiValue::from(keys.iter().copied().map(UiValue::I64).collect::<Vec<_>>())
        };
        assert!(store.set(path, items(&[1, 2])));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[path]),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        mount.take_delta(&mut store);
        let initial = tree.children(list).to_vec();
        for order in [vec![2, 1], vec![1, 2, 3]] {
            assert!(store.set(path, items(&order)));
            mount.flush(&mut tree, &mut store).unwrap();
            let mut delta = MountDelta::default();
            let retry = mount.stage_attached_delta_into(&mut store, &mut delta);
            if order.len() == 2 {
                assert_eq!(delta.reordered, [list]);
            } else {
                assert_eq!(delta.dirty_parents, [list]);
                assert_eq!(delta.spawned.len(), 1);
            }
            retry.set(delta).unwrap();
            drop(retry);
            assert!(store.set(path, items(&[1, 2])));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.children(list), initial);
            let mut delta = MountDelta::default();
            let commit = mount.stage_attached_delta_into(&mut store, &mut delta);
            mount.publish_attached_delta(&mut delta);
            assert_eq!(delta, MountDelta::default());
            drop(commit);
        }
    }

    fn nodes<const N: usize>() -> [NodeId; N] {
        let mut tree = UiTree::new();
        std::array::from_fn(|_| tree.spawn(NodeKind::Box, NodeStyle::default()))
    }

    fn record(changes: &mut StructureChanges, parent: NodeId, before: &[NodeId], after: &[NodeId]) {
        for &child in before {
            if !after.contains(&child) {
                changes.record_parent(child, Some(parent), None);
            }
        }
        for &child in after {
            if !before.contains(&child) {
                changes.record_parent(child, None, Some(parent));
            }
        }
        changes.record_order(parent, before.iter().copied(), after.iter().copied());
    }

    fn drain(changes: &mut StructureChanges) -> Vec<NodeId> {
        let mut delta = MountDelta::default();
        changes.drain_into(|_| true, |_| false, &mut delta);
        delta.reordered.sort_unstable();
        delta.reordered
    }

    #[test]
    fn reorder_uses_the_first_baseline_across_flushes() {
        let [parent, a, b, c] = nodes();
        let orders: &[&[NodeId]] = &[
            &[],
            &[a],
            &[a, b],
            &[b, a],
            &[a, c],
            &[b, c],
            &[a, c, b],
            &[c, b, a],
        ];
        let mut pending = StructureChanges::default();
        for &first in orders {
            for &middle in orders {
                for &last in orders {
                    let common = |left: &[NodeId], right: &[NodeId]| {
                        left.iter()
                            .copied()
                            .filter(|id| right.contains(id))
                            .collect::<Vec<_>>()
                    };
                    let expected = common(first, last) != common(last, first);
                    for merge in [false, true] {
                        let mut initial = StructureChanges::default();
                        record(&mut initial, parent, first, middle);
                        pending.merge(initial);
                        if merge {
                            let mut next = StructureChanges::default();
                            record(&mut next, parent, middle, last);
                            pending.merge(next);
                        } else {
                            record(&mut pending, parent, middle, last);
                        }
                        if first.len() < 2 {
                            assert_eq!(pending.active_orders, 0);
                        }
                        assert_eq!(
                            drain(&mut pending),
                            expected.then_some(parent).into_iter().collect::<Vec<_>>(),
                            "{first:?} -> {middle:?} -> {last:?}, merge={merge}"
                        );
                        assert!(pending.is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn reorder_cancellation_repairs_the_moved_slot_and_forgets_short_baselines() {
        let [root, first, second, short, a, b] = nodes();
        let mut pending = StructureChanges::default();
        for parent in [first, second] {
            record(&mut pending, parent, &[a, b], &[b, a]);
        }
        record(&mut pending, short, &[], &[a, b]);
        for parent in [first, short] {
            pending.record_parent(parent, Some(root), None);
            pending.cancel_unpublished_removal(parent);
        }
        record(&mut pending, second, &[b, a], &[a, b]);
        record(&mut pending, short, &[a, b], &[b, a]);
        assert_eq!(drain(&mut pending), [short]);
    }

    #[test]
    fn five_thousand_parent_reorders_reuse_capacity_without_steady_state_allocations() {
        let mut tree = UiTree::new();
        let mut spawn = || tree.spawn(NodeKind::Box, NodeStyle::default());
        let groups: Vec<_> = (0..5000).map(|_| (spawn(), spawn(), spawn())).collect();
        let mut changes = StructureChanges::default();
        let mut delta = MountDelta::default();
        let mut batch = |changes: &mut StructureChanges| {
            delta.clear();
            for &(parent, a, b) in &groups {
                record(changes, parent, &[a, b], &[b, a]);
            }
            changes.drain_into(|_| true, |_| false, &mut delta);
            assert_eq!(delta.reordered.len(), groups.len());
        };
        batch(&mut changes);
        let index_capacity = changes.order_index.capacity();
        assert!(index_capacity >= groups.len());
        let measured = allocation_counter::measure(|| batch(&mut changes));
        assert_eq!(measured.bytes_total, 0, "{measured:?}");
        assert_eq!(changes.order_index.capacity(), index_capacity);
    }

    #[test]
    fn short_baseline_expansions_reuse_buffers_without_steady_state_allocations() {
        let mut tree = UiTree::new();
        let parent = tree.spawn(NodeKind::Box, NodeStyle::default());
        let children: Vec<_> = (0..32)
            .map(|_| tree.spawn(NodeKind::Box, NodeStyle::default()))
            .collect();
        let mut changes = StructureChanges::default();
        let mut delta = MountDelta::default();
        for target_len in [3usize, 32usize] {
            let expanded = &children[..target_len];
            let single = &children[..1];
            let mut cycle = |changes: &mut StructureChanges| {
                delta.clear();
                record(changes, parent, single, expanded);
                changes.drain_into(|_| true, |_| false, &mut delta);
                assert!(delta.reordered.is_empty());
                delta.clear();
                record(changes, parent, expanded, single);
                changes.drain_into(|_| true, |_| false, &mut delta);
                assert!(delta.reordered.is_empty());
            };
            // Warm both expansion and contraction buffers first.
            cycle(&mut changes);
            let measured = allocation_counter::measure(|| cycle(&mut changes));
            assert_eq!(
                measured.bytes_total, 0,
                "target_len={target_len}: {measured:?}"
            );
        }
    }

    #[test]
    fn record_known_portal_ignores_duplicates_at_capacity_and_overflows_on_new_id() {
        let mut tree = UiTree::new();
        let mut changes = ControlChanges::default();
        let portals: Vec<_> = (0..ControlChanges::MAX_TRACKED_PORTALS)
            .map(|_| tree.spawn(NodeKind::Box, NodeStyle::default()))
            .collect();
        for &id in &portals {
            changes.record_known_portal(id);
        }
        assert!(!changes.known_portals_overflow);
        assert_eq!(
            changes.known_portals.len(),
            ControlChanges::MAX_TRACKED_PORTALS
        );
        // Re-recording already tracked portals at capacity must never trip overflow.
        for &id in &portals {
            changes.record_known_portal(id);
        }
        assert!(!changes.known_portals_overflow);
        assert_eq!(
            changes.known_portals.len(),
            ControlChanges::MAX_TRACKED_PORTALS
        );
        // Only a genuinely new 257th portal triggers overflow fallback.
        let extra = tree.spawn(NodeKind::Box, NodeStyle::default());
        changes.record_known_portal(extra);
        assert!(changes.known_portals_overflow);
        assert!(changes.known_portals.is_empty());
    }

    #[cfg(feature = "source")]
    #[test]
    fn full_reload_keeps_only_live_portal_ids_without_staging_leakage() {
        use crate::runtime::{BundleMountOptions, FretBundle};
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly open: Bool
extern readonly branch: Int
export component Main() {
    col {
        stack &host(w: 40px, h: 20px) @portal_host(space: .local, clip: .panel, modal: .local) {
            if branch == 0 {
                frame &panel(w: 16px, h: 16px, open: open) @portal(to: &host) { text("zero") }
            } else {
                frame &panel_alt(w: 16px, h: 16px, open: open) @portal(to: &host) { text("one") }
            }
        }
    }
}
"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let open = store.path("open");
        let branch = store.path("branch");
        assert!(store.set(open, true.into()));
        assert!(store.set(branch, 0i64.into()));
        let paths = [open, branch];
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )
            .unwrap();
        let mut seen_live = FxHashSet::default();
        seen_live.insert(mount.named_node("panel").unwrap());
        {
            let changes = &mount.bundle.lifecycle.control_changes;
            assert!(!changes.known_portals_overflow);
            assert_eq!(changes.known_portals, seen_live);
        }
        // Repeated full reloads switching branches must never leak staging-tree NodeIds.
        for step in [1i64, 0, 1] {
            assert!(store.set(branch, step.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            let current = mount
                .named_node(if step == 0 { "panel" } else { "panel_alt" })
                .unwrap();
            assert!(tree.kind(current).is_some());
            seen_live.insert(current);
            let changes = &mount.bundle.lifecycle.control_changes;
            assert!(!changes.known_portals_overflow);
            assert_eq!(
                changes.known_portals, seen_live,
                "step={step}: staging NodeIds leaked into known_portals",
            );
        }
    }
}
