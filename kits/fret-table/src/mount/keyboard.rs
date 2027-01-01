use std::{marker::PhantomData, time::Duration};

use fret_base::{NodePool, Typeahead};
use fret_core::{
    InputEvent, Modifiers, NodeId, SeatId, UiTree,
    behaviors::{
        CollectionTopology, Interaction, ItemEligibility, NavDelegate, selection::LinearNavDelegate,
    },
    input::{DropZone, KeyCode, NavDirection},
    semantics::{Orientation, SemanticActionRequest, SemanticsActions},
};

use super::{MountedTable, focus::FocusTarget, row_name, slot_target, within};
use crate::{
    CellKey, RowKey, SelectionOp, Table, TableRowKey, TableRowMove, TableWindow, rows::data_keys,
    seed_anchor, selection_op,
};

impl MountedTable {
    /// Run before core key dispatch for body navigation and selection.
    /// Alt+Up/Down and the gamepad shoulders move a row among its projected siblings.
    pub fn handle_row_key(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        event: &InputEvent,
    ) -> bool {
        self.handle_row_key_for_seat(
            tree,
            window,
            tree.seat_for_input(event, fret_core::InputDeviceId::DEFAULT),
            event,
        )
    }

    /// Routes a keyboard event for a caller-assigned seat. Navigation events carry their own seat.
    pub fn handle_row_key_for_seat(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        seat: SeatId,
        event: &InputEvent,
    ) -> bool {
        let seat = if matches!(
            event,
            InputEvent::KeyDown { .. } | InputEvent::TextCommit(_)
        ) {
            seat
        } else {
            tree.seat_for_input(event, fret_core::InputDeviceId::DEFAULT)
        };
        self.validate_focus_requests(tree);
        if tree
            .focused_for_seat(seat)
            .is_some_and(|node| tree.is_text_editing(node))
        {
            return false;
        }
        let (Some(surface), Some(target)) =
            (tree.focus_surface(seat), self.focused_item(tree, seat))
        else {
            return false;
        };
        let key = match target {
            FocusTarget::Row(key) => key,
            FocusTarget::Cell(key) => {
                return self.handle_cell_key(tree, window, event, surface, seat, key);
            }
        };
        if !tree.window_has_focus(surface)
            || !self.row_eligible(tree, surface, seat, &key, Interaction::Activate)
        {
            return false;
        }
        let Some(current) = self.table.row_index(&key) else {
            return false;
        };
        if let Some(text) = Typeahead::input_text(event, false)
            && let Some(owner) = tree.occupant_id(self.root)
        {
            let now = Duration::try_from_secs_f64(tree.input_time()).unwrap_or(Duration::MAX);
            let access = self.interaction(tree, surface, seat);
            let (stamp, matcher) = self.typeahead.entry(seat).or_default();
            let current_stamp = tree.seat_stamp(seat);
            if *stamp != current_stamp {
                matcher.clear();
                *stamp = current_stamp;
            }
            if matcher.push_for(tree, owner, now, text) {
                let table = &self.table;
                let slots = &self.rows;
                let row_eligibility = &self.row_eligibility;
                let rows = &table.projected_rows;
                let next = matcher.find(rows.len(), Some(current), |index| {
                    let key = &rows[index].key;
                    access
                        .allows(slots, row_eligibility, key, Interaction::Activate)
                        .then(|| row_search_label(table, slots, tree, key))
                });
                if let Some(next) = next {
                    let key = rows[next].key.clone();
                    let _ = self.focus_item(tree, surface, seat, key, window);
                }
                return true;
            }
        }
        let repeat = matches!(event, InputEvent::KeyDown { repeat: true, .. });
        let (code, modifiers) = match event {
            InputEvent::GamepadButton {
                button: button @ (KeyCode::GamepadL1 | KeyCode::GamepadR1),
                pressed: true,
                repeat: false,
                ..
            } => (button.clone(), Modifiers::default()),
            InputEvent::KeyDown { stroke, .. } => {
                if stroke.primary_letter_for(tree.shortcut_platform(), b'a') {
                    self.snapshot_slot_eligibility(tree);
                    let focused = match &key {
                        TableRowKey::Data(row) => Some(row),
                        TableRowKey::Group { .. } => None,
                    };
                    return self.table.select_all_rows_for_seat(seat, focused);
                }
                (stroke.key.clone(), stroke.modifiers)
            }
            InputEvent::Navigate { direction, .. } => {
                (KeyCode::Arrow(*direction), Modifiers::default())
            }
            InputEvent::Confirm { .. } => (KeyCode::Enter, Modifiers::default()),
            _ => return false,
        };
        if repeat && matches!(code, KeyCode::GamepadL1 | KeyCode::GamepadR1) {
            return true;
        }
        let alt_only = modifiers.alt && !modifiers.ctrl && !modifiers.meta && !modifiers.shift;
        match code {
            KeyCode::Arrow(NavDirection::Up) if alt_only => {
                return self.reorder_focused_row(tree, window, seat, false);
            }
            KeyCode::Arrow(NavDirection::Down) if alt_only => {
                return self.reorder_focused_row(tree, window, seat, true);
            }
            KeyCode::GamepadL1 => return self.reorder_focused_row(tree, window, seat, false),
            KeyCode::GamepadR1 => return self.reorder_focused_row(tree, window, seat, true),
            _ => {}
        }
        let primary = tree.shortcut_platform().is_primary(modifiers);
        if modifiers.alt || modifiers.shortcut() && !primary {
            return false;
        }
        if matches!(key, TableRowKey::Group { .. })
            && !primary
            && !modifiers.shift
            && let KeyCode::Arrow(direction @ (NavDirection::Left | NavDirection::Right)) = code
        {
            return repeat
                || self
                    .table
                    .set_expanded(key, direction == NavDirection::Right);
        }
        let last = self.table.projected_rows.len() - 1;
        let (start, forward) = match code {
            KeyCode::Arrow(NavDirection::Up) => (current.saturating_sub(1), false),
            KeyCode::Arrow(NavDirection::Down) => ((current + 1).min(last), true),
            KeyCode::Home => (0, true),
            KeyCode::End => (last, false),
            KeyCode::PageUp | KeyCode::PageDown if !primary => {
                let forward = code == KeyCode::PageDown;
                let Some(next) =
                    self.table
                        .page_row(current, window.viewport[1] - window.sticky_inset, forward)
                else {
                    return false;
                };
                (next.min(last), forward)
            }
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                if repeat {
                    return true;
                }
                return match key {
                    TableRowKey::Data(key) => self.select_row_for_seat(
                        self.interaction(tree, surface, seat),
                        &key,
                        selection_op(modifiers.shift, primary),
                    ),
                    TableRowKey::Group { .. } => {
                        let expanded = self.table.projected_rows[current].expanded;
                        self.table.set_expanded(key, !expanded)
                    }
                };
            }
            _ => return false,
        };
        let access = self.interaction(tree, surface, seat);
        let page_origin = matches!(code, KeyCode::PageUp | KeyCode::PageDown).then_some(current);
        let Some(next) = navigate_rows(
            &self.table.projected_rows,
            start,
            forward,
            page_origin,
            |row| Some(&row.key),
            |key| {
                access.allows(
                    &self.rows,
                    &self.row_eligibility,
                    key,
                    Interaction::Activate,
                )
            },
        ) else {
            return true;
        };
        if let TableRowKey::Data(row) = &next
            && (!primary || modifiers.shift)
        {
            if modifiers.shift
                && let TableRowKey::Data(current) = &key
            {
                seed_anchor(&mut self.table.selected_rows, seat, current);
            }
            self.select_row_for_seat(access, row, selection_op(modifiers.shift, false));
        }
        self.focus_item(tree, surface, seat, next, window)
    }

    fn handle_cell_key(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        event: &InputEvent,
        surface: NodeId,
        seat: SeatId,
        mut key: CellKey,
    ) -> bool {
        let access = self.interaction(tree, surface, seat);
        if !tree.window_has_focus(surface)
            || !access.allows(
                &self.cells,
                &self.cell_eligibility,
                &key,
                Interaction::Activate,
            )
            || !access.allows(
                &self.rows,
                &self.row_eligibility,
                &TableRowKey::Data(key.row.clone()),
                Interaction::Activate,
            )
        {
            return false;
        }
        let (direction, page, extend) = match event {
            InputEvent::KeyDown { stroke, .. } => {
                let primary = tree.shortcut_platform().is_primary(stroke.modifiers);
                let eligible = |cell: &CellKey| {
                    access.allows(
                        &self.rows,
                        &self.row_eligibility,
                        &TableRowKey::Data(cell.row.clone()),
                        Interaction::Activate,
                    ) && access.allows(
                        &self.cells,
                        &self.cell_eligibility,
                        cell,
                        Interaction::Activate,
                    )
                };
                if stroke.primary_letter_for(tree.shortcut_platform(), b'a') {
                    self.snapshot_slot_eligibility(tree);
                    return self.table.select_all_cells_for_seat(seat, &key);
                }
                if stroke.modifiers.shortcut() && !primary {
                    return false;
                }
                if primary && stroke.key == KeyCode::Space {
                    if matches!(event, InputEvent::KeyDown { repeat: true, .. }) {
                        return true;
                    }
                    return self.select_cell_for_seat(access, &key, SelectionOp::Toggle);
                }
                if matches!(stroke.key, KeyCode::Home | KeyCode::End) {
                    let end = stroke.key == KeyCode::End;
                    let columns = self.table.column_view();
                    let Some(index) = self.table.data_index(&key.row) else {
                        return false;
                    };
                    let rows = data_keys(if primary {
                        &self.table.projected_rows
                    } else {
                        &self.table.projected_rows[index..=index]
                    });
                    let target = {
                        let direction = crate::viewport::layout_direction(
                            tree.resolved_layout_direction(self.root),
                        );
                        let mut candidates = rows
                            .flat_map(|row| {
                                columns
                                    .visual_keys(0..columns.solved.cols.len(), direction)
                                    .map(move |column| CellKey {
                                        row: row.clone(),
                                        column: column.clone(),
                                    })
                            })
                            .filter(|cell| {
                                columns.can_reveal(&cell.column, window.viewport[0])
                                    && eligible(cell)
                            });
                        if end {
                            candidates.next_back()
                        } else {
                            candidates.next()
                        }
                    };
                    let Some(target) = target else {
                        return true;
                    };
                    if stroke.modifiers.shift {
                        seed_anchor(&mut self.table.selected_cells, seat, &key);
                        self.select_cell_for_seat(access, &target, SelectionOp::Extend);
                    }
                    return self.request_focus(
                        tree,
                        surface,
                        seat,
                        FocusTarget::Cell(target),
                        true,
                        window,
                    );
                }
                if primary {
                    return false;
                }
                let (direction, page) = match stroke.key {
                    KeyCode::Arrow(direction) => (direction, false),
                    KeyCode::PageUp => (NavDirection::Up, true),
                    KeyCode::PageDown => (NavDirection::Down, true),
                    KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                        if matches!(event, InputEvent::KeyDown { repeat: true, .. }) {
                            return true;
                        }
                        return self.select_cell_for_seat(
                            access,
                            &key,
                            selection_op(stroke.modifiers.shift, false),
                        );
                    }
                    _ => return false,
                };
                (direction, page, stroke.modifiers.shift)
            }
            InputEvent::Navigate { direction, .. } => (*direction, false, false),
            InputEvent::Confirm { .. } => {
                return self.select_cell_for_seat(access, &key, SelectionOp::Replace);
            }
            _ => return false,
        };
        if extend {
            seed_anchor(&mut self.table.selected_cells, seat, &key);
        }
        match direction {
            NavDirection::Left | NavDirection::Right => {
                let Some(rank) = self.table.column_view().rank(&key.column) else {
                    return false;
                };
                let columns = self.table.column_view();
                let candidates = columns.navigation_candidates(
                    rank,
                    direction == NavDirection::Right,
                    tree.resolved_layout_direction(self.root),
                );
                let Some(column) = navigate_indexed(
                    candidates,
                    |column| {
                        columns.can_reveal(column, window.viewport[0])
                            && access.allows(
                                &self.cells,
                                &self.cell_eligibility,
                                &CellKey {
                                    row: key.row.clone(),
                                    column: column.clone(),
                                },
                                Interaction::Activate,
                            )
                    },
                    direction,
                ) else {
                    return true;
                };
                key.column = column;
            }
            NavDirection::Up | NavDirection::Down => {
                let Some(projected_index) = self.table.data_index(&key.row) else {
                    return false;
                };
                let forward = direction == NavDirection::Down;
                let eligible = |row: &RowKey| {
                    access.allows(
                        &self.rows,
                        &self.row_eligibility,
                        &TableRowKey::Data(row.clone()),
                        Interaction::Activate,
                    ) && access.allows(
                        &self.cells,
                        &self.cell_eligibility,
                        &CellKey {
                            row: row.clone(),
                            column: key.column.clone(),
                        },
                        Interaction::Activate,
                    )
                };
                let next = if page {
                    let Some(next) = self.table.page_row(
                        projected_index,
                        window.viewport[1] - window.sticky_inset,
                        forward,
                    ) else {
                        return false;
                    };
                    navigate_rows(
                        &self.table.projected_rows,
                        next,
                        forward,
                        Some(projected_index),
                        |row| match &row.key {
                            TableRowKey::Data(key) => Some(key),
                            TableRowKey::Group { .. } => None,
                        },
                        eligible,
                    )
                } else {
                    let rows = &self.table.projected_rows;
                    let candidates = if forward {
                        &rows[projected_index + 1..]
                    } else {
                        &rows[..projected_index]
                    };
                    navigate_indexed(data_keys(candidates), eligible, direction)
                };
                if let Some(row) = next {
                    key.row = row;
                } else if page {
                    return true;
                }
            }
            _ => return false,
        }
        if !self
            .table
            .column_view()
            .can_reveal(&key.column, window.viewport[0])
            || !access.allows(
                &self.cells,
                &self.cell_eligibility,
                &key,
                Interaction::Activate,
            )
        {
            return true;
        }
        if extend {
            self.select_cell_for_seat(access, &key, SelectionOp::Extend);
        }
        self.request_focus(tree, surface, seat, FocusTarget::Cell(key), true, window)
    }

    /// Moves the focused row in source order, validating both endpoints like a pointer drop.
    pub fn reorder_focused_row(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        seat: SeatId,
        forward: bool,
    ) -> bool {
        self.validate_focus_requests(tree);
        let (Some(surface), Some(FocusTarget::Row(TableRowKey::Data(source)))) =
            (tree.focus_surface(seat), self.focused_item(tree, seat))
        else {
            return false;
        };
        let key = TableRowKey::Data(source.clone());
        let Some(index) = self.table.row_index(&key) else {
            return false;
        };
        if !self.row_eligible(tree, surface, seat, &key, Interaction::Edit)
            || !self.table.sort.is_empty()
        {
            return false;
        }
        let zone = if forward {
            DropZone::After
        } else {
            DropZone::Before
        };
        let source_parent = self.table.row(&source).and_then(|row| row.parent.as_ref());
        let rows = &self.table.projected_rows;
        let sibling = |row: &crate::TableRow| match &row.key {
            TableRowKey::Data(key)
                if self
                    .table
                    .row(key)
                    .is_some_and(|row| row.parent.as_ref() == source_parent) =>
            {
                Some(key.clone())
            }
            _ => None,
        };
        let target = if forward {
            rows[index + 1..]
                .iter()
                .take_while(|row| !matches!(&row.key, TableRowKey::Group { .. }))
                .find_map(sibling)
        } else {
            rows[..index]
                .iter()
                .rev()
                .take_while(|row| !matches!(&row.key, TableRowKey::Group { .. }))
                .find_map(sibling)
        };
        let Some(target) = target else { return false };
        if !self.row_eligible(
            tree,
            surface,
            seat,
            &TableRowKey::Data(target.clone()),
            Interaction::Edit,
        ) || !self.table.apply_row_move(&TableRowMove {
            source,
            target,
            zone,
        }) {
            return false;
        }
        let _ = self.focus_item(tree, surface, seat, key, window);
        true
    }

    /// Routes advertised header, row, and cell actions independently of the native adapter.
    pub fn handle_row_action(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
        request: SemanticActionRequest,
    ) -> bool {
        if tree.semantics_id(request.target()) != request.semantics_id()
            || !tree.semantic_action_allowed(surface, request.target(), request.action())
        {
            return false;
        }
        if request.action() == SemanticsActions::ACTIVATE {
            if let Some(column) = self.sort_targets.get(&request.target()).cloned() {
                return self.sort_header(&column, false);
            }
            if let Some(key) = slot_target(&self.cell_targets, tree, request.target()).cloned() {
                if !self.cells.slot_token(&key).is_some_and(|token| {
                    token.occupant().node() == request.target() && token.occupant().is_live_in(tree)
                }) {
                    return false;
                }
                return self.select_cell_for_seat(
                    self.interaction(tree, surface, SeatId::PRIMARY),
                    &key,
                    SelectionOp::Replace,
                );
            }
        }
        let Some(key) = slot_target(&self.row_targets, tree, request.target()).cloned() else {
            return false;
        };
        self.table.prepare_rows();
        if !within(tree, request.target(), self.root) || self.table.row_index(&key).is_none() {
            return false;
        }
        match (request.action(), key) {
            (SemanticsActions::ACTIVATE, TableRowKey::Data(key)) => self.select_row_for_seat(
                self.interaction(tree, surface, SeatId::PRIMARY),
                &key,
                SelectionOp::Replace,
            ),
            (SemanticsActions::EXPAND, key) => self.table.set_expanded(key, true),
            (SemanticsActions::COLLAPSE, key) => self.table.set_expanded(key, false),
            _ => false,
        }
    }
}

// Search beyond the page target first. If the edge is blocked, walk back
// through the skipped part of the page, excluding the original focus.
fn navigate_rows<K: Eq + Clone>(
    rows: &[crate::TableRow],
    start: usize,
    forward: bool,
    page_origin: Option<usize>,
    key: impl Fn(&crate::TableRow) -> Option<&K> + Copy,
    eligible: impl Fn(&K) -> bool,
) -> Option<K> {
    let start = start.min(rows.len().checked_sub(1)?);
    let search = |rows: &[crate::TableRow], forward| {
        let direction = if forward {
            NavDirection::Down
        } else {
            NavDirection::Up
        };
        navigate_indexed(rows.iter().filter_map(key), &eligible, direction)
    };
    let candidates = if forward {
        &rows[start..]
    } else {
        &rows[..=start]
    };
    search(candidates, forward).or_else(|| {
        let origin = page_origin?;
        let skipped = if forward {
            rows.get(origin + 1..start)?
        } else {
            rows.get(start + 1..origin)?
        };
        search(skipped, !forward)
    })
}

struct Navigation<'order, K, I, F> {
    keys: I,
    eligible: F,
    order: PhantomData<&'order K>,
}

impl<'order, K: 'order, I, F> CollectionTopology<K> for Navigation<'order, K, I, F>
where
    I: DoubleEndedIterator<Item = &'order K> + Clone,
    F: Fn(&K) -> bool,
{
    fn eligibility(&self, key: &K) -> ItemEligibility {
        let mut flags = ItemEligibility::EXISTS | ItemEligibility::VISIBLE;
        flags.set(ItemEligibility::FOCUSABLE, (self.eligible)(key));
        flags
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a K>
    where
        K: 'a,
    {
        self.keys.clone().map(|key| key as &'a K)
    }
}

/// Starts the delegate at the indexed candidate, so it only visits intervening ineligible keys.
fn navigate_indexed<'a, K: Eq + Clone + 'a>(
    keys: impl DoubleEndedIterator<Item = &'a K> + Clone,
    eligible: impl Fn(&K) -> bool,
    direction: NavDirection,
) -> Option<K> {
    let topology = Navigation {
        keys,
        eligible,
        order: PhantomData,
    };
    let orientation = match direction {
        NavDirection::Left | NavDirection::Right => Orientation::Horizontal,
        _ => Orientation::Vertical,
    };
    LinearNavDelegate::new(orientation, false, 1)
        .navigate(&topology, None, direction)
        .cloned()
}

fn row_search_label<'a>(
    table: &'a Table,
    slots: &NodePool<TableRowKey>,
    tree: &'a UiTree,
    key: &'a TableRowKey,
) -> &'a str {
    if let Some(label) = slots
        .get(key)
        .and_then(|node| tree.authored_semantics(node))
        .and_then(|sem| sem.label.as_deref())
        .filter(|label| *label != row_name(key))
    {
        return label;
    }
    if let TableRowKey::Data(key) = key
        && let Some(row) = table.row(key)
        && let Some(text) = table
            .columns()
            .iter()
            .filter(|col| col.visible)
            .filter_map(|col| row.cell(&col.key))
            .find_map(fret_core::UiValue::as_str)
    {
        return text;
    }
    row_name(key)
}
