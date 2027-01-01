//! Timing curves and the cubic Bézier solver used by transitions and keyframes.

use super::{SpringState, finite, spring};
use crate::tree::records;

records! {
    #[derive(Clone, Copy, PartialEq)]
    /// Maps normalized segment time to interpolation progress.
    pub enum Curve {
        /// Interpolates at a constant rate.
        Linear,
        /// Cubic Bézier control points `(x1, y1, x2, y2)` between `(0, 0)` and `(1, 1)`.
        CubicBezier(f32, f32, f32, f32),
        /// Samples a damped oscillator over the segment duration.
        Spring {
            /// Undamped period in seconds.
            response: f32,
            /// Ratio to critical damping, where `1` is critically damped.
            damping: f32,
        },
        /// A nonzero step count and whether the first jump occurs at the start.
        Steps(u16, bool),
    }
    #[derive(Clone, Copy, PartialEq)]
    /// Timing for an implicit property transition or one sampled segment.
    pub struct TransitionSpec {
        pub(crate) duration: f32,
        pub(crate) curve: Curve,
    }
}

impl TransitionSpec {
    /// Pairs a duration in seconds with its easing curve.
    pub const fn new(duration: f32, curve: Curve) -> Self {
        Self { duration, curve }
    }

    /// Duration in seconds.
    pub const fn duration(&self) -> f32 {
        self.duration
    }

    /// Easing applied between the old and new values.
    pub const fn curve(&self) -> Curve {
        self.curve
    }

    /// Sets the transition duration in seconds.
    #[must_use]
    pub const fn with_duration(mut self, duration: f32) -> Self {
        self.duration = duration;
        self
    }

    /// Sets the curve.
    #[must_use]
    pub const fn with_curve(mut self, curve: Curve) -> Self {
        self.curve = curve;
        self
    }
}

impl Curve {
    /// Builds a spring curve from Motion / SwiftUI perceptual `(visual_duration, bounce)`.
    pub fn spring_from_visual_duration(visual_duration: f32, bounce: f32) -> Self {
        spring::SpringSpec::from_visual_duration_bounce(visual_duration, bounce).to_curve()
    }

    /// Checks that easing parameters are valid for an authored keyframe segment.
    pub fn is_valid(self) -> bool {
        match self {
            Self::Linear => true,
            Self::CubicBezier(x1, y1, x2, y2) => {
                [x1, x2].into_iter().all(|x| (0.0..=1.0).contains(&x))
                    && y1.is_finite()
                    && y2.is_finite()
            }
            Self::Spring { response, damping } => {
                spring::Oscillator::new(response, damping).is_some()
            }
            Self::Steps(count, _) => count != 0,
        }
    }

    /// Samples normalized progress using a one-second segment.
    pub fn sample(self, progress: f32) -> f32 {
        self.sample_with_duration(progress, 1.0)
    }

    /// Samples a segment. Springs use elapsed seconds and settle exactly at the end.
    pub fn sample_with_duration(self, progress: f32, duration: f32) -> f32 {
        let p = progress.max(0.0);
        if p >= 1.0 {
            return 1.0;
        }
        let sample = match self {
            Self::Linear => p,
            Self::CubicBezier(..) if p == 0.0 => 0.0,
            Self::CubicBezier(x1, y1, x2, y2) => cubic_value(cubic_parameter(p, x1, x2), y1, y2),
            Self::Spring { response, damping } => {
                let mut spring = SpringState::new(0.0, 1.0);
                spring.advance(p * duration, response, damping);
                spring.pos
            }
            Self::Steps(count, jump_start) => {
                let steps = f32::from(count.max(1));
                ((p * steps).floor() + if jump_start { 1.0 } else { 0.0 }) / steps
            }
        };
        if sample.is_finite() { sample } else { p }
    }

    pub(super) fn slope_at(self, progress: f32) -> f32 {
        match self {
            Self::Linear => 1.0,
            Self::CubicBezier(x1, y1, x2, y2) => {
                let [x1, x2] = [x1, x2].map(|x| x.clamp(0.0, 1.0));
                if progress == 0.0 {
                    return if x1 != 0.0 {
                        y1 / x1
                    } else if y1 != 0.0 {
                        f32::INFINITY.copysign(y1)
                    } else if x2 != 0.0 {
                        y2 / x2
                    } else if y2 != 0.0 {
                        f32::INFINITY.copysign(y2)
                    } else {
                        1.0
                    };
                }
                let t = cubic_parameter(progress, x1, x2);
                let slope = |a, b| {
                    let u = 1.0 - t;
                    u * u * a + 2.0 * u * t * (b - a) + t * t * (1.0 - b)
                };
                finite(slope(y1, y2) / slope(x1, x2))
            }
            _ => 0.0,
        }
    }

    pub(super) fn monotone(self) -> bool {
        match self {
            Self::Linear | Self::Steps(..) => true,
            Self::CubicBezier(_, y1, _, y2) => 0.0 <= y1 && y1 <= y2 && y2 <= 1.0,
            Self::Spring { damping, .. } => damping >= 1.0,
        }
    }
}

pub(super) fn cubic_value(t: f32, a: f32, b: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * u * t * (u * a + t * b) + t * t * t
}

pub(super) fn cubic_parameter(progress: f32, x1: f32, x2: f32) -> f32 {
    if progress == 0.0 {
        return 0.0;
    }
    let [x1, x2] = [x1, x2].map(|x| x.clamp(0.0, 1.0));
    const CELL: f32 = 1.0 / 65536.0;
    let estimate = || {
        let mut t = progress;
        for _ in 0..4 {
            let u = 1.0 - t;
            let slope = 3.0 * (u * u * x1 + 2.0 * u * t * (x2 - x1) + t * t * (1.0 - x2));
            // In nearly flat regions, float rounding can span several cells of the search grid.
            if slope <= 0.03 {
                return None;
            }
            let step = (cubic_value(t, x1, x2) - progress) / slope;
            t -= step;
            if !(0.0..1.0).contains(&t) {
                return None;
            }
            if step.abs() < CELL * 0.25 {
                break;
            }
        }
        // Check the original dyadic bracket to retain the exact legacy sample, including ties.
        let edge = (t / CELL).round() * CELL;
        let (lo, hi) = if cubic_value(edge, x1, x2) < progress {
            (edge, edge + CELL)
        } else {
            (edge - CELL, edge)
        };
        (lo >= 0.0
            && hi <= 1.0
            && if hi == edge {
                cubic_value(lo, x1, x2) < progress
            } else {
                cubic_value(hi, x1, x2) >= progress
            })
        .then_some(lo.midpoint(hi))
    };
    if let Some(t) = estimate() {
        return t;
    }
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..16 {
        let t = lo.midpoint(hi);
        if cubic_value(t, x1, x2) < progress {
            lo = t;
        } else {
            hi = t;
        }
    }
    lo.midpoint(hi)
}
