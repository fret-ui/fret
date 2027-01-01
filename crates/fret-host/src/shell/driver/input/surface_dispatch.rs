//! Deliver admitted input to a retained surface and settle its native effects.

use std::time::Instant;

use fret_core::input::InputDeviceId;
use fret_core::text::TextInputOutcome;
use fret_core::{
    FrameStage, InputEvent, InputOrigin, InputResponse, InputSample, PointerId, UiTree,
};
use winit::event::{Ime, Modifiers as NativeModifiers};
use winit::event_loop::{ActiveEventLoop, DeviceEvents};

use super::{
    Driver, InputStamp,
    modal_fence::{InputFence, degrade_for_cleanup},
};
use crate::session::docking::DockContact;
use crate::session::driver::{ActionEvent, drain_actions};
use crate::session::input::{
    PhysicalPress, cancel_intercepted_key_chord, cancel_intercepted_key_release,
    intercept_skips_input, native_ime_consumes_terminating_key, native_ime_process_key,
    prepare_native_input,
};
use crate::session::key::input_modifiers;
use crate::session::window::{NativeInputResult, PointerCaptureFallback, live_window};
use crate::session::{HostApp, HostSession, HostedSurface, NativeKey};
use crate::{HostWindowId, SurfaceId};

impl HostSession {
    // Only the active pane receives WindowFocus and commits edits. Inactive
    // panes under the same native window can still own independent wheel tracks.
    pub(in crate::session) fn blur_window_scroll(&mut self, id: HostWindowId) {
        if let Some(dock) = self.dock.as_ref().filter(|_| id == HostWindowId::PRIMARY) {
            for pane in dock
                .presented
                .iter()
                .flat_map(|frame| frame.surface.all_panes())
            {
                if let Some((ui, _)) = self.surfaces.get_mut(&dock.surface(pane.item())) {
                    ui.tree.blur_surface_scroll(ui.root);
                }
            }
        } else if let Some(window) = self.windows.get(&id) {
            for surface in window.active.into_iter().chain(window.pending) {
                if let Some((ui, _)) = self.surfaces.get_mut(&surface) {
                    ui.tree.blur_surface_scroll(ui.root);
                }
            }
        }
    }
}

mod admission;
mod execution;
mod reconciliation;

pub(super) use admission::dispatch_frame_input;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NativeEditSettlement {
    Accepted,
    Pending,
    Rejected,
    Retired,
}

impl NativeEditSettlement {
    fn resolve(
        credentials_live: bool,
        delivered: Option<NativeInputResult>,
        response: &InputResponse,
    ) -> Self {
        match delivered {
            Some(result) if result.outcome == TextInputOutcome::Pending => Self::Pending,
            Some(result)
                if credentials_live
                    && result.shadow_valid
                    && response.consumed
                    && !response.suppressed =>
            {
                Self::Accepted
            }
            // A late fence in on_actions cannot undo a delivered edit.
            None if credentials_live => Self::Rejected,
            _ => Self::Retired,
        }
    }
}

pub(super) fn dispatch_stamped_input(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    stamp: InputStamp,
    now: Instant,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    match stamp {
        InputStamp::Transfer(press) => {
            crate::session::driver::drag::dispatch_transfer(ui, press, event)
        }
        _ => execution::dispatch_surface_input(
            ui,
            event,
            origin,
            stamp.scroll(event),
            (stamp.device(), stamp.press()),
            now,
            clipboard,
        ),
    }
}

pub(in crate::session::driver) fn apply_input_lock(
    tree: &UiTree,
    request: Option<bool>,
    press: Option<PhysicalPress>,
    apply: impl FnOnce(bool, bool, PointerCaptureFallback) -> bool,
) -> bool {
    request.is_none_or(|lock| {
        let (device, pointer) = press.map_or((InputDeviceId::DEFAULT, PointerId::Mouse), |press| {
            (press.device, press.pointer)
        });
        let captured = tree
            .pointer_capture_for_device(device, pointer)
            .is_some_and(|capture| capture.pointer_lock());
        let fallback = if captured {
            PointerCaptureFallback::Retain
        } else {
            PointerCaptureFallback::Cancel
        };
        let hide_cursor = !captured || tree.pointer_lock_hides_cursor_for_device(device, pointer);
        apply(lock, hide_cursor, fallback)
    })
}

pub(in crate::session::driver) fn failed_lock_acquisition(
    request: Option<bool>,
    applied: bool,
) -> bool {
    request == Some(true) && !applied
}

impl<A: HostApp> Driver<A> {
    pub(in crate::session::driver) fn advance_window_shortcut_clock(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        now: Instant,
    ) {
        if self.session.modal_blocks_target(id, None) {
            return;
        }
        if self
            .session
            .active_mut(id)
            .is_some_and(|(_, _, ui, _)| ui.advance_shortcut_clock(now))
        {
            self.actions_with_press_at(event_loop, id, None, InputResponse::default(), None, now);
        }
    }

    pub(in crate::session::driver) fn actions(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: Option<&InputEvent>,
        response: InputResponse,
    ) -> InputResponse {
        self.actions_with_press(event_loop, id, event, response, None)
    }

    pub(super) fn actions_with_press<'event>(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: impl Into<ActionEvent<'event>>,
        response: InputResponse,
        press: Option<PhysicalPress>,
    ) -> InputResponse {
        self.actions_with_press_at(event_loop, id, event, response, press, Instant::now())
    }

    fn actions_with_press_at<'event>(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: impl Into<ActionEvent<'event>>,
        mut response: InputResponse,
        press: Option<PhysicalPress>,
        now: Instant,
    ) -> InputResponse {
        let event = event.into();
        let engine_motion = matches!(event, ActionEvent::EngineMotion(_));
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return InputResponse::default();
        };
        let Some((surface, ui)) = window.active_surface(&mut host.surfaces) else {
            return InputResponse::default();
        };
        let mut commands = drain_actions(
            &mut self.app,
            (
                &mut host.clipboard,
                &mut host.on_action,
                &mut host.rendering.uploads,
            ),
            (id, surface),
            ui,
            event,
            &mut response,
            &mut host.text,
        );
        let scrub_press = host.pointer_lock.scrub_press(id);
        let mouse_press = press.filter(|press| press.pointer == PointerId::Mouse);
        let lock = response
            .pointer_lock
            .filter(|&lock| !lock || !response.suppressed);
        // Core emits unlock when its final lock capture ends. Use the native
        // owner's receipt to settle that request even if another device ended it.
        let lock_press = if lock == Some(false) {
            scrub_press.or(mouse_press)
        } else {
            let conflict = press.filter(|press| scrub_press.is_some_and(|held| *press != held));
            conflict.or(mouse_press).or(scrub_press)
        };
        let applied =
            apply_input_lock(&ui.tree, lock, lock_press, |lock, hide_cursor, fallback| {
                host.pointer_lock
                    .widget(id, window, lock_press, lock, hide_cursor, fallback)
            });
        if failed_lock_acquisition(lock, applied) {
            let stamp = InputStamp::for_press(lock_press);
            let cancel = InputEvent::PointerCancel {
                id: lock_press.map_or(PointerId::Mouse, |press| press.pointer),
            };
            response =
                dispatch_stamped_input(ui, &cancel, InputOrigin::Programmatic, stamp, now, |_| {
                    None
                });
            commands.extend(drain_actions(
                &mut self.app,
                (
                    &mut host.clipboard,
                    &mut host.on_action,
                    &mut host.rendering.uploads,
                ),
                (id, surface),
                ui,
                Some(&cancel),
                &mut response,
                &mut host.text,
            ));
            apply_input_lock(
                &ui.tree,
                response.pointer_lock.filter(|&lock| !lock),
                lock_press,
                |lock, hide, fallback| {
                    host.pointer_lock
                        .widget(id, window, lock_press, lock, hide, fallback)
                },
            );
        }
        window.validate_ime_session(Some(ui));
        window.apply_input_effects(&ui.tree, ui.cursor_with_app(surface, &self.app), false);
        response.accepts_text &= response.target == ui.tree.focused();
        self.commands(event_loop, commands);
        if engine_motion {
            self.session.modal_input_lock();
        }
        response
    }

    pub(in crate::session::driver) fn dispatch(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: impl Into<InputSample>,
    ) -> InputResponse {
        let sample = event.into();
        let press = match sample.event() {
            InputEvent::PointerCancel {
                id: PointerId::Mouse,
            } if sample.origin() == InputOrigin::Programmatic => {
                self.session.pointer_lock.scrub_press(id)
            }
            _ => None,
        };
        self.dispatch_native_sample(event_loop, id, sample, InputStamp::for_press(press))
    }

    pub(in crate::session::driver) fn dispatch_native_pointer(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: InputEvent,
        device: InputDeviceId,
        press: Option<PhysicalPress>,
    ) -> InputResponse {
        self.dispatch_native_sample(
            event_loop,
            id,
            event.into(),
            InputStamp::Pointer(device, press),
        )
    }

    pub(in crate::session::driver) fn leave_pointer_surface(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        (device, pointer): DockContact,
    ) {
        self.dispatch_surface_with_stamp(
            event_loop,
            id,
            surface,
            InputEvent::PointerLeave { id: pointer }.into(),
            InputStamp::Pointer(device, None),
        );
    }

    pub(in crate::session::driver) fn dispatch_surface(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        sample: InputSample,
    ) -> InputResponse {
        self.dispatch_surface_with_stamp(event_loop, id, surface, sample, InputStamp::Unstamped)
    }

    pub(in crate::session::driver) fn dispatch_transferred_pointer(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        event: InputEvent,
        press: PhysicalPress,
    ) -> InputResponse {
        self.dispatch_surface_with_stamp(
            event_loop,
            id,
            surface,
            event.into(),
            InputStamp::Transfer(press),
        )
    }

    pub(super) fn dispatch_surface_with_stamp(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        sample: InputSample,
        stamp: InputStamp,
    ) -> InputResponse {
        self.dispatch_surface_input_at(event_loop, id, surface, sample, stamp, Instant::now())
    }

    pub(in crate::session) fn dispatch_surface_input_at(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        sample: InputSample,
        stamp: InputStamp,
        now: Instant,
    ) -> InputResponse {
        let ended = match *sample.event() {
            InputEvent::PointerUp { id, .. } | InputEvent::PointerCancel { id } => Some(id),
            _ => None,
        };
        let response = self.dispatch_to_at(event_loop, id, Some(surface), sample, stamp, now);
        if let Some(pointer) = ended {
            self.finish_dock_touch_at(event_loop, id, surface, pointer, now);
        }
        response
    }

    fn preempt_live_edits(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
    ) -> InputResponse {
        let mut response = InputResponse::default();
        let host = &mut self.session;
        let Some((ui, _)) = host.surfaces.get_mut(&surface) else {
            return response;
        };
        let commands = crate::session::driver::preempt_edit_leases(
            &mut self.app,
            (
                &mut host.clipboard,
                &mut host.on_action,
                &mut host.rendering.uploads,
            )
                .into(),
            (id, surface),
            ui,
            &mut response,
            &mut host.text,
        );
        if let Some(window) = live_window(&mut host.windows, id) {
            if response.pointer_lock == Some(false) {
                host.pointer_lock.widget(
                    id,
                    window,
                    None,
                    false,
                    true,
                    PointerCaptureFallback::Cancel,
                );
            }
            window.validate_ime_session(Some(ui));
            window.request_redraw();
        }
        self.commands(event_loop, commands);
        response
    }

    pub(super) fn dispatch_to(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        target: Option<SurfaceId>,
        sample: InputSample,
        stamp: InputStamp,
    ) -> InputResponse {
        self.dispatch_to_at(event_loop, id, target, sample, stamp, Instant::now())
    }

    pub(in crate::session) fn dispatch_to_at(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        target: Option<SurfaceId>,
        sample: InputSample,
        stamp: InputStamp,
        now: Instant,
    ) -> InputResponse {
        // A consumed response can also mean interception or a modal fence.
        // Only a delivered write can advance the native session.
        let mut delivered = None;
        let response =
            self.dispatch_admitted(event_loop, id, target, sample, (stamp, &mut delivered), now);
        if let Some(owner) = stamp.ime() {
            #[cfg(all(
                any(target_os = "windows", target_os = "macos"),
                any(feature = "backend-cpu", feature = "backend-wgpu")
            ))]
            let blocked = self.session.ime_blocked(id);
            let Some((window, surface, ui, text)) = self.session.active_mut(id) else {
                if let Some(window) = live_window(&mut self.session.windows, id) {
                    window.validate_ime_session(None);
                }
                return response;
            };
            // Action callbacks may have replaced or edited the target since delivery.
            // Refresh its publication before admitting another native edit.
            if matches!(
                delivered.map(|result| result.outcome),
                Some(TextInputOutcome::Applied | TextInputOutcome::Unchanged)
            ) && window.matches_ime_owner(owner, ui)
            {
                self.app.sync_custom_ime(surface, ui, text);
            }
            // A delivered write may advance the revision itself. An undelivered
            // packet may only reject the exact edit admitted before callbacks.
            let credentials_live = if delivered.is_some() {
                window.matches_ime_owner(owner, ui)
            } else {
                window.matches_ime_session(owner, ui)
            };
            #[cfg(target_os = "macos")]
            if let InputStamp::AppKit(_, edit) = stamp
                && credentials_live
                && let Some(result) = &mut delivered
                && result.outcome != TextInputOutcome::Pending
                && response.consumed
                && !response.suppressed
            {
                result.shadow_valid =
                    window.finish_appkit_input(owner, edit, ui, *result, &mut self.app, text);
            }
            let mut settlement =
                NativeEditSettlement::resolve(credentials_live, delivered, &response);
            if settlement == NativeEditSettlement::Accepted {
                #[cfg(target_os = "windows")]
                if let InputStamp::Ime(..) = stamp
                    && !window.imm32_current(ui)
                {
                    settlement = NativeEditSettlement::Retired;
                }
                #[cfg(target_os = "linux")]
                if !delivered.is_some_and(|result| window.confirm_linux_write(owner, ui, result)) {
                    settlement = NativeEditSettlement::Retired;
                }
                if !window.matches_ime_owner(owner, ui) {
                    settlement = NativeEditSettlement::Retired;
                }
            }
            match settlement {
                NativeEditSettlement::Rejected => {
                    window.reject_native_edit(ui);
                    self.app.sync_custom_ime(surface, ui, text);
                    #[cfg(all(
                        any(target_os = "windows", target_os = "macos"),
                        any(feature = "backend-cpu", feature = "backend-wgpu")
                    ))]
                    if !blocked {
                        window.settle_ime(Some(ui), text);
                    }
                }
                // Drop speculative native ranges without cancelling the app's proposal.
                NativeEditSettlement::Pending | NativeEditSettlement::Retired => {
                    window.retire_native_write(owner, delivered, ui);
                    if settlement == NativeEditSettlement::Retired {
                        self.app.sync_custom_ime(surface, ui, text);
                    }
                }
                NativeEditSettlement::Accepted => (),
            }
        }
        response
    }

    fn dispatch_admitted(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        target: Option<SurfaceId>,
        sample: InputSample,
        (stamp, delivered): (InputStamp, &mut Option<NativeInputResult>),
        now: Instant,
    ) -> InputResponse {
        let (mut event, origin) = sample.into_parts();
        let blocked = self.session.modal_blocks_target(id, target)
            || stamp.ime().is_some() && self.session.ime_input_denied(id);
        if blocked && !stamp.modal_cleanup(&mut event) {
            return InputResponse::default().with(|response| response.consumed = true);
        }
        let Some((surface, native_window)) = admission::target_window(&self.session, id, target)
        else {
            return InputResponse::default();
        };
        if let Some((ui, _)) = self.session.surfaces.get_mut(&surface) {
            self.app.prepare_surface(surface, ui);
        }
        let fence = self
            .session
            .surfaces
            .get(&surface)
            .and_then(|(ui, _)| InputFence::capture(ui, &event, stamp));
        let target_is_current = |host: &HostSession, event: &InputEvent| {
            host.windows.get(&id).is_some_and(|window| {
                !window.retiring
                    && window.window.id() == native_window
                    && target.or(window.active) == Some(surface)
                    && (window.active == Some(surface)
                        || id == HostWindowId::PRIMARY
                            && host
                                .dock
                                .as_ref()
                                .is_some_and(|dock| dock.placement(surface).is_some()))
                    && host.surfaces.get(&surface).is_some_and(|(ui, _)| {
                        fence
                            .as_ref()
                            .is_some_and(|fence| fence.matches(window, ui, event, stamp))
                    })
            })
        };
        if blocked && matches!(event, InputEvent::KeyUp { .. }) {
            return self.cleanup_input_at(
                id,
                (target, surface),
                InputSample::new(event, origin),
                stamp,
                fence.as_ref(),
                now,
            );
        }
        self.advance_window_shortcut_clock(event_loop, id, now);
        if !matches!(
            event,
            InputEvent::PointerLeave { .. } | InputEvent::ExternalFileLeave
        ) && self
            .session
            .surfaces
            .get(&surface)
            .is_some_and(|(ui, _)| ui.store.has_pending_publication(&ui.tree))
        {
            if !target_is_current(&self.session, &event) {
                return self.cleanup_input_at(
                    id,
                    (target, surface),
                    InputSample::new(event, origin),
                    stamp,
                    fence.as_ref(),
                    now,
                );
            }
            let host = &mut self.session;
            let window = host.windows.get_mut(&id).expect("current input window");
            let (ui, _) = host
                .surfaces
                .get_mut(&surface)
                .expect("current input surface");
            let dock = host.dock.as_deref().filter(|_| id == HostWindowId::PRIMARY);
            if let Some(mut input) = dispatch_frame_input(window, dock, surface, ui) {
                window.sync_input_environment(surface, ui, &mut self.app, &mut input);
            }
            let prior = self.actions_for_surface_at(
                event_loop,
                (id, surface),
                None,
                InputResponse::default(),
                None,
                now,
            );
            if prior.suppressed || !target_is_current(&self.session, &event) {
                return self.cleanup_input_at(
                    id,
                    (target, surface),
                    InputSample::new(event, origin),
                    stamp,
                    fence.as_ref(),
                    now,
                );
            }
        }
        if self.session.modal_blocks_target(id, Some(surface))
            || stamp.ime().is_some() && self.session.ime_input_denied(id)
        {
            if matches!(event, InputEvent::KeyUp { .. }) {
                return self.cleanup_input_at(
                    id,
                    (target, surface),
                    InputSample::new(event, origin),
                    stamp,
                    fence.as_ref(),
                    now,
                );
            }
            if !stamp.modal_cleanup(&mut event) {
                return InputResponse::default().with(|response| response.consumed = true);
            }
        }
        if let Some(interrupt) = crate::driver_core::EditInterrupt::from_event(&event)
            && self
                .session
                .surfaces
                .get(&surface)
                .is_some_and(|(ui, _)| !ui.delivered_edits.is_empty() && !ui.ime_owns_input(&event))
        {
            let response = self.preempt_live_edits(event_loop, id, surface);
            if response.suppressed {
                return self.cleanup_input_at(
                    id,
                    (target, surface),
                    InputSample::new(event, origin),
                    stamp,
                    fence.as_ref(),
                    now,
                );
            }
            if interrupt == crate::driver_core::EditInterrupt::Escape {
                return response.with(|response| response.consumed = true);
            }
        }
        if let InputStamp::FileDrop(target) = stamp
            && !self.file_drop_is_current(id, target)
        {
            return InputResponse::default();
        }
        #[cfg(target_os = "windows")]
        let ime_allowed = !self.session.ime_blocked(id);
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return InputResponse::default();
        };
        if target.or(window.active) != Some(surface) {
            return InputResponse::default();
        }
        let Some((ui, _)) = host.surfaces.get_mut(&surface) else {
            return InputResponse::default();
        };
        if matches!(event, InputEvent::PointerDown { .. }) {
            window.clear_ime_key_handoff();
        }
        let caret_changed = !window.occluded
            && window.window.is_minimized() != Some(true)
            && window.caret_clock.tick(ui, now);
        let dock = host.dock.as_deref().filter(|_| id == HostWindowId::PRIMARY);
        let mut input = dispatch_frame_input(window, dock, surface, ui);
        if let Some(input) = &mut input {
            window.sync_input_environment(surface, ui, &mut self.app, input);
        }
        let sample = InputSample::new(event, origin);
        let device = stamp.device().unwrap_or_default();
        #[cfg(feature = "devtools")]
        let visual_inspector = window.options.visual_inspector;
        let intercepted = prepare_native_input(
            ui,
            (surface, input),
            &sample,
            &mut host.text,
            &mut self.app,
            |ui| {
                if window.active == Some(surface) {
                    window.validate_ime_session(Some(ui));
                }
                fence
                    .as_ref()
                    .is_some_and(|fence| fence.matches(window, ui, sample.event(), stamp))
                    && !matches!(stamp, InputStamp::FileDrop(target) if !target.is_current_in(ui))
            },
            |app, ui| {
                if !stamp.has_interceptable_event() {
                    return false;
                }
                let intercepted =
                    app.intercept_input_for_device(surface, ui, device, sample.event());
                #[cfg(feature = "devtools")]
                let intercepted = intercepted
                    || ui
                        .inspector_input(surface, app, visual_inspector, device, sample.event())
                        .unwrap_or_else(|error| {
                            app.on_error(id, &error.to_string());
                            true
                        });
                intercepted
            },
        );
        let intercepted = match intercepted {
            Ok(Some(intercepted)) => intercepted,
            Ok(None) => {
                let mut cleanup = sample;
                if degrade_for_cleanup(cleanup.event_mut(), stamp) {
                    return self.cleanup_input_at(
                        id,
                        (target, surface),
                        cleanup,
                        stamp,
                        fence.as_ref(),
                        now,
                    );
                }
                if ui.tree.has_dirty_visuals() {
                    window.request_redraw();
                }
                ui.tree
                    .flush_diagnostics(ui.next_native_frame_epoch(), FrameStage::InputArbitration);
                return InputResponse::default().with(|response| response.suppressed = true);
            }
            Err(error) => {
                self.app.on_error(id, &error.to_string());
                return self.cleanup_input_at(
                    id,
                    (target, surface),
                    sample,
                    stamp,
                    fence.as_ref(),
                    now,
                );
            }
        };
        let (mut event, origin) = sample.into_parts();
        if intercepted && stamp.ime().is_some() {
            return InputResponse::default().with(|r| r.suppressed = true);
        }
        if intercepted {
            degrade_for_cleanup(&mut event, stamp);
        }
        if !matches!(
            event,
            InputEvent::PointerLeave { .. } | InputEvent::ExternalFileLeave
        ) && intercept_skips_input(&event, intercepted)
        {
            if let Some(fence) = &fence {
                cancel_intercepted_key_release(ui, &event, fence.seat, device);
            }
            cancel_intercepted_key_chord(ui, &event);
            if let Some(lock) = ui.tree.take_pointer_lock_request() {
                return self.actions_for_surface_at(
                    event_loop,
                    (id, surface),
                    None,
                    InputResponse::default().with(|response| {
                        response.consumed = true;
                        response.pointer_lock = Some(lock);
                    }),
                    None,
                    now,
                );
            }
            window.apply_input_effects(
                &ui.tree,
                ui.cursor_with_app(surface, &self.app),
                caret_changed,
            );
            ui.tree
                .flush_diagnostics(ui.next_native_frame_epoch(), FrameStage::InputArbitration);
            return InputResponse::default().with(|response| response.consumed = true);
        }
        if window.active == Some(surface)
            && let Some(response) =
                window.consume_custom_gamepad(surface, ui, &event, &mut self.app, &mut host.text)
        {
            return response;
        }
        // A press can blur and commit the editor inside Core. Ask IMM32 for the
        // final converted text while the old selection and revision still exist.
        #[cfg(target_os = "windows")]
        if ime_allowed
            && window.active == Some(surface)
            && !ui.ime_owns_input(&event)
            && (matches!(
                event,
                InputEvent::PointerDown { .. } | InputEvent::WindowFocus(false)
            ) || matches!(&event,InputEvent::KeyDown {stroke,..} if stroke.key == fret_core::KeyCode::Tab))
        {
            window.complete_imm32(ui, &mut self.app, &mut host.text);
        }
        let mut clipboard_error = None;
        let mut dispatch = |ui: &mut HostedSurface| {
            dispatch_stamped_input(ui, &event, origin, stamp, now, |write| {
                let result = match write {
                    Some(text) => host.clipboard.set_text(text).map(|()| String::new()),
                    None => host
                        .clipboard
                        .get_text_limited(crate::session::clipboard::TEXT_INPUT_LIMIT),
                };
                match result {
                    Ok(text) => Some(text),
                    Err(error) => {
                        clipboard_error = Some(error);
                        None
                    }
                }
            })
        };
        let mut response = if let Some(owner) = stamp.ime() {
            if window.matches_ime_session(owner, ui) {
                *delivered = match stamp {
                    #[cfg(target_os = "macos")]
                    InputStamp::AppKit(_, edit) => window.apply_appkit_input(
                        ui,
                        (owner, edit),
                        &event,
                        &mut self.app,
                        &mut host.text,
                    ),
                    InputStamp::DeleteSurrounding(_, before, after) => window
                        .delete_ime_surrounding(
                            surface,
                            ui,
                            &mut self.app,
                            &mut host.text,
                            before,
                            after,
                        ),
                    #[cfg(target_os = "windows")]
                    InputStamp::Ime(_, clauses) => owner
                        .apply_ime_input_with_target(
                            ui,
                            &mut self.app,
                            &mut host.text,
                            &event,
                            clauses,
                        )
                        .map(|applied| window.record_imm32_input(ui, owner, &event, applied)),
                    #[cfg(not(target_os = "windows"))]
                    InputStamp::Ime(_, clauses) => owner
                        .apply_ime_input(ui, &mut self.app, &mut host.text, &event, clauses)
                        .map(Into::into),
                    _ => unreachable!("native input stamp"),
                };
            }
            if let Some(result) = delivered {
                window.capture_native_write(owner, ui, result);
                window.request_redraw();
            }
            InputResponse::default().with(|r| {
                r.consumed = delivered.is_some();
                r.suppressed = delivered.is_none();
                r.target = delivered.map(|_| owner.node());
            })
        } else {
            dispatch(ui)
        };
        if let Some(error) = clipboard_error {
            self.app.on_error(id, &error.to_string());
        }
        if response.suppressed {
            response.consumed |= intercepted;
            ui.tree
                .flush_diagnostics(ui.next_native_frame_epoch(), FrameStage::InputArbitration);
            return response;
        }
        reconciliation::reconcile_accessibility(
            ui,
            &event,
            origin,
            stamp,
            &response,
            now,
            window.a11y.is_active()
                || id == HostWindowId::PRIMARY
                    && host.dock.as_ref().is_some_and(|dock| dock.a11y.active),
        );
        response.consumed |= intercepted;
        if let Some(editor) = response.primary_paste
            && let Ok(text) = host
                .clipboard
                .get_primary_text_limited(crate::session::clipboard::TEXT_INPUT_LIMIT)
        {
            ui.apply_primary_paste(editor, &text);
        }
        if let Some(press) = stamp.press()
            && press.pointer == PointerId::Mouse
            && let Some(active) = host.drag.track_transfer(id, surface, press, ui)
        {
            let transferable = active.is_transferable();
            event_loop.listen_device_events(DeviceEvents::Always);
            if transferable && id == HostWindowId::PRIMARY && host.dock.is_some() {
                self.retire_dock_pointer(event_loop, (press.device, press.pointer), Some(press));
            }
        }
        self.actions_for_surface_at(
            event_loop,
            (id, surface),
            // The native target already received this edit, including no-ops and proposals.
            delivered.is_none().then_some(&event),
            response,
            stamp.press(),
            now,
        )
    }

    pub(in crate::session::driver) fn actions_for_surface(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        event: Option<&InputEvent>,
        response: InputResponse,
    ) -> InputResponse {
        self.actions_for_surface_at(
            event_loop,
            (id, surface),
            event,
            response,
            None,
            Instant::now(),
        )
    }

    fn actions_for_surface_at(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        (id, surface): (HostWindowId, SurfaceId),
        event: Option<&InputEvent>,
        mut response: InputResponse,
        press: Option<PhysicalPress>,
        now: Instant,
    ) -> InputResponse {
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return InputResponse::default();
        };
        if window.active == Some(surface) {
            return self.actions_with_press_at(event_loop, id, event, response, press, now);
        }
        let Some((ui, _)) = host.surfaces.get_mut(&surface) else {
            return InputResponse::default();
        };
        let commands = drain_actions(
            &mut self.app,
            (
                &mut host.clipboard,
                &mut host.on_action,
                &mut host.rendering.uploads,
            ),
            (id, surface),
            ui,
            event,
            &mut response,
            &mut host.text,
        );
        // Revalidate the window's native target after callbacks, even when a
        // non-focused pane produced the edit.
        let active_ui = window
            .active
            .and_then(|surface| host.surfaces.get_mut(&surface).map(|(ui, _)| ui.as_mut()));
        window.validate_ime_session(active_ui);
        if let Some((ui, _)) = host.surfaces.get(&surface) {
            window.apply_input_effects(&ui.tree, ui.cursor_with_app(surface, &self.app), false);
        }
        self.commands(event_loop, commands);
        response
    }

    pub(in crate::session::driver) fn sync_window_input(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) {
        let dragging = self.session.drag.attached_to(id);
        let Some((window, _, ui, _)) = self.session.active_mut(id) else {
            return;
        };
        let focused = window.has_focus();
        let modifiers = if focused {
            input_modifiers(window.modifiers)
        } else {
            Default::default()
        };
        if !dragging {
            ui.tree
                .set_input_modifiers_for_device(ui.root, InputDeviceId::DEFAULT, modifiers);
        }
        if focused != ui.tree.window_has_focus(ui.root) {
            self.focus_changed(event_loop, id, focused);
        }
    }

    pub(in crate::session::driver) fn blur_dock_pane(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
    ) {
        let Some((ui, _)) = self.session.surfaces.get_mut(&surface) else {
            return;
        };
        let event = if ui.active_touches.is_empty() {
            InputEvent::WindowFocus(false)
        } else {
            // Fret's window blur retires pointer capture. Defer it until the pane's
            // contacts finish, while ending its native composition immediately.
            ui.controls
                .retire_keyboard_interactions(&mut ui.tree, ui.root);
            InputEvent::ImePreedit {
                text: String::new().into(),
                selection_utf16: None,
            }
        };
        self.dispatch_surface(event_loop, HostWindowId::PRIMARY, surface, event.into());
    }

    pub(in crate::session) fn focus_changed(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        focused: bool,
    ) {
        self.check_popup_lifetimes = true;
        self.capture_popup_blurs(id, focused);
        if !focused {
            // Check eligibility before cancelling a splitter gesture can release its input fence.
            #[cfg(target_os = "windows")]
            self.session.complete_before_transfer(id, &mut self.app);
            if id == HostWindowId::PRIMARY
                && let Some(dock) = self.session.dock.as_mut()
            {
                dock.resize_keys.clear();
            }
            self.session.blur_window_scroll(id);
            self.popup_outside_presses.cancel_window(id);
            self.cancel_dock_pointer(event_loop, id);
            self.leave_drag_window(event_loop, id);
            if let Some(dock) = self
                .session
                .dock
                .as_ref()
                .filter(|_| id == HostWindowId::PRIMARY)
            {
                let surfaces: Vec<_> = dock.open_surfaces();
                let pressed: Vec<_> = dock
                    .dock_presses
                    .iter()
                    .map(|&contact| (contact, dock.physical_presses.get(&contact).copied()))
                    .collect();
                for ((device, pointer), press) in pressed {
                    self.dispatch_native_pointer(
                        event_loop,
                        id,
                        InputEvent::PointerCancel { id: pointer },
                        device,
                        press,
                    );
                }
                self.cancel_dock_scroll(event_loop, None);
                for surface in surfaces {
                    self.cancel_pane_captures(event_loop, surface);
                }
            }
            self.session.drag.forget_uncaptured_presses(id);
        }
        let dragging = self.session.drag.attached_to(id);
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        window.request_redraw();
        if !focused {
            window.dock_escape = false;
            window.set_dock_cursor(None);
            window.set_modifiers(NativeModifiers::default(), &mut self.session.surfaces);
            self.session.pointer_lock.release(id, window);
            let ui = window
                .active_surface(&mut self.session.surfaces)
                .map(|(_, ui)| ui);
            window.release_on_blur(Instant::now(), ui);
        } else {
            let surface = window.active;
            if !dragging && let Some((_, ui)) = window.active_surface(&mut self.session.surfaces) {
                ui.tree.set_input_modifiers_for_device(
                    ui.root,
                    InputDeviceId::DEFAULT,
                    input_modifiers(window.modifiers),
                );
            }
            if let Some(surface) = surface {
                self.remember_document(id, surface);
            }
        }
        self.dispatch(event_loop, id, InputEvent::WindowFocus(focused));
    }

    pub(super) fn modifiers_changed(&mut self, id: HostWindowId, modifiers: NativeModifiers) {
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return;
        };
        let focused = window.has_focus();
        if host.drag.attached_to(id) {
            window.modifiers = modifiers;
        } else {
            window.set_modifiers(modifiers, &mut host.surfaces);
        }
        if let Some(owner) = host
            .drag
            .set_modifiers(&mut host.surfaces, modifiers, focused)
            && let Some(window) = live_window(&mut host.windows, owner)
        {
            window.request_redraw();
        }
    }

    #[cfg(target_os = "macos")]
    pub(in crate::session::driver) fn drain_appkit(
        &mut self,
        events: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) {
        loop {
            let blocked = self.session.ime_blocked(id);
            let Some((window, surface, ui, _)) = self.session.active_mut(id) else {
                return;
            };
            if blocked {
                window.reject_native_edit(ui);
                return;
            }
            let Some((stamp, event, edit)) = window.next_appkit_input(surface, ui) else {
                return;
            };
            self.flush_wheel(events);
            self.dispatch_to(
                events,
                id,
                None,
                event.into(),
                InputStamp::AppKit(stamp, &edit),
            );
        }
    }

    pub(super) fn route_ime(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        ime: Ime,
    ) {
        self.route_ime_with_clauses(event_loop, id, ime, None, &[]);
    }

    pub(super) fn route_ime_with_clauses(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        ime: Ime,
        native_selection: Option<[usize; 2]>,
        clauses: &[fret_core::text::PreeditClause],
    ) {
        self.flush_wheel(event_loop);
        if id == HostWindowId::PRIMARY
            && !matches!(ime, Ime::Disabled)
            && self
                .session
                .dock
                .as_ref()
                .is_some_and(|dock| dock.input.focused_splitter().is_some())
        {
            return;
        }
        if let Ime::DeleteSurrounding {
            before_bytes,
            after_bytes,
        } = ime
        {
            self.delete_ime_surrounding(event_loop, id, before_bytes, after_bytes);
            return;
        }
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        let consumes_key = native_ime_consumes_terminating_key(std::env::consts::OS, &ime);
        if let Some(surface) = window.active
            && let Some((ui, _)) = self.session.surfaces.get_mut(&surface)
            && let Some((mut event, stamp)) = window.ime_event(surface, ui, ime)
        {
            if let (
                Some([a, b]),
                fret_core::InputEvent::ImePreedit {
                    selection_utf16, ..
                },
            ) = (native_selection, &mut event)
            {
                *selection_utf16 = Some(fret_core::Utf16Range::new(a, b));
            }
            let response = self.dispatch_to(
                event_loop,
                id,
                None,
                event.into(),
                InputStamp::Ime(stamp, clauses),
            );
            if consumes_key
                && !response.suppressed
                && let Some((window, active, ui, _)) = self.session.active_mut(id)
                && active == surface
                && window.matches_ime_owner(stamp, ui)
            {
                ui.tree.finish_ime_key_sequence(ui.root);
            }
        }
    }

    fn delete_ime_surrounding(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        before_bytes: usize,
        after_bytes: usize,
    ) {
        // An empty delete needs no publication and must not enter edit settlement.
        if before_bytes == 0 && after_bytes == 0 {
            return;
        }
        let stamp = self
            .session
            .windows
            .get(&id)
            .and_then(|w| w.surrounding_stamp());
        if let Some(owner) = stamp {
            // Deletion has no public InputEvent. The stamp
            // drives admission, preflush and delivery without forwarding a mark.
            self.dispatch_to(
                event_loop,
                id,
                None,
                InputEvent::ImePreedit {
                    text: Default::default(),
                    selection_utf16: None,
                }
                .into(),
                InputStamp::DeleteSurrounding(owner, before_bytes, after_bytes),
            );
        } else {
            #[cfg(target_os = "linux")]
            if let Some(window) = live_window(&mut self.session.windows, id) {
                window.reject_linux_delete();
            }
        }
    }

    pub(in crate::session::driver) fn route_key(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        source: HostWindowId,
        key: NativeKey<'_>,
    ) {
        if native_ime_process_key(key.key) {
            return;
        }
        if source == HostWindowId::PRIMARY
            && self
                .session
                .dock
                .as_ref()
                .is_some_and(|dock| dock.input.focused_splitter().is_some())
            && self.session.modal_blocks_dock_chrome()
        {
            self.cancel_dock_pointer(event_loop, source);
        }
        if self.session.modal_blocks_target(source, None) {
            key.dispatch(|event| {
                if matches!(event, InputEvent::KeyUp { .. }) {
                    if source == HostWindowId::PRIMARY
                        && self.handle_dock_popup_key(event_loop, &event)
                    {
                        return InputResponse::default().with(|response| response.consumed = true);
                    }
                    return self.dispatch(event_loop, source, event);
                }
                InputResponse::default().with(|response| response.consumed = true)
            });
            return;
        }
        let id = self.session.popup_keyboard_target(source);
        let cancels_drag = key.cancels_drag();
        key.dispatch(|event| {
            let consumed = InputResponse::default().with(|response| response.consumed = true);
            match &event {
                InputEvent::KeyUp { stroke }
                    if stroke.key == fret_core::KeyCode::Escape && self.popup_escape =>
                {
                    self.popup_escape = false;
                    return consumed;
                }
                InputEvent::KeyDown { stroke, repeat }
                    if stroke.key == fret_core::KeyCode::Escape =>
                {
                    if *repeat && self.popup_escape {
                        return consumed;
                    }
                    self.popup_escape = false;
                }
                _ => {}
            }
            if let Some(window) = self.session.windows.get_mut(&id)
                && window.dock_escape
            {
                match &event {
                    InputEvent::KeyDown {
                        stroke,
                        repeat: true,
                    } if stroke.key == fret_core::KeyCode::Escape => return consumed,
                    InputEvent::KeyUp { stroke } if stroke.key == fret_core::KeyCode::Escape => {
                        window.dock_escape = false;
                        return consumed;
                    }
                    _ => {}
                }
            }
            let escape_pressed = cancels_drag && matches!(event, InputEvent::KeyDown { .. });
            // Offer each window's composition the key before either kind of drag,
            // popup dismissal or tab cycling. Source focus wins over a popup.
            for owner in std::iter::once(source).chain((source != id).then_some(id)) {
                if self
                    .session
                    .active_mut(owner)
                    .is_some_and(|(window, surface, ui, text)| {
                        window.ime_owns_key(surface, ui, &event, &mut self.app, text)
                    })
                {
                    return consumed.with(|response| response.ime_owned = true);
                }
                if self
                    .keyboard_surface(owner)
                    .is_some_and(|ui| ui.ime_owns_input(&event))
                {
                    return self.dispatch(event_loop, owner, event);
                }
            }
            if escape_pressed
                && self
                    .session
                    .dock
                    .as_ref()
                    .is_none_or(|dock| dock.input.focused_splitter().is_none())
                && self.cancel_dock_pointer(event_loop, id)
            {
                if let Some(window) = self.session.windows.get_mut(&id) {
                    window.dock_escape = true;
                }
                return consumed;
            }
            if escape_pressed {
                self.cancel_window_drags(event_loop, id);
            }
            if id == HostWindowId::PRIMARY
                && !self.session.modal_blocks_dock_chrome()
                && self.handle_dock_popup_key(event_loop, &event)
            {
                return consumed;
            }
            let response = self.dispatch(event_loop, id, event.clone());
            let overlay_menu_dismissed =
                id == HostWindowId::PRIMARY && self.reconcile_overlay_menus(event_loop);
            if id == HostWindowId::PRIMARY {
                self.settle_overlay_modal_focus(event_loop);
            }
            if escape_pressed && overlay_menu_dismissed {
                self.popup_escape = true;
                return consumed;
            }
            if escape_pressed
                && !response.consumed
                && !response.ime_owned
                && !response.suppressed
                && self.dismiss_popup_on_escape(event_loop, id)
            {
                self.popup_escape = true;
                return consumed;
            }
            if !response.consumed
                && id == HostWindowId::PRIMARY
                && !self.session.modal_blocks_dock_chrome()
                && self.handle_dock_tab_cycle_key(event_loop, &event)
            {
                return consumed;
            }
            response
        });
    }
}

#[cfg(test)]
mod native_settlement_tests {
    use super::{InputResponse, NativeEditSettlement as Outcome, TextInputOutcome::*};
    #[test]
    fn intercepted_or_fenced_appkit_edits_cannot_advance_the_session() {
        let consumed = InputResponse::default().with(|r| r.consumed = true);
        assert_eq!(
            Outcome::resolve(true, Some(Pending.into()), &consumed),
            Outcome::Pending
        );
        assert_eq!(
            Outcome::resolve(true, Some(Unchanged.into()), &consumed),
            Outcome::Accepted
        );
        assert_eq!(Outcome::resolve(true, None, &consumed), Outcome::Rejected);
        assert_eq!(Outcome::resolve(false, None, &consumed), Outcome::Retired);
        assert_eq!(
            Outcome::resolve(true, Some(Applied.into()), &consumed),
            Outcome::Accepted
        );
        assert_eq!(
            Outcome::resolve(false, Some(Applied.into()), &consumed),
            Outcome::Retired
        );
        assert_eq!(
            Outcome::resolve(
                true,
                Some(Applied.into()),
                &consumed.with(|r| r.suppressed = true)
            ),
            Outcome::Retired
        );
        assert_eq!(
            Outcome::resolve(true, Some(Applied.into()), &InputResponse::default()),
            Outcome::Retired
        );
    }
}
