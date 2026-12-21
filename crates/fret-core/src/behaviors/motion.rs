//! Retained motion on host-supplied clocks.

mod curve;
mod easing;
mod exit;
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
pub use spring::{DragSpring, DragSpring2D, DragSpringConfig, SpringState, rubber_band};
pub(crate) use state::MotionState;
use state::{AnimationPlayer, AnimationSlot, Sample};
pub use timeline::{Animation, AnimationDirection, AnimationFill, AnimationIterations};
