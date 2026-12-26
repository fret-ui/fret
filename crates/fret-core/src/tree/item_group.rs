//! Pure structural `@item_group` boundary state tracking (`.first_item` / `.last_item`).
//!
//! Opt-in per container with sparse storage (`0 B/node` overhead for non-participating nodes),
//! `O(1)` boundary updates on structural and visibility mutations, and zero implicit layout or
//! z-index side effects.

use smallvec::SmallVec;

use crate::layout::{Display, Position};
use crate::semantics::SemanticsFlags;
use crate::{NodeId, PseudoState, UiTree};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ItemGroupBounds {
    pub(crate) first: Option<NodeId>,
    pub(crate) last: Option<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemChildKind {
    Skip,
    Item,
    Contents,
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
            self.item_groups
                .insert(container, ItemGroupBounds::default());
            self.sync_item_group(container, None);
        } else {
            self.apply_item_group_bounds(container, ItemGroupBounds::default(), None);
            self.item_groups.remove(container);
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

    fn item_group_child_kind(&self, child: NodeId) -> ItemChildKind {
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
            return ItemChildKind::Skip;
        }
        let Some(flags) = self.styles.flags.get(child) else {
            return ItemChildKind::Skip;
        };
        match flags.display() {
            Display::None => ItemChildKind::Skip,
            Display::Contents => ItemChildKind::Contents,
            _ => {
                if self.styles.layout[child].position == Position::Absolute {
                    ItemChildKind::Skip
                } else {
                    ItemChildKind::Item
                }
            }
        }
    }

    fn first_flow_item(&self, container: NodeId) -> Option<NodeId> {
        let mut stack = SmallVec::<[(NodeId, usize); 8]>::new();
        stack.push((container, 0));
        while let Some((parent, index)) = stack.last_mut() {
            let children = self.children(*parent);
            let Some(&child) = children.get(*index) else {
                stack.pop();
                continue;
            };
            *index += 1;
            match self.item_group_child_kind(child) {
                ItemChildKind::Skip => continue,
                ItemChildKind::Item => return Some(child),
                ItemChildKind::Contents => stack.push((child, 0)),
            }
        }
        None
    }

    fn last_flow_item(&self, container: NodeId) -> Option<NodeId> {
        let mut stack = SmallVec::<[(NodeId, usize); 8]>::new();
        stack.push((container, self.children(container).len()));
        while let Some((parent, remaining)) = stack.last_mut() {
            let Some(index) = remaining.checked_sub(1) else {
                stack.pop();
                continue;
            };
            *remaining = index;
            let child = self.children(*parent)[index];
            match self.item_group_child_kind(child) {
                ItemChildKind::Skip => continue,
                ItemChildKind::Item => return Some(child),
                ItemChildKind::Contents => {
                    let len = self.children(child).len();
                    stack.push((child, len));
                }
            }
        }
        None
    }

    fn apply_item_group_bounds(
        &mut self,
        container: NodeId,
        next: ItemGroupBounds,
        skip_removed: Option<NodeId>,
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
            if skip_removed.is_none_or(|root| node != root && !self.is_lexically_within(node, root))
                && !affected.contains(&node)
            {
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

    fn sync_item_group(&mut self, container: NodeId, skip_removed: Option<NodeId>) {
        if !self.item_groups.contains_key(container) {
            return;
        }
        let first = self.first_flow_item(container);
        let last = if first.is_some() {
            self.last_flow_item(container)
        } else {
            None
        };
        self.apply_item_group_bounds(container, ItemGroupBounds { first, last }, skip_removed);
    }

    /// O(1) fast path when appending a child to `parent`.
    pub(crate) fn on_item_group_child_appended(&mut self, parent: NodeId, child: NodeId) {
        let Some(container) = self.item_group_at_or_above(parent) else {
            return;
        };
        match self.item_group_child_kind(child) {
            ItemChildKind::Skip => {}
            ItemChildKind::Item if container == parent => {
                let prev = self.item_groups[container];
                let next = ItemGroupBounds {
                    first: prev.first.or(Some(child)),
                    last: Some(child),
                };
                self.apply_item_group_bounds(container, next, None);
            }
            ItemChildKind::Item | ItemChildKind::Contents => {
                self.sync_item_group(container, None);
            }
        }
    }

    /// O(1) fast path when a child is unlinked for removal from `parent`.
    pub(crate) fn on_item_group_child_removed(&mut self, parent: NodeId, removed: NodeId) {
        let Some(container) = self.item_group_at_or_above(parent) else {
            return;
        };
        let prev = self.item_groups[container];
        let is_contents = self
            .styles
            .flags
            .get(removed)
            .is_some_and(|flags| flags.display() == Display::Contents);
        if !is_contents && prev.first != Some(removed) && prev.last != Some(removed) {
            return;
        }
        let first = if is_contents || prev.first == Some(removed) {
            self.first_flow_item(container)
        } else {
            prev.first
        };
        let last = if first.is_none() {
            None
        } else if is_contents || prev.last == Some(removed) {
            self.last_flow_item(container)
        } else {
            prev.last
        };
        self.apply_item_group_bounds(container, ItemGroupBounds { first, last }, Some(removed));
    }

    /// Updates `@item_group` bounds after removing all direct children of `parent`.
    pub(crate) fn on_item_group_children_cleared(&mut self, parent: NodeId) {
        let Some(container) = self.item_group_at_or_above(parent) else {
            return;
        };
        if container == parent {
            if let Some(slot) = self.item_groups.get_mut(container) {
                *slot = ItemGroupBounds::default();
            }
        } else {
            self.sync_item_group(container, None);
        }
    }

    /// Updates `@item_group` bounds when `child` moves between `old_parent` and `new_parent`.
    pub(crate) fn on_item_group_child_reparented(
        &mut self,
        child: NodeId,
        old_parent: Option<NodeId>,
        new_parent: Option<NodeId>,
    ) {
        if self.item_groups.is_empty() {
            return;
        }
        // Always refresh the old group first so boundary bits cleared from `child` (or its
        // `Display::Contents` descendants) cannot clobber bits assigned by `new_parent`.
        if let Some(old_group) = old_parent.and_then(|parent| self.item_group_at_or_above(parent)) {
            self.sync_item_group(old_group, None);
        }
        if let Some(new_parent) = new_parent {
            self.on_item_group_child_appended(new_parent, child);
        }
    }

    /// Updates `@item_group` bounds after `parent`'s children are reordered.
    pub(crate) fn on_item_group_reordered(&mut self, parent: NodeId) {
        if let Some(container) = self.item_group_at_or_above(parent) {
            self.sync_item_group(container, None);
        }
    }

    /// Updates the owning `@item_group` when a child's visibility, display, position, exit,
    /// or layer separation changes.
    pub(crate) fn sync_item_group_for_child(&mut self, child: NodeId) {
        let Some(container) = self.owning_item_group(child) else {
            return;
        };
        self.sync_item_group(container, None);
    }

    /// Cleans up boundary bits on surviving children when an `@item_group` container itself
    /// is removed or detached.
    pub(crate) fn clear_item_group_on_remove(&mut self, id: NodeId) {
        self.item_groups.remove(id);
    }
}
