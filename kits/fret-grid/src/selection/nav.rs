use super::{ActiveItem, selection_op};
use crate::{Grid, RowKey};
use fret_core::CollectionTopology;
use fret_core::behaviors::SelectionMode;
use fret_core::{InputEvent, InputResponse, Modifiers, NavDirection, NodeId, SeatId, UiTree};

impl Grid {
    pub(crate) fn set_cursor_for_seat(&mut self, seat: SeatId, key: RowKey) {
        self.set_active(seat, key, None);
    }

    pub(super) fn set_active(&mut self, seat: SeatId, key: RowKey, desired: Option<usize>) {
        if let Some(cell) = self.cell_of(&key) {
            self.selection.active.insert(
                seat,
                ActiveItem {
                    key,
                    column: desired.unwrap_or(cell.column),
                },
            );
        }
    }

    pub(super) fn desired_column(&self, seat: SeatId) -> Option<usize> {
        self.selection.active.get(&seat).map(|active| active.column)
    }

    /// Moves the standalone primary cursor to an item and reveals it, leaving
    /// selection and the range anchor intact.
    pub fn set_selection_cursor(&mut self, key: &RowKey) -> bool {
        if self.selection.bound
            || !self
                .items(None, SeatId::PRIMARY)
                .eligibility(key)
                .is_focusable()
        {
            return false;
        }
        let Some(cell) = self.cell_of(key) else {
            return false;
        };
        self.set_cursor_for_seat(SeatId::PRIMARY, key.clone());
        self.reveal_cell(cell);
        true
    }

    /// Moves to an occupied item in the given direction and scrolls it into view.
    /// Shift extends from the anchor; Ctrl or Command alone moves only the cursor.
    pub fn move_selection(
        &mut self,
        direction: NavDirection,
        modifiers: Modifiers,
    ) -> Option<&RowKey> {
        if self.selection.bound {
            return None;
        }
        self.move_for_seat(None, SeatId::PRIMARY, direction, modifiers)
    }

    pub(super) fn move_for_seat(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        direction: NavDirection,
        modifiers: Modifiers,
    ) -> Option<&RowKey> {
        let mut desired = self.desired_column(seat);
        let items = self.items(tree, seat);
        let current = self
            .selection_cursor_for_seat(seat)
            .or_else(|| self.selected().cursor(seat)?.range_head.as_ref())
            .filter(|key| self.locations.contains_key(*key));
        let key = match current {
            Some(current) => match items.neighbor(current, direction, &mut desired) {
                Some(next) => next,
                None => {
                    if items.eligibility(current).is_focusable()
                        && let Some(cell) = self.cell_of(current)
                    {
                        self.reveal_cell(cell);
                    }
                    return None;
                }
            },
            None => items.edge(false)?.clone(),
        };
        self.move_to_item(tree, seat, key, modifiers, desired)
    }

    pub(super) fn navigate_grid(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        seat: SeatId,
        direction: NavDirection,
        modifiers: Modifiers,
    ) -> bool {
        let surface = tree.interaction_root(parent);
        let focused_item = tree
            .focused_for_seat(seat)
            .and_then(|node| self.item_at_node(tree, parent, node))
            .and_then(|occupant| self.resident_item(tree, occupant.node))
            .filter(|key| self.selection_cursor_for_seat(seat) != Some(key))
            .cloned();
        if let Some(key) = focused_item {
            self.set_cursor_for_seat(seat, key);
        }
        let before = self.scroll;
        let moved = self
            .move_for_seat(Some(tree), seat, direction, modifiers)
            .is_some();
        if moved || before != self.scroll {
            // The grid owns directional focus. Its visible active descendant follows the
            // cursor once sync realizes the target, even when focus started in a cell.
            if tree.focused_for_seat(seat) != Some(parent) {
                let _ = tree.navigate_focus_for_seat(surface, seat, parent);
            }
            tree.request_anim_frame(surface);
            return true;
        }
        tree.continue_nav_at_boundary(surface, seat, parent, direction)
    }

    pub(super) fn move_page(
        &mut self,
        tree: &UiTree,
        seat: SeatId,
        down: bool,
        modifiers: Modifiers,
    ) {
        let mut desired = self.desired_column(seat);
        let items = self.items(Some(tree), seat);
        let target = if let Some(key) = self.selection_cursor_for_seat(seat) {
            let page = self.viewport[1]
                - self
                    .cell_of(key)
                    .map_or(0.0, |cell| self.sticky_inset(cell.row));
            items.page(key, down, page, &mut desired)
        } else {
            items.edge(false).cloned()
        };
        if let Some(key) = target {
            self.move_to_item(Some(tree), seat, key, modifiers, desired);
        }
    }

    pub(super) fn move_to_item(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        key: RowKey,
        modifiers: Modifiers,
        desired: Option<usize>,
    ) -> Option<&RowKey> {
        let cell = self.cell_of(&key)?;
        let focus_only = if tree.is_some() && self.mounted_listbox() {
            !modifiers.shift || self.selected().mode() == SelectionMode::Single
        } else {
            !modifiers.shift && (modifiers.ctrl || modifiers.meta)
        };
        if focus_only {
            self.set_active(seat, key, desired);
        } else if !self.select_for_seat(tree, seat, &key, selection_op(modifiers), desired) {
            return None;
        }
        self.reveal_cell(cell);
        self.selection_cursor_for_seat(seat)
    }

    pub(crate) fn neighbor(&self, key: &RowKey, direction: NavDirection) -> Option<RowKey> {
        self.items(None, SeatId::PRIMARY)
            .neighbor(key, direction, &mut None)
    }

    pub(super) fn handle_typeahead(
        &mut self,
        tree: &UiTree,
        event: &InputEvent,
        response: &mut InputResponse,
        parent: NodeId,
    ) -> bool {
        if tree.input_control_key() != Some(parent)
            && (response.target != Some(parent) || response.consumed)
        {
            return false;
        }
        let Some(text) = fret_base::Typeahead::input_text(event, false) else {
            return false;
        };
        let Some(owner) = tree.occupant_id(parent) else {
            return false;
        };
        let seat = response.seat;
        let current_stamp = tree.seat_stamp(seat);
        let (stamp, matcher) = self.typeahead.entry(seat).or_default();
        if *stamp != current_stamp {
            matcher.clear();
            *stamp = current_stamp;
        }
        let now = std::time::Duration::try_from_secs_f64(tree.input_time())
            .unwrap_or(std::time::Duration::MAX);
        if !matcher.push_for(tree, owner, now, text) {
            return false;
        }
        let items = self.items(Some(tree), seat);
        let key = self.typeahead[&seat]
            .1
            .find_key(tree, &items, self.selection_cursor_for_seat(seat), |key| {
                self.item(key)
                    .and_then(|item| item.value.as_str().or_else(|| item.key.as_str()))
            })
            .cloned();
        if let Some(key) = key {
            self.cancel_focus(seat);
            self.move_to_item(Some(tree), seat, key, Modifiers::default(), None);
        }
        response.consumed = true;
        true
    }
}
