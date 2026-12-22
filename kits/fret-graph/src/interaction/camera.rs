use fret_canvas::ViewPanner;
use fret_render::Rect;
use jellyflow::{
    CanvasPoint, CanvasRect, CanvasSize, ViewDelta, ViewPoint, ViewSize, ViewportAnimator,
    ViewportConstraints, ViewportTransform, ZoomRange, fit_viewport_with_insets, zoom_viewport,
};

use crate::{
    GraphHit, GraphPoint, MotionProfile, ViewInsets, ViewportTransition, model::valid_rect,
};

use super::GraphController;

const CONSTRAINTS: ViewportConstraints = ViewportConstraints::unconstrained();

#[derive(Debug, Default)]
pub(super) struct Camera {
    animator: ViewportAnimator,
    // Rebase the f32 animator at the start of a flight to preserve the f64 panner's precision.
    origin: [f64; 2],
    wheel: bool,
    profile: Option<MotionProfile>,
    reduced_motion: bool,
}

impl Camera {
    pub(super) fn cancel(&mut self) {
        self.animator.cancel();
        self.wheel = false;
    }

    pub(super) fn profile(&self) -> Option<MotionProfile> {
        self.profile
    }

    fn transform(&self, center: [f64; 2], zoom: f64, size: ViewSize) -> Option<ViewportTransform> {
        let pan = |center, origin, size| (f64::from(size) * 0.5 / zoom - (center - origin)) as f32;
        let pan = CanvasPoint::new(
            pan(center[0], self.origin[0], size.width),
            pan(center[1], self.origin[1], size.height),
        );
        ViewportTransform::new(pan, zoom as f32)
    }
}

impl GraphController {
    /// Configures camera framing, cursor-anchored wheel zoom, and host-sampled pan coasting.
    pub fn set_motion_profile(&mut self, profile: MotionProfile) {
        self.camera.profile = Some(profile);
    }

    /// Snaps a pending frame or zoom to its destination and stops any pan coast.
    pub fn set_reduced_motion(&mut self, reduced_motion: bool) {
        self.camera.reduced_motion = reduced_motion;
        if reduced_motion {
            let target = self.camera.animator.target();
            self.camera.cancel();
            if let Some(target) = target {
                self.apply_camera(target);
            }
        }
    }

    pub fn set_view(&mut self, center: [f64; 2], zoom: f64) -> bool {
        if self.is_busy() || !self.update_view(|view| view.set_view(center, zoom)) {
            return false;
        }
        self.camera.cancel();
        self.hover = GraphHit::Canvas;
        true
    }

    pub fn set_viewport(&mut self, viewport: Rect) -> bool {
        if self.is_busy() || !self.view.set_pane(viewport) {
            return false;
        }
        if self.viewport != viewport {
            self.camera.cancel();
            self.revisions.camera += 1;
        }
        self.viewport = viewport;
        self.hover = GraphHit::Canvas;
        true
    }

    /// Zooms about the cursor. With a motion profile, successive samples accumulate toward
    /// the pending zoom destination. Advance the animation using the host's frame delta.
    pub fn zoom_at(&mut self, position: GraphPoint, factor: f64) -> bool {
        if self.is_busy() || !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        if !self.camera.reduced_motion
            && let Some(transition) = self
                .camera
                .profile
                .and_then(|profile| profile.wheel_zoom_smoothing)
            && self.smooth_zoom(position, factor, transition)
        {
            return true;
        }
        if !self.update_view(|view| view.zoom_at(position.map(f64::from), factor)) {
            return false;
        }
        self.camera.cancel();
        self.hover = self.hit_test(position);
        true
    }

    fn smooth_zoom(
        &mut self,
        position: GraphPoint,
        factor: f64,
        transition: ViewportTransition,
    ) -> bool {
        let offset = [
            f64::from(position[0]) - f64::from(self.viewport.x),
            f64::from(position[1]) - f64::from(self.viewport.y),
        ];
        let size = self.camera_size();
        if !(0.0..f64::from(size.width)).contains(&offset[0])
            || !(0.0..f64::from(size.height)).contains(&offset[1])
        {
            return false;
        }
        let Some(range) = self.camera_zoom_range() else {
            return false;
        };
        let Some(from) = self.current_transform(size) else {
            return false;
        };
        let anchor = ViewPoint::new(offset[0] as f32, offset[1] as f32);
        let base = if self.camera.wheel {
            self.camera.animator.target().unwrap_or(from)
        } else {
            from
        };
        let zoom =
            (f64::from(base.zoom) * factor).clamp(self.config.min_zoom, self.config.max_zoom);
        let Some(target) = zoom_viewport(
            from,
            anchor,
            zoom as f32,
            range.min(),
            range.max(),
            CONSTRAINTS,
        ) else {
            return false;
        };
        let accepted = self.start_camera(from, target, Some(anchor), transition, range);
        self.camera.wheel = self.is_viewport_moving();
        accepted
    }

    /// Fits a world rectangle inside the unobscured pane using the configured camera transition.
    pub fn frame_bounds_with_motion(&mut self, bounds: Rect, insets: ViewInsets) -> bool {
        self.frame_bounds(
            bounds,
            insets,
            self.camera.profile.unwrap_or_default().camera,
        )
    }

    /// Fits a world rectangle inside the unobscured pane. Advance animated moves with
    /// [Self::advance_viewport] using the host's frame delta in seconds.
    pub fn frame_bounds(
        &mut self,
        bounds: Rect,
        insets: ViewInsets,
        transition: ViewportTransition,
    ) -> bool {
        if self.is_busy() || !valid_rect(bounds) || !insets.is_finite() {
            return false;
        }
        let size = self.camera_size();
        let Some(range) = self.camera_zoom_range() else {
            return false;
        };
        let local = CanvasRect::new(
            CanvasPoint::default(),
            CanvasSize::new(bounds.width, bounds.height),
        );
        let Some(fit) = fit_viewport_with_insets(local, size, insets, range.min(), range.max())
        else {
            return false;
        };
        let zoom = f64::from(fit.zoom);
        let Some(safe_center) = insets.inset_rect(size).and_then(|rect| rect.center()) else {
            return false;
        };
        let center = [
            f64::from(bounds.x)
                + f64::from(bounds.width) * 0.5
                + (f64::from(size.width) * 0.5 - f64::from(safe_center.x)) / zoom,
            f64::from(bounds.y)
                + f64::from(bounds.height) * 0.5
                + (f64::from(size.height) * 0.5 - f64::from(safe_center.y)) / zoom,
        ];
        if self.camera.reduced_motion || transition == ViewportTransition::INSTANT {
            return self.set_view(center, zoom);
        }
        let Some(from) = self.current_transform(size) else {
            return false;
        };
        let Some(target) = self.camera.transform(center, zoom, size) else {
            return false;
        };
        let accepted = self.start_camera(from, target, None, transition, range);
        self.camera.wheel = false;
        accepted
    }

    /// Starts inertia after the host releases a pan, using logical pixels per second.
    /// Returns true when the host should begin advancing the coast.
    pub fn coast_pan(&mut self, velocity: GraphPoint) -> bool {
        let Some(inertia) = self.camera.profile.and_then(|profile| profile.pan_inertia) else {
            return false;
        };
        if self.is_busy() || self.camera.reduced_motion || !crate::model::finite(velocity) {
            return false;
        }
        let size = self.camera_size();
        self.camera.cancel();
        let Some(from) = self.current_transform(size) else {
            return false;
        };
        self.camera.animator.start_coast(
            from,
            ViewDelta::new(velocity[0], velocity[1]),
            inertia,
            CONSTRAINTS,
        );
        self.is_viewport_moving()
    }

    /// Whether the host should schedule another camera frame.
    pub fn is_viewport_moving(&self) -> bool {
        self.camera.animator.is_active()
    }

    /// Returns true when a camera sample was applied, including the final settled frame.
    pub fn advance_viewport(&mut self, dt_secs: f32) -> bool {
        if !self.is_viewport_moving() {
            return false;
        }
        if self.is_busy() {
            self.camera.cancel();
            return false;
        }
        self.camera
            .animator
            .advance(dt_secs, self.camera_size(), CONSTRAINTS)
            .is_some_and(|sample| self.apply_camera(sample))
    }

    fn start_camera(
        &mut self,
        from: ViewportTransform,
        target: ViewportTransform,
        anchor: Option<ViewPoint>,
        transition: ViewportTransition,
        range: ZoomRange,
    ) -> bool {
        let Some(initial) = self.camera.animator.start_with_zoom_range(
            from,
            target,
            anchor,
            transition,
            CONSTRAINTS,
            range,
        ) else {
            return false;
        };
        self.is_viewport_moving() || self.apply_camera(initial)
    }

    fn camera_size(&self) -> ViewSize {
        ViewSize::new(self.viewport.width, self.viewport.height)
    }

    fn camera_zoom_range(&self) -> Option<ZoomRange> {
        let (min, max) = (self.config.min_zoom as f32, self.config.max_zoom as f32);
        (min > 0.0 && max.is_finite()).then(|| ZoomRange::new(min, max))
    }

    fn current_transform(&mut self, size: ViewSize) -> Option<ViewportTransform> {
        let center = self.view.center();
        if !self.is_viewport_moving() {
            self.camera.origin = center;
            self.camera.wheel = false;
        }
        self.camera.transform(center, self.view.zoom(), size)
    }

    fn apply_camera(&mut self, transform: ViewportTransform) -> bool {
        let [dx, dy] = offset_from_pan(transform, self.camera_size());
        let [x, y] = self.camera.origin;
        self.hover = GraphHit::Canvas;
        self.update_view(|view| view.set_view([x + dx, y + dy], f64::from(transform.zoom)))
    }

    pub(super) fn update_view(&mut self, update: impl FnOnce(&mut ViewPanner) -> bool) -> bool {
        let before = (self.view.center(), self.view.zoom());
        let accepted = update(&mut self.view);
        self.revisions.camera += u64::from(before != (self.view.center(), self.view.zoom()));
        accepted
    }
}

fn offset_from_pan(transform: ViewportTransform, size: ViewSize) -> [f64; 2] {
    let zoom = f64::from(transform.zoom);
    [
        f64::from(size.width) * 0.5 / zoom - f64::from(transform.pan.x),
        f64::from(size.height) * 0.5 / zoom - f64::from(transform.pan.y),
    ]
}
