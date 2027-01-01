use super::ViewPanner;
use fret_core::{
    InputDeviceId, InputEvent, Modifiers, PINCH_WHEEL_RATIO, ScrollPhase,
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
/// Containment runs in surface `f32` coordinates (`[x, x + width)`) so adjacent
/// fractional tiles placed at `left.x + left.width` never double-hit their shared edge.
pub fn pane_local_point(pane: Rect, [x, y]: [f32; 2]) -> Option<[f32; 2]> {
    let right = pane.x + pane.width;
    let bottom = pane.y + pane.height;
    if !pane.x.is_finite()
        || !pane.y.is_finite()
        || !pane.width.is_finite()
        || !pane.height.is_finite()
        || pane.width <= 0.0
        || pane.height <= 0.0
        || !right.is_finite()
        || !bottom.is_finite()
        || !(pane.x..right).contains(&x)
        || !(pane.y..bottom).contains(&y)
    {
        return None;
    }
    let clamp_local = |offset: f32, extent: f32| {
        let local = offset.max(0.0);
        if local >= extent {
            extent.next_down().max(0.0)
        } else {
            local
        }
    };
    Some([
        clamp_local(x - pane.x, pane.width),
        clamp_local(y - pane.y, pane.height),
    ])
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
    /// Applies a routed sample using the panner's half-open pane on [`InputDeviceId::DEFAULT`].
    /// Returns whether the sample was handled, including lifecycle changes without visible motion.
    /// Supply monotonic nanoseconds for inertia and advance animations with [`Self::tick`].
    pub fn apply_viewport_gesture(
        &mut self,
        event: &InputEvent,
        host_modifiers: Modifiers,
        time_ns: u64,
        policy: ViewportGesturePolicy,
    ) -> bool {
        self.apply_viewport_gesture_for_device(
            InputDeviceId::DEFAULT,
            event,
            host_modifiers,
            time_ns,
            policy,
        )
    }

    /// Applies a routed sample tagged with its originating physical device so stale
    /// contacts from other devices or pointers cannot terminate an active gesture.
    pub fn apply_viewport_gesture_for_device(
        &mut self,
        device: InputDeviceId,
        event: &InputEvent,
        host_modifiers: Modifiers,
        time_ns: u64,
        policy: ViewportGesturePolicy,
    ) -> bool {
        if self.capture.is_some() {
            return false;
        }
        let from_scroll = matches!(event, InputEvent::TrackpadScroll { .. });
        let contact = match *event {
            InputEvent::Pinch { pointer, .. } => Some((device, pointer)),
            InputEvent::TrackpadScroll { id, .. } => Some((device, id)),
            _ => None,
        };
        // Pair continuous gesture terminations by both input kind and originating contact.
        let owns_pinch = self
            .pinch
            .is_some_and(|pinch| pinch.from_scroll == from_scroll && pinch.contact == contact);
        let owns_pan = from_scroll && self.trackpad_pan.is_some() && self.trackpad_pan == contact;
        let Some(gesture) = decode(event, host_modifiers, policy, |p| {
            self.contains(p.map(f64::from))
        }) else {
            // Even outside the pane, close an existing session owned by this contact.
            let (phase, point) = match *event {
                InputEvent::Pinch {
                    position, phase, ..
                } => (phase, position),
                InputEvent::TrackpadScroll { point, phase, .. } => (phase, point),
                _ => return false,
            };
            return match phase {
                ScrollPhase::Cancelled if owns_pinch => self.cancel_pinch(),
                ScrollPhase::Ended if owns_pinch => self.end_pinch(),
                ScrollPhase::Cancelled | ScrollPhase::Ended if owns_pan => {
                    self.trackpad_pan = None;
                    self.pan_trackpad([0.0; 2], phase, time_ns)
                }
                // Only an in-pane cancellation stops coasting inertia; an out-of-pane
                // termination for an unrelated viewport must not be stolen.
                ScrollPhase::Cancelled
                    if from_scroll
                        && self.pan_velocity != [0.0; 2]
                        && self.contains(point.map(f64::from)) =>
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
                    if !owns_pan {
                        return false;
                    }
                    self.trackpad_pan = None;
                    return self.pan_trackpad(delta.map(f64::from), phase, time_ns);
                }
                if self.is_pinching() {
                    self.end_pinch();
                }
                self.trackpad_pan = contact;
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
                if phase == ScrollPhase::Ended {
                    if owns_pinch {
                        let updated = self.update_pinch(cursor, factor.ln());
                        let ended = self.end_pinch();
                        return updated || ended;
                    }
                    // The user can press Ctrl right before the final scroll sample of an
                    // active trackpad pan; finish the pan with its final delta and inertia.
                    if owns_pan {
                        self.trackpad_pan = None;
                        let delta = match *event {
                            InputEvent::TrackpadScroll { delta, .. } => delta.map(f64::from),
                            _ => [0.0; 2],
                        };
                        return self.pan_trackpad(delta, ScrollPhase::Ended, time_ns);
                    }
                    return false;
                }
                if (phase == ScrollPhase::Started || !owns_pinch)
                    && !self.begin_pinch_session(cursor, from_scroll, contact)
                {
                    return false;
                }
                self.update_pinch(cursor, factor.ln())
            }
        }
    }
}
