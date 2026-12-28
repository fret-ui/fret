//! Admit cleanup through modal and publication changes while fencing stale owners.

use std::time::Instant;

use fret_core::input::{InputDeviceId, ScrollPhase};
use fret_core::{
    FrameStage, InputEvent, InputResponse, InputSample, Modifiers, OccupantId, PointerId, SeatStamp,
};
use fret_driver::native::ImeFocusStamp;
use winit::dpi::PhysicalPosition;
use winit::event::{MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::ActiveEventLoop;

use super::{
    Driver, InputStamp,
    decode::{scroll_phase, wheel_is_phased},
};
use crate::session::input::{NativePress, PhysicalPress};
use crate::session::key::input_modifiers;
use crate::session::window::{
    ContactPhase, MouseSample, PointerCaptureFallback, TouchSample, live_window, platform_device,
};
use crate::session::{HostApp, HostedSurface};
use crate::{HostWindowId, SurfaceId};

impl InputStamp<'_> {
    fn ending_press(self, event: &InputEvent) -> Option<PhysicalPress> {
        self.press().filter(|press| {
            Some(press.device) == self.device()
                && match *event {
                    InputEvent::PointerUp { id, button, .. } => {
                        press.pointer == id && press.button == button
                    }
                    InputEvent::PointerCancel { id } => press.pointer == id,
                    _ => false,
                }
        })
    }

    fn cancel_release(self, event: &mut InputEvent) -> bool {
        if let InputEvent::PointerUp { id, .. } = *event
            && self.ending_press(event).is_some()
        {
            *event = InputEvent::PointerCancel { id };
            true
        } else {
            false
        }
    }

    pub(super) fn modal_cleanup(self, event: &mut InputEvent) -> bool {
        #[cfg(target_os = "windows")]
        if matches!(self, Self::WindowsIme(..)) {
            return false;
        }
        #[cfg(target_os = "macos")]
        if matches!(self, Self::AppKit(..)) {
            return false;
        }
        self.cancel_release(event) || modal_cleanup(event)
    }
}

fn cancel_terminal<P: PartialEq, D>(
    phase: &mut P,
    delta: &mut D,
    ended: P,
    cancelled: P,
    zero: D,
) -> bool {
    if *phase == ended || *phase == cancelled {
        *phase = cancelled;
        *delta = zero;
        true
    } else {
        false
    }
}

pub(super) fn modal_cleanup(event: &mut InputEvent) -> bool {
    use ScrollPhase::{Cancelled, Ended};
    match event {
        InputEvent::WindowFocus(_)
        | InputEvent::PointerCancel { .. }
        | InputEvent::PointerLeave { .. }
        | InputEvent::ExternalFileLeave
        | InputEvent::KeyUp { .. } => true,
        InputEvent::ImePreedit { text, .. } => text.is_empty(),
        InputEvent::TrackpadScroll { phase, delta, .. } => {
            cancel_terminal(phase, delta, Ended, Cancelled, [0.0; 2])
        }
        InputEvent::Pinch { phase, delta, .. } => {
            cancel_terminal(phase, delta, Ended, Cancelled, 0.0)
        }
        InputEvent::Rotate { phase, delta, .. } => {
            cancel_terminal(phase, delta, Ended, Cancelled, 0.0)
        }
        _ => false,
    }
}

fn window_cleanup(event: &mut WindowEvent, modifiers: Modifiers) -> bool {
    use TouchPhase::{Cancelled, Ended};
    match event {
        WindowEvent::MouseWheel {
            delta,
            phase,
            source,
            ..
        } if wheel_is_phased(*delta, *source, modifiers) => {
            let zero = match delta {
                MouseScrollDelta::LineDelta(..) => MouseScrollDelta::LineDelta(0.0, 0.0),
                _ => MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 0.0)),
            };
            cancel_terminal(phase, delta, Ended, Cancelled, zero)
        }
        WindowEvent::PinchGesture { phase, delta, .. } => {
            cancel_terminal(phase, delta, Ended, Cancelled, 0.0)
        }
        WindowEvent::RotationGesture { phase, delta, .. } => {
            cancel_terminal(phase, delta, Ended, Cancelled, 0.0)
        }
        _ => false,
    }
}

pub(super) fn modal_touch_cleanup(touch: &mut TouchSample) -> bool {
    cancel_terminal(
        &mut touch.phase,
        &mut (),
        ContactPhase::Ended,
        ContactPhase::Cancelled,
        (),
    )
}

pub(in crate::session::driver) struct InputFence {
    root: OccupantId,
    pub(in crate::session::driver) seat: SeatStamp,
    preedit: Option<ImeFocusStamp>,
}

impl InputFence {
    pub(in crate::session::driver) fn capture(
        ui: &HostedSurface,
        event: &InputEvent,
        stamp: InputStamp,
    ) -> Option<Self> {
        let seat = ui
            .tree
            .seat_for_input(event, stamp.device().unwrap_or_default());
        let preedit = if matches!(event, InputEvent::ImePreedit { text, .. } if text.is_empty())
            && stamp.ime().is_none()
        {
            Some(ImeFocusStamp::capture(&ui.tree, seat)?)
        } else {
            None
        };
        Some(Self {
            root: ui.tree.occupant_id(ui.root)?,
            seat: ui.tree.seat_stamp(seat),
            preedit,
        })
    }

    pub(in crate::session::driver) fn matches(
        &self,
        window: &crate::session::window::NativeWindow,
        ui: &HostedSurface,
        event: &InputEvent,
        stamp: InputStamp,
    ) -> bool {
        self.matches_tree(ui, event, stamp)
            && stamp
                .ime()
                .is_none_or(|ime| window.matches_ime_session(ime, ui))
    }

    pub(in crate::session::driver) fn matches_tree(
        &self,
        ui: &HostedSurface,
        event: &InputEvent,
        stamp: InputStamp,
    ) -> bool {
        ui.root == self.root.node
            && self.root.is_live_in(&ui.tree)
            && ui.tree.is_seat_stamp_live(self.seat)
            && ui
                .tree
                .seat_for_input(event, stamp.device().unwrap_or_default())
                == self.seat.seat
            && self
                .preedit
                .is_none_or(|stamp| stamp.is_current(&ui.tree, self.seat.seat))
    }
}

pub(super) fn degrade_for_cleanup(event: &mut InputEvent, stamp: InputStamp) -> bool {
    !matches!(event, InputEvent::WindowFocus(true)) && stamp.modal_cleanup(event)
}

impl<A: HostApp> Driver<A> {
    pub(super) fn admit_touch_input(&mut self, id: HostWindowId, touch: &mut TouchSample) -> bool {
        !self.session.modal_blocks_window(id) || modal_touch_cleanup(touch)
    }

    pub(super) fn admit_mouse_input(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        device: InputDeviceId,
        mouse: MouseSample,
    ) -> bool {
        let MouseSample::Button {
            button, pressed, ..
        } = mouse
        else {
            return true;
        };
        if !self.session.modal_blocks_window(id) {
            return true;
        }
        if !pressed
            && let Some(press) =
                self.session
                    .drag
                    .native
                    .end_press(device, PointerId::Mouse, button)
        {
            self.cancel_native_press(event_loop, press);
        }
        false
    }

    pub(super) fn admit_raw_release(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        press: NativePress,
    ) -> bool {
        if self.session.modal_blocks_window(press.window) {
            self.cancel_native_press(event_loop, press);
            return false;
        }
        true
    }

    pub(super) fn admit_window_input(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: &mut WindowEvent,
        now: Instant,
    ) -> bool {
        if matches!(
            event,
            WindowEvent::Ime(_)
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::PinchGesture { .. }
                | WindowEvent::RotationGesture { .. }
                | WindowEvent::DoubleTapGesture { .. }
                | WindowEvent::PanGesture { .. }
        ) {
            let blocked = if matches!(event, WindowEvent::Ime(_)) {
                self.session.modal_blocks_target(id, None)
            } else {
                self.session.modal_blocks_window(id)
            };
            let modifiers = live_window(&mut self.session.windows, id)
                .map(|window| input_modifiers(window.modifiers))
                .unwrap_or_default();
            if blocked && !window_cleanup(event, modifiers) {
                if matches!(event, WindowEvent::Ime(_)) {
                    let host = &mut self.session;
                    if let Some(window) = live_window(&mut host.windows, id) {
                        let ui = window.active.and_then(|surface| {
                            host.surfaces.get_mut(&surface).map(|(ui, _)| ui.as_mut())
                        });
                        window.retire_ime_session(ui);
                    }
                }
                if let WindowEvent::MouseWheel {
                    device_id,
                    delta,
                    phase,
                    source,
                } = event
                    && wheel_is_phased(*delta, *source, modifiers)
                {
                    self.retire_blocked_scrolls(event_loop, now);
                    let host = &mut self.session;
                    let device = host.drag.native.device(platform_device(*device_id));
                    if let Some(window) = live_window(&mut host.windows, id) {
                        window.trackpad.block_sample(
                            &mut host.drag.native,
                            (device, PointerId::Mouse),
                            scroll_phase(*phase),
                            now,
                        );
                    }
                }
                return false;
            }
        }
        true
    }

    pub(super) fn cleanup_input_at(
        &mut self,
        id: HostWindowId,
        (target, surface): (Option<SurfaceId>, SurfaceId),
        mut sample: InputSample,
        stamp: InputStamp,
        fence: Option<&InputFence>,
        now: Instant,
    ) -> InputResponse {
        let mut response = InputResponse::default();
        let host = &mut self.session;
        if let Some(press) = stamp.ending_press(&sample.event)
            && matches!(press.pointer, PointerId::Touch(_))
            && let Some((ui, _)) = host.surfaces.get_mut(&surface)
        {
            // Native touch IDs identify the original contact across seat changes.
            ui.active_touches.retain(|&touch| touch != press.pointer);
        }
        if let Some(window) = live_window(&mut host.windows, id)
            && (target.or(window.active) == Some(surface)
                || matches!(sample.event, InputEvent::KeyUp { .. }))
            && (window.active == Some(surface)
                || id == HostWindowId::PRIMARY
                    && host
                        .dock
                        .as_ref()
                        .is_some_and(|dock| dock.placement(surface).is_some()))
            && let Some((ui, _)) = host.surfaces.get_mut(&surface)
        {
            let valid = if let Some(fence) = fence
                && degrade_for_cleanup(&mut sample.event, stamp)
                && fence.matches(window, ui, &sample.event, stamp)
            {
                response = if let InputStamp::Transfer(press) = stamp {
                    crate::session::driver::drag::dispatch_transfer(ui, press, &sample.event)
                } else {
                    crate::driver_core::dispatch_cleanup(
                        crate::driver_core::InputTarget {
                            tree: &mut ui.tree,
                            store: &mut ui.store,
                            controls: &mut ui.controls,
                            root: ui.root,
                            active_touches: &mut ui.active_touches,
                        },
                        crate::driver_core::DriverInput {
                            event: &sample.event,
                            origin: sample.origin,
                            scroll: stamp.scroll(&sample.event),
                            pointer: (stamp.device(), stamp.press()),
                        },
                        fence.seat,
                    )
                };
                if !response.suppressed
                    && let Some(scroll) = stamp.scroll(&sample.event)
                {
                    ui.accessibility_scroll.observe(scroll, now);
                }
                !response.suppressed
            } else {
                false
            };
            if window.active == Some(surface) {
                let unlock = ui
                    .tree
                    .take_pointer_lock_request()
                    .or(response.pointer_lock)
                    == Some(false);
                if valid && matches!(sample.event, InputEvent::WindowFocus(false)) {
                    host.pointer_lock.release(id, window);
                    response.pointer_lock = Some(false);
                } else if unlock {
                    host.pointer_lock.widget(
                        id,
                        window,
                        host.pointer_lock.scrub_press(id).or(stamp.press()),
                        false,
                        true,
                        PointerCaptureFallback::Cancel,
                    );
                    response.pointer_lock = Some(false);
                }
                window.validate_ime_session(Some(ui));
            }
            window.request_redraw();
            ui.tree
                .flush_diagnostics(ui.next_native_frame_epoch(), FrameStage::InputArbitration);
        }
        response.suppressed = true;
        response
    }
}
