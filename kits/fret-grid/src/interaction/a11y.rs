use super::CollectionRoot;
use crate::{Grid, GridSlot, ItemLocation, RowKey};
use fret_base::CachedEligibility;
use fret_core::behaviors::SelectionMode;
use fret_core::semantics::{A11yCursor, SemanticsFlags, SemanticsRole};
use fret_core::{ItemEligibility, NodeEligibility, NodeId, PseudoState, SeatId, UiTree, UiValue};
use std::collections::HashMap;

/// Sparse row restrictions and the number that affect selection. Read-only
/// items can still be selected, so they count only when also disabled or hidden.
#[derive(Debug, Default)]
pub(crate) struct Eligibility {
    cache: CachedEligibility<RowKey>,
    cursor: Option<A11yCursor>,
    eligibility_dirty: bool,
    unselectable: usize,
}

impl Eligibility {
    pub(crate) fn get(&self, key: &RowKey, generation: u64) -> Option<(ItemEligibility, bool)> {
        self.cache.get(key, generation)
    }

    pub(crate) fn unselectable(&self) -> usize {
        self.unselectable
    }

    // Seat-specific select-all may temporarily override the tree snapshot.
    pub(crate) fn record_for_seat(
        &mut self,
        key: &RowKey,
        generation: u64,
        flags: ItemEligibility,
        read_only: bool,
    ) {
        self.invalidate_snapshot();
        self.record(key, generation, flags, read_only);
    }

    pub(super) fn invalidate_snapshot(&mut self) {
        // Keep the tree journal subscribed even while all slots are recycled.
        self.eligibility_dirty = true;
    }

    fn record(&mut self, key: &RowKey, generation: u64, flags: ItemEligibility, read_only: bool) {
        if self
            .get(key, generation)
            .is_some_and(|(old, _)| !old.is_selectable())
        {
            self.unselectable -= 1;
        }
        self.unselectable += usize::from(!flags.is_selectable());
        self.cache.record(key, generation, flags, read_only);
    }

    pub(super) fn remove(&mut self, key: &RowKey, generation: u64) -> bool {
        let Some((flags, _)) = self.get(key, generation) else {
            return false;
        };
        self.unselectable -= usize::from(!flags.is_selectable());
        self.cache.remove(key)
    }

    pub(crate) fn retain_current(
        &mut self,
        locations: &HashMap<RowKey, ItemLocation>,
        unselectable: usize,
    ) {
        self.cache
            .retain_current(|key| locations.get(key).map(|loc| loc.generation));
        self.unselectable = unselectable;
    }

    pub(super) fn clear(&mut self) {
        self.cursor = None;
        self.eligibility_dirty = false;
        self.cache.clear();
        self.unselectable = 0;
    }
}

impl Grid {
    pub(super) fn snapshot_live_eligibility(&mut self, tree: &UiTree, parent: NodeId) {
        // Disabled, read-only and visibility changes can precede layout. Use
        // the semantic journal, including inherited changes and retirements.
        let snapshot = &mut self.slots.cached_eligibility;
        let dirty = std::mem::take(&mut snapshot.eligibility_dirty);
        if let Some(cursor) = &mut snapshot.cursor {
            // Advance even when a pool change already requires a full scan.
            if cursor
                .changes(tree)
                .is_ok_and(|mut changes| changes.next().is_none())
                && !dirty
                && self.slots.dirty_items.is_empty()
            {
                return;
            }
        } else {
            snapshot.cursor = Some(tree.subscribe_a11y_structure());
        }
        let parent_flags = tree.semantic_flags(parent);
        let inherited = tree.pseudo_state(parent);
        let parent_visible = NodeEligibility::projects_semantics(parent_flags);

        for (&node, resident) in &self.slots.targets {
            if !resident.token.occupant().is_live_in(tree) {
                continue;
            }
            if let GridSlot::Item(key) = &resident.tile.slot
                && let Some(location) = self.locations.get(key)
                // A removed key can return before its old slot is recycled.
                && location.generation <= self.slots.bound_item_generation
            {
                if self.slots.dirty_items.contains(&node) {
                    if self
                        .slots
                        .cached_eligibility
                        .remove(key, location.generation)
                    {
                        self.slots.eligibility_revision =
                            self.slots.eligibility_revision.wrapping_add(1);
                    }
                    continue;
                }
                let semantics = tree.semantic_flags(node);
                let previous = self
                    .slots
                    .cached_eligibility
                    .get(key, location.generation)
                    .unwrap_or((ItemEligibility::all(), false));
                let (mut flags, mut read_only) = previous;
                let visible = if parent_visible {
                    NodeEligibility::projects_semantics(semantics)
                } else {
                    tree.eligibility(node).is_a11y_projected()
                };
                flags.set(ItemEligibility::VISIBLE, visible);
                // Inherited pseudo bits hide local changes. Resolve those at
                // retirement, even if the journal saw no effective change.
                if !inherited.contains(PseudoState::DISABLED) {
                    let enabled = !semantics.contains(SemanticsFlags::DISABLED);
                    flags.set(
                        ItemEligibility::FOCUSABLE | ItemEligibility::SELECTABLE,
                        enabled,
                    );
                }
                if !inherited.contains(PseudoState::READ_ONLY) {
                    read_only = semantics.contains(SemanticsFlags::READ_ONLY);
                }
                if (flags, read_only) != previous {
                    self.slots.eligibility_revision =
                        self.slots.eligibility_revision.wrapping_add(1);
                    self.slots.cached_eligibility.record(
                        key,
                        location.generation,
                        flags,
                        read_only,
                    );
                }
            }
        }
    }

    pub(super) fn snapshot_masked_restrictions(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        key: &RowKey,
        inherited: PseudoState,
    ) {
        let Some(&ItemLocation { generation, .. }) = self.locations.get(key) else {
            return;
        };
        if generation > self.slots.bound_item_generation || tree.kind(node).is_none() {
            return;
        }
        let previous = self
            .slots
            .cached_eligibility
            .get(key, generation)
            .unwrap_or((ItemEligibility::all(), false));
        let (mut flags, mut read_only) = previous;
        // pseudo_state includes inheritance. While the parent holds the bit,
        // clearing the local property reports its old value without changing
        // effective state. Restore it for the pool's removal callback.
        let mut local = |property, bit, flag| {
            let set = tree
                .node_mut(node)
                .is_ok_and(|mut slot| slot.apply_property(property, &UiValue::Bool(false)));
            if set {
                tree.set_pseudo_state(node, bit, true);
            }
            set || tree
                .authored_semantics(node)
                .is_some_and(|sem| sem.flags.contains(flag))
                || tree.control_semantics(node).is_some_and(|sem| {
                    sem.state.contains(bit) || (bit == PseudoState::DISABLED && sem.aria_disabled)
                })
        };
        if inherited.contains(PseudoState::DISABLED) {
            let disabled = local("disabled", PseudoState::DISABLED, SemanticsFlags::DISABLED);
            flags.set(
                ItemEligibility::FOCUSABLE | ItemEligibility::SELECTABLE,
                !disabled,
            );
        }
        if inherited.contains(PseudoState::READ_ONLY) {
            read_only = local(
                "read-only",
                PseudoState::READ_ONLY,
                SemanticsFlags::READ_ONLY,
            ) || (tree.is_text_selectable(node)
                && tree
                    .text_edit(node)
                    .is_none_or(|edit| edit.config().is_none()));
        }
        if (flags, read_only) != previous {
            self.slots.eligibility_revision = self.slots.eligibility_revision.wrapping_add(1);
            self.slots
                .cached_eligibility
                .record(key, generation, flags, read_only);
        }
    }

    pub(crate) fn publish_collection_semantics(&mut self, tree: &mut UiTree, parent: NodeId) {
        let Some(owner) = tree.occupant_id(parent) else {
            return;
        };
        let current = tree.authored_semantics(parent);
        let role = current.map_or(SemanticsRole::Auto, |sem| sem.role);
        if self.slots.parent.is_some_and(|bound| bound != owner)
            || !matches!(
                role,
                SemanticsRole::Auto | SemanticsRole::ListBox | SemanticsRole::Grid
            )
        {
            return;
        }
        let size = self.collection_size();
        let published_role = if self.geometry.flow().is_some() {
            SemanticsRole::ListBox
        } else {
            SemanticsRole::Grid
        };
        let active = self
            .selection_cursor()
            .filter(|key| self.item_eligible(tree, SeatId::PRIMARY, None, key))
            .and_then(|key| self.visible_occupant(tree, key))
            .map(|occupant| occupant.node());
        self.slots.tree = Some(tree.id());
        let root = self.slots.collection.get_or_insert(CollectionRoot {
            owner,
            original_role: role,
            published_role,
        });
        root.published_role = published_role;
        publish_semantics(
            tree,
            parent,
            published_role,
            None,
            size,
            active,
            self.selected().mode() == SelectionMode::Multiple,
        );
    }

    pub(super) fn projected_selection(&self, tree: &UiTree, node: NodeId, key: &RowKey) -> bool {
        if self.selected().is_all_except() {
            let flags = tree.semantic_flags(node);
            if flags.contains(SemanticsFlags::DISABLED)
                || !NodeEligibility::projects_semantics(flags)
            {
                return false;
            }
        }
        self.marquee_selected(tree, key)
    }

    pub(crate) fn publish_selection(&mut self, tree: &mut UiTree, parent: NodeId) {
        self.refresh_drag_sources(tree, parent);
        for resident in self.slots.targets.values() {
            if let GridSlot::Item(key) = &resident.tile.slot
                && let Some(occupant) = self.slots.resident_occupant(tree, resident)
            {
                tree.set_pseudo_state(
                    occupant.node(),
                    PseudoState::SELECTED,
                    self.projected_selection(tree, occupant.node(), key),
                );
            }
        }
        self.publish_collection_semantics(tree, parent);
    }

    pub(crate) fn preserve_collection_role(&mut self, parent: NodeId) {
        if let Some(root) = self
            .slots
            .collection
            .as_mut()
            .filter(|root| root.owner.node() == parent)
        {
            root.original_role = root.published_role;
        }
    }

    fn collection_size(&self) -> Option<usize> {
        if self.geometry.flow().is_some() {
            Some(self.locations.len())
        } else {
            Some(self.row_count())
        }
    }
}

pub(super) fn publish_semantics(
    tree: &mut UiTree,
    node: NodeId,
    role: SemanticsRole,
    position: Option<usize>,
    count: Option<usize>,
    active: Option<NodeId>,
    multiselectable: bool,
) {
    let current = tree.authored_semantics(node);
    if current.is_some_and(|sem| {
        (
            sem.role,
            sem.position_in_set,
            sem.size_of_set,
            sem.active_descendant,
            sem.multiselectable,
        ) == (role, position, count, active, multiselectable)
    }) {
        return;
    }
    let mut sem = current.cloned().unwrap_or_default();
    sem.role = role;
    sem.position_in_set = position;
    sem.size_of_set = count;
    sem.active_descendant = active;
    sem.multiselectable = multiselectable;
    tree.node_mut(node)
        .and_then(|mut node| node.set_semantics(Some(sem)))
        .unwrap_or_default();
}
