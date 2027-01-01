//! Cell selection is a union of independent axes. Only iteration visits cell pairs.
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{Arc, OnceLock},
};

use fret_core::SeatId;

use crate::{CellKey, ColumnBindings, RawRows, RowKey, Table, rows::data_keys};

type Axis = Arc<HashSet<RowKey>>;
type Panes = [Range<usize>; 3];

#[derive(Debug, PartialEq, Eq)]
enum Axes {
    Projected { rows: Range<usize>, columns: Panes },
    Keys { rows: Axis, columns: Axis },
}

#[derive(Debug)]
struct CellRegion {
    axes: Axes,
    denied_rows: HashSet<RowKey>,
    excluded: HashSet<CellKey>,
}

impl CellRegion {
    fn new(axes: Axes) -> Self {
        Self {
            axes,
            denied_rows: HashSet::new(),
            excluded: HashSet::new(),
        }
    }

    fn covers(&self, table: &Table, key: &CellKey) -> bool {
        !self.denied_rows.contains(&key.row)
            && match &self.axes {
                Axes::Projected { rows, columns } => {
                    table
                        .data_index(&key.row)
                        .is_some_and(|i| rows.contains(&i))
                        && table
                            .column_view()
                            .rank(&key.column)
                            .is_some_and(|i| columns.iter().any(|c| c.contains(&i)))
                }
                Axes::Keys { rows, columns } => {
                    rows.contains(&key.row) && columns.contains(&key.column)
                }
            }
    }

    fn contains(&self, table: &Table, key: &CellKey) -> bool {
        !self.excluded.contains(key) && self.covers(table, key)
    }

    fn pairs<'a>(&'a self, table: &'a Table) -> impl Iterator<Item = (&'a RowKey, &'a RowKey)> {
        let (rows, columns, frozen) = match &self.axes {
            Axes::Projected { rows, columns } => (rows.clone(), columns.as_slice(), None),
            Axes::Keys { rows, columns } => (0..0, [].as_slice(), Some((rows, columns))),
        };
        let view = table.column_view();
        let allowed =
            |row: &&RowKey| !table.disabled_rows.contains(*row) && !self.denied_rows.contains(*row);
        let projected = data_keys(&table.projected_rows[rows])
            .filter(allowed)
            .flat_map(move |row| {
                columns
                    .iter()
                    .cloned()
                    .flat_map(move |span| view.keys(span))
                    .map(move |column| (row, column))
            });
        let retained = frozen.into_iter().flat_map(move |(rows, columns)| {
            rows.iter()
                .filter(allowed)
                .flat_map(move |row| columns.iter().map(move |column| (row, column)))
        });
        projected.chain(retained)
    }
}

#[derive(Debug, Default)]
pub(crate) struct CellRegions {
    // Batch recent commits before folding compatible rectangles together.
    // Arbitrarily fragmented selections require space for their actual runs.
    committed: Vec<CellRegion>,
    bands: Vec<CellRegion>,
    previews: HashMap<SeatId, CellRegion>,
    // Counts eligible rows times covered columns, before sparse cell exclusions.
    area: OnceLock<u128>,
    frozen: OnceLock<FrozenIndex>,
}

impl CellRegions {
    fn iter(&self) -> impl Iterator<Item = &CellRegion> + Clone {
        self.bands
            .iter()
            .chain(&self.committed)
            .chain(self.previews.values())
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut CellRegion> {
        self.bands
            .iter_mut()
            .chain(&mut self.committed)
            .chain(self.previews.values_mut())
    }

    pub fn invalidate_area(&mut self) {
        self.area.take();
        self.frozen.take();
    }

    #[cfg(test)]
    pub fn assert_no_exclusion_storage(&self) {
        assert_eq!(self.committed.len(), 1);
        let region = &self.committed[0];
        assert_eq!(region.excluded.capacity(), 0);
        assert_eq!(region.denied_rows.capacity(), 0);
    }

    pub fn clear(&mut self) {
        self.invalidate_area();
        self.bands.clear();
        self.committed.clear();
        self.previews.clear();
    }

    pub fn replace(&mut self, rows: Range<usize>, columns: Range<usize>) {
        self.clear();
        self.committed.push(CellRegion::new(Axes::Projected {
            rows,
            columns: [columns, 0..0, 0..0],
        }));
    }

    pub fn preview<'a>(
        &mut self,
        seat: SeatId,
        rows: Range<usize>,
        columns: Panes,
        denied_rows: impl Iterator<Item = &'a RowKey>,
        denied_cells: impl Iterator<Item = &'a CellKey>,
    ) {
        if rows.is_empty() || columns.iter().all(Range::is_empty) {
            self.cancel(seat);
            return;
        }
        self.area.take();
        let axes = Axes::Projected { rows, columns };
        let region = match self.previews.entry(seat) {
            std::collections::hash_map::Entry::Vacant(slot) => slot.insert(CellRegion::new(axes)),
            std::collections::hash_map::Entry::Occupied(slot) => {
                let region = slot.into_mut();
                if matches!(region.axes, Axes::Keys { .. }) {
                    self.frozen.take();
                }
                region.axes = axes;
                region.denied_rows.clear();
                region.excluded.clear();
                region
            }
        };
        region.denied_rows.extend(denied_rows.cloned());
        region.excluded.extend(denied_cells.cloned());
    }

    pub fn cancel(&mut self, seat: SeatId) {
        if let Some(previous) = self.previews.remove(&seat) {
            self.area.take();
            if matches!(previous.axes, Axes::Keys { .. }) {
                self.frozen.take();
            }
        }
    }

    pub fn exclude(&mut self, key: &CellKey, row: usize, column: usize) {
        for region in self.iter_mut() {
            let covered = match &region.axes {
                Axes::Projected { rows, columns } => {
                    rows.contains(&row) && columns.iter().any(|span| span.contains(&column))
                }
                Axes::Keys { rows, columns } => {
                    rows.contains(&key.row) && columns.contains(&key.column)
                }
            };
            if covered {
                region.excluded.insert(key.clone());
            }
        }
    }

    // Keep holes attached to their original axes. Cutting bands at each hole
    // would duplicate an entire column axis per row on the next freeze.
    fn compact_committed(&mut self) {
        for region in self.committed.drain(..) {
            if let Some(same) = self
                .bands
                .iter_mut()
                .find(|old| old.axes == region.axes && old.denied_rows == region.denied_rows)
            {
                same.excluded.retain(|key| region.excluded.contains(key));
                continue;
            }
            if self.bands.iter().any(|old| old.subsumes(&region)) {
                continue;
            }
            self.bands.retain(|old| !region.subsumes(old));
            self.bands.push(region);
        }
    }

    pub fn retain(&mut self, raw: &RawRows, schema: &ColumnBindings) {
        self.invalidate_area();
        // Restrict each shared axis once, including when a preview shares it.
        let mut row_axes = HashMap::new();
        let mut column_axes = HashMap::new();
        let mut live = |region: &mut CellRegion| {
            let Axes::Keys { rows, columns } = &mut region.axes else {
                unreachable!("freeze before rebinding")
            };
            retain_axis(rows, &mut row_axes, |key| raw.get(key).is_some());
            retain_axis(columns, &mut column_axes, |key| schema.get(key).is_some());
            region.denied_rows.retain(|key| rows.contains(key));
            region
                .excluded
                .retain(|key| rows.contains(&key.row) && columns.contains(&key.column));
            !rows.is_empty() && !columns.is_empty()
        };
        self.bands.retain_mut(&mut live);
        self.committed.retain_mut(&mut live);
        self.previews.retain(|_, region| live(region));
    }
}

fn retain_axis(
    axis: &mut Axis,
    seen: &mut HashMap<*const HashSet<RowKey>, Axis>,
    keep: impl Fn(&RowKey) -> bool,
) {
    let id = Arc::as_ptr(axis);
    if let Some(retained) = seen.get(&id) {
        *axis = retained.clone();
        return;
    }
    if !axis.iter().all(&keep) {
        Arc::make_mut(axis).retain(keep);
    }
    seen.insert(id, axis.clone());
}

impl CellRegion {
    fn subsumes(&self, other: &Self) -> bool {
        if !self.excluded.is_empty() || !self.denied_rows.is_empty() {
            return false;
        }
        match (&self.axes, &other.axes) {
            (
                Axes::Projected { rows, columns },
                Axes::Projected {
                    rows: r,
                    columns: c,
                },
            ) => {
                rows.start <= r.start
                    && rows.end >= r.end
                    && c.iter().all(|span| {
                        span.is_empty()
                            || columns
                                .iter()
                                .any(|s| s.start <= span.start && s.end >= span.end)
                    })
            }
            (
                Axes::Keys { rows, columns },
                Axes::Keys {
                    rows: r,
                    columns: c,
                },
            ) => r.is_subset(rows) && c.is_subset(columns),
            _ => false,
        }
    }
}

// Intern by projected range before collecting keys, and by key equality for
// axes already frozen in earlier projections.
fn freeze_axis<'a, K: Eq + std::hash::Hash>(
    ranges: &mut HashMap<K, Axis>,
    known: &mut Vec<Axis>,
    range: K,
    keys: impl Iterator<Item = &'a RowKey>,
) -> Axis {
    ranges
        .entry(range)
        .or_insert_with(|| {
            let keys: HashSet<_> = keys.cloned().collect();
            if let Some(axis) = known.iter().find(|axis| axis.as_ref() == &keys) {
                return axis.clone();
            }
            let axis = Arc::new(keys);
            known.push(axis.clone());
            axis
        })
        .clone()
}

impl Table {
    pub(crate) fn finish_cell_marquee(&mut self, seat: SeatId) {
        let Some(mut region) = self.cell_regions.previews.remove(&seat) else {
            return;
        };
        let committed = &mut self.cell_regions.committed;
        committed.retain(|previous| {
            if previous.denied_rows != region.denied_rows || previous.excluded != region.excluded {
                return true;
            }
            if let (
                Axes::Projected {
                    rows: a,
                    columns: ac,
                },
                Axes::Projected {
                    rows: b,
                    columns: bc,
                },
            ) = (&previous.axes, &mut region.axes)
                && ac == bc
                && a.start <= b.end
                && b.start <= a.end
            {
                *b = a.start.min(b.start)..a.end.max(b.end);
                return false;
            }
            previous.axes != region.axes
        });
        committed.push(region);
        if committed.len() > 16 {
            self.cell_regions.compact_committed();
        }
    }

    pub(crate) fn freeze_cell_region(&mut self) {
        self.cell_regions.invalidate_area();
        if !self
            .cell_regions
            .iter()
            .any(|r| matches!(r.axes, Axes::Projected { .. }))
        {
            return;
        }
        let view = self.columns.view(self.engine.solved_columns());
        let (mut row_ranges, mut column_ranges) = (HashMap::new(), HashMap::new());
        let (mut row_axes, mut column_axes) = (Vec::new(), Vec::new());
        for region in self.cell_regions.iter() {
            if let Axes::Keys { rows, columns } = &region.axes {
                row_axes.push(rows.clone());
                column_axes.push(columns.clone());
            }
        }
        for region in self.cell_regions.iter_mut() {
            if let Axes::Projected { rows, columns } = &region.axes {
                region.axes = Axes::Keys {
                    rows: freeze_axis(
                        &mut row_ranges,
                        &mut row_axes,
                        rows.clone(),
                        data_keys(&self.projected_rows[rows.clone()]),
                    ),
                    columns: freeze_axis(
                        &mut column_ranges,
                        &mut column_axes,
                        columns.clone(),
                        columns.iter().cloned().flat_map(|span| view.keys(span)),
                    ),
                };
            }
        }
        self.cell_regions.compact_committed();
    }

    pub(crate) fn cell_eligible(&self, key: &CellKey) -> bool {
        !self.disabled_rows.contains(&key.row)
            && !self.disabled_cells.contains(key)
            && !self.mounted_disabled_cells.contains(key)
    }

    /// Tests membership using a structured key from a cell binding.
    pub fn is_cell_selected(&self, key: &CellKey) -> bool {
        self.cell_eligible(key)
            && (self.selected_cells.contains(key)
                || self.cell_regions.iter().any(|r| r.contains(self, key)))
    }

    /// Yields each selected pair once, including retained hidden keys and active previews.
    pub fn selected_cells(&self) -> impl Iterator<Item = (&str, &str)> {
        let regions = self
            .cell_regions
            .iter()
            .enumerate()
            .flat_map(move |(index, region)| {
                region.pairs(self).filter(move |&(row, column)| {
                    if index == 0
                        && self.disabled_cells.is_empty()
                        && self.mounted_disabled_cells.is_empty()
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
                        && !self.mounted_disabled_cells.contains(&key)
                        && !region.excluded.contains(&key)
                        && !self.selected_cells.contains(&key)
                        && !self
                            .cell_regions
                            .iter()
                            .take(index)
                            .any(|r| r.contains(self, &key))
                })
            });
        let pairs = self
            .selected_cells
            .iter()
            .filter(|key| self.cell_eligible(key))
            .map(|key| (&key.row, &key.column))
            .chain(regions)
            .map(|(row, column)| (row.as_str(), column.as_str()));
        SelectedCells {
            table: self,
            pairs,
            yielded: 0,
        }
    }
}

// Counting a virtual selection must not drive the Cartesian iterator.
struct SelectedCells<'a, I> {
    table: &'a Table,
    pairs: I,
    yielded: u128,
}

impl<'a, I: Iterator<Item = (&'a str, &'a str)>> Iterator for SelectedCells<'a, I> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let pair = self.pairs.next()?;
        self.yielded += 1;
        Some(pair)
    }

    fn count(self) -> usize {
        public_count(self.table.selection_size() - self.yielded)
    }
}

impl Table {
    /// Counts the union of explicit cells, committed regions and previews without
    /// visiting the cell pairs. Disabled rows and cells contribute nothing.
    /// Counts larger than the platform can represent saturate at [`usize::MAX`].
    pub fn selected_cell_count(&self) -> usize {
        public_count(self.selection_size())
    }

    fn selection_size(&self) -> u128 {
        let regions = &self.cell_regions;
        let mut iter = regions.iter();
        let Some(first) = iter.next() else {
            return self
                .selected_cells
                .iter()
                .filter(|key| self.cell_eligible(key))
                .count() as u128;
        };
        let mut total = *regions.area.get_or_init(|| {
            if let Axes::Keys { rows, columns } = &first.axes
                && iter.next().is_none()
            {
                let disabled = rows.intersection(&self.disabled_rows).count();
                let denied = first.denied_rows.difference(&self.disabled_rows).count();
                return area(rows.len() - disabled - denied, columns.len());
            }
            let frozen = regions
                .iter()
                .any(|r| matches!(r.axes, Axes::Keys { .. }))
                .then(|| regions.frozen.get_or_init(|| FrozenIndex::new(self)));
            frozen.map_or(0, |index| index.area) + self.projected_area(frozen)
        });
        // Area already excludes whole rows. Charge each sparse hole just once,
        // and only when no other contribution fills it.
        for key in self.disabled_cells.union(&self.mounted_disabled_cells) {
            if !self.disabled_rows.contains(&key.row) && regions.iter().any(|r| r.covers(self, key))
            {
                total -= 1;
            }
        }
        for (index, region) in regions.iter().enumerate() {
            for key in &region.excluded {
                if self.cell_eligible(key)
                    && region.covers(self, key)
                    && !regions
                        .iter()
                        .take(index)
                        .any(|r| r.excluded.contains(key) && r.covers(self, key))
                    && !regions.iter().any(|r| r.contains(self, key))
                {
                    total -= 1;
                }
            }
        }
        total
            + self
                .selected_cells
                .iter()
                .filter(|key| {
                    self.cell_eligible(key) && !regions.iter().any(|r| r.contains(self, key))
                })
                .count() as u128
    }

    // Within each band only the projected width outside frozen coverage is new.
    // Sparse row vetoes are corrections to that same uncovered width.
    fn projected_area(&self, frozen: Option<&FrozenIndex>) -> u128 {
        let projected = self.cell_regions.iter().filter_map(|r| {
            let Axes::Projected { rows, columns } = &r.axes else {
                return None;
            };
            Some((rows, columns, &r.denied_rows))
        });
        let contribution = |band: Range<usize>, key: Option<&RowKey>| {
            let rank = band.start;
            let spans = projected
                .clone()
                .filter(move |(rows, _, denied)| {
                    rows.contains(&rank) && key.is_none_or(|k| !denied.contains(k))
                })
                .flat_map(|(_, columns, _)| columns.iter());
            let height = band.len() - rank_count(&self.group_ranks, &band);
            let gross = area(height, union_width(spans.clone(), None));
            gross - frozen.map_or(0, |index| index.overlap(&band, spans))
        };
        let edges = projected
            .clone()
            .flat_map(|(rows, _, _)| [rows.start, rows.end]);
        let Some(mut start) = edges.clone().min() else {
            return 0;
        };
        let mut total = 0;
        while let Some(end) = edges.clone().filter(|&i| i > start).min() {
            total += contribution(start..end, None);
            start = end;
        }
        for key in &self.disabled_rows {
            if let Some(rank) = self.data_index(key) {
                total -= contribution(rank..rank + 1, None);
            }
        }
        for (index, (_, _, denied)) in projected.clone().enumerate() {
            for key in denied {
                if !self.disabled_rows.contains(key)
                    && !projected
                        .clone()
                        .take(index)
                        .any(|(_, _, earlier)| earlier.contains(key))
                    && let Some(rank) = self.data_index(key)
                {
                    total -= contribution(rank..rank + 1, None)
                        - contribution(rank..rank + 1, Some(key));
                }
            }
        }
        total
    }
}

// Multiply before narrowing, including on wasm32. Sparse corrections and an
// iterator's consumed prefix must be applied before saturating the public count.
fn area(height: usize, width: usize) -> u128 {
    height as u128 * width as u128
}

fn public_count(count: u128) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

fn rank_count(ranks: &[usize], span: &Range<usize>) -> usize {
    ranks.partition_point(|&i| i < span.end) - ranks.partition_point(|&i| i < span.start)
}

// Partition each axis independently by the frozen rectangles containing a key.
// Each visible rank is stored once. Hidden keys contribute to the retained area
// but cannot intersect a new projected marquee.
#[derive(Debug, Default)]
struct Ranks {
    total: usize,
    visible: Vec<usize>,
}

type Groups = HashMap<Vec<usize>, Ranks>;

#[derive(Debug)]
struct FrozenIndex {
    rows: Groups,
    columns: Groups,
    area: u128,
}

impl FrozenIndex {
    fn new(table: &Table) -> Self {
        let frozen = table.cell_regions.iter().filter_map(|region| {
            let Axes::Keys { rows, columns } = &region.axes else {
                return None;
            };
            Some((rows, columns, &region.denied_rows))
        });
        let rows = group_ranks(
            table
                .raw
                .iter()
                .map(|row| &row.key)
                .filter(|key| !table.disabled_rows.contains(*key)),
            |key| table.data_index(key),
            frozen.clone().map(|(rows, _, denied)| (rows, Some(denied))),
        );
        let columns = group_ranks(
            table.columns().iter().map(|column| &column.key),
            |key| table.column_view().rank(key),
            frozen.map(|(_, columns, _)| (columns, None)),
        );
        let mut index = Self {
            rows,
            columns,
            area: 0,
        };
        index.area = index.coverage(|rows| rows.total, |columns| columns.total);
        index
    }

    fn coverage(&self, height: impl Fn(&Ranks) -> usize, width: impl Fn(&Ranks) -> usize) -> u128 {
        let mut total = 0;
        for (members, rows) in &self.rows {
            let count = height(rows);
            if count == 0 {
                continue;
            }
            for (other, columns) in &self.columns {
                if members.iter().any(|i| other.binary_search(i).is_ok()) {
                    total += area(count, width(columns));
                }
            }
        }
        total
    }

    fn overlap<'a>(
        &self,
        band: &Range<usize>,
        spans: impl Iterator<Item = &'a Range<usize>> + Clone,
    ) -> u128 {
        self.coverage(
            |rows| rank_count(&rows.visible, band),
            |columns| union_width(spans.clone(), Some(&columns.visible)),
        )
    }
}

fn group_ranks<'a>(
    keys: impl Iterator<Item = &'a RowKey>,
    rank: impl Fn(&RowKey) -> Option<usize>,
    axes: impl Iterator<Item = (&'a Axis, Option<&'a HashSet<RowKey>>)> + Clone,
) -> Groups {
    let mut groups = Groups::new();
    let mut members = Vec::new();
    for key in keys {
        members.clear();
        for (i, (axis, denied)) in axes.clone().enumerate() {
            if axis.contains(key) && denied.is_none_or(|set| !set.contains(key)) {
                members.push(i);
            }
        }
        if members.is_empty() {
            continue;
        }
        let group = match groups.get_mut(&members) {
            Some(group) => group,
            None => groups.entry(members.clone()).or_default(),
        };
        group.total += 1;
        group.visible.extend(rank(key));
    }
    for group in groups.values_mut() {
        group.visible.sort_unstable();
    }
    groups
}

// Advance from one interval endpoint to the next with no per-frame scratch.
fn union_width<'a>(
    spans: impl Iterator<Item = &'a Range<usize>> + Clone,
    ranks: Option<&[usize]>,
) -> usize {
    let mut cursor = 0;
    let mut width = 0;
    while let Some(span) = spans
        .clone()
        .filter(|s| s.end > cursor && !s.is_empty())
        .min_by_key(|s| s.start)
    {
        let segment = cursor.max(span.start)..span.end;
        width += ranks.map_or_else(|| segment.len(), |r| rank_count(r, &segment));
        cursor = span.end;
    }
    width
}

#[test]
fn area_exceeds_wasm32_before_sparse_corrections() {
    let full = area(65_536, 65_536);
    assert_eq!(full, 1_u128 << 32);
    assert_eq!(public_count(full - 1), u32::MAX as usize);
    assert_eq!(public_count(usize::MAX as u128 + 1), usize::MAX);
}

// Capture the old presentation only when an endpoint is actually being removed.
pub(crate) struct CellOrder {
    rows: HashMap<RowKey, usize>,
    columns: HashMap<RowKey, usize>,
}

impl Table {
    pub(crate) fn cell_order_before_removal(
        &self,
        removed: impl Fn(&CellKey) -> bool,
    ) -> Option<CellOrder> {
        self.selected_cells
            .cursors()
            .flat_map(|cursor| cursor.anchor().into_iter().chain(cursor.range_head()))
            .any(removed)
            .then(|| {
                let view = self.column_view();
                CellOrder {
                    rows: data_keys(&self.projected_rows)
                        .cloned()
                        .enumerate()
                        .map(|(i, key)| (key, i))
                        .collect(),
                    columns: view
                        .keys(0..view.solved.cols.len())
                        .cloned()
                        .enumerate()
                        .map(|(i, key)| (key, i))
                        .collect(),
                }
            })
    }
}

impl CellOrder {
    pub(crate) fn nearest(&self, table: &Table, deleted: &CellKey) -> Option<CellKey> {
        let position = |key: &CellKey| {
            let row = *self.rows.get(&key.row)? as u128;
            Some(row * self.columns.len() as u128 + *self.columns.get(&key.column)? as u128)
        };
        let origin = position(deleted).unwrap_or_default();
        let mut best = None;
        let mut consider = |key: &CellKey| {
            if let Some(rank) = position(key) {
                let distance = (rank.abs_diff(origin), rank < origin);
                if best.as_ref().is_none_or(|(d, _)| distance < *d) {
                    best = Some((distance, key.clone()));
                }
            }
        };
        let view = table.column_view();
        for key in table.selected_cells.iter() {
            if table.cell_eligible(key)
                && table.data_index(&key.row).is_some()
                && view.rank(&key.column).is_some()
            {
                consider(key);
            }
        }
        for region in table.cell_regions.iter() {
            let Axes::Keys { rows, columns } = &region.axes else {
                unreachable!("freeze before rebinding")
            };
            let mut visible: Vec<_> = columns
                .iter()
                .filter_map(|key| {
                    view.rank(key)?;
                    Some((*self.columns.get(key)?, key))
                })
                .collect();
            if visible.is_empty() {
                continue;
            }
            visible.sort_unstable_by_key(|&(rank, _)| rank);
            for row in rows.iter() {
                let Some(&rank) = self.rows.get(row) else {
                    continue;
                };
                if table.disabled_rows.contains(row)
                    || region.denied_rows.contains(row)
                    || table.data_index(row).is_none()
                {
                    continue;
                }
                // Only the nearest column on either side can win. Further probes
                // are charged to individual holes, never to the rectangle area.
                let start = rank as u128 * self.columns.len() as u128;
                let split = visible.partition_point(|&(i, _)| start + (i as u128) < origin);
                let mut eligible = |&(_, column): &(usize, &RowKey)| {
                    let key = CellKey {
                        row: row.clone(),
                        column: column.clone(),
                    };
                    if region.excluded.contains(&key) || !table.cell_eligible(&key) {
                        return false;
                    }
                    consider(&key);
                    true
                };
                visible[split..].iter().any(&mut eligible);
                visible[..split].iter().rev().any(eligible);
            }
        }
        best.map(|(_, key)| key)
    }
}
