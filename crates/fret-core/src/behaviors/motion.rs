//! Retained motion on host-supplied clocks.

mod curve;
mod easing;
mod exit;
pub(super) use exit::ExitStart;
mod flip;
mod frame;
mod keyframe;
mod marker;
mod material;
mod playback;
mod player;
mod property;
mod sample;
mod spring;
mod state;
mod timeline;
mod transition;

#[cfg(test)]
mod tests;

use super::finite;
pub use curve::{CurveTrack, MotionSample};
pub use easing::{Curve, TransitionSpec};
pub use flip::{FlipState, PaintFlip};
pub use keyframe::{KeyframeError, KeyframeTrack};
pub use marker::{AnimationMarker, MarkerEvent};
pub use material::MaterialParam;
pub use property::MotionProperty;
use property::{mix, scalar, valid_duration};
pub use spring::{
    DragSpring, DragSpring2D, DragSpringConfig, IOS_RUBBER_BAND_CONSTANT, SpringSpec, SpringState,
    USE_GESTURE_RUBBER_BAND_CONSTANT, bounce_to_damping_ratio, overdamped_freq_scale, rubber_band,
    rubber_band_2d, rubber_band_if_out_of_bounds, rubber_band_inverse,
};
pub(crate) use state::MotionState;
use state::{AnimationPlayer, AnimationSlot, Sample};
pub use timeline::{Animation, AnimationDirection, AnimationFill, AnimationIterations};
pub(crate) use transition::TransitionSnap;
