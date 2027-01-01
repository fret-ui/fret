mod a11y;
mod drag;
mod focus;
mod slots;

use a11y::Eligibility;
use drag::{CachedGroupPayload, DragPayloadMapper};
use focus::ReadyFocus;
pub(super) use slots::set_slot_geometry;

use crate::selection::SelectionPress;
use crate::{Cell, Grid, GridPlan, GridSlot, GridTile, Place, RowKey};
use fret_base::{NodePool, NodeSlotToken, VirtualFocus};
use fret_core::input::{DragKindId, DragPayload};
use fret_core::semantics::SemanticsRole;
use fret_core::{NodeId, OccupantId, PointerId, SpringLoad, TreeId, UiTree};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};

/// Drag kind for the built-in item move protocol shared by grid instances.
pub const GRID_ITEM_DRAG: DragKindId = DragKindId(u32::from_be_bytes(*b"FGRD"));
static NEXT_INSTANCE: AtomicU32 = AtomicU32::new(1);

#[derive(Debug, Default)]
struct SyncBuffers {
    plan: GridPlan,
    pins: HashSet<Cell>,
    slot_keys: Vec<SlotKey>,
    order: Vec<usize>,
    root_order: Vec<NodeId>,
    managed: HashSet<NodeId>,
    row_order: Vec<NodeId>,
    occupancies: HashMap<GridSlot, u64>,
}

#[derive(Debug)]
pub(crate) struct Slots {
    buffers: SyncBuffers,
    instance: u32,
    pool: NodePool<SlotKey>,
    dirty_items: HashSet<NodeId>,
    tree: Option<TreeId>,
    parent: Option<OccupantId>,
    pub(super) placeholder: Option<OccupantId>,
    managed_focus: bool,
    collection: Option<CollectionRoot>,
    rows: HashMap<usize, NodeId>,
    targets: HashMap<NodeId, ResidentSlot>,
    bound_item_generation: u64,
    pub(super) cached_eligibility: Eligibility,
    pub(super) selection_presses: HashMap<PointerId, SelectionPress>,
    drag_mapper: Option<DragPayloadMapper>,
    eligibility_revision: u64,
    group_payload: CachedGroupPayload,
    payloads: HashMap<NodeId, Option<DragPayload>>,
    spring_targets: HashMap<GridSlot, SpringLoad>,
    focus: VirtualFocus<RowKey>,
    focus_revealed: Option<u64>,
    focus_ready: Option<ReadyFocus>,
    visible: Option<VisibleWindow>,
    occupancy_generation: u64,
    occupancies: HashMap<GridSlot, u64>,
    root_drop_generation: u64,
    root_drop: Option<RootDrop>,
}

#[derive(Debug)]
struct RootDrop {
    node: NodeId,
    generation: u64,
}

/// The model binding issued to the pool. A recycled node gets a new tree occupant epoch.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SlotKey {
    slot: GridSlot,
    generation: u64,
}

#[derive(Debug)]
struct ResidentSlot {
    tile: GridTile,
    token: NodeSlotToken,
    generation: u64,
}

#[derive(Debug)]
struct VisibleWindow {
    scroll: [f64; 2],
    viewport: [f64; 2],
    rows: Range<usize>,
    columns: Range<usize>,
    sticky_bottom: f64,
}

#[derive(Debug)]
struct CollectionRoot {
    owner: OccupantId,
    original_role: SemanticsRole,
    published_role: SemanticsRole,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            pool: NodePool::default(),
            dirty_items: HashSet::new(),
            buffers: SyncBuffers::default(),
            tree: None,
            parent: None,
            placeholder: None,
            managed_focus: false,
            collection: None,
            rows: HashMap::new(),
            targets: HashMap::new(),
            bound_item_generation: 0,
            cached_eligibility: Eligibility::default(),
            selection_presses: HashMap::new(),
            drag_mapper: None,
            eligibility_revision: 0,
            group_payload: CachedGroupPayload::default(),
            payloads: HashMap::new(),
            spring_targets: HashMap::new(),
            focus: VirtualFocus::default(),
            focus_revealed: None,
            focus_ready: None,
            visible: None,
            occupancy_generation: 0,
            occupancies: HashMap::new(),
            root_drop_generation: 0,
            root_drop: None,
        }
    }
}

impl Slots {
    fn slot_key(&self, slot: GridSlot, matrix_cell: Option<Cell>) -> SlotKey {
        let generation = match matrix_cell {
            Some(cell) => self.occupancies.get(&GridSlot::Empty(cell)),
            None => self.occupancies.get(&slot),
        };
        SlotKey {
            slot,
            generation: generation.copied().unwrap_or(self.occupancy_generation),
        }
    }

    pub(super) fn item_occupant(
        &self,
        tree: &UiTree,
        key: &RowKey,
        place: Place,
    ) -> Option<OccupantId> {
        let cell = match place {
            Place::Matrix(cell) => Some(cell),
            Place::Flow { .. } => None,
        };
        let slot = self.slot_key(GridSlot::Item(key.clone()), cell);
        let token = self.pool.slot_token(&slot)?;
        let resident = self.targets.get(&token.occupant().node())?;
        self.resident_occupant(tree, resident)
    }

    fn resident_occupant(&self, tree: &UiTree, resident: &ResidentSlot) -> Option<OccupantId> {
        let parent = self.parent.filter(|owner| owner.is_live_in(tree))?.node();
        let occupant = resident.token.occupant();
        let container = self
            .rows
            .get(&resident.tile.cell.row)
            .copied()
            .unwrap_or(parent);
        (occupant.is_live_in(tree)
            && tree.parent(occupant.node()) == Some(container)
            && (container == parent || tree.parent(container) == Some(parent)))
        .then_some(occupant)
    }
}

impl Grid {
    pub(crate) fn slot_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.slots.pool.nodes()
    }

    pub(super) fn slot_parent_in(&self, tree: &UiTree) -> Option<NodeId> {
        self.slots
            .parent
            .filter(|owner| owner.is_live_in(tree))
            .map(|owner| owner.node())
    }

    pub(super) fn resident_item(&self, tree: &UiTree, node: NodeId) -> Option<&RowKey> {
        let resident = self.slots.targets.get(&node)?;
        let GridSlot::Item(key) = &resident.tile.slot else {
            return None;
        };
        (self
            .slots
            .item_occupant(tree, key, self.locations.get(key)?.place)?
            .node()
            == node)
            .then_some(key)
    }

    pub(super) fn item_at_node(
        &self,
        tree: &UiTree,
        parent: NodeId,
        node: NodeId,
    ) -> Option<OccupantId> {
        if self.slot_parent_in(tree) != Some(parent) {
            return None;
        }
        std::iter::successors(Some(node), |&node| tree.parent(node))
            .take_while(|&node| node != parent)
            .find_map(|node| {
                self.resident_item(tree, node)?;
                Some(self.slots.targets.get(&node)?.token.occupant())
            })
    }

    /// Requests one content refresh for a resident key. Offscreen items
    /// bind fresh content on entry and evict stale cached eligibility.
    /// Returns false for unknown keys.
    pub fn invalidate_item(&mut self, key: &RowKey) -> bool {
        if !self.locations.contains_key(key) {
            return false;
        }
        if let Some(node) = self.node(&GridSlot::Item(key.clone())) {
            self.slots.dirty_items.insert(node);
        } else {
            self.evict_offscreen_eligibility(key);
        }
        true
    }

    pub(super) fn invalidate_changed_residents(
        &mut self,
        sections: &[crate::GridSection],
        locations: &HashMap<RowKey, crate::ItemLocation>,
    ) {
        for (&node, resident) in &self.slots.targets {
            if let GridSlot::Item(key) = &resident.tile.slot
                && let Some(Place::Flow { section, index }) =
                    locations.get(key).map(|loc| loc.place)
                && self
                    .item(key)
                    .is_some_and(|old| old.value != sections[section].items[index].value)
            {
                self.slots.dirty_items.insert(node);
            }
        }
    }

    pub(super) fn evict_offscreen_eligibility(&mut self, key: &RowKey) {
        if let Some(location) = self.locations.get(key)
            && self
                .slots
                .cached_eligibility
                .remove(key, location.generation)
        {
            self.slots.eligibility_revision = self.slots.eligibility_revision.wrapping_add(1);
            self.slots.group_payload.members.take();
        }
    }

    /// Returns the pooled node for a resident slot, if currently bound.
    pub fn node(&self, slot: &GridSlot) -> Option<NodeId> {
        let cell = match slot {
            GridSlot::Item(key) => match self.locations.get(key)?.place {
                Place::Matrix(cell) => Some(cell),
                Place::Flow { .. } => None,
            },
            GridSlot::Empty(cell) => Some(*cell),
            GridSlot::Header(_) => None,
        };
        self.slots
            .pool
            .get(&self.slots.slot_key(slot.clone(), cell))
    }
}
