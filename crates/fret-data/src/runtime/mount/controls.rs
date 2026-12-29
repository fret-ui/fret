//! Controller attachment metadata for a verified mount.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

use fret_core::UiTree;
use fret_core::input::{CueSpec, HapticKind};
use fret_loader::blake3_64;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use super::{BundleError, DataStore, MountedBundle, NodeId, dirty::Features};
use crate::{
    UiValue,
    patch::{InstanceId, MountDelta, MountedBlueprint, TagSpec},
    schema::READ_ONLY_PROPERTY,
    store::next_id,
};

impl MountedBlueprint {
    /// Returns the winning authored read-only state, including the `readonly` alias.
    pub fn is_authored_read_only(&self, store: &DataStore, node: NodeId) -> bool {
        self.active_prop(store, node, READ_ONLY_PROPERTY)
            .and_then(|value| value.as_bool())
            == Some(true)
    }
}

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
    spawned: BTreeMap<NodeId, AtomicBool>,
    removed: BTreeSet<NodeId>,
    removed_host_attachments: BTreeSet<NodeId>,
    pub(super) structure: StructureChanges,
    authored_ranks: FxHashMap<usize, usize>,
    reorder_scratch: Vec<(usize, usize)>,
}

const LIVE: u32 = 1 << 31;

#[derive(Debug, Default)]
pub(crate) struct StructureChanges {
    // Each entry carries the baseline and latest state across publications until drain.
    parents: FxHashMap<NodeId, (Option<NodeId>, Option<NodeId>)>,
    // Active slice is `orders[..active_orders]`; tail slots retain inner Vec capacity (`0 B` steady state).
    orders: Vec<(NodeId, Vec<NodeId>, Vec<NodeId>)>,
    active_orders: usize,
}

impl StructureChanges {
    pub(super) fn is_empty(&self) -> bool {
        self.parents.is_empty() && self.active_orders == 0
    }

    pub(super) fn clear_preserving_capacity(&mut self) {
        self.parents.clear();
        for (_, original, current) in &mut self.orders[..self.active_orders] {
            original.clear();
            current.clear();
        }
        self.active_orders = 0;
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
        if !original.clone().eq(current.clone()) {
            if let Some((_, _, latest)) = self.orders[..self.active_orders]
                .iter_mut()
                .find(|(existing, _, _)| *existing == parent)
            {
                latest.clear();
                latest.extend(current);
            } else if self.active_orders < self.orders.len() {
                let slot = &mut self.orders[self.active_orders];
                slot.0 = parent;
                slot.1.clear();
                slot.1.extend(original);
                slot.2.clear();
                slot.2.extend(current);
                self.active_orders += 1;
            } else {
                self.orders
                    .push((parent, original.collect(), current.collect()));
                self.active_orders += 1;
            }
        }
    }

    pub(crate) fn merge(&mut self, next: Self) {
        for (child, (original, current)) in next.parents {
            self.parents.entry(child).or_insert((original, current)).1 = current;
        }
        for (parent, original, current) in next.orders.into_iter().take(next.active_orders) {
            if let Some((_, _, latest)) = self.orders[..self.active_orders]
                .iter_mut()
                .find(|(existing, _, _)| *existing == parent)
            {
                *latest = current;
            } else if self.active_orders < self.orders.len() {
                self.orders[self.active_orders] = (parent, original, current);
                self.active_orders += 1;
            } else {
                self.orders.push((parent, original, current));
                self.active_orders += 1;
            }
        }
    }

    pub(crate) fn cancel_unpublished_removal(&mut self, child: NodeId) {
        if self
            .parents
            .get(&child)
            .is_some_and(|&(_, current)| current.is_none())
        {
            self.parents.remove(&child);
            if let Some(pos) = self.orders[..self.active_orders]
                .iter()
                .position(|(parent, _, _)| *parent == child)
            {
                self.active_orders -= 1;
                self.orders.swap(pos, self.active_orders);
                self.orders[self.active_orders].1.clear();
                self.orders[self.active_orders].2.clear();
            }
        }
    }

    pub(crate) fn take(
        &mut self,
        is_present: impl Fn(NodeId) -> bool,
        is_spawned: impl Fn(NodeId) -> bool,
    ) -> (BTreeSet<NodeId>, BTreeSet<NodeId>) {
        let parents = &self.parents;
        let is_present = |parent| {
            is_present(parent)
                && parents
                    .get(&parent)
                    .is_none_or(|&(_, current)| current.is_some())
        };
        let mut dirty_parents = BTreeSet::new();
        for &(original, current) in parents.values() {
            if original != current {
                dirty_parents.extend(
                    original
                        .into_iter()
                        .chain(current)
                        .filter(|&parent| is_present(parent) && !is_spawned(parent)),
                );
            }
        }
        let reordered = self.orders[..self.active_orders]
            .iter()
            .filter_map(|&(parent, ref original, ref current)| {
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
                let old: FxHashSet<_> = original.iter().copied().collect();
                let new: FxHashSet<_> = current.iter().copied().collect();
                let before = original.iter().filter(|node| new.contains(node));
                let after = current.iter().filter(|node| old.contains(node));
                (!before.eq(after)).then_some(parent)
            })
            .collect();
        self.clear_preserving_capacity();
        (reordered, dirty_parents)
    }
}

impl Default for ControlChanges {
    fn default() -> Self {
        Self {
            instance: InstanceId(next_id()),
            nodes: FxHashMap::default(),
            spawned: BTreeMap::new(),
            removed: BTreeSet::new(),
            removed_host_attachments: BTreeSet::new(),
            structure: StructureChanges::default(),
            authored_ranks: FxHashMap::default(),
            reorder_scratch: Vec::new(),
        }
    }
}

impl ControlChanges {
    fn cancel_unobserved_spawn(&mut self, node: NodeId) -> bool {
        self.spawned
            .remove(&node)
            .is_some_and(|observed| !observed.into_inner())
    }

    pub(super) fn node_index(&self, node: NodeId) -> Option<usize> {
        Some((*self.nodes.get(&node)? & !LIVE) as usize)
    }
}

impl MountedBundle {
    /// Retains removals for nodes observed by a controller before its first delta drain.
    #[doc(hidden)]
    pub fn observe_pending_spawns(&self) {
        for observed in self.control_changes.spawned.values() {
            observed.store(true, Ordering::Relaxed);
        }
    }

    /// Identifies this attachment across structural updates and compatible reloads.
    pub fn root_instance(&self) -> InstanceId {
        self.control_changes.instance
    }

    /// Validates the live tree and store that own this mount.
    pub fn check_control_owner(&self, tree: &UiTree, store: &DataStore) -> Result<(), BundleError> {
        self.check_owner(tree, store)
    }

    /// Enumerates authored nodes available for controller attachment, excluding exit snapshots.
    pub fn live_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.control_changes
            .nodes
            .iter()
            .filter_map(|(&node, &index)| (index & LIVE != 0).then_some(node))
    }

    /// Reports whether the mount currently owns an authored node for interaction.
    pub fn is_live_node(&self, node: NodeId) -> bool {
        self.live_node_index(node).is_some()
    }

    pub(super) fn node_index(&self, node: NodeId) -> Option<usize> {
        self.control_changes.node_index(node)
    }

    pub(super) fn live_node_index(&self, node: NodeId) -> Option<usize> {
        let index = *self.control_changes.nodes.get(&node)?;
        (index & LIVE != 0).then_some((index & !LIVE) as usize)
    }

    /// Returns the tag of a node available for controller attachment.
    pub fn live_tag(&self, node: NodeId) -> Option<&str> {
        Some(self.nodes.get(self.live_node_index(node)?)?.tag.as_str())
    }

    /// Returns the authored part name of a node available for controller attachment.
    pub fn live_part(&self, node: NodeId) -> Option<&str> {
        self.nodes
            .get(self.live_node_index(node)?)?
            .part_name
            .as_deref()
    }

    /// Returns the part role a live `wraps headless::*` control root declares for itself.
    pub fn live_self_part(&self, node: NodeId) -> Option<&str> {
        self.nodes
            .get(self.live_node_index(node)?)?
            .self_part
            .as_deref()
    }

    pub(super) fn record_control_node(&mut self, node: NodeId, index: usize, live: bool) {
        let changes = &mut self.control_changes;
        let entry = index as u32 | if live { LIVE } else { 0 };
        let was_live = changes
            .nodes
            .insert(node, entry)
            .is_some_and(|old| old & LIVE != 0);
        if live == was_live {
            return;
        }
        if live {
            if changes.removed.remove(&node) {
                self.changed_parts.insert(node);
                self.reset_sessions.insert(node);
            } else {
                changes.spawned.insert(node, AtomicBool::new(false));
            }
        } else if !changes.cancel_unobserved_spawn(node) {
            changes.removed.insert(node);
        }
    }

    pub(super) fn reindex_nodes(&mut self) {
        let nodes = &mut self.control_changes.nodes;
        self.focus_policy_sites.clear();
        for (index, node) in self.nodes.indexed() {
            let entry = nodes.entry(node.node).or_default();
            *entry = (*entry & LIVE) | index as u32;
            if node.features.has(Features::FOCUS_POLICY) {
                self.focus_policy_sites.push(index as u32);
            }
        }
    }

    pub(super) fn remove_scoped_control(&mut self, node: NodeId, host_children: bool) {
        let changes = &mut self.control_changes;
        let old = changes.nodes.remove(&node);
        if let Some(index) = old {
            changes.authored_ranks.remove(&((index & !LIVE) as usize));
        }
        let was_live = old.is_some_and(|index| index & LIVE != 0);
        if changes.cancel_unobserved_spawn(node) && !host_children {
            changes.structure.cancel_unpublished_removal(node);
        } else if was_live {
            changes.removed.insert(node);
        }
        if host_children {
            changes.removed_host_attachments.insert(node);
        }
    }

    pub(super) fn retire_control_nodes(&mut self) {
        let changes = &mut self.control_changes;
        for (node, index) in std::mem::take(&mut changes.nodes) {
            if index & LIVE != 0 && !changes.cancel_unobserved_spawn(node) {
                changes.removed.insert(node);
            }
        }
        changes.spawned.clear();
        changes.structure = StructureChanges::default();
        changes.authored_ranks.clear();
    }

    pub(super) fn clear_control_nodes(&mut self) {
        self.control_changes.nodes.clear();
        self.control_changes.spawned.clear();
        self.control_changes.removed.clear();
        self.control_changes.removed_host_attachments.clear();
        self.control_changes.structure = StructureChanges::default();
        self.control_changes.authored_ranks.clear();
    }

    pub(super) fn inherit_control_changes(
        &mut self,
        previous: &mut Self,
        managed: &FxHashSet<NodeId>,
        structure: StructureChanges,
        removed_host_attachments: BTreeSet<NodeId>,
    ) {
        std::mem::swap(&mut self.control_changes, &mut previous.control_changes);
        let changes = &mut self.control_changes;
        changes.structure.merge(structure);
        changes.nodes.retain(|node, index| {
            if managed.contains(node) {
                return true;
            }
            let unpublished = changes
                .spawned
                .remove(node)
                .is_some_and(|observed| !observed.into_inner());
            if unpublished && !removed_host_attachments.contains(node) {
                changes.structure.cancel_unpublished_removal(*node);
            } else if *index & LIVE != 0 {
                changes.removed.insert(*node);
            }
            false
        });
        changes
            .removed_host_attachments
            .extend(removed_host_attachments);
        changes.authored_ranks.clear();
        self.reindex_nodes();
        self.changed_properties
            .extend(previous.changed_properties.drain());
        self.changed_parts.append(&mut previous.changed_parts);
        self.reset_sessions.append(&mut previous.reset_sessions);
        std::mem::swap(&mut self.presence_changes, &mut previous.presence_changes);
    }

    /// Drains deduplicated authored presence changes for controller settlement.
    #[doc(hidden)]
    pub fn take_presence_changes(&mut self) -> SmallVec<[NodeId; 4]> {
        let mut changed = std::mem::take(&mut self.presence_changes);
        changed.sort_unstable();
        changed.dedup();
        changed
    }

    pub(crate) fn take_control_membership(
        &mut self,
    ) -> (
        BTreeMap<NodeId, AtomicBool>,
        BTreeSet<NodeId>,
        BTreeSet<NodeId>,
    ) {
        let changes = &mut self.control_changes;
        (
            std::mem::take(&mut changes.spawned),
            std::mem::take(&mut changes.removed),
            std::mem::take(&mut changes.removed_host_attachments),
        )
    }

    pub(crate) fn take_structure_changes(&mut self) -> StructureChanges {
        std::mem::take(&mut self.control_changes.structure)
    }

    pub(crate) fn has_structure_changes(&self) -> bool {
        !self.control_changes.structure.is_empty()
    }

    pub(crate) fn clear_structure_changes(&mut self) {
        self.control_changes.structure.clear_preserving_capacity();
    }

    pub(super) fn record_loop_reorder(
        &mut self,
        parent: NodeId,
        before: &[NodeId],
        after: &[NodeId],
    ) {
        let changes = &mut self.control_changes;
        let authored = |node: &NodeId| changes.nodes.contains_key(node);
        changes.structure.record_order(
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

    pub(super) fn has_authored_reorder(&self) -> bool {
        !self.control_changes.authored_ranks.is_empty()
    }

    pub(super) fn authored_order_key(&self, index: usize) -> SmallVec<[usize; 8]> {
        let ranks = &self.control_changes.authored_ranks;
        let mut order: SmallVec<_> =
            std::iter::successors(Some(index), |&index| self.nodes[index].parent)
                .map(|index| ranks.get(&index).copied().unwrap_or(index))
                .collect();
        order.reverse();
        order
    }

    /// Drains coalesced attachment and property changes in node ID order.
    pub fn take_delta(&mut self) -> MountDelta {
        let (spawned, removed, _) = self.take_control_membership();
        let changes = &mut self.control_changes;
        let (reordered, dirty_parents) = changes.structure.take(
            |node| {
                (node == self.root || changes.nodes.contains_key(&node)) && !removed.contains(&node)
            },
            |node| spawned.contains_key(&node),
        );
        let surviving = |node: &NodeId| {
            changes
                .nodes
                .get(node)
                .is_some_and(|index| index & LIVE != 0)
                && !spawned.contains_key(node)
        };
        let mut props_changed: Vec<_> = self.changed_properties.drain().filter(surviving).collect();
        props_changed.sort_unstable();
        let parts_changed = std::mem::take(&mut self.changed_parts)
            .into_iter()
            .filter(surviving)
            .collect();
        let sessions_reset = std::mem::take(&mut self.reset_sessions)
            .into_iter()
            .filter(surviving)
            .collect();
        MountDelta {
            spawned: spawned.into_keys().collect(),
            removed: removed.into_iter().collect(),
            props_changed,
            parts_changed,
            sessions_reset,
            reordered: reordered.into_iter().collect(),
            dirty_parents: dirty_parents.into_iter().collect(),
        }
    }

    /// Returns the host's tag descriptors used to admit this bundle.
    pub fn registered_tags(&self) -> &[TagSpec] {
        &self.tags
    }

    /// Resolves the verified cue asset and optional haptic configured on a controller.
    pub fn authored_cue(&self, store: &DataStore, node: NodeId) -> Option<CueSpec> {
        let asset = self.active_property(store, node, "cue_asset")?.as_u64()?;
        let cue = self.bundle.cue_id(u32::try_from(asset).ok()?)?;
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
