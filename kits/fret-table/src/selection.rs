use std::{collections::HashSet, ops::Range};

use fret_core::{
    SeatId,
    behaviors::{CollectionTopology, ItemEligibility, SeatSelectionCursor, SelectionCore},
};

use crate::{
    CellKey, RowKey, SelectionMode, SelectionOp, Table,
    cell_regions::CellOrder,
    rows::{data_keys, row_topology},
};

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
        (self.0.selected_rows.contains(key)
            && (!self.is_all_except() || self.0.row_selectable(key)))
            || self.0.is_row_selected(key)
    }

    /// Iterates explicit keys or the live projection for lazy selection.
    pub fn iter(self) -> impl Iterator<Item = &'a RowKey> {
        let marquee_extra = (!self.is_all_except() && !self.0.row_marquee.is_empty())
            .then_some(self.0)
            .into_iter()
            .flat_map(Table::marquee_only_row_keys);
        self.0
            .selected_rows
            .iter()
            .chain(
                self.is_all_except()
                    .then_some(self.0)
                    .into_iter()
                    .flat_map(Table::selected_row_keys),
            )
            .chain(marquee_extra)
    }

    /// Counts retained explicit keys or selected rows in the current lazy projection.
    pub fn len(self) -> usize {
        if self.is_all_except() || !self.0.row_marquee.is_empty() {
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
    /// Sets row and cell cardinality independently, clearing each model whose mode changes.
    pub fn set_selection_mode(&mut self, rows: SelectionMode, cells: SelectionMode) {
        if self.selected_rows.mode() != rows {
            self.row_marquee.clear();
            self.row_count_cache.take();
            self.selected_rows = SelectionCore::new(rows);
        }
        if self.selected_cells.mode() != cells {
            self.cell_regions.clear();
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

    pub(crate) fn invalidate_row_eligibility(&mut self) {
        self.row_count_cache.take();
        self.cell_regions.invalidate_area();
    }

    fn row_selectable(&self, key: &str) -> bool {
        !self.disabled_rows.contains(key) && self.data_index(key).is_some()
    }

    /// Tests whether a selectable data row in the prepared projection is selected.
    pub fn is_row_selected(&self, key: &str) -> bool {
        let Some(rank) = self.data_index(key) else {
            return false;
        };
        !self.disabled_rows.contains(key)
            && (self.selected_rows.contains(key) || self.row_marquee.contains(rank, key))
    }

    /// Whether newly projected selectable rows default to selected.
    pub fn is_all_rows_selected_except(&self) -> bool {
        self.selected_rows.is_all_except()
    }

    fn selected_row_keys(&self) -> impl Iterator<Item = &RowKey> {
        self.projected_rows
            .iter()
            .enumerate()
            .filter_map(|(rank, row)| {
                let crate::TableRowKey::Data(key) = &row.key else {
                    return None;
                };
                (!self.disabled_rows.contains(key)
                    && (self.selected_rows.contains(key) || self.row_marquee.contains(rank, key)))
                .then_some(key)
            })
    }

    fn marquee_only_row_keys(&self) -> impl Iterator<Item = &RowKey> {
        self.projected_rows
            .iter()
            .enumerate()
            .filter_map(|(rank, row)| {
                let crate::TableRowKey::Data(key) = &row.key else {
                    return None;
                };
                (!self.disabled_rows.contains(key)
                    && !self.selected_rows.contains(key)
                    && self.row_marquee.contains(rank, key))
                .then_some(key)
            })
    }

    /// Yields selected data keys in prepared presentation order, including offscreen rows.
    pub fn selected_rows(&self) -> impl Iterator<Item = &str> {
        self.selected_row_keys().map(RowKey::as_str)
    }

    /// Counts selected data rows without enumerating a flat lazy selection.
    pub fn selected_row_count(&self) -> usize {
        *self
            .row_count_cache
            .get_or_init(|| self.count_selectable_rows())
    }

    fn count_selectable_rows(&self) -> usize {
        if let Some(exceptions) = self.selected_rows.exceptions() {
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
                .filter(|key| {
                    self.data_index(key).is_some_and(|rank| {
                        !self.disabled_rows.contains(*key) && !self.row_marquee.contains(rank, key)
                    })
                })
                .count();
            return projected - disabled - excluded;
        }
        if self.row_marquee.is_empty() {
            return self
                .selected_rows
                .iter()
                .filter(|key| self.row_selectable(key))
                .count();
        }
        if self.projected_data_count == self.projected_rows.len()
            && let Some((range, denied)) = self.row_marquee.single_projected()
        {
            let end = range.end.min(self.projected_rows.len());
            let start = range.start.min(end);
            let span = start..end;
            let mut count = span.len();
            for key in &self.disabled_rows {
                if self
                    .data_index(key)
                    .is_some_and(|rank| span.contains(&rank))
                {
                    count -= 1;
                }
            }
            for key in denied {
                if !self.disabled_rows.contains(key)
                    && self
                        .data_index(key)
                        .is_some_and(|rank| span.contains(&rank))
                {
                    count -= 1;
                }
            }
            for key in self.selected_rows.iter() {
                if let Some(rank) = self.data_index(key)
                    && !self.disabled_rows.contains(key)
                    && (!span.contains(&rank) || denied.contains(key))
                {
                    count += 1;
                }
            }
            return count;
        }
        self.selected_row_keys().count()
    }

    /// The stable cell from which this seat extends a range.
    pub fn cell_selection_anchor(&self, seat: SeatId) -> Option<&CellKey> {
        self.selected_cells.cursor(seat)?.anchor()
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
        self.row_marquee.clear();
        self.row_count_cache.take();
        self.selected_rows.select_all_except();
        if self
            .selected_rows
            .cursor(seat)
            .and_then(|cursor| cursor.anchor())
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
        if op == SelectionOp::Toggle
            && self.selected_rows.mode() == SelectionMode::Multiple
            && !self.row_marquee.is_empty()
        {
            let key = key.clone();
            if let Some(rank) = self.data_index(&key)
                && self.row_marquee.contains(rank, &key)
            {
                self.row_count_cache.take();
                self.selected_rows
                    .remove(&key, &mut self.row_selection_delta);
                self.row_marquee.exclude(&key, rank);
                self.selected_rows
                    .set_cursor(seat, SeatSelectionCursor::new(Some(key.clone()), Some(key)));
                self.row_selection_delta.clear();
                return true;
            }
        }
        if op == SelectionOp::Replace {
            self.row_marquee.clear();
        }
        let key = self.raw.get(row).map(|row| &row.key).unwrap();
        let topology = row_topology(
            &self.projected_rows,
            &self.raw,
            self.engine.prepared(),
            |key| eligible(&self.disabled_rows, key),
        );
        self.row_count_cache.take();
        self.selected_rows
            .select(seat, key, op, &topology, &mut self.row_selection_delta);
        self.row_selection_delta.clear();
        true
    }

    /// Replaces the application's cell selection restrictions. Unknown keys are ignored.
    /// Disabled cells are masked from existing selections until re-enabled. Mounted
    /// rows and cells can independently restrict selection through their semantics.
    pub fn set_disabled_cells(&mut self, cells: impl IntoIterator<Item = CellKey>) {
        self.disabled_cells.clear();
        self.disabled_cells.extend(cells.into_iter().filter(|key| {
            self.raw.get(&key.row).is_some() && self.columns.get(&key.column).is_some()
        }));
    }

    /// Tests selection by stable source keys, including cells outside the current window.
    pub fn cell_selected(&self, row: &str, column: &str) -> bool {
        self.cell_key(row, column)
            .is_some_and(|key| self.is_cell_selected(&key))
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
        self.cell_regions.replace(rows, columns);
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
        if !eligible(key) || !self.cell_eligible(key) {
            return false;
        }
        if op == SelectionOp::Extend
            && self.selected_cells.mode() == SelectionMode::Multiple
            && let Some(anchor) = self
                .selected_cells
                .cursor(seat)
                .and_then(|c| c.anchor().cloned())
            && let Some(first_row) = self.data_index(&anchor.row)
            && let Some(first_column) = columns.rank(&anchor.column)
        {
            self.select_region(
                first_row.min(row_index)..first_row.max(row_index) + 1,
                first_column.min(column_index)..first_column.max(column_index) + 1,
            );
            self.selected_cells.set_cursor(
                seat,
                SeatSelectionCursor::new(Some(anchor), Some(key.clone())),
            );
            return true;
        }
        if op == SelectionOp::Toggle
            && self.selected_cells.mode() == SelectionMode::Multiple
            && self.is_cell_selected(key)
        {
            self.selected_cells
                .remove(key, &mut self.cell_selection_delta);
            self.cell_regions.exclude(key, row_index, column_index);
            self.selected_cells.set_cursor(
                seat,
                SeatSelectionCursor::new(Some(key.clone()), Some(key.clone())),
            );
        } else {
            if op != SelectionOp::Toggle {
                self.cell_regions.clear();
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

    /// Clears row and cell selections, seat cursors, and pending previews.
    pub fn clear_selection(&mut self) {
        self.row_marquee.clear();
        self.cell_regions.clear();
        self.row_count_cache.take();
        self.selected_rows.clear(&mut self.row_selection_delta);
        self.selected_cells.clear(&mut self.cell_selection_delta);
        self.row_selection_delta.clear();
        self.cell_selection_delta.clear();
    }

    pub(crate) fn retain_selected_cells(&mut self, previous: Option<CellOrder>) {
        self.row_marquee.retain(&self.raw);
        self.cell_regions.retain(&self.raw, &self.columns);
        self.row_count_cache.take();
        self.disabled_rows.retain(|key| self.raw.get(key).is_some());
        let exists = |key: &CellKey| {
            self.raw.get(&key.row).is_some() && self.columns.get(&key.column).is_some()
        };
        self.disabled_cells.retain(exists);
        self.mounted_disabled_cells.retain(exists);
        // SelectionCore owns explicit keys only. Resolve missing endpoints against
        // the full union after pruning, including cells held solely by regions.
        let topology = CellSelection {
            keys: &[],
            eligibility: |key: &CellKey| {
                if exists(key) {
                    ItemEligibility::EXISTS
                } else {
                    ItemEligibility::empty()
                }
            },
        };
        let mut affected = Vec::new();
        self.selected_cells.retain_with_topology(
            &topology,
            &topology,
            &mut self.cell_selection_delta,
            |seat, _| {
                affected.push(seat);
                false
            },
        );
        for seat in affected {
            let (mut anchor, mut range_head) = self
                .selected_cells
                .cursor(seat)
                .unwrap()
                .clone()
                .into_parts();
            for endpoint in [&mut anchor, &mut range_head] {
                if let Some(key) = endpoint
                    && !exists(key)
                {
                    *endpoint = previous.as_ref().and_then(|order| order.nearest(self, key));
                }
            }
            self.selected_cells
                .set_cursor(seat, SeatSelectionCursor::new(anchor, range_head));
        }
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
            .is_none_or(|cursor| cursor.anchor().is_none())
    {
        selection.set_cursor(
            seat,
            SeatSelectionCursor::new(Some(key.clone()), Some(key.clone())),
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
    let (added, removed) = std::mem::take(&mut table.cell_selection_delta).into_parts();
    assert_eq!(added.capacity(), 0);
    assert_eq!(removed.capacity(), 0);
    table.cell_regions.assert_no_exclusion_storage();
    assert_eq!(table.selected_cell_count(), 100_000);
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
