//! Pane-local input ownership and double-precision viewport math.

use std::ops::{Range, RangeInclusive};

use fret_core::{
    InputDeviceId, KeyCode, PointerButton, PointerId, ScrollPhase, behaviors::rubber_band,
    input::pinch_magnification_factor,
};
use fret_render::Rect;

use super::geometry::{Wide, offset, rect_axis, sub};

/// Maximum number of visible grid lines across both axes.
pub const MAX_GRID_LINES: usize = 512;
const MAJOR_EVERY: f64 = 5.0;
const MINOR_PIXELS: f64 = 24.0;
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

/// Coordinate that varies across parallel grid lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridAxis {
    /// Vertical lines spaced along X.
    X,
    /// Horizontal lines spaced along Y.
    Y,
}

/// A visible grid line with its label for axis rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct GridTick {
    /// Coordinate axis of this line.
    pub axis: GridAxis,
    /// Coordinate in the data space.
    pub data: f64,
    /// Position along the corresponding screen axis in logical pixels.
    pub screen: f64,
    /// Major ticks have labels. Minor ticks have an empty label.
    pub label: String,
    /// Whether to use the major-line style and label.
    pub major: bool,
}

/// Position and weight of a grid line, without a formatted label.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridLine {
    /// Coordinate axis of this line.
    pub axis: GridAxis,
    /// Coordinate in the data space.
    pub data: f64,
    /// Position along the corresponding screen axis in logical pixels.
    pub screen: f64,
    /// Whether to use the major-line style.
    pub major: bool,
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
        let snapped = (value / self.step).round() * self.step;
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
    /// Spacing of adjacent lines in data units.
    pub minor_step: f64,
    /// Infinite when the major spacing exceeds the representable data range.
    pub major_step: f64,
    /// Lines intersecting the pane, with formatted major values.
    pub ticks: Vec<GridTick>,
}

#[derive(Debug, Clone, Copy)]
struct PanCapture {
    contact: (InputDeviceId, PointerId),
    button: PointerButton,
    start: [f64; 2],
    center: [f64; 2],
}

/// Physics tuning for inertial trackpad panning, glided discrete-wheel zoom, and pinch rubber-banding.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportPhysicsConfig {
    /// Log-zoom gain per logical pixel of discrete wheel travel (default `0.01`).
    pub wheel_zoom_sensitivity: f64,
    /// Log-zoom multiplier applied to trackpad pinch deltas (default `1.0`).
    pub pinch_sensitivity: f64,
    /// Critically damped spring frequency (rad/s) for discrete wheel zoom glide (default `24.0`).
    pub wheel_glide_response: f64,
    /// Critically damped spring frequency (rad/s) for out-of-bounds pinch zoom rebound (default `22.0`).
    pub zoom_rebound_response: f64,
    /// Exponential velocity decay rate (1/s) for inertial trackpad pan coasting (default `7.5`).
    pub pan_decay: f64,
    /// Stop threshold in logical pixels per second below which inertial pan parks (default `8.0`).
    pub pan_stop_speed: f64,
    /// Maximum rubber-band overshoot in log-zoom space past `[min_zoom, max_zoom]` (default `0.35`).
    /// Set to `0.0` for hard clamping during pinch gestures.
    pub zoom_rubber_band: f64,
    /// When `true`, animated wheel glides, zoom rebounds, and inertial coasting settle immediately.
    pub reduced_motion: bool,
}

impl Default for ViewportPhysicsConfig {
    fn default() -> Self {
        Self {
            wheel_zoom_sensitivity: 0.01,
            pinch_sensitivity: 1.0,
            wheel_glide_response: 24.0,
            zoom_rebound_response: 22.0,
            pan_decay: 7.5,
            pan_stop_speed: 8.0,
            zoom_rubber_band: 0.35,
            reduced_motion: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct VelocitySample {
    delta: [f64; 2],
    time_ns: u64,
}

/// Zero-allocation inline 8-sample ring buffer for extracting inertial pan velocity.
#[derive(Debug, Clone, Copy, Default)]
pub struct VelocityTracker {
    samples: [VelocitySample; 8],
    head: usize,
    len: usize,
}

impl VelocityTracker {
    const WINDOW_NS: u64 = 100_000_000;
    const MAX_SPEED: f64 = 4800.0;

    /// Records a logical-pixel displacement sample at monotonic `time_ns`.
    /// Duplicate timestamps coalesce into the latest slot; out-of-order timestamps reset the window.
    pub fn record(&mut self, delta: [f64; 2], time_ns: u64) {
        if !delta[0].is_finite() || !delta[1].is_finite() {
            return;
        }
        if self.len > 0 {
            let last_idx = (self.head + self.samples.len() - 1) % self.samples.len();
            let last = &mut self.samples[last_idx];
            if time_ns < last.time_ns {
                self.reset();
            } else if time_ns == last.time_ns {
                last.delta[0] += delta[0];
                last.delta[1] += delta[1];
                return;
            }
        }
        self.samples[self.head] = VelocitySample { delta, time_ns };
        self.head = (self.head + 1) % self.samples.len();
        self.len = (self.len + 1).min(self.samples.len());
    }

    /// Estimates logical-pixel velocity (px/s) over recent displacement intervals whose endpoints
    /// both fall inside the 100 ms window ending at `now_ns`.
    pub fn velocity(&self, now_ns: u64) -> [f64; 2] {
        if self.len < 2 {
            return [0.0; 2];
        }
        let newest_idx = (self.head + self.samples.len() - 1) % self.samples.len();
        let newest = self.samples[newest_idx];
        if now_ns < newest.time_ns || now_ns - newest.time_ns > Self::WINDOW_NS {
            return [0.0; 2];
        }
        let mut in_window = 0usize;
        let mut oldest_ns = newest.time_ns;
        for offset in 0..self.len {
            let idx = (self.head + self.samples.len() - 1 - offset) % self.samples.len();
            let sample = self.samples[idx];
            if now_ns - sample.time_ns > Self::WINDOW_NS {
                break;
            }
            oldest_ns = sample.time_ns;
            in_window += 1;
        }
        let span_ns = newest.time_ns.saturating_sub(oldest_ns);
        if in_window < 2 || span_ns < 100_000 {
            return [0.0; 2];
        }
        // Accumulate only intervals `[t_{i-1}, t_i]` whose both endpoints lie inside the window
        // (excluding the oldest in-window sample's delta, which occurred before `oldest_ns`).
        let mut total = [0.0_f64; 2];
        for offset in 0..(in_window - 1) {
            let idx = (self.head + self.samples.len() - 1 - offset) % self.samples.len();
            let sample = self.samples[idx];
            total[0] += sample.delta[0];
            total[1] += sample.delta[1];
        }
        let span_s = span_ns as f64 / 1e9;
        [
            (total[0] / span_s).clamp(-Self::MAX_SPEED, Self::MAX_SPEED),
            (total[1] / span_s).clamp(-Self::MAX_SPEED, Self::MAX_SPEED),
        ]
    }

    /// Clears all recorded samples.
    pub fn reset(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

#[derive(Debug, Clone, Copy)]
struct PinchSessionState {
    start_center: [f64; 2],
    start_zoom: f64,
    anchor_data: [f64; 2],
    cursor: [f64; 2],
    unclamped_log_zoom: f64,
}

#[derive(Debug, Clone, Copy)]
enum ZoomMotion {
    Glide {
        anchor_cursor: [f64; 2],
        anchor_data: [f64; 2],
        target_log_zoom: f64,
        velocity: f64,
    },
    Rebound {
        anchor_cursor: [f64; 2],
        anchor_data: [f64; 2],
        target_log_zoom: f64,
        velocity: f64,
    },
}

/// Uniform zoom in logical pixels per data unit, with positive Y down in both spaces.
#[derive(Debug)]
pub struct ViewPanner {
    pane: Rect,
    center: [f64; 2],
    zoom: f64,
    min_zoom: f64,
    max_zoom: f64,
    pan_bounds: Option<Rect>,
    capture: Option<PanCapture>,
    physics: ViewportPhysicsConfig,
    velocity_tracker: VelocityTracker,
    pan_velocity: [f64; 2],
    pinch: Option<PinchSessionState>,
    zoom_motion: Option<ZoomMotion>,
}

impl ViewPanner {
    /// Creates a pane centered on the data origin at a zoom near one.
    /// The pane must have positive extent and zoom limits must be finite and ordered.
    pub fn new(pane: Rect, min_zoom: f64, max_zoom: f64) -> Option<Self> {
        if !valid_rect(pane)
            || pane.width == 0.0
            || pane.height == 0.0
            || !min_zoom.is_finite()
            || !max_zoom.is_finite()
            || min_zoom <= 0.0
            || max_zoom < min_zoom
        {
            return None;
        }
        let view = Self {
            pane,
            center: [0.0; 2],
            zoom: 1.0_f64.clamp(min_zoom, max_zoom),
            min_zoom,
            max_zoom,
            pan_bounds: None,
            capture: None,
            physics: ViewportPhysicsConfig::default(),
            velocity_tracker: VelocityTracker::default(),
            pan_velocity: [0.0; 2],
            pinch: None,
            zoom_motion: None,
        };
        view.valid_center(view.center, view.zoom).then_some(view)
    }

    /// Returns the active viewport physics configuration.
    pub fn physics(&self) -> ViewportPhysicsConfig {
        self.physics
    }

    /// Updates the viewport physics configuration. When `reduced_motion` is enabled, any
    /// in-flight wheel glide, zoom rebound, or inertial pan settles immediately.
    pub fn set_physics(&mut self, config: ViewportPhysicsConfig) {
        self.physics = config;
        if config.reduced_motion {
            self.settle_immediately();
        }
    }

    /// Reports whether inertial pan coasting, wheel zoom glide, or pinch zoom rebound is active.
    pub fn is_animating(&self) -> bool {
        self.zoom_motion.is_some() || self.pan_velocity[0] != 0.0 || self.pan_velocity[1] != 0.0
    }

    /// Reports whether a cursor-anchored pinch session is currently active.
    pub fn is_pinching(&self) -> bool {
        self.pinch.is_some()
    }

    /// Current factor from data units to logical pixels.
    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    /// Current data coordinate at the pane center.
    pub fn center(&self) -> [f64; 2] {
        self.center
    }

    /// Changes the viewport while preserving zoom and center. Rejects changes during a pan.
    pub fn set_pane(&mut self, pane: Rect) -> bool {
        if self.capture.is_some() || !valid_rect(pane) || pane.width == 0.0 || pane.height == 0.0 {
            return false;
        }
        let old = std::mem::replace(&mut self.pane, pane);
        if !self.valid_center(self.center, self.zoom) {
            self.pane = old;
            return false;
        }
        true
    }

    /// Optional bounds on the data coordinate at the pane center.
    pub fn set_pan_bounds(&mut self, bounds: Option<Rect>) -> bool {
        if self.capture.is_some() || bounds.is_some_and(|rect| !valid_rect(rect)) {
            return false;
        }
        let old = std::mem::replace(&mut self.pan_bounds, bounds);
        if !self.set_view(self.center, self.zoom) {
            self.pan_bounds = old;
            return false;
        }
        true
    }

    /// Sets the center and zoom subject to current pan bounds and zoom limits.
    pub fn set_view(&mut self, center: [f64; 2], zoom: f64) -> bool {
        if self.capture.is_some() || !zoom.is_finite() || zoom <= 0.0 {
            return false;
        }
        if self.apply_view(center, zoom) {
            self.pan_velocity = [0.0; 2];
            self.zoom_motion = None;
            true
        } else {
            false
        }
    }

    /// Converts a point in logical pixels to the viewport's data coordinates.
    pub fn screen_to_data(&self, point: [f64; 2]) -> [f64; 2] {
        let pane_center = rect_center(self.pane);
        std::array::from_fn(|axis| {
            self.center[axis] + (point[axis] - pane_center[axis]) / self.zoom
        })
    }

    /// Converts data coordinates to logical pixels in the pane's screen space.
    pub fn data_to_screen(&self, point: [f64; 2]) -> [f64; 2] {
        let pane_center = rect_center(self.pane);
        std::array::from_fn(|axis| {
            (point[axis] - self.center[axis]) * self.zoom + pane_center[axis]
        })
    }

    /// Inclusive pane corners in data coordinates, before any paint rounding.
    pub fn visible_data_bounds(&self) -> [[f64; 2]; 2] {
        let (start, end) = rect_edges(self.pane);
        [start, end].map(|point| self.screen_to_data(point))
    }

    /// The pane in data coordinates, rounded outward to `Rect` precision for culling.
    /// An unrepresentable axis has an infinite extent and a clamped, finite origin.
    pub fn visible_data_rect(&self) -> Rect {
        let axis = |center: f64, size: f32| {
            let half = (f64::from(size) * 0.5) / self.zoom;
            let min = center - half;
            rect_axis(min, center + half).unwrap_or_else(|| {
                let mut start = min.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
                if f64::from(start) > min && start > f32::MIN {
                    start = start.next_down();
                }
                (start, f32::INFINITY)
            })
        };
        let (x, width) = axis(self.center[0], self.pane.width);
        let (y, height) = axis(self.center[1], self.pane.height);
        Rect::new(x, y, width, height)
    }

    /// Projects through an aspect-fit minimap. Points outside either rectangle extrapolate.
    pub fn data_to_minimap(point: [f64; 2], data_bounds: Rect, minimap: Rect) -> Option<[f64; 2]> {
        minimap_projection(point, data_bounds, minimap, false)
    }

    /// Inverse of [`Self::data_to_minimap`]. Letterbox coordinates also extrapolate.
    pub fn minimap_to_data(point: [f64; 2], data_bounds: Rect, minimap: Rect) -> Option<[f64; 2]> {
        minimap_projection(point, data_bounds, minimap, true)
    }

    /// True claims this press. Route only this pointer's motion and matching release to the pane
    /// until the capture ends. A captured drag continues through the pane edge.
    pub fn begin_pan(
        &mut self,
        pointer: PointerId,
        button: PointerButton,
        point: [f64; 2],
        space_held: bool,
    ) -> bool {
        self.begin_pan_for_device(InputDeviceId::DEFAULT, pointer, button, point, space_held)
    }

    /// Begins a pan owned by one physical device and pointer.
    pub fn begin_pan_for_device(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
        point: [f64; 2],
        space_held: bool,
    ) -> bool {
        if self.capture.is_some()
            || !self.contains(point)
            || !(button == PointerButton::Middle || button == PointerButton::Primary && space_held)
        {
            return false;
        }
        self.interrupt_motion(true, true);
        self.capture = Some(PanCapture {
            contact: (device, pointer),
            button,
            start: point,
            center: self.center,
        });
        true
    }

    /// Pointer currently driving the pan gesture, if any.
    pub fn captured_pointer(&self) -> Option<PointerId> {
        self.captured_contact().map(|(_, pointer)| pointer)
    }

    /// Physical device and pointer currently driving the pan gesture, if any.
    pub fn captured_contact(&self) -> Option<(InputDeviceId, PointerId)> {
        self.capture.map(|capture| capture.contact)
    }

    /// Returns whether the motion belongs to the active capture, even at a pan limit.
    pub fn update_pan(&mut self, pointer: PointerId, point: [f64; 2]) -> bool {
        self.update_pan_for_device(InputDeviceId::DEFAULT, pointer, point)
    }

    /// Applies motion only from the device and pointer that own the pan.
    pub fn update_pan_for_device(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        point: [f64; 2],
    ) -> bool {
        let Some(capture) = self.capture_for(device, pointer) else {
            return false;
        };
        self.apply_pan(capture, point);
        true
    }

    fn apply_pan(&mut self, capture: PanCapture, point: [f64; 2]) {
        let center = std::array::from_fn(|axis| {
            capture.center[axis] - (point[axis] - capture.start[axis]) / self.zoom
        });
        self.apply_view(center, self.zoom);
    }

    /// Ends the pan if the given pointer and button own the capture.
    pub fn end_pan(&mut self, pointer: PointerId, button: PointerButton) -> bool {
        self.end_pan_for_device(InputDeviceId::DEFAULT, pointer, button)
    }

    /// Ends the pan only for the owning device, pointer, and button.
    pub fn end_pan_for_device(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
    ) -> bool {
        self.take_pan(device, pointer, button).is_some()
    }

    /// Applies the final position of the owning pointer's matching release.
    pub fn finish_pan(
        &mut self,
        pointer: PointerId,
        button: PointerButton,
        point: [f64; 2],
    ) -> bool {
        self.finish_pan_for_device(InputDeviceId::DEFAULT, pointer, button, point)
    }

    /// Applies the final position only for the owning device, pointer, and button.
    pub fn finish_pan_for_device(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
        point: [f64; 2],
    ) -> bool {
        let Some(capture) = self.take_pan(device, pointer, button) else {
            return false;
        };
        self.apply_pan(capture, point);
        true
    }

    fn capture_for(&self, device: InputDeviceId, pointer: PointerId) -> Option<PanCapture> {
        self.capture
            .filter(|capture| capture.contact == (device, pointer))
    }

    fn take_pan(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
    ) -> Option<PanCapture> {
        self.capture
            .take_if(|capture| capture.contact == (device, pointer) && capture.button == button)
    }

    /// Escape or capture loss restores the center at press time.
    pub fn cancel_pan(&mut self, pointer: PointerId) -> bool {
        self.cancel_pan_for_device(InputDeviceId::DEFAULT, pointer)
    }

    /// Restores the press-time center only for the owning device and pointer.
    pub fn cancel_pan_for_device(&mut self, device: InputDeviceId, pointer: PointerId) -> bool {
        let Some(capture) = self.capture_for(device, pointer) else {
            return false;
        };
        self.center = capture.center;
        self.capture = None;
        true
    }

    /// Zooms about a cursor inside this pane. Pan bounds can constrain the anchored result.
    pub fn zoom_at(&mut self, cursor: [f64; 2], factor: f64) -> bool {
        if self.capture.is_some() || !self.contains(cursor) || !factor.is_finite() || factor <= 0.0
        {
            return false;
        }
        let zoom = (self.zoom * factor).clamp(self.min_zoom, self.max_zoom);
        if zoom == self.zoom {
            return true;
        }
        let anchor = self.screen_to_data(cursor);
        let pane_center = rect_center(self.pane);
        let center =
            std::array::from_fn(|axis| anchor[axis] - (cursor[axis] - pane_center[axis]) / zoom);
        self.apply_view(center, zoom)
    }

    /// Takes a wheel delta in logical pixels, positive for zooming in.
    pub fn zoom_wheel(&mut self, cursor: [f64; 2], delta: f64) -> bool {
        let gain = if self.physics.wheel_zoom_sensitivity.is_finite()
            && self.physics.wheel_zoom_sensitivity > 0.0
        {
            self.physics.wheel_zoom_sensitivity
        } else {
            0.01
        };
        delta.is_finite() && self.zoom_at(cursor, (delta * gain).clamp(-700.0, 700.0).exp())
    }

    /// Takes the incremental magnification from a routed pinch event using exact-inverse
    /// exponential scaling (`exp(delta)`), avoiding negative scales and asymmetric drift.
    pub fn zoom_pinch(&mut self, cursor: [f64; 2], magnification: f64) -> bool {
        if !magnification.is_finite() {
            return false;
        }
        let sensitivity =
            if self.physics.pinch_sensitivity.is_finite() && self.physics.pinch_sensitivity > 0.0 {
                self.physics.pinch_sensitivity
            } else {
                1.0
            };
        self.zoom_at(
            cursor,
            pinch_magnification_factor(magnification * sensitivity),
        )
    }

    /// Starts a cursor-anchored trackpad pinch session, capturing the focal world point under
    /// `cursor` so simultaneous zoom and focal drift keep the anchor invariant.
    pub fn begin_pinch(&mut self, cursor: [f64; 2]) -> bool {
        if self.capture.is_some() || !self.contains(cursor) {
            return false;
        }
        self.interrupt_motion(true, false);
        self.pinch = Some(PinchSessionState {
            start_center: self.center,
            start_zoom: self.zoom,
            anchor_data: self.screen_to_data(cursor),
            cursor,
            unclamped_log_zoom: self.zoom.ln(),
        });
        true
    }

    /// Advances an active pinch session with updated `cursor` and incremental magnification
    /// `delta`, applying optional rubber-band resistance past `[min_zoom, max_zoom]`.
    pub fn update_pinch(&mut self, cursor: [f64; 2], delta: f64) -> bool {
        let Some(mut pinch) = self.pinch else {
            return false;
        };
        if !cursor.into_iter().all(f64::is_finite) || !delta.is_finite() {
            return false;
        }
        let sensitivity =
            if self.physics.pinch_sensitivity.is_finite() && self.physics.pinch_sensitivity > 0.0 {
                self.physics.pinch_sensitivity
            } else {
                1.0
            };
        pinch.cursor = cursor;
        pinch.unclamped_log_zoom += (delta * sensitivity).clamp(-4.0, 4.0);
        let min_log = self.min_zoom.ln();
        let max_log = self.max_zoom.ln();
        let rb_limit = if self.physics.reduced_motion
            || !self.physics.zoom_rubber_band.is_finite()
            || self.physics.zoom_rubber_band <= 0.0
        {
            0.0
        } else {
            self.physics.zoom_rubber_band.min(1.5)
        };
        let effective_log = if rb_limit == 0.0 {
            pinch.unclamped_log_zoom.clamp(min_log, max_log)
        } else if pinch.unclamped_log_zoom > max_log {
            let over = (pinch.unclamped_log_zoom - max_log) as f32;
            max_log + f64::from(rubber_band(over, rb_limit as f32, 0.55))
        } else if pinch.unclamped_log_zoom < min_log {
            let under = (min_log - pinch.unclamped_log_zoom) as f32;
            min_log - f64::from(rubber_band(under, rb_limit as f32, 0.55))
        } else {
            pinch.unclamped_log_zoom
        };
        let zoom = effective_log.exp();
        let pane_center = rect_center(self.pane);
        let center = std::array::from_fn(|axis| {
            pinch.anchor_data[axis] - (cursor[axis] - pane_center[axis]) / zoom
        });
        if !self.apply_view_with_zoom(center, zoom, false) {
            return false;
        }
        self.pinch = Some(pinch);
        true
    }

    /// Ends an active pinch session, launching a critically damped rebound if zoom overshot
    /// `[min_zoom, max_zoom]` (or snapping immediately when `reduced_motion` is enabled).
    pub fn end_pinch(&mut self) -> bool {
        let Some(pinch) = self.pinch.take() else {
            return false;
        };
        if self.zoom >= self.min_zoom && self.zoom <= self.max_zoom {
            return true;
        }
        let clamped = self.zoom.clamp(self.min_zoom, self.max_zoom);
        if self.physics.reduced_motion {
            let pane_center = rect_center(self.pane);
            let center = std::array::from_fn(|axis| {
                pinch.anchor_data[axis] - (pinch.cursor[axis] - pane_center[axis]) / clamped
            });
            self.apply_view(center, clamped);
            self.zoom_motion = None;
        } else {
            self.zoom_motion = Some(ZoomMotion::Rebound {
                anchor_cursor: pinch.cursor,
                anchor_data: pinch.anchor_data,
                target_log_zoom: clamped.ln(),
                velocity: 0.0,
            });
        }
        true
    }

    /// Cancels an active pinch session and restores the pre-pinch center and zoom.
    pub fn cancel_pinch(&mut self) -> bool {
        let Some(pinch) = self.pinch.take() else {
            return false;
        };
        self.zoom_motion = None;
        self.apply_view(pinch.start_center, pinch.start_zoom)
    }

    /// Applies 1:1 zero-lag trackpad scrolling displacement (`delta` in logical pixels,
    /// positive moving toward +X/+Y content) and launches inertial coasting on `Ended`.
    pub fn pan_trackpad(&mut self, delta: [f64; 2], phase: ScrollPhase, time_ns: u64) -> bool {
        if self.capture.is_some() || !delta.into_iter().all(f64::is_finite) {
            return false;
        }
        match phase {
            ScrollPhase::Started => {
                self.interrupt_motion(true, false);
                self.velocity_tracker.record(delta, time_ns);
                self.pan_by_logical(delta)
            }
            ScrollPhase::Moved => {
                self.pan_velocity = [0.0; 2];
                if self.zoom_motion.is_some() {
                    self.settle_or_cancel_zoom_motion();
                }
                self.velocity_tracker.record(delta, time_ns);
                self.pan_by_logical(delta)
            }
            ScrollPhase::Ended => {
                if self.zoom_motion.is_some() {
                    self.settle_or_cancel_zoom_motion();
                }
                let moved = if delta != [0.0; 2] {
                    self.velocity_tracker.record(delta, time_ns);
                    self.pan_by_logical(delta)
                } else {
                    true
                };
                if !self.physics.reduced_motion {
                    let v = self.velocity_tracker.velocity(time_ns);
                    let stop = if self.physics.pan_stop_speed.is_finite() {
                        self.physics.pan_stop_speed.max(0.0)
                    } else {
                        8.0
                    };
                    if v[0].hypot(v[1]) > stop {
                        self.pan_velocity = v;
                    }
                }
                self.velocity_tracker.reset();
                moved
            }
            ScrollPhase::Cancelled => {
                self.velocity_tracker.reset();
                self.pan_velocity = [0.0; 2];
                true
            }
        }
    }

    /// Queues a smoothly glided cursor-anchored zoom for discrete mouse wheel notches,
    /// or snaps instantaneously when `reduced_motion` is enabled.
    pub fn zoom_wheel_glided(&mut self, cursor: [f64; 2], delta: f64) -> bool {
        if self.capture.is_some() || !self.contains(cursor) || !delta.is_finite() {
            return false;
        }
        self.pan_velocity = [0.0; 2];
        self.velocity_tracker.reset();
        self.pinch = None;
        if self.zoom < self.min_zoom || self.zoom > self.max_zoom {
            self.settle_out_of_bounds_zoom();
        }
        if self.physics.reduced_motion {
            self.zoom_motion = None;
            return self.zoom_wheel(cursor, delta);
        }
        let gain = if self.physics.wheel_zoom_sensitivity.is_finite()
            && self.physics.wheel_zoom_sensitivity > 0.0
        {
            self.physics.wheel_zoom_sensitivity
        } else {
            0.01
        };
        let base_log = match self.zoom_motion {
            Some(ZoomMotion::Glide {
                target_log_zoom, ..
            }) => target_log_zoom,
            _ => self.zoom.ln(),
        };
        let prev_velocity = match self.zoom_motion {
            Some(ZoomMotion::Glide { velocity, .. }) => velocity,
            _ => 0.0,
        };
        let next_log = (base_log + (delta * gain).clamp(-4.0, 4.0))
            .clamp(self.min_zoom.ln(), self.max_zoom.ln());
        if (next_log - self.zoom.ln()).abs() < 1e-6 && prev_velocity.abs() < 1e-4 {
            self.zoom_motion = None;
            return true;
        }
        self.zoom_motion = Some(ZoomMotion::Glide {
            anchor_cursor: cursor,
            anchor_data: self.screen_to_data(cursor),
            target_log_zoom: next_log,
            velocity: prev_velocity,
        });
        true
    }

    /// Advances inertial trackpad pan coasting, discrete wheel zoom glide, and pinch zoom
    /// rebound by `dt_secs` with zero heap allocations. Returns `true` while motion remains
    /// active and `false` once settled (`WakeDemand::Parked`).
    pub fn tick(&mut self, dt_secs: f64) -> bool {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return self.is_animating();
        }
        if self.physics.reduced_motion {
            self.settle_immediately();
            return false;
        }
        if self.pan_velocity != [0.0; 2] {
            let decay = if self.physics.pan_decay.is_finite() && self.physics.pan_decay > 0.0 {
                self.physics.pan_decay
            } else {
                7.5
            };
            let stop = if self.physics.pan_stop_speed.is_finite() {
                self.physics.pan_stop_speed.max(0.0)
            } else {
                8.0
            };
            let factor = (-decay * dt_secs).exp();
            let scale = (1.0 - factor) / decay;
            let disp = [self.pan_velocity[0] * scale, self.pan_velocity[1] * scale];
            let before = self.center;
            if !self.pan_by_logical(disp) {
                self.pan_velocity = [0.0; 2];
            } else {
                let mut next_v = [self.pan_velocity[0] * factor, self.pan_velocity[1] * factor];
                for axis in 0..2 {
                    if disp[axis] != 0.0 && (self.center[axis] - before[axis]).abs() < 1e-12 {
                        next_v[axis] = 0.0;
                    }
                }
                if next_v[0].hypot(next_v[1]) < stop {
                    self.pan_velocity = [0.0; 2];
                } else {
                    self.pan_velocity = next_v;
                }
            }
        }
        if let Some(motion) = self.zoom_motion {
            let (omega, anchor_cursor, anchor_data, target_log_zoom, velocity, is_rebound) =
                match motion {
                    ZoomMotion::Glide {
                        anchor_cursor,
                        anchor_data,
                        target_log_zoom,
                        velocity,
                    } => (
                        self.physics.wheel_glide_response,
                        anchor_cursor,
                        anchor_data,
                        target_log_zoom,
                        velocity,
                        false,
                    ),
                    ZoomMotion::Rebound {
                        anchor_cursor,
                        anchor_data,
                        target_log_zoom,
                        velocity,
                    } => (
                        self.physics.zoom_rebound_response,
                        anchor_cursor,
                        anchor_data,
                        target_log_zoom,
                        velocity,
                        true,
                    ),
                };
            let omega = if omega.is_finite() && omega > 0.0 {
                omega
            } else {
                24.0
            };
            let x0 = self.zoom.ln() - target_log_zoom;
            let (x_next, v_next) = critical_spring_step(omega, x0, velocity, dt_secs);
            let pane_center = rect_center(self.pane);
            if !x_next.is_finite()
                || !v_next.is_finite()
                || (x_next.abs() < 1e-4 && v_next.abs() < 1e-3)
            {
                let target_zoom = target_log_zoom.exp().clamp(self.min_zoom, self.max_zoom);
                let center = std::array::from_fn(|axis| {
                    anchor_data[axis] - (anchor_cursor[axis] - pane_center[axis]) / target_zoom
                });
                let _ = self.apply_view(center, target_zoom);
                self.zoom_motion = None;
            } else {
                let next_zoom = (target_log_zoom + x_next).exp();
                let center = std::array::from_fn(|axis| {
                    anchor_data[axis] - (anchor_cursor[axis] - pane_center[axis]) / next_zoom
                });
                if self.apply_view_with_zoom(center, next_zoom, !is_rebound) {
                    self.zoom_motion = Some(if is_rebound {
                        ZoomMotion::Rebound {
                            anchor_cursor,
                            anchor_data,
                            target_log_zoom,
                            velocity: v_next,
                        }
                    } else {
                        ZoomMotion::Glide {
                            anchor_cursor,
                            anchor_data,
                            target_log_zoom,
                            velocity: v_next,
                        }
                    });
                } else {
                    // View precision or bounds rejected the intermediate step: try snapping to the
                    // target once, otherwise keep the last valid view and stop animating so tick()
                    // always converges to Parked.
                    let target_zoom = target_log_zoom.exp().clamp(self.min_zoom, self.max_zoom);
                    let target_center = std::array::from_fn(|axis| {
                        anchor_data[axis] - (anchor_cursor[axis] - pane_center[axis]) / target_zoom
                    });
                    let _ = self.apply_view(target_center, target_zoom);
                    self.zoom_motion = None;
                }
            }
        }
        self.is_animating()
    }

    /// Centralized viewport motion interruption: stops inertial pan coasting, settles any
    /// out-of-bounds rubber-band zoom around its anchor, cancels stale glide targets, and
    /// optionally terminates an active pinch session.
    fn interrupt_motion(&mut self, cancel_zoom: bool, clear_pinch: bool) {
        self.pan_velocity = [0.0; 2];
        self.velocity_tracker.reset();
        if cancel_zoom {
            self.settle_or_cancel_zoom_motion();
        }
        if clear_pinch {
            self.pinch = None;
        }
        if self.zoom < self.min_zoom || self.zoom > self.max_zoom {
            self.settle_out_of_bounds_zoom();
        }
    }

    fn settle_or_cancel_zoom_motion(&mut self) {
        if matches!(self.zoom_motion, Some(ZoomMotion::Rebound { .. }))
            || self.zoom < self.min_zoom
            || self.zoom > self.max_zoom
        {
            self.settle_out_of_bounds_zoom();
        } else {
            self.zoom_motion = None;
        }
    }

    fn settle_out_of_bounds_zoom(&mut self) {
        let clamped = self.zoom.clamp(self.min_zoom, self.max_zoom);
        let (anchor_cursor, anchor_data) = match self.zoom_motion.take() {
            Some(
                ZoomMotion::Rebound {
                    anchor_cursor,
                    anchor_data,
                    ..
                }
                | ZoomMotion::Glide {
                    anchor_cursor,
                    anchor_data,
                    ..
                },
            ) => (anchor_cursor, anchor_data),
            None => match self.pinch {
                Some(pinch) => (pinch.cursor, pinch.anchor_data),
                None => (rect_center(self.pane), self.center),
            },
        };
        if self.zoom < self.min_zoom || self.zoom > self.max_zoom {
            let pane_center = rect_center(self.pane);
            let center = std::array::from_fn(|axis| {
                anchor_data[axis] - (anchor_cursor[axis] - pane_center[axis]) / clamped
            });
            let _ = self.apply_view(center, clamped);
        }
    }

    fn settle_immediately(&mut self) {
        self.pan_velocity = [0.0; 2];
        self.velocity_tracker.reset();
        if let Some(motion) = self.zoom_motion.take() {
            let (anchor_cursor, anchor_data, target_log_zoom) = match motion {
                ZoomMotion::Glide {
                    anchor_cursor,
                    anchor_data,
                    target_log_zoom,
                    ..
                }
                | ZoomMotion::Rebound {
                    anchor_cursor,
                    anchor_data,
                    target_log_zoom,
                    ..
                } => (anchor_cursor, anchor_data, target_log_zoom),
            };
            let target_zoom = target_log_zoom.exp().clamp(self.min_zoom, self.max_zoom);
            let pane_center = rect_center(self.pane);
            let center = std::array::from_fn(|axis| {
                anchor_data[axis] - (anchor_cursor[axis] - pane_center[axis]) / target_zoom
            });
            let _ = self.apply_view(center, target_zoom);
        } else if self.zoom < self.min_zoom || self.zoom > self.max_zoom {
            self.settle_out_of_bounds_zoom();
        }
    }

    fn pan_by_logical(&mut self, delta: [f64; 2]) -> bool {
        let center = std::array::from_fn(|axis| self.center[axis] + delta[axis] / self.zoom);
        self.apply_view_with_zoom(center, self.zoom, self.pinch.is_none())
    }

    /// Fits nonempty bounds in the pane with padding per edge. A point centers at the current
    /// zoom. `None`, invalid bounds, or padding that leaves no content area leave the view intact.
    pub fn fit_to_bounds(&mut self, data_bounds: Option<Rect>, padding: f64) -> bool {
        let Some(bounds) = data_bounds.filter(|&rect| valid_rect(rect)) else {
            return false;
        };
        let size = [f64::from(self.pane.width), f64::from(self.pane.height)];
        let available = size.map(|length| length - 2.0 * padding);
        if !padding.is_finite() || padding < 0.0 || available.iter().any(|&length| length <= 0.0) {
            return false;
        }
        let mut zoom = match (bounds.width, bounds.height) {
            (0.0, 0.0) => self.zoom,
            (0.0, height) => available[1] / f64::from(height),
            (width, 0.0) => available[0] / f64::from(width),
            (width, height) => {
                (available[0] / f64::from(width)).min(available[1] / f64::from(height))
            }
        };
        zoom = zoom.clamp(self.min_zoom, self.max_zoom);
        self.set_view(rect_center(bounds), zoom)
    }

    /// Call for a routed, unmodified key press while this pane owns keyboard focus.
    pub fn fit_on_key(&mut self, key: &KeyCode, bounds: Option<Rect>, padding: f64) -> bool {
        matches!(key, KeyCode::Character(text) if text.eq_ignore_ascii_case("f"))
            && self.fit_to_bounds(bounds, padding)
    }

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

    fn contains(&self, point: [f64; 2]) -> bool {
        let (start, end) = rect_edges(self.pane);
        (0..2).all(|axis| point[axis] >= start[axis] && point[axis] < end[axis])
    }

    fn valid_center(&self, center: [f64; 2], zoom: f64) -> bool {
        let lengths = [self.pane.width, self.pane.height].map(f64::from);
        let screen_origin = [self.pane.x, self.pane.y].map(f64::from);
        (0..2).all(|axis| {
            let length = lengths[axis];
            let pixel = length.min(1.0);
            let screen_edge = screen_origin[axis]
                .abs()
                .max((screen_origin[axis] + length).abs());
            let data_edge = center[axis].abs() + (length * 0.5) / zoom;
            data_edge.is_finite()
                && pixel > screen_edge.next_up() - screen_edge
                && pixel / zoom > data_edge.next_up() - data_edge
        })
    }

    fn apply_view(&mut self, center: [f64; 2], zoom: f64) -> bool {
        self.apply_view_with_zoom(center, zoom, true)
    }

    fn apply_view_with_zoom(&mut self, mut center: [f64; 2], zoom: f64, clamp_zoom: bool) -> bool {
        let zoom = if clamp_zoom {
            zoom.clamp(self.min_zoom, self.max_zoom)
        } else {
            zoom
        };
        if !zoom.is_finite() || zoom <= 0.0 || !center.into_iter().all(f64::is_finite) {
            return false;
        }
        if let Some(bounds) = self.pan_bounds {
            let (min, max) = rect_edges(bounds);
            center = std::array::from_fn(|axis| center[axis].clamp(min[axis], max[axis]));
        }
        if !self.valid_center(center, zoom) {
            return false;
        }
        self.center = center;
        self.zoom = zoom;
        true
    }
}

fn critical_spring_step(omega: f64, x0: f64, v0: f64, dt: f64) -> (f64, f64) {
    let decay = (-omega * dt).exp();
    let c1 = x0;
    let c2 = v0 + omega * x0;
    let x = (c1 + c2 * dt) * decay;
    let v = (c2 - omega * (c1 + c2 * dt)) * decay;
    (x, v)
}

fn minimap_projection(point: Wide, data: Rect, minimap: Rect, inverse: bool) -> Option<Wide> {
    if ![data, minimap]
        .into_iter()
        .all(|rect| valid_rect(rect) && rect.width > 0.0 && rect.height > 0.0)
    {
        return None;
    }
    let scale = (f64::from(minimap.width) / f64::from(data.width))
        .min(f64::from(minimap.height) / f64::from(data.height));
    let point = if inverse {
        offset(
            rect_center(data),
            sub(point, rect_center(minimap)),
            1.0 / scale,
        )
    } else {
        offset(rect_center(minimap), sub(point, rect_center(data)), scale)
    };
    point.into_iter().all(f64::is_finite).then_some(point)
}

fn rect_edges(rect: Rect) -> ([f64; 2], [f64; 2]) {
    let min = [f64::from(rect.x), f64::from(rect.y)];
    (
        min,
        [
            min[0] + f64::from(rect.width),
            min[1] + f64::from(rect.height),
        ],
    )
}

fn rect_center(rect: Rect) -> [f64; 2] {
    let (min, max) = rect_edges(rect);
    std::array::from_fn(|axis| min[axis].midpoint(max[axis]))
}

fn valid_rect(rect: Rect) -> bool {
    [rect.x, rect.y, rect.width, rect.height]
        .into_iter()
        .all(f32::is_finite)
        && rect.width >= 0.0
        && rect.height >= 0.0
}

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

fn coordinate_spacing(start: f64, end: f64) -> f64 {
    let edge = start.abs().max(end.abs()).min(f64::MAX);
    if edge == f64::MAX {
        edge - edge.next_down()
    } else {
        edge.next_up() - edge
    }
}

fn nice_step(desired: f64) -> f64 {
    let power = 10.0_f64.powi(desired.log10().floor() as i32);
    [1.0, 2.0, 5.0, 10.0]
        .map(|factor| factor * power)
        .into_iter()
        .find(|&step| step >= desired)
        .unwrap_or(f64::INFINITY)
}

fn tick_label(data: f64, step: f64) -> String {
    let decimals = (-step.log10().floor()).max(0.0) as usize;
    if data != 0.0 && (decimals > 8 || data.abs() >= 1e9) {
        format!("{data:e}")
    } else {
        format!("{data:.width$}", width = decimals.min(8))
    }
}
