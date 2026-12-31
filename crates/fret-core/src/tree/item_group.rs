//! Pure structural `@item_group` boundary state tracking (`.first_item` / `.last_item`).
//!
//! Opt-in per container with sparse storage (`0 B/node` overhead for non-participating nodes),
//! `O(1)` boundary updates on structural and visibility mutations, and zero implicit layout or
//! z-index side effects.

use crate::tree::NodeCapabilities as Caps;
use smallvec::SmallVec;

use crate::layout::{Display, Position};
use crate::semantics::SemanticsFlags;
use crate::{NodeId, PseudoState, UiTree};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ItemGroupBounds {
    pub(crate) first: Option<NodeId>,
    pub(crate) last: Option<NodeId>,
}

/// Each bit selects a nonempty child or a nonempty word on the level below.
/// The height is bounded by the number of six-bit digits in a node index.
/// Stable slots avoid renumbering siblings on removal. Append compacts holes
/// when they outnumber live children, keeping storage proportional to peak use.
#[derive(Debug, Default)]
pub(super) struct FlowIndex {
    slots: Vec<ItemGroupBounds>,
    levels: Vec<Vec<u64>>,
}

impl FlowIndex {
    fn append(&mut self, bounds: ItemGroupBounds) -> usize {
        let slot = self.slots.len();
        self.slots.push(ItemGroupBounds::default());
        let mut word = slot / 64;
        for level in 0.. {
            if level == self.levels.len() {
                // A newly added top level summarizes the previous first word.
                let first = self.levels.last().is_some_and(|words| words[0] != 0);
                self.levels.push(vec![u64::from(first)]);
            }
            if word == self.levels[level].len() {
                self.levels[level].push(0);
            }
            if word == 0 {
                break;
            }
            word /= 64;
        }
        self.set(slot, bounds);
        slot
    }

    fn set(&mut self, mut index: usize, bounds: ItemGroupBounds) {
        self.slots[index] = bounds;
        let present = bounds.first.is_some();
        for level in &mut self.levels {
            let mask = 1 << (index % 64);
            index /= 64;
            let word = &mut level[index];
            let empty = *word == 0;
            if present {
                *word |= mask;
            } else {
                *word &= !mask;
            }
            if empty == (*word == 0) {
                break;
            }
        }
    }

    fn bounds(&self) -> ItemGroupBounds {
        let (mut first, mut last) = (0usize, 0usize);
        for level in self.levels.iter().rev() {
            if level[first] == 0 {
                return ItemGroupBounds::default();
            }
            first = first * 64 + level[first].trailing_zeros() as usize;
            last = last * 64 + 63 - level[last].leading_zeros() as usize;
        }
        if self.slots.is_empty() {
            return ItemGroupBounds::default();
        }
        ItemGroupBounds {
            first: self.slots[first].first,
            last: self.slots[last].last,
        }
    }
}

impl UiTree {
    /// Opts a container into or out of `@item_group` boundary tracking.
    ///
    /// When enabled, the container maintains [`PseudoState::FIRST_ITEM`] and
    /// [`PseudoState::LAST_ITEM`] on its first and last visible in-flow items (skipping
    /// `Display::None`, exiting snapshots, `Position::Absolute`, hidden semantics, and
    /// separated/portal layers, while traversing `Display::Contents` wrappers transparently).
    /// A single visible item receives both `FIRST_ITEM | LAST_ITEM`.
    ///
    /// Returns `true` when membership changed.
    pub fn set_item_group(&mut self, container: NodeId, enabled: bool) -> bool {
        if !self.links.contains_key(container) {
            return false;
        }
        let was_enabled = self.item_groups.contains_key(container);
        if was_enabled == enabled {
            return false;
        }
        if enabled {
            self.note(container, Caps::ITEM_GROUP);
            self.item_groups
                .insert(container, ItemGroupBounds::default());
            // Release outer ownership before publishing the inner endpoints.
            self.sync_item_group_for_child(container);
            self.ensure_flow_index(container);
            self.publish_flow(container, None);
        } else {
            self.apply_item_group_bounds(container, ItemGroupBounds::default(), None);
            self.item_groups.remove(container);
            self.sync_item_group_for_child(container);
        }
        true
    }

    /// Reports whether `container` currently tracks `@item_group` boundary states.
    pub fn is_item_group(&self, container: NodeId) -> bool {
        self.links.contains_key(container) && self.item_groups.contains_key(container)
    }

    /// Returns the currently tracked `(first_item, last_item)` for an `@item_group` container,
    /// or `None` if the node is not an item group or has no visible flow items.
    pub fn item_group_bounds(&self, container: NodeId) -> Option<(NodeId, NodeId)> {
        let bounds = self.item_groups.get(container)?;
        Some((bounds.first?, bounds.last?))
    }

    pub(crate) fn is_in_item_group(&self, id: NodeId) -> bool {
        self.owning_item_group(id).is_some()
    }

    fn item_group_at_or_above(&self, mut node: NodeId) -> Option<NodeId> {
        if self.item_groups.is_empty() {
            return None;
        }
        loop {
            if self.item_groups.contains_key(node) {
                return Some(node);
            }
            if self
                .styles
                .flags
                .get(node)
                .is_none_or(|flags| flags.display() != Display::Contents)
            {
                return None;
            }
            node = self.parent(node)?;
        }
    }

    fn owning_item_group(&self, id: NodeId) -> Option<NodeId> {
        if self.item_groups.is_empty() {
            return None;
        }
        self.item_group_at_or_above(self.parent(id)?)
    }

    fn flow_contribution(&mut self, child: NodeId) -> ItemGroupBounds {
        self.track_observation(|stats| stats.item_group_visits += 1);
        if !self.links.contains_key(child)
            || self.is_exiting_snapshot(child)
            || self.pseudo_state(child).contains(PseudoState::EXITING)
            || self.layers.separates_layout(child)
            || self.portal_parent(child).is_some()
            || self.layers.is_placement_hidden(child)
            || self.panel_parked_in_flow(child)
            || self
                .authored_semantics(child)
                .is_some_and(|sem| sem.flags.contains(SemanticsFlags::HIDDEN))
        {
            return ItemGroupBounds::default();
        }
        match self.styles.flags[child].display() {
            Display::Contents if !self.is_item_group(child) => self.flow_indices[child].bounds(),
            Display::None | Display::Contents => ItemGroupBounds::default(),
            _ if self.styles.layout[child].position == Position::Absolute => {
                ItemGroupBounds::default()
            }
            _ => ItemGroupBounds {
                first: Some(child),
                last: Some(child),
            },
        }
    }

    fn apply_item_group_bounds(
        &mut self,
        container: NodeId,
        next: ItemGroupBounds,
        skip: Option<NodeId>,
    ) {
        let Some(slot) = self.item_groups.get_mut(container) else {
            return;
        };
        let prev = *slot;
        if prev == next {
            return;
        }
        *slot = next;
        let mut affected = SmallVec::<[NodeId; 4]>::new();
        for node in [prev.first, prev.last, next.first, next.last]
            .into_iter()
            .flatten()
        {
            if skip.is_none_or(|root| node != root) && !affected.contains(&node) {
                affected.push(node);
            }
        }
        for node in affected {
            if !self.links.contains_key(node) {
                continue;
            }
            let mut state = self.pseudo_state(node);
            state.set(PseudoState::FIRST_ITEM, next.first == Some(node));
            state.set(PseudoState::LAST_ITEM, next.last == Some(node));
            self.write_pseudo(node, state);
        }
    }

    // Build missing wrapper summaries bottom-up only on enrollment or structural edits.
    fn ensure_flow_index(&mut self, root: NodeId) {
        if self.flow_indices.contains_key(root) {
            return;
        }
        let mut pending = vec![(root, 0)];
        while let Some((parent, index)) = pending.last_mut() {
            if let Some(&child) = self.children(*parent).get(*index) {
                *index += 1;
                if self.styles.flags[child].display() == Display::Contents
                    && !self.flow_indices.contains_key(child)
                {
                    pending.push((child, 0));
                }
            } else {
                let parent = *parent;
                pending.pop();
                self.rebuild_flow_index(parent);
            }
        }
    }

    fn rebuild_flow_index(&mut self, parent: NodeId) {
        let mut index = FlowIndex::default();
        for i in 0..self.children(parent).len() {
            let child = self.children(parent)[i];
            let slot = index.append(self.flow_contribution(child));
            self.note(child, Caps::ITEM_GROUP);
            self.flow_slots.insert(child, slot);
        }
        self.note(parent, Caps::ITEM_GROUP);
        self.flow_indices.insert(parent, index);
    }

    fn publish_flow(&mut self, mut parent: NodeId, skip: Option<NodeId>) {
        loop {
            if self.is_item_group(parent) {
                self.apply_item_group_bounds(parent, self.flow_indices[parent].bounds(), skip);
                break;
            }
            if self.styles.flags[parent].display() != Display::Contents {
                break;
            }
            let Some(&slot) = self.flow_slots.get(parent) else {
                break;
            };
            let Some(outer) = self.parent(parent) else {
                break;
            };
            let next = self.flow_contribution(parent);
            let index = &mut self.flow_indices[outer];
            if index.slots[slot] == next {
                break;
            }
            index.set(slot, next);
            parent = outer;
        }
    }

    pub(crate) fn on_item_group_child_appended(&mut self, parent: NodeId, child: NodeId) {
        let Some(index) = self.flow_indices.get(parent) else {
            return;
        };
        let compact = index.slots.len() > 2 * self.children(parent).len();
        if self.styles.flags[child].display() == Display::Contents {
            self.ensure_flow_index(child);
        }
        if compact {
            self.rebuild_flow_index(parent);
        } else {
            let next = self.flow_contribution(child);
            let slot = self.flow_indices[parent].append(next);
            self.note(child, Caps::ITEM_GROUP);
            self.flow_slots.insert(child, slot);
        }
        self.publish_flow(parent, None);
    }

    pub(crate) fn on_item_group_child_removed(&mut self, parent: NodeId, child: NodeId) {
        if let Some(slot) = self.flow_slots.remove(child) {
            self.flow_indices[parent].set(slot, ItemGroupBounds::default());
            self.publish_flow(parent, None);
        }
    }

    pub(crate) fn on_item_group_children_cleared(&mut self, parent: NodeId) {
        if self.flow_indices.contains_key(parent) {
            self.flow_indices[parent] = FlowIndex::default();
            self.publish_flow(parent, None);
        }
    }

    pub(crate) fn on_item_group_child_reparented(
        &mut self,
        child: NodeId,
        old: Option<NodeId>,
        new: Option<NodeId>,
    ) {
        if let Some(parent) = old {
            self.on_item_group_child_removed(parent, child);
        }
        if let Some(parent) = new {
            self.on_item_group_child_appended(parent, child);
        }
    }

    pub(crate) fn on_item_group_reordered(&mut self, parent: NodeId) {
        if self.flow_indices.contains_key(parent) {
            self.rebuild_flow_index(parent);
            self.publish_flow(parent, None);
        }
    }

    pub(crate) fn sync_item_group_for_child(&mut self, child: NodeId) {
        self.update_flow_child(child, None);
    }

    fn update_flow_child(&mut self, child: NodeId, skip: Option<NodeId>) {
        let Some(&slot) = self.flow_slots.get(child) else {
            return;
        };
        let Some(parent) = self.parent(child) else {
            return;
        };
        if self.styles.flags[child].display() == Display::Contents {
            self.ensure_flow_index(child);
        }
        let next = self.flow_contribution(child);
        self.flow_indices[parent].set(slot, next);
        self.publish_flow(parent, skip);
    }

    // The caller publishes this node's exit and boundary bits as one transition.
    pub(crate) fn sync_exit_boundaries(
        &mut self,
        id: NodeId,
        mut state: PseudoState,
    ) -> PseudoState {
        self.update_flow_child(id, Some(id));
        if let Some(group) = self.owning_item_group(id) {
            let bounds = self.item_groups[group];
            state.set(PseudoState::FIRST_ITEM, bounds.first == Some(id));
            state.set(PseudoState::LAST_ITEM, bounds.last == Some(id));
        }
        state
    }
}
