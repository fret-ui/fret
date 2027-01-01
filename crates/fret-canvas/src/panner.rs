//! Pane-local input ownership and double-precision viewport math.

use fret_core::{
    InputDeviceId, KeyCode, PointerButton, PointerId, ScrollPhase, behaviors::rubber_band,
    input::pinch_magnification_factor,
};
use fret_render::Rect;

use super::geometry::{Wide, offset, rect_axis, sub};

mod axis;
mod gesture;
mod grid;
mod physics;
mod snap;

pub use axis::{AxisTick, AxisTicks, AxisTransform};
pub use gesture::{
    ViewportGesture, ViewportGesturePolicy, decode_viewport_gesture, pane_contains,
    pane_local_point,
};
pub use grid::{GridAxis, MAX_GRID_LINES, SnapGrid, ViewGrid};
use physics::critical_spring_step;
pub use physics::{VelocityTracker, ViewportPhysicsConfig};
pub use snap::MagneticSnap1D;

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

#[derive(Debug, Clone, Copy)]
struct PanCapture {
    contact: (InputDeviceId, PointerId),
    button: PointerButton,
    start: [f64; 2],
    center: [f64; 2],
}

#[derive(Debug, Clone, Copy)]
struct PinchSessionState {
    from_scroll: bool,
    contact: Option<(InputDeviceId, PointerId)>,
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
    trackpad_pan: Option<(InputDeviceId, PointerId)>,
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
            trackpad_pan: None,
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

    /// Constrains the pane center without interrupting a pinch or zoom animation.
    pub fn set_pan_bounds(&mut self, bounds: Option<Rect>) -> bool {
        if self.pan_bounds == bounds {
            return true;
        }
        if self.capture.is_some() || bounds.is_some_and(|rect| !valid_rect(rect)) {
            return false;
        }
        let old = std::mem::replace(&mut self.pan_bounds, bounds);
        let center = self.center;
        if !self.apply_view_with_zoom(center, self.zoom, false) {
            self.pan_bounds = old;
            return false;
        }
        if self.center != center
            && let Some(mut pinch) = self.pinch
        {
            pinch.anchor_data = self.screen_to_data(pinch.cursor);
            self.pinch = Some(pinch);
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
            self.velocity_tracker.reset();
            self.trackpad_pan = None;
            self.zoom_motion = None;
            self.pinch = None;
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
        if zoom != self.zoom {
            let anchor = self.screen_to_data(cursor);
            let pane_center = rect_center(self.pane);
            let center = std::array::from_fn(|axis| {
                anchor[axis] - (cursor[axis] - pane_center[axis]) / zoom
            });
            if !self.apply_view(center, zoom) {
                return false;
            }
        }
        // Even a clamped zoom supersedes the previous gesture and motion target.
        self.pinch = None;
        self.zoom_motion = None;
        true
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
        self.begin_pinch_session(cursor, false, None)
    }

    fn begin_pinch_session(
        &mut self,
        cursor: [f64; 2],
        from_scroll: bool,
        contact: Option<(InputDeviceId, PointerId)>,
    ) -> bool {
        if self.capture.is_some() || !self.contains(cursor) {
            return false;
        }
        self.interrupt_motion(true, false);
        self.pinch = Some(PinchSessionState {
            from_scroll,
            contact,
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
        self.trackpad_pan = None;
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

    /// Frames a data rectangle with uniform zoom and logical-pixel padding on each edge.
    /// A line fits along its nonzero axis. A point keeps the current zoom. Pan bounds
    /// and zoom limits may prevent full containment. Success clears all motion and pinch
    /// state. Invalid geometry, unusable padding or a captured pan leave the view intact.
    pub fn fit_rect(&mut self, data_bounds: Rect, padding_px: f64) -> bool {
        if !valid_rect(data_bounds) || !padding_px.is_finite() || padding_px < 0.0 {
            return false;
        }
        let width = f64::from(self.pane.width) - 2.0 * padding_px;
        let height = f64::from(self.pane.height) - 2.0 * padding_px;
        if width <= 0.0 || height <= 0.0 {
            return false;
        }
        let zoom = match (data_bounds.width, data_bounds.height) {
            (0.0, 0.0) => self.zoom,
            (0.0, h) => height / f64::from(h),
            (w, 0.0) => width / f64::from(w),
            (w, h) => (width / f64::from(w)).min(height / f64::from(h)),
        };
        self.set_view(rect_center(data_bounds), zoom)
    }

    /// Calls [`Self::fit_rect`] for nonempty selections. Missing bounds leave the view intact.
    pub fn fit_to_bounds(&mut self, data_bounds: Option<Rect>, padding: f64) -> bool {
        data_bounds.is_some_and(|bounds| self.fit_rect(bounds, padding))
    }

    /// Call for a routed, unmodified key press while this pane owns keyboard focus.
    pub fn fit_on_key(&mut self, key: &KeyCode, bounds: Option<Rect>, padding: f64) -> bool {
        matches!(key, KeyCode::Character(text) if text.eq_ignore_ascii_case("f"))
            && self.fit_to_bounds(bounds, padding)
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
