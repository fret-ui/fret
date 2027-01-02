#[cfg(feature = "backend-wgpu")]
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use accesskit_xplat::Adapter;
use fret_core::{CursorIcon, InputDeviceId, LockOwner, SurfaceMapping};
use fret_data::frame::SurfaceFrameInput;
use fret_driver::native::EnvironmentSync;
#[cfg(any(
    feature = "backend-wgpu",
    all(target_os = "macos", feature = "backend-cpu", feature = "devtools")
))]
use raw_window_handle::HasWindowHandle;
use winit::{
    dpi::PhysicalPosition,
    dpi::PhysicalSize,
    event::Modifiers as NativeModifiers,
    window::{Theme, Window},
};

#[cfg(feature = "backend-cpu")]
use super::cpu::WindowCpu;
use super::environment::AppliedWindowEnvironment;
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
mod pointer_lock;
mod popout;
mod presenter;
mod window_seam;

pub use pointer::{TitlebarState, frameless_resize_direction, resize_direction_cursor};
pub use popout::{
    LivePopoutTitlebar, PopoutHitTestRegistration, PopoutTitlebar, PopoutWindowState,
    TitlebarHitZone,
};

/// Input policy and logical-pixel reservations for integrated top chrome.
/// Invalid dimensions (negative or non-finite) are normalized to zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClientTitlebarConfig {
    pub(super) drag_empty_top_chrome: bool,
    pub(super) double_click_maximize: bool,
    pub(super) resize_border_width: f32,
    pub(super) double_click_max_interval_ms: u32,
    pub(super) double_click_max_distance: f32,
    pub(super) caption_buttons_width: f32,
    pub(super) macos_traffic_lights_width: f32,
}

/// Platform convention used for native titlebar controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitlebarPlatform {
    /// Leading traffic lights.
    MacOs,
    /// Trailing caption buttons.
    Windows,
    /// Trailing client-side caption buttons.
    Linux,
}

/// Logical padding around caption controls and the top resize strip, plus total bar height.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TitlebarSafeInsets {
    pub(super) leading: f32,
    pub(super) trailing: f32,
    pub(super) top: f32,
    pub(super) height: f32,
}

pub(super) use accessibility::{AccessibilityScroll, sample_accessibility_scroll};
pub use continuous_grab::{ContinuousGrab, ContinuousGrabMode};
#[cfg(target_os = "macos")]
pub(super) use ime::AppKitInput;
pub use ime::BuiltinTextTarget;
use ime::ImeCache;
#[cfg(target_os = "macos")]
pub(crate) use ime::ImeSegment;
#[cfg(target_os = "windows")]
pub(super) use ime::windows_clauses;
pub(super) use ime::{ImeSessionStamp, NativeInputResult, NativePreedit};
pub(super) use lifecycle::window_attributes;
use native_drop::FileDrag;
pub(super) use native_drop::{native_drop_target, supports_desktop_hit};
#[cfg(test)]
pub(super) use pointer::mouse_button;
pub(super) use pointer::{
    ContactPhase, MouseSample, PlatformDevice, PlatformPointer, TouchSample, platform_device,
};
pub(super) use pointer_lock::PointerLock;
#[cfg(feature = "backend-wgpu")]
pub(super) use presenter::{SurfaceSchedule, WindowGpu, configuration_error_was_reported};
use window_seam::CaretClock;
pub use window_seam::CursorGrab;
pub(super) use window_seam::PlatformWindowSeam;
pub(super) use window_seam::PointerCaptureFallback;
pub use window_seam::SurfaceCoordinates;
#[cfg(test)]
pub(super) use window_seam::apply_cursor_lock;
pub(super) use window_seam::set_popup_transition_visibility;
pub(super) use window_seam::surface_origin;
pub(super) use window_seam::wait_until;

pub(super) const PLATFORM_RETRY_DELAY: Duration = Duration::from_millis(100);

// Preserve frame policy through presentation backend fallback.
#[derive(Clone, Copy)]
pub(super) struct WindowOptions {
    presentation: presenter::WindowOptions,
    client_titlebar: bool,
}

impl From<&super::HostConfig> for WindowOptions {
    fn from(config: &super::HostConfig) -> Self {
        Self {
            presentation: config.into(),
            client_titlebar: config.client_titlebar,
        }
    }
}

impl WindowOptions {
    pub(super) fn titlebar(
        self,
        size: PhysicalSize<u32>,
        dpi: f64,
        resizable: bool,
    ) -> TitlebarState {
        TitlebarState::from_frame(
            HostWindowId::PRIMARY,
            self.client_titlebar,
            resizable,
            size.to_logical::<f32>(dpi).into(),
        )
    }
}

impl std::ops::Deref for WindowOptions {
    type Target = presenter::WindowOptions;

    fn deref(&self) -> &Self::Target {
        &self.presentation
    }
}

impl std::ops::DerefMut for WindowOptions {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.presentation
    }
}

records! {
    pub(super) struct NativeWindow {
        pub(super) popout_hook: Option<PopoutHitTestRegistration>,
        // Rust drops fields in declaration order. Remove our subclass before AccessKit.
        #[cfg(target_os="macos")]
        macos_ime:Option<fret_platform_macos::MacOsIme>,
        pub(super) accesskit: Adapter,
        // The adapter detaches its input context and subclass while the HWND is still alive.
        #[cfg(all(target_os = "windows", not(test)))]
        windows_ime: Option<fret_platform_windows::WindowsIme>,
        #[cfg(all(target_os = "windows", test))]
        windows_ime: Option<Box<dyn ime::WindowsImeSeam>>,
        #[cfg(all(test, target_os = "windows"))]
        #[allow(dead_code)]
        fake_winit_ime: bool,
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
        #[cfg(all(test, feature = "backend-wgpu"))]
        pub(super) gpu_acquires: u64,
        #[cfg(all(test, feature = "backend-wgpu"))]
        pub(super) next_acquire_override: Option<crate::surface::SurfaceAcquireOutcome>,
        #[cfg(any(feature = "backend-wgpu", all(feature = "backend-cpu", feature = "devtools")))]
        display_refresh: DisplayRefresh,
        #[cfg(feature = "backend-wgpu")]
        pub(super) batch_candidate: Vec<fret_wgpu::BatchBreak>,
        pub(super) options: WindowOptions,
        pub(super) coordinates: SurfaceCoordinates,
        pub(super) environment: HostEnvironment,
        environment_sync: EnvironmentSync<HostEnvironment>,
        pub(super) revealed: bool, pub(super) occluded: bool,
        focused: bool,
        pub(super) a11y: Accessibility, pub(super) modifiers: NativeModifiers,
        a11y_sampled_at: Option<Instant>,
        pub(super) texture_revision: u64,
        #[cfg(feature = "backend-cpu")]
        pub(super) sim_frame_at: Option<Instant>,
        pub(super) cursor: Option<PhysicalPosition<f64>>,
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        pub(super) frame: Option<Instant>,
        pub(super) cursor_outside: bool,
        pub(super) trackpad: TrackpadHandoff,
        #[cfg(target_os = "windows")]
        pub(super) fractional_wheel: super::input::FractionalWheelTail,
        pub(super) caret_clock: CaretClock,
        ime: ImeCache,
        #[cfg(all(test, feature = "backend-cpu"))]
        pub(super) redraw_requests: std::cell::Cell<usize>,
        pub(super) pane_placement: Option<fret_dockspace::PanePlacement>,
        pub(super) dock_mapping: Option<SurfaceMapping>,
        pub(super) dock_escape: bool,
        ui_cursor: CursorIcon,
        pub(super) dock_cursor: Option<CursorIcon>,
        pub(super) titlebar: TitlebarState,
        pub(super) popout_titlebar: Option<LivePopoutTitlebar>,
        lock_cursor_visible: bool,
        pub(super) continuous_grab: ContinuousGrab,
        pub(super) touches: TouchPositions,
        pub(super) files: FileDrag,
        pub(super) popup: Option<PopupWindow>,
        pub(super) in_tree_popups: InTreePopups,
        pub(super) extracted: Option<SurfacePaintIdentity>, pub(super) retiring: bool, pub(super) active: Option<SurfaceId>,
        pub(super) pending: Option<SurfaceId>,
    }
}

impl super::HostSession {
    /// Finish conversion while the old pane still owns focus and its selection.
    #[cfg(target_os = "windows")]
    pub(super) fn complete_before_transfer(&mut self, id: HostWindowId, app: &mut impl HostApp) {
        if !self.ime_blocked(id)
            && let Some((window, _, ui, text)) = self.active_mut(id)
        {
            window.complete_imm32(ui, app, text);
        }
    }

    pub(super) fn show_surface(
        &mut self,
        id: HostWindowId,
        next: Option<SurfaceId>,
        _app: &mut impl HostApp,
    ) -> Option<SurfaceId> {
        #[cfg(target_os = "windows")]
        if self
            .windows
            .get(&id)
            .is_some_and(|window| window.active != next)
        {
            self.complete_before_transfer(id, _app);
        }
        live_window(&mut self.windows, id)?.show(
            next,
            &mut self.surfaces,
            (&mut self.pointer_lock, id),
            Instant::now(),
        )
    }
}

impl NativeWindow {
    accessors! {
        fn new(window: Arc<dyn Window>, accesskit: Adapter, options: WindowOptions) -> Self = {
            #[cfg(target_os="macos")]
            let macos_ime={
                use raw_window_handle::HasWindowHandle;
                let weak=Arc::downgrade(&window);
                window.window_handle().ok().and_then(|handle|{
                    if !window.ime_update(ime::ImeUpdate::Disable){return None;}
                    fret_platform_macos::MacOsIme::attach(handle,move ||{if let Some(w)=weak.upgrade(){w.request_redraw();}})
                })
            };
            let focused = window.focused();
            let inner_size = window.surface_size();
            let coordinates = window.coordinates(1.0)
                .with_policy(options.scale_policy, options.scale_snap);
            let titlebar = options.titlebar(inner_size, coordinates.dpi(), window.is_resizable());
            let mut environment = HostEnvironment::native(window.as_ref(), None, None);
            environment.theme = options.theme.or(environment.theme);
            let mut environment_sync = EnvironmentSync::default();
            environment_sync.observe(coordinates.dpi(), coordinates.scale(), &environment);
            #[cfg(feature = "backend-wgpu")]
            let pacing = WindowPacing::new(window.as_ref(), Instant::now());
            #[cfg(target_os = "windows")]
            let windows_ime = window_seam::win32_handle(window.as_ref())
                .and_then(fret_platform_windows::WindowsIme::new);
            #[cfg(all(target_os = "windows", test))]
            let windows_ime = windows_ime.map(|ime| Box::new(ime) as Box<dyn ime::WindowsImeSeam>);
            Self {
                environment, options,
                environment_sync,
                revealed: false, occluded: false,
                focused,
                #[cfg(target_os = "windows")]
                windows_ime,
                #[cfg(all(test, target_os = "windows"))]
                fake_winit_ime: false,
                #[cfg(target_os="macos")]
                macos_ime,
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
                #[cfg(all(test, feature = "backend-wgpu"))]
                gpu_acquires: 0,
                #[cfg(all(test, feature = "backend-wgpu"))]
                next_acquire_override: None,
                #[cfg(any(feature = "backend-wgpu", all(feature = "backend-cpu", feature = "devtools")))]
                display_refresh: DisplayRefresh::default(),
                #[cfg(feature = "backend-wgpu")]
                batch_candidate: Vec::new(),
                #[cfg(feature = "backend-cpu")]
                cpu: None,
                a11y: Accessibility::default(),
                a11y_sampled_at: None,
                texture_revision: 0,
                #[cfg(feature = "backend-cpu")]
                sim_frame_at: None,
                modifiers: NativeModifiers::default(), cursor: None,
                cursor_outside: false, trackpad: TrackpadHandoff::default(),
                #[cfg(target_os = "windows")]
                fractional_wheel: super::input::FractionalWheelTail::default(),
                caret_clock: CaretClock::new(Instant::now()), ime: ImeCache::default(),
                #[cfg(all(test, feature = "backend-cpu"))]
                redraw_requests: Default::default(),
                pane_placement: None, dock_mapping: None, dock_escape: false,
                ui_cursor: CursorIcon::Default,
                dock_cursor: None,
                titlebar,
                popout_titlebar: None,
                popout_hook: None,
                lock_cursor_visible: true,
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

    // Destruction skips completion. Live transfers go through HostSession::show_surface.
    fn show(
        &mut self,
        surface: Option<SurfaceId>,
        surfaces: &mut Surfaces,
        (lock, id): (&mut PointerLock, HostWindowId),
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
        self.cancel_ime_session(previous_ui.as_deref_mut());
        if let Some(ui) = previous_ui {
            self.caret_clock.tick(ui, now);
        } else {
            self.caret_clock = CaretClock::new(now);
        }
        self.a11y.reset();
        self.a11y_sampled_at = None;
        if self.dock_mapping.is_none() {
            self.touches.clear();
            self.files = FileDrag::default();
            let _ = self.trackpad.retire(now);
        }
        self.pane_placement = None;
        lock.release(id, self);
        let previous = std::mem::replace(&mut self.active, surface);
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
            ui.tree.set_input_modifiers_for_device(
                ui.root,
                InputDeviceId::DEFAULT,
                input_modifiers(modifiers),
            );
        }
    }

    pub(super) fn frame_input(&self, ui: &HostedSurface, dt: f32) -> SurfaceFrameInput {
        if let Some(pane) = self.pane_placement {
            return self.pane_input(pane, ui, dt, self.input_mapping());
        }
        let environment = self.applied_environment(ui);
        let safe_area = environment
            .map(|environment| environment.safe_area)
            .unwrap_or_default();
        let mapping = self
            .popup_coordinates(true)
            .mapping_with_safe_area(safe_area);
        let mut input = frame_input(ui.root, mapping.render_surface(), dt).with_mapping(mapping);
        if let Some(environment) = environment {
            input.viewport = input
                .viewport
                .with_root_font_size(environment.root_font_size);
        }
        if self.popup.is_some() {
            input.root_sizing = fret_core::layout::RootSizing::Pane;
        }
        input
    }

    #[cfg(feature = "external-driver")]
    pub(super) fn driver_capture_mapping(
        &self,
        ui: &HostedSurface,
        config: &super::HostConfig,
    ) -> SurfaceMapping {
        let mapping = self.input_mapping();
        let (width, height) = mapping.render_surface().logical_size();
        if width > 0.0 && height > 0.0 {
            return mapping;
        }
        if let Some(previous) = ui.tree.surface_mapping(ui.root) {
            let (width, height) = previous.render_surface().logical_size();
            if width > 0.0 && height > 0.0 {
                return previous;
            }
        }
        let mut coordinates = self.coordinates;
        coordinates.pixels = [config.width.max(1), config.height.max(1)];
        coordinates.mapping()
    }

    #[cfg(feature = "external-driver")]
    pub(super) fn driver_frame_input(
        &self,
        ui: &HostedSurface,
        dt: f32,
        config: &super::HostConfig,
    ) -> SurfaceFrameInput {
        let mut input = self.frame_input(ui, dt);
        let (width, height) = input.render_surface().logical_size();
        if width <= 0.0 || height <= 0.0 {
            input = input.with_mapping(self.driver_capture_mapping(ui, config));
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
        let mut input = pane_frame_input(pane, ui, dt, mapping);
        if let Some(environment) = self.applied_environment(ui) {
            input.viewport = input
                .viewport
                .with_root_font_size(environment.root_font_size);
        }
        input
    }

    fn applied_environment<'a>(
        &self,
        ui: &'a HostedSurface,
    ) -> Option<&'a AppliedWindowEnvironment> {
        ui.window_environment
            .as_ref()
            .filter(|environment| environment.window == self.window.id())
    }

    pub(super) fn refresh_environment(&mut self, theme: Option<Theme>, refresh_portal: bool) {
        let cached = (!refresh_portal).then_some(&self.environment);
        let observed = HostEnvironment::native(self.window.as_ref(), theme, cached);
        self.environment.refresh(observed, self.options.theme);
        if self
            .environment_sync
            .observe(
                self.coordinates.dpi(),
                self.coordinates.scale(),
                &self.environment,
            )
            .any()
        {
            self.invalidate_popout();
            self.extracted = None;
            self.request_redraw();
        }
    }

    pub(super) fn sync_input_environment(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        input: &mut SurfaceFrameInput,
    ) {
        if self
            .applied_environment(ui)
            .is_none_or(|environment| environment.generation != self.environment_sync.generation())
        {
            self.sync_surface_environment(surface, ui, app, input);
        }
    }

    pub(super) fn sync_surface_environment(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl super::HostApp,
        input: &mut SurfaceFrameInput,
    ) {
        let safe_area =
            self.environment
                .sync(surface, ui, app, input, self.popup_coordinates(true));
        ui.window_environment = Some(AppliedWindowEnvironment {
            window: self.window.id(),
            generation: self.environment_sync.generation(),
            safe_area,
            root_font_size: input.viewport.root_font_size(),
        });
    }

    // The renderer may clamp its attachment independently of the OS client area.
    pub(super) fn client_size(&self) -> [f32; 2] {
        self.inner_size
            .to_logical::<f32>(self.coordinates.dpi())
            .into()
    }

    pub(super) fn point(&self, cursor: PhysicalPosition<f64>) -> Option<[f32; 2]> {
        self.input_mapping()
            .hit_point([cursor.x as f32, cursor.y as f32])
    }

    pub(super) fn input_mapping(&self) -> SurfaceMapping {
        self.dock_mapping
            .unwrap_or_else(|| self.popup_coordinates(false).mapping())
    }

    fn popup_coordinates(&self, preparing_frame: bool) -> SurfaceCoordinates {
        self.popup.as_ref().map_or(self.coordinates, |popup| {
            popup.coordinates(self.coordinates, preparing_frame)
        })
    }

    pub(super) fn request_redraw(&self) {
        #[cfg(all(test, feature = "backend-cpu"))]
        self.redraw_requests.set(self.redraw_requests.get() + 1);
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

    #[cfg(target_os = "windows")]
    pub(super) fn modal_deadline(&self, timer_deadline: Option<Instant>) -> Option<Instant> {
        if self.retiring
            || self.occluded
            || self.coordinates.pixels.contains(&0)
            || self.window.is_minimized() == Some(true)
        {
            return None;
        }
        #[cfg(feature = "backend-wgpu")]
        if !self.has_cpu_presenter() {
            if self.surface_schedule.configuration_rejected {
                return None;
            }
            if let Some(retry_at) = self.surface_schedule.retry_at {
                return Some(retry_at);
            }
            return self
                .pacing
                .ready_deadline()
                .into_iter()
                .chain(timer_deadline)
                .min();
        }
        #[cfg(feature = "backend-cpu")]
        return self.sim_frame_at.into_iter().chain(timer_deadline).min();
        #[cfg(not(feature = "backend-cpu"))]
        timer_deadline
    }

    pub(super) fn redraw_on_move(&mut self, now: Instant, timer_due: bool) {
        self.invalidate_display_refresh();
        if self.occluded || self.coordinates.pixels.contains(&0) {
            return;
        }
        #[cfg(feature = "backend-wgpu")]
        if !self.has_cpu_presenter() {
            if self.surface_schedule.configuration_rejected {
                return;
            }
            if self.surface_schedule.retry_at.is_some() {
                let _ = self.surface_wake(now);
                return;
            }
            if self.pacing.promote_due(now) {
                self.window.redraw();
                return;
            }
            if self.surface_dirty
                && matches!(
                    self.options.display_color,
                    crate::surface::DisplayColor::Hdr { .. }
                )
            {
                self.request_redraw();
                return;
            }
        }
        #[cfg(feature = "backend-cpu")]
        let timer_due = self.sim_frame_at.take_if(|at| *at <= now).is_some() || timer_due;
        #[cfg(not(any(feature = "backend-cpu", feature = "backend-wgpu")))]
        let _ = now;
        if timer_due
            || self
                .popup
                .as_ref()
                .is_some_and(|popup| popup.is_transitioning())
        {
            self.request_redraw();
        }
    }

    pub(super) fn invalidate_display_refresh(&mut self) {
        #[cfg(feature = "backend-wgpu")]
        if matches!(
            self.options.display_color,
            crate::surface::DisplayColor::Hdr { .. }
        ) && let Some(graphics) = &mut self.gpu
        {
            graphics.invalidate_display();
            self.surface_dirty = true;
        }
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
            #[cfg(target_os = "macos")]
            if let Ok(handle) = self.window.window_handle()
                && let Some(fps) = fret_platform_macos::window::screen_max_fps_for_window(handle)
                && fps > 0
            {
                return Some(u64::from(fps) * 1000);
            }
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
        if !focused {
            self.reset_titlebar();
        }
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
            #[cfg(not(target_os = "windows"))]
            PlatformEffect::SetImeCursorArea(area) => {
                self.window.ime_update(ime::ImeUpdate::CursorArea(area));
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

    pub(super) fn set_titlebar(&mut self, state: TitlebarState) {
        let previous = self.effective_cursor();
        self.titlebar = state;
        self.sync_cursor(previous);
    }

    pub(super) fn invalidate_popout(&mut self) {
        if let Some(live) = &self.popout_titlebar {
            live.invalidate();
            self.titlebar.reset();
        }
    }

    pub(super) fn sync_titlebar_geometry(&mut self, event: &winit::event::WindowEvent) {
        let previous = self.effective_cursor();
        if matches!(
            event,
            winit::event::WindowEvent::SurfaceResized(_)
                | winit::event::WindowEvent::ScaleFactorChanged { .. }
        ) {
            self.invalidate_popout();
        }
        self.titlebar.observe_geometry(event);
        self.sync_cursor(previous);
    }

    pub(super) fn reset_titlebar(&mut self) {
        let mut state = self.titlebar;
        state.reset();
        self.set_titlebar(state);
    }

    fn effective_cursor(&self) -> CursorIcon {
        self.titlebar
            .resize_cursor()
            .or(self.dock_cursor)
            .unwrap_or(self.ui_cursor)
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

    pub(super) fn release_on_blur(&mut self, now: Instant, ui: Option<&mut super::HostedSurface>) {
        self.cancel_ime_session(ui);
        self.touches.clear();
        let _ = self.trackpad.retire(now);
        self.files.leave();
    }

    fn set_capture_cursor(&mut self, visible: bool) {
        self.lock_cursor_visible = visible;
        self.window
            .cursor_visible(visible && self.effective_cursor() != CursorIcon::None);
    }

    fn begin_pointer_capture(&mut self, owner: LockOwner) -> bool {
        match owner {
            LockOwner::None => false,
            LockOwner::FretWidget => {
                self.continuous_grab.begin(
                    self.cursor.map(|pos| [pos.x, pos.y]),
                    self.coordinates.pixels.map(f64::from),
                    |mode| self.window.grab(mode),
                    |pos| {
                        self.window
                            .warp_cursor(PhysicalPosition::new(pos[0], pos[1]))
                    },
                ) != ContinuousGrabMode::Inactive
            }
            LockOwner::EngineFpsLook | LockOwner::EngineCameraOrbit => {
                self.window.grab(CursorGrab::Lock) || self.window.grab(CursorGrab::Confine)
            }
        }
    }

    fn end_pointer_capture(&mut self, owner: LockOwner) -> bool {
        let released = if owner == LockOwner::FretWidget {
            self.continuous_grab
                .end_in_window(self.window.as_ref(), &mut self.cursor)
        } else {
            self.window.grab(CursorGrab::Release)
        };
        self.set_capture_cursor(true);
        if !released {
            self.window.cursor_visible(true);
        }
        released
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
            RedrawRequest::Idle | RedrawRequest::Timer => return None,
            RedrawRequest::Requested(at) => {
                self.pace
                    .await_frame_callback(at.saturating_duration_since(self.epoch));
            }
            RedrawRequest::Ready => {}
        }
        self.epoch.checked_add(self.pace.wake_deadline())
    }

    fn ready_deadline(&self) -> Option<Instant> {
        if self.request.get() != RedrawRequest::Ready {
            return None;
        }
        self.epoch.checked_add(self.pace.wake_deadline())
    }

    fn promote_due(&self, now: Instant) -> bool {
        if self.ready_deadline().is_some_and(|at| at <= now) {
            self.timer_redraw();
            return true;
        }
        false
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
    mut deliver: impl FnMut(&mut dyn FnMut() -> accesskit::TreeUpdate),
) -> Option<Instant> {
    let Some((surface, ui)) = active else {
        *sampled_at = None;
        bridge.clear_window_if_active(deliver);
        return None;
    };
    if !bridge.is_active() {
        return None;
    }
    bridge.begin_virtual_viewport_publish();
    app.publish_virtual_viewports(surface, ui, bridge);
    ui.publish_mounted_virtual_viewports_inner(bridge);
    for mount in app.frame_mounts(surface) {
        ui.publish_bundle_virtual_viewports(mount, bridge);
    }
    bridge.finish_auto_virtual_viewport_pass();
    let target = GraftTarget::new(ui.tree_id, coordinates.scale());
    let frame = sample_accessibility_scroll(ui, sampled_at, now);
    bridge.begin_custom_text_publish(&ui.tree, ui.root, ui.tree_id);
    app.publish_custom_text_a11y(surface, ui, text, bridge);
    bridge.finish_custom_text_publish();
    let mut accepted = false;
    bridge.update_if_active_with_scroll(&ui.tree, ui.root, text, target, frame, |produce| {
        accepted = false;
        deliver(&mut || {
            accepted = true;
            produce()
        });
    });
    if accepted && bridge.has_pending_projection() {
        return Some(now);
    }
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
mod pacing_tests;

pub(super) fn pane_frame_input(
    pane: fret_dockspace::PanePlacement,
    ui: &HostedSurface,
    dt: f32,
    mapping: SurfaceMapping,
) -> SurfaceFrameInput {
    let scale = mapping.scale();
    let size = [
        pane.layout_bounds().width * scale,
        pane.layout_bounds().height * scale,
    ];
    let local = SurfaceMapping::new(
        size,
        fret_render::Rect::new(0.0, 0.0, size[0], size[1]),
        mapping.dpi(),
        scale,
        [0.0; 4],
    );
    pane.frame_input(
        ui.root,
        local.render_surface(),
        dt,
        ui.next_native_frame_epoch(),
    )
    .with_mapping(local)
}

#[cfg(test)]
#[test]
fn accessibility_continuation_requires_an_accepted_factory() {
    use fret_core::{NodeKind, NodeStyle, UiTree};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    bridge.set_frame_node_budget(std::num::NonZeroUsize::new(1));
    let mut sampled = None;
    let now = Instant::now();
    let mut text = fret_core::text::TextLayoutCache::new();
    let mut offer = |ui: &mut HostedSurface, accept: bool| {
        publish_accessibility(
            &mut bridge,
            Some((SurfaceId(1), ui)),
            SurfaceCoordinates::new([80, 80], 1., 1.),
            (&mut text, &mut ()),
            &mut sampled,
            now,
            |factory| {
                if accept {
                    let _ = factory();
                }
            },
        )
    };
    assert_eq!(offer(&mut ui, true), None);
    for _ in 0..3 {
        ui.tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
    }
    assert_eq!(offer(&mut ui, true), Some(now));
    assert_eq!(offer(&mut ui, false), None);
    assert_eq!(offer(&mut ui, true), Some(now));
    assert_eq!(offer(&mut ui, true), None);
}
