//! Orchestrate native input decoding, admission, routing, and dispatch.

mod decode;
mod dock_router;
mod file_drop;
mod modal_fence;
mod surface_dispatch;
#[cfg(target_os = "windows")]
mod windows_ime;

pub(super) use decode::{PendingRawRelease, RawReleaseWait, WheelBatch};
#[cfg(test)]
pub(super) use decode::{native_touch_input, wheel_phase};
pub(in crate::session) use dock_router::{DockGestures, DockScroll};
pub(in crate::session) use file_drop::FileDropTarget;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) use surface_dispatch::{apply_input_lock, failed_lock_acquisition};

use std::time::Instant;

use fret_core::input::{InputDeviceId, PointerPhase as Mouse, ScrollPhase};
use fret_core::{InputEvent, InputOrigin, InputResponse, InputSample, PointerId};
use winit::{event::WindowEvent, event_loop::ActiveEventLoop, window::WindowId};

use super::Driver;
use crate::HostWindowId;
use crate::session::input::{NativeScroll, PhysicalPress};
use crate::session::window::{ImeSessionStamp, PlatformWindowSeam, live_window};
use crate::session::{HostApp, HostError, NativeKey};

pub(super) fn notify_window_moved(
    app: &mut impl HostApp,
    id: HostWindowId,
    position: winit::dpi::PhysicalPosition<i32>,
    coordinates: crate::session::SurfaceCoordinates,
) {
    app.on_window_moved(id, [position.x, position.y], coordinates.dpi() as f32);
}

#[cfg(test)]
use self::{
    decode::{
        RAW_RELEASE_RECONCILE_GRACE, RawReleaseDecision, decide_raw_release,
        fractional_wheel_overlay, locked_motion, resolve_raw_mouse_device, retire_window_presses,
        touchpad_gesture,
    },
    dock_router::{DockScrollStream, ScrollReceiver, dock_pointer_position},
    modal_fence::{InputFence, degrade_for_cleanup, modal_cleanup, modal_touch_cleanup},
};
#[cfg(test)]
use crate::{
    SurfaceId,
    driver_core::MouseMotionBatch,
    session::{
        HostedSurface, LockOwner, SurfaceCoordinates,
        docking::DOCK_SURFACE,
        driver::drain_actions,
        input::{NativeInput, TrackpadHandoff},
        window::{ContactPhase, PointerCaptureFallback, TouchSample},
    },
};
#[cfg(test)]
use dockspace::{DesktopDragInput, ItemId, LogicalPoint};
#[cfg(all(test, feature = "backend-cpu"))]
use fret_core::NodeId;
#[cfg(test)]
use fret_core::{Modifiers, PointerButton, UiTree, input::ScrollSourceId, text::TextLayoutCache};
#[cfg(test)]
use fret_dockspace::PaneCapture;
#[cfg(test)]
use winit::{
    dpi::PhysicalPosition,
    event::{MouseScrollDelta, ScrollSource, TouchPhase},
};

#[cfg(test)]
pub(super) fn dispatch_stamped_input(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    stamp: InputStamp,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    surface_dispatch::dispatch_stamped_input(ui, event, origin, stamp, Instant::now(), clipboard)
}

#[derive(Clone, Copy, Default)]
pub(in crate::session) enum InputStamp<'a> {
    #[default]
    Unstamped,
    Pointer(InputDeviceId, Option<PhysicalPress>),
    Transfer(PhysicalPress),
    Scroll(NativeScroll),
    DeleteSurrounding(ImeSessionStamp, usize, usize),
    Ime(ImeSessionStamp, &'a [fret_core::text::PreeditClause]),
    #[cfg(target_os = "macos")]
    AppKit(ImeSessionStamp, &'a crate::session::window::AppKitInput),
    FileDrop(&'a FileDropTarget),
}

impl InputStamp<'_> {
    fn ime(self) -> Option<ImeSessionStamp> {
        match self {
            Self::Ime(stamp, _) | Self::DeleteSurrounding(stamp, ..) => Some(stamp),
            #[cfg(target_os = "macos")]
            Self::AppKit(stamp, _) => Some(stamp),
            _ => None,
        }
    }

    fn has_interceptable_event(self) -> bool {
        !matches!(self, Self::DeleteSurrounding(..))
    }

    fn for_press(press: Option<PhysicalPress>) -> Self {
        press.map_or(Self::Unstamped, |press| {
            Self::Pointer(press.device, Some(press))
        })
    }

    fn press(self) -> Option<PhysicalPress> {
        match self {
            Self::Pointer(_, press) => press,
            Self::Transfer(press) => Some(press),
            _ => None,
        }
    }

    fn device(self) -> Option<InputDeviceId> {
        match self {
            Self::Pointer(device, _) => Some(device),
            Self::Transfer(press) => Some(press.device),
            Self::Scroll(scroll) => Some(scroll.sample.source().device()),
            _ => None,
        }
    }

    fn scroll(self, event: &InputEvent) -> Option<NativeScroll> {
        match self {
            Self::Scroll(scroll) => Some(scroll.routed(event)),
            _ => None,
        }
    }
}

impl<A: HostApp> Driver<A> {
    fn keyboard_surface(&self, id: HostWindowId) -> Option<&crate::session::HostedSurface> {
        let surface = match self.session.windows.get(&id) {
            Some(window) => window.active?,
            None if id == HostWindowId::PRIMARY => crate::SurfaceId::ROOT,
            None => return None,
        };
        self.session.surface(surface)
    }

    pub(super) fn dispatch_native_sample(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        sample: InputSample,
        stamp: InputStamp,
    ) -> InputResponse {
        self.dispatch_native_sample_at(event_loop, id, sample, stamp, Instant::now())
    }

    fn dispatch_native_sample_at(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        mut sample: InputSample,
        stamp: InputStamp,
        now: Instant,
    ) -> InputResponse {
        self.session.driver.note_input();
        if self.session.modal_blocks_window(id) && !stamp.modal_cleanup(sample.event_mut()) {
            if let Some(window) = live_window(&mut self.session.windows, id) {
                window.reset_titlebar();
            }
            return InputResponse::default().with(|response| response.consumed = true);
        }
        if sample.origin() != InputOrigin::TouchEmulated
            && self.route_titlebar(event_loop, id, sample.event(), stamp, now)
        {
            return InputResponse::default().with(|response| response.consumed = true);
        }
        if id == HostWindowId::PRIMARY
            && self.session.dock.is_some()
            && sample.event().pointer_id().is_some()
        {
            let scroll = stamp.scroll(sample.event());
            if let Some(scroll) = scroll.filter(|scroll| {
                scroll.state.is_some() && scroll.sample.phase() == ScrollPhase::Started
            }) {
                let source = scroll.sample.source();
                let old = self.session.dock.as_mut().and_then(|dock| {
                    dock.scroll
                        .sequences
                        .remove(&(source.device(), source.pointer()))
                });
                if let Some(old) = old {
                    self.end_dock_scroll_stream(
                        event_loop,
                        old,
                        scroll.sample.time_ns(),
                        false,
                        now,
                    );
                }
            }
            let contact = (stamp.device().unwrap_or_default(), PointerId::Mouse);
            let captured = matches!(
                sample.event(),
                InputEvent::PointerUp {
                    id: PointerId::Mouse,
                    ..
                }
            ) && self
                .session
                .dock
                .as_ref()
                .is_some_and(|dock| dock.has_pointer_capture(contact));
            let response = self.dispatch_dock_sample(event_loop, &mut sample, stamp);
            if captured
                && let InputEvent::PointerUp { point, .. } = *sample.event()
                && self
                    .session
                    .dock
                    .as_ref()
                    .is_some_and(|dock| !dock.has_pointer_capture(contact))
            {
                self.rehit_released_mouse(event_loop, id, contact.0, point);
            }
            response
        } else {
            self.dispatch_to_at(event_loop, id, None, sample, stamp, now)
        }
    }

    fn route_titlebar(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: &InputEvent,
        stamp: InputStamp,
        now: Instant,
    ) -> bool {
        let Some(window) = self.session.windows.get(&id) else {
            return false;
        };
        let mut state = window.titlebar;
        if window.popup.is_some()
            || !(state.enabled
                || id == HostWindowId::PRIMARY
                    && self
                        .session
                        .dock
                        .as_ref()
                        .is_some_and(|dock| dock.titlebar_policy().is_some()))
        {
            return false;
        }
        if matches!(
            event,
            InputEvent::PointerDown { .. } | InputEvent::PointerMove { .. }
        ) {
            state.set_window_state(
                window.window.is_maximized(),
                window.window.fullscreen().is_some(),
                window.window.is_resizable(),
            );
        }
        let device = stamp.device().unwrap_or_default();
        let route = self
            .session
            .titlebar_route(&mut self.app, &mut state, event, device, now);
        if let Some(window) = live_window(&mut self.session.windows, id) {
            window.set_titlebar(state);
        }
        match route {
            Ok(dock_router::TitlebarRoute::Pass) => return false,
            Ok(dock_router::TitlebarRoute::Claimed(command)) => {
                // The OS move/resize loop may consume the physical release.
                // Retire the matching receipt before entering it.
                if stamp.press().is_some_and(|press| {
                    self.session
                        .drag
                        .native
                        .primary_press(device)
                        .is_some_and(|held| held.id == press)
                }) {
                    self.session.drag.native.end_press(
                        device,
                        PointerId::Mouse,
                        fret_core::PointerButton::Primary,
                    );
                }
                if let Some(command) = command
                    && let Err(error) = self.command(event_loop, command)
                {
                    self.app.on_error(id, &error.to_string());
                }
            }
            Err(error) => self.app.on_error(id, &error.to_string()),
        }
        true
    }

    pub(in crate::session) fn rehit_released_mouse(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        device: InputDeviceId,
        point: [f32; 2],
    ) {
        let Some(window) = self.session.windows.get(&id).filter(|window| {
            !window.retiring && !window.occluded && !self.session.pointer_lock.held_in(id)
        }) else {
            return;
        };
        let event = if point.into_iter().all(f32::is_finite)
            && window.input_mapping().contains_logical_point(point)
            && !self.session.modal_blocks_window(id)
        {
            Mouse::Move([0.0; 2]).at(PointerId::Mouse, point)
        } else {
            InputEvent::PointerLeave {
                id: PointerId::Mouse,
            }
        };
        self.dispatch_native_sample(
            event_loop,
            id,
            event.with_origin(InputOrigin::Programmatic),
            InputStamp::Pointer(device, None),
        );
    }

    pub(super) fn route_window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        native: WindowId,
        mut event: WindowEvent,
    ) {
        if let Some(batch) = &self.pending_wheel
            && !batch.accepts(self.session.native.get(&native).copied(), &event)
        {
            self.flush_wheel(event_loop);
        }
        if matches!(event, WindowEvent::Destroyed) {
            if let Some(&id) = self.session.native.get(&native) {
                #[cfg(target_os = "macos")]
                if let Some(menus) = &self.session.macos_menus {
                    menus.retire(id);
                }
                self.window_destroyed(event_loop, id);
            }
            return;
        }
        let Some(&id) = self.session.native.get(&native) else {
            return;
        };
        #[cfg(target_os = "windows")]
        // A result string may already be queued when WM_KILLFOCUS arrives.
        self.drain_windows_ime(event_loop, id);
        #[cfg(target_os = "macos")]
        self.drain_appkit(event_loop, id);
        let now = Instant::now();
        let Some(window) = self
            .session
            .windows
            .get(&id)
            .filter(|window| !window.retiring)
        else {
            return;
        };
        // Freeze the same presented mapping used by the incoming pointer before
        // an action can request a native popup or mutate the dock layout.
        #[cfg(target_os = "macos")]
        if let Some(menus) = &self.session.macos_menus {
            menus.input_geometry(id, window.input_mapping(), |surface| {
                let pane = if id == HostWindowId::PRIMARY
                    && let Some(dock) = &self.session.dock
                {
                    dock.placement(surface)?
                } else if window.active == Some(surface) {
                    let Some(pane) = window.pane_placement else {
                        return Some([0., 0.]);
                    };
                    pane
                } else {
                    return None;
                };
                Some([pane.layout_bounds().x, pane.layout_bounds().y])
            });
        }
        let pointer = window.window.pointer_event(&event);
        #[cfg(feature = "external-driver")]
        if self.session.driver_denies_input(id)
            && (pointer.is_some()
                || matches!(
                    event,
                    WindowEvent::KeyboardInput { .. }
                        | WindowEvent::ModifiersChanged(_)
                        | WindowEvent::Ime(_)
                        | WindowEvent::MouseWheel { .. }
                        | WindowEvent::PinchGesture { .. }
                        | WindowEvent::RotationGesture { .. }
                        | WindowEvent::DoubleTapGesture { .. }
                        | WindowEvent::PanGesture { .. }
                        | WindowEvent::DragDropped { .. }
                        | WindowEvent::DragEntered { .. }
                        | WindowEvent::DragPosition { .. }
                        | WindowEvent::DragLeft { .. }
                        | WindowEvent::DataTransferReceived { .. }
                ))
        {
            return;
        }
        if let Some(pointer) = pointer {
            // Popup dismissal and modal admission may swallow the button before dispatch.
            if window.titlebar.awaiting_second_press()
                && matches!(
                    event,
                    WindowEvent::PointerButton {
                        state: winit::event::ElementState::Pressed,
                        ..
                    }
                )
                && (self.session.has_active_overlay_menu(id)
                    || self
                        .session
                        .windows
                        .values()
                        .any(|w| !w.retiring && w.popup.is_some())
                    || self.session.modal_input_lock().is_some())
                && let Some(window) = live_window(&mut self.session.windows, id)
            {
                window.reset_titlebar();
            }
            // Keep the raw client sample across normal device, popup and modal
            // admission. A press in a letterbox bar gets a native receipt but
            // no content event, so only the frame may consume that receipt.
            use crate::session::window::{MouseSample, PlatformPointer};
            let client_press = match &pointer {
                PlatformPointer::Mouse(
                    raw,
                    MouseSample::Button {
                        position,
                        button: fret_core::PointerButton::Primary,
                        pressed: true,
                    },
                ) if self
                    .session
                    .windows
                    .get(&id)
                    .is_some_and(|w| w.titlebar.enabled) =>
                {
                    let native = &mut self.session.drag.native;
                    let device = native.device(*raw);
                    Some((
                        device,
                        native.primary_press(device).map(|press| press.id),
                        *position,
                    ))
                }
                _ => None,
            };
            self.route_pointer(event_loop, id, pointer, now);
            if let Some((device, previous, position)) = client_press
                && let Some(press) = self.session.drag.native.primary_press(device)
                && press.window == id
                && Some(press.id) != previous
                && press.position.is_none()
                && let Some(window) = self.session.windows.get(&id)
            {
                let point = window
                    .input_mapping()
                    .logical_point([position.x as f32, position.y as f32]);
                let down = Mouse::Down(press.id.button).at(PointerId::Mouse, point);
                self.route_titlebar(
                    event_loop,
                    id,
                    &down,
                    InputStamp::for_press(Some(press.id)),
                    now,
                );
            }
            return;
        }
        self.flush_mouse_motion(event_loop);
        if !self.admit_window_input(event_loop, id, &mut event, now) {
            return;
        }
        if matches!(event, WindowEvent::CloseRequested)
            && self.session.modal_blocks_target(id, None)
            && self.session.window_input_is_live(id)
        {
            return;
        }
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        window.sync_accessibility_geometry(&event);
        window.sync_titlebar_geometry(&event);
        if matches!(
            &event,
            WindowEvent::SurfaceResized(_) | WindowEvent::Occluded(_)
        ) {
            self.check_popup_lifetimes = true;
        }
        match event {
            event @ (WindowEvent::DragDropped { .. }
            | WindowEvent::DragEntered { .. }
            | WindowEvent::DragPosition { .. }
            | WindowEvent::DragLeft { .. }
            | WindowEvent::DataTransferReceived { .. }) => {
                self.route_file_event(event_loop, id, event, now);
            }
            WindowEvent::RedrawRequested => {
                #[cfg(target_os = "windows")]
                self.session.modal_redraw.schedule(&window.window, None);
                self.dispatch_interrupted_by_redraw = true;
                if let Err(error) = self.redraw(event_loop, id)
                    && !self.session.gpu_is_lost()
                {
                    let popup_flush_failed = matches!(&error, HostError::Blueprint(_))
                        && self
                            .session
                            .windows
                            .get(&id)
                            .is_some_and(|window| window.popup.is_some());
                    if !popup_flush_failed && !self.close_popup_at(event_loop, id) {
                        self.drop_frame(event_loop, id);
                    }
                    #[cfg(feature = "backend-wgpu")]
                    if crate::session::window::configuration_error_was_reported(&error) {
                        return;
                    }
                    self.app.on_error(id, &error.to_string());
                }
                // A deferred GPU paint, surface retry, software simulation, or
                // one-shot control timer may have been scheduled inside the
                // native move loop, before any wait hook.
                #[cfg(target_os = "windows")]
                if !self.session.gpu_is_lost()
                    && let Some(window) = self.session.windows.get(&id)
                {
                    let (_, timer_deadline) = super::redraw::window_control_timer(
                        id,
                        window.pending.or(window.active),
                        self.session.dock.as_deref(),
                        &self.session.surfaces,
                        Instant::now(),
                    );
                    self.session
                        .modal_redraw
                        .sync_wake(self.session.proxy.as_ref());
                    self.session
                        .modal_redraw
                        .schedule(&window.window, window.modal_deadline(timer_deadline));
                }
            }
            WindowEvent::Moved(position) => {
                notify_window_moved(&mut self.app, id, position, window.coordinates);
                let (timer_due, timer_deadline) = super::redraw::window_control_timer(
                    id,
                    window.pending.or(window.active),
                    self.session.dock.as_deref(),
                    &self.session.surfaces,
                    now,
                );
                window.redraw_on_move(now, timer_due);
                #[cfg(target_os = "windows")]
                {
                    self.session
                        .modal_redraw
                        .sync_wake(self.session.proxy.as_ref());
                    self.session
                        .modal_redraw
                        .schedule(&window.window, window.modal_deadline(timer_deadline));
                }
                #[cfg(not(target_os = "windows"))]
                let _ = timer_deadline;
                self.session.record_dock_window_placement(id);
                self.sync_popups(event_loop, id);
            }
            WindowEvent::SurfaceResized(size) => {
                let limit = self.session.max_surface_extent();
                if let Some(window) = live_window(&mut self.session.windows, id) {
                    window.resize(size, limit);
                    #[cfg(target_os = "windows")]
                    {
                        let (_, timer_deadline) = super::redraw::window_control_timer(
                            id,
                            window.pending.or(window.active),
                            self.session.dock.as_deref(),
                            &self.session.surfaces,
                            now,
                        );
                        self.session
                            .modal_redraw
                            .sync_wake(self.session.proxy.as_ref());
                        self.session
                            .modal_redraw
                            .schedule(&window.window, window.modal_deadline(timer_deadline));
                    }
                }
                if size.width != 0 && size.height != 0 {
                    self.session.record_dock_window_placement(id);
                    self.sync_environment(id, None, false);
                }
            }
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                surface_size_writer,
            } => {
                self.session.monitor_work_areas.invalidate();
                #[cfg(feature = "system-fonts")]
                self.session.update_font_density(id, scale_factor as f32);
                let limit = self.session.max_surface_extent();
                if let Some(window) = live_window(&mut self.session.windows, id) {
                    let previous_dpi = window.coordinates.dpi();
                    window.scale_factor_changed(scale_factor, surface_size_writer, limit);
                    if window.coordinates.dpi() != previous_dpi {
                        self.cancel_scaled_pointer_sequences(event_loop, id);
                    }
                }
                self.sync_environment(id, None, false);
                self.sync_popups(event_loop, id);
            }
            WindowEvent::ThemeChanged(theme) => self.sync_environment(id, Some(theme), true),
            WindowEvent::Occluded(occluded) => {
                window.occluded = occluded && window.revealed;
                if window.occluded {
                    #[cfg(target_os = "windows")]
                    window.invalidate_ime_area();
                    #[cfg(target_os = "windows")]
                    self.session.modal_redraw.schedule(&window.window, None);
                    #[cfg(feature = "backend-wgpu")]
                    window.pacing.reset();
                    #[cfg(feature = "backend-cpu")]
                    {
                        window.sim_frame_at = None;
                        if let Some(cpu) = &mut window.cpu {
                            cpu.mark_occluded();
                        }
                    }
                    self.cancel_dock_pointer(event_loop, id);
                } else if !occluded {
                    window.request_redraw();
                }
            }
            WindowEvent::CloseRequested if window.popup.is_some() => {
                self.close_popup_at(event_loop, id);
            }
            WindowEvent::CloseRequested => self.request_close(event_loop, id),
            WindowEvent::Focused(focused) => {
                window.set_focused(focused);
                #[cfg(target_os = "macos")]
                if let Some(menus) = &self.session.macos_menus {
                    menus.focus(id, &window.window, focused);
                }
                if focused {
                    self.sync_environment(id, None, true);
                }
                self.focus_changed(event_loop, id, focused);
            }
            WindowEvent::MouseWheel {
                device_id,
                delta,
                phase,
                source,
            } => {
                self.route_wheel(event_loop, id, (device_id, delta, phase, source), now);
            }
            event @ (WindowEvent::PinchGesture { .. }
            | WindowEvent::RotationGesture { .. }
            | WindowEvent::DoubleTapGesture { .. }) => self.route_gesture(event_loop, id, &event),
            WindowEvent::ModifiersChanged(modifiers) => {
                if window.modifiers != modifiers {
                    window.trackpad.interrupt();
                }
                self.modifiers_changed(id, modifiers);
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                window.trackpad.interrupt();
                let key = NativeKey::from_winit(&event, window.modifiers, is_synthetic);
                self.route_key(event_loop, id, key);
            }
            #[cfg(target_os = "windows")]
            WindowEvent::Ime(_) if window.has_windows_ime() => {}
            WindowEvent::Ime(ime) => self.route_ime(event_loop, id, ime),
            _ => {}
        }
    }

    pub(super) fn sync_environment(
        &mut self,
        id: HostWindowId,
        theme: Option<winit::window::Theme>,
        refresh_portal: bool,
    ) {
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        window.refresh_environment(theme, refresh_portal);
        if let Some((surface, ui)) = window.active_surface(&mut self.session.surfaces) {
            let mut input = window.frame_input(ui, 0.0);
            window.sync_surface_environment(surface, ui, &mut self.app, &mut input);
        }
    }

    #[cfg(feature = "external-driver")]
    pub(in crate::session) fn retire_driver_window_input(
        &mut self,
        events: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) {
        self.flush_continuous_input(events);
        self.cancel_scaled_pointer_sequences(events, id);
        if id == HostWindowId::PRIMARY {
            self.cancel_dock_scroll(events, None);
        }
        let host = &mut self.session;
        if let Some(window) = live_window(&mut host.windows, id) {
            host.pointer_lock.release(id, window);
            window.set_modifiers(winit::event::Modifiers::default(), &mut host.surfaces);
            let ui = window.active_surface(&mut host.surfaces).map(|(_, ui)| ui);
            window.release_on_blur(Instant::now(), ui);
            window.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests;
