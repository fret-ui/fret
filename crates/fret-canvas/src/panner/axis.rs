use std::ops::{Range, RangeInclusive};

use super::grid::{MAJOR_EVERY, MAX_GRID_LINES, nice_step, normalize_zero, tick_label};

// Leave room for subpixel motion in the projected origin.
const ORIGIN_PIXEL_LIMIT: f64 = 281_474_976_710_656.0;

/// A double-precision pan and zoom along one axis in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisTransform {
    origin: f64,
    screen_origin: f64,
    zoom: f64,
    min_zoom: f64,
    max_zoom: f64,
    reversed: bool,
}

impl AxisTransform {
    /// Places `origin` at screen zero. Zoom is clamped to finite, positive limits.
    /// The projected origin is bounded to preserve subpixel precision.
    pub fn new(origin: f64, zoom: f64, limits: RangeInclusive<f64>) -> Option<Self> {
        let (min_zoom, max_zoom) = limits.into_inner();
        if !min_zoom.is_finite() || !max_zoom.is_finite() || min_zoom <= 0.0 || max_zoom < min_zoom
        {
            return None;
        }
        let mut axis = Self {
            origin: 0.0,
            screen_origin: 0.0,
            zoom: min_zoom,
            min_zoom,
            max_zoom,
            reversed: false,
        };
        axis.set_view(origin, zoom).then_some(axis)
    }

    /// Shifts the screen coordinate of the domain origin, for example to a pane's center.
    /// Non-finite coordinates leave the transform unchanged.
    #[must_use]
    pub fn with_screen_origin(mut self, screen: f64) -> Self {
        if screen.is_finite() {
            self.screen_origin = screen;
        }
        self
    }

    /// Increasing domain coordinates now move toward decreasing screen coordinates.
    #[must_use]
    pub fn reversed(mut self) -> Self {
        self.reversed = !self.reversed;
        self
    }

    /// Current zoom in logical pixels per domain unit.
    pub fn zoom(self) -> f64 {
        self.zoom
    }

    /// Sets the domain coordinate at the screen origin and clamps both values.
    /// NaN inputs leave the transform unchanged.
    pub fn set_view(&mut self, origin: f64, zoom: f64) -> bool {
        if origin.is_nan() || zoom.is_nan() {
            return false;
        }
        self.zoom = zoom.clamp(self.min_zoom, self.max_zoom);
        let limit = (ORIGIN_PIXEL_LIMIT / self.zoom).min(f64::MAX);
        self.origin = origin.clamp(-limit, limit);
        true
    }

    /// Projects a domain coordinate to logical pixels.
    pub fn domain_to_screen(self, domain: f64) -> f64 {
        let offset = self.orient(domain - self.origin);
        let screen = self.screen_origin + offset * self.zoom;
        if screen.is_finite() || !domain.is_finite() {
            screen
        } else if offset.is_finite() {
            offset.mul_add(self.zoom, self.screen_origin)
        } else {
            let half_offset = self.orient(domain * 0.5 - self.origin * 0.5);
            half_offset.mul_add(self.zoom, self.screen_origin * 0.5) * 2.0
        }
    }

    /// Projects a logical pixel coordinate to the domain.
    pub fn screen_to_domain(self, screen: f64) -> f64 {
        self.shift_origin(screen, self.screen_origin, self.zoom, 1.0)
    }

    /// Converts a logical pixel displacement to a signed domain displacement.
    pub fn domain_delta(self, pixels: f64) -> f64 {
        self.orient(pixels) / self.zoom
    }

    /// Moves content by a signed displacement in logical pixels.
    pub fn pan_by(&mut self, pixels: f64) -> bool {
        pixels.is_finite()
            && self.set_view(self.shift_origin(-pixels, 0.0, self.zoom, 1.0), self.zoom)
    }

    /// Keeps the domain coordinate at `screen` fixed, subject to the pan limit.
    pub fn zoom_at(&mut self, screen: f64, factor: f64) -> bool {
        if !screen.is_finite() || !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        let zoom = (self.zoom * factor).clamp(self.min_zoom, self.max_zoom);
        if zoom == self.zoom {
            return true;
        }
        let (divisor, gain) = if zoom > self.zoom {
            (self.zoom, 1.0 - self.zoom / zoom)
        } else {
            (zoom, zoom / self.zoom - 1.0)
        };
        self.set_view(
            self.shift_origin(screen, self.screen_origin, divisor, gain),
            zoom,
        )
    }

    fn shift_origin(self, screen: f64, from: f64, zoom: f64, gain: f64) -> f64 {
        let offset = self.orient(screen - from);
        let delta = offset / zoom;
        if delta.is_finite() || !screen.is_finite() {
            self.origin + delta * gain
        } else {
            let half_offset = if offset.is_finite() {
                offset * 0.5
            } else {
                self.orient(screen * 0.5 - from * 0.5)
            };
            (self.origin * 0.5 + half_offset * gain / zoom) * 2.0
        }
    }

    /// Fits an increasing domain range inside the specified screen interval, including both
    /// endpoints. A point prefers the current zoom. Failure leaves the transform unchanged.
    pub fn fit(&mut self, domain: Range<f64>, screen: Range<f64>) -> bool {
        let span = domain.end - domain.start;
        let width = screen.end - screen.start;
        if !span.is_finite() || span < 0.0 || !width.is_finite() || width <= 0.0 {
            return false;
        }
        let oriented = if self.reversed {
            (self.screen_origin - screen.end)..(self.screen_origin - screen.start)
        } else {
            (screen.start - self.screen_origin)..(screen.end - self.screen_origin)
        };
        let fits = |axis: Self| {
            [domain.start, domain.end]
                .map(|value| axis.domain_to_screen(value))
                .into_iter()
                .all(|position| (screen.start..=screen.end).contains(&position))
        };
        let Some(candidate) = self.fit_candidate(&domain, &oriented) else {
            return false;
        };
        if fits(candidate) {
            *self = candidate;
            return true;
        }
        let rounding =
            (4.0 * f64::EPSILON * candidate.zoom * domain.start.abs().max(domain.end.abs()))
                .max(4.0 * f64::EPSILON * screen.start.abs().max(screen.end.abs()));
        let padded = (oriented.start + rounding)..(oriented.end - rounding);
        let Some(candidate) = self
            .fit_candidate(&domain, &padded)
            .filter(|&axis| fits(axis))
        else {
            return false;
        };
        *self = candidate;
        true
    }

    fn fit_candidate(mut self, domain: &Range<f64>, screen: &Range<f64>) -> Option<Self> {
        let width = screen.end - screen.start;
        if !width.is_finite() || width <= 0.0 {
            return None;
        }
        let span = domain.end - domain.start;
        let mut min = self.min_zoom;
        let mut max = self.max_zoom.min(width / span);
        // Intersect the origins that fit both endpoints with the numeric pan limit.
        for (value, limit) in [
            (domain.end, ORIGIN_PIXEL_LIMIT + screen.end),
            (-domain.start, ORIGIN_PIXEL_LIMIT - screen.start),
        ] {
            if value > 0.0 {
                max = max.min(limit / value);
            } else if value < 0.0 {
                min = min.max(limit / value);
            } else if limit < 0.0 {
                return None;
            }
        }
        if min > max {
            return None;
        }
        let zoom = if span == 0.0 { self.zoom } else { max }.clamp(min, max);
        let origin = domain.start.midpoint(domain.end) - screen.start.midpoint(screen.end) / zoom;
        self.set_view(origin, zoom).then_some(self)
    }

    /// Iterates an origin-aligned 1/2/5 grid, from the leading screen edge to the trailing edge.
    pub fn nice_ticks(self, screen: Range<f64>, min_pixels: f64, limit: usize) -> AxisTicks {
        self.ticks(screen, min_pixels, limit, 1.0, f64::MIN_POSITIVE)
    }

    /// Generates the same grid in integral units per domain unit, such as frames per second.
    /// A tick's `units` coordinate is exact to the available `f64` precision.
    pub fn nice_ticks_in_units(
        self,
        screen: Range<f64>,
        min_pixels: f64,
        limit: usize,
        units_per_domain: f64,
    ) -> AxisTicks {
        self.ticks(screen, min_pixels, limit, units_per_domain, 1.0)
    }

    fn ticks(
        self,
        screen: Range<f64>,
        min_pixels: f64,
        limit: usize,
        units_per_domain: f64,
        min_step: f64,
    ) -> AxisTicks {
        let limit = limit.min(MAX_GRID_LINES);
        // A finite viewport can extend beyond the representable domain on either side.
        // Size the grid for the visible intersection and round inverse overflow inward.
        let screen = if screen.start.is_finite() && screen.end.is_finite() {
            screen
                .start
                .max(self.domain_to_screen(self.orient(f64::MIN)))
                ..screen.end.min(self.domain_to_screen(self.orient(f64::MAX)))
        } else {
            screen
        };
        let width = screen.end - screen.start;
        let leading = self
            .screen_to_domain(screen.start)
            .clamp(f64::MIN, f64::MAX);
        let trailing = self.screen_to_domain(screen.end).clamp(f64::MIN, f64::MAX);
        let desired = min_pixels
            .max(width / limit.saturating_sub(2).max(1) as f64)
            .max(coordinate_spacing(screen.start, screen.end));
        let domain_step = (desired / self.zoom).max(coordinate_spacing(leading, trailing));
        let step = nice_step((domain_step * units_per_domain).max(min_step));
        let start = leading / (step / units_per_domain);
        let mut first = if self.reversed {
            start.ceil()
        } else {
            start.floor()
        };
        if self.domain_to_screen((first * step) / units_per_domain) < screen.start {
            first += self.orient(1.0);
        }
        let valid = width.is_finite()
            && width > 0.0
            && min_pixels.is_finite()
            && min_pixels > 0.0
            && units_per_domain.is_finite()
            && units_per_domain > 0.0
            && step.is_finite()
            && first.is_finite();
        AxisTicks {
            axis: self,
            screen,
            step,
            units_per_domain,
            first,
            offsets: 0..if valid { limit } else { 0 },
            previous: None,
        }
    }

    fn orient(self, value: f64) -> f64 {
        if self.reversed { -value } else { value }
    }
}

/// An unformatted tick emitted by a one-dimensional grid.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct AxisTick {
    /// Coordinate in the axis domain.
    pub domain: f64,
    /// Projected position in logical pixels.
    pub screen: f64,
    /// Coordinate in the units supplied to [`AxisTransform::nice_ticks_in_units`].
    pub units: f64,
    /// Major ticks occur at every fifth grid line.
    pub major: bool,
}

impl AxisTick {
    /// Formats a major tick in domain units using the grid's minor step.
    pub fn label(self, minor_step: f64) -> String {
        if self.major {
            tick_label(self.domain, minor_step)
        } else {
            String::new()
        }
    }
}

/// Visible ticks and their spacing. Iteration and projection allocate no memory.
#[derive(Debug, Clone)]
pub struct AxisTicks {
    axis: AxisTransform,
    screen: Range<f64>,
    step: f64,
    units_per_domain: f64,
    first: f64,
    offsets: Range<usize>,
    previous: Option<AxisTick>,
}

impl AxisTicks {
    /// Spacing between adjacent ticks in domain units.
    pub fn minor_step(&self) -> f64 {
        self.step / self.units_per_domain
    }

    /// Spacing between labeled ticks in domain units.
    pub fn major_step(&self) -> f64 {
        self.minor_step() * MAJOR_EVERY
    }
}

impl Iterator for AxisTicks {
    type Item = AxisTick;

    fn next(&mut self) -> Option<Self::Item> {
        for offset in self.offsets.by_ref() {
            let index = self.first + self.axis.orient(offset as f64);
            let units = normalize_zero(index * self.step);
            let domain = normalize_zero(units / self.units_per_domain);
            let screen = self.axis.domain_to_screen(domain);
            if !screen.is_finite() || screen > self.screen.end || index.abs() + 1.0 == index.abs() {
                self.offsets = 0..0;
                return None;
            }
            if screen >= self.screen.start
                && self.previous.is_none_or(|previous| {
                    screen > previous.screen
                        && self.axis.orient(domain) > self.axis.orient(previous.domain)
                })
            {
                let tick = AxisTick {
                    domain,
                    screen,
                    units,
                    major: (self.minor_step() * MAJOR_EVERY).is_finite()
                        && index.rem_euclid(MAJOR_EVERY) == 0.0,
                };
                self.previous = Some(tick);
                return Some(tick);
            }
        }
        None
    }
}

fn coordinate_spacing(start: f64, end: f64) -> f64 {
    let edge = start.abs().max(end.abs()).min(f64::MAX);
    if edge == f64::MAX {
        edge - edge.next_down()
    } else {
        edge.next_up() - edge
    }
}
