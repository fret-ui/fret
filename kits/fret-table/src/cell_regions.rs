//! Cell selection is a union of independent axes. Only iteration visits cell pairs.
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use fret_core::SeatId;

use crate::{CellKey, ColumnBindings, RawRows, RowKey, Table, rows::data_keys};

type Panes = [Range<usize>; 3];

#[derive(Debug, PartialEq, Eq)]
enum Axes {
    Projected {
        rows: Range<usize>,
        columns: Panes,
    },
    Keys {
        rows: HashSet<RowKey>,
        columns: HashSet<RowKey>,
    },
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
    // Keep at most 16 recent commits before folding them into disjoint bands.
    // Arbitrarily fragmented selections require space for their actual runs.
    committed: Vec<CellRegion>,
    bands: Vec<CellRegion>,
    previews: HashMap<SeatId, CellRegion>,
    // Counts eligible rows times covered columns, before sparse cell exclusions.
    area: std::sync::OnceLock<usize>,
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
    }

    pub fn clear_committed(&mut self) {
        self.invalidate_area();
        self.bands.clear();
        self.committed.clear();
    }

    pub fn clear(&mut self) {
        self.clear_committed();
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
        self.invalidate_area();
        let axes = Axes::Projected { rows, columns };
        let region = match self.previews.entry(seat) {
            std::collections::hash_map::Entry::Vacant(slot) => slot.insert(CellRegion::new(axes)),
            std::collections::hash_map::Entry::Occupied(slot) => {
                let region = slot.into_mut();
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
        self.invalidate_area();
        self.previews.remove(&seat);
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

    // Identical frozen axes recur when the user repeats a drag across sorts.
    // Joining on one equal axis preserves gaps along the other. Keep sparse
    // vetoes local unless both selections have exactly the same footprint.
    fn fold_frozen(&mut self) {
        let mut input = std::mem::take(&mut self.bands);
        input.append(&mut self.committed);
        'next: for region in input {
            let Axes::Keys { rows, columns } = region.axes else {
                unreachable!()
            };
            if rows.is_empty() || columns.is_empty() {
                continue;
            }
            for previous in &mut self.bands {
                let Axes::Keys {
                    rows: other_rows,
                    columns: other_columns,
                } = &mut previous.axes
                else {
                    unreachable!()
                };
                if rows == *other_rows && columns == *other_columns {
                    previous
                        .excluded
                        .retain(|key| region.excluded.contains(key));
                    continue 'next;
                }
                if !previous.excluded.is_empty() || !region.excluded.is_empty() {
                    continue;
                }
                if rows == *other_rows {
                    other_columns.extend(columns);
                    continue 'next;
                }
                if columns == *other_columns {
                    other_rows.extend(rows);
                    continue 'next;
                }
            }
            self.bands.push(CellRegion {
                axes: Axes::Keys { rows, columns },
                ..region
            });
        }
        self.invalidate_area();
    }

    pub fn retain(&mut self, raw: &RawRows, schema: &ColumnBindings) {
        self.invalidate_area();
        let live = |region: &mut CellRegion| {
            let Axes::Keys { rows, columns } = &mut region.axes else {
                unreachable!("freeze before rebinding")
            };
            rows.retain(|key| raw.get(key).is_some());
            columns.retain(|key| schema.get(key).is_some());
            region
                .excluded
                .retain(|key| rows.contains(&key.row) && columns.contains(&key.column));
            !rows.is_empty() && !columns.is_empty()
        };
        self.bands.retain_mut(live);
        self.committed.retain_mut(live);
        self.previews.retain(|_, region| live(region));
    }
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
            self.compact_committed();
        }
    }

    // Normalize only at rectangle boundaries and sparse vetoes. A billion-cell
    // span with no holes still contributes just two row edges and one interval.
    fn compact_committed(&mut self) {
        self.cell_regions.invalidate_area();
        let mut input = std::mem::take(&mut self.cell_regions.bands);
        input.append(&mut self.cell_regions.committed);
        let mut edges = Vec::new();
        let mut projected = Vec::new();
        for region in input {
            let Axes::Projected { rows, columns } = region.axes else {
                self.cell_regions.bands.push(region);
                continue;
            };
            edges.extend([rows.start, rows.end]);
            let mut cuts = HashMap::<usize, Vec<usize>>::new();
            for key in &region.excluded {
                if let Some(row) = self.data_index(&key.row).filter(|i| rows.contains(i))
                    && let Some(col) = self.column_view().rank(&key.column)
                {
                    cuts.entry(row).or_default().push(col);
                }
            }
            for key in &region.denied_rows {
                if let Some(row) = self.data_index(key).filter(|i| rows.contains(i)) {
                    cuts.entry(row).or_default().clear();
                }
            }
            for (&rank, holes) in &mut cuts {
                edges.extend([rank, rank + 1]);
                holes.sort_unstable();
            }
            projected.push((rows, columns, cuts));
        }
        edges.sort_unstable();
        edges.dedup();
        let mut spans = Vec::new();
        for pair in edges.windows(2) {
            let rows = pair[0]..pair[1];
            for (range, columns, cuts) in &projected {
                if !range.contains(&rows.start) {
                    continue;
                }
                let holes = cuts.get(&rows.start);
                if holes.is_some_and(Vec::is_empty) {
                    continue;
                }
                for span in columns.iter().filter(|span| !span.is_empty()) {
                    let mut start = span.start;
                    for &hole in holes.into_iter().flatten().filter(|i| span.contains(i)) {
                        if start < hole {
                            spans.push(start..hole);
                        }
                        start = hole + 1;
                    }
                    if start < span.end {
                        spans.push(start..span.end);
                    }
                }
            }
            spans.sort_unstable_by_key(|span| span.start);
            spans.dedup_by(|next, prev| {
                if next.start > prev.end {
                    return false;
                }
                prev.end = prev.end.max(next.end);
                true
            });
            for chunk in spans.chunks(3) {
                let columns = std::array::from_fn(|i| chunk.get(i).cloned().unwrap_or_default());
                self.cell_regions
                    .bands
                    .push(CellRegion::new(Axes::Projected {
                        rows: rows.clone(),
                        columns,
                    }));
            }
            spans.clear();
        }
    }

    pub(crate) fn freeze_cell_region(&mut self) {
        let view = self.columns.view(self.engine.solved_columns());
        let mut changed = false;
        for region in self.cell_regions.iter_mut() {
            if let Axes::Projected { rows, columns } = &region.axes {
                changed = true;
                region.axes = Axes::Keys {
                    rows: data_keys(&self.projected_rows[rows.clone()])
                        .filter(|row| !region.denied_rows.contains(*row))
                        .cloned()
                        .collect(),
                    columns: columns
                        .iter()
                        .cloned()
                        .flat_map(|span| view.keys(span))
                        .cloned()
                        .collect(),
                };
                region.denied_rows.clear();
            }
        }
        if changed && self.cell_regions.bands.len() + self.cell_regions.committed.len() > 1 {
            self.cell_regions.fold_frozen();
        }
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

impl Table {
    /// Counts the union of explicit cells, committed regions and previews without
    /// visiting the cell pairs. Disabled rows and cells contribute nothing.
    pub fn selected_cell_count(&self) -> usize {
        let regions = &self.cell_regions;
        let mut iter = regions.iter();
        let Some(first) = iter.next() else {
            return self
                .selected_cells
                .iter()
                .filter(|key| self.cell_eligible(key))
                .count();
        };
        let mut total = *regions.area.get_or_init(|| match &first.axes {
            Axes::Keys { rows, columns } if iter.next().is_none() => {
                let disabled = rows.intersection(&self.disabled_rows).count();
                (rows.len() - disabled) * columns.len()
            }
            Axes::Projected { .. } if iter.all(|r| matches!(r.axes, Axes::Projected { .. })) => {
                self.projected_area()
            }
            _ => self.retained_area(),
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
                .count()
    }

    // Sweep the distinct row edges. Within each band the union of pane spans
    // has constant width, except at sparse disabled or seat-restricted rows.
    fn projected_area(&self) -> usize {
        let projected = self.cell_regions.iter().map(|r| {
            let Axes::Projected { rows, columns } = &r.axes else {
                unreachable!()
            };
            (rows, columns, &r.denied_rows)
        });
        let width = |rank, key: Option<&RowKey>| {
            union_width(
                projected
                    .clone()
                    .filter(move |(rows, _, denied)| {
                        rows.contains(&rank) && key.is_none_or(|k| !denied.contains(k))
                    })
                    .flat_map(|(_, columns, _)| columns.iter()),
            )
        };
        let edges = projected
            .clone()
            .flat_map(|(rows, _, _)| [rows.start, rows.end]);
        let mut total = 0;
        let mut start = edges.clone().min().unwrap_or_default();
        while let Some(end) = edges.clone().filter(|&i| i > start).min() {
            let headers = self.group_ranks.partition_point(|&rank| rank < end)
                - self.group_ranks.partition_point(|&rank| rank < start);
            let height = end - start - headers;
            total += height * width(start, None);
            start = end;
        }
        for key in &self.disabled_rows {
            if let Some(rank) = self.data_index(key) {
                total -= width(rank, None);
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
                    total -= width(rank, None) - width(rank, Some(key));
                }
            }
        }
        total
    }

    // After reprojection, rows with the same region membership still share a
    // column union, even if their keys no longer occupy contiguous ranks.
    fn retained_area(&self) -> usize {
        let regions = &self.cell_regions;
        let mut widths = HashMap::new();
        let mut membership = Vec::new();
        let mut columns = HashSet::new();
        let mut total = 0;
        for row in self
            .raw
            .iter()
            .map(|row| &row.key)
            .filter(|row| !self.disabled_rows.contains(*row))
        {
            membership.clear();
            for (i, region) in regions.iter().enumerate() {
                let included = match &region.axes {
                    Axes::Projected { rows, .. } => {
                        self.data_index(row).is_some_and(|i| rows.contains(&i))
                    }
                    Axes::Keys { rows, .. } => rows.contains(row),
                };
                if included && !region.denied_rows.contains(row) {
                    membership.push(i);
                }
            }
            if let Some(&width) = widths.get(&membership) {
                total += width;
                continue;
            }
            columns.clear();
            for (i, region) in regions.iter().enumerate() {
                if !membership.contains(&i) {
                    continue;
                }
                match &region.axes {
                    Axes::Projected { columns: spans, .. } => {
                        columns.extend(
                            spans
                                .iter()
                                .cloned()
                                .flat_map(|span| self.column_view().keys(span)),
                        );
                    }
                    Axes::Keys { columns: keys, .. } => columns.extend(keys),
                }
            }
            widths.insert(membership.clone(), columns.len());
            total += columns.len();
        }
        total
    }
}

// Advance from one interval endpoint to the next with no per-frame scratch.
fn union_width<'a>(spans: impl Iterator<Item = &'a Range<usize>> + Clone) -> usize {
    let mut cursor = 0;
    let mut width = 0;
    while let Some(span) = spans
        .clone()
        .filter(|s| s.end > cursor && !s.is_empty())
        .min_by_key(|s| s.start)
    {
        width += span.end - cursor.max(span.start);
        cursor = span.end;
    }
    width
}
