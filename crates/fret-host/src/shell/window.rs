#[cfg(feature = "backend-wgpu")]
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(any(
    feature = "backend-wgpu",
    all(feature = "backend-cpu", feature = "devtools")
))]
use std::time::Duration;
use std::time::Instant;

use accesskit_xplat::Adapter;
use fret_core::{CursorIcon, LockOwner, SurfaceMapping};
use fret_data::frame::SurfaceFrameInput;
#[cfg(feature = "backend-wgpu")]
use raw_window_handle::HasWindowHandle;
use winit::{
    dpi::PhysicalPosition, dpi::PhysicalSize, event::Modifiers as NativeModifiers, window::Window,
};

#[cfg(feature = "backend-cpu")]
use super::cpu::WindowCpu;
use super::input::{TouchPositions, TrackpadHandoff};
use super::key::input_modifiers;
use super::popup::{InTreePopups, PopupWindow};
use super::{HostApp, HostEnvironment, HostedSurface, SurfacePaintIdentity, Surfaces, frame_input};
use crate::a11y::{Accessibility, GraftTarget};
#[cfg(feature = "backend-wgpu")]
use crate::driver_core::{PaceAction, PollPace};
use crate::{HostSessionDriver, HostWindowId, PlatformEffect, SurfaceId, accessors, records};

mod accessibility;
pub(crate) mod continuous_grab;
mod ime;
mod lifecycle;
mod native_drop;
mod pointer;
mod presenter;
mod window_seam;

pub(super) use accessibility::{AccessibilityScroll, sample_accessibility_scroll};
pub use continuous_grab::{ContinuousGrab, ContinuousGrabMode};
use ime::ImeCache;
pub(super) use ime::ImeSessionStamp;
pub(super) use lifecycle::window_attributes;
use native_drop::FileDrag;
pub(super) use native_drop::{native_drop_target, supports_desktop_hit};
#[cfg(test)]
pub(super) use pointer::mouse_button;
pub(super) use pointer::{
    ContactPhase, MouseSample, PlatformDevice, PlatformPointer, TouchSample, platform_device,
};
pub(super) use presenter::WindowOptions;
#[cfg(feature = "backend-wgpu")]
pub(super) use presenter::{SurfaceSchedule, WindowGpu, configuration_error_was_reported};
use window_seam::CaretClock;
pub use window_seam::CursorGrab;
pub(super) use window_seam::PlatformWindowSeam;
pub(super) use window_seam::PointerCaptureFallback;
pub use window_seam::SurfaceCoordinates;
pub(super) use window_seam::apply_cursor_lock;
pub(super) use window_seam::surface_origin;
pub(super) use window_seam::wait_until;

records! {
    pub(super) struct NativeWindow {
        pub(super) accesskit: Adapter,
        pub(super) window: Arc<dyn Window>, inner_size: PhysicalSize<u32>,
        #[cfg(feature = "backend-wgpu")]
        pub(super) gpu: Option<WindowGpu>,
        #[cfg(feature = "backend-wgpu")]
        pub(super) compositor_frame: crate::surface::CompositorFrame,
        #[cfg(feature = "backend-cpu")]
        pub(super) cpu: Option<WindowCpu>,
        #[cfg(feature = "backend-wgpu")]
        surface_dirty: bool,
        #[cfg(feature = "backend-wgpu")]
        pub(super) surface_schedule: presenter::SurfaceSchedule,
        #[cfg(feature = "backend-wgpu")]
        pub(super) pacing: WindowPacing,
        #[cfg(any(feature = "backend-wgpu", all(feature = "backend-cpu", feature = "devtools")))]
        display_refresh: DisplayRefresh,
        #[cfg(feature = "backend-wgpu")]
        pub(super) batch_candidate: Vec<fret_wgpu::BatchBreak>,
        pub(super) options: WindowOptions,
        pub(super) coordinates: SurfaceCoordinates,
        pub(super) environment: HostEnvironment,
        safe_area: fret_core::layout::Edges<f32>, root_font_size: f32,
        pub(super) revealed: bool, pub(super) occluded: bool,
        focused: bool,
        pub(super) a11y: Accessibility, pub(super) modifiers: NativeModifiers,
        a11y_sampled_at: Option<Instant>,
        pub(super) semantic_flush: bool,
        pub(super) texture_revision: u64,
        #[cfg(feature = "backend-cpu")]
        pub(super) sim_frame_at: Option<Instant>,
        pub(super) cursor: Option<PhysicalPosition<f64>>, pub(super) lock: LockOwner,
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        pub(super) frame: Option<Instant>,
        pub(super) cursor_outside: bool,
        pub(super) trackpad: TrackpadHandoff,
        #[cfg(target_os = "windows")]
        pub(super) fractional_wheel: super::input::FractionalWheelTail,
        pub(super) caret_clock: CaretClock,
        ime: ImeCache,
        pub(super) pane_placement: Option<fret_dockspace::PanePlacement>,
        pub(super) dock_mapping: Option<SurfaceMapping>,
        pub(super) dock_escape: bool,
        ui_cursor: CursorIcon,
        pub(super) dock_cursor: Option<CursorIcon>,
        lock_cursor_visible: bool,
        pub(super) scrub_mapping: Option<SurfaceMapping>,
        pub(super) scrub_press: Option<super::input::PhysicalPress>,
        pub(super) continuous_grab: ContinuousGrab,
        pub(super) touches: TouchPositions,
        pub(super) files: FileDrag,
        pub(super) popup: Option<PopupWindow>,
        pub(super) in_tree_popups: InTreePopups,
        pub(super) extracted: Option<SurfacePaintIdentity>, pub(super) retiring: bool, pub(super) active: Option<SurfaceId>,
        pub(super) pending: Option<SurfaceId>,
    }
}

impl NativeWindow {
    accessors! {
        fn new(window: Arc<dyn Window>, accesskit: Adapter, options: WindowOptions) -> Self = {
            let focused = window.focused();
            let inner_size = window.surface_size();
            let coordinates = window.coordinates(1.0)
                .with_policy(options.scale_policy, options.scale_snap);
            let mut environment = HostEnvironment::native(window.as_ref(), None, None);
            environment.theme = options.theme.or(environment.theme);
            #[cfg(feature = "backend-wgpu")]
            let pacing = WindowPacing::new(window.as_ref(), Instant::now());
            Self {
                environment, options,
                safe_area: Default::default(),
                root_font_size: fret_core::layout::ViewportMetrics::new([0.0; 2]).root_font_size,
                revealed: false, occluded: false,
                focused,
                window, inner_size, coordinates, accesskit,
                #[cfg(feature = "backend-wgpu")]
                gpu: None,
                #[cfg(feature = "backend-wgpu")]
                compositor_frame: Default::default(),
                #[cfg(feature = "backend-wgpu")]
                surface_dirty: false,
                #[cfg(feature = "backend-wgpu")]
                surface_schedule: Default::default(),
                #[cfg(feature = "backend-wgpu")]
                pacing,
                #[cfg(any(feature = "backend-wgpu", all(feature = "backend-cpu", feature = "devtools")))]
                display_refresh: DisplayRefresh::default(),
                #[cfg(feature = "backend-wgpu")]
                batch_candidate: Vec::new(),
                #[cfg(feature = "backend-cpu")]
                cpu: None,
                a11y: Accessibility::default(),
                a11y_sampled_at: None,
                semantic_flush: false, texture_revision: 0,
                #[cfg(feature = "backend-cpu")]
                sim_frame_at: None,
                modifiers: NativeModifiers::default(), cursor: None, lock: LockOwner::None,
                cursor_outside: false, trackpad: TrackpadHandoff::default(),
                #[cfg(target_os = "windows")]
                fractional_wheel: super::input::FractionalWheelTail::default(),
                caret_clock: CaretClock::new(Instant::now()), ime: ImeCache::default(),
                pane_placement: None, dock_mapping: None, dock_escape: false,
                ui_cursor: CursorIcon::Default,
                dock_cursor: None,
                lock_cursor_visible: true,
                scrub_mapping: None,
                scrub_press: None,
                continuous_grab: ContinuousGrab::new(),
                touches: TouchPositions::default(),
                files: FileDrag::default(),
                popup: None,
                in_tree_popups: InTreePopups::default(),
                #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
                frame: None,
                extracted: None, retiring: false, active: None, pending: None,
            }
        };
    }

    pub(super) fn show(
        &mut self,
        surface: Option<SurfaceId>,
        surfaces: &mut Surfaces,
        now: Instant,
    ) -> Option<SurfaceId> {
        if self.active == surface {
            if surface.is_none() {
                self.clear_accessibility();
            }
            return self.active;
        }
        let mut previous_ui = self.active_surface(surfaces).map(|(_, ui)| ui);
        self.in_tree_popups.close_all(previous_ui.as_deref_mut());
        if let Some(ui) = previous_ui {
            self.ime.discard_retired_preedit(ui);
            self.caret_clock.tick(ui, now);
        } else {
            self.caret_clock = CaretClock::new(now);
        }
        self.invalidate_ime_session();
        self.a11y.reset();
        self.a11y_sampled_at = None;
        if self.dock_mapping.is_none() {
            self.touches.clear();
            self.files = FileDrag::default();
            let _ = self.trackpad.retire(now);
        }
        self.pane_placement = None;
        self.set_lock(LockOwner::None);
        let previous = std::mem::replace(&mut self.active, surface);
        self.semantic_flush = false;
        if surface.is_none() {
            self.clear_accessibility();
        }
        previous
    }

    fn clear_accessibility(&mut self) {
        self.a11y
            .clear_window_if_active(|update| self.accesskit.update_if_active(update));
    }

    pub(super) fn set_accessibility_active(&mut self, active: bool) {
        self.a11y.set_active(active);
        self.a11y_sampled_at = None;
    }

    pub(super) fn publish_accessibility(
        &mut self,
        active: Option<(SurfaceId, &mut HostedSurface)>,
        app: &mut impl HostApp,
        text: &mut fret_core::text::TextLayoutCache,
        now: Instant,
    ) -> Option<Instant> {
        publish_accessibility(
            &mut self.a11y,
            active,
            self.coordinates,
            (text, app),
            &mut self.a11y_sampled_at,
            now,
            |update| self.accesskit.update_if_active(update),
        )
    }

    pub(super) fn active_surface<'a>(
        &self,
        surfaces: &'a mut Surfaces,
    ) -> Option<(SurfaceId, &'a mut HostedSurface)> {
        let surface = self.active?;
        Some((surface, &mut surfaces.get_mut(&surface)?.0))
    }

    pub(super) fn set_modifiers(&mut self, modifiers: NativeModifiers, surfaces: &mut Surfaces) {
        self.modifiers = modifiers;
        if let Some((_, ui)) = self.active_surface(surfaces) {
            ui.tree.set_input_modifiers(input_modifiers(modifiers));
        }
    }

    pub(super) fn frame_input(&self, ui: &HostedSurface, dt: f32) -> SurfaceFrameInput {
        if let Some(pane) = self.pane_placement {
            return self.pane_input(pane, ui, dt, self.input_mapping());
        }
        let mapping = self.coordinates.mapping_with_safe_area(self.safe_area);
        let mut input = frame_input(ui.root, mapping.render_surface(), dt).with_mapping(mapping);
        input.viewport.root_font_size = self.root_font_size;
        if self.popup.is_some() {
            input.root_sizing = fret_core::layout::RootSizing::Pane;
        }
        input
    }

    pub(super) fn pane_input(
        &self,
        pane: fret_dockspace::PanePlacement,
        ui: &HostedSurface,
        dt: f32,
        mapping: SurfaceMapping,
    ) -> SurfaceFrameInput {
        let scale = mapping.scale();
        let size = [
            pane.layout_bounds.width * scale,
            pane.layout_bounds.height * scale,
        ];
        let local = SurfaceMapping::new(
            size,
            fret_render::Rect::new(0.0, 0.0, size[0], size[1]),
            mapping.dpi(),
            scale,
            [0.0; 4],
        );
        let mut input = pane
            .frame_input(
                ui.root,
                local.render_surface(),
                dt,
                ui.next_native_frame_epoch(),
            )
            .with_mapping(local);
        input.viewport.root_font_size = self.root_font_size;
        input
    }

    pub(super) fn sync_surface_environment(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl super::HostApp,
        input: &mut SurfaceFrameInput,
    ) {
        self.safe_area = self
            .environment
            .sync(surface, ui, app, input, self.coordinates);
        self.root_font_size = input.viewport.root_font_size;
    }

    pub(super) fn point(&self, cursor: PhysicalPosition<f64>) -> Option<[f32; 2]> {
        self.input_mapping()
            .hit_point([cursor.x as f32, cursor.y as f32])
    }

    pub(super) fn input_mapping(&self) -> SurfaceMapping {
        self.dock_mapping
            .unwrap_or_else(|| self.coordinates.mapping())
    }

    pub(super) fn request_redraw(&self) {
        #[cfg(feature = "backend-wgpu")]
        if !self.has_cpu_presenter() {
            if !self.retiring
                && !self.occluded
                && self.surface_schedule.retry_at.is_none()
                && !self.surface_schedule.configuration_rejected
            {
                self.pacing.request(Instant::now(), || self.window.redraw());
            }
            return;
        }
        self.window.redraw();
    }

    pub(super) fn invalidate_display_refresh(&mut self) {
        #[cfg(any(
            feature = "backend-wgpu",
            all(feature = "backend-cpu", feature = "devtools")
        ))]
        self.display_refresh.invalidate();
    }

    #[cfg(any(
        feature = "backend-wgpu",
        all(feature = "backend-cpu", feature = "devtools")
    ))]
    pub(super) fn update_refresh(&mut self, now: Instant) -> Duration {
        self.display_refresh.update(now, || {
            self.window
                .current_monitor()
                .and_then(|monitor| monitor.current_video_mode())
                .and_then(|mode| mode.refresh_rate_millihertz())
                .map(|rate| u64::from(rate.get()))
        })
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn admit_redraw(&mut self, now: Instant) -> bool {
        let period = self.update_refresh(now);
        let elapsed = self.pacing.update_refresh(period, now);
        self.pacing.admit_at(elapsed)
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn redraw_deadline(&mut self, now: Instant) -> Option<Instant> {
        if self.pacing.request.get() == RedrawRequest::Idle {
            return None;
        }
        let period = self.update_refresh(now);
        self.pacing.update_refresh(period, now);
        self.pacing.request_deadline()
    }

    pub(super) fn redraw_before(&self, now: Instant, deadline: Option<Instant>) -> Option<Instant> {
        if deadline.is_some_and(|deadline| deadline <= now) {
            self.request_redraw();
            None
        } else {
            self.window.redraw_before(now, deadline)
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn has_cpu_presenter(&self) -> bool {
        #[cfg(feature = "backend-cpu")]
        return self.cpu.is_some();
        #[cfg(not(feature = "backend-cpu"))]
        false
    }

    pub(super) fn has_focus(&self) -> bool {
        self.focused
    }

    pub(super) fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    pub(super) fn activate(&self) {
        self.window.activate();
    }

    pub(super) fn focus_popup_family(&self) {
        #[cfg(target_os = "windows")]
        window_seam::focus_on_window_thread(self.window.as_ref());
        #[cfg(not(target_os = "windows"))]
        self.activate();
    }

    pub(super) fn set_ui_cursor(&mut self, icon: CursorIcon) -> bool {
        if self.ui_cursor == icon {
            return false;
        }
        let previous = self.effective_cursor();
        self.ui_cursor = icon;
        self.sync_cursor(previous);
        true
    }

    pub(super) fn apply_input_effects(
        &mut self,
        tree: &fret_core::UiTree,
        cursor: CursorIcon,
        changed: bool,
    ) {
        for effect in HostSessionDriver::input_effects(tree, self.ui_cursor, cursor, changed) {
            self.apply_platform_effect(effect);
        }
    }

    fn apply_platform_effect(&mut self, effect: PlatformEffect) {
        match effect {
            PlatformEffect::SetCursor(cursor) => {
                self.set_ui_cursor(cursor);
            }
            PlatformEffect::SetImeCursorArea(area) => {
                self.window.ime_update(ime::ImeUpdate::CursorArea(area));
            }
            PlatformEffect::ReleasePointerCapture => {
                self.set_lock(LockOwner::None);
            }
            PlatformEffect::RequestRedraw => self.request_redraw(),
            _ => {}
        }
    }

    pub(super) fn set_dock_cursor(&mut self, icon: Option<CursorIcon>) {
        let previous = self.effective_cursor();
        self.dock_cursor = icon;
        self.sync_cursor(previous);
    }

    fn effective_cursor(&self) -> CursorIcon {
        self.dock_cursor.unwrap_or(self.ui_cursor)
    }

    fn sync_cursor(&self, previous: CursorIcon) {
        let icon = self.effective_cursor();
        if previous == icon {
            return;
        }
        self.window.cursor(icon);
        self.window
            .cursor_visible(self.lock_cursor_visible && icon != CursorIcon::None);
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn reveal(&mut self) {
        if !self.revealed {
            self.revealed = true;
            if self.window.is_visible() != Some(true) {
                self.window.set_visible(true);
            }
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn publish_compositor_layers(
        &mut self,
        id: HostWindowId,
        app: &mut impl super::HostApp,
    ) {
        self.compositor_frame
            .publish(|placements| app.compositor_layers(id, &self.window, placements));
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn clear_compositor_layers(
        &mut self,
        id: HostWindowId,
        app: &mut impl super::HostApp,
    ) {
        self.compositor_frame.placements.clear();
        self.publish_compositor_layers(id, app);
    }

    pub(super) fn pointer_lock(
        &mut self,
        request: bool,
        hide_cursor: bool,
        fallback: PointerCaptureFallback,
    ) -> bool {
        if !matches!(self.lock, LockOwner::None | LockOwner::FretWidget) {
            return !request;
        }
        if !request {
            return self.set_lock(LockOwner::None);
        }
        if self.scrub_mapping.is_some() && self.lock == LockOwner::None {
            return true;
        }
        if self.set_lock_with_cursor(LockOwner::FretWidget, hide_cursor) {
            return true;
        }
        if fallback == PointerCaptureFallback::Retain {
            self.scrub_mapping = Some(self.input_mapping());
            return true;
        }
        false
    }

    pub(super) fn set_lock(&mut self, owner: LockOwner) -> bool {
        self.set_lock_with_cursor(owner, true)
    }

    pub(super) fn release_on_blur(&mut self, now: Instant) {
        self.touches.clear();
        let _ = self.trackpad.retire(now);
        self.files.leave();
        for effect in HostSessionDriver::platform_effects(None, None, false, true) {
            self.apply_platform_effect(effect);
        }
        self.invalidate_ime_session();
    }

    pub(super) fn retry_capture_release(&mut self) -> bool {
        self.continuous_grab.release_pending() && !self.set_lock(LockOwner::None)
    }

    fn set_lock_with_cursor(&mut self, owner: LockOwner, hide_widget_cursor: bool) -> bool {
        let cursor = self.effective_cursor();
        if owner == LockOwner::None {
            self.scrub_mapping = None;
            self.scrub_press = None;
            self.lock_cursor_visible = true;
            if self.continuous_grab.needs_release() {
                if !self
                    .continuous_grab
                    .end_in_window(self.window.as_ref(), &mut self.cursor)
                {
                    self.window.cursor_visible(true);
                    return false;
                }
                self.lock = LockOwner::None;
                self.window.cursor_visible(cursor != CursorIcon::None);
                return true;
            }
            return self
                .window
                .release_pointer_capture(&mut self.lock, cursor != CursorIcon::None);
        }
        if self.continuous_grab.release_pending()
            && !self.set_lock_with_cursor(LockOwner::None, true)
        {
            return false;
        }
        if owner == LockOwner::FretWidget && self.lock == LockOwner::None {
            let mode = self.continuous_grab.begin(
                self.cursor.map(|pos| [pos.x, pos.y]),
                self.coordinates.pixels.map(f64::from),
                |mode| self.window.grab(mode),
                |pos| {
                    self.window
                        .warp_cursor(PhysicalPosition::new(pos[0], pos[1]))
                },
            );
            if mode != ContinuousGrabMode::Inactive {
                let visible = !hide_widget_cursor;
                self.lock = LockOwner::FretWidget;
                self.lock_cursor_visible = visible;
                self.window
                    .cursor_visible(visible && cursor != CursorIcon::None);
                if self.scrub_mapping.is_none() {
                    self.scrub_mapping = Some(self.input_mapping());
                }
                return true;
            }
            return false;
        }
        let applied = apply_cursor_lock(
            &mut self.lock,
            owner,
            hide_widget_cursor,
            |mode| self.window.grab(mode),
            |visible| {
                self.lock_cursor_visible = visible;
                self.window
                    .cursor_visible(visible && cursor != CursorIcon::None);
            },
        );
        if owner == LockOwner::FretWidget && applied && self.scrub_mapping.is_none() {
            self.scrub_mapping = Some(self.input_mapping());
        }
        applied
    }
}

#[cfg(any(
    feature = "backend-wgpu",
    all(feature = "backend-cpu", feature = "devtools")
))]
#[derive(Default)]
struct DisplayRefresh {
    sample: Option<(Instant, Duration)>,
}

#[cfg(any(
    feature = "backend-wgpu",
    all(feature = "backend-cpu", feature = "devtools")
))]
impl DisplayRefresh {
    fn invalidate(&mut self) {
        self.sample = None;
    }

    fn update(
        &mut self,
        now: Instant,
        refresh_millihertz: impl FnOnce() -> Option<u64>,
    ) -> Duration {
        if let Some((at, period)) = self.sample
            && now.saturating_duration_since(at) < Duration::from_millis(250)
        {
            return period;
        }
        // Periodic sampling also covers stationary mode changes and Wayland output changes.
        let period = refresh_millihertz().filter(|&rate| rate != 0).map_or(
            crate::driver_core::PollPace::DEFAULT_REFRESH_PERIOD,
            |rate| Duration::from_nanos(1_000_000_000_000 / rate),
        );
        self.sample = Some((now, period));
        period
    }
}

#[cfg(feature = "backend-wgpu")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum RedrawRequest {
    Idle,
    Requested(Instant),
    Ready,
    Timer,
}

#[cfg(feature = "backend-wgpu")]
pub(super) struct WindowPacing {
    epoch: Instant,
    pace: PollPace,
    request: Cell<RedrawRequest>,
    compositor_callback: bool,
}

#[cfg(feature = "backend-wgpu")]
impl WindowPacing {
    fn new(window: &dyn Window, now: Instant) -> Self {
        Self {
            epoch: now,
            pace: PollPace::default(),
            request: Cell::new(RedrawRequest::Idle),
            compositor_callback: window.window_handle().is_ok_and(|handle| {
                matches!(
                    handle.as_raw(),
                    raw_window_handle::RawWindowHandle::Wayland(_)
                )
            }),
        }
    }

    pub(super) fn reset(&mut self) {
        self.pace = PollPace::new(self.pace.refresh_period());
        self.request.set(RedrawRequest::Idle);
    }

    fn request(&self, now: Instant, redraw: impl FnOnce()) {
        if self.request.get() == RedrawRequest::Idle {
            self.request.set(RedrawRequest::Requested(now));
            redraw();
        }
    }

    fn update_refresh(&mut self, period: Duration, now: Instant) -> Duration {
        let elapsed = now.saturating_duration_since(self.epoch);
        self.pace.set_refresh_period(period, elapsed);
        elapsed
    }

    fn admit_at(&mut self, elapsed: Duration) -> bool {
        if self.request.replace(RedrawRequest::Ready) != RedrawRequest::Timer {
            if self.compositor_callback {
                self.pace.frame_callback(elapsed);
            } else {
                self.pace.redraw_received();
            }
        }
        match self.pace.poll(elapsed) {
            PaceAction::WaitUntil(_) => false,
            PaceAction::Frame | PaceAction::TimerFrame => {
                self.request.set(RedrawRequest::Idle);
                true
            }
        }
    }

    fn request_deadline(&mut self) -> Option<Instant> {
        match self.request.get() {
            RedrawRequest::Idle => return None,
            RedrawRequest::Requested(at) => {
                self.pace
                    .await_frame_callback(at.saturating_duration_since(self.epoch));
            }
            RedrawRequest::Ready | RedrawRequest::Timer => {}
        }
        self.epoch.checked_add(self.pace.wake_deadline())
    }

    pub(super) fn timer_redraw(&self) {
        self.request.set(RedrawRequest::Timer);
    }
}

pub(super) fn publish_accessibility(
    bridge: &mut Accessibility,
    active: Option<(SurfaceId, &mut HostedSurface)>,
    coordinates: SurfaceCoordinates,
    (text, app): (&mut fret_core::text::TextLayoutCache, &mut impl HostApp),
    sampled_at: &mut Option<Instant>,
    now: Instant,
    deliver: impl FnMut(&mut dyn FnMut() -> accesskit::TreeUpdate),
) -> Option<Instant> {
    let Some((surface, ui)) = active else {
        *sampled_at = None;
        bridge.clear_window_if_active(deliver);
        return None;
    };
    if !bridge.is_active() {
        return None;
    }
    app.publish_virtual_viewports(surface, ui, bridge);
    let target = GraftTarget {
        tree_id: ui.tree_id,
        scale: coordinates.scale(),
    };
    let frame = sample_accessibility_scroll(ui, sampled_at, now);
    bridge.update_if_active_with_scroll(&ui.tree, ui.root, text, target, frame, deliver);
    // A due update is left pending if the adapter declined its factory. Retry at its next event.
    bridge
        .next_scroll_update_after()
        .filter(|dt| !dt.is_zero())
        .map(|dt| now + dt)
}

pub(super) type Windows = HashMap<HostWindowId, NativeWindow>;
pub(super) fn live_window(windows: &mut Windows, id: HostWindowId) -> Option<&mut NativeWindow> {
    windows.get_mut(&id).filter(|window| !window.retiring)
}

#[cfg(all(test, feature = "backend-wgpu"))]
mod pacing_tests {
    use super::*;

    fn pacing(epoch: Instant, compositor_callback: bool) -> WindowPacing {
        WindowPacing {
            epoch,
            pace: PollPace::new(Duration::from_millis(10)),
            request: Cell::new(RedrawRequest::Idle),
            compositor_callback,
        }
    }

    #[test]
    fn display_refresh_is_window_local_and_sampled_on_move_or_throttle_expiry() {
        let now = Instant::now();
        let mut left = DisplayRefresh::default();
        let mut right = DisplayRefresh::default();
        let period_120hz = Duration::from_nanos(8_333_333);
        let period_144hz = Duration::from_nanos(6_944_444);
        assert_eq!(left.update(now, || Some(120_000)), period_120hz);
        assert_eq!(right.update(now, || Some(144_000)), period_144hz);
        assert_eq!(
            left.update(now, || panic!("unexpected monitor query")),
            period_120hz
        );
        left.invalidate();
        assert_eq!(left.update(now, || Some(144_000)), period_144hz);
        assert_eq!(
            right.update(now + Duration::from_millis(250), || Some(120_000)),
            period_120hz
        );
    }

    #[test]
    fn native_callback_coalesces_redraws_and_admits_one_frame_per_edge() {
        let start = Instant::now();
        let mut pacing = pacing(start, false);
        let mut requests = 0;
        pacing.request(start, || requests += 1);
        pacing.request(start, || requests += 1);
        assert_eq!(requests, 1);
        assert!(pacing.admit_at(Duration::ZERO));
        assert_eq!(pacing.request_deadline(), None);

        pacing.request(start, || requests += 1);
        assert!(!pacing.admit_at(Duration::from_millis(1)));
        let next = Duration::from_micros(9_500);
        assert_eq!(pacing.request_deadline(), Some(start + next));
        pacing.timer_redraw();
        assert!(pacing.admit_at(next));
        assert_eq!(pacing.request_deadline(), None);
        assert!(!pacing.admit_at(next));
    }

    #[test]
    fn missing_callbacks_escape_and_visibility_can_restart_pacing() {
        let start = Instant::now();
        let mut pacing = pacing(start, true);
        let timeout = Duration::from_millis(20);
        pacing.request(start, || {});
        assert_eq!(pacing.request_deadline(), Some(start + timeout));
        pacing.request(start + Duration::from_millis(10), || {
            panic!("redraw already armed")
        });
        assert_eq!(pacing.request_deadline(), Some(start + timeout));
        pacing.timer_redraw();
        assert!(pacing.admit_at(timeout));
        assert!(!pacing.admit_at(timeout));

        pacing.reset();
        assert_eq!(pacing.request_deadline(), None);
        pacing.request(start + timeout, || {});
        assert!(pacing.admit_at(timeout));
        assert_eq!(pacing.request_deadline(), None);
    }
}
