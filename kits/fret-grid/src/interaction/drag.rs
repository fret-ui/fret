use super::{GRID_ITEM_DRAG, RootDrop};
use crate::{
    Cell, Data, Grid, GridError, GridItem, GridSlot, GridTile, ItemLocation, Place, RowKey,
};
use fret_core::behaviors::{Interaction, SelectionMode};
use fret_core::input::{DragPayload, DragSession, DropTarget, DropZone, DropZones};
use fret_core::layout::{EdgeInsets, Length, Position};
use fret_core::{
    DragEffect, DragPreview, DragPreviewContent, NavDirection, NodeEligibility, NodeId, NodeKind,
    NodeStyle, PointerFilter, SeatId, SpringLoad, SpringLoadEvent, UiAction, UiTree,
};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::OnceLock;

type PayloadMap = dyn Fn(&GridItem) -> Option<DragPayload> + Send + Sync;

pub(super) struct DragPayloadMapper(Box<PayloadMap>);

impl fmt::Debug for DragPayloadMapper {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DragPayloadMapper")
            .finish_non_exhaustive()
    }
}

/// Borrow the resolved group until an actual move needs owned keys.
struct DragKeys<'a> {
    primary: &'a RowKey,
    lead: usize,
    group: Option<&'a [(RowKey, u64)]>,
}

impl DragKeys<'_> {
    fn len(&self) -> usize {
        self.group.map_or(1, <[_]>::len)
    }

    fn iter(&self) -> impl Iterator<Item = &RowKey> {
        self.group
            .is_none()
            .then_some(self.primary)
            .into_iter()
            .chain(self.group.unwrap_or_default().iter().map(|(key, _)| key))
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
    selection_scope: Option<u64>,
    selection_revision: u64,
    order_revision: u64,
    item_generation: u64,
    eligibility_revision: u64,
}

#[derive(Debug, Default)]
pub(super) struct CachedGroupPayload {
    revision: GroupRevision,
    token: u64,
    pub(super) members: OnceLock<Vec<(RowKey, u64)>>,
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
                .get(&event.target.node())
                .is_some_and(|resident| {
                    resident.token.occupant() == event.target
                        && self.slots.spring_targets.contains_key(&resident.tile.slot)
                })
        })?;
        let resident = self.slots.targets.get(&event.target.node())?;
        self.slots.resident_occupant(tree, resident)?;
        Some((resident.tile.slot.clone(), event))
    }

    pub(super) fn sync_slot_drag(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        key: &RowKey,
        binding: bool,
    ) {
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

    /// Resolves the item during a local or detached Fret drag without moving it.
    pub fn drag_item(&self, session: &DragSession) -> Option<&GridItem> {
        if !session.is_live() {
            return None;
        }
        self.item(self.drag_keys(session.payload())?.primary)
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
            for key in &transferring {
                origin.evict_offscreen_eligibility(key);
            }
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

    pub(crate) fn reorder_selection_in(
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
        let Some(movement) = self
            .drag_keys(&payload)
            .and_then(|keys| self.prepare_move(self, keys, to))
        else {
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
                                occupant.node(),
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
            selection_scope: self.selection_scope(),
            selection_revision: self.selection.revision,
            order_revision: self.order_revision,
            item_generation: self.item_generation,
            eligibility_revision: self.slots.eligibility_revision,
        }
    }

    pub(super) fn refresh_group_revision(&mut self) -> bool {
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

    pub(crate) fn refresh_drag_sources(&mut self, tree: &mut UiTree, parent: NodeId) {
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
            return NodeEligibility::projects_semantics(tree.semantic_flags(occupant.node()))
                && tree.can_interact_for_seat(surface, seat, occupant.node(), Interaction::Edit);
        }
        self.node(&GridSlot::Item(key.clone())).is_none()
            && tree.can_interact_for_seat(surface, seat, parent, Interaction::Edit)
            && self.cached_draggable(key, location.generation)
    }

    fn build_group_members(&self) -> Vec<(RowKey, u64)> {
        let selected = self.selected_view();
        let mut members = Vec::with_capacity(selected.len().min(self.locations.len()));
        members.extend(selected.iter().filter_map(|key| {
            let location = self.locations.get(key)?;
            self.cached_draggable(key, location.generation)
                .then(|| (key.clone(), location.generation))
        }));
        if !selected.is_all_except() {
            members.sort_unstable_by_key(|(key, _)| self.locations[key].place);
        }
        members
    }

    fn drag_keys(&self, payload: &DragPayload) -> Option<DragKeys<'_>> {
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
        let (primary, location) = self.locations.get_key_value(&key)?;
        if location.generation != *generation || !self.cached_draggable(primary, *generation) {
            return None;
        }
        if rest.is_empty() {
            return Some(DragKeys {
                primary,
                lead: 0,
                group: None,
            });
        }
        let group = &self.slots.group_payload;
        if rest != [group.token]
            || group.revision.selection_scope != self.selection_scope()
            || (group.members.get().is_none() && group.revision != self.group_revision())
        {
            return None;
        }
        let members = group.members.get_or_init(|| self.build_group_members());
        let mut lead = None;
        for (index, (member, generation)) in members.iter().enumerate() {
            if self.locations.get(member)?.generation != *generation
                || !self.cached_draggable(member, *generation)
            {
                return None;
            }
            if member == primary {
                lead = Some(index);
            }
        }
        Some(DragKeys {
            primary,
            lead: lead?,
            group: Some(members),
        })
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
        let keys = origin.drag_keys(payload)?;
        if let Some(GridTile {
            slot: GridSlot::Item(target_key),
            ..
        }) = self
            .slots
            .targets
            .get(&target)
            .map(|resident| &resident.tile)
            && local
            && keys.iter().any(|key| key == target_key)
        {
            return None;
        }
        self.prepare_move(origin, keys, to)
    }

    pub(crate) fn change_drop_occupancies(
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

    pub(super) fn sync_root_drop(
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

    fn prepare_move(&self, origin: &Self, keys: DragKeys<'_>, mut to: Place) -> Option<ItemMove> {
        let local = self.slots.instance == origin.slots.instance;
        let lead_place = origin.locations.get(keys.primary)?.place;
        if let Place::Flow { section, index } = &mut to
            && local
        {
            let removed_before = keys.iter().filter(|key| {
                matches!(origin.locations[*key].place, Place::Flow { section: from, index: at } if from == *section && at < *index)
            }).count();
            *index -= removed_before;
        }
        let swap = matches!(to, Place::Matrix(cell) if local && keys.len() == 1 && self.item_at(cell).is_some());
        // The group comes from a set of unique item identities. Only matrix
        // translations need a membership index to admit overlapping moves.
        let moving = (local && keys.len() > 1 && matches!(to, Place::Matrix(_)))
            .then(|| keys.iter().collect::<HashSet<_>>());
        let mut movements = Vec::with_capacity(keys.len());
        for (offset, key) in keys.iter().enumerate() {
            if !local && self.locations.contains_key(key) {
                return None;
            }
            let from = origin.locations.get(key)?.place;
            let target = match to {
                Place::Flow { section, index } => Place::Flow {
                    section,
                    index: index.checked_add(offset)?,
                },
                Place::Matrix(cell) if keys.len() == 1 => Place::Matrix(cell),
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
                    || self.item_at(cell).is_some_and(|item| {
                        !swap
                            && moving
                                .as_ref()
                                .is_none_or(|moving| !moving.contains(&item.key))
                    }))
            {
                return None;
            }
            movements.push((key.clone(), from, target));
        }
        (!local || movements.iter().any(|(_, from, to)| from != to)).then_some(ItemMove {
            items: movements,
            primary: keys.lead,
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

    pub(crate) fn take_item(&mut self, place: Place) -> Option<(GridItem, ItemLocation)> {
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

pub(super) fn drop_target(zones: DropZones) -> DropTarget {
    DropTarget {
        accepts: [GRID_ITEM_DRAG].into_iter().collect(),
        zones,
        allow_ui_descendant: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{PseudoState, UiValue};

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
                assert_eq!(origin.drag_keys(&payload).unwrap().len(), 3);
                if selection_changes {
                    assert!(origin.select_item(&primary, fret_core::Modifiers::PRIMARY));
                    assert!(!origin.selected().contains(&primary));
                }

                let mut destination = flow(&[]);
                destination.configure_selection(false, false);
                let movement = destination
                    .prepare_move(
                        &origin,
                        origin.drag_keys(&payload).unwrap(),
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
        assert_eq!(grid.drag_keys(&first).unwrap().len(), 2);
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
        assert_eq!(grid.drag_keys(&expanded).unwrap().len(), 3);
        assert!(grid.drag_keys(&first).is_none());

        grid.set_sections(vec![section(&["c", "b", "a", "d", "e", "f"])])
            .unwrap();
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        let drag = grid.payload_for(&b).unwrap();
        assert!(grid.drag_keys(&expanded).is_none());
        let keys = grid.drag_keys(&drag).unwrap();
        assert_eq!(keys.lead, 1);
        assert!(keys.iter().eq([&c, &b, &a]));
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
        assert_eq!(grid.drag_keys(&before).unwrap().len(), 3);
        let node = grid.node(&GridSlot::Item(second)).unwrap();
        tree.set_pseudo_state(node, PseudoState::DISABLED, true);
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        assert!(grid.drag_keys(&before).is_none());
        let after = grid.payload_for(&first).unwrap();
        let keys = grid.drag_keys(&after).unwrap();
        assert_eq!(keys.lead, 0);
        assert!(keys.iter().eq([&first, &third]));
    }

    #[test]
    fn lazy_drag_borrows_the_group_and_rechecks_read_only_changes() {
        let mut grid = flow(&[]);
        grid.set_sections(vec![crate::GridSection {
            items: (0..50_000)
                .map(|id| GridItem {
                    key: RowKey::Uint(id),
                    value: UiValue::Null,
                })
                .collect(),
            ..Default::default()
        }])
        .unwrap();
        assert!(
            grid.set_selection_expr(&crate::GridSelectionExpr::all_except(
                1,
                [RowKey::Uint(49_999)]
            ))
        );
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        grid.sync_nodes_borrowed(&mut tree, root, &[], |_, _| {})
            .unwrap();
        let payload = grid.payload_for(&RowKey::Uint(0)).unwrap();
        assert_eq!(grid.selected_view().len(), 49_999);
        assert!(grid.slots.group_payload.members.get().is_none());
        assert_eq!(grid.drag_keys(&payload).unwrap().len(), 49_999);
        let stats = allocation_counter::measure(|| {
            assert_eq!(grid.drag_keys(&payload).unwrap().len(), 49_999);
        });
        assert_eq!(stats.bytes_total, 0, "{stats:?}");
        let node = grid.node(&GridSlot::Item(RowKey::Uint(1))).unwrap();
        tree.set_pseudo_state(node, PseudoState::READ_ONLY, true);
        grid.sync_nodes_borrowed(&mut tree, root, &[], |_, _| {})
            .unwrap();
        assert_eq!(grid.selected_view().len(), 49_999);
        assert!(grid.drag_keys(&payload).is_none());
        let updated = grid.payload_for(&RowKey::Uint(0)).unwrap();
        assert_eq!(grid.drag_keys(&updated).unwrap().len(), 49_998);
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
        let before_keys = grid.drag_keys(&before).unwrap();
        assert!(!before_keys.iter().any(|key| key == &a));

        // Re-enable offscreen `a` via update_item: cached eligibility & drag group invalidate immediately.
        assert!(grid.update_item(&a, UiValue::Bool(true)));
        assert!(grid.selected_view().contains(&a));
        assert!(grid.drag_keys(&before).is_none());

        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        let after = grid.payload_for(&e).unwrap();
        let after_keys = grid.drag_keys(&after).unwrap();
        assert!(after_keys.iter().any(|key| key == &a));
    }
}
