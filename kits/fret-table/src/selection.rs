use fret_core::{
    SeatId,
    behaviors::{CollectionTopology, ItemEligibility, SeatSelectionCursor, SelectionCore},
};

use crate::{
    CellKey, RowKey, SelectionMode, SelectionOp, Table,
    rows::{data_index, data_keys, row_topology},
};

impl Table {
    pub fn set_selection_mode(&mut self, rows: SelectionMode, cells: SelectionMode) {
        if self.selected_rows.mode() != rows {
            self.selected_rows = SelectionCore::new(rows);
        }
        if self.selected_cells.mode() != cells {
            self.selected_cells = SelectionCore::new(cells);
        }
    }

    pub fn row_selection(&self) -> &SelectionCore<RowKey> {
        &self.selected_rows
    }

    pub fn select_all_rows(&mut self) -> bool {
        self.select_all_rows_for_seat(SeatId::PRIMARY, |_| true)
    }

    pub(crate) fn select_all_rows_for_seat(
        &mut self,
        seat: SeatId,
        eligible: impl Fn(&RowKey) -> bool,
    ) -> bool {
        self.prepare_rows();
        if self.selected_rows.mode() != SelectionMode::Multiple {
            return false;
        }
        let topology = row_topology(
            &self.projected_rows,
            &self.raw,
            self.engine.prepared(),
            eligible,
        );
        let Some(first) = topology
            .presentation_order()
            .find(|key| topology.eligibility(key).is_selectable())
        else {
            return false;
        };
        seed_anchor(&mut self.selected_rows, seat, first);
        self.selected_rows
            .select_all(&topology, &mut self.row_selection_delta);
        self.row_selection_delta.clear();
        true
    }

    /// Selects a projected data row, using the current presentation order for a range.
    pub fn select_row(&mut self, row: &str, extend: bool, toggle: bool) -> bool {
        self.select_projected_row(SeatId::PRIMARY, row, selection_op(extend, toggle), |_| true)
    }

    pub(crate) fn select_projected_row(
        &mut self,
        seat: SeatId,
        row: &str,
        op: SelectionOp,
        eligible: impl Fn(&RowKey) -> bool,
    ) -> bool {
        self.prepare_rows();
        let Some(key) = self.raw.get(row).map(|row| &row.key) else {
            return false;
        };
        let topology = row_topology(
            &self.projected_rows,
            &self.raw,
            self.engine.prepared(),
            eligible,
        );
        if !topology.eligibility(key).is_selectable() {
            return false;
        }
        self.selected_rows
            .select(seat, key, op, &topology, &mut self.row_selection_delta);
        self.row_selection_delta.clear();
        true
    }

    pub fn cell_selected(&self, row: &str, column: &str) -> bool {
        self.cell_key(row, column)
            .is_some_and(|key| self.selected_cells.contains(&key))
    }

    /// Yields selected `(row, column)` keys, including selections outside the current window.
    pub fn selected_cells(&self) -> impl Iterator<Item = (&str, &str)> {
        self.selected_cells
            .iter()
            .map(|key| (key.row.as_str(), key.column.as_str()))
    }

    fn cell_key(&self, row: &str, column: &str) -> Option<CellKey> {
        Some(CellKey {
            row: self.row(row)?.key.clone(),
            column: self.column(column)?.key.clone(),
        })
    }

    /// Extending a cell selection selects a rectangle in the projected rows and visible columns.
    pub fn select_cell(&mut self, row: &str, column: &str, extend: bool, toggle: bool) -> bool {
        let Some(key) = self.cell_key(row, column) else {
            return false;
        };
        self.select_projected_cell(SeatId::PRIMARY, &key, selection_op(extend, toggle), |_| {
            true
        })
    }

    pub(crate) fn select_projected_cell(
        &mut self,
        seat: SeatId,
        key: &CellKey,
        op: SelectionOp,
        eligible: impl Fn(&CellKey) -> bool,
    ) -> bool {
        self.prepare_rows();
        let columns = self.columns.view(self.engine.solved_columns());
        let (Some(row_index), Some(column_index)) =
            (self.data_index(&key.row), columns.rank(&key.column))
        else {
            return false;
        };
        if !eligible(key) {
            return false;
        }
        if op == SelectionOp::Extend
            && self.selected_cells.mode() == SelectionMode::Multiple
            && let Some(anchor) = self
                .selected_cells
                .cursor(seat)
                .and_then(|cursor| cursor.anchor.as_ref())
            && let Some(first_row) = self.data_index(&anchor.row)
            && let Some(first_column) = columns.rank(&anchor.column)
        {
            let rows = first_row.min(row_index)..=first_row.max(row_index);
            let ranks = first_column.min(column_index)..first_column.max(column_index) + 1;
            let range = data_keys(&self.projected_rows[rows]).flat_map(|row| {
                columns.keys(ranks.clone()).map(move |column| CellKey {
                    row: row.clone(),
                    column: column.clone(),
                })
            });
            self.cell_selection_keys.extend(range);
        }
        let keys = if self.cell_selection_keys.is_empty() {
            std::slice::from_ref(key)
        } else {
            &self.cell_selection_keys
        };
        let topology = CellSelection {
            keys,
            eligibility: |key: &CellKey| {
                let mut flags = ItemEligibility::EXISTS | ItemEligibility::VISIBLE;
                flags.set(ItemEligibility::SELECTABLE, eligible(key));
                flags
            },
        };
        self.selected_cells
            .select(seat, key, op, &topology, &mut self.cell_selection_delta);
        self.cell_selection_keys.clear();
        self.cell_selection_delta.clear();
        true
    }

    pub(crate) fn select_all_cells_for_seat(
        &mut self,
        seat: SeatId,
        focused: &CellKey,
        eligible: impl Fn(&CellKey) -> bool,
    ) -> bool {
        if self.selected_cells.mode() != SelectionMode::Multiple {
            return false;
        }
        let columns = self.columns.view(self.engine.solved_columns());
        let cells = data_keys(&self.projected_rows).flat_map(|row| {
            columns
                .keys(0..columns.solved.cols.len())
                .map(move |column| CellKey {
                    row: row.clone(),
                    column: column.clone(),
                })
        });
        self.cell_selection_keys.extend(cells.filter(eligible));
        let topology = CellSelection {
            keys: &self.cell_selection_keys,
            eligibility: |_: &CellKey| ItemEligibility::all(),
        };
        seed_anchor(&mut self.selected_cells, seat, focused);
        self.selected_cells
            .select_all(&topology, &mut self.cell_selection_delta);
        self.cell_selection_keys.clear();
        self.cell_selection_delta.clear();
        true
    }

    pub fn clear_selection(&mut self) {
        self.selected_rows.clear(&mut self.row_selection_delta);
        self.selected_cells.clear(&mut self.cell_selection_delta);
        self.row_selection_delta.clear();
        self.cell_selection_delta.clear();
    }

    pub(crate) fn selected_cell_candidates(&self) -> Vec<CellKey> {
        let columns = self.column_view();
        let position = |key: &CellKey| {
            let row = self.data_index(&key.row)?;
            Some((row, columns.rank(&key.column)?))
        };
        let mut keys: Vec<_> = self
            .selected_cells
            .iter()
            .filter(|key| position(key).is_some())
            .cloned()
            .collect();
        keys.sort_unstable_by_key(position);
        keys
    }

    pub(crate) fn retain_selected_cells(&mut self, previous: &[CellKey]) {
        let keys = self.selected_cell_candidates();
        let (raw, view) = (&self.raw, self.engine.prepared());
        let columns = self.columns.view(self.engine.solved_columns());
        let eligibility = |key: &CellKey| {
            use ItemEligibility as E;
            if data_index(raw, view, &key.row).is_some() && columns.rank(&key.column).is_some() {
                E::EXISTS | E::VISIBLE | E::SELECTABLE
            } else if raw.get(&key.row).is_some() && self.columns.get(&key.column).is_some() {
                E::EXISTS
            } else {
                E::empty()
            }
        };
        let previous = CellSelection {
            keys: previous,
            eligibility,
        };
        let current = CellSelection {
            keys: &keys,
            eligibility,
        };
        self.selected_cells.retain_with_topology(
            &previous,
            &current,
            &mut self.cell_selection_delta,
            |_, _| true,
        );
        self.cell_selection_delta.clear();
    }
}

pub(crate) struct CellSelection<'a, F> {
    pub keys: &'a [CellKey],
    pub eligibility: F,
}

impl<F: Fn(&CellKey) -> ItemEligibility> CollectionTopology<CellKey> for CellSelection<'_, F> {
    fn eligibility(&self, key: &CellKey) -> ItemEligibility {
        (self.eligibility)(key)
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a CellKey>
    where
        CellKey: 'a,
    {
        self.keys.iter()
    }

    fn range<'a>(&'a self, anchor: &CellKey, head: &CellKey) -> impl Iterator<Item = &'a CellKey>
    where
        CellKey: Eq + 'a,
    {
        let len = if self.keys.contains(anchor) && self.keys.contains(head) {
            self.keys.len()
        } else {
            0
        };
        self.keys[..len].iter()
    }
}

pub(crate) fn seed_anchor<Key: Clone>(selection: &mut SelectionCore<Key>, seat: SeatId, key: &Key) {
    if selection.mode() == SelectionMode::Multiple
        && selection
            .cursor(seat)
            .is_none_or(|cursor| cursor.anchor.is_none())
    {
        selection.set_cursor(
            seat,
            SeatSelectionCursor {
                anchor: Some(key.clone()),
                range_head: Some(key.clone()),
            },
        );
    }
}

pub(crate) fn selection_op(extend: bool, toggle: bool) -> SelectionOp {
    if extend {
        SelectionOp::Extend
    } else if toggle {
        SelectionOp::Toggle
    } else {
        SelectionOp::Replace
    }
}
