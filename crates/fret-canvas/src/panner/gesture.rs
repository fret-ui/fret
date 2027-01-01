use super::ViewPanner;
use fret_core::{
    InputEvent, Modifiers, PINCH_WHEEL_RATIO, ScrollPhase,
    input::{pinch_magnification_factor, wheel_pinch_magnification_factor},
};
use fret_render::Rect;

/// Tests a surface point against a positive, finite pane, **including** the right
/// and bottom edges, as in [`Rect::contains`]. Use [`pane_local_point`] for tiles.
pub fn pane_contains(pane: Rect, [x, y]: [f32; 2]) -> bool {
    pane.width > 0.0
        && pane.height > 0.0
        && (pane.x + pane.width).is_finite()
        && (pane.y + pane.height).is_finite()
        && pane.contains(x, y)
}

/// Converts to finite pane-local coordinates in `[0, width) × [0, height)`.
/// The half-open test runs after subtraction so adjacent tiles do not share an edge.
pub fn pane_local_point(pane: Rect, [x, y]: [f32; 2]) -> Option<[f32; 2]> {
    let local = [x - pane.x, y - pane.y];
    (pane.width.is_finite()
        && pane.height.is_finite()
        && (0.0..pane.width).contains(&local[0])
        && (0.0..pane.height).contains(&local[1]))
    .then_some(local)
}

/// Mapping from routed scroll input to viewport gestures.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ViewportGesturePolicy {
    /// Logical pixels per e-fold of synthetic pinch. Defaults to [`PINCH_WHEEL_RATIO`].
    /// Nonpositive or nonfinite ratios disable synthetic zoom.
    pub wheel_pinch_ratio: f64,
    /// Fold purely vertical Shift+Wheel travel into X. Precision scrolls keep both axes.
    pub shift_wheel_folds_horizontal: bool,
    /// Interpret Ctrl+Wheel and Ctrl+trackpad scroll as anchored zoom before axis folding.
    pub ctrl_wheel_zooms: bool,
}

impl Default for ViewportGesturePolicy {
    fn default() -> Self {
        Self {
            wheel_pinch_ratio: PINCH_WHEEL_RATIO,
            shift_wheel_folds_horizontal: true,
            ctrl_wheel_zooms: true,
        }
    }
}

/// One routed viewport sample. A phase identifies continuous input, and `None`
/// identifies a discrete wheel notch. Anchors stay in surface coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ViewportGesture {
    /// Positive displacement scrolls toward increasing data coordinates.
    Pan {
        /// Logical pixels along X and Y.
        delta: [f32; 2],
        /// Trackpad scroll phase, if present.
        phase: Option<ScrollPhase>,
    },
    /// Cursor-anchored magnification.
    Zoom {
        /// Surface position in logical pixels.
        anchor: [f32; 2],
        /// Incremental multiplicative scale before viewport physics.
        factor: f64,
        /// Native or synthetic pinch phase, if present.
        phase: Option<ScrollPhase>,
        /// Shift or Alt requests the secondary axis on independently zoomable views.
        secondary_axis: bool,
    },
}

/// Decodes an already routed event using [`pane_contains`] and the union of host
/// and event modifiers. Rejects cancelled and nonfinite samples. Continuous input
/// retains zero-delta samples so consumers can track focal drift and end sessions.
pub fn decode_viewport_gesture(
    event: &InputEvent,
    host_modifiers: Modifiers,
    pane: Rect,
    policy: ViewportGesturePolicy,
) -> Option<ViewportGesture> {
    decode(event, host_modifiers, policy, |point| {
        pane_contains(pane, point)
    })
}

fn decode(
    event: &InputEvent,
    host: Modifiers,
    policy: ViewportGesturePolicy,
    contains: impl FnOnce([f32; 2]) -> bool,
) -> Option<ViewportGesture> {
    let (point, mut delta, modifiers, phase) = match *event {
        InputEvent::Pinch {
            position,
            delta,
            phase,
            ..
        } => {
            if phase == ScrollPhase::Cancelled || !delta.is_finite() || !contains(position) {
                return None;
            }
            return Some(ViewportGesture::Zoom {
                anchor: position,
                factor: pinch_magnification_factor(delta),
                phase: Some(phase),
                secondary_axis: host.shift || host.alt,
            });
        }
        InputEvent::Wheel {
            point,
            delta,
            modifiers,
            ..
        } => (point, delta, modifiers, None),
        InputEvent::TrackpadScroll {
            point,
            delta,
            modifiers,
            phase,
            ..
        } => (point, delta, modifiers, Some(phase)),
        _ => return None,
    };
    if phase == Some(ScrollPhase::Cancelled)
        || !delta.into_iter().all(f32::is_finite)
        || !contains(point)
        || (phase.is_none() && delta == [0.0; 2])
    {
        return None;
    }
    let shift = host.shift || modifiers.shift;
    if policy.ctrl_wheel_zooms && (host.ctrl || modifiers.ctrl) {
        let ratio = policy.wheel_pinch_ratio;
        if !ratio.is_finite() || ratio <= 0.0 || (phase.is_none() && delta[1] == 0.0) {
            return None;
        }
        return Some(ViewportGesture::Zoom {
            anchor: point,
            factor: wheel_pinch_magnification_factor(f64::from(delta[1]), ratio),
            phase,
            secondary_axis: shift || host.alt || modifiers.alt,
        });
    }
    if phase.is_none() && policy.shift_wheel_folds_horizontal && shift && delta[0] == 0.0 {
        delta.swap(0, 1);
    }
    Some(ViewportGesture::Pan { delta, phase })
}

impl ViewPanner {
    /// Applies a routed sample using the panner's half-open pane. Returns whether
    /// the sample was handled, including lifecycle changes without visible motion.
    /// Supply monotonic nanoseconds for inertia and advance animations with [`Self::tick`].
    pub fn apply_viewport_gesture(
        &mut self,
        event: &InputEvent,
        host_modifiers: Modifiers,
        time_ns: u64,
        policy: ViewportGesturePolicy,
    ) -> bool {
        if self.capture.is_some() {
            return false;
        }
        let from_scroll = matches!(event, InputEvent::TrackpadScroll { .. });
        // A trailing scroll termination must not cancel a newer native pinch, or vice versa.
        let owns_pinch = self
            .pinch
            .is_some_and(|pinch| pinch.from_scroll == from_scroll);
        let Some(gesture) = decode(event, host_modifiers, policy, |p| {
            self.contains(p.map(f64::from))
        }) else {
            // Even outside the pane, close an existing session without applying bad deltas.
            let phase = match *event {
                InputEvent::Pinch { phase, .. } | InputEvent::TrackpadScroll { phase, .. } => phase,
                _ => return false,
            };
            return match phase {
                ScrollPhase::Cancelled if owns_pinch => self.cancel_pinch(),
                ScrollPhase::Ended if owns_pinch => self.end_pinch(),
                ScrollPhase::Cancelled | ScrollPhase::Ended
                    if from_scroll
                        && (self.velocity_tracker.has_samples()
                            || self.pan_velocity != [0.0; 2]) =>
                {
                    self.pan_trackpad([0.0; 2], phase, time_ns)
                }
                _ => false,
            };
        };
        match gesture {
            ViewportGesture::Pan {
                delta,
                phase: Some(phase),
            } => {
                if phase == ScrollPhase::Ended {
                    // The user can release Ctrl before the final scroll sample.
                    if owns_pinch {
                        return self.end_pinch();
                    }
                    if !self.velocity_tracker.has_samples() {
                        return false;
                    }
                }
                if self.is_pinching() {
                    self.end_pinch();
                }
                self.pan_trackpad(delta.map(f64::from), phase, time_ns)
            }
            ViewportGesture::Pan { delta, phase: None } => {
                self.interrupt_motion(true, true);
                self.pan_by_logical(delta.map(f64::from))
            }
            ViewportGesture::Zoom {
                anchor,
                factor,
                phase: None,
                ..
            } => {
                // Convert the policy-adjusted scale to the panner's standard wheel units.
                self.zoom_wheel_glided(anchor.map(f64::from), factor.ln() * PINCH_WHEEL_RATIO)
            }
            ViewportGesture::Zoom {
                anchor,
                factor,
                phase: Some(phase),
                ..
            } => {
                let cursor = anchor.map(f64::from);
                if phase == ScrollPhase::Ended && !owns_pinch {
                    return false;
                }
                if (phase == ScrollPhase::Started || !owns_pinch)
                    && !self.begin_pinch_session(cursor, from_scroll)
                {
                    return false;
                }
                let updated = self.update_pinch(cursor, factor.ln());
                if phase == ScrollPhase::Ended {
                    self.end_pinch();
                }
                updated
            }
        }
    }
}
