use std::time::{Duration, Instant};

#[cfg(test)]
use fret_core::LockOwner;
use fret_core::{CursorIcon, SurfaceMapping, UiScalePolicy, UiScaleSnap, layout::Edges};
use fret_render::UiSurface;
#[cfg(any(
    test,
    target_os = "linux",
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
use winit::window::ImeSurroundingText;
#[cfg(all(
    not(target_os = "windows"),
    any(feature = "backend-cpu", feature = "backend-wgpu", test)
))]
use winit::window::{ImeCapabilities, ImeEnableRequest};
#[cfg(not(target_os = "windows"))]
use winit::{
    dpi::{LogicalPosition, LogicalSize},
    window::{ImeRequest, ImeRequestData, ImeRequestError},
};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event_loop::{ActiveEventLoop, ControlFlow},
    window::{CursorGrabMode, Window},
};

use super::super::HostedSurface;
#[cfg(any(test, not(target_os = "windows")))]
use super::ime::ImeUpdate;
use super::native_drop::{FileDrag, winit_file_drag};
use super::pointer::PlatformPointer;
use crate::records;

// Winit's constructor accepts lengths strictly below its advertised limit.
#[cfg(any(
    test,
    target_os = "linux",
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
pub(super) const IME_SURROUNDING_MAX_BYTES: usize = ImeSurroundingText::MAX_TEXT_BYTES - 1;

/// Result of requesting native IME enablement on a window.
#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        any(feature = "backend-cpu", feature = "backend-wgpu")
    )
))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::session) enum ImeEnableOutcome {
    /// Native IME was freshly enabled; await the platform's `Ime::Enabled` ack.
    EnabledPendingAck,
    /// Native IME was already enabled and updated in place; no fresh ack will arrive.
    AlreadyActive,
    /// Enabling or updating native IME failed and should be retried.
    Failed,
}

/// The native input and window operations required by a hosted surface.
pub(in crate::session) trait PlatformWindowSeam {
    type Event;
    type EventLoop: ?Sized;

    fn coordinates(&self, zoom: f64) -> SurfaceCoordinates;
    /// Backing pixels per desktop unit for this window's position and client geometry.
    fn desktop_scale(&self) -> f64 {
        1.0
    }
    fn pointer_event(&self, event: &Self::Event) -> Option<PlatformPointer>;
    fn file_drag_event(
        &self,
        events: &Self::EventLoop,
        drag: &mut FileDrag,
        event: Self::Event,
        enabled: bool,
    );
    fn redraw(&self);
    fn focused(&self) -> bool;
    fn activate(&self);
    fn cursor(&self, icon: CursorIcon);
    fn grab(&self, mode: CursorGrab) -> bool;
    fn cursor_visible(&self, visible: bool);
    fn warp_cursor(&self, _position: PhysicalPosition<f64>) -> bool {
        false
    }
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn supports_surrounding_text(&self) -> bool;
    #[cfg(any(test, not(target_os = "windows")))]
    fn ime_update(&self, update: ImeUpdate) -> bool;
    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn ime_enable(&self, area: [f64; 4]) -> ImeEnableOutcome {
        if self.ime_update(ImeUpdate::Enable(area)) {
            ImeEnableOutcome::EnabledPendingAck
        } else {
            ImeEnableOutcome::Failed
        }
    }
    #[cfg(all(
        target_os = "linux",
        any(test, feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    fn ime_enable_with_surrounding(
        &self,
        area: [f64; 4],
        surrounding: ImeUpdate,
    ) -> ImeEnableOutcome {
        let outcome = self.ime_enable(area);
        if outcome != ImeEnableOutcome::Failed && self.ime_update(surrounding) {
            outcome
        } else {
            ImeEnableOutcome::Failed
        }
    }

    #[cfg(test)]
    fn release_pointer_capture(&self, owner: &mut LockOwner, show_cursor: bool) -> bool {
        let released = apply_cursor_lock(
            owner,
            LockOwner::None,
            true,
            |mode| self.grab(mode),
            |visible| self.cursor_visible(visible && show_cursor),
        );
        if !released {
            self.cursor_visible(true);
        }
        released
    }

    fn redraw_before(&self, now: Instant, deadline: Option<Instant>) -> Option<Instant> {
        if deadline.is_some_and(|deadline| deadline <= now) {
            self.redraw();
            None
        } else {
            deadline
        }
    }
}

impl PlatformWindowSeam for dyn Window + '_ {
    type Event = winit::event::WindowEvent;
    type EventLoop = dyn ActiveEventLoop;

    fn coordinates(&self, zoom: f64) -> SurfaceCoordinates {
        let size = self.surface_size();
        SurfaceCoordinates::new([size.width, size.height], self.scale_factor(), zoom)
    }

    fn desktop_scale(&self) -> f64 {
        if cfg!(target_os = "macos") {
            self.scale_factor()
        } else {
            1.0
        }
    }

    fn pointer_event(&self, event: &Self::Event) -> Option<PlatformPointer> {
        PlatformPointer::from_winit(event)
    }

    fn file_drag_event(
        &self,
        events: &Self::EventLoop,
        drag: &mut FileDrag,
        event: Self::Event,
        enabled: bool,
    ) {
        winit_file_drag(events, drag, event, enabled);
    }

    fn redraw(&self) {
        self.request_redraw();
    }

    fn focused(&self) -> bool {
        #[cfg(target_os = "windows")]
        if let Some(hwnd) = win32_handle(self) {
            // An owned popup can receive keyboard focus without the non-client
            // activation message that winit uses to mark it focused.
            return fret_platform_windows::window::focused(hwnd);
        }
        self.has_focus()
    }

    fn activate(&self) {
        self.focus_window();
    }

    fn cursor(&self, icon: CursorIcon) {
        if let Some(icon) = super::super::input::cursor_icon(icon) {
            self.set_cursor(icon.into());
        }
    }

    fn grab(&self, mode: CursorGrab) -> bool {
        self.set_cursor_grab(match mode {
            CursorGrab::Release => CursorGrabMode::None,
            CursorGrab::Lock => CursorGrabMode::Locked,
            CursorGrab::Confine => CursorGrabMode::Confined,
        })
        .is_ok()
    }

    fn cursor_visible(&self, visible: bool) {
        self.set_cursor_visible(visible);
    }

    fn warp_cursor(&self, position: PhysicalPosition<f64>) -> bool {
        self.set_cursor_position(position.into()).is_ok()
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "windows"),
            any(feature = "backend-cpu", feature = "backend-wgpu")
        )
    ))]
    fn supports_surrounding_text(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            matches!(
                self.window_handle().map(|handle| handle.as_raw()),
                Ok(RawWindowHandle::Wayland(_))
            )
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    #[cfg(all(
        not(target_os = "windows"),
        any(test, feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    fn ime_enable(&self, [x, y, width, height]: [f64; 4]) -> ImeEnableOutcome {
        let area = ImeRequestData::default().with_cursor_area(
            LogicalPosition::new(x, y).into(),
            LogicalSize::new(width, height).into(),
        );
        let mut caps = ImeCapabilities::new().with_cursor_area();
        let mut data = area.clone();
        if self.supports_surrounding_text() {
            caps = caps.with_surrounding_text();
            let Ok(empty) = ImeSurroundingText::new(String::new(), 0, 0) else {
                return ImeEnableOutcome::Failed;
            };
            data = data.with_surrounding_text(empty);
        }
        let Some(enable) = ImeEnableRequest::new(caps, data) else {
            return ImeEnableOutcome::Failed;
        };
        match self.request_ime_update(ImeRequest::Enable(enable)) {
            Ok(()) => ImeEnableOutcome::EnabledPendingAck,
            Err(ImeRequestError::AlreadyEnabled) => {
                if self.request_ime_update(ImeRequest::Update(area)).is_ok() {
                    ImeEnableOutcome::AlreadyActive
                } else {
                    ImeEnableOutcome::Failed
                }
            }
            Err(_) => ImeEnableOutcome::Failed,
        }
    }

    #[cfg(all(
        target_os = "linux",
        any(test, feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    fn ime_enable_with_surrounding(
        &self,
        [x, y, w, h]: [f64; 4],
        surrounding: ImeUpdate,
    ) -> ImeEnableOutcome {
        let ImeUpdate::Surrounding {
            text,
            cursor,
            anchor,
        } = surrounding
        else {
            return ImeEnableOutcome::Failed;
        };
        let Ok(excerpt) = ImeSurroundingText::new(text, cursor, anchor) else {
            return ImeEnableOutcome::Failed;
        };
        let caps = ImeCapabilities::new()
            .with_cursor_area()
            .with_surrounding_text();
        let data = ImeRequestData::default()
            .with_cursor_area(
                LogicalPosition::new(x, y).into(),
                LogicalSize::new(w, h).into(),
            )
            .with_surrounding_text(excerpt);
        let Some(enable) = ImeEnableRequest::new(caps, data.clone()) else {
            return ImeEnableOutcome::Failed;
        };
        match self.request_ime_update(ImeRequest::Enable(enable)) {
            Ok(()) => ImeEnableOutcome::EnabledPendingAck,
            Err(ImeRequestError::AlreadyEnabled) => {
                if self.request_ime_update(ImeRequest::Update(data)).is_ok() {
                    ImeEnableOutcome::AlreadyActive
                } else {
                    ImeEnableOutcome::Failed
                }
            }
            Err(_) => ImeEnableOutcome::Failed,
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn ime_update(&self, update: ImeUpdate) -> bool {
        let area = |[x, y, width, height]: [f64; 4]| {
            ImeRequestData::default().with_cursor_area(
                LogicalPosition::new(x, y).into(),
                LogicalSize::new(width, height).into(),
            )
        };
        let request = match update {
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            ImeUpdate::Enable(rect) => {
                return self.ime_enable(rect) != ImeEnableOutcome::Failed;
            }
            ImeUpdate::Disable => {
                return match self.request_ime_update(ImeRequest::Disable) {
                    Ok(()) | Err(ImeRequestError::NotEnabled) => true,
                    Err(error) => {
                        eprintln!("Failed to disable native IME: {error}");
                        false
                    }
                };
            }
            ImeUpdate::CursorArea(rect) => ImeRequest::Update(area(rect)),
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            ImeUpdate::Surrounding {
                text,
                cursor,
                anchor,
            } => {
                let Ok(surrounding) = ImeSurroundingText::new(text, cursor, anchor) else {
                    return false;
                };
                ImeRequest::Update(ImeRequestData::default().with_surrounding_text(surrounding))
            }
        };
        self.request_ime_update(request).is_ok()
    }

    #[cfg(all(test, target_os = "windows"))]
    fn ime_update(&self, _update: ImeUpdate) -> bool {
        // Live tests can explicitly run the winit event protocol with synthetic events.
        true
    }
}

#[cfg(not(target_os = "windows"))]
pub(in crate::session) fn surface_origin(window: &dyn Window) -> Option<PhysicalPosition<i32>> {
    let outer = window.outer_position().ok()?;
    let offset = window.surface_position();
    Some(PhysicalPosition::new(
        outer.x.saturating_add(offset.x),
        outer.y.saturating_add(offset.y),
    ))
}

#[cfg(target_os = "windows")]
pub(in crate::session) fn surface_origin(window: &dyn Window) -> Option<PhysicalPosition<i32>> {
    // Winit beta.4 returns the GetClientRect origin, which omits the title bar and frame.
    let [x, y] = fret_platform_windows::window::client_origin(win32_handle(window)?)?;
    Some(PhysicalPosition::new(x, y))
}

#[cfg(target_os = "windows")]
pub(super) fn focus_on_window_thread(window: &dyn Window) {
    if let Some(hwnd) = win32_handle(window) {
        fret_platform_windows::window::focus(hwnd);
    }
}

/// Keep redraw delivery and focus while preparing a new backing for a popup.
#[cfg(target_os = "windows")]
pub(in crate::session) fn set_popup_transition_visibility(window: &dyn Window, visible: bool) {
    if let Some(handle) = win32_handle(window) {
        fret_platform_windows::window::set_popup_transition_visibility(handle, visible);
    }
}

#[cfg(target_os = "macos")]
pub(in crate::session) fn set_popup_transition_visibility(window: &dyn Window, visible: bool) {
    use winit::raw_window_handle::HasWindowHandle;

    if let Ok(handle) = window.window_handle() {
        fret_platform_macos::window::set_window_alpha(handle, if visible { 1.0 } else { 0.0 });
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(in crate::session) fn set_popup_transition_visibility(_: &dyn Window, _: bool) {}

#[cfg(target_os = "windows")]
pub(super) fn win32_handle(window: &dyn Window) -> Option<std::num::NonZeroIsize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    Some(handle.hwnd)
}

pub(in crate::session) fn wait_until(
    event_loop: &dyn ActiveEventLoop,
    now: Instant,
    deadline: Option<Instant>,
) {
    event_loop.set_control_flow(match deadline {
        Some(deadline) => ControlFlow::WaitUntil(deadline.max(now)),
        None => ControlFlow::Wait,
    });
}

records! {
    /// Conversion between physical client pixels and logical surface coordinates.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct SurfaceCoordinates {
        /// Physical width and height of the client surface.
        pub pixels: [u32; 2], dpi: f64, zoom: f64, policy: UiScalePolicy, snap: UiScaleSnap,
    }
    impl SurfaceCoordinates {
        /// Normalizes unusable scale components to 1.0.
        pub fn new(pixels: [u32; 2], dpi: f64, zoom: f64) -> Self {
            let fallback = |value| if valid_scale(value) { value } else { 1.0 };
            let (dpi, zoom) = (fallback(dpi), fallback(zoom));
            let (dpi, zoom) = if valid_scale(dpi * zoom) { (dpi, zoom) } else { (1.0, 1.0) };
            Self { pixels, dpi, zoom, policy: UiScalePolicy::NativeDpi, snap: UiScaleSnap::Continuous }
        }
        /// Effective physical pixels per logical unit.
        pub fn scale(self) -> f64 { f64::from(self.mapping().scale()) }
        /// Native window scale factor.
        pub fn dpi(self) -> f64 { self.dpi }
        /// Application zoom multiplier.
        pub fn zoom(self) -> f64 { self.zoom }
        pub(in crate::session) fn set_zoom(&mut self, zoom: f64) { *self = Self::new(self.pixels, self.dpi, zoom).with_policy(self.policy, self.snap); }
        /// Select how to resolve and round the effective UI scale.
        #[must_use]
        pub fn with_policy(mut self, policy: UiScalePolicy, snap: UiScaleSnap) -> Self { self.policy = policy; self.snap = snap; self }
        /// Convert a physical client point to logical coordinates.
        pub fn logical(self, xy: [f64; 2]) -> [f32; 2] { self.mapping().logical_point(xy.map(|p| p as f32)) }
        /// Convert a physical displacement without applying the surface origin.
        pub fn logical_delta(self, xy: [f64; 2]) -> [f32; 2] { xy.map(|p| (p / self.scale()) as f32) }
        /// Resolve the render target for this coordinate mapping.
        pub fn surface(self) -> UiSurface { self.mapping().render_surface() }
        /// Resolve the full mapping with zero safe-area insets.
        pub fn mapping(self) -> SurfaceMapping { self.mapping_with_safe_area(Edges::default()) }
        pub(in crate::session) fn mapping_with_safe_area(self, safe_area: Edges<f32>) -> SurfaceMapping {
            self.policy.resolve(self.pixels.map(|px| px as f32), self.dpi as f32, self.zoom as f32, self.snap,
                safe_area.map(|edge| edge * self.dpi as f32))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::session) enum PointerCaptureFallback {
    Cancel,
    Retain,
}

/// Requested native pointer constraint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorGrab {
    /// Remove cursor constraints.
    Release,
    /// Lock the pointer for relative motion.
    Lock,
    /// Keep the cursor inside the window.
    Confine,
}

#[cfg(test)]
pub(in crate::session) fn apply_cursor_lock(
    current: &mut LockOwner,
    owner: LockOwner,
    hide_widget_cursor: bool,
    mut grab: impl FnMut(CursorGrab) -> bool,
    set_visible: impl FnOnce(bool),
) -> bool {
    let visible = match owner {
        LockOwner::None => true,
        LockOwner::FretWidget => !hide_widget_cursor,
        LockOwner::EngineFpsLook | LockOwner::EngineCameraOrbit => false,
    };
    if owner == *current {
        if owner == LockOwner::FretWidget {
            set_visible(visible);
        }
        return true;
    }
    if *current != LockOwner::None && owner != LockOwner::None {
        return false;
    }
    let grabbed = if owner == LockOwner::None {
        grab(CursorGrab::Release)
    } else {
        grab(CursorGrab::Lock) || grab(CursorGrab::Confine)
    };
    if grabbed || owner == LockOwner::None {
        set_visible(visible);
        *current = owner;
    }
    grabbed
}

impl SurfaceCoordinates {
    /// Updates the DPI while retaining the last physical extent until a resize event.
    /// Returns a clamped physical size when the estimated platform proposal exceeds `limit`.
    pub fn change_dpi(
        &mut self,
        dpi: f64,
        size: PhysicalSize<u32>,
        limit: Option<u32>,
    ) -> Option<PhysicalSize<u32>> {
        let previous_dpi = self.dpi;
        *self = Self::new(self.pixels, dpi, self.zoom).with_policy(self.policy, self.snap);
        let limit = limit?;
        if self.dpi == previous_dpi || size.width == 0 || size.height == 0 {
            return None;
        }
        let proposed = size.to_logical::<f64>(previous_dpi).to_physical(self.dpi);
        oversized_proposal(proposed, limit)
    }
}

pub(super) fn oversized_proposal(size: PhysicalSize<u32>, limit: u32) -> Option<PhysicalSize<u32>> {
    let [width, height] = clamped_pixels(size, limit);
    (size.width != 0 && size.height != 0 && (width != size.width || height != size.height))
        .then_some(PhysicalSize::new(width.max(1), height.max(1)))
}

fn valid_scale(value: f64) -> bool {
    let scale = value as f32;
    scale > 0.0 && scale.is_finite() && (f64::from(u32::MAX) / value) < f64::from(f32::MAX)
}

pub(super) fn clamped_pixels(size: PhysicalSize<u32>, limit: u32) -> [u32; 2] {
    [size.width.min(limit), size.height.min(limit)]
}

pub(in crate::session) struct CaretClock(Instant);

impl CaretClock {
    pub(super) fn new(now: Instant) -> Self {
        Self(now)
    }

    pub(in crate::session) fn tick(&mut self, ui: &mut HostedSurface, now: Instant) -> bool {
        let previous = std::mem::replace(&mut self.0, now);
        if ui.tree.has_pending_touch_highlight() {
            ui.tree.sample_frame_time(ui.control_clock_ns(now));
        }
        ui.tree
            .tick_caret(now.duration_since(previous).as_secs_f32())
    }

    pub(in crate::session) fn tick_for_wait(
        &mut self,
        ui: &mut HostedSurface,
        now: Instant,
    ) -> (bool, Option<Instant>) {
        let changed = self.tick(ui, now);
        let deadline = ui
            .tree
            .caret_redraw_after(ui.root)
            .map(|seconds| now + Duration::from_secs_f32(seconds));
        (changed, deadline)
    }
}

#[test]
fn failed_native_cursor_release_still_clears_ownership_and_reveals_the_cursor() {
    let mut owner = LockOwner::FretWidget;
    let mut visible = false;
    let mut grab_modes = Vec::new();
    assert!(!apply_cursor_lock(
        &mut owner,
        LockOwner::None,
        true,
        |mode| {
            grab_modes.push(mode);
            false
        },
        |show| visible = show,
    ));
    assert_eq!(grab_modes, [CursorGrab::Release]);
    assert_eq!(owner, LockOwner::None);
    assert!(visible);
}

#[cfg(test)]
#[path = "test_support/window_seam.rs"]
pub(super) mod tests;
