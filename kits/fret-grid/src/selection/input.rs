use super::{Items, SelectionKeys, SelectionPress, selection_op};
use crate::{Grid, RowKey};
use fret_core::CollectionTopology;
use fret_core::behaviors::selection::GridTopology;
use fret_core::behaviors::{SelectionMode, SelectionOp};
use fret_core::semantics::{SemanticActionRequest, SemanticsActions};
use fret_core::{
    ActiveInputDevice, InputDeviceId, InputEvent, InputResponse, ItemEligibility, KeyCode,
    Modifiers, NavDirection, NodeId, PointerButton, PointerId, SeatId, SeatSelectionCursor, UiTree,
};
use std::ops::Range;

impl Grid {
    fn select_all_items(&mut self, tree: &UiTree, seat: SeatId) {
        let items = self.items(Some(tree), seat);
        let key = self
            .selection_cursor_for_seat(seat)
            .filter(|key| items.eligibility(key).is_selectable())
            .or_else(|| items.edge(false))
            .cloned();
        let changes: Vec<_> = self
            .slot_nodes()
            .filter_map(|node| {
                let key = self.resident_item(tree, node)?;
                let generation = self.locations.get(key)?.generation;
                let (cached, read_only) = self
                    .slots
                    .cached_eligibility
                    .get(key, generation)
                    .unwrap_or((ItemEligibility::all(), false));
                let flags = items.eligibility(key);
                (flags != cached).then(|| (key.clone(), generation, flags, read_only))
            })
            .collect();
        let eligibility_changed = !changes.is_empty();
        for (key, generation, flags, read_only) in changes {
            self.slots
                .cached_eligibility
                .record_for_seat(&key, generation, flags, read_only);
        }
        self.selection.delta.clear();
        if self.selection.core.select_all_except() || eligibility_changed {
            self.selection.revision = self.selection.revision.wrapping_add(1);
        }
        self.selection.intended = true;
        self.set_selection_anchor(
            seat,
            SeatSelectionCursor {
                anchor: key.clone(),
                range_head: key,
            },
        );
    }

    /// Routes selection and navigation after core dispatch. Forward pointer presses as well as
    /// releases so selection can validate the pressed occupant. Sync to publish the active item.
    pub fn handle_selection_input(
        &mut self,
        tree: &mut UiTree,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> bool {
        let handled = !self.selection.bound && self.route_selection_input(tree, event, response);
        if handled && let Some(parent) = self.slot_parent_in(tree) {
            self.publish_selection(tree, parent);
        }
        handled
    }

    /// Routes an advertised action on a live local grid item. Mounted bindings use
    /// [`crate::GridMounts::handle_selection_action`] to settle host receipts.
    pub fn handle_selection_action(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        request: SemanticActionRequest,
    ) -> bool {
        if self.selection.bound || !self.route_selection_action(tree, surface, request) {
            return false;
        }
        if let Some(parent) = self.slot_parent_in(tree) {
            self.publish_selection(tree, parent);
        }
        true
    }

    pub(crate) fn route_selection_action(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        request: SemanticActionRequest,
    ) -> bool {
        if request.action != SemanticsActions::ACTIVATE
            || tree.semantics_id(request.target) != request.semantics_id
            || !tree.semantic_action_allowed(surface, request.target, request.action)
        {
            return false;
        }
        let Some(key) = self.resident_item(tree, request.target).cloned() else {
            return false;
        };
        let seat = SeatId::PRIMARY;
        if !self.select_for_seat(
            Some(tree),
            seat,
            &key,
            self.activation_op(Modifiers::default()),
            None,
        ) {
            return false;
        }
        self.cancel_focus(seat);
        true
    }

    pub(crate) fn route_selection_input(
        &mut self,
        tree: &mut UiTree,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> bool {
        let Some(parent) = self.slot_parent_in(tree) else {
            return false;
        };
        let seat = response.seat;
        let device = response.pointer_device;
        if let Some(handled) = self.route_marquee(tree, parent, event, response) {
            return handled;
        }
        if let InputEvent::PointerUp {
            id,
            button: PointerButton::Primary,
            ..
        } = event
        {
            if response.suppressed || response.ime_owned {
                return false;
            }
            let captured = self.take_selection_press(device, *id);
            let Some(node) = tree.input_activation() else {
                return false;
            };
            let Some(SelectionPress {
                occupant: pressed,
                modifiers,
                ..
            }) = captured.filter(|press| {
                press.scope == self.selection.scope
                    && press.occupant.node == node
                    && press.occupant.is_live_in(tree)
            })
            else {
                return false;
            };
            let Some(key) = self.resident_item(tree, pressed.node).cloned() else {
                return false;
            };
            let op = self.click_op(modifiers);
            if !self.select_for_seat(Some(tree), seat, &key, op, None) {
                return false;
            }
            self.cancel_focus(seat);
            response.consumed = true;
            return true;
        }
        if response.suppressed || response.ime_owned {
            return false;
        }
        match event {
            InputEvent::PointerDown {
                id,
                button: PointerButton::Primary,
                ..
            } => {
                self.refresh_drag_sources(tree, parent);
                self.take_selection_press(device, *id);
                if let Some(occupant) = response
                    .target
                    .and_then(|node| self.item_at_node(tree, parent, node))
                {
                    let modifiers = tree
                        .pointer_press_modifiers_for_device(device, *id)
                        .unwrap_or_else(|| {
                            tree.input_modifiers_for_seat(tree.interaction_root(parent), seat)
                        });
                    let press = SelectionPress {
                        occupant,
                        modifiers,
                        scope: self.selection.scope,
                    };
                    if device == InputDeviceId::DEFAULT {
                        self.slots.selection_presses.insert(*id, press);
                    } else {
                        self.selection.device_presses.insert((device, *id), press);
                    }
                }
                return false;
            }
            InputEvent::PointerCancel { id } => {
                self.take_selection_press(device, *id);
                return false;
            }
            InputEvent::WindowFocus(false) => {
                self.slots.selection_presses.clear();
                self.cancel_marquees();
                return false;
            }
            InputEvent::Cancel { .. } if self.selection.marquees.contains_key(&seat) => {
                self.cancel_marquee(seat);
            }
            InputEvent::KeyDown { stroke, .. }
                if stroke.key == KeyCode::Tab
                    && !stroke.modifiers.shortcut()
                    && response.target == Some(parent)
                    && self.selection_cursor_for_seat(seat).is_none() =>
            {
                let Some(key) = self.items(Some(tree), seat).edge(false).cloned() else {
                    return false;
                };
                if let Some(cell) = self.cell_of(&key) {
                    self.reveal_cell(cell);
                }
                self.set_cursor_for_seat(seat, key);
            }
            InputEvent::GamepadButton {
                button,
                pressed: true,
                repeat: false,
                ..
            }
            | InputEvent::KeyDown {
                stroke: fret_core::KeyStroke { key: button, .. },
                repeat: false,
            } if !response.consumed
                && matches!(button, KeyCode::GamepadL1 | KeyCode::GamepadR1)
                && tree.focused_for_seat(seat).is_some_and(|node| {
                    node == parent || self.resident_item(tree, node).is_some()
                }) =>
            {
                let direction = if *button == KeyCode::GamepadL1 {
                    NavDirection::Up
                } else {
                    NavDirection::Down
                };
                self.cancel_focus(seat);
                if !self
                    .reorder_selection_in(Some((tree, parent)), seat, direction)
                    .unwrap_or(false)
                {
                    return false;
                }
            }
            InputEvent::GamepadButton {
                button: KeyCode::GamepadSouth,
                pressed: true,
                repeat: false,
                ..
            }
            | InputEvent::Confirm { .. }
            | InputEvent::KeyDown {
                stroke:
                    fret_core::KeyStroke {
                        key: KeyCode::GamepadSouth,
                        ..
                    },
                repeat: false,
            } if !response.consumed || !matches!(event, InputEvent::GamepadButton { .. }) => {
                let Some(target) = tree.input_activation().or(response.target) else {
                    return false;
                };
                let key = if target == parent {
                    self.selection_cursor_for_seat(seat)
                        .cloned()
                        .or_else(|| self.items(Some(tree), seat).edge(false).cloned())
                } else {
                    self.resident_item(tree, target).cloned()
                };
                let Some(key) = key else {
                    return false;
                };
                self.cancel_focus(seat);
                if !self.activate_item(tree, seat, &key, Modifiers::default()) {
                    return false;
                }
            }
            InputEvent::KeyDown { stroke, repeat }
                if tree.input_control_key() == Some(parent)
                    || (!response.consumed
                        && !stroke.modifiers.alt
                        && (stroke.modifiers.ctrl || stroke.modifiers.meta)
                        && response.target.is_some_and(|node| {
                            node == parent || self.resident_item(tree, node).is_some()
                        })) =>
            {
                self.cancel_focus(seat);
                let modifiers = stroke.modifiers;
                match stroke.key {
                    KeyCode::Arrow(direction) if modifiers.alt => {
                        if !self
                            .reorder_selection_in(Some((tree, parent)), seat, direction)
                            .unwrap_or(false)
                        {
                            return false;
                        }
                    }
                    KeyCode::Arrow(direction) => {
                        self.move_for_seat(Some(tree), seat, direction, modifiers);
                    }
                    KeyCode::Home | KeyCode::End => {
                        let end = stroke.key == KeyCode::End;
                        let items = self.items(Some(tree), seat);
                        let target = if modifiers.ctrl || modifiers.meta {
                            items.edge(end).cloned()
                        } else {
                            self.selection_cursor_for_seat(seat)
                                .or_else(|| items.edge(false))
                                .and_then(|key| items.cell(key))
                                .and_then(|cell| items.in_row(cell.row).edge(end).cloned())
                        };
                        if let Some(key) = target {
                            self.move_to_item(Some(tree), seat, key, modifiers, None);
                        }
                    }
                    KeyCode::PageUp | KeyCode::PageDown => {
                        self.move_page(tree, seat, stroke.key == KeyCode::PageDown, modifiers);
                    }
                    KeyCode::Space if !repeat => {
                        if !modifiers.shortcut()
                            && !modifiers.shift
                            && self.handle_typeahead(tree, event, response, parent)
                        {
                            return true;
                        }
                        let items = self.items(Some(tree), seat);
                        let key = self
                            .selection_cursor_for_seat(seat)
                            .or_else(|| items.edge(false))
                            .cloned();
                        if let Some(key) = key {
                            self.activate_item(tree, seat, &key, modifiers);
                        }
                    }
                    KeyCode::Space => {}
                    _ if self.selected().mode() == SelectionMode::Multiple
                        && stroke.primary_letter_for(tree.shortcut_platform(), b'a') =>
                    {
                        self.select_all_items(tree, seat);
                    }
                    _ => return self.handle_typeahead(tree, event, response, parent),
                }
            }
            InputEvent::Navigate {
                direction, device, ..
            } if tree.input_control_key() == Some(parent) => {
                self.cancel_focus(seat);
                let modifiers = if *device == ActiveInputDevice::Keyboard {
                    tree.input_modifiers_for_seat(tree.interaction_root(parent), seat)
                } else {
                    Modifiers::default()
                };
                response.consumed = self.navigate_grid(tree, parent, seat, *direction, modifiers);
                return response.consumed;
            }
            InputEvent::TextCommit(_) => {
                return self.handle_typeahead(tree, event, response, parent);
            }
            _ => return false,
        }
        response.consumed = true;
        true
    }

    /// Selects a model item by key without consulting any skin. Shift extends in row-major
    /// order; Ctrl or Command toggles. Use `handle_selection_input` for live input eligibility.
    pub fn select_item(&mut self, key: &RowKey, modifiers: Modifiers) -> bool {
        self.select_item_for_seat(SeatId::PRIMARY, key, modifiers)
    }

    /// Selects a standalone item using this seat's cursor and range anchor.
    pub fn select_item_for_seat(
        &mut self,
        seat: SeatId,
        key: &RowKey,
        modifiers: Modifiers,
    ) -> bool {
        !self.selection.bound
            && self.select_for_seat(None, seat, key, self.click_op(modifiers), None)
    }

    /// Opt into checklist behavior. Desktop clicks replace by default. Space and
    /// assistive activation retain listbox toggle semantics independently.
    pub fn set_toggle_on_unmodified_click(&mut self, enabled: bool) {
        self.selection.toggle_on_unmodified_click = enabled;
    }

    fn click_op(&self, modifiers: Modifiers) -> SelectionOp {
        if self.selection.toggle_on_unmodified_click
            && !modifiers.shift
            && !modifiers.shortcut()
            && self.selected().mode() == SelectionMode::Multiple
        {
            SelectionOp::Toggle
        } else {
            selection_op(modifiers)
        }
    }

    pub(super) fn mounted_listbox(&self) -> bool {
        self.selection.mounted && self.geometry.flow().is_some()
    }

    fn activation_op(&self, modifiers: Modifiers) -> SelectionOp {
        if self.mounted_listbox() && !modifiers.shift {
            SelectionOp::Toggle
        } else {
            selection_op(modifiers)
        }
    }

    fn activate_item(
        &mut self,
        tree: &UiTree,
        seat: SeatId,
        key: &RowKey,
        modifiers: Modifiers,
    ) -> bool {
        let column = self.desired_column(seat);
        let op = self.activation_op(modifiers);
        if self.select_for_seat(Some(tree), seat, key, op, column)
            && let Some(cell) = self.cell_of(key)
        {
            self.reveal_cell(cell);
            return true;
        }
        false
    }

    pub(super) fn select_for_seat(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        key: &RowKey,
        op: SelectionOp,
        column: Option<usize>,
    ) -> bool {
        let items =
            Items::new(&self.data, &self.locations, &self.geometry).live(tree, &self.slots, seat);
        if !items.eligibility(key).is_selectable() {
            return false;
        }
        let selection = &mut self.selection;
        if op == SelectionOp::Extend {
            let endpoints = items.selectable_endpoints();
            if let Some(cursor) = selection
                .core
                .reanchor_with_topology(seat, &items, &endpoints)
            {
                selection.core.set_cursor(seat, cursor);
            }
            if selection
                .core
                .cursor(seat)
                .and_then(|cursor| cursor.anchor.as_ref())
                .is_none()
                && let Some(active) = selection.active.get(&seat)
                && items.eligibility(&active.key).is_selectable()
            {
                selection.core.set_cursor(
                    seat,
                    SeatSelectionCursor {
                        anchor: Some(active.key.clone()),
                        range_head: None,
                    },
                );
            }
        }
        selection.update(|core, delta| core.select(seat, key, op, &items, delta));
        if selection.core.cursor(seat).is_some() {
            selection.cursor_seats.insert(seat);
        } else {
            selection.cursor_seats.remove(&seat);
        }
        selection.intended = true;
        self.set_active(seat, key.clone(), column);
        true
    }

    /// Commits a standalone content-space marquee. Mounted selection ports use
    /// [`crate::GridMounts::select_marquee`]. Returns whether the rectangle was handled.
    pub fn select_marquee(&mut self, start: [f64; 2], end: [f64; 2], additive: bool) -> bool {
        self.select_marquee_for_seat(SeatId::PRIMARY, start, end, additive)
    }

    /// Commits a standalone marquee and updates the initiating seat's range anchor.
    pub fn select_marquee_for_seat(
        &mut self,
        seat: SeatId,
        start: [f64; 2],
        end: [f64; 2],
        additive: bool,
    ) -> bool {
        !self.selection.bound && self.commit_marquee(None, seat, start, end, additive)
    }

    pub(crate) fn commit_marquee(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        start: [f64; 2],
        end: [f64; 2],
        additive: bool,
    ) -> bool {
        let Some(bands) = self.marquee_bands(start, end) else {
            return false;
        };
        let items = self.items(tree, seat);
        let limit = if self.selected().mode() == SelectionMode::Single {
            1
        } else {
            usize::MAX
        };
        let keys: Vec<_> = items
            .marquee(bands)
            .filter(|key| items.eligibility(key).is_selectable())
            .take(limit)
            .cloned()
            .collect();
        let endpoint = keys.last().cloned();
        if additive {
            if limit == 1
                && !self.selected().is_empty()
                && !self.selection.marquees.contains_key(&seat)
            {
                return true;
            }
            self.selection.update(|core, delta| {
                core.apply_range_contribution(seat, &keys, &SelectionKeys(&keys), delta);
            });
            self.finish_marquee(seat);
        } else {
            self.selection.marquees.remove(&seat);
            self.selection
                .update(|core, delta| core.select_all(&SelectionKeys(&keys), delta));
            // select_all resets temporary claims. Restore them by key, even
            // if the viewport or presentation order changed during the drag.
            let previews = std::mem::take(&mut self.selection.marquees);
            for (&other, preview) in &previews {
                self.selection.update(|core, delta| {
                    core.apply_range_contribution(other, preview, &SelectionKeys(preview), delta);
                });
            }
            self.selection.marquees = previews;
        }
        self.selection.intended = true;
        self.set_selection_anchor(
            seat,
            SeatSelectionCursor {
                anchor: endpoint.clone(),
                range_head: endpoint.clone(),
            },
        );
        if let Some(key) = endpoint {
            self.set_cursor_for_seat(seat, key);
        } else if !additive {
            self.selection.active.remove(&seat);
        }
        true
    }

    /// Previews an additive marquee for `seat`. An empty rectangle retracts the preview.
    pub fn preview_marquee(&mut self, tree: &UiTree, seat: SeatId, start: [f64; 2], end: [f64; 2]) {
        if !self.selection.bound
            && let Some(bands) = self.marquee_bands(start, end)
        {
            let items = Items::new(&self.data, &self.locations, &self.geometry).live(
                Some(tree),
                &self.slots,
                seat,
            );
            let mut preview = self.selection.marquees.remove(&seat).unwrap_or_default();
            preview.clear();
            preview.extend(
                items
                    .marquee(bands)
                    .filter(|key| items.eligibility(key).is_selectable())
                    .cloned(),
            );
            self.selection.update(|core, delta| {
                core.apply_range_contribution(seat, &preview, &SelectionKeys(&preview), delta);
            });
            self.selection.marquees.insert(seat, preview);
        }
    }

    /// Commits this seat's current marquee preview.
    pub fn finish_marquee(&mut self, seat: SeatId) {
        self.selection.marquees.remove(&seat);
        self.selection.core.finish_range_contribution(seat);
    }

    /// Retracts this seat's preview without changing its selection anchor or cursor.
    pub fn cancel_marquee(&mut self, seat: SeatId) {
        if self.selection.marquees.remove(&seat).is_none() {
            return;
        }
        let items = Items::new(&self.data, &self.locations, &self.geometry);
        self.selection
            .update(|core, delta| core.apply_range_contribution(seat, [], &items, delta));
    }

    pub(crate) fn single_marquee_key(
        &self,
        tree: &UiTree,
        seat: SeatId,
        bands: [Range<usize>; 2],
    ) -> Option<RowKey> {
        if self.selected().mode() != SelectionMode::Single {
            return None;
        }
        let items = self.items(Some(tree), seat);
        items
            .marquee(bands)
            .find(|key| items.eligibility(key).is_selectable())
            .cloned()
    }

    pub(crate) fn marquee_bands(
        &self,
        start: [f64; 2],
        end: [f64; 2],
    ) -> Option<[Range<usize>; 2]> {
        start.into_iter().chain(end).all(f64::is_finite).then(|| {
            std::array::from_fn(|axis| {
                self.geometry.axes[axis]
                    .overlapping(start[axis].min(end[axis]), start[axis].max(end[axis]))
            })
        })
    }

    pub(crate) fn cancel_marquees(&mut self) {
        self.selection.device_presses.clear();
        let items = Items::new(&self.data, &self.locations, &self.geometry);
        let mut marquees = std::mem::take(&mut self.selection.marquees);
        for (seat, _) in marquees.drain() {
            self.selection
                .update(|core, delta| core.apply_range_contribution(seat, [], &items, delta));
        }
        self.selection.marquees = marquees;
    }

    pub(crate) fn take_selection_press(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<SelectionPress> {
        if device == InputDeviceId::DEFAULT {
            self.slots.selection_presses.remove(&pointer)
        } else {
            self.selection.device_presses.remove(&(device, pointer))
        }
    }
}
