use std::{collections::HashSet, ops::Range};

use fret_core::{
    SeatId,
    behaviors::{CollectionTopology, ItemEligibility, SeatSelectionCursor, SelectionCore},
};

use crate::{
    CellKey, RowKey, SelectionMode, SelectionOp, Table,
    rows::{data_index, data_keys, row_topology},
};

// A rectangle stays in projected coordinates until an axis is about to change.
// Snapshot only the two axes at that point, never their Cartesian product.
#[derive(Debug)]
enum Axes {
    Projected {
        rows: Range<usize>,
        columns: Range<usize>,
    },
    Keys {
        rows: HashSet<RowKey>,
        columns: HashSet<RowKey>,
    },
}

#[derive(Debug)]
pub(crate) struct CellRegion {
    axes: Axes,
    excluded: HashSet<CellKey>,
}

// Counting a virtual selection should not drive the Cartesian iterator either.
struct SelectedCells<'a, I> {
    table: &'a Table,
    pairs: I,
    yielded: usize,
}

impl<'a, I: Iterator<Item = (&'a str, &'a str)>> Iterator for SelectedCells<'a, I> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let pair = self.pairs.next()?;
        self.yielded += 1;
        Some(pair)
    }

    fn count(self) -> usize {
        self.table.selected_cell_count() - self.yielded
    }
}

/// Borrowed row selection with lazy membership resolved against the prepared table.
#[derive(Clone, Copy, Debug)]
pub struct RowSelection<'a>(&'a Table);

impl std::ops::Deref for RowSelection<'_> {
    type Target = SelectionCore<RowKey>;

    fn deref(&self) -> &Self::Target {
        &self.0.selected_rows
    }
}

impl<'a> RowSelection<'a> {
    /// Borrows a seat's range endpoints for the lifetime of the table.
    pub fn cursor(self, seat: SeatId) -> Option<&'a SeatSelectionCursor<RowKey>> {
        self.0.selected_rows.cursor(seat)
    }

    /// Includes retained explicit keys and resolves lazy selection against live rows.
    pub fn contains(self, key: &str) -> bool {
        self.0.selected_rows.contains(key) && (!self.is_all_except() || self.0.row_selectable(key))
    }

    /// Iterates explicit keys or the live projection for lazy selection.
    pub fn iter(self) -> impl Iterator<Item = &'a RowKey> {
        self.0.selected_rows.iter().chain(
            self.is_all_except()
                .then_some(self.0)
                .into_iter()
                .flat_map(Table::selected_row_keys),
        )
    }

    /// Counts retained explicit keys or selected rows in the current lazy projection.
    pub fn len(self) -> usize {
        if self.is_all_except() {
            self.0.selected_row_count()
        } else {
            self.0.selected_rows.len()
        }
    }

    /// Whether the selection currently contains any keys.
    pub fn is_empty(self) -> bool {
        self.iter().next().is_none()
    }
}

impl Table {
    pub fn set_selection_mode(&mut self, rows: SelectionMode, cells: SelectionMode) {
        if self.selected_rows.mode() != rows {
            self.selected_rows = SelectionCore::new(rows);
        }
        if self.selected_cells.mode() != cells {
            self.cell_region = None;
            self.selected_cells = SelectionCore::new(cells);
        }
    }

    /// Borrows the row selection model, including exceptions and per-seat cursors.
    pub fn row_selection(&self) -> &SelectionCore<RowKey> {
        &self.selected_rows
    }

    /// Resolves lazy membership against the prepared rows and their eligibility.
    pub fn row_selection_view(&self) -> RowSelection<'_> {
        RowSelection(self)
    }

    fn row_selectable(&self, key: &str) -> bool {
        !self.disabled_rows.contains(key) && self.data_index(key).is_some()
    }

    /// Tests whether a selectable data row in the prepared projection is selected.
    pub fn is_row_selected(&self, key: &str) -> bool {
        self.selected_rows.contains(key) && self.row_selectable(key)
    }

    /// Whether newly projected selectable rows default to selected.
    pub fn is_all_rows_selected_except(&self) -> bool {
        self.selected_rows.is_all_except()
    }

    fn selected_row_keys(&self) -> impl Iterator<Item = &RowKey> {
        data_keys(&self.projected_rows)
            .filter(|key| self.selected_rows.contains(*key) && !self.disabled_rows.contains(*key))
    }

    /// Yields selected data keys in prepared presentation order, including offscreen rows.
    pub fn selected_rows(&self) -> impl Iterator<Item = &str> {
        self.selected_row_keys().map(RowKey::as_str)
    }

    /// Counts selected data rows without enumerating a flat lazy selection.
    pub fn selected_row_count(&self) -> usize {
        let Some(exceptions) = self.selected_rows.exceptions() else {
            return self
                .selected_rows
                .iter()
                .filter(|key| self.row_selectable(key))
                .count();
        };
        // Requested grouping can change before the next projection refresh;
        // count only data rows from the same projection that `selected_rows()` iterates.
        let projected = self.projected_data_count;
        let disabled = self
            .disabled_rows
            .iter()
            .filter(|key| self.data_index(key).is_some())
            .count();
        let excluded = exceptions
            .iter()
            .filter(|key| self.row_selectable(key))
            .count();
        projected - disabled - excluded
    }

    /// The stable cell from which this seat extends a range.
    pub fn cell_selection_anchor(&self, seat: SeatId) -> Option<&CellKey> {
        self.selected_cells.cursor(seat)?.anchor.as_ref()
    }

    /// Selects the live row collection in multiple mode, retaining only exceptions.
    pub fn select_all(&mut self) -> bool {
        self.select_all_rows()
    }

    /// Selects all selectable data rows for the primary seat.
    pub fn select_all_rows(&mut self) -> bool {
        self.select_all_rows_for_seat(SeatId::PRIMARY, None)
    }

    pub(crate) fn select_all_rows_for_seat(
        &mut self,
        seat: SeatId,
        focused: Option<&RowKey>,
    ) -> bool {
        self.prepare_rows();
        if self.selected_rows.mode() != SelectionMode::Multiple {
            return false;
        }
        self.selected_rows.select_all_except();
        if self
            .selected_rows
            .cursor(seat)
            .and_then(|cursor| cursor.anchor.as_ref())
            .is_some_and(|key| !self.row_selectable(key))
        {
            self.selected_rows
                .set_cursor(seat, SeatSelectionCursor::default());
        }
        let first = focused.filter(|key| self.row_selectable(key)).or_else(|| {
            data_keys(&self.projected_rows).find(|key| !self.disabled_rows.contains(*key))
        });
        if let Some(first) = first {
            seed_anchor(&mut self.selected_rows, seat, first);
        }
        self.row_selection_delta.clear();
        true
    }

    /// Selects a projected data row, using the current presentation order for a range.
    pub fn select_row(&mut self, row: &str, extend: bool, toggle: bool) -> bool {
        self.select_row_with(
            SeatId::PRIMARY,
            row,
            selection_op(extend, toggle),
            |disabled, key| !disabled.contains(key),
        )
    }

    pub(crate) fn select_projected_row(
        &mut self,
        seat: SeatId,
        row: &str,
        op: SelectionOp,
        eligible: impl Fn(&RowKey) -> bool,
    ) -> bool {
        self.select_row_with(seat, row, op, |_, key| eligible(key))
    }

    fn select_row_with(
        &mut self,
        seat: SeatId,
        row: &str,
        op: SelectionOp,
        eligible: impl Fn(&HashSet<RowKey>, &RowKey) -> bool,
    ) -> bool {
        self.prepare_rows();
        let Some(key) = self.raw.get(row).map(|row| &row.key) else {
            return false;
        };
        let topology = row_topology(
            &self.projected_rows,
            &self.raw,
            self.engine.prepared(),
            |key| eligible(&self.disabled_rows, key),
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
            .is_some_and(|key| self.is_cell_selected(&key))
    }

    fn in_region(&self, key: &CellKey) -> bool {
        match self.cell_region.as_ref().map(|region| &region.axes) {
            None => false,
            Some(Axes::Projected { rows, columns }) => {
                self.data_index(&key.row).is_some_and(|i| rows.contains(&i))
                    && self
                        .column_view()
                        .rank(&key.column)
                        .is_some_and(|i| columns.contains(&i))
            }
            Some(Axes::Keys { rows, columns }) => {
                rows.contains(&key.row) && columns.contains(&key.column)
            }
        }
    }

    fn region_eligible(&self, key: &CellKey) -> bool {
        !self.disabled_rows.contains(&key.row) && !self.disabled_cells.contains(key)
    }

    pub(crate) fn is_cell_selected(&self, key: &CellKey) -> bool {
        self.selected_cells.contains(key)
            || (self.in_region(key)
                && self.region_eligible(key)
                && self
                    .cell_region
                    .as_ref()
                    .is_some_and(|r| !r.excluded.contains(key)))
    }

    fn selected_cell_count(&self) -> usize {
        let Some(region) = &self.cell_region else {
            return self.selected_cells.len();
        };
        let (rows, width) = match &region.axes {
            Axes::Projected { rows, columns } => {
                let count = if self.group_column().is_none() {
                    rows.len()
                } else {
                    data_keys(&self.projected_rows[rows.clone()]).count()
                };
                let disabled = self
                    .disabled_rows
                    .iter()
                    .filter(|key| self.data_index(key).is_some_and(|i| rows.contains(&i)))
                    .count();
                (count - disabled, columns.len())
            }
            Axes::Keys { rows, columns } => (
                rows.len() - rows.intersection(&self.disabled_rows).count(),
                columns.len(),
            ),
        };
        let blocked = region
            .excluded
            .union(&self.disabled_cells)
            .filter(|key| !self.disabled_rows.contains(&key.row) && self.in_region(key))
            .count();
        let additions = self
            .selected_cells
            .iter()
            .filter(|key| {
                !self.in_region(key) || !self.region_eligible(key) || region.excluded.contains(key)
            })
            .count();
        rows * width - blocked + additions
    }

    /// Lazily yields selected keys outside and inside the window, with bounded scratch space.
    pub fn selected_cells(&self) -> impl Iterator<Item = (&str, &str)> {
        let projected = self.cell_region.iter().flat_map(move |region| {
            let (rows, columns, frozen) = match &region.axes {
                Axes::Projected { rows, columns } => (rows.clone(), columns.clone(), None),
                Axes::Keys { rows, columns } => (0..0, 0..0, Some((rows, columns))),
            };
            let view = self.column_view();
            let current = data_keys(&self.projected_rows[rows])
                .filter(|row| !self.disabled_rows.contains(*row))
                .flat_map(move |row| view.keys(columns.clone()).map(move |column| (row, column)));
            let retained = frozen.into_iter().flat_map(|(rows, columns)| {
                rows.iter()
                    .filter(|row| !self.disabled_rows.contains(*row))
                    .flat_map(move |row| columns.iter().map(move |column| (row, column)))
            });
            current.chain(retained).filter(move |&(row, column)| {
                if self.disabled_cells.is_empty()
                    && region.excluded.is_empty()
                    && self.selected_cells.is_empty()
                {
                    return true;
                }
                let key = CellKey {
                    row: row.clone(),
                    column: column.clone(),
                };
                !self.disabled_cells.contains(&key)
                    && !region.excluded.contains(&key)
                    && !self.selected_cells.contains(&key)
            })
        });
        let pairs = self
            .selected_cells
            .iter()
            .map(|key| (&key.row, &key.column))
            .chain(projected)
            .map(|(row, column)| (row.as_str(), column.as_str()));
        SelectedCells {
            table: self,
            pairs,
            yielded: 0,
        }
    }

    pub(crate) fn freeze_cell_region(&mut self) {
        if let Some(region) = &mut self.cell_region
            && let Axes::Projected { rows, columns } = &region.axes
        {
            region.axes = Axes::Keys {
                rows: data_keys(&self.projected_rows[rows.clone()])
                    .cloned()
                    .collect(),
                columns: self
                    .columns
                    .view(self.engine.solved_columns())
                    .keys(columns.clone())
                    .cloned()
                    .collect(),
            };
        }
    }

    fn select_region(&mut self, rows: Range<usize>, columns: Range<usize>) {
        // Empty the explicit additions and marquee contributions, retaining seat cursors.
        self.selected_cells.select_all(
            &CellSelection {
                keys: &[],
                eligibility: |_: &CellKey| ItemEligibility::all(),
            },
            &mut self.cell_selection_delta,
        );
        self.cell_selection_delta.clear();
        self.cell_region = Some(CellRegion {
            axes: Axes::Projected { rows, columns },
            excluded: HashSet::new(),
        });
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
                .and_then(|c| c.anchor.clone())
            && let Some(first_row) = self.data_index(&anchor.row)
            && let Some(first_column) = columns.rank(&anchor.column)
        {
            self.select_region(
                first_row.min(row_index)..first_row.max(row_index) + 1,
                first_column.min(column_index)..first_column.max(column_index) + 1,
            );
            self.selected_cells.set_cursor(
                seat,
                SeatSelectionCursor {
                    anchor: Some(anchor),
                    range_head: Some(key.clone()),
                },
            );
            return true;
        }
        if op == SelectionOp::Toggle && self.in_region(key) && self.region_eligible(key) {
            let selected = self.is_cell_selected(key);
            self.selected_cells
                .remove(key, &mut self.cell_selection_delta);
            if let Some(region) = &mut self.cell_region {
                if selected {
                    region.excluded.insert(key.clone());
                } else {
                    region.excluded.remove(key);
                }
            }
            self.selected_cells.set_cursor(
                seat,
                SeatSelectionCursor {
                    anchor: Some(key.clone()),
                    range_head: Some(key.clone()),
                },
            );
        } else {
            if op != SelectionOp::Toggle {
                self.cell_region = None;
            }
            let topology = CellSelection {
                keys: std::slice::from_ref(key),
                eligibility: |_: &CellKey| ItemEligibility::all(),
            };
            self.selected_cells
                .select(seat, key, op, &topology, &mut self.cell_selection_delta);
        }
        self.cell_selection_delta.clear();
        true
    }

    pub(crate) fn select_all_cells_for_seat(&mut self, seat: SeatId, focused: &CellKey) -> bool {
        if self.selected_cells.mode() != SelectionMode::Multiple {
            return false;
        }
        seed_anchor(&mut self.selected_cells, seat, focused);
        self.select_region(
            0..self.projected_rows.len(),
            0..self.column_view().solved.cols.len(),
        );
        true
    }

    pub fn clear_selection(&mut self) {
        self.cell_region = None;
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
        if let Some(CellRegion {
            axes: Axes::Keys { rows, columns },
            excluded,
        }) = &mut self.cell_region
        {
            rows.retain(|key| self.raw.get(key).is_some());
            columns.retain(|key| self.columns.get(key).is_some());
            excluded.retain(|key| rows.contains(&key.row) && columns.contains(&key.column));
        }
        self.disabled_rows.retain(|key| self.raw.get(key).is_some());
        self.disabled_cells.retain(|key| {
            self.raw.get(&key.row).is_some() && self.columns.get(&key.column).is_some()
        });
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

#[cfg(test)]
#[test]
fn selecting_a_region_does_not_allocate_cell_vectors_or_deltas() {
    use crate::{ColumnDef, Row};
    let mut table = Table::new(
        (0..1000)
            .map(|i| ColumnDef::new(i.to_string(), 40.0))
            .collect(),
    )
    .unwrap();
    table
        .set_rows((0..100).map(|i| Row::new(i.to_string())).collect())
        .unwrap();
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let first = table.cell_key("0", "0").unwrap();
    assert!(table.select_all_cells_for_seat(SeatId::PRIMARY, &first));
    assert!(table.select_cell("99", "999", true, false));
    assert_eq!(table.selected_cells.len(), 0);
    assert_eq!(table.cell_selection_keys.capacity(), 0);
    assert_eq!(table.cell_selection_delta.added.capacity(), 0);
    assert_eq!(table.cell_selection_delta.removed.capacity(), 0);
    assert_eq!(table.cell_region.unwrap().excluded.capacity(), 0);
}

#[cfg(test)]
#[test]
fn projected_selection_keeps_its_keys_across_rebinding_and_sparse_edits() {
    use crate::{ColumnDef, Row};
    let mut table = Table::new(["a", "b"].map(|key| ColumnDef::new(key, 40.0)).into()).unwrap();
    table.set_rows(["one", "two"].map(Row::new).into()).unwrap();
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let key = table.cell_key("one", "a").unwrap();
    assert!(table.select_all_cells_for_seat(SeatId::PRIMARY, &key));
    assert!(table.select_cell("two", "a", false, true));
    assert!(table.set_column_visible("b", false));
    table
        .set_rows(["two", "three", "one"].map(Row::new).into())
        .unwrap();
    assert!(table.select_cell("three", "a", false, true));
    let expected = HashSet::from([("one", "a"), ("one", "b"), ("two", "b"), ("three", "a")]);
    assert_eq!(table.selected_cells().count(), expected.len());
    assert_eq!(table.selected_cells().collect::<HashSet<_>>(), expected);
    table
        .set_rows(["one", "three"].map(Row::new).into())
        .unwrap();
    table
        .set_rows(["one", "two", "three"].map(Row::new).into())
        .unwrap();
    assert!(!table.cell_selected("two", "b"));
    let mut iter = table.selected_cells();
    assert!(iter.next().is_some());
    assert_eq!(iter.count(), 2);
}
