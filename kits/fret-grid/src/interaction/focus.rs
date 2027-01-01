use super::slots::pixel_rect;
use crate::{Cell, Grid, GridPlan, GridSlot, RowKey};
use fret_base::{NodeSlotToken, VirtualFocusAnchor, VirtualFocusRequest};
use fret_core::{FocusMode, NodeId, OccupantId, SeatId, UiTree};

#[derive(Debug)]
pub(super) struct ReadyFocus {
    sequence: u64,
    token: NodeSlotToken,
    wait_for_layout: Option<u64>,
}

impl Grid {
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

    pub(crate) fn reveal_cell(&mut self, cell: Cell) {
        if let Some(next) = self.cell_reveal(cell, None) {
            self.scroll_to(next);
        }
    }

    pub(super) fn reveal_pending_focus(&mut self, tree: &UiTree) {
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

    pub(super) fn visible_occupant(&self, tree: &UiTree, key: &RowKey) -> Option<OccupantId> {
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
        let resident = self.slots.targets.get(&occupant.node())?;
        (resident.tile.cell == cell
            && resident.tile.rect.y + resident.tile.rect.height > window.sticky_bottom)
            .then_some(occupant)
    }

    pub(crate) fn prune_focus(&mut self) {
        self.slots
            .focus
            .retain(|request| self.locations.contains_key(&request.key));
    }

    pub(crate) fn cancel_focus(&mut self, seat: SeatId) {
        self.slots.focus.cancel(seat);
    }

    pub(crate) fn reset_sessions(&mut self, tree: &mut UiTree) {
        self.reset_marquee_drag(tree);
        self.slots.focus.clear();
        self.slots.focus_revealed = None;
        self.slots.focus_ready = None;
        self.slots.selection_presses.clear();
        self.cancel_marquees();
        self.typeahead.clear();
    }

    pub(super) fn recover_recycled_focus(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        plan: &GridPlan,
    ) {
        let recoveries: Vec<_> = tree
            .focused_seats()
            .filter_map(|(seat, focused)| {
                let resident = std::iter::successors(Some(focused), |&node| tree.parent(node))
                    .take_while(|&node| node != parent)
                    .find_map(|node| self.slots.targets.get(&node))?;
                let GridSlot::Item(item) = &resident.tile.slot else {
                    return None;
                };
                let current = self.resident_item(tree, resident.token.occupant().node());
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

    pub(super) fn prepare_focus_handoff(
        &mut self,
        tree: &UiTree,
        parent: NodeId,
        focused_before: Option<OccupantId>,
    ) {
        self.slots.focus_ready = self.slots.focus.first().and_then(|request| {
            let occupant = self.visible_occupant(tree, &request.key)?;
            let token = self.slots.targets.get(&occupant.node())?.token;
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
                    .zip(tree.bounds(occupant.node()))
                    .is_some_and(|(parent, bounds)| {
                        let rect = pixel_rect(&self.slots.targets[&occupant.node()].tile);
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
    }
}
