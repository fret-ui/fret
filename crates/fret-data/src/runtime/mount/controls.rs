//! Controller attachment metadata for a verified mount.

use std::sync::{Mutex, PoisonError};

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
    // Legacy shared handles can drain with &self. All publication writes use get_mut.
    pending: Mutex<Pending>,
    authored_ranks: FxHashMap<usize, usize>,
    reorder_scratch: Vec<(usize, usize)>,
}

#[derive(Default)]
pub(super) struct Pending {
    spawned: FxHashMap<NodeId, bool>,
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

    fn drain_into(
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
                delta.dirty_parents.extend(
                    original
                        .into_iter()
                        .chain(current)
                        .filter(|&parent| is_present(parent) && !is_spawned(parent)),
                );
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
        self.clear_preserving_capacity();
    }
}

impl Default for ControlChanges {
    fn default() -> Self {
        Self {
            instance: InstanceId(next_id()),
            nodes: FxHashMap::default(),
            pending: Mutex::default(),
            authored_ranks: FxHashMap::default(),
            reorder_scratch: Vec::new(),
        }
    }
}

impl ControlChanges {
    pub(super) fn pending(&mut self) -> &mut Pending {
        self.pending
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn take_delta_into(&self, root: NodeId, delta: &mut MountDelta) {
        let mut guard = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let Pending {
            spawned,
            removed,
            structure,
            changed_properties,
            changed_parts,
            reset_sessions,
        } = &mut *guard;
        structure.drain_into(
            |node| (node == root || self.nodes.contains_key(&node)) && !removed.contains(&node),
            |node| spawned.contains_key(&node),
            delta,
        );
        let surviving = |node: &NodeId| {
            self.nodes.get(node).is_some_and(|index| index & LIVE != 0)
                && !spawned.contains_key(node)
        };
        delta
            .props_changed
            .extend(changed_properties.drain().filter(surviving));
        delta
            .parts_changed
            .extend(changed_parts.drain().filter(surviving));
        delta
            .sessions_reset
            .extend(reset_sessions.drain().filter(surviving));
        delta.spawned.extend(spawned.drain().map(|(node, _)| node));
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
    /// Retains removals for nodes observed by a controller before its first delta drain.
    #[doc(hidden)]
    pub fn observe_pending_spawns(&self) {
        for observed in self
            .bundle
            .lifecycle
            .control_changes
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .spawned
            .values_mut()
        {
            *observed = true;
        }
    }

    pub(crate) fn coalesce_unmount(&mut self) {
        // Attachment owners need final removal even before their first drain.
        // Ordinary subtree edits instead report only actual host children.
        let ControlChanges { nodes, pending, .. } = &mut self.bundle.lifecycle.control_changes;
        let pending = pending.get_mut().unwrap_or_else(PoisonError::into_inner);
        for (node, observed) in &mut pending.spawned {
            *observed = nodes
                .get(node)
                .is_some_and(|index| self.bundle.nodes[(index & !LIVE) as usize].host_container);
        }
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
            if changes.removed.remove(&node) {
                changes.changed_parts.insert(node);
                changes.reset_sessions.insert(node);
            } else {
                changes.spawned.insert(node, false);
            }
        } else if changes.spawned.remove(&node) != Some(false) {
            changes.removed.insert(node);
        }
    }

    pub(super) fn reindex_nodes(&mut self) {
        self.bundle.lifecycle.structure.focus_sites.clear();
        self.bundle.lifecycle.structure.focus_policy_sites.clear();
        for (index, node) in self.bundle.nodes.indexed() {
            self.bundle
                .lifecycle
                .control_changes
                .attach(node.node, index);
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
impl ControlChanges {
    pub(super) fn attach(&mut self, node: NodeId, index: usize) {
        let entry = self.nodes.entry(node).or_default();
        *entry = (*entry & LIVE) | index as u32;
    }
    pub(super) fn retire_node(&mut self, node: NodeId, host_children: bool) {
        let changes = self;
        let old = changes.nodes.remove(&node);
        if let Some(index) = old {
            changes.authored_ranks.remove(&((index & !LIVE) as usize));
        }
        let was_live = old.is_some_and(|index| index & LIVE != 0);
        let changes = changes.pending();
        if changes.spawned.remove(&node) == Some(false) && !host_children {
            changes.structure.cancel_unpublished_removal(node);
        } else if was_live {
            changes.removed.insert(node);
        }
    }

    // Retirement has already recorded the final removals. Keep that delta
    // available to the host after the mount's root disappears.
    pub(super) fn clear_index(&mut self) {
        self.nodes.clear();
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
        Some(CueSpec {
            cue,
            haptic,
            param: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{NodeKind, NodeStyle};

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
}
