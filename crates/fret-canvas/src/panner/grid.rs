use super::{GridLine, GridTick, ViewPanner, rect_center, rect_edges};

/// Maximum number of visible grid lines across both axes.
pub const MAX_GRID_LINES: usize = 512;
pub(super) const MAJOR_EVERY: f64 = 5.0;
const MINOR_PIXELS: f64 = 24.0;

/// Coordinate that varies across parallel grid lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridAxis {
    /// Vertical lines spaced along X.
    X,
    /// Horizontal lines spaced along Y.
    Y,
}

/// Origin-aligned data grid. Only the display stride changes with zoom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapGrid {
    step: f64,
}

impl SnapGrid {
    /// Creates a grid with a positive finite interval in data coordinates.
    pub fn new(step: f64) -> Option<Self> {
        (step.is_finite() && step > 0.0).then_some(Self { step })
    }

    /// Returns the fixed snapping interval.
    pub fn step(self) -> f64 {
        self.step
    }

    /// Rounds one coordinate to the nearest grid line, including undisplayed lines.
    pub fn snap(self, value: f64) -> f64 {
        Self::snap_interval(value, self.step)
    }

    /// Rounds to an origin-aligned interval, with halfway cases rounded away from zero.
    /// Nonpositive or nonfinite steps and unrepresentable results leave `value` unchanged.
    pub fn snap_interval(value: f64, step: f64) -> f64 {
        if !step.is_finite() || step <= 0.0 {
            return value;
        }
        let snapped = (value / step).round() * step;
        if snapped.is_finite() {
            normalize_zero(snapped)
        } else {
            value
        }
    }
}

/// Visible grid and its spacing at the current zoom.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewGrid {
    minor_step: f64,
    major_step: f64,
    ticks: Vec<GridTick>,
}

impl ViewGrid {
    /// Creates a grid from the visible ticks and their spacing.
    pub const fn new(minor_step: f64, major_step: f64, ticks: Vec<GridTick>) -> Self {
        Self {
            minor_step,
            major_step,
            ticks,
        }
    }

    /// Spacing of adjacent lines in data units.
    pub const fn minor_step(&self) -> f64 {
        self.minor_step
    }

    /// Infinite when the major spacing exceeds the representable data range.
    pub const fn major_step(&self) -> f64 {
        self.major_step
    }

    /// Lines intersecting the pane, with formatted major values.
    pub fn ticks(&self) -> &[GridTick] {
        &self.ticks
    }
}

impl ViewPanner {
    /// An origin-aligned 1/2/5 grid, with at most [`MAX_GRID_LINES`] visible ticks.
    pub fn grid(&self) -> ViewGrid {
        let minor_step = self.minor_step();
        ViewGrid {
            minor_step,
            major_step: minor_step * MAJOR_EVERY,
            ticks: self
                .grid_lines_at(minor_step)
                .map(|line| GridTick {
                    axis: line.axis,
                    data: line.data,
                    screen: line.screen,
                    label: if line.major {
                        tick_label(line.data, minor_step)
                    } else {
                        String::new()
                    },
                    major: line.major,
                })
                .collect(),
        }
    }

    /// Iterates the same visible grid as [`Self::grid`] without allocating or formatting labels.
    pub fn grid_lines(&self) -> impl Iterator<Item = GridLine> + '_ {
        self.grid_lines_at(self.minor_step())
    }

    /// Downsamples a fixed snap grid in powers of two, or uses the adaptive grid when absent.
    pub fn grid_lines_for(&self, grid: Option<SnapGrid>) -> impl Iterator<Item = GridLine> + '_ {
        let step = grid.map_or_else(
            || self.minor_step(),
            |SnapGrid { step }| {
                // Preserve the base interval while adjacent lines remain distinguishable.
                let span = f64::from(self.pane.width.max(self.pane.height));
                let spacing = 12.0_f64.max(span / (MAX_GRID_LINES / 2 - 1) as f64) / self.zoom;
                // Scale in bounded powers of two, even across the full subnormal range.
                let mut displayed = step;
                while displayed < spacing {
                    let exponent = (spacing.log2() - displayed.log2())
                        .ceil()
                        .clamp(1.0, 1023.0);
                    let next = displayed * exponent.exp2();
                    if !next.is_finite() {
                        break;
                    }
                    displayed = next;
                }
                displayed
            },
        );
        self.grid_lines_at(step)
    }

    fn grid_lines_at(&self, minor_step: f64) -> impl Iterator<Item = GridLine> + '_ {
        let has_major = (minor_step * MAJOR_EVERY).is_finite();
        let (start, end) = rect_edges(self.pane);
        let min = self.screen_to_data(start);
        let max = self.screen_to_data(end);
        let screen_center = rect_center(self.pane);
        [GridAxis::X, GridAxis::Y]
            .into_iter()
            .enumerate()
            .flat_map(move |(index, axis)| {
                let first = (min[index] / minor_step).ceil();
                (0..MAX_GRID_LINES / 2)
                    .map(move |offset| {
                        let tick_index = first + offset as f64;
                        (tick_index, normalize_zero(tick_index * minor_step))
                    })
                    .take_while(move |&(_, data)| {
                        data.is_finite() && data <= max[index] && data + minor_step != data
                    })
                    .filter_map(move |(tick_index, data)| {
                        let screen = (data - self.center[index]) * self.zoom + screen_center[index];
                        (start[index]..=end[index])
                            .contains(&screen)
                            .then_some(GridLine {
                                axis,
                                data,
                                screen,
                                major: has_major && tick_index.rem_euclid(MAJOR_EVERY) == 0.0,
                            })
                    })
            })
    }

    /// Rounds each data coordinate to the nearest major or minor grid line.
    pub fn snap_to_grid(&self, point: [f64; 2], major: bool) -> [f64; 2] {
        let step = self.minor_step() * if major { MAJOR_EVERY } else { 1.0 };
        point.map(|value| {
            let snapped = (value / step).round() * step;
            if snapped.is_finite() {
                normalize_zero(snapped)
            } else {
                value
            }
        })
    }

    fn minor_step(&self) -> f64 {
        let span = f64::from(self.pane.width.max(self.pane.height));
        let pixels = MINOR_PIXELS.max(span / (MAX_GRID_LINES / 2 - 1) as f64);
        nice_step((pixels / self.zoom).max(f64::MIN_POSITIVE))
    }
}

pub(super) fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

pub(super) fn nice_step(desired: f64) -> f64 {
    let power = 10.0_f64.powi(desired.log10().floor() as i32);
    [1.0, 2.0, 5.0, 10.0]
        .map(|factor| factor * power)
        .into_iter()
        .find(|&step| step >= desired)
        .unwrap_or(f64::INFINITY)
}

pub(super) fn tick_label(data: f64, step: f64) -> String {
    let decimals = (-step.log10().floor()).max(0.0) as usize;
    if data != 0.0 && (decimals > 8 || data.abs() >= 1e9) {
        format!("{data:e}")
    } else {
        format!("{data:.width$}", width = decimals.min(8))
    }
}
