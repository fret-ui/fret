use std::ops::Range;

use fret_core::{
    SeatId,
    behaviors::{ItemEligibility, SelectionMode},
    input::edge_scroll::edge_scroll_velocity,
    layout::Direction,
};

use crate::{
    CellKey, CellSelection, RowKey, Table, TableWindow,
    rows::{data_keys, row_topology},
    viewport::overlapping_rows,
};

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
                MarqueeTarget::Rows => self.selected_rows.clear(&mut self.row_selection_delta),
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
            MarqueeTarget::Rows => {
                let topology = row_topology(
                    &self.projected_rows,
                    &self.raw,
                    self.engine.prepared(),
                    |key| !self.disabled_rows.contains(key) && row_eligible(key),
                );
                self.row_count_cache.take();
                self.selected_rows.apply_range_contribution(
                    seat,
                    data_keys(&self.projected_rows[rows]),
                    &topology,
                    &mut self.row_selection_delta,
                );
                self.row_selection_delta.clear();
            }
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
            MarqueeTarget::Rows => self.selected_rows.finish_range_contribution(seat),
            MarqueeTarget::Cells => {
                self.finish_cell_marquee(seat);
                self.selected_cells.finish_range_contribution(seat);
            }
        }
    }

    /// Retracts only this seat's uncommitted contribution.
    pub fn cancel_marquee(&mut self, seat: SeatId, target: MarqueeTarget) {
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
