//! Shared affine time projection and a frame-aligned ruler.

use std::ops::Range;

use fret_canvas::AxisTransform;
use smol_str::SmolStr;

/// Upper bound on marks emitted for one ruler projection.
pub const MAX_RULER_TICKS: usize = 512;
pub(crate) const MIN_ZOOM: f64 = 1e-6;
pub(crate) const MAX_ZOOM: f64 = 1e9;

/// Ordered interval in timeline seconds with finite duration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeRange {
    start: f64,
    end: f64,
}

impl TimeRange {
    /// Accepts equal endpoints but rejects reversed or nonfinite spans.
    pub fn new(start: f64, end: f64) -> Option<Self> {
        (start <= end && (end - start).is_finite()).then_some(Self { start, end })
    }

    /// Earlier endpoint in seconds.
    pub fn start(self) -> f64 {
        self.start
    }

    /// Later endpoint in seconds.
    pub fn end(self) -> f64 {
        self.end
    }

    /// Elapsed seconds between the endpoints.
    pub fn duration(self) -> f64 {
        self.end - self.start
    }
}

/// Frame frequency used for ruler labels and grid snapping.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum FrameRate {
    /// Use 24 frames per second.
    Fps24,
    /// Use 30 frames per second by default.
    #[default]
    Fps30,
    /// Use 60 frames per second.
    Fps60,
    /// Use a positive finite frame frequency, falling back to 30 otherwise.
    Custom(f64),
}

impl FrameRate {
    /// An invalid custom rate uses 30 frames per second.
    pub fn fps(self) -> f64 {
        match self {
            Self::Fps24 => 24.0,
            Self::Fps60 => 60.0,
            Self::Custom(rate) if rate.is_finite() && rate > 0.0 => rate,
            Self::Fps30 | Self::Custom(_) => 30.0,
        }
    }

    /// Non-drop-frame timecode uses the nearest integral nominal rate for counting.
    pub fn label(self, frame: i64, format: RulerLabel) -> SmolStr {
        match format {
            RulerLabel::Frames => smol_str::format_smolstr!("{frame}"),
            RulerLabel::Timecode => {
                let nominal = self.fps().round().max(1.0) as u64;
                let sign = if frame < 0 { "-" } else { "" };
                let seconds = frame.unsigned_abs() / nominal;
                let frames = frame.unsigned_abs() % nominal;
                smol_str::format_smolstr!(
                    "{sign}{:02}:{:02}:{frames:02}",
                    seconds / 60,
                    seconds % 60
                )
            }
        }
    }
}

/// Regular time grid used to round edit positions.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum TimeSnapMode {
    /// Keep the input time unchanged.
    #[default]
    None,
    /// Round to the nearest frame at the active rate.
    WholeFrames,
    /// Divide each frame into this many equal parts, with zero disabling snapping.
    SubFrame(u32),
    /// Round to multiples of a positive finite interval in seconds.
    Seconds(f64),
}

/// Magnetic targets in logical screen pixels. An empty set leaves time continuous.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TimelineSnapTargets {
    /// Regular grid that competes with other enabled targets.
    pub grid: TimeSnapMode,
    /// Consider timeline marker positions as snap candidates.
    pub markers: bool,
    /// Consider the current playback cursor as a snap candidate.
    pub playhead: bool,
    /// Consider nearby key times as snap candidates.
    pub neighboring_keys: bool,
    /// Maximum screen distance in pixels, with zero disabling target snapping.
    pub tolerance_px: f64,
}

impl Default for TimelineSnapTargets {
    fn default() -> Self {
        Self {
            grid: TimeSnapMode::None,
            markers: false,
            playhead: false,
            neighboring_keys: false,
            tolerance_px: 6.0,
        }
    }
}

impl TimeSnapMode {
    pub(crate) fn enabled(self) -> bool {
        match self {
            Self::None | Self::SubFrame(0) => false,
            Self::Seconds(step) => step.is_finite() && step > 0.0,
            _ => true,
        }
    }

    /// Zero subdivisions and invalid intervals leave the supplied time unchanged.
    pub fn snap(self, time_secs: f64, rate: FrameRate) -> f64 {
        let frequency = match self {
            Self::None | Self::SubFrame(0) => return time_secs,
            Self::WholeFrames => rate.fps(),
            Self::SubFrame(parts) => rate.fps() * f64::from(parts),
            Self::Seconds(step) => return snap_interval(time_secs, step),
        };
        let snapped = (time_secs * frequency).round() / frequency;
        if snapped.is_finite() {
            snapped + 0.0
        } else {
            time_secs
        }
    }
}

pub(crate) fn snap_interval(value: f64, step: f64) -> f64 {
    if !step.is_finite() || step <= 0.0 {
        return value;
    }
    let snapped = (value / step).round() * step;
    if snapped.is_finite() {
        snapped + 0.0
    } else {
        value
    }
}

/// Text format for major ruler marks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum RulerLabel {
    /// Show non-drop-frame minutes, seconds and frames.
    #[default]
    Timecode,
    /// Show the signed frame number.
    Frames,
}

/// One frame-aligned mark projected onto the horizontal ruler.
#[derive(Debug, Clone, PartialEq)]
pub struct RulerTick {
    pub(crate) time_secs: f64,
    pub(crate) screen_x: f64,
    pub(crate) frame: i64,
    pub(crate) major: bool,
    pub(crate) label: SmolStr,
}

impl RulerTick {
    /// Creates a ruler mark at the supplied frame and screen position.
    pub const fn new(
        time_secs: f64,
        screen_x: f64,
        frame: i64,
        major: bool,
        label: SmolStr,
    ) -> Self {
        Self {
            time_secs,
            screen_x,
            frame,
            major,
            label,
        }
    }

    /// Time represented by the mark in seconds.
    pub const fn time_secs(&self) -> f64 {
        self.time_secs
    }

    /// Horizontal surface coordinate in pixels.
    pub const fn screen_x(&self) -> f64 {
        self.screen_x
    }

    /// Signed frame index at the active frame rate.
    pub const fn frame(&self) -> i64 {
        self.frame
    }

    /// Whether the mark is a primary ruler division.
    pub const fn major(&self) -> bool {
        self.major
    }

    /// Only major ticks carry labels.
    pub const fn label(&self) -> &SmolStr {
        &self.label
    }
}

pub(crate) struct RulerMark {
    pub time_secs: f64,
    pub screen_x: f64,
    pub frame: i64,
    pub major: bool,
}

impl RulerMark {
    pub fn label(&self, rate: FrameRate, format: RulerLabel) -> SmolStr {
        if self.major {
            rate.label(self.frame, format)
        } else {
            SmolStr::default()
        }
    }
}

/// Both panes use surface-local logical pixels and the same horizontal origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeAxisTransform(AxisTransform);

impl Default for TimeAxisTransform {
    fn default() -> Self {
        Self::new(0.0, 100.0)
    }
}

impl TimeAxisTransform {
    /// Sets the time at screen x zero and the bounded horizontal zoom.
    pub fn new(time_at_zero: f64, pixels_per_second: f64) -> Self {
        let origin = if time_at_zero.is_nan() {
            0.0
        } else {
            time_at_zero
        };
        let zoom = if pixels_per_second.is_nan() {
            100.0
        } else {
            pixels_per_second
        };
        Self(AxisTransform::new(origin, zoom, MIN_ZOOM..=MAX_ZOOM).expect("valid time axis"))
    }

    /// Returns the current horizontal scale in pixels per timeline second.
    pub fn pixels_per_second(self) -> f64 {
        self.0.zoom()
    }

    /// Projects timeline seconds to a horizontal pixel coordinate.
    pub fn time_to_screen(self, time_secs: f64) -> f64 {
        self.0.domain_to_screen(time_secs)
    }

    /// Converts a horizontal pixel coordinate back to timeline seconds.
    pub fn screen_to_time(self, screen_x: f64) -> f64 {
        self.0.screen_to_domain(screen_x)
    }

    pub(crate) fn time_delta(self, pixels: f64) -> f64 {
        self.0.domain_delta(pixels)
    }

    /// Moves content by `pixels`, with positive values moving it to the right.
    pub fn pan_by(&mut self, pixels: f64) -> bool {
        self.0.pan_by(pixels)
    }

    /// Keeps the time under `pointer_x` fixed up to the numeric pan limit.
    pub fn zoom_at(&mut self, pointer_x: f64, factor: f64) -> bool {
        self.0.zoom_at(pointer_x, factor)
    }

    /// Fits into the supplied screen interval, respecting the zoom and numeric pan limits.
    /// A zero-duration range prefers the current zoom. Failure leaves the transform unchanged.
    pub fn fit(&mut self, time: TimeRange, screen: Range<f64>) -> bool {
        self.0.fit(time.start..time.end, screen)
    }

    /// Returns the ordered time span covered by a horizontal pixel interval, if valid.
    pub fn visible_time(self, screen: Range<f64>) -> Option<TimeRange> {
        TimeRange::new(
            self.screen_to_time(screen.start),
            self.screen_to_time(screen.end),
        )
    }

    /// Generates frame-aligned marks and major labels up to `MAX_RULER_TICKS`.
    pub fn ruler_ticks(
        self,
        screen: Range<f64>,
        rate: FrameRate,
        labels: RulerLabel,
    ) -> Vec<RulerTick> {
        self.ruler_marks(screen, rate)
            .map(|mark| RulerTick {
                time_secs: mark.time_secs,
                screen_x: mark.screen_x,
                frame: mark.frame,
                major: mark.major,
                label: mark.label(rate, labels),
            })
            .collect()
    }

    pub(crate) fn ruler_marks(
        self,
        screen: Range<f64>,
        rate: FrameRate,
    ) -> impl Iterator<Item = RulerMark> {
        self.0
            .nice_ticks_in_units(screen, 18.0, MAX_RULER_TICKS, rate.fps())
            .filter_map(|tick| {
                (i64::MIN as f64..i64::MAX as f64)
                    .contains(&tick.units)
                    .then_some(RulerMark {
                        time_secs: tick.domain,
                        screen_x: tick.screen,
                        frame: tick.units as i64,
                        major: tick.major,
                    })
            })
    }
}
