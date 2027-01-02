use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use fret_core::{
    SeatId,
    behaviors::{ItemEligibility, SelectionMode},
    input::edge_scroll::edge_scroll_velocity,
    layout::Direction,
};

use crate::{
    CellKey, CellSelection, RawRows, RowKey, Table, TableRow, TableWindow,
    rows::{data_keys, row_topology},
    viewport::overlapping_rows,
};

#[derive(Debug, Default)]
pub(crate) struct RowMarqueeOverlay {
    previews: HashMap<SeatId, RowMarqueePreview>,
}

#[derive(Debug)]
struct RowMarqueePreview {
    rows: RowMarqueeSpan,
    denied_rows: HashSet<RowKey>,
}

#[derive(Debug)]
enum RowMarqueeSpan {
    Projected(Range<usize>),
    Keys(HashSet<RowKey>),
}

impl RowMarqueeOverlay {
    pub fn is_empty(&self) -> bool {
        self.previews.is_empty()
    }

    pub fn clear(&mut self) {
        self.previews.clear();
    }

    pub fn preview<'a>(
        &mut self,
        seat: SeatId,
        rows: Range<usize>,
        denied_rows: impl Iterator<Item = &'a RowKey>,
    ) {
        if rows.is_empty() {
            self.cancel(seat);
            return;
        }
        let preview = match self.previews.entry(seat) {
            std::collections::hash_map::Entry::Vacant(slot) => slot.insert(RowMarqueePreview {
                rows: RowMarqueeSpan::Projected(rows),
                denied_rows: HashSet::new(),
            }),
            std::collections::hash_map::Entry::Occupied(slot) => {
                let preview = slot.into_mut();
                preview.rows = RowMarqueeSpan::Projected(rows);
                preview.denied_rows.clear();
                preview
            }
        };
        preview.denied_rows.extend(denied_rows.cloned());
    }

    pub fn cancel(&mut self, seat: SeatId) -> bool {
        self.previews.remove(&seat).is_some()
    }

    fn take(&mut self, seat: SeatId) -> Option<RowMarqueePreview> {
        self.previews.remove(&seat)
    }

    pub fn contains(&self, rank: usize, key: &str) -> bool {
        self.previews.values().any(|preview| {
            !preview.denied_rows.contains(key)
                && match &preview.rows {
                    RowMarqueeSpan::Projected(range) => range.contains(&rank),
                    RowMarqueeSpan::Keys(keys) => keys.contains(key),
                }
        })
    }

    pub fn exclude(&mut self, key: &RowKey, rank: usize) {
        for preview in self.previews.values_mut() {
            let covered = match &preview.rows {
                RowMarqueeSpan::Projected(range) => range.contains(&rank),
                RowMarqueeSpan::Keys(keys) => keys.contains(key),
            };
            if covered {
                preview.denied_rows.insert(key.clone());
            }
        }
    }

    pub fn single_projected(&self) -> Option<(Range<usize>, &HashSet<RowKey>)> {
        if self.previews.len() != 1 {
            return None;
        }
        let preview = self.previews.values().next()?;
        match &preview.rows {
            RowMarqueeSpan::Projected(range) => Some((range.clone(), &preview.denied_rows)),
            RowMarqueeSpan::Keys(_) => None,
        }
    }

    pub fn freeze(&mut self, projected_rows: &[TableRow]) {
        for preview in self.previews.values_mut() {
            if let RowMarqueeSpan::Projected(range) = &preview.rows {
                let end = range.end.min(projected_rows.len());
                let start = range.start.min(end);
                let keys: HashSet<RowKey> = data_keys(&projected_rows[start..end])
                    .filter(|key| !preview.denied_rows.contains(*key))
                    .cloned()
                    .collect();
                preview.denied_rows.clear();
                preview.rows = RowMarqueeSpan::Keys(keys);
            }
        }
    }

    pub fn retain(&mut self, raw: &RawRows) {
        self.previews.retain(|_, preview| match &mut preview.rows {
            RowMarqueeSpan::Keys(keys) => {
                keys.retain(|key| raw.get(key).is_some());
                preview.denied_rows.retain(|key| keys.contains(key));
                !keys.is_empty()
            }
            RowMarqueeSpan::Projected(_) => {
                preview.denied_rows.retain(|key| raw.get(key).is_some());
                true
            }
        });
    }
}

/// Selection unit affected by a drag rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarqueeTarget {
    /// Select whole data rows along the vertical axis.
    Rows,
    /// Select cells intersecting both axes.
    Cells,
}

/// A scroll-independent rectangle in the table's complete physical content.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableMarquee {
    pub(crate) target: MarqueeTarget,
    pub(crate) start: [f64; 2],
    pub(crate) end: [f64; 2],
}

impl TableMarquee {
    /// Creates a marquee in physical content coordinates.
    pub const fn new(target: MarqueeTarget, start: [f64; 2], end: [f64; 2]) -> Self {
        Self { target, start, end }
    }

    /// Selection model to update.
    pub const fn target(&self) -> MarqueeTarget {
        self.target
    }

    /// Initial content point in logical pixels, `[x, y]`.
    pub const fn start(&self) -> [f64; 2] {
        self.start
    }

    /// Current content point, which may precede the start on either axis.
    pub const fn end(&self) -> [f64; 2] {
        self.end
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MarqueeViewport {
    pub size: [f64; 2],
    pub scroll: [f64; 2],
    pub content_size: [f64; 2],
    pub center_clip: Range<f64>,
    pub center_content: Range<f64>,
    center_content_offset: f64,
    pub sticky_inset: f64,
    pub direction: Direction,
}

impl From<&TableWindow> for MarqueeViewport {
    fn from(window: &TableWindow) -> Self {
        Self {
            size: window.viewport,
            scroll: window.scroll,
            content_size: window.content_size,
            center_clip: window.center_clip.clone(),
            center_content: window.center_content.clone(),
            center_content_offset: window.center_content_offset,
            sticky_inset: window.sticky_inset,
            direction: window.direction,
        }
    }
}

impl TableWindow {
    /// Maps a body-viewport point to content pixels, including the scroll offsets and pin zones.
    pub fn content_point(&self, point: [f64; 2]) -> [f64; 2] {
        MarqueeViewport::from(self).content_point(point)
    }

    /// Signed edge proximity in `[-1, 1]` on each axis. The host can scale this by
    /// scroll speed and elapsed time, then request a fresh window.
    pub fn marquee_scroll_direction(&self, point: [f64; 2], margin: f64) -> [f64; 2] {
        MarqueeViewport::from(self).scroll_direction(point, margin)
    }
}

impl MarqueeViewport {
    pub fn set_direction(&mut self, direction: Direction) {
        if direction != self.direction {
            self.center_content_offset = self.center_content.end
                - self.center_content.start
                - (self.center_clip.end - self.center_clip.start)
                - self.center_content_offset;
            self.direction = direction;
        }
    }

    pub fn content_point(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let clip = &self.center_clip;
        let x = x.clamp(0.0, self.size[0]);
        let content_x = if x < clip.start || clip.start >= self.size[0] {
            x
        } else if x >= clip.end && clip.end < self.size[0] {
            self.content_size[0] - self.size[0] + x
        } else {
            (x + self.center_content_offset)
                .clamp(self.center_content.start, self.center_content.end)
        };
        [
            content_x.clamp(0.0, self.content_size[0]),
            (y.clamp(self.sticky_inset, self.size[1]) + self.scroll[1]).min(self.content_size[1]),
        ]
    }

    pub fn scroll_limit(&self) -> [f64; 2] {
        [
            ((self.center_content.end - self.center_content.start)
                - (self.center_clip.end - self.center_clip.start))
                .max(0.0),
            (self.content_size[1] - self.size[1]).max(0.0),
        ]
    }

    pub fn scroll_direction(&self, point: [f64; 2], margin: f64) -> [f64; 2] {
        let edge = |point: f64, clip: Range<f64>| {
            edge_scroll_velocity(point - clip.start, clip.end - clip.start, margin, 1.0)
        };
        let mut direction = [
            edge(point[0], self.center_clip.clone()),
            edge(point[1], self.sticky_inset..self.size[1]),
        ];
        if self.direction.is_rtl() {
            direction[0] = -direction[0];
        }
        let limit = self.scroll_limit();
        for axis in 0..2 {
            if (direction[axis] < 0.0 && self.scroll[axis] <= 0.0)
                || (direction[axis] > 0.0 && self.scroll[axis] >= limit[axis])
            {
                direction[axis] = 0.0;
            }
        }
        direction
    }
}

impl Table {
    /// Projects a rectangle to row ranks and per-pane column ranks without changing
    /// selection. These geometric spans include disabled cells and synthetic rows.
    /// Whole-row marquees leave all three column spans empty.
    pub fn marquee_ranges(
        &mut self,
        marquee: TableMarquee,
    ) -> Option<(Range<usize>, [Range<usize>; 3])> {
        if !valid(marquee) {
            return None;
        }
        self.prepare_rows();
        let rows = overlapping_rows(self.engine.row_axis(), interval(marquee, 1));
        let ranges = match marquee.target {
            MarqueeTarget::Rows => std::array::from_fn(|_| 0..0),
            MarqueeTarget::Cells => self
                .columns
                .view(self.engine.solved_columns())
                .overlapping(interval(marquee, 0), self.direction),
        };
        Some((rows, ranges))
    }

    /// Selects a content rectangle immediately. Additive selection preserves existing keys.
    pub fn select_marquee(&mut self, marquee: TableMarquee, additive: bool) -> bool {
        if !valid(marquee) {
            return false;
        }
        if !additive {
            match marquee.target {
                MarqueeTarget::Rows => {
                    self.row_marquee.clear();
                    self.row_count_cache.take();
                    self.selected_rows.clear(&mut self.row_selection_delta);
                }
                MarqueeTarget::Cells => {
                    self.cell_regions.clear();
                    self.selected_cells.clear(&mut self.cell_selection_delta);
                }
            }
        }
        let seat = SeatId::PRIMARY;
        let changed = self.preview_marquee(seat, marquee);
        self.finish_marquee(seat, marquee.target);
        changed
    }

    /// Previews an additive rectangle for one seat. Moving or shrinking it retracts
    /// that seat's previous contribution, even if the affected cells are offscreen.
    pub fn preview_marquee(&mut self, seat: SeatId, marquee: TableMarquee) -> bool {
        self.preview_marquee_with(
            seat,
            marquee,
            |_| true,
            std::iter::empty(),
            std::iter::empty(),
        )
    }

    pub(crate) fn preview_marquee_with<'a>(
        &'a mut self,
        seat: SeatId,
        marquee: TableMarquee,
        row_eligible: impl Fn(&RowKey) -> bool,
        denied_rows: impl Iterator<Item = &'a RowKey>,
        denied_cells: impl Iterator<Item = &'a CellKey> + Clone,
    ) -> bool {
        let Some((rows, ranges)) = self.marquee_ranges(marquee) else {
            return false;
        };
        match marquee.target {
            MarqueeTarget::Rows => match self.selected_rows.mode() {
                SelectionMode::Single => {
                    let first = data_keys(&self.projected_rows[rows])
                        .find(|key| !self.disabled_rows.contains(*key) && row_eligible(key))
                        .cloned();
                    let topology = row_topology(
                        &self.projected_rows,
                        &self.raw,
                        self.engine.prepared(),
                        |key| !self.disabled_rows.contains(key) && row_eligible(key),
                    );
                    self.row_count_cache.take();
                    self.selected_rows.apply_range_contribution(
                        seat,
                        first.as_slice(),
                        &topology,
                        &mut self.row_selection_delta,
                    );
                    self.row_selection_delta.clear();
                }
                SelectionMode::Multiple => {
                    let (raw, view) = (&self.raw, self.engine.prepared());
                    let range = rows.clone();
                    let in_rows = |row: &RowKey| {
                        crate::rows::data_index(raw, view, row)
                            .is_some_and(|rank| range.contains(&rank))
                    };
                    self.row_count_cache.take();
                    self.row_marquee
                        .preview(seat, rows, denied_rows.filter(|row| in_rows(row)));
                }
            },
            MarqueeTarget::Cells => {
                let columns = self.columns.view(self.engine.solved_columns());
                if self.selected_cells.mode() == SelectionMode::Single {
                    // Only the first eligible cell can contribute in single mode.
                    let rows = if ranges.iter().all(Range::is_empty) {
                        0..0
                    } else {
                        rows
                    };
                    let first = data_keys(&self.projected_rows[rows])
                        .filter(|row| !self.disabled_rows.contains(*row) && row_eligible(row))
                        .find_map(|row| {
                            ranges
                                .clone()
                                .into_iter()
                                .flatten()
                                .map(|i| CellKey {
                                    row: row.clone(),
                                    column: columns.key(i).clone(),
                                })
                                .find(|key| {
                                    self.cell_eligible(key)
                                        && !denied_cells.clone().any(|denied| denied == key)
                                })
                        });
                    let topology = CellSelection {
                        keys: first.as_slice(),
                        eligibility: |_: &CellKey| ItemEligibility::all(),
                    };
                    self.selected_cells.apply_range_contribution(
                        seat,
                        first.as_slice(),
                        &topology,
                        &mut self.cell_selection_delta,
                    );
                    self.cell_selection_delta.clear();
                } else {
                    let (raw, view) = (&self.raw, self.engine.prepared());
                    let in_rows = |row: &RowKey| {
                        crate::rows::data_index(raw, view, row)
                            .is_some_and(|rank| rows.contains(&rank))
                    };
                    self.cell_regions.preview(
                        seat,
                        rows.clone(),
                        ranges.clone(),
                        denied_rows
                            .chain(&self.disabled_rows)
                            .filter(|row| in_rows(row)),
                        denied_cells
                            .chain(&self.mounted_disabled_cells)
                            .filter(|key| {
                                in_rows(&key.row)
                                    && columns.rank(&key.column).is_some_and(|rank| {
                                        ranges.iter().any(|span| span.contains(&rank))
                                    })
                            }),
                    );
                }
            }
        }
        true
    }

    /// Commits this seat's preview without retracting overlapping selections.
    pub fn finish_marquee(&mut self, seat: SeatId, target: MarqueeTarget) {
        match target {
            MarqueeTarget::Rows => self.finish_row_marquee(seat),
            MarqueeTarget::Cells => {
                self.finish_cell_marquee(seat);
                self.selected_cells.finish_range_contribution(seat);
            }
        }
    }

    pub(crate) fn freeze_row_marquee(&mut self) {
        self.row_marquee.freeze(&self.projected_rows);
    }

    fn finish_row_marquee(&mut self, seat: SeatId) {
        let Some(preview) = self.row_marquee.take(seat) else {
            self.selected_rows.finish_range_contribution(seat);
            return;
        };
        self.row_count_cache.take();
        let topology = row_topology(
            &self.projected_rows,
            &self.raw,
            self.engine.prepared(),
            |key| !self.disabled_rows.contains(key) && !preview.denied_rows.contains(key),
        );
        match preview.rows {
            RowMarqueeSpan::Projected(range) => {
                let end = range.end.min(self.projected_rows.len());
                let start = range.start.min(end);
                self.selected_rows.apply_range_contribution(
                    seat,
                    data_keys(&self.projected_rows[start..end]),
                    &topology,
                    &mut self.row_selection_delta,
                );
            }
            RowMarqueeSpan::Keys(keys) => {
                self.selected_rows.apply_range_contribution(
                    seat,
                    keys.iter(),
                    &topology,
                    &mut self.row_selection_delta,
                );
            }
        }
        self.selected_rows.finish_range_contribution(seat);
        self.row_selection_delta.clear();
    }

    /// Retracts only this seat's uncommitted contribution.
    pub fn cancel_marquee(&mut self, seat: SeatId, target: MarqueeTarget) {
        if target == MarqueeTarget::Rows && self.selected_rows.mode() == SelectionMode::Multiple {
            if self.row_marquee.cancel(seat) {
                self.row_count_cache.take();
            }
            return;
        }
        if target == MarqueeTarget::Cells && self.selected_cells.mode() == SelectionMode::Multiple {
            self.cell_regions.cancel(seat);
            return;
        }
        // SelectionCore retracts a contribution when given an empty range.
        self.preview_marquee(
            seat,
            TableMarquee {
                target,
                start: [0.0; 2],
                end: [0.0; 2],
            },
        );
    }

    pub(crate) fn marquee_target(&self) -> Option<MarqueeTarget> {
        if self.selected_cells.mode() == SelectionMode::Multiple {
            Some(MarqueeTarget::Cells)
        } else if self.selected_rows.mode() == SelectionMode::Multiple {
            Some(MarqueeTarget::Rows)
        } else {
            None
        }
    }
}

fn valid(marquee: TableMarquee) -> bool {
    marquee
        .start
        .into_iter()
        .chain(marquee.end)
        .all(f64::is_finite)
}

fn interval(marquee: TableMarquee, axis: usize) -> Range<f64> {
    let start = marquee.start[axis].min(marquee.end[axis]);
    let end = marquee.start[axis].max(marquee.end[axis]);
    start..if axis == 1 && start == end && marquee.start != marquee.end {
        end.next_up()
    } else {
        end
    }
}

#[cfg(test)]
mod row_marquee_tests {
    use super::*;
    use crate::Row;

    #[test]
    fn row_marquee_drag_tracks_interval_and_commits_or_freezes_on_rebind() {
        let mut table = Table::default();
        table.set_row_height(24.0);
        table
            .set_rows((0..2_000).map(|i| Row::new(format!("r{i}"))).collect())
            .unwrap();
        table.set_selection_mode(SelectionMode::Multiple, SelectionMode::None);

        let seat = SeatId::PRIMARY;
        let drag = |rows: usize| {
            TableMarquee::new(MarqueeTarget::Rows, [0.0, 0.0], [0.0, rows as f64 * 24.0])
        };

        // Preview spans 1,500 rows without materializing explicit keys into SelectionCore.
        assert!(table.preview_marquee(seat, drag(1_500)));
        assert_eq!(table.row_selection().len(), 0);
        assert_eq!(table.selected_row_count(), 1_500);
        assert!(table.is_row_selected("r0"));
        assert!(table.is_row_selected("r1499"));
        assert!(!table.is_row_selected("r1500"));

        // Shrinking retracts immediately in O(1).
        assert!(table.preview_marquee(seat, drag(10)));
        assert_eq!(table.selected_row_count(), 10);
        assert!(!table.is_row_selected("r10"));

        // Rebinding rows while preview is live freezes surviving keys.
        table
            .set_rows(
                (5..20)
                    .rev()
                    .map(|i| Row::new(format!("r{i}")))
                    .collect(),
            )
            .unwrap();
        assert_eq!(table.selected_row_count(), 5);
        assert!(table.is_row_selected("r5"));
        assert!(table.is_row_selected("r9"));
        assert!(!table.is_row_selected("r10"));

        // Commit materializes surviving preview keys into SelectionCore.
        table.finish_marquee(seat, MarqueeTarget::Rows);
        assert_eq!(table.row_selection().len(), 5);
        assert_eq!(table.selected_row_count(), 5);
        assert!(table.is_row_selected("r5"));

        // Cancel after a fresh preview leaves committed selection intact.
        assert!(table.preview_marquee(seat, drag(15)));
        assert_eq!(table.selected_row_count(), 15);
        table.cancel_marquee(seat, MarqueeTarget::Rows);
        assert_eq!(table.selected_row_count(), 5);
        assert!(!table.is_row_selected("r10"));
    }
}
