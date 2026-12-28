//! Validated stops, per-segment easing and interpolation from interrupted samples.

use super::property::mix;
use super::state::Sample;
use super::{Curve, MotionProperty, TransitionSpec};
use crate::layout::{CalcLengths, Length, ViewportMetrics};
use crate::tree::records;
use crate::{NodeId, UiTree, UiValue};
use thiserror::Error;

#[derive(Clone, Copy)]
pub(super) struct SampleBounds {
    size: [f32; 2],
    viewport: ViewportMetrics,
}

impl SampleBounds {
    pub(super) fn for_node(tree: &UiTree, id: NodeId) -> Self {
        let size = tree
            .local_bounds(id)
            .map_or([0.; 2], |r| [r.width, r.height]);
        Self {
            size,
            viewport: tree
                .layout_view(id)
                .unwrap_or_else(|| ViewportMetrics::new(size)),
        }
    }
}

records! {
    #[derive(Clone, PartialEq)]
    /// Validated keyframes for one paint property, with optional per-stop easing.
    pub struct KeyframeTrack {
        pub(super) property: MotionProperty,
        /// Ordered offsets in `0..=1`, with paint-only values.
        pub(super) frames: Vec<(f32, UiValue)>,
        pub(super) relative: bool,
        stop_curves: Option<Box<[Option<Curve>]>>,
    }
}

/// Validation failure when constructing a track or assigning per-stop easing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum KeyframeError {
    /// The track is empty or its offsets are unordered, non-finite, or out of range.
    #[error("keyframes require finite, strictly increasing offsets in 0..=1")]
    InvalidOffsets,
    /// A custom material value is incompatible with its parameter's type.
    #[error("keyframe value does not match the material parameter type")]
    InvalidMaterialValue,
    /// The offset supplied for a curve override has no stop.
    #[error("no keyframe exists at the given offset")]
    MissingStop,
    /// A curve has invalid control points, spring coefficients, or step count.
    #[error("invalid keyframe curve")]
    InvalidCurve,
}

pub(super) struct KeyframeSegment {
    start: f32,
    pub(super) end: f32,
    from: Sample,
    pub(super) to: Sample,
    pub(super) curve: Curve,
}

impl KeyframeSegment {
    fn sample(&self, at: f32, duration: f32) -> Sample {
        if at <= self.start || self.start == self.end {
            return self.from;
        }
        let span = self.end - self.start;
        mix(
            self.from,
            self.to,
            self.curve
                .sample_with_duration((at - self.start) / span, duration * span),
        )
    }
}

impl KeyframeTrack {
    /// Builds a track from one or more strictly increasing offsets in `0..=1`.
    ///
    /// # Errors
    ///
    /// Returns [`KeyframeError::InvalidOffsets`] for malformed stops or
    /// [`KeyframeError::InvalidMaterialValue`] for an incompatible material value.
    pub fn new(
        property: MotionProperty,
        frames: Vec<(f32, UiValue)>,
    ) -> Result<Self, KeyframeError> {
        if frames.is_empty()
            || frames
                .iter()
                .any(|(offset, _)| !(0.0..=1.0).contains(offset))
            || frames.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        {
            return Err(KeyframeError::InvalidOffsets);
        }
        if let MotionProperty::MaterialParam(param) = property
            && frames.iter().any(|(_, value)| !param.accepts(value))
        {
            return Err(KeyframeError::InvalidMaterialValue);
        }
        let relative = matches!(
            property,
            MotionProperty::TranslateX | MotionProperty::TranslateY
        ) && frames.iter().any(|(_, v)| {
            matches!(v, UiValue::Length(Length::Percent(_))) || CalcLengths::is_expression(v)
        });
        Ok(Self {
            relative,
            property,
            frames,
            stop_curves: None,
        })
    }

    /// Returns the channel affected by these keyframes.
    pub fn property(&self) -> MotionProperty {
        self.property
    }

    /// Borrows the normalized stops and authored values in playback order.
    pub fn frames(&self) -> &[(f32, UiValue)] {
        &self.frames
    }

    /// Overrides the curve of the segment leaving the given stop.
    pub fn with_stop_curve(mut self, offset: f32, curve: Curve) -> Result<Self, KeyframeError> {
        if !curve.is_valid() {
            return Err(KeyframeError::InvalidCurve);
        }
        let index = self
            .frames
            .iter()
            .position(|(at, _)| *at == offset)
            .ok_or(KeyframeError::MissingStop)?;
        self.stop_curves
            .get_or_insert_with(|| vec![None; self.frames.len()].into_boxed_slice())[index] =
            Some(curve);
        Ok(self)
    }

    /// Samples the authored track without a playhead, fill, or lifecycle events.
    pub fn sample_at(&self, progress: f32, timing: TransitionSpec) -> Option<[f32; 4]> {
        progress.is_finite().then_some(())?;
        self.sample(progress.clamp(0.0, 1.0), timing, None, None)
    }

    pub(super) fn stop_curve(&self, index: usize, fallback: Curve) -> Curve {
        self.stop_curves
            .as_ref()
            .and_then(|curves| curves[index])
            .unwrap_or(fallback)
    }

    fn value(&self, value: &UiValue, bounds: Option<SampleBounds>) -> Option<Sample> {
        if self.relative
            && let Some(bounds) = bounds
        {
            let basis = bounds.size[usize::from(self.property == MotionProperty::TranslateY)];
            let px = match value {
                UiValue::Length(Length::Percent(part)) => basis * (*part / 100.),
                UiValue::List(_) => CalcLengths::resolve_encoded(value, bounds.viewport, basis)?,
                _ => return self.property.value(value),
            };
            return px.is_finite().then_some([px, 0., 0., 0.]);
        }
        self.property.value(value)
    }

    pub(super) fn sample(
        &self,
        at: f32,
        timing: TransitionSpec,
        initial: Option<Sample>,
        bounds: Option<SampleBounds>,
    ) -> Option<Sample> {
        Some(
            self.segment(at, timing.curve, initial, bounds)?
                .sample(at, timing.duration),
        )
    }

    pub(super) fn segment(
        &self,
        at: f32,
        fallback: Curve,
        initial: Option<Sample>,
        bounds: Option<SampleBounds>,
    ) -> Option<KeyframeSegment> {
        let next = self.frames.partition_point(|(time, _)| *time <= at);
        let index = next.saturating_sub(1);
        let (start, from) = self.frames.get(index)?;
        let from = self.value(from, bounds)?;
        if let Some(initial) = initial {
            if next == 0 {
                return Some(KeyframeSegment {
                    start: 0.0,
                    end: *start,
                    from: initial,
                    to: from,
                    curve: fallback,
                });
            }
            if *start == 0.0 && self.frames.len() == 1 {
                return Some(KeyframeSegment {
                    start: 0.0,
                    end: 1.0,
                    from: initial,
                    to: from,
                    curve: self.stop_curve(index, fallback),
                });
            }
        }
        if next == 0 {
            return Some(KeyframeSegment {
                start: 0.0,
                end: *start,
                from,
                to: from,
                curve: Curve::Linear,
            });
        }
        let from = if next == 1 && *start == 0.0 && self.frames.len() > 1 {
            initial.unwrap_or(from)
        } else {
            from
        };
        let (end, to, curve) = if let Some((end, to)) = self.frames.get(next) {
            (
                *end,
                self.value(to, bounds)?,
                self.stop_curve(index, fallback),
            )
        } else {
            (1.0, from, Curve::Linear)
        };
        Some(KeyframeSegment {
            start: *start,
            end,
            from,
            to,
            curve,
        })
    }

    pub(super) fn sample_from_end(
        &self,
        at: f32,
        timing: TransitionSpec,
        initial: Sample,
        bounds: Option<SampleBounds>,
    ) -> Option<Sample> {
        let ((end, last), previous) = self.frames.split_last()?;
        if *end < 1.0 && at > *end {
            let span = 1.0 - end;
            let curve = self.stop_curve(previous.len(), timing.curve);
            return Some(mix(
                self.value(last, bounds)?,
                initial,
                curve.sample_with_duration((at - end) / span, timing.duration * span),
            ));
        }
        if *end == 1.0 {
            if at == 1.0 {
                return Some(initial);
            }
            let (start, from) = previous
                .last()
                .map_or((0.0, last), |(start, from)| (*start, from));
            if at > start {
                let curve = previous
                    .len()
                    .checked_sub(1)
                    .map_or(timing.curve, |index| self.stop_curve(index, timing.curve));
                let span = end - start;
                return Some(mix(
                    self.value(from, bounds)?,
                    initial,
                    curve.sample_with_duration((at - start) / span, timing.duration * span),
                ));
            }
        }
        self.sample(at, timing, None, bounds)
    }
}
