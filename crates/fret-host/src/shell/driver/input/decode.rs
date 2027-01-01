//! Translate winit input and reconcile native pointer samples and releases.

use std::time::Instant;

use fret_core::input::{InputDeviceId, PointerPhase as Mouse, ScrollPhase};
use fret_core::{InputEvent, InputOrigin, InputResponse, Modifiers, PointerId};
use winit::dpi::PhysicalPosition;
use winit::event::{
    DeviceEvent, DeviceId, ElementState, MouseScrollDelta, ScrollSource, TouchPhase, WindowEvent,
};
use winit::event_loop::ActiveEventLoop;

use super::Driver;
use crate::HostWindowId;
use crate::session::input::{PhysicalPress, ScrollMotion};
use crate::session::key::input_modifiers;
use crate::session::window::{
    ContactPhase, MouseSample, PlatformPointer, PlatformWindowSeam, TouchSample, live_window,
    platform_device,
};
use crate::session::{HostApp, HostedSurface, LockOwner};

#[cfg(any(target_os = "windows", test))]
use crate::SurfaceId;

#[cfg(test)]
mod wheel_tests;

const PRIMARY_DEVICE_BUTTON: u32 = if cfg!(target_os = "linux") { 1 } else { 0 };
pub(in crate::session::driver) const RAW_RELEASE_RECONCILE_GRACE: std::time::Duration =
    std::time::Duration::from_millis(16);

#[derive(Debug, Clone, Copy)]
pub(in crate::session::driver) struct PendingRawRelease {
    pub(in crate::session::driver) press: crate::session::input::NativePress,
    pub(in crate::session::driver) observed_at: Instant,
    pub(in crate::session::driver) deferred_after_redraw: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::session::driver) enum RawReleaseWait {
    None,
    Poll,
    Until(Instant),
}

impl RawReleaseWait {
    fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Poll, _) | (_, Self::Poll) => Self::Poll,
            (Self::Until(a), Self::Until(b)) => Self::Until(a.min(b)),
            (Self::Until(t), Self::None) | (Self::None, Self::Until(t)) => Self::Until(t),
            (Self::None, Self::None) => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::session::driver) enum RawReleaseDecision {
    ReconcileNow,
    Defer(RawReleaseWait),
}

pub(super) fn decide_raw_release(
    entry: &mut PendingRawRelease,
    now: Instant,
    interrupted_by_redraw: bool,
    window_can_deliver_release: bool,
) -> RawReleaseDecision {
    if !window_can_deliver_release {
        return RawReleaseDecision::ReconcileNow;
    }
    if interrupted_by_redraw && !entry.deferred_after_redraw {
        entry.deferred_after_redraw = true;
        return RawReleaseDecision::Defer(RawReleaseWait::Poll);
    }
    match entry.observed_at.checked_add(RAW_RELEASE_RECONCILE_GRACE) {
        Some(deadline) if now < deadline => {
            RawReleaseDecision::Defer(RawReleaseWait::Until(deadline))
        }
        _ => RawReleaseDecision::ReconcileNow,
    }
}

pub(super) fn scroll_phase(phase: TouchPhase) -> ScrollPhase {
    match phase {
        TouchPhase::Started => ScrollPhase::Started,
        TouchPhase::Moved => ScrollPhase::Moved,
        TouchPhase::Ended => ScrollPhase::Ended,
        TouchPhase::Cancelled => ScrollPhase::Cancelled,
    }
}

pub(super) fn wheel_is_fractional_precision(
    delta: MouseScrollDelta,
    source: ScrollSource,
    modifiers: Modifiers,
) -> bool {
    let MouseScrollDelta::LineDelta(x, y) = delta else {
        return false;
    };
    !matches!(source, ScrollSource::Finger | ScrollSource::Momentum)
        && fret_core::input::classify_wheel_input(
            [x, y],
            fret_core::input::WheelDeltaUnit::Line,
            false,
            modifiers,
        ) == fret_core::input::ScrollInputKind::PrecisionPan
}

pub(super) fn wheel_is_phased(
    delta: MouseScrollDelta,
    source: ScrollSource,
    modifiers: Modifiers,
) -> bool {
    matches!(source, ScrollSource::Finger | ScrollSource::Momentum)
        || source != ScrollSource::Wheel && matches!(delta, MouseScrollDelta::PixelDelta(_))
        || wheel_is_fractional_precision(delta, source, modifiers)
}

// Only Moved samples enter this slot. Normalize each one first: adding two
// fractional lines can otherwise turn precision input into a discrete notch.
pub(in crate::session::driver) struct WheelBatch {
    window: HostWindowId,
    device: Option<DeviceId>,
    source: ScrollSource,
    pixels: bool,
    point: [f32; 2],
    modifiers: Modifiers,
    motion: ScrollMotion,
    delta: [f64; 2],
    at: Instant,
}

impl WheelBatch {
    fn batchable_step(phase: Mouse, pixels: bool) -> Option<[f32; 2]> {
        let (step, modifiers) = match phase {
            Mouse::Wheel(step, modifiers) if pixels => (step, modifiers),
            Mouse::TrackpadScroll(step, modifiers, ScrollPhase::Moved) => (step, modifiers),
            _ => return None,
        };
        (!modifiers.ctrl && !modifiers.alt && !modifiers.meta).then_some(step)
    }

    pub(super) fn accepts(&self, window: Option<HostWindowId>, event: &WindowEvent) -> bool {
        // Pointer and modifier updates are themselves barriers. Flush before
        // admission so callbacks from the previous batch can change the target.
        let WindowEvent::MouseWheel {
            device_id,
            delta,
            phase: TouchPhase::Moved,
            source,
        } = *event
        else {
            return false;
        };
        window == Some(self.window)
            && device_id == self.device
            && source == self.source
            && match delta {
                MouseScrollDelta::PixelDelta(_) => self.pixels,
                MouseScrollDelta::LineDelta(..) => {
                    !self.pixels && wheel_is_phased(delta, source, self.modifiers)
                }
                _ => false,
            }
    }

    // Check normalized axes after wheel_phase. A reversal can lose motion at
    // a clamp and changing axes can change which viewport consumes a step.
    fn accepts_step(&self, step: [f32; 2]) -> bool {
        if self.delta == [0.0; 2] {
            return true;
        }
        // Shift redirects vertical-dominant samples to the horizontal axis.
        if self.modifiers.shift
            && (self.delta[1].abs() > self.delta[0].abs()) != (step[1].abs() > step[0].abs())
        {
            return false;
        }
        self.delta
            .into_iter()
            .zip(step)
            .all(|(sum, next)| (sum == 0.0) == (next == 0.0) && sum * f64::from(next) >= 0.0)
    }

    fn accumulate(&mut self, step: [f32; 2], at: Instant) {
        for (sum, step) in self.delta.iter_mut().zip(step) {
            *sum += f64::from(step);
        }
        self.at = at;
    }

    fn phase(&self) -> Mouse {
        let delta = self.delta.map(|d| d as f32);
        if self.pixels && self.source == ScrollSource::Wheel {
            Mouse::Wheel(delta, self.modifiers)
        } else {
            Mouse::TrackpadScroll(delta, self.modifiers, ScrollPhase::Moved)
        }
    }
}

fn has_discrete_wheel_consumer(ui: &HostedSurface, point: [f32; 2]) -> bool {
    let tree = &ui.tree;
    let Some(hit) = tree.hit_test(ui.root, point) else {
        return false;
    };
    let path = std::iter::successors(Some(hit), |&node| {
        if node == ui.root || tree.layers().is_layer_root(node) {
            None
        } else {
            tree.parent(node)
        }
    });
    // The controller owns wheel eligibility (focus, drafts and wheel_adjust).
    // Preserve every step over a number or any of its parts.
    let control = path.clone().find_map(|node| {
        ui.controls
            .control(node)
            .or_else(|| ui.controls.part_owner(node).map(|part| part.control()))
    });
    if control
        .and_then(|id| ui.controls.state(id))
        .is_some_and(|state| state.spec().kind == fret_base::ControlKind::DragNumber)
    {
        return true;
    }
    // Only materialize style snapshots if there is a listener above the hit.
    // The boundary itself receives the event before stopping propagation.
    let Some(listener) = path
        .clone()
        .find(|&node| tree.has_node_event(node, &fret_core::EventKind::Wheel))
    else {
        return false;
    };
    !path.take_while(|&node| node != listener).any(|node| {
        tree.style(node).is_some_and(|style| {
            style.stop_scroll
                || style.stop_propagation
                || style.pointer_filter == fret_core::PointerFilter::StopScroll
        })
    })
}

#[test]
fn precision_batch_preserves_fractional_classification_and_stops_at_boundaries() {
    let start = Instant::now();
    let window = HostWindowId::PRIMARY;
    let mut batch = WheelBatch {
        window,
        device: None,
        source: ScrollSource::Unknown,
        pixels: false,
        point: [12.0, 18.0],
        modifiers: Modifiers::default(),
        motion: ScrollMotion::UnphasedPrecision,
        delta: [0.0; 2],
        at: start,
    };
    let wheel = |device_id, source, phase, lines| WindowEvent::MouseWheel {
        device_id,
        source,
        phase,
        delta: MouseScrollDelta::LineDelta(0.0, lines),
    };
    let moved = wheel(None, batch.source, TouchPhase::Moved, -0.25);
    for n in 1..=32 {
        assert!(batch.accepts(Some(window), &moved));
        batch.accumulate([0.0, 6.0], start + std::time::Duration::from_millis(n));
    }
    assert_eq!(batch.at, start + std::time::Duration::from_millis(32));
    assert!(matches!(
        batch.phase(),
        Mouse::TrackpadScroll([0.0, 192.0], _, ScrollPhase::Moved)
    ));
    assert!(!batch.accepts(Some(HostWindowId(2)), &moved));
    for event in [
        wheel(
            Some(DeviceId::from_raw(1)),
            batch.source,
            TouchPhase::Moved,
            -0.25,
        ),
        wheel(None, ScrollSource::Finger, TouchPhase::Moved, -0.25),
        wheel(None, batch.source, TouchPhase::Moved, -1.0),
        wheel(None, batch.source, TouchPhase::Started, -0.25),
        wheel(None, batch.source, TouchPhase::Ended, 0.0),
        wheel(None, batch.source, TouchPhase::Cancelled, 0.0),
        WindowEvent::ModifiersChanged(Default::default()),
        WindowEvent::RedrawRequested,
    ] {
        assert!(!batch.accepts(Some(window), &event));
    }
}

pub(in crate::session::driver) fn wheel_phase(
    delta: MouseScrollDelta,
    phase: TouchPhase,
    source: ScrollSource,
    mapping: fret_render::SurfaceMapping,
    modifiers: Modifiers,
) -> Option<Mouse> {
    let phased = wheel_is_phased(delta, source, modifiers);
    let config = fret_core::input::WheelNormalizationConfig::desktop();
    let delta = match delta {
        MouseScrollDelta::LineDelta(x, y) => fret_core::input::normalize_wheel_delta(
            [-x, -y],
            fret_core::input::WheelDeltaUnit::Line,
            config,
        ),
        MouseScrollDelta::PixelDelta(pos) => {
            let logical = [-pos.x, -pos.y].map(|delta| (delta / f64::from(mapping.scale())) as f32);
            fret_core::input::normalize_wheel_delta(
                logical,
                fret_core::input::WheelDeltaUnit::Pixel,
                config,
            )
        }
        _ => return None,
    };
    if !phased {
        return Some(Mouse::Wheel(delta, modifiers));
    }
    let phase = scroll_phase(phase);
    Some(Mouse::TrackpadScroll(delta, modifiers, phase))
}

pub(in crate::session::driver) fn native_touch_input(
    touches: &mut crate::session::input::TouchPositions,
    native: &mut crate::session::input::NativeInput,
    device: InputDeviceId,
    mapping: fret_render::SurfaceMapping,
    touch: TouchSample,
    now: Instant,
) -> Option<(InputEvent, PhysicalPress)> {
    touches.route(native, device, mapping, touch, now)
}

pub(super) fn resolve_raw_mouse_device<P: Copy + Default>(
    native: &crate::driver_core::PointerSequences<P>,
    dock_presses: Option<&std::collections::HashSet<(InputDeviceId, PointerId)>>,
    device: InputDeviceId,
) -> InputDeviceId {
    if device == InputDeviceId::DEFAULT
        || native.primary_press(device).is_some()
        || dock_presses.is_some_and(|presses| presses.contains(&(device, PointerId::Mouse)))
    {
        return device;
    }
    let has_default_press = native.primary_press(InputDeviceId::DEFAULT).is_some()
        || dock_presses
            .is_some_and(|presses| presses.contains(&(InputDeviceId::DEFAULT, PointerId::Mouse)));
    if has_default_press {
        InputDeviceId::DEFAULT
    } else {
        device
    }
}

pub(super) fn locked_motion(
    owner: LockOwner,
    cursor: Option<PhysicalPosition<f64>>,
    mapping: fret_render::SurfaceMapping,
    scrub_mapping: Option<fret_render::SurfaceMapping>,
    delta: [f64; 2],
) -> Option<InputEvent> {
    #[cfg(target_os = "macos")]
    let delta = delta.map(|points| points * f64::from(scrub_mapping.unwrap_or(mapping).dpi()));
    locked_physical_motion(owner, cursor, mapping, scrub_mapping, delta)
}

pub(super) fn locked_physical_motion(
    owner: LockOwner,
    cursor: Option<PhysicalPosition<f64>>,
    mapping: fret_render::SurfaceMapping,
    scrub_mapping: Option<fret_render::SurfaceMapping>,
    delta: [f64; 2],
) -> Option<InputEvent> {
    (owner != LockOwner::None).then(|| {
        let point = cursor.map_or_else(
            || {
                let [width, height] = mapping.logical_size();
                [width * 0.5, height * 0.5]
            },
            |cursor| mapping.logical_point([cursor.x as f32, cursor.y as f32]),
        );
        let scale = f64::from(scrub_mapping.unwrap_or(mapping).scale());
        let delta = delta.map(|delta| (delta / scale) as f32);
        Mouse::Move(delta).at(PointerId::Mouse, point)
    })
}

pub(super) fn touchpad_gesture(event: &WindowEvent) -> Option<Mouse> {
    let phase = |phase| match phase {
        TouchPhase::Started => ScrollPhase::Started,
        TouchPhase::Moved => ScrollPhase::Moved,
        TouchPhase::Ended => ScrollPhase::Ended,
        TouchPhase::Cancelled => ScrollPhase::Cancelled,
    };
    Some(match *event {
        WindowEvent::PinchGesture {
            delta,
            phase: state,
            ..
        } => Mouse::Pinch(if delta.is_finite() { delta } else { 0.0 }, phase(state)),
        WindowEvent::RotationGesture {
            delta,
            phase: state,
            ..
        } => Mouse::Rotate(if delta.is_finite() { delta } else { 0.0 }, phase(state)),
        WindowEvent::DoubleTapGesture { .. } => Mouse::DoubleTap,
        _ => return None,
    })
}

pub(super) fn retire_window_presses(
    window: HostWindowId,
    native: &mut crate::session::input::NativeInput,
    touches: &mut crate::session::input::TouchPositions,
) -> Vec<PhysicalPress> {
    let cancelled = std::cell::RefCell::new(Vec::new());
    native.forget_uncaptured_presses(window, |press| {
        cancelled.borrow_mut().push(press);
        false
    });
    let mut cancelled = cancelled.into_inner();
    cancelled.extend(touches.drain_presses());
    cancelled
}

impl<A: HostApp> Driver<A> {
    pub(in crate::session::driver) fn flush_continuous_input(
        &mut self,
        events: &dyn ActiveEventLoop,
    ) {
        self.flush_mouse_motion(events);
        self.flush_wheel(events);
    }

    pub(in crate::session::driver) fn flush_wheel(&mut self, events: &dyn ActiveEventLoop) {
        if let Some(batch) = self.pending_wheel.take() {
            let device = self
                .session
                .drag
                .native
                .device(platform_device(batch.device));
            self.route_scroll(
                events,
                batch.window,
                device,
                (batch.phase(), batch.motion),
                batch.point,
                batch.at,
            );
        }
    }

    fn can_batch_wheel(
        &mut self,
        id: HostWindowId,
        device: InputDeviceId,
        phase: Mouse,
        point: [f32; 2],
    ) -> bool {
        let host = &mut self.session;
        let Some(window) = live_window(&mut host.windows, id) else {
            return false;
        };
        let dock = host.dock.as_deref().filter(|_| id == HostWindowId::PRIMARY);
        let target = if let Some(dock) = dock {
            let hit = dock.scroll_pane_hit(&host.surfaces, device, point);
            // A continuing stream can be captured by a different pane.
            if matches!(phase, Mouse::TrackpadScroll(..))
                && let Some(stream) = dock.scroll.sequences.get(&(device, PointerId::Mouse))
                && !matches!(stream.receiver, super::dock_router::ScrollReceiver::Pane(pane)
                    if Some(dock.surface(pane.placement().item())) == hit.map(|(surface, _)| surface))
            {
                return false;
            }
            hit
        } else {
            window.active.map(|surface| (surface, point))
        };
        let Some((surface, local)) = target else {
            return false;
        };
        let Some((ui, _)) = host.surfaces.get(&surface) else {
            return false;
        };
        let Some(input) = super::surface_dispatch::dispatch_frame_input(window, dock, surface, ui)
        else {
            return false;
        };
        // The first native Moved without a live stream becomes Started in sample().
        let phase = match phase {
            Mouse::TrackpadScroll(step, modifiers, ScrollPhase::Moved)
                if window.trackpad.source((device, PointerId::Mouse)).is_none() =>
            {
                Mouse::TrackpadScroll(step, modifiers, ScrollPhase::Started)
            }
            phase => phase,
        };
        let event = phase.at(PointerId::Mouse, local);
        ui.can_reuse_input_layout(surface, &event, input, &mut host.text, &self.app)
            // Capture and outside dismissal can route away from the current hit.
            && ui.tree.pointer_capture_for_device(device, PointerId::Mouse).is_none()
            && !ui.tree.wheel_dismissal_pending(ui.root, PointerId::Mouse, local, None)
            && !has_discrete_wheel_consumer(ui, local)
    }

    pub(super) fn route_wheel(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        (device_id, delta, phase, source): (
            Option<DeviceId>,
            MouseScrollDelta,
            TouchPhase,
            ScrollSource,
        ),
        now: Instant,
    ) {
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        let raw_device = device_id;
        let device_id = platform_device(device_id);
        let device = self.session.drag.native.device(device_id);
        let cursor = self.session.drag.native.cursor(id, device).position;
        let modifiers = input_modifiers(window.modifiers);
        let mapping = window.input_mapping();
        let fractional_precision = wheel_is_fractional_precision(delta, source, modifiers);
        #[cfg(target_os = "windows")]
        if !fractional_precision {
            window.fractional_wheel.clear(device_id);
        }
        let moved = phase == TouchPhase::Moved;
        let Some(phase) = wheel_phase(delta, phase, source, mapping, modifiers) else {
            return;
        };
        let point = match cursor {
            Some(cursor) if id == HostWindowId::PRIMARY && self.session.dock.is_some() => {
                Some(mapping.logical_point([cursor.x as f32, cursor.y as f32]))
            }
            Some(cursor) => window.point(cursor),
            None => {
                let [width, height] = mapping.logical_size();
                Some([width * 0.5, height * 0.5])
            }
        };
        #[cfg(target_os = "windows")]
        if fractional_precision
            && let Some(point) = point
            && let Mouse::Wheel(delta, _) | Mouse::TrackpadScroll(delta, _, _) = phase
            && self.swallow_fractional_wheel(id, device_id, delta, point)
        {
            return;
        }
        let (phase, point) = match (point, phase) {
            (Some(point), phase) => (phase, point),
            (
                None,
                Mouse::TrackpadScroll(
                    _,
                    modifiers,
                    phase @ (ScrollPhase::Ended | ScrollPhase::Cancelled),
                ),
            ) => (
                Mouse::TrackpadScroll([0.0; 2], modifiers, phase),
                [f32::NAN; 2],
            ),
            _ => return,
        };
        let motion = match source {
            ScrollSource::Momentum => ScrollMotion::Momentum,
            ScrollSource::Finger if cfg!(target_os = "macos") => ScrollMotion::FingerWithMomentum,
            ScrollSource::Unknown if cfg!(target_os = "macos") && !fractional_precision => {
                ScrollMotion::InferMomentum
            }
            _ if fractional_precision => ScrollMotion::UnphasedPrecision,
            _ => ScrollMotion::Direct,
        };
        let pixels = matches!(delta, MouseScrollDelta::PixelDelta(_));
        if moved && let Some(step) = WheelBatch::batchable_step(phase, pixels) {
            if self.pending_wheel.as_ref().is_some_and(|batch| {
                batch.point != point || batch.modifiers != modifiers || !batch.accepts_step(step)
            }) {
                self.flush_wheel(event_loop);
            }
            if self.can_batch_wheel(id, device, phase, point) {
                let batch = self.pending_wheel.get_or_insert(WheelBatch {
                    window: id,
                    device: raw_device,
                    source,
                    pixels,
                    point,
                    modifiers,
                    motion,
                    delta: [0.0; 2],
                    at: now,
                });
                batch.accumulate(step, now);
                return;
            }
        }
        self.flush_wheel(event_loop);
        self.route_scroll(event_loop, id, device, (phase, motion), point, now);
    }

    pub(super) fn route_gesture(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: &WindowEvent,
    ) {
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        let Some(gesture) = touchpad_gesture(event) else {
            return;
        };
        let raw_device = match *event {
            WindowEvent::PinchGesture { device_id, .. }
            | WindowEvent::RotationGesture { device_id, .. }
            | WindowEvent::DoubleTapGesture { device_id } => platform_device(device_id),
            _ => return,
        };
        let device = self.session.drag.native.device(raw_device);
        let cursor = self
            .session
            .drag
            .native
            .cursor(id, device)
            .position
            .or(window.cursor);
        let mapping = window.input_mapping();
        let point = match cursor {
            Some(cursor) if id == HostWindowId::PRIMARY && self.session.dock.is_some() => {
                Some(mapping.logical_point([cursor.x as f32, cursor.y as f32]))
            }
            Some(cursor) => window.point(cursor),
            None => Some(mapping.logical_size().map(|axis| axis * 0.5)),
        };
        // A terminal gesture can still end its sequence after leaving the content area.
        let point = point.or_else(|| {
            matches!(
                gesture,
                Mouse::Pinch(_, ScrollPhase::Ended | ScrollPhase::Cancelled)
                    | Mouse::Rotate(_, ScrollPhase::Ended | ScrollPhase::Cancelled)
            )
            .then_some([f32::NAN; 2])
        });
        if let Some(point) = point {
            self.dispatch_native_sample(
                event_loop,
                id,
                gesture.at(PointerId::Mouse, point).into(),
                super::InputStamp::Pointer(device, None),
            );
        }
    }

    pub(in crate::session::driver) fn flush_mouse_motion(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
    ) {
        let Some(motion) = self.session.driver.mouse_motion.take() else {
            return;
        };
        let id = motion.window();
        let device = motion.device();
        let owner = motion.owner();
        let lock_generation = motion.lock_generation();
        let delta = motion.delta();
        self.session.driver.note_pointer_samples(motion.samples());
        let blocked = match owner {
            LockOwner::EngineFpsLook | LockOwner::EngineCameraOrbit => {
                self.session.modal_blocks_engine_pointer_lock(id)
            }
            _ => self.session.modal_blocks_window(id),
        };
        if blocked {
            return;
        }
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        let lock = &self.session.pointer_lock;
        if lock.motion_key(id, window) != (owner, lock_generation) {
            return;
        }
        let press = self
            .session
            .drag
            .native
            .primary_press(device)
            .filter(|press| press.window == id)
            .map(|press| press.id);
        if lock.scrub_press(id).is_some_and(|held| Some(held) != press) {
            return;
        }
        let scrub_mapping = lock.scrub_mapping(id);
        if owner == LockOwner::None {
            let scale = scrub_mapping
                .unwrap_or_else(|| window.input_mapping())
                .scale();
            let delta = delta.map(|delta| (delta / f64::from(scale)) as f32);
            self.mouse(event_loop, id, device, Mouse::Move(delta));
        } else if let Some(movement) = locked_motion(
            owner,
            self.session
                .drag
                .native
                .cursor(id, device)
                .position
                .or_else(|| {
                    self.session
                        .drag
                        .native
                        .cursor(id, InputDeviceId::DEFAULT)
                        .position
                }),
            window.input_mapping(),
            scrub_mapping,
            delta,
        ) {
            if owner == LockOwner::FretWidget {
                self.dispatch_native_pointer(event_loop, id, movement, device, press);
            } else {
                self.actions_with_press(
                    event_loop,
                    id,
                    crate::session::driver::ActionEvent::EngineMotion(&movement),
                    InputResponse::default(),
                    None,
                );
            }
        }
    }

    pub(super) fn route_pointer(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        pointer: PlatformPointer,
        now: Instant,
    ) {
        let (raw_device, sample) = match pointer {
            PlatformPointer::Mouse(device, sample) => (device, sample),
            PlatformPointer::Touch(mut touch) => {
                self.flush_mouse_motion(event_loop);
                if !self.admit_touch_input(id, &mut touch) {
                    return;
                }
                let Some(window) = live_window(&mut self.session.windows, id) else {
                    return;
                };
                let native = &mut self.session.drag.native;
                let device = native.device(touch.device_id);
                let mapping = window.input_mapping();
                if let Some((event, press)) =
                    native_touch_input(&mut window.touches, native, device, mapping, touch, now)
                {
                    if touch.phase == ContactPhase::Started
                        && self.route_popup_outside_press(
                            event_loop,
                            id,
                            (device, press.pointer),
                            Mouse::Down(press.button),
                        )
                    {
                        if let Some(window) = live_window(&mut self.session.windows, id) {
                            window.touches.consume(press, touch.id);
                        }
                    } else {
                        self.dispatch_native_pointer(event_loop, id, event, device, Some(press));
                    }
                }
                return;
            }
        };
        let native = &mut self.session.drag.native;
        let device = native.device(raw_device);
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        if window.touches.native_mouse_origin(raw_device, sample, now) == InputOrigin::TouchEmulated
        {
            return;
        }
        let movement = match sample {
            MouseSample::Moved { position, .. } => Some(position),
            _ => None,
        };
        let retracts = movement.is_some_and(|position| {
            self.session.driver.mouse_motion.cursor_retracts(
                native
                    .primary_press(device)
                    .filter(|press| press.window == id)
                    .and_then(|press| press.position),
                native.cursor(id, device).position,
                position,
            )
        });
        if self
            .session
            .driver
            .mouse_motion
            .precedes_window_event(id, movement.map(|_| device))
            || retracts
        {
            self.flush_mouse_motion(event_loop);
        }
        if !self.admit_mouse_input(event_loop, id, device, sample) {
            return;
        }
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        let lock = &self.session.pointer_lock;
        let motion_key = lock.motion_key(id, window);
        match sample {
            MouseSample::Moved { position } => {
                if lock.held_in(id) && lock.owner(id) == LockOwner::None {
                    return;
                }
                if motion_key.0 == LockOwner::FretWidget
                    && window.continuous_grab.uses_cursor_motion()
                {
                    let press = self
                        .session
                        .drag
                        .native
                        .primary_press(device)
                        .filter(|press| press.window == id)
                        .map(|press| press.id);
                    if lock.scrub_press(id).is_some_and(|held| Some(held) != press) {
                        return;
                    }
                    let bounds = window.coordinates.pixels.map(f64::from);
                    window.continuous_grab.update_bounds(bounds);
                    let delta = window
                        .continuous_grab
                        .on_cursor_moved(position.into(), |point| {
                            window.window.warp_cursor(PhysicalPosition::from(point))
                        });
                    let origin = window
                        .continuous_grab
                        .origin()
                        .map(|p| PhysicalPosition::new(p[0], p[1]))
                        .or(self.session.drag.native.cursor(id, device).position);
                    if let Some(delta) = delta
                        && let Some(movement) = locked_physical_motion(
                            LockOwner::FretWidget,
                            origin,
                            window.input_mapping(),
                            lock.scrub_mapping(id),
                            delta,
                        )
                    {
                        self.dispatch_native_pointer(event_loop, id, movement, device, press);
                    }
                    return;
                }
                window.cursor_outside = false;
                let mapping = window.input_mapping();
                window.trackpad.cursor_moved(device, position, mapping);
                self.session.drag.native.note_cursor(id, device);
                let cursor = self.session.drag.native.cursor_mut(id, device);
                cursor.outside = false;
                self.session
                    .driver
                    .mouse_motion
                    .cursor_moved_with_generation(
                        id,
                        device,
                        motion_key,
                        &mut cursor.position,
                        position,
                    );
                window.cursor = Some(position);
            }
            MouseSample::Left => {
                self.session.drag.native.cursor_mut(id, device).outside = true;
                if motion_key.0 != LockOwner::None {
                    return;
                }
                window.cursor_outside = true;
                let dragging = self.session.drag.attached_to(id);
                let contact = (device, PointerId::Mouse);
                let dock_drag = id == HostWindowId::PRIMARY
                    && self.session.dock.as_ref().is_some_and(|dock| {
                        dock.dock_presses.contains(&contact)
                            && dock.input.needs_desktop_drag(&dock.dock)
                    });
                let cancel_dock = dock_drag
                    && !crate::session::window::supports_desktop_hit(window.window.as_ref());
                let preserve_cursor = dock_drag && !cancel_dock;
                if !preserve_cursor
                    && (dragging
                        || window
                            .active
                            .and_then(|surface| self.session.surfaces.get(&surface))
                            .is_none_or(|(ui, _)| {
                                ui.tree
                                    .pointer_capture_for_device(device, PointerId::Mouse)
                                    .is_none()
                            }))
                    && !self.session.dock.as_ref().is_some_and(|dock| {
                        id == HostWindowId::PRIMARY && dock.captures.contains_key(&contact)
                    })
                {
                    window.cursor = None;
                }
                // A continuing native tail must retain its device's sequence.
                // Cursor leave by itself does not mean that another device scrolled.
                if cancel_dock {
                    self.cancel_dock_mouse(event_loop, id, device);
                }
                if !self.leave_drag_device(event_loop, id, device) {
                    self.dispatch_native_pointer(
                        event_loop,
                        id,
                        InputEvent::PointerLeave {
                            id: PointerId::Mouse,
                        },
                        device,
                        self.session
                            .drag
                            .native
                            .primary_press(device)
                            .map(|press| press.id),
                    );
                }
            }
            MouseSample::Button {
                position,
                button,
                pressed,
            } => {
                if motion_key.0 == LockOwner::None {
                    window.cursor = Some(position);
                    self.session.drag.native.note_cursor(id, device);
                    let cursor = self.session.drag.native.cursor_mut(id, device);
                    cursor.position = Some(position);
                    cursor.outside = window.point(position).is_none();
                }
                if pressed {
                    window.trackpad.interrupt_device(device);
                }
                let input = if pressed {
                    Mouse::Down(button)
                } else {
                    Mouse::Up(button)
                };
                self.mouse(event_loop, id, device, input);
            }
        }
    }

    pub(in crate::session::driver) fn route_device_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        device_id: Option<DeviceId>,
        event: DeviceEvent,
    ) {
        let raw_device = self.session.drag.native.device(platform_device(device_id));
        let device = resolve_raw_mouse_device(
            &self.session.drag.native,
            self.session.dock.as_ref().map(|dock| &dock.dock_presses),
            raw_device,
        );
        if let DeviceEvent::Button { button, state } = event {
            self.flush_mouse_motion(event_loop);
            // A native window can receive the same release later in this event batch.
            if button == PRIMARY_DEVICE_BUTTON && state == ElementState::Released {
                self.session.drag.native.note_primary_release(device);
            }
            return;
        }
        let DeviceEvent::PointerMotion { delta: (x, y) } = event else {
            return;
        };
        let Some((mut id, mut owner)) = self.session.pointer_lock.locked_window() else {
            if let Some(dock) = &mut self.session.dock
                && dock.dock_presses.contains(&(device, PointerId::Mouse))
                && dock.input.needs_desktop_drag(&dock.dock)
                && self
                    .session
                    .drag
                    .native
                    .cursor(HostWindowId::PRIMARY, device)
                    .outside
            {
                dock.native.moved_device = Some(device);
            }
            return;
        };
        if self
            .session
            .driver
            .mouse_motion
            .precedes_window_event(id, Some(device))
        {
            self.flush_mouse_motion(event_loop);
            let Some(target) = self.session.pointer_lock.locked_window() else {
                return;
            };
            (id, owner) = target;
        }
        if matches!(
            owner,
            LockOwner::EngineFpsLook | LockOwner::EngineCameraOrbit
        ) && self.session.modal_blocks_engine_pointer_lock(id)
        {
            return;
        }
        #[cfg(feature = "external-driver")]
        if self.session.driver_denies_input(id) {
            return;
        }
        let delta = if owner == LockOwner::FretWidget {
            let Some(delta) = self.session.windows[&id]
                .continuous_grab
                .on_device_motion([x, y])
            else {
                return;
            };
            delta
        } else {
            [x, y]
        };
        let motion_key = self
            .session
            .pointer_lock
            .motion_key(id, &self.session.windows[&id]);
        self.session
            .driver
            .mouse_motion
            .push_with_generation(id, device, motion_key, delta);
    }

    pub(in crate::session::driver) fn flush_native_releases(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        now: Instant,
    ) -> RawReleaseWait {
        for press in self.session.drag.native.take_releases() {
            if !self
                .pending_raw_releases
                .iter()
                .any(|entry| entry.press.id == press.id)
            {
                self.pending_raw_releases.push(PendingRawRelease {
                    press,
                    observed_at: now,
                    deferred_after_redraw: false,
                });
            }
        }
        let interrupted_by_redraw = std::mem::take(&mut self.dispatch_interrupted_by_redraw);
        if self.pending_raw_releases.is_empty() {
            return RawReleaseWait::None;
        }
        let pending = std::mem::take(&mut self.pending_raw_releases);
        let mut ready = Vec::new();
        let mut retained = Vec::new();
        let mut wait = RawReleaseWait::None;
        for mut entry in pending {
            let still_active = self
                .session
                .drag
                .native
                .primary_press(entry.press.id.device)
                .is_some_and(|active| active.id == entry.press.id);
            if !still_active {
                continue;
            }
            let window_can_deliver_release = !self.session.modal_blocks_window(entry.press.window)
                && self
                    .session
                    .windows
                    .get(&entry.press.window)
                    .is_some_and(|window| {
                        !window.retiring
                            && window.has_focus()
                            && !window.cursor_outside
                            && !self
                                .session
                                .drag
                                .native
                                .cursor(entry.press.window, entry.press.id.device)
                                .outside
                    });
            match decide_raw_release(
                &mut entry,
                now,
                interrupted_by_redraw,
                window_can_deliver_release,
            ) {
                RawReleaseDecision::ReconcileNow => ready.push(entry.press),
                RawReleaseDecision::Defer(next_wait) => {
                    retained.push(entry);
                    wait = wait.combine(next_wait);
                }
            }
        }
        self.pending_raw_releases = retained;
        for released in ready {
            let Some(released) = self.session.drag.native.reconcile_release(released) else {
                continue;
            };
            if !self.admit_raw_release(event_loop, released)
                || self.finish_native_dock_release(event_loop, released)
            {
                continue;
            }
            let hit = self
                .session
                .drag
                .for_press(released.id)
                .and_then(|drag| self.session.transfer_hit(drag.window, released.id.device));
            if !self.release_drag(event_loop, released.id, released.window, hit) {
                self.cancel_native_press(event_loop, released);
            }
        }
        wait
    }

    pub(in crate::session::driver) fn cancel_native_press(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        press: crate::session::input::NativePress,
    ) {
        if self.session.drag.for_press(press.id).is_some() {
            self.cancel_drag_press(event_loop, press.id);
        } else {
            self.dispatch_native_pointer(
                event_loop,
                press.window,
                InputEvent::PointerCancel {
                    id: press.id.pointer,
                },
                press.id.device,
                Some(press.id),
            );
        }
    }

    pub(super) fn cancel_scaled_pointer_sequences(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) {
        self.cancel_window_drags(event_loop, id);
        if id == HostWindowId::PRIMARY
            && self
                .session
                .dock
                .as_ref()
                .is_some_and(|dock| dock.has_active_manipulation())
        {
            self.cancel_dock_pointer(event_loop, id);
        }
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        let presses = retire_window_presses(id, &mut self.session.drag.native, &mut window.touches);
        for press in presses {
            self.dispatch_native_pointer(
                event_loop,
                id,
                InputEvent::PointerCancel { id: press.pointer },
                press.device,
                Some(press),
            );
        }
    }
}

#[cfg(any(target_os = "windows", test))]
pub(super) fn fractional_wheel_overlay(
    surface: SurfaceId,
    ui: &HostedSurface,
    point: [f32; 2],
) -> Option<crate::driver_core::WheelOverlay> {
    use fret_core::behaviors::LayerKind;

    let hit = ui.tree.hit_test(ui.root, point);
    let shield = hit
        .is_none()
        .then(|| ui.tree.pointer_modal_shield_at(ui.root, point))
        .flatten();
    let root = shield
        .or_else(|| {
            ui.tree.surface_layers(ui.root).rfind(|layer| {
                !ui.tree
                    .pseudo_state(layer.root)
                    .contains(fret_core::PseudoState::EXITING)
                    && (hit.is_some_and(|hit| {
                        ui.tree.interaction_root(hit) == ui.root
                            && std::iter::successors(Some(hit), |&node| ui.tree.parent(node))
                                .any(|node| node == layer.root)
                    }) || hit.is_none() && layer.kind == LayerKind::Menu && layer.occlude)
            })
        })
        .or_else(|| ui.tree.active_modal_for(ui.root, hit.unwrap_or(ui.root)))?
        .root;
    Some(crate::driver_core::WheelOverlay::new(
        surface,
        root,
        ui.tree.layer_open_generation(root)?,
    ))
}

impl<A: HostApp> Driver<A> {
    #[cfg(target_os = "windows")]
    pub(super) fn swallow_fractional_wheel(
        &mut self,
        id: HostWindowId,
        device: crate::session::window::PlatformDevice,
        delta: [f32; 2],
        point: [f32; 2],
    ) -> bool {
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return false;
        };
        let surfaces = &self.session.surfaces;
        let now = Instant::now();
        if window
            .fractional_wheel
            .swallow(device, delta, point, now, |overlay| {
                surfaces.get(&overlay.surface).is_some_and(|(ui, _)| {
                    ui.tree.layer_open_generation(overlay.root) == Some(overlay.opening)
                        && !ui
                            .tree
                            .pseudo_state(overlay.root)
                            .contains(fret_core::PseudoState::EXITING)
                })
            })
        {
            return true;
        }
        let pane = if let Some(dock) = self
            .session
            .dock
            .as_ref()
            .filter(|_| id == HostWindowId::PRIMARY)
        {
            dock.scroll_pane_hit(surfaces, self.session.drag.native.device(device), point)
        } else {
            window.active.map(|surface| (surface, point))
        };
        let overlay = pane.and_then(|(surface, local)| {
            let (ui, _) = surfaces.get(&surface)?;
            fractional_wheel_overlay(surface, ui, local)
        });
        window
            .fractional_wheel
            .record(device, delta, point, now, overlay);
        false
    }
}
