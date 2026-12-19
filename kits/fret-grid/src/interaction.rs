use std::{
    collections::{HashMap, HashSet},
    fmt,
    ops::Range,
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

use fret_base::{
    CachedEligibility, NodePool, NodeSlotToken, VirtualFocus, VirtualFocusAnchor,
    VirtualFocusRequest,
};
use fret_core::{
    DragEffect, DragPreview, DragPreviewContent, FocusMode, ItemEligibility, NavDirection,
    NodeEligibility, NodeId, NodeKind, NodeStyle, OccupantId, PointerFilter, PointerId,
    PseudoState, SeatId, SpringLoad, SpringLoadEvent, TreeError, TreeId, UiAction, UiTree,
    behaviors::{Interaction, SelectionMode},
    input::{ControlKeys, DragKindId, DragPayload, DragSession, DropTarget, DropZone, DropZones},
    layout::{EdgeInsets, Length, Position},
    semantics::{SemanticsActions, SemanticsFlags, SemanticsRole},
};

use crate::{
    Cell, Data, Grid, GridError, GridItem, GridPlan, GridSlot, GridTile, ItemLocation, Place,
    PoolChange, RowKey, selection::SelectionPress,
};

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
    pub(super) cached_eligibility: CachedEligibility<RowKey>,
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
struct ReadyFocus {
    sequence: u64,
    token: NodeSlotToken,
    wait_for_layout: Option<u64>,
}

#[derive(Debug)]
struct VisibleWindow {
    scroll: [f64; 2],
    viewport: [f64; 2],
    rows: Range<usize>,
    columns: Range<usize>,
    sticky_bottom: f64,
}

type PayloadMap = dyn Fn(&GridItem) -> Option<DragPayload> + Send + Sync;

struct DragPayloadMapper(Box<PayloadMap>);

impl fmt::Debug for DragPayloadMapper {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DragPayloadMapper")
            .finish_non_exhaustive()
    }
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
            cached_eligibility: CachedEligibility::default(),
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

#[derive(Debug)]
struct ItemMove {
    items: Vec<(RowKey, Place, Place)>,
    primary: usize,
    swap: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct GroupRevision {
    selection_revision: u64,
    order_revision: u64,
    item_generation: u64,
    eligibility_revision: u64,
}

#[derive(Debug, Default)]
struct CachedGroupPayload {
    revision: GroupRevision,
    token: u64,
    members: OnceLock<Vec<(RowKey, u64)>>,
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
        let resident = self.targets.get(&token.occupant().node)?;
        self.resident_occupant(tree, resident)
    }

    fn resident_occupant(&self, tree: &UiTree, resident: &ResidentSlot) -> Option<OccupantId> {
        let parent = self.parent.filter(|owner| owner.is_live_in(tree))?.node;
        let occupant = resident.token.occupant();
        let container = self
            .rows
            .get(&resident.tile.cell.row)
            .copied()
            .unwrap_or(parent);
        (occupant.is_live_in(tree)
            && tree.parent(occupant.node) == Some(container)
            && (container == parent || tree.parent(container) == Some(parent)))
        .then_some(occupant)
    }
}

impl Grid {
    /// Supplies drag payloads for item slots at the next `sync_nodes`. A `None` result disables
    /// dragging that item. A changed payload retires any live drag from the item. The mapper can
    /// use project identities carried in the item's data.
    pub fn set_drag_payload_mapper(
        &mut self,
        map: impl Fn(&GridItem) -> Option<DragPayload> + Send + Sync + 'static,
    ) {
        self.slots.drag_mapper = Some(DragPayloadMapper(Box::new(map)));
    }

    /// Restores the grid's default item payloads at the next `sync_nodes`.
    pub fn clear_drag_payload_mapper(&mut self) {
        self.slots.drag_mapper = None;
    }

    /// Configures an item or category header to activate on transfer hover. The setting
    /// follows the model key across virtualization and takes effect on the next node sync.
    pub fn set_spring_load(&mut self, slot: GridSlot, config: Option<SpringLoad>) -> bool {
        let Some(config) = config else {
            return self.slots.spring_targets.remove(&slot).is_some();
        };
        let exists = match &slot {
            GridSlot::Item(key) => self.item(key).is_some(),
            GridSlot::Header(key) => self.category(key).is_some(),
            GridSlot::Empty(_) => false,
        };
        if !exists {
            return false;
        }
        self.slots.spring_targets.insert(slot, config);
        true
    }

    /// Takes a ready dwell for this grid after Core advances its injected clock. The
    /// host can expand the category or open the item while the transfer remains active.
    pub fn take_spring_load(&self, tree: &mut UiTree) -> Option<(GridSlot, SpringLoadEvent)> {
        self.slot_parent_in(tree)?;
        let event = tree.take_spring_load_matching(|event| {
            self.slots
                .targets
                .get(&event.target.node)
                .is_some_and(|resident| {
                    resident.token.occupant() == event.target
                        && self.slots.spring_targets.contains_key(&resident.tile.slot)
                })
        })?;
        let resident = self.slots.targets.get(&event.target.node)?;
        self.slots.resident_occupant(tree, resident)?;
        Some((resident.tile.slot.clone(), event))
    }

    pub(crate) fn slot_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.slots.pool.nodes()
    }

    pub(super) fn slot_parent_in(&self, tree: &UiTree) -> Option<NodeId> {
        self.slots
            .parent
            .filter(|owner| owner.is_live_in(tree))
            .map(|owner| owner.node)
    }

    pub(super) fn resident_item(&self, tree: &UiTree, node: NodeId) -> Option<&RowKey> {
        let resident = self.slots.targets.get(&node)?;
        let GridSlot::Item(key) = &resident.tile.slot else {
            return None;
        };
        (self
            .slots
            .item_occupant(tree, key, self.locations.get(key)?.place)?
            .node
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

    pub(super) fn evict_offscreen_eligibility(&mut self, key: &RowKey) {
        if self.slots.cached_eligibility.remove(key) {
            self.slots.eligibility_revision = self.slots.eligibility_revision.wrapping_add(1);
            self.slots.group_payload.members.take();
        }
    }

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

    /// Reports an external focus ownership transition for a seat.
    pub fn note_focus_ownership_changed(&mut self, seat: SeatId) {
        self.slots.focus.note_focus_ownership_changed(seat);
        self.cancel_marquee(seat);
    }

    /// Reports a transition of the presenting surface, including a window blur.
    pub fn note_surface_presentation_changed(&mut self, surface: NodeId) {
        self.slots.focus.note_surface_presentation_changed(surface);
        self.slots.selection_presses.clear();
        self.cancel_marquees();
    }

    /// Reveals the indicated item. Call `sync_nodes`, layout, and then `settle_focus`.
    /// Report external focus and surface transitions while the request is pending.
    pub fn focus_item(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        key: &RowKey,
    ) -> bool {
        let Some(parent) = self.slot_parent_in(tree) else {
            return false;
        };
        let Some(key) = self
            .locations
            .get_key_value(key)
            .map(|(key, _)| key.clone())
        else {
            return false;
        };
        if !self.item_eligible(tree, seat, Some(surface), &key) {
            return false;
        }
        if tree.focus_mode(parent) == FocusMode::None {
            tree.set_control_focus_mode(parent, Some(FocusMode::Accessibility));
            self.slots.managed_focus = true;
        }
        if !self.slots.focus.request(tree, surface, parent, seat, key) {
            return false;
        }
        self.reveal_pending_focus(tree);
        self.publish_collection_semantics(tree, parent);
        true
    }

    /// Commits synchronized focus requests once the host has laid out the receiving surface.
    pub fn settle_focus(&mut self, tree: &mut UiTree) {
        let Some(owner) = self.slot_parent_in(tree) else {
            self.slots.focus.clear();
            self.slots.focus_ready = None;
            return;
        };
        if let Some(request) = self.slots.focus.first() {
            let seat = request.seat;
            if !request.is_current(tree, owner) {
                self.cancel_focus(seat);
            } else if let Some(ready) = self.slots.focus_ready.as_ref().filter(|ready| {
                ready.sequence == request.sequence
                    && ready.wait_for_layout != Some(tree.settled_layout_revision())
            }) {
                let key = &request.key;
                let occupant = self.visible_occupant(tree, key);
                if occupant == Some(ready.token.occupant())
                    && self.item_eligible(tree, seat, Some(request.surface), key)
                    && request
                        .resolve_occupant(tree, ready.token.occupant())
                        .is_some_and(|node| tree.bounds(node).is_some())
                {
                    self.set_cursor_for_seat(seat, key.clone());
                }
                self.cancel_focus(seat);
            }
        }
        if let Some(request) = self.slots.focus.first() {
            tree.request_anim_frame(request.surface);
        }
        self.publish_collection_semantics(tree, owner);
    }

    pub(super) fn reveal_cell(&mut self, cell: Cell) {
        if let Some(next) = self.cell_reveal(cell, None) {
            self.scroll_to(next);
        }
    }

    fn reveal_pending_focus(&mut self, tree: &UiTree) {
        if let Some(request) = self.slots.focus.first()
            && self.slots.focus_revealed != Some(request.sequence)
            && self
                .slot_parent_in(tree)
                .is_some_and(|parent| request.is_current(tree, parent))
            && let Some(cell) = self.cell_of(&request.key)
            && let Some(next) = self.cell_reveal(cell, Some((tree, request)))
        {
            self.slots.focus_revealed = Some(request.sequence);
            self.scroll_to(next);
        }
    }

    fn cell_reveal(
        &self,
        cell: Cell,
        request: Option<(&UiTree, &VirtualFocusRequest<RowKey>)>,
    ) -> Option<[f64; 2]> {
        let [columns, rows] = &self.geometry.axes;
        Some([
            columns.reveal(
                cell.column,
                self.scroll[0],
                self.viewport[0],
                [0.0; 2],
                request,
            )?,
            rows.reveal(
                cell.row,
                self.scroll[1],
                self.viewport[1],
                [self.sticky_inset(cell.row), 0.0],
                request,
            )?,
        ])
    }

    fn visible_occupant(&self, tree: &UiTree, key: &RowKey) -> Option<OccupantId> {
        let window = self.slots.visible.as_ref()?;
        let cell = self.cell_of(key)?;
        if window.scroll != self.scroll
            || window.viewport != self.viewport
            || !window.rows.contains(&cell.row)
            || !window.columns.contains(&cell.column)
        {
            return None;
        }
        let occupant = self
            .slots
            .item_occupant(tree, key, self.locations.get(key)?.place)?;
        let resident = self.slots.targets.get(&occupant.node)?;
        (resident.tile.cell == cell
            && resident.tile.rect.y + resident.tile.rect.height > window.sticky_bottom)
            .then_some(occupant)
    }

    pub(super) fn sticky_inset(&self, row: usize) -> f64 {
        self.geometry
            .flow()
            .filter(|rows| {
                self.options.sticky_headers
                    && rows.header_height < self.viewport[1]
                    && rows.has_header_before(row)
            })
            .map_or(0.0, |rows| rows.header_height)
    }

    pub(super) fn prune_focus(&mut self) {
        self.slots
            .focus
            .retain(|request| self.locations.contains_key(&request.key));
    }

    pub(super) fn cancel_focus(&mut self, seat: SeatId) {
        self.slots.focus.cancel(seat);
    }

    pub(super) fn reset_sessions(&mut self, tree: &mut UiTree) {
        self.reset_marquee_drag(tree);
        self.slots.focus.clear();
        self.slots.focus_revealed = None;
        self.slots.focus_ready = None;
        self.slots.selection_presses.clear();
        self.cancel_marquees();
        self.typeahead.clear();
    }

    /// Reuses nodes for surviving keys and assigns layout and collection metadata to the slots.
    /// `bind` supplies content on each new or recycled slot. Run Fret layout after this call.
    pub fn sync_nodes(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        pins: &[Cell],
        mut bind: impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>),
    ) -> Result<GridPlan, GridError> {
        self.sync_nodes_borrowed(tree, parent, pins, &mut bind)?;
        Ok(std::mem::take(&mut self.slots.buffers.plan))
    }

    /// Reuses the previous tile storage and sort buffers. The plan lives until the next mutation.
    pub fn sync_nodes_borrowed(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        pins: &[Cell],
        mut bind: impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>),
    ) -> Result<&GridPlan, GridError> {
        let mut buffers = std::mem::take(&mut self.slots.buffers);
        let result = self.sync_into(tree, parent, pins, &mut bind, &mut buffers);
        self.slots.buffers = buffers;
        result?;
        Ok(&self.slots.buffers.plan)
    }

    fn sync_into(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        pins: &[Cell],
        mut bind: impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>),
        buffers: &mut SyncBuffers,
    ) -> Result<(), GridError> {
        let owner = tree.occupant_id(parent).ok_or(TreeError::MissingNode)?;
        if self.slots.tree.is_some_and(|id| id != tree.id()) {
            return Err(TreeError::MissingNode.into());
        }
        self.slots
            .focus
            .retain(|request| self.slots.parent == Some(owner) && request.is_current(tree, parent));
        self.prune_focus();
        self.reveal_pending_focus(tree);
        self.refresh_marquee(tree);
        let focused_before = self
            .slots
            .focus
            .first()
            .and_then(|request| self.visible_occupant(tree, &request.key));
        let live_pins = self.slots.targets.keys().filter_map(|&node| {
            (self.slots.parent == Some(owner) && tree.drag_source_active(node))
                .then(|| self.cell_of(self.resident_item(tree, node)?))?
        });
        let edit_pins = tree
            .focused_seats()
            .map(|(_, node)| node)
            .chain(tree.pointer_captures().map(|(node, _)| node))
            .filter_map(|node| {
                if self.slots.parent != Some(owner) || !tree.is_text_editing(node) {
                    return None;
                }
                let occupant = self.item_at_node(tree, parent, node)?;
                self.cell_of(self.resident_item(tree, occupant.node)?)
            });
        let pins = pins.iter().copied().chain(live_pins).chain(edit_pins);
        let SyncBuffers {
            plan,
            pins: retained,
            slot_keys,
            order,
            root_order,
            managed,
            row_order,
            occupancies,
        } = buffers;
        *plan = self.plan_cells(pins, std::mem::take(&mut plan.tiles), retained);
        if plan
            .tiles
            .iter()
            .any(|tile| !pixel_rect(tile).iter().all(|value| value.is_finite()))
        {
            return Err(GridError::InvalidSize);
        }
        if self.slots.parent != Some(owner) {
            if self.slots.parent.is_some()
                || self
                    .slots
                    .collection
                    .as_ref()
                    .is_some_and(|root| root.owner != owner)
            {
                self.detach_nodes(tree, &mut bind);
            }
            self.slots.parent = Some(owner);
        }
        self.slots.tree = Some(tree.id());
        // Authored empty grids can later be populated by a host-backed node pool.
        if let Some(empty) = self.slots.placeholder.filter(|part| part.is_live_in(tree)) {
            tree.set_control_hidden(empty.node, !self.locations.is_empty());
        }
        if tree.focus_mode(parent) == FocusMode::None {
            tree.set_control_focus_mode(parent, Some(FocusMode::Accessibility));
            self.slots.managed_focus = true;
        }
        self.recover_recycled_focus(tree, parent, plan);
        let mut keys = ControlKeys::HORIZONTAL
            | ControlKeys::VERTICAL
            | ControlKeys::EDGES
            | ControlKeys::PAGE
            | ControlKeys::SPACE
            | ControlKeys::PRIMARY_SPACE
            | ControlKeys::TYPEAHEAD
            | ControlKeys::ALT_UP
            | ControlKeys::ALT_DOWN;
        keys.set(
            ControlKeys::SELECT_ALL,
            self.selected().mode() == SelectionMode::Multiple,
        );
        tree.set_control_keys(parent, keys);
        let responsive = self.geometry.flow().is_some();
        self.sync_root_drop(tree, parent, responsive && self.locations.is_empty())?;
        let retired = self
            .slots
            .targets
            .values()
            .filter(|resident| !resident.token.occupant().is_live_in(tree))
            .map(|resident| {
                if responsive {
                    resident.tile.slot.clone()
                } else {
                    GridSlot::Empty(resident.tile.cell)
                }
            })
            .collect::<HashSet<_>>();
        if !retired.is_empty() {
            self.change_drop_occupancies(|slot| slot.is_some_and(|slot| retired.contains(slot)));
        }
        slot_keys.clear();
        slot_keys.extend(plan.tiles.iter().map(|tile| {
            self.slots
                .slot_key(tile.slot.clone(), (!responsive).then_some(tile.cell))
        }));
        self.snapshot_live_eligibility(tree, parent);
        self.refresh_group_revision();
        let mut pool = std::mem::take(&mut self.slots.pool);
        pool.reconcile_revision(
            tree,
            slot_keys.iter().cloned(),
            self.content_revision,
            |tree, change| {
                // A full refresh, recycling or retirement supersedes keyed work.
                let node = match &change {
                    PoolChange::Bind { node, .. } | PoolChange::Remove { node, .. } => *node,
                };
                self.slots.dirty_items.remove(&node);
                match &change {
                    PoolChange::Bind {
                        key,
                        node,
                        previous,
                    } if *previous != Some(*key) => {
                        self.slots.payloads.remove(node);
                        if previous.is_some() {
                            tree.set_pseudo_state(
                                *node,
                                PseudoState::DISABLED | PseudoState::READ_ONLY,
                                false,
                            );
                        }
                        tree.set_spring_load(*node, None);
                        let item = matches!(&key.slot, GridSlot::Item(_));
                        if let GridSlot::Item(key) = &key.slot {
                            self.sync_slot_drag(tree, *node, key, true);
                            tree.set_control_pointer_focus(*node, Some(parent));
                        } else {
                            tree.set_drag_source(*node, None);
                            tree.set_control_pointer_focus(*node, None);
                        }
                        tree.set_control_activation(*node, item);
                        tree.set_drop_target(
                            *node,
                            Some(drop_target(if responsive && item {
                                DropZones::Horizontal
                            } else {
                                DropZones::Inside
                            })),
                        );
                    }
                    PoolChange::Remove { node, .. } => {
                        self.slots.payloads.remove(node);
                    }
                    PoolChange::Bind { .. } => {}
                }
                bind(
                    tree,
                    match change {
                        PoolChange::Bind {
                            key,
                            node,
                            previous,
                        } => PoolChange::Bind {
                            key: &key.slot,
                            node,
                            previous: previous.map(|key| &key.slot),
                        },
                        PoolChange::Remove { key, node } => PoolChange::Remove {
                            key: &key.slot,
                            node,
                        },
                    },
                );
            },
        );
        self.slots.pool = pool;
        if !self.slots.dirty_items.is_empty() {
            for slot in &slot_keys[..] {
                if let Some(node) = self.slots.pool.get(slot)
                    && self.slots.dirty_items.remove(&node)
                {
                    bind(
                        tree,
                        PoolChange::Bind {
                            key: &slot.slot,
                            node,
                            previous: Some(&slot.slot),
                        },
                    );
                }
            }
            self.slots.dirty_items.clear();
        }
        self.slots.targets.clear();
        let total = if responsive {
            self.locations.len()
        } else {
            self.lanes()
        };
        order.clear();
        order.extend(0..plan.tiles.len());
        let sticky = order.pop_if(|&mut i| matches!(&plan.tiles[i].slot, GridSlot::Header(key) if plan.sticky.as_ref() == Some(key)));
        order.sort_unstable_by_key(|&i| plan.tiles[i].cell);
        order.extend(sticky);
        root_order.clear();
        row_order.clear();
        occupancies.clear();
        let mut current_row = None;
        for &index in order.iter() {
            let (tile, slot_key) = (&plan.tiles[index], &slot_keys[index]);
            let role = match tile.slot {
                GridSlot::Header(_) => SemanticsRole::Text,
                _ if responsive => SemanticsRole::Option,
                _ => SemanticsRole::GridCell,
            };
            let position = (|| {
                let index = if let Some(flow) = self.geometry.flow() {
                    let GridSlot::Item(key) = &tile.slot else {
                        return None;
                    };
                    let Place::Flow { section, index } = self.locations.get(key)?.place else {
                        return None;
                    };
                    flow.starts[section].item + index
                } else {
                    tile.cell.column
                };
                Some((index, total))
            })();
            let node = self
                .slots
                .pool
                .set_item_semantics(tree, slot_key, role, position, None)
                .ok_or(TreeError::MissingNode)?;
            let mut semantics = tree.authored_semantics(node).cloned().unwrap_or_default();
            semantics.actions.set(
                SemanticsActions::ACTIVATE,
                matches!(tile.slot, GridSlot::Item(_)),
            );
            tree.node_mut(node)?.set_semantics(Some(semantics))?;
            let occupancy = if responsive {
                tile.slot.clone()
            } else {
                GridSlot::Empty(tile.cell)
            };
            occupancies.insert(occupancy, slot_key.generation);
            let mut rect = tile.rect;
            let container = if responsive {
                root_order.push(node);
                parent
            } else {
                if current_row.is_none_or(|(row, _)| row != tile.cell.row) {
                    if let Some((_, row_node)) = current_row {
                        order_children(tree, row_node, row_order, managed)?;
                        row_order.clear();
                    }
                    let row_node = self.matrix_row(tree, parent, tile)?;
                    current_row = Some((tile.cell.row, row_node));
                    root_order.push(row_node);
                }
                row_order.push(node);
                rect.y = 0.0;
                current_row
                    .expect("matrix row is realized before its cells")
                    .1
            };
            tree.append_child(container, node)?;
            set_slot_geometry(tree, node, rect)?;
            if let GridSlot::Item(key) = &tile.slot {
                self.sync_slot_drag(tree, node, key, false);
            }
            tree.set_spring_load(node, self.slots.spring_targets.get(&tile.slot).copied());
            let token = self
                .slots
                .pool
                .slot_token(slot_key)
                .ok_or(TreeError::MissingNode)?;
            self.slots.targets.insert(
                node,
                ResidentSlot {
                    tile: tile.clone(),
                    token,
                    generation: slot_key.generation,
                },
            );
            let selected = matches!(&tile.slot, GridSlot::Item(key) if self.projected_selection(tree, node, key));
            tree.set_pseudo_state(node, PseudoState::SELECTED, selected);
        }
        if let Some((_, row_node)) = current_row {
            order_children(tree, row_node, row_order, managed)?;
        }
        self.slots.rows.retain(|_, row| {
            if tree.children(*row).is_empty() {
                let _ = tree.remove_subtree(*row);
                false
            } else {
                true
            }
        });
        order_children(tree, parent, root_order, managed)?;
        std::mem::swap(&mut self.slots.occupancies, occupancies);
        let sticky_bottom = plan
            .sticky
            .as_ref()
            .and_then(|_| plan.tiles.last())
            .map_or(0.0, |header| header.rect.y + header.rect.height);
        self.slots.visible = Some(VisibleWindow {
            scroll: self.scroll,
            viewport: self.viewport,
            rows: plan.visible_rows.clone(),
            columns: plan.visible_columns.clone(),
            sticky_bottom,
        });
        self.slots.focus_ready = self.slots.focus.first().and_then(|request| {
            let occupant = self.visible_occupant(tree, &request.key)?;
            let token = self.slots.targets.get(&occupant.node)?.token;
            if self
                .slots
                .focus_ready
                .as_ref()
                .is_some_and(|old| old.sequence == request.sequence && old.token != token)
            {
                return None;
            }
            let already_laid_out = focused_before == Some(occupant)
                && tree
                    .bounds(parent)
                    .zip(tree.bounds(occupant.node))
                    .is_some_and(|(parent, bounds)| {
                        let rect = pixel_rect(&self.slots.targets[&occupant.node].tile);
                        [
                            bounds.x - parent.x,
                            bounds.y - parent.y,
                            bounds.width,
                            bounds.height,
                        ]
                        .into_iter()
                        .zip(rect)
                        .all(|(actual, expected)| (actual - expected).abs() < 0.5)
                    });
            Some(ReadyFocus {
                sequence: request.sequence,
                token,
                wait_for_layout: (!already_laid_out).then(|| tree.settled_layout_revision()),
            })
        });
        if self.slots.focus_ready.is_none()
            && let Some(request) = self.slots.focus.first()
        {
            self.cancel_focus(request.seat);
        }
        self.refresh_drag_sources(tree, parent);
        self.publish_collection_semantics(tree, parent);
        Ok(())
    }

    fn snapshot_live_eligibility(&mut self, tree: &UiTree, parent: NodeId) {
        let parent_flags = tree.semantic_flags(parent);
        let parent_disabled = parent_flags.contains(SemanticsFlags::DISABLED);
        let parent_read_only = parent_flags.contains(SemanticsFlags::READ_ONLY);
        let parent_visible = NodeEligibility::projects_semantics(parent_flags);

        for (&node, resident) in &self.slots.targets {
            if !resident.token.occupant().is_live_in(tree) {
                continue;
            }
            if let GridSlot::Item(key) = &resident.tile.slot
                && let Some(location) = self.locations.get(key)
            {
                if self.slots.dirty_items.contains(&node) {
                    if self.slots.cached_eligibility.remove(key) {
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
                if parent_visible {
                    flags.set(
                        ItemEligibility::VISIBLE,
                        NodeEligibility::projects_semantics(semantics),
                    );
                }
                if !parent_disabled {
                    let enabled = !semantics.contains(SemanticsFlags::DISABLED);
                    flags.set(
                        ItemEligibility::FOCUSABLE | ItemEligibility::SELECTABLE,
                        enabled,
                    );
                }
                if !parent_read_only {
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
        self.slots
            .cached_eligibility
            .retain_current(|key| self.locations.get(key).map(|loc| loc.generation));
    }

    fn recover_recycled_focus(&mut self, tree: &mut UiTree, parent: NodeId, plan: &GridPlan) {
        let recoveries: Vec<_> = tree
            .focused_seats()
            .filter_map(|(seat, focused)| {
                let resident = std::iter::successors(Some(focused), |&node| tree.parent(node))
                    .take_while(|&node| node != parent)
                    .find_map(|node| self.slots.targets.get(&node))?;
                let GridSlot::Item(item) = &resident.tile.slot else {
                    return None;
                };
                let current = self.resident_item(tree, resident.token.occupant().node);
                let stays = current.is_some()
                    && self.cell_of(item).is_some_and(|cell| {
                        (plan.rows.contains(&cell.row) && plan.columns.contains(&cell.column))
                            || plan.tiles.iter().any(|tile| {
                                tile.cell == cell && matches!(tile.slot, GridSlot::Item(_))
                            })
                    });
                (!stays).then(|| {
                    let surface = tree
                        .focus_surface(seat)
                        .unwrap_or_else(|| tree.interaction_root(parent));
                    let anchor = VirtualFocusAnchor::new(item, resident.tile.cell.row);
                    let eligible = |key| self.item_eligible(tree, seat, Some(surface), key);
                    let item = current.filter(|key| eligible(key)).or_else(|| {
                        let candidates = || {
                            plan.tiles.iter().filter_map(|tile| {
                                let GridSlot::Item(key) = &tile.slot else {
                                    return None;
                                };
                                (plan.visible_rows.contains(&tile.cell.row)
                                    && plan.visible_columns.contains(&tile.cell.column)
                                    && eligible(key))
                                .then_some((tile.cell, key))
                            })
                        };
                        let row = anchor.nearest_index(candidates().map(|(cell, _)| cell.row))?;
                        candidates()
                            .filter(|(cell, _)| cell.row == row)
                            .min_by_key(|(cell, _)| cell.column.abs_diff(resident.tile.cell.column))
                            .map(|(_, key)| key)
                    });
                    (seat, surface, item.cloned())
                })
            })
            .collect();
        for (seat, surface, item) in recoveries {
            if tree.set_focus_for_seat(surface, seat, parent)
                && self.selection_cursor_for_seat(seat).is_none()
                && let Some(item) = item
            {
                self.set_cursor_for_seat(seat, item);
            }
        }
    }

    fn matrix_row(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        tile: &GridTile,
    ) -> Result<NodeId, TreeError> {
        let row = tile.cell.row;
        let node = self
            .slots
            .rows
            .entry(row)
            .or_insert_with(|| tree.spawn(NodeKind::Box, NodeStyle::default()));
        if tree.kind(*node).is_none() {
            *node = tree.spawn(NodeKind::Box, NodeStyle::default());
        }
        let node = *node;
        tree.append_child(parent, node)?;
        set_slot_geometry(
            tree,
            node,
            crate::GridRect {
                x: 0.0,
                y: tile.rect.y,
                width: self.viewport[0].min(f64::from(f32::MAX)),
                height: tile.rect.height,
            },
        )?;
        publish_semantics(
            tree,
            node,
            SemanticsRole::Row,
            Some(row + 1),
            Some(self.lanes()),
            None,
            false,
        );
        Ok(node)
    }

    fn sync_slot_drag(&mut self, tree: &mut UiTree, node: NodeId, key: &RowKey, binding: bool) {
        let previous = self.slots.payloads.get(&node);
        let mapper = self.slots.drag_mapper.as_ref();
        if !binding
            && mapper.is_none()
            && tree.drag_source_active(node)
            && previous.is_some_and(|payload| {
                payload
                    .as_ref()
                    .is_some_and(|payload| payload.kind == GRID_ITEM_DRAG)
            })
        {
            return;
        }
        let default_payload = || self.payload_for(key);
        let payload = mapper.map_or_else(default_payload, |mapper| {
            self.item(key).and_then(|item| (mapper.0)(item))
        });
        if binding || previous != Some(&payload) {
            let initialize_preview = binding || previous.is_some_and(Option::is_none);
            set_slot_drag(tree, node, payload.clone(), initialize_preview);
        }
        if previous != Some(&payload) {
            self.slots.payloads.insert(node, payload);
        }
    }

    /// Detaches the grid from its parent and reports each retired slot to `change`.
    pub fn detach_nodes(
        &mut self,
        tree: &mut UiTree,
        mut change: impl FnMut(&mut UiTree, PoolChange<'_, GridSlot>),
    ) {
        if self.slots.tree.is_some_and(|id| id != tree.id()) {
            return;
        }
        if let Some(owner) = self
            .slots
            .parent
            .take()
            .filter(|owner| owner.is_live_in(tree))
        {
            tree.set_control_keys(owner.node, ControlKeys::empty());
            if self.slots.managed_focus {
                tree.set_control_focus_mode(owner.node, None);
            }
        }
        if let Some(empty) = self.slots.placeholder.filter(|part| part.is_live_in(tree)) {
            tree.set_control_hidden(empty.node, false);
        }
        self.slots.managed_focus = false;
        self.slots.cached_eligibility.clear();
        self.slots.eligibility_revision = self.slots.eligibility_revision.wrapping_add(1);
        self.slots.occupancies.clear();
        if let Some(drop) = self.slots.root_drop.take() {
            let _ = tree.remove_subtree(drop.node);
        }
        self.slots.visible = None;
        if let Some(root) = self.slots.collection.take()
            && root.owner.is_live_in(tree)
            && let Some(mut sem) = tree.authored_semantics(root.owner.node).cloned()
        {
            if sem.role == root.published_role {
                sem.role = root.original_role;
            }
            sem.size_of_set = None;
            sem.active_descendant = None;
            sem.multiselectable = false;
            tree.node_mut(root.owner.node)
                .and_then(|mut node| node.set_semantics(Some(sem)))
                .unwrap_or_default();
        }
        self.slots.pool.reconcile(tree, [], |tree, event| {
            if let PoolChange::Remove { key, node } = event {
                change(
                    tree,
                    PoolChange::Remove {
                        key: &key.slot,
                        node,
                    },
                );
            }
        });
        for (_, row) in self.slots.rows.drain() {
            let _ = tree.remove_subtree(row);
        }
        self.slots.pool = NodePool::default();
        self.slots.dirty_items.clear();
        self.slots.tree = None;
        self.slots.targets.clear();
        self.slots.payloads.clear();
        self.reset_sessions(tree);
    }

    pub(super) fn publish_collection_semantics(&mut self, tree: &mut UiTree, parent: NodeId) {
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
            .map(|occupant| occupant.node);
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

    fn projected_selection(&self, tree: &UiTree, node: NodeId, key: &RowKey) -> bool {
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

    pub(super) fn publish_selection(&mut self, tree: &mut UiTree, parent: NodeId) {
        self.refresh_drag_sources(tree, parent);
        for resident in self.slots.targets.values() {
            if let GridSlot::Item(key) = &resident.tile.slot
                && let Some(occupant) = self.slots.resident_occupant(tree, resident)
            {
                tree.set_pseudo_state(
                    occupant.node,
                    PseudoState::SELECTED,
                    self.projected_selection(tree, occupant.node, key),
                );
            }
        }
        self.publish_collection_semantics(tree, parent);
    }

    pub(super) fn preserve_collection_role(&mut self, parent: NodeId) {
        if let Some(root) = self
            .slots
            .collection
            .as_mut()
            .filter(|root| root.owner.node == parent)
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

    /// Resolves the item during a local or detached Fret drag without moving it.
    pub fn drag_item(&self, session: &DragSession) -> Option<&GridItem> {
        if !session.is_live() {
            return None;
        }
        let (keys, lead) = self.drag_keys(session.payload())?;
        self.item(&keys[lead])
    }

    /// Can be called from the host's `dispatch_input_with_drop` policy for hover and release.
    pub fn allows_drop_from(
        &self,
        source: &Self,
        target: NodeId,
        payload: &DragPayload,
        zone: DropZone,
    ) -> bool {
        self.prepare_drop(source, target, payload, zone).is_some()
    }

    /// Applies the accepted `UiAction::DragEnd` from the source surface. `DragDrop` only carries a
    /// physical node and cannot authorize a deferred move. Pass the source grid for transfers
    /// between grids, or `None` for a reorder within this grid.
    /// Responsive items insert before or after the target. Inside inserts after. Headers append
    /// to their section. An empty responsive grid accepts a drop on its root. Matrix transfers
    /// require an empty cell, and local reorders may swap.
    pub fn apply_drop(
        &mut self,
        tree: &UiTree,
        action: &UiAction,
        source: Option<&mut Self>,
    ) -> Result<bool, GridError> {
        let UiAction::DragEnd {
            destination,
            payload,
            ..
        } = action
        else {
            return Ok(false);
        };
        let Some(parent) = self.slot_parent_in(tree) else {
            return Ok(false);
        };
        let target = destination.target;
        let surface = destination.surface.root;
        let Some(transfer) = action.transfer_identity() else {
            return Ok(false);
        };
        let seat = transfer.seat;
        if !destination.is_valid_in(tree)
            || !tree.can_interact_for_seat(surface, seat, parent, Interaction::Pointer)
            || !tree.can_interact_for_seat(surface, seat, target, Interaction::Pointer)
            || !self.valid_drop_slot(tree, parent, target, destination.zone)
        {
            return Ok(false);
        }
        let origin = source.as_deref().unwrap_or(self);
        let Some(movement) = self.prepare_drop(origin, target, payload, destination.zone) else {
            return Ok(false);
        };
        if movement
            .items
            .iter()
            .any(|(key, _, _)| !origin.can_drag_item(tree, seat, key))
        {
            return Ok(false);
        }
        self.apply_move(movement, source)
    }

    fn apply_move(
        &mut self,
        movement: ItemMove,
        source: Option<&mut Self>,
    ) -> Result<bool, GridError> {
        let ItemMove {
            items,
            primary,
            swap,
        } = movement;
        let matrix_cell = |place| match place {
            Place::Matrix(cell) => Some(cell),
            _ => None,
        };
        if let Some(origin) = source {
            let source_edits: Vec<_> = items.iter().map(|(_, from, _)| (*from, -1)).collect();
            let target_edits: Vec<_> = items.iter().map(|(_, _, to)| (*to, 1)).collect();
            let source_geometry = origin.geometry_after_edits(&source_edits)?;
            let target_geometry = self.geometry_after_edits(&target_edits)?;
            let emptied = origin.locations.len() == items.len();
            let filled = self.locations.is_empty();
            let transferring: HashSet<_> = items.iter().map(|(key, _, _)| key).collect();
            let source_cells: HashSet<_> = items
                .iter()
                .filter_map(|(_, from, _)| matrix_cell(*from))
                .collect();
            let target_cells: HashSet<_> = items
                .iter()
                .filter_map(|(_, _, to)| matrix_cell(*to))
                .collect();
            origin.change_drop_occupancies(|slot| match slot {
                None => emptied,
                Some(GridSlot::Item(key)) => transferring.contains(key),
                Some(GridSlot::Empty(cell)) => source_cells.contains(cell),
                _ => false,
            });
            self.change_drop_occupancies(|slot| match slot {
                None => filled,
                Some(GridSlot::Empty(cell)) => target_cells.contains(cell),
                _ => false,
            });
            let selected: Vec<_> = items
                .iter()
                .map(|(key, _, _)| key)
                .filter(|key| origin.selected_view().contains(key))
                .collect();
            let primary = &items[primary].0;
            let primary_selected = origin.selected_view().contains(primary);
            origin.prepare_selection_removal(|key| transferring.contains(key));
            let mut moved = origin.take_items(&items, &transferring);
            origin.order_revision = origin.order_revision.wrapping_add(1);
            self.item_generation += 1;
            for (_, location) in moved.values_mut() {
                location.generation = self.item_generation;
            }
            self.put_items(&items, moved);
            if self.selected().mode() == SelectionMode::Single {
                if !(primary_selected && self.add_selection(primary)) {
                    for key in selected {
                        if self.add_selection(key) {
                            break;
                        }
                    }
                }
            } else {
                for key in selected {
                    self.add_selection(key);
                }
            }
            origin.prune_focus();
            if let Some(geometry) = source_geometry {
                origin.replace_geometry(geometry);
            }
            if let Some(geometry) = target_geometry {
                self.replace_geometry(geometry);
            }
        } else {
            let edits: Vec<_> = items.iter().flat_map(|(_, from, to)| {
                if matches!((from, to), (Place::Flow { section: from, .. }, Place::Flow { section: to, .. }) if from != to) {
                    Some([(*from, -1), (*to, 1)])
                } else {
                    None
                }
            }).flatten().collect();
            let geometry = if edits.is_empty() {
                None
            } else {
                self.geometry_after_edits(&edits)?
            };
            let changed_cells: HashSet<_> = items
                .iter()
                .flat_map(|(_, from, to)| [*from, *to])
                .filter_map(matrix_cell)
                .collect();
            self.change_drop_occupancies(
                |slot| matches!(slot, Some(GridSlot::Empty(cell)) if changed_cells.contains(cell)),
            );
            let moving = items.iter().map(|(key, _, _)| key).collect();
            let moved = self.take_items(&items, &moving);
            if swap && let Some((displaced, location)) = self.take_item(items[0].2) {
                self.put_item(items[0].1, displaced, location);
            }
            self.put_items(&items, moved);
            self.order_revision = self.order_revision.wrapping_add(1);
            if let Some(geometry) = geometry {
                self.replace_geometry(geometry);
            }
        }
        Ok(true)
    }

    /// Reorders the active selection one logical step. Hosts can bind a gamepad chord to this
    /// intent; plain directional navigation remains selection movement.
    pub fn reorder_selection(
        &mut self,
        seat: SeatId,
        direction: NavDirection,
    ) -> Result<bool, GridError> {
        self.reorder_selection_in(None, seat, direction)
    }

    pub(super) fn reorder_selection_in(
        &mut self,
        mounted: Option<(&UiTree, NodeId)>,
        seat: SeatId,
        direction: NavDirection,
    ) -> Result<bool, GridError> {
        let access = mounted.map(|(tree, parent)| (tree, tree.interaction_root(parent), parent));
        if access.is_some_and(|(tree, surface, parent)| {
            !tree.can_interact_for_seat(surface, seat, parent, Interaction::Edit)
        }) {
            return Ok(false);
        }
        if let Some((tree, parent)) = mounted {
            self.snapshot_live_eligibility(tree, parent);
        }
        self.refresh_group_revision();
        let can_edit_item =
            |key: &RowKey| mounted.is_none_or(|(tree, _)| self.can_drag_item(tree, seat, key));
        let Some(key) = self.selection_cursor_for_seat(seat).cloned() else {
            return Ok(false);
        };
        if !can_edit_item(&key) {
            return Ok(false);
        }
        let mut neighbor = key.clone();
        let group = self.selected_view().contains(&key);
        if group
            && !self.selected().is_all_except()
            && self.selected().iter().any(|member| !can_edit_item(member))
        {
            return Ok(false);
        }
        let to = loop {
            let Some(next) = self.neighbor(&neighbor, direction) else {
                return Ok(false);
            };
            if !group || !self.selected_view().contains(&next) {
                if !can_edit_item(&next) {
                    return Ok(false);
                }
                let target = self.locations[&next].place;
                break match target {
                    Place::Flow { section, index } => Place::Flow {
                        section,
                        index: index
                            + usize::from(matches!(
                                direction,
                                NavDirection::Down | NavDirection::Right
                            )),
                    },
                    Place::Matrix(cell) => Place::Matrix(cell),
                };
            }
            neighbor = next;
        };
        let Some(payload) = self.payload_for(&key) else {
            return Ok(false);
        };
        let Some(movement) = self.prepare_move(self, &payload, to) else {
            return Ok(false);
        };
        if movement.items.iter().any(|(key, _, to)| {
            !can_edit_item(key)
                || access.is_some_and(|(tree, surface, _)| {
                    let Place::Matrix(cell) = *to else {
                        return false;
                    };
                    self.node(&GridSlot::Empty(cell))
                        .and_then(|node| self.slots.targets.get(&node))
                        .and_then(|slot| self.slots.resident_occupant(tree, slot))
                        .is_some_and(|occupant| {
                            !tree.can_interact_for_seat(
                                surface,
                                seat,
                                occupant.node,
                                Interaction::Edit,
                            )
                        })
                })
        }) {
            return Ok(false);
        }
        let changed = self.apply_move(movement, None)?;
        if let Some(cell) = self.cell_of(&key) {
            self.set_cursor_for_seat(seat, key);
            self.reveal_cell(cell);
        }
        Ok(changed)
    }

    fn valid_drop_slot(
        &self,
        tree: &UiTree,
        parent: NodeId,
        target: NodeId,
        zone: DropZone,
    ) -> bool {
        if let Some(drop) = self
            .slots
            .root_drop
            .as_ref()
            .filter(|drop| drop.node == target)
        {
            return zone == DropZone::Inside
                && self.geometry.flow().is_some()
                && self.locations.is_empty()
                && drop.generation == self.slots.root_drop_generation
                && tree.parent(target) == Some(parent);
        }
        let Some(resident) = self.slots.targets.get(&target) else {
            return false;
        };
        self.slots.resident_occupant(tree, resident).is_some()
            && (zone == DropZone::Inside
                || self.geometry.flow().is_some()
                    && matches!(resident.tile.slot, GridSlot::Item(_)))
    }

    fn group_revision(&self) -> GroupRevision {
        GroupRevision {
            selection_revision: self.selection.revision,
            order_revision: self.order_revision,
            item_generation: self.item_generation,
            eligibility_revision: self.slots.eligibility_revision,
        }
    }

    fn refresh_group_revision(&mut self) -> bool {
        let revision = self.group_revision();
        let group = &mut self.slots.group_payload;
        if group.revision == revision {
            return false;
        }
        group.revision = revision;
        group.token = group.token.wrapping_add(1);
        group.members.take();
        true
    }

    pub(super) fn refresh_drag_sources(&mut self, tree: &mut UiTree, parent: NodeId) {
        self.snapshot_live_eligibility(tree, parent);
        if !self.refresh_group_revision() || self.slots.drag_mapper.is_some() {
            return;
        }
        let targets = std::mem::take(&mut self.slots.targets);
        for (&node, resident) in &targets {
            if let GridSlot::Item(key) = &resident.tile.slot
                && self.slots.resident_occupant(tree, resident).is_some()
            {
                self.sync_slot_drag(tree, node, key, false);
            }
        }
        self.slots.targets = targets;
    }

    fn cached_draggable(&self, key: &RowKey, generation: u64) -> bool {
        self.slots
            .cached_eligibility
            .get(key, generation)
            .is_none_or(|(flags, read_only)| flags.is_selectable() && !read_only)
    }

    fn can_drag_item(&self, tree: &UiTree, seat: SeatId, key: &RowKey) -> bool {
        let Some(location) = self.locations.get(key) else {
            return false;
        };
        if self.slots.tree != Some(tree.id()) {
            return self.cached_draggable(key, location.generation);
        }
        let Some(parent) = self.slot_parent_in(tree) else {
            return false;
        };
        let surface = tree.interaction_root(parent);
        if let Some(occupant) = self.slots.item_occupant(tree, key, location.place) {
            return NodeEligibility::projects_semantics(tree.semantic_flags(occupant.node))
                && tree.can_interact_for_seat(surface, seat, occupant.node, Interaction::Edit);
        }
        self.node(&GridSlot::Item(key.clone())).is_none()
            && tree.can_interact_for_seat(surface, seat, parent, Interaction::Edit)
            && self.cached_draggable(key, location.generation)
    }

    fn build_group_members(&self) -> Vec<(RowKey, u64)> {
        let selected = self.selected_view();
        let mut members: Vec<_> = selected
            .iter()
            .filter_map(|key| {
                let location = self.locations.get(key)?;
                self.cached_draggable(key, location.generation)
                    .then(|| (key.clone(), location.generation))
            })
            .collect();
        if !selected.is_all_except() {
            members.sort_unstable_by_key(|(key, _)| self.locations[key].place);
        }
        members
    }

    fn drag_keys(&self, payload: &DragPayload) -> Option<(Vec<RowKey>, usize)> {
        let [instance, generation, rest @ ..] = payload.handles.as_slice() else {
            return None;
        };
        if payload.kind != GRID_ITEM_DRAG
            || *instance != u64::from(self.slots.instance)
            || payload.effect != DragEffect::Move
        {
            return None;
        }
        let key = RowKey::from_focus_key(payload.text.as_deref()?)?;
        if self.locations.get(&key)?.generation != *generation
            || !self.cached_draggable(&key, *generation)
        {
            return None;
        }
        if rest.is_empty() {
            return Some((vec![key], 0));
        }
        let group = &self.slots.group_payload;
        if rest != [group.token]
            || (group.members.get().is_none() && group.revision != self.group_revision())
        {
            return None;
        }
        let members = group.members.get_or_init(|| self.build_group_members());
        let lead = members.iter().position(|(member, _)| member == &key)?;
        let mut keys = Vec::with_capacity(members.len());
        for (member, generation) in members {
            if self.locations.get(member)?.generation != *generation
                || !self.cached_draggable(member, *generation)
            {
                return None;
            }
            keys.push(member.clone());
        }
        Some((keys, lead))
    }

    fn payload_for(&self, key: &RowKey) -> Option<DragPayload> {
        let generation = self.locations.get(key)?.generation;
        let mut payload =
            DragPayload::with_handles(GRID_ITEM_DRAG, [u64::from(self.slots.instance), generation]);
        if (self.selected().is_all_except() || self.selected().len() > 1)
            && self.selected_view().contains(key)
        {
            payload.handles.push(self.slots.group_payload.token);
        }
        payload.text = Some(key.focus_key());
        Some(payload)
    }

    fn prepare_drop(
        &self,
        origin: &Self,
        target: NodeId,
        payload: &DragPayload,
        zone: DropZone,
    ) -> Option<ItemMove> {
        if let Some(drop) = self
            .slots
            .root_drop
            .as_ref()
            .filter(|drop| drop.node == target)
        {
            if self.slots.root_drop_generation != drop.generation {
                return None;
            }
        } else {
            let resident = self.slots.targets.get(&target)?;
            let generation = if self.geometry.flow().is_some() {
                self.slots.occupancies.get(&resident.tile.slot)
            } else {
                self.slots
                    .occupancies
                    .get(&GridSlot::Empty(resident.tile.cell))
            };
            if generation != Some(&resident.generation) {
                return None;
            }
        }
        let local = self.slots.instance == origin.slots.instance;
        let to = self.drop_place(target, zone, local)?;
        if let Some(GridTile {
            slot: GridSlot::Item(target_key),
            ..
        }) = self
            .slots
            .targets
            .get(&target)
            .map(|resident| &resident.tile)
            && local
            && origin.drag_keys(payload)?.0.contains(target_key)
        {
            return None;
        }
        self.prepare_move(origin, payload, to)
    }

    pub(super) fn change_drop_occupancies(
        &mut self,
        mut changed: impl FnMut(Option<&GridSlot>) -> bool,
    ) {
        self.slots.occupancy_generation += 1;
        if changed(None) {
            self.slots.root_drop_generation += 1;
        }
        for (slot, generation) in &mut self.slots.occupancies {
            if changed(Some(slot)) {
                *generation = self.slots.occupancy_generation;
            }
        }
    }

    fn sync_root_drop(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        accepts: bool,
    ) -> Result<(), GridError> {
        let generation = self.slots.root_drop_generation;
        if accepts
            && self.slots.root_drop.as_ref().is_some_and(|drop| {
                drop.generation == generation && tree.parent(drop.node) == Some(parent)
            })
        {
            return Ok(());
        }
        if let Some(drop) = self.slots.root_drop.take() {
            let _ = tree.remove_subtree(drop.node);
        }
        if accepts {
            // Core stamps the destination node into each deferred drop. A dedicated
            // target gives the empty-grid registration its own lifetime.
            let node = tree.spawn_child(
                parent,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.position = Position::Absolute;
                    style.width = Length::Percent(100.0);
                    style.height = Length::Percent(100.0);
                    style.inset = EdgeInsets {
                        left: Some(Length::Px(0.0)),
                        top: Length::Px(0.0),
                        ..Default::default()
                    };
                    style.z_index = i32::MIN;
                    style.pointer_filter = PointerFilter::Pass;
                }),
            )?;
            tree.set_drop_target(node, Some(drop_target(DropZones::Inside)));
            self.slots.root_drop = Some(RootDrop { node, generation });
        }
        Ok(())
    }

    fn prepare_move(
        &self,
        origin: &Self,
        payload: &DragPayload,
        mut to: Place,
    ) -> Option<ItemMove> {
        let (keys, lead) = origin.drag_keys(payload)?;
        let local = self.slots.instance == origin.slots.instance;
        let mut seen = HashSet::new();
        let items: Vec<_> = keys
            .into_iter()
            .map(|key| {
                if !seen.insert(key.clone()) || !local && self.locations.contains_key(&key) {
                    return None;
                }
                origin
                    .locations
                    .get(&key)
                    .map(|location| (key, location.place))
            })
            .collect::<Option<_>>()?;
        if let Place::Flow { section, index } = &mut to
            && local
        {
            let removed_before = items.iter().filter(|(_, place)| {
                matches!(*place, Place::Flow { section: from, index: at } if from == *section && at < *index)
            }).count();
            *index -= removed_before;
        }
        let swap = matches!(to, Place::Matrix(cell) if local && items.len() == 1 && self.item_at(cell).is_some());
        let lead_place = items.get(lead)?.1;
        let movements: Vec<_> = items
            .iter()
            .cloned()
            .enumerate()
            .map(|(offset, (key, from))| {
                let target = match to {
                    Place::Flow { section, index } => Place::Flow {
                        section,
                        index: index.checked_add(offset)?,
                    },
                    Place::Matrix(cell) if items.len() == 1 => Place::Matrix(cell),
                    Place::Matrix(cell) => {
                        let (Place::Matrix(lead), Place::Matrix(from)) = (lead_place, from) else {
                            return None;
                        };
                        let target = Cell::new(
                            translate_index(from.row, lead.row, cell.row)?,
                            translate_index(from.column, lead.column, cell.column)?,
                        );
                        Place::Matrix(target)
                    }
                };
                if let Place::Matrix(cell) = target
                    && (!self.geometry.contains(cell)
                        || self
                            .item_at(cell)
                            .is_some_and(|item| !swap && (!local || !seen.contains(&item.key))))
                {
                    return None;
                }
                Some((key.clone(), from, target))
            })
            .collect::<Option<_>>()?;
        (!local || movements.iter().any(|(_, from, to)| from != to)).then_some(ItemMove {
            items: movements,
            primary: lead,
            swap,
        })
    }

    fn drop_place(&self, node: NodeId, zone: DropZone, local: bool) -> Option<Place> {
        let tile = self.slots.targets.get(&node).map(|resident| &resident.tile);
        match &self.data {
            Data::Flow {
                sections,
                categories,
            } => {
                let (section, index) = if self
                    .slots
                    .root_drop
                    .as_ref()
                    .is_some_and(|drop| drop.node == node)
                {
                    if !self.locations.is_empty() {
                        return None;
                    }
                    let section = sections.len().checked_sub(1)?;
                    (section, sections[section].items.len())
                } else {
                    match &tile?.slot {
                        GridSlot::Header(key) => {
                            let section = *categories.get(key)?;
                            (section, sections[section].items.len())
                        }
                        GridSlot::Item(key) => {
                            let Place::Flow { section, index } = self.locations.get(key)?.place
                            else {
                                return None;
                            };
                            (section, index + usize::from(zone != DropZone::Before))
                        }
                        GridSlot::Empty(_) => return None,
                    }
                };
                Some(Place::Flow { section, index })
            }
            Data::Matrix(cells) => {
                let GridTile { slot, cell, .. } = tile?;
                let item = cells.get(cell);
                let legal = match slot {
                    GridSlot::Empty(empty) => empty == cell && item.is_none(),
                    GridSlot::Item(key) => local && item.is_some_and(|item| &item.key == key),
                    GridSlot::Header(_) => false,
                };
                (legal && self.geometry.contains(*cell)).then_some(Place::Matrix(*cell))
            }
        }
    }

    pub(super) fn take_item(&mut self, place: Place) -> Option<(GridItem, ItemLocation)> {
        let item = match (&mut self.data, place) {
            (Data::Matrix(cells), Place::Matrix(cell)) => cells.remove(&cell)?,
            (Data::Flow { sections, .. }, Place::Flow { section, index }) => {
                let items = &mut sections.get_mut(section)?.items;
                if index >= items.len() {
                    return None;
                }
                let item = items.remove(index);
                reindex(&mut self.locations, section, items, index);
                item
            }
            _ => return None,
        };
        let location = self.locations.remove(&item.key)?;
        if let Place::Matrix(cell) = place {
            self.change_drop_occupancies(
                |slot| matches!(slot, Some(GridSlot::Empty(target)) if *target == cell),
            );
        }
        Some((item, location))
    }

    fn take_items(
        &mut self,
        moves: &[(RowKey, Place, Place)],
        moving: &HashSet<&RowKey>,
    ) -> HashMap<RowKey, (GridItem, ItemLocation)> {
        match &mut self.data {
            Data::Matrix(cells) => moves
                .iter()
                .filter_map(|(key, from, _)| {
                    let Place::Matrix(cell) = from else {
                        return None;
                    };
                    let location = self.locations.remove(key)?;
                    cells
                        .remove(cell)
                        .map(|item| (key.clone(), (item, location)))
                })
                .collect(),
            Data::Flow { sections, .. } => {
                let mut touched = HashMap::new();
                for (_, from, _) in moves {
                    if let Place::Flow { section, index } = *from {
                        let first = touched.entry(section).or_insert(index);
                        *first = (*first).min(index);
                    }
                }
                let mut moved = HashMap::with_capacity(moves.len());
                for (section, first) in touched {
                    let items = &mut sections[section].items;
                    moved.extend(
                        items
                            .extract_if(first.., |item| moving.contains(&item.key))
                            .filter_map(|item| {
                                let location = self.locations.remove(&item.key)?;
                                Some((item.key.clone(), (item, location)))
                            }),
                    );
                    reindex(&mut self.locations, section, items, first);
                }
                moved
            }
        }
    }

    fn put_items(
        &mut self,
        moves: &[(RowKey, Place, Place)],
        mut moved: HashMap<RowKey, (GridItem, ItemLocation)>,
    ) {
        if let Place::Flow { section, index } = moves[0].2
            && let Data::Flow { sections, .. } = &mut self.data
        {
            let items = &mut sections[section].items;
            items.splice(
                index..index,
                moves.iter().filter_map(|(key, _, _)| {
                    let (item, location) = moved.remove(key)?;
                    self.locations.insert(key.clone(), location);
                    Some(item)
                }),
            );
            reindex(&mut self.locations, section, items, index);
        } else {
            for (key, _, to) in moves {
                if let Some((item, location)) = moved.remove(key) {
                    self.put_item(*to, item, location);
                }
            }
        }
    }

    fn put_item(&mut self, place: Place, item: GridItem, mut location: ItemLocation) {
        location.place = place;
        self.locations.insert(item.key.clone(), location);
        match (&mut self.data, place) {
            (Data::Matrix(cells), Place::Matrix(cell)) => {
                cells.insert(cell, item);
            }
            (Data::Flow { sections, .. }, Place::Flow { section, index }) => {
                let items = &mut sections[section].items;
                items.insert(index, item);
                reindex(&mut self.locations, section, items, index);
            }
            _ => unreachable!("drop placement is validated against the destination layout"),
        }
    }
}

fn translate_index(index: usize, origin: usize, target: usize) -> Option<usize> {
    if index < origin {
        target.checked_sub(origin - index)
    } else {
        target.checked_add(index - origin)
    }
}

fn reindex(
    locations: &mut HashMap<RowKey, ItemLocation>,
    section: usize,
    items: &[GridItem],
    start: usize,
) {
    for (index, item) in items.iter().enumerate().skip(start) {
        if let Some(location) = locations.get_mut(&item.key) {
            location.place = Place::Flow { section, index };
        }
    }
}

fn set_slot_drag(
    tree: &mut UiTree,
    node: NodeId,
    payload: Option<DragPayload>,
    initialize_preview: bool,
) {
    let set_preview = initialize_preview && payload.is_some();
    tree.set_drag_source(node, payload);
    if set_preview {
        let mut preview = DragPreview::default();
        if let DragPreviewContent::Node { kind, .. } = &mut preview.content {
            *kind = Some(NodeKind::Box);
        }
        let _ = tree.set_drag_preview(node, Some(preview));
    }
}

fn drop_target(zones: DropZones) -> DropTarget {
    DropTarget {
        accepts: [GRID_ITEM_DRAG].into_iter().collect(),
        zones,
        allow_ui_descendant: false,
    }
}

fn order_children(
    tree: &mut UiTree,
    parent: NodeId,
    ordered: &mut Vec<NodeId>,
    managed: &mut HashSet<NodeId>,
) -> Result<(), TreeError> {
    let children = tree.children(parent);
    if children.starts_with(ordered) {
        return Ok(());
    }
    if ordered.len() != children.len() {
        // Marquees and other host children stay after the managed tile order.
        managed.clear();
        managed.extend(ordered.iter().copied());
        ordered.extend(
            children
                .iter()
                .copied()
                .filter(|node| !managed.contains(node)),
        );
    }
    tree.reorder_children(parent, ordered)
}

fn pixel_rect(tile: &GridTile) -> [f32; 4] {
    rect_pixels(tile.rect)
}

fn rect_pixels(rect: crate::GridRect) -> [f32; 4] {
    [rect.x, rect.y, rect.width, rect.height].map(|value| value as f32)
}

fn publish_semantics(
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

pub(super) fn set_slot_geometry(
    tree: &mut UiTree,
    node: NodeId,
    rect: crate::GridRect,
) -> Result<(), TreeError> {
    let [x, y, width, height] = rect_pixels(rect).map(Length::Px);
    let inset = EdgeInsets {
        left: Some(x),
        top: y,
        ..Default::default()
    };
    let style = tree.style(node).ok_or(TreeError::MissingNode)?;
    if (style.position, style.inset, style.width, style.height)
        != (Position::Absolute, inset, width, height)
    {
        let mut style = style.clone();
        style.position = Position::Absolute;
        style.inset = inset;
        style.width = width;
        style.height = height;
        tree.node_mut(node)
            .and_then(|mut node| node.set_style(style))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::UiValue;

    fn section(keys: &[&str]) -> crate::GridSection {
        crate::GridSection {
            items: keys
                .iter()
                .map(|&key| GridItem {
                    key: key.into(),
                    value: UiValue::Null,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn flow(keys: &[&str]) -> Grid {
        let mut grid = Grid::new(crate::GridLayout::Responsive {
            tile_width: 40.0,
            tile_height: 20.0,
            header_height: 8.0,
        })
        .unwrap();
        grid.set_sections(vec![section(keys)]).unwrap();
        grid.set_viewport([80.0, 20.0]).unwrap();
        grid
    }

    #[test]
    fn wide_cross_grid_drop_retires_only_moved_occupancies() {
        let names: Vec<_> = (0..512).map(|index| format!("key-{index}")).collect();
        let keys: Vec<_> = names.iter().map(String::as_str).collect();
        let mut source = flow(&keys);
        let mut target = flow(&[]);
        let mut items = Vec::new();
        for (index, key) in keys.into_iter().enumerate() {
            let key = RowKey::from(key);
            source
                .slots
                .occupancies
                .insert(GridSlot::Item(key.clone()), 0);
            if index % 2 == 0 {
                items.push((
                    key,
                    Place::Flow { section: 0, index },
                    Place::Flow {
                        section: 0,
                        index: index / 2,
                    },
                ));
            }
        }
        assert!(
            target
                .apply_move(
                    ItemMove {
                        items,
                        primary: 0,
                        swap: false
                    },
                    Some(&mut source)
                )
                .unwrap()
        );
        assert_eq!(target.locations.len(), 256);
        assert_eq!(source.locations.len(), 256);
        for (index, name) in names.iter().enumerate() {
            let slot = GridSlot::Item(RowKey::from(name.as_str()));
            assert_eq!(source.slots.occupancies[&slot] > 0, index % 2 == 0);
        }
    }

    #[test]
    fn single_selection_drop_prefers_the_dragged_item_then_presentation_order() {
        for _ in 0..64 {
            for (selection_changes, expected) in [(false, "second"), (true, "first")] {
                let mut origin = flow(&["first", "second", "third"]);
                for key in ["third", "first", "second"] {
                    assert!(origin.add_selection(&key.into()));
                }
                let primary = "second".into();
                origin.refresh_group_revision();
                let payload = origin.payload_for(&primary).unwrap();
                assert_eq!(origin.drag_keys(&payload).unwrap().0.len(), 3);
                if selection_changes {
                    assert!(origin.select_item(&primary, fret_core::Modifiers::PRIMARY));
                    assert!(!origin.selected().contains(&primary));
                }

                let mut destination = flow(&[]);
                destination.configure_selection(false, false);
                let movement = destination
                    .prepare_move(
                        &origin,
                        &payload,
                        Place::Flow {
                            section: 0,
                            index: 0,
                        },
                    )
                    .unwrap();
                assert!(destination.apply_move(movement, Some(&mut origin)).unwrap());
                let items = &destination.sections().unwrap()[0].items;
                assert_eq!(
                    items
                        .iter()
                        .map(|item| item.key.as_str().unwrap())
                        .collect::<Vec<_>>(),
                    ["first", "second", "third"]
                );
                assert_eq!(destination.selected().len(), 1);
                assert!(destination.selected().contains(&expected.into()));
                assert!(origin.selected().is_empty());
            }
        }
    }

    #[test]
    fn scroll_sync_reuses_group_payload_until_membership_or_order_changes() {
        let mut grid = flow(&["a", "b", "c", "d", "e", "f"]);
        let [a, b, c] = ["a", "b", "c"].map(RowKey::from);
        assert!(grid.add_selection(&a));
        assert!(grid.add_selection(&b));
        let mut tree = UiTree::new();
        let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        assert!(grid.slots.group_payload.members.get().is_none());
        let first = grid.payload_for(&b).unwrap();
        assert_eq!(grid.drag_keys(&first).unwrap().0.len(), 2);
        for scroll in [0.0, 20.0, 40.0, 0.0] {
            grid.scroll_to([0.0, scroll]);
            grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
            assert_eq!(first, grid.payload_for(&b).unwrap());
            assert!(grid.slots.group_payload.members.get().is_some());
        }

        assert!(grid.add_selection(&c));
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        assert!(grid.slots.group_payload.members.get().is_none());
        let expanded = grid.payload_for(&b).unwrap();
        assert_eq!(grid.drag_keys(&expanded).unwrap().0.len(), 3);
        assert!(grid.drag_keys(&first).is_none());

        grid.set_sections(vec![section(&["c", "b", "a", "d", "e", "f"])])
            .unwrap();
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        let drag = grid.payload_for(&b).unwrap();
        assert!(grid.drag_keys(&expanded).is_none());
        assert_eq!(grid.drag_keys(&drag).unwrap(), (vec![c, b, a], 1));
    }

    #[test]
    fn eligibility_alone_invalidates_an_already_resolved_drag_group() {
        let mut grid = flow(&["first", "second", "third"]);
        let [first, second, third] = ["first", "second", "third"].map(RowKey::from);
        for key in [&first, &second, &third] {
            assert!(grid.add_selection(key));
        }
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        let before = grid.payload_for(&first).unwrap();
        assert_eq!(grid.drag_keys(&before).unwrap().0.len(), 3);
        let node = grid.node(&GridSlot::Item(second)).unwrap();
        tree.set_pseudo_state(node, PseudoState::DISABLED, true);
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        assert!(grid.drag_keys(&before).is_none());
        let after = grid.payload_for(&first).unwrap();
        assert_eq!(grid.drag_keys(&after).unwrap(), (vec![first, third], 0));
    }

    #[test]
    fn offscreen_invalidate_evicts_cached_eligibility_and_invalidates_drag_group() {
        let mut grid = flow(&["a", "b", "c", "d", "e", "f"]);
        grid.set_options(crate::GridOptions::default().with_overscan(0));
        let [a, e] = ["a", "e"].map(RowKey::from);
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        let node_a = grid.node(&GridSlot::Item(a.clone())).unwrap();
        tree.set_pseudo_state(node_a, PseudoState::DISABLED, true);
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();

        // Scroll `a` offscreen so its disabled flag is cached.
        grid.scroll_to([0.0, 40.0]);
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        assert!(grid.node(&GridSlot::Item(a.clone())).is_none());

        assert!(grid.set_selection_expr(&crate::GridSelectionExpr::all_except(1, [])));
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        let before = grid.payload_for(&e).unwrap();
        let (before_keys, _) = grid.drag_keys(&before).unwrap();
        assert!(!before_keys.contains(&a));

        // Re-enable offscreen `a` via update_item: cached eligibility & drag group invalidate immediately.
        assert!(grid.update_item(&a, UiValue::Bool(true)));
        assert!(grid.selected_view().contains(&a));
        assert!(grid.drag_keys(&before).is_none());

        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        let after = grid.payload_for(&e).unwrap();
        let (after_keys, _) = grid.drag_keys(&after).unwrap();
        assert!(after_keys.contains(&a));
    }
}
