//! Route dock chrome, pane capture, and scroll streams using presented geometry.

use std::{collections::HashMap, time::Instant};

use dockspace::{DesktopDragInput, DragModifiers, ItemId, LogicalPoint};
use fret_core::input::{
    InputDeviceId, PointerPhase as Mouse, ScrollPhase, ScrollSample, ScrollSessionState,
    ScrollSourceId,
};
use fret_core::{
    CursorIcon, InputEvent, InputResponse, InputSample, Modifiers, PointerButton, PointerId,
};
use fret_dockspace::{
    DockInputOutcome, DockPointerButton, DockPress, PaneCapture, PointerClearance, PointerRoute,
    SurfaceHit, dockspace_chrome::TabStripHit,
};
use winit::event_loop::{ActiveEventLoop, DeviceEvents};

use super::{Driver, InputStamp};
use crate::session::HostApp;
use crate::session::docking::{DOCK_SURFACE, DockContact};
use crate::session::input::{MOMENTUM_HANDOFF_WINDOW, NativeScroll, PhysicalPress, ScrollMotion};
use crate::session::window::live_window;
use crate::{HostWindowId, SurfaceId};

#[derive(Clone, Copy)]
pub(super) enum ScrollReceiver {
    Pane(PaneCapture),
    Dock,
    Blocked,
}

#[derive(Clone, Copy)]
pub(in crate::session::driver) struct DockScrollStream {
    pub(super) source: ScrollSourceId,
    pub(super) receiver: ScrollReceiver,
    pub(super) await_until_ns: Option<u64>,
}

type ScrollKey = (InputDeviceId, PointerId);

#[derive(Default)]
pub(in crate::session) struct DockScroll {
    pub(in crate::session::driver) sequences: HashMap<ScrollKey, DockScrollStream>,
}

impl DockScroll {
    fn retire(&mut self, mut matches: impl FnMut(ScrollReceiver) -> bool) -> Vec<DockScrollStream> {
        let mut retired = Vec::new();
        for stream in self.sequences.values_mut() {
            if !matches!(stream.receiver, ScrollReceiver::Blocked) && matches(stream.receiver) {
                retired.push(*stream);
                stream.receiver = ScrollReceiver::Blocked;
            }
        }
        retired
    }

    pub(super) fn ended_surface(
        &self,
        key: ScrollKey,
        hovered: Option<SurfaceId>,
        surface: impl Fn(ItemId) -> SurfaceId,
    ) -> Option<SurfaceId> {
        match self.sequences.get(&key).map(|stream| stream.receiver) {
            Some(ScrollReceiver::Pane(capture)) => Some(surface(capture.placement.item)),
            Some(ScrollReceiver::Dock | ScrollReceiver::Blocked) => None,
            None => hovered,
        }
    }

    fn sample(&self, scroll: NativeScroll) -> Option<Option<ScrollReceiver>> {
        let ScrollSample { source, phase, .. } = scroll.sample;
        let active = self
            .sequences
            .get(&(source.device, source.pointer))
            .filter(|stream| stream.source == source);
        let receiver = active.map(|stream| stream.receiver);
        match (scroll.state, phase, receiver) {
            (None, _, _) => Some(None),
            (_, ScrollPhase::Started, _) | (_, ScrollPhase::Moved, None) => Some(None),
            (_, ScrollPhase::Moved | ScrollPhase::Ended | ScrollPhase::Cancelled, Some(_)) => {
                Some(receiver)
            }
            _ => None,
        }
    }

    fn remember(&mut self, scroll: NativeScroll, receiver: ScrollReceiver) {
        let Some(state) = scroll.state else {
            return;
        };
        let ScrollSample {
            source,
            phase,
            time_ns,
            ..
        } = scroll.sample;
        let key = (source.device, source.pointer);
        let awaiting = matches!(phase, ScrollPhase::Ended | ScrollPhase::Moved)
            && state == ScrollSessionState::AwaitMomentum;
        if awaiting || matches!(phase, ScrollPhase::Started | ScrollPhase::Moved) {
            let await_until_ns = awaiting.then(|| {
                self.sequences
                    .get(&key)
                    .filter(|stream| stream.source == source)
                    .and_then(|stream| stream.await_until_ns)
                    .unwrap_or_else(|| {
                        time_ns.saturating_add(MOMENTUM_HANDOFF_WINDOW.as_nanos() as u64)
                    })
            });
            self.sequences.insert(
                key,
                DockScrollStream {
                    source,
                    receiver,
                    await_until_ns,
                },
            );
        } else if self
            .sequences
            .get(&key)
            .is_some_and(|stream| stream.source == source)
        {
            self.sequences.remove(&key);
        }
    }

    pub(in crate::session::driver) fn deadline_ns(&self) -> Option<u64> {
        self.sequences
            .values()
            .filter_map(|stream| stream.await_until_ns)
            .min()
    }
}

#[cfg(test)]
#[path = "scroll_source_tests.rs"]
mod scroll_source_tests;

pub(super) fn dock_pointer_position(
    phase: Mouse,
    point: [f32; 2],
    desktop: Option<&DesktopDragInput>,
    mapping: fret_render::SurfaceMapping,
) -> Option<LogicalPoint> {
    // Raw dock events carry their position through the desktop observation.
    let local = LogicalPoint::new(f64::from(point[0]), f64::from(point[1])).ok();
    let from_desktop = || {
        let desktop = desktop?;
        let viewport = desktop.viewport(DOCK_SURFACE)?;
        let scale = if cfg!(target_os = "macos") {
            viewport.scale_factor.get()
        } else {
            1.0
        };
        let [x, y] = mapping.logical_point([
            ((desktop.cursor.x() - viewport.client_bounds.x()) * scale) as f32,
            ((desktop.cursor.y() - viewport.client_bounds.y()) * scale) as f32,
        ]);
        LogicalPoint::new(x.into(), y.into()).ok()
    };
    match phase {
        Mouse::Up(PointerButton::Primary) => from_desktop().or(local),
        Mouse::Move(_) => local.or_else(from_desktop),
        _ => local,
    }
}

fn dock_sample(
    tree: Option<&fret_core::UiTree>,
    contact: DockContact,
    button: PointerButton,
    now: std::time::Duration,
) -> DockPress {
    let edge = DockPointerButton {
        device: contact.0,
        pointer: contact.1,
        button,
    };
    if let Some(tree) = tree {
        DockPress::new(edge, tree.pointer_device_seat(contact.0), now)
            .with_slop(tree.gesture_slop(contact.1))
    } else {
        DockPress::new(edge, fret_core::SeatId::PRIMARY, now)
    }
}

impl<A: HostApp> Driver<A> {
    fn dock_input_tree(&self) -> Option<&fret_core::UiTree> {
        let active = self.session.windows.get(&HostWindowId::PRIMARY)?.active?;
        self.session.surfaces.get(&active).map(|(ui, _)| &ui.tree)
    }

    pub(in crate::session::driver) fn cancel_dock_pointer(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) -> bool {
        self.cancel_dock_pointers(event_loop, id, None)
    }

    pub(super) fn cancel_dock_mouse(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        device: InputDeviceId,
    ) -> bool {
        self.cancel_dock_pointers(event_loop, id, Some((device, PointerId::Mouse)))
    }

    fn cancel_dock_pointers(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        only: Option<DockContact>,
    ) -> bool {
        let sample = only.map(|contact| {
            dock_sample(
                self.dock_input_tree(),
                contact,
                PointerButton::Primary,
                std::time::Duration::ZERO,
            )
        });
        let middle = only.map(|contact| {
            dock_sample(
                self.dock_input_tree(),
                contact,
                PointerButton::Middle,
                std::time::Duration::ZERO,
            )
        });
        let Some(dock) = self
            .session
            .dock
            .as_mut()
            .filter(|_| id == HostWindowId::PRIMARY)
        else {
            return false;
        };
        if let (Some(contact), Some(press)) = (only, sample)
            && dock.dock_presses.contains(&contact)
            && !dock.input.owns_press(press)
        {
            return false;
        }
        if only.is_none() || only.is_some_and(|(_, p)| p == PointerId::Mouse) {
            dock.titles.hover = None;
            dock.titles.pressed = None;
        }
        let matching_presses: Vec<_> = dock
            .dock_presses
            .iter()
            .copied()
            .filter(|&source| only.is_none_or(|only| only == source))
            .collect();
        let matching_middle = dock
            .middle_press
            .filter(|&source| only.is_none_or(|only| only == source))
            .filter(|_| middle.is_none_or(|sample| dock.middle_input.owns_press(sample)));
        // Keyboard resizing never requested global pointer events.
        let keyboard = dock.input.focused_splitter().is_some();
        let has_gesture =
            dock.has_active_manipulation() && (only.is_none() || !matching_presses.is_empty());
        let has_popup = only.is_none() && dock.chrome.has_open_popup();
        let cancelled_middle =
            matching_middle.is_some_and(|source| dock.forget_middle_press(source));
        let cancelled = ((has_gesture || has_popup)
            && match sample {
                Some(press) => dock.input.cancel_pointer(&mut dock.dock, press),
                None => dock.input.cancel(&mut dock.dock, &mut dock.chrome),
            })
            || cancelled_middle;
        if has_popup && !dock.chrome.has_open_popup() {
            dock.dismiss_overflow();
        }
        for &source in &matching_presses {
            dock.swallowed_release.insert(source);
            dock.dock_presses.remove(&source);
        }
        if cancelled {
            if let Some(window) = self.session.windows.get_mut(&id)
                && (only.is_none()
                    || matching_presses
                        .iter()
                        .any(|&(_, pointer)| pointer == PointerId::Mouse))
                && !dock.has_active_manipulation()
            {
                window.set_dock_cursor(None);
            }
            if !keyboard && self.session.drag.is_empty() && !dock.has_active_manipulation() {
                event_loop.listen_device_events(DeviceEvents::WhenFocused);
            }
            self.sync_splitter_focus();
            self.request_dock_redraw();
        }
        cancelled
    }

    fn apply_dock_outcome(&mut self, event_loop: &dyn ActiveEventLoop, outcome: DockInputOutcome) {
        let has_pending_closes = {
            let Some(dock) = &mut self.session.dock else {
                return;
            };
            if let Some(focus) = outcome.focus_item {
                dock.pending_focus = Some(focus);
            }
            if let Some(close) = outcome.close_outcome {
                dock.record_close_outcome(close);
            }
            if dock.has_active_manipulation() {
                event_loop.listen_device_events(DeviceEvents::Always);
            } else if self.session.drag.is_empty() {
                event_loop.listen_device_events(DeviceEvents::WhenFocused);
            }
            !dock.pending_closes.is_empty()
        };
        self.sync_splitter_focus();
        if outcome.repaint {
            self.request_dock_redraw();
        }
        self.run_dock_effects(event_loop, outcome.window_effects);
        if has_pending_closes && let Err(error) = self.approve_dock_closes(event_loop) {
            self.app.on_error(HostWindowId::PRIMARY, &error.to_string());
        }
    }

    pub(super) fn retire_dock_pointer(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        contact: DockContact,
        press: Option<PhysicalPress>,
    ) -> Option<SurfaceId> {
        let id = HostWindowId::PRIMARY;
        let owner = dock_sample(
            self.dock_input_tree(),
            contact,
            PointerButton::Primary,
            std::time::Duration::ZERO,
        );
        let middle = dock_sample(
            self.dock_input_tree(),
            contact,
            PointerButton::Middle,
            std::time::Duration::ZERO,
        );
        let dock = self.session.dock.as_mut()?;
        let button = press.map(|press| press.button);
        if button.is_none_or(|button| button == PointerButton::Middle)
            && dock.middle_press == Some(contact)
            && !dock.middle_input.owns_press(middle)
        {
            return None;
        }
        if let Some(button) = button
            && button != PointerButton::Primary
        {
            if button == PointerButton::Middle && dock.forget_middle_press(contact) {
                return None;
            }
            return dock
                .release_pane_capture(contact, Some(button))
                .map(|capture| capture.placement.item)
                .or_else(|| dock.hovered.get(&contact).copied())
                .map(|item| dock.surface(item));
        }
        if dock.dock_presses.contains(&contact) && !dock.input.owns_press(owner) {
            return None;
        }
        if press.is_some_and(|press| dock.physical_presses.get(&contact) != Some(&press)) {
            return None;
        }
        let source = contact.1;
        if let Some(window) = self.session.windows.get_mut(&id) {
            window.touches.forget(source);
            if source == PointerId::Mouse {
                window.set_dock_cursor(None);
            }
        }
        dock.physical_presses.remove(&contact);
        dock.swallowed_release.remove(&contact);
        let capture = dock.release_pane_capture(contact, button);
        let hovered = if dock.captures.contains_key(&contact) {
            dock.hovered.get(&contact).copied()
        } else {
            dock.hovered.remove(&contact)
        };
        let target = capture
            .map(|capture| capture.placement.item)
            .or(hovered)
            .map(|item| dock.surface(item));
        let dock_press = dock.dock_presses.remove(&contact);
        if button.is_none() {
            dock.forget_middle_press(contact);
        }
        if dock_press && dock.input.cancel_pointer(&mut dock.dock, owner) {
            if self.session.drag.is_empty() && !dock.has_active_manipulation() {
                event_loop.listen_device_events(DeviceEvents::WhenFocused);
            }
            self.request_dock_redraw();
        }
        target
    }

    pub(super) fn dock_pointer(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &mut InputEvent,
        stamp: InputStamp,
    ) -> Option<(SurfaceId, InputEvent)> {
        let id = HostWindowId::PRIMARY;
        let source = event.pointer_id()?;
        let contact = (stamp.device().unwrap_or_default(), source);
        let press = stamp.press();
        let scroll_sample = stamp.scroll(event);
        let modal = self.session.modal_input_lock();
        let scope = self.session.dock_modal_scope(modal);
        let chrome_blocked = scope.blocks(None);
        let now = self.session.dock.as_ref()?.input_clock.elapsed();
        let button = match *event {
            InputEvent::PointerDown { button, .. } | InputEvent::PointerUp { button, .. } => button,
            _ => PointerButton::Primary,
        };
        let sample = dock_sample(self.dock_input_tree(), contact, button, now);
        let leaving = matches!(event, InputEvent::PointerLeave { .. })
            .then(|| dock_sample(self.dock_input_tree(), contact, PointerButton::Middle, now));
        let dock = self.session.dock.as_mut()?;
        if button == PointerButton::Primary
            && dock.dock_presses.contains(&contact)
            && !dock.input.owns_press(sample)
            || button == PointerButton::Middle
                && dock.middle_press == Some(contact)
                && !dock.middle_input.owns_press(sample)
        {
            return None;
        }
        if let Some(press) = press.filter(|press| press.button == PointerButton::Primary) {
            if matches!(event, InputEvent::PointerDown { .. }) {
                dock.physical_presses.insert(contact, press);
            } else if dock.physical_presses.get(&contact) != Some(&press) {
                return None;
            }
        }
        if let InputEvent::PointerUp { button, .. } = *event
            && let Some(capture) = dock.captures.get(&contact)
            && capture.owns(button)
        {
            let surface = dock.surface(capture.pane.placement.item);
            if scope.blocks(Some(surface)) {
                self.dispatch_to(
                    event_loop,
                    id,
                    Some(surface),
                    InputEvent::PointerCancel { id: source }.into(),
                    stamp,
                );
                self.retire_dock_pointer(event_loop, contact, press);
                self.finish_dock_touch(event_loop, id, surface, source);
                return None;
            }
        }
        let (phase, mut point) = match *event {
            InputEvent::PointerMove { point, delta, .. } => (Mouse::Move(delta), point),
            InputEvent::PointerDown { point, button, .. } => (Mouse::Down(button), point),
            InputEvent::PointerUp { point, button, .. } => (Mouse::Up(button), point),
            InputEvent::Wheel {
                point,
                delta,
                modifiers,
                ..
            } => (Mouse::Wheel(delta, modifiers), point),
            InputEvent::TrackpadScroll {
                point,
                delta,
                modifiers,
                phase,
                ..
            } => (Mouse::TrackpadScroll(delta, modifiers, phase), point),
            InputEvent::Pinch {
                position,
                delta,
                phase,
                ..
            } => (Mouse::Pinch(delta, phase), position),
            InputEvent::Rotate {
                position,
                delta,
                phase,
                ..
            } => (Mouse::Rotate(delta, phase), position),
            InputEvent::DoubleTap { position, .. } => (Mouse::DoubleTap, position),
            InputEvent::PointerCancel { .. } => {
                return self
                    .retire_dock_pointer(event_loop, contact, press)
                    .map(|surface| (surface, event.clone()));
            }
            InputEvent::PointerLeave { .. } => {
                if leaving.is_some_and(|press| dock.middle_input.owns_press(press)) {
                    dock.forget_middle_press(contact);
                }
                if source == PointerId::Mouse
                    && !dock.has_active_manipulation()
                    && let Some(window) = self.session.windows.get_mut(&id)
                {
                    window.set_dock_cursor(None);
                }
                return dock
                    .hovered
                    .remove(&contact)
                    .map(|item| (dock.surface(item), event.clone()));
            }
            _ => return None,
        };
        let mut desktop = (source == PointerId::Mouse
            && matches!(phase, Mouse::Move(_) | Mouse::Up(PointerButton::Primary))
            && dock.dock_presses.contains(&contact)
            && dock.has_active_manipulation())
        .then(|| self.session.dock_desktop_drag())
        .flatten();
        let dock = self.session.dock.as_mut()?;
        if matches!(phase, Mouse::Down(PointerButton::Primary)) {
            dock.swallowed_release.remove(&contact);
        }
        if source == PointerId::Mouse && matches!(phase, Mouse::Up(PointerButton::Primary)) {
            let outside = stamp.device().map_or_else(
                || {
                    self.session
                        .windows
                        .get(&id)
                        .is_some_and(|window| window.cursor_outside)
                },
                |device| self.session.drag.native.cursor(id, device).outside,
            );
            if outside
                && desktop.is_none()
                && dock.dock_presses.contains(&contact)
                && dock.has_active_manipulation()
            {
                self.retire_dock_pointer(event_loop, contact, press);
                return None;
            }
        }
        if matches!(phase, Mouse::Up(PointerButton::Primary))
            && dock.swallowed_release.remove(&contact)
        {
            dock.physical_presses.remove(&contact);
            return None;
        }
        let window = self.session.windows.get_mut(&id)?;
        let position =
            dock_pointer_position(phase, point, desktop.as_ref(), window.input_mapping());
        if let Some(position) = position {
            if let Some(desktop) = &mut desktop
                && dock.presented.as_ref()?.surface.classify_drag(position).1
            {
                desktop.hovered_surface = None;
                desktop.hovered_local_pos = None;
                desktop.over_own_chrome = true;
            }
            point = [position.x() as f32, position.y() as f32];
            if let InputEvent::PointerUp {
                point: released, ..
            } = event
            {
                *released = point;
            }
        }
        let clearance = {
            let frame = dock.presented.as_ref()?;
            let in_bounds = !window.occluded && frame.mapping.contains_logical_point(point);
            if !in_bounds {
                PointerClearance::Blocked
            } else {
                position
                    .and_then(|pos| frame.surface.pane_hit(pos))
                    .map(|(pane, local)| {
                        let surface = dock.surface(pane.item);
                        if !dock.is_primary_item(pane.item) || scope.blocks(Some(surface)) {
                            return PointerClearance::Blocked;
                        }
                        self.session
                            .surfaces
                            .get(&surface)
                            .map_or(PointerClearance::Blocked, |(ui, _)| {
                                self.app.pointer_clearance(surface, ui, local)
                            })
                    })
                    .unwrap_or(PointerClearance::Unobstructed)
            }
        };

        let scroll_delta = match phase {
            Mouse::Wheel(delta, _) | Mouse::TrackpadScroll(delta, ..) => Some(delta),
            _ => None,
        };
        if let Some(delta) = scroll_delta {
            let existing_receiver = scroll_sample.and_then(|s| dock.scroll.sample(s))?;
            let frame = dock.presented.as_ref()?;
            let mut repaint = false;
            let mut route = match existing_receiver {
                Some(ScrollReceiver::Dock) => {
                    if !chrome_blocked
                        && let Some(pos) = position
                        && !matches!(
                            phase,
                            Mouse::TrackpadScroll(.., ScrollPhase::Ended | ScrollPhase::Cancelled)
                        )
                    {
                        let (_, r) = dock.input.pointer_scroll(
                            &mut dock.chrome,
                            &frame.surface,
                            pos,
                            delta,
                            clearance,
                        );
                        repaint = r;
                    }
                    PointerRoute::Dock
                }
                Some(ScrollReceiver::Pane(capture)) => {
                    let item = capture.placement.item;
                    let placement = frame.surface.placement(item)?;
                    let local = position.map_or(capture.local, |_| placement.captured_point(point));
                    PointerRoute::Pane {
                        item,
                        local,
                        raise_floating: None,
                    }
                }
                Some(ScrollReceiver::Blocked) => PointerRoute::Blocked,
                None => {
                    if let Some(pos) = position {
                        if chrome_blocked || frame.surface.bar_hit(pos).is_some() {
                            match frame.surface.pane_hit(pos) {
                                Some((placement, local))
                                    if clearance == PointerClearance::Unobstructed =>
                                {
                                    PointerRoute::Pane {
                                        item: placement.item,
                                        local,
                                        raise_floating: None,
                                    }
                                }
                                _ => PointerRoute::Blocked,
                            }
                        } else {
                            let (r, rp) = dock.input.pointer_scroll(
                                &mut dock.chrome,
                                &frame.surface,
                                pos,
                                delta,
                                clearance,
                            );
                            repaint = rp;
                            r
                        }
                    } else {
                        PointerRoute::Blocked
                    }
                }
            };
            if matches!(route, PointerRoute::Pane { item, .. } if !dock.is_primary_item(item)) {
                route = PointerRoute::Blocked;
            }
            if chrome_blocked {
                route = match route {
                    PointerRoute::Pane { item, .. }
                        if !scope.blocks(Some(dock.surface(item)))
                            || matches!(
                                phase,
                                Mouse::TrackpadScroll(
                                    ..,
                                    ScrollPhase::Ended | ScrollPhase::Cancelled
                                )
                            ) =>
                    {
                        route
                    }
                    _ => PointerRoute::Blocked,
                };
            }
            if let Some(scroll_sample) = scroll_sample {
                let frame = dock.presented.as_ref()?;
                let receiver = match route {
                    PointerRoute::Dock => ScrollReceiver::Dock,
                    PointerRoute::Pane { item, local, .. } => {
                        frame.surface.placement(item).map_or_else(
                            || existing_receiver.unwrap_or(ScrollReceiver::Blocked),
                            |placement| ScrollReceiver::Pane(PaneCapture { placement, local }),
                        )
                    }
                    PointerRoute::Blocked => ScrollReceiver::Blocked,
                };
                dock.scroll.remember(scroll_sample, receiver);
                if matches!(receiver, ScrollReceiver::Blocked)
                    && let Some(now) = self
                        .session
                        .drag
                        .native
                        .instant_at(scroll_sample.sample.time_ns)
                {
                    window
                        .trackpad
                        .retire_source(scroll_sample.sample.source, now);
                }
            }
            if repaint {
                self.request_dock_redraw();
            }
            return match route {
                PointerRoute::Pane { item, local, .. } => {
                    let surface = self.session.dock.as_ref()?.surface(item);
                    Some((surface, phase.at(source, local)))
                }
                PointerRoute::Dock | PointerRoute::Blocked => None,
            };
        }

        if matches!(phase, Mouse::Up(PointerButton::Middle)) && dock.middle_press == Some(contact) {
            let Some((point, frame)) = position
                .filter(|_| !chrome_blocked)
                .zip(dock.presented.as_ref())
            else {
                dock.forget_middle_press(contact);
                return None;
            };
            dock.middle_press = None;

            match dock.middle_input.pointer_up(
                &mut dock.dock,
                &mut dock.chrome,
                &frame.surface,
                point,
                sample,
                frame.surface.pane_metrics(),
            ) {
                Ok(out) => self.apply_dock_outcome(event_loop, out),
                Err(error) => self.app.on_error(id, &error.to_string()),
            }
            return None;
        }
        let dock_press = dock.dock_presses.contains(&contact);
        let ending = matches!(phase, Mouse::Up(PointerButton::Primary));
        if dock_press && (chrome_blocked || ending && position.is_none()) {
            if ending {
                self.retire_dock_pointer(event_loop, contact, press);
            } else {
                let _ = self.cancel_dock_pointers(event_loop, id, Some(contact));
            }
            return None;
        }
        if ending {
            dock.dock_presses.remove(&contact);
        }
        let capture = dock.captures.get(&contact).map(|capture| capture.pane);

        let modifiers = DragModifiers {
            suppress_docking: window.modifiers.state().alt_key(),
            preserve_group_as_layout_tab: false,
        };

        let mut outcome = DockInputOutcome::default();
        let previous_popup = dock.chrome.open_popup_node();
        let mut route = if dock_press {
            if chrome_blocked {
                PointerRoute::Blocked
            } else {
                let frame = dock.presented.as_ref()?;
                let result = match phase {
                    Mouse::Move(_) => position
                        .map(|pos| {
                            dock.input.pointer_move_on_desktop(
                                &mut dock.dock,
                                &frame.surface,
                                pos,
                                modifiers,
                                sample,
                                frame.surface.pane_metrics(),
                                desktop,
                            )
                        })
                        .transpose(),
                    Mouse::Up(_) => position
                        .map(|point| {
                            if dock.dock.is_dragging()
                                && let Some(desktop) = desktop
                            {
                                let _ = dock.input.pointer_move_on_desktop(
                                    &mut dock.dock,
                                    &frame.surface,
                                    point,
                                    modifiers,
                                    sample,
                                    frame.surface.pane_metrics(),
                                    Some(desktop),
                                );
                            }
                            dock.input.pointer_up(
                                &mut dock.dock,
                                &mut dock.chrome,
                                &frame.surface,
                                point,
                                sample,
                                frame.surface.pane_metrics(),
                            )
                        })
                        .transpose(),
                    _ => Ok(None),
                };
                if matches!(phase, Mouse::Move(_)) && !dock.input.owns_press(sample) {
                    dock.dock_presses.remove(&contact);
                    dock.swallowed_release.insert(contact);
                }
                match result {
                    Ok(Some(out)) => outcome = out,
                    Ok(None) => {}
                    Err(error) => self.app.on_error(id, &error.to_string()),
                }
                PointerRoute::Dock
            }
        } else if let Some(cap) = capture {
            let frame = dock.presented.as_ref()?;
            let item = cap.placement.item;
            let placement = frame.surface.placement(item)?;
            let local = position.map_or(cap.local, |_| placement.captured_point(point));
            PointerRoute::Pane {
                item,
                local,
                raise_floating: None,
            }
        } else if matches!(source, PointerId::Touch(_))
            && !matches!(phase, Mouse::Down(_))
            && !dock.has_active_manipulation()
        {
            PointerRoute::Blocked
        } else if let Mouse::Down(button) = phase {
            let pos = position?;
            let modal_blocks_down = if chrome_blocked {
                let frame = dock.presented.as_ref()?;
                !matches!(
                    frame.surface.hit_test(pos),
                    Some(SurfaceHit::Pane { placement, .. })
                        if clearance == PointerClearance::Unobstructed
                            && !scope.blocks(Some(dock.surface(placement.item)))
                )
            } else {
                false
            };
            if modal_blocks_down {
                PointerRoute::Blocked
            } else if let Some((bar, local)) = dock.presented.as_ref()?.surface.bar_hit(pos) {
                if clearance != PointerClearance::Unobstructed {
                    PointerRoute::Blocked
                } else if dock.chrome.open_popup_node().is_some() {
                    dock.dismiss_overflow();
                    outcome.repaint = true;
                    PointerRoute::Blocked
                } else {
                    PointerRoute::Pane {
                        item: bar.item,
                        local,
                        raise_floating: None,
                    }
                }
            } else {
                let frame = dock.presented.as_ref()?;
                let input = if button == PointerButton::Middle {
                    &mut dock.middle_input
                } else {
                    &mut dock.input
                };
                match input.pointer_down(
                    &mut dock.dock,
                    &mut dock.chrome,
                    &frame.surface,
                    pos,
                    sample,
                    clearance,
                    frame.surface.pane_metrics(),
                ) {
                    Ok((route, out)) => {
                        outcome = out;
                        if route == PointerRoute::Dock && input.owns_press(sample) {
                            if button == PointerButton::Primary {
                                dock.dock_presses.insert(contact);
                            } else if button == PointerButton::Middle {
                                dock.middle_press = Some(contact);
                            }
                        }
                        route
                    }
                    Err(error) => {
                        self.app.on_error(id, &error.to_string());
                        PointerRoute::Blocked
                    }
                }
            }
        } else if clearance != PointerClearance::Unobstructed {
            PointerRoute::Blocked
        } else {
            let frame = dock.presented.as_ref()?;
            match position.and_then(|pos| frame.surface.hit_test(pos)) {
                Some(SurfaceHit::Pane {
                    placement,
                    local,
                    background_floating,
                }) => PointerRoute::Pane {
                    item: placement.item,
                    local,
                    raise_floating: background_floating,
                },
                Some(SurfaceHit::PopupBackdrop) | None => PointerRoute::Blocked,
                Some(_) => PointerRoute::Dock,
            }
        };

        if previous_popup != dock.chrome.open_popup_node() {
            dock.popup_highlight = None;
            dock.reveal_popup_highlight = false;
        }
        if matches!(route, PointerRoute::Pane { item, .. } if !dock.is_primary_item(item)) {
            route = PointerRoute::Blocked;
        }
        if chrome_blocked {
            route = match route {
                PointerRoute::Pane { item, .. }
                    if !scope.blocks(Some(dock.surface(item)))
                        || matches!(
                            phase,
                            Mouse::Pinch(.., ScrollPhase::Ended | ScrollPhase::Cancelled)
                                | Mouse::Rotate(.., ScrollPhase::Ended | ScrollPhase::Cancelled)
                        ) =>
                {
                    route
                }
                _ => PointerRoute::Blocked,
            };
        }

        if source == PointerId::Mouse
            && matches!(phase, Mouse::Move(_) | Mouse::Down(_) | Mouse::Up(_))
        {
            let frame = dock.presented.as_ref()?;
            let hover = match position.and_then(|pos| frame.surface.hit_test(pos)) {
                Some(SurfaceHit::TabStrip { tabs_node, hit, .. })
                    if route == PointerRoute::Dock
                        || !chrome_blocked
                            && clearance == PointerClearance::Unobstructed
                            && matches!(phase, Mouse::Down(PointerButton::Primary))
                            && matches!(
                                hit,
                                TabStripHit::ScrollBackward | TabStripHit::ScrollForward
                            ) =>
                {
                    Some((tabs_node, hit))
                }
                _ => None,
            };
            outcome.repaint |= dock.titles.hover != hover;
            dock.titles.hover = hover;
            if matches!(phase, Mouse::Down(_) | Mouse::Up(_)) {
                dock.titles.pressed = if matches!(phase, Mouse::Down(_)) {
                    hover
                } else {
                    None
                };
                dock.titles.focus = None;
                outcome.repaint = true;
            }
            let cursor = match route {
                PointerRoute::Dock if dock_press && !ending => window.dock_cursor,
                PointerRoute::Dock
                    if clearance == PointerClearance::Unobstructed
                        && frame.surface.matches(&dock.dock) =>
                {
                    Some(
                        position
                            .and_then(|pos| frame.surface.cursor_at(pos))
                            .unwrap_or(CursorIcon::Default),
                    )
                }
                _ => None,
            };
            window.set_dock_cursor(cursor);
        }

        if let Mouse::Up(button) = phase {
            dock.release_pane_capture(contact, Some(button));
        }
        if ending {
            dock.physical_presses.remove(&contact);
            if source != PointerId::Mouse {
                dock.hovered.remove(&contact);
            }
        }
        let target = match route {
            PointerRoute::Pane { item, .. } => Some(item),
            _ => None,
        };
        let previous = (source == PointerId::Mouse)
            .then(|| dock.hovered.remove(&contact))
            .flatten()
            .filter(|&previous| Some(previous) != target)
            .map(|item| dock.surface(item));
        if let Some(surface) = previous {
            self.leave_pointer_surface(event_loop, id, surface, contact);
        }
        match route {
            PointerRoute::Pane { item, local, .. } => {
                let dock = self.session.dock.as_ref()?;
                if !dock.is_primary_item(item) {
                    return None;
                }
                let surface = dock.surface(item);
                if matches!(phase, Mouse::Down(_))
                    && self.session.modal_blocks_target(id, Some(surface))
                {
                    return None;
                }
                let dock = self.session.dock.as_mut()?;
                let outside_release = source == PointerId::Mouse
                    && matches!(phase, Mouse::Up(_))
                    && position.is_none();
                if !outside_release
                    && (source == PointerId::Mouse || !matches!(phase, Mouse::Up(_)))
                {
                    dock.hovered.insert(contact, item);
                }
                if !outside_release {
                    let pressed = match phase {
                        Mouse::Down(button) => Some(button),
                        _ => None,
                    };
                    dock.update_pane_capture(contact, item, local, pressed);
                }
                self.apply_dock_outcome(event_loop, outcome);
                if matches!(phase, Mouse::Down(_)) {
                    let previous = self.session.active_document_context();
                    self.change_dock_focus(event_loop, Some(surface));
                    self.publish_document_change(previous);
                }
                Some((
                    surface,
                    phase.at(source, if outside_release { point } else { local }),
                ))
            }
            PointerRoute::Dock => {
                self.apply_dock_outcome(event_loop, outcome);
                None
            }
            PointerRoute::Blocked => {
                if outcome.repaint {
                    self.request_dock_redraw();
                }
                None
            }
        }
    }

    pub(super) fn dispatch_dock_sample(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        sample: &mut InputSample,
        stamp: InputStamp,
    ) -> InputResponse {
        let scroll = stamp.scroll(&sample.event);
        let Some((surface, event)) = self.dock_pointer(event_loop, &mut sample.event, stamp) else {
            return InputResponse::default();
        };
        let stamp = scroll.map_or(stamp, |scroll| InputStamp::Scroll(scroll.routed(&event)));
        self.dispatch_surface_with_stamp(
            event_loop,
            HostWindowId::PRIMARY,
            surface,
            event.with_origin(sample.origin),
            stamp,
        )
    }

    pub(super) fn finish_dock_touch(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        pointer: PointerId,
    ) {
        if matches!(pointer, PointerId::Touch(_))
            && id == HostWindowId::PRIMARY
            && self.session.dock.is_some()
            && self
                .session
                .windows
                .get(&id)
                .is_some_and(|window| window.active != Some(surface))
            && self.session.surfaces.get(&surface).is_some_and(|(ui, _)| {
                ui.active_touches.is_empty() && ui.tree.window_has_focus(ui.root)
            })
        {
            self.dispatch_to(
                event_loop,
                id,
                Some(surface),
                InputEvent::WindowFocus(false).into(),
                InputStamp::Unstamped,
            );
        }
    }

    pub(in crate::session::driver) fn cancel_pane_captures(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
    ) {
        self.cancel_dock_scroll(event_loop, Some(surface));
        let id = HostWindowId::PRIMARY;
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        let Some(item) = dock.bound_item(surface) else {
            return;
        };
        let captures: Vec<_> = dock
            .captures
            .iter()
            .filter(|(_, capture)| capture.pane.placement.item == item)
            .map(|(&contact, capture)| {
                let press = if capture.owns(PointerButton::Middle) {
                    None
                } else {
                    dock.physical_presses.get(&contact).copied()
                };
                (contact, press)
            })
            .collect();
        let file_leave = dock
            .file_target
            .is_some_and(|(target, _)| target == surface);
        if file_leave {
            dock.file_target = None;
        }
        // PointerCancel also clears hover bookkeeping. Retain the leave recipients first.
        let hovered: Vec<_> = dock
            .hovered
            .extract_if(|_, hovered| *hovered == item)
            .map(|(contact, _)| contact)
            .collect();
        for ((device, pointer), press) in captures {
            self.dispatch_native_sample(
                event_loop,
                id,
                InputEvent::PointerCancel { id: pointer }.into(),
                InputStamp::Pointer(device, press),
            );
        }
        for contact in hovered {
            self.leave_pointer_surface(event_loop, id, surface, contact);
        }
        if file_leave {
            self.dispatch_surface(
                event_loop,
                id,
                surface,
                InputEvent::ExternalFileLeave.into(),
            );
        }
    }

    pub(in crate::session::driver) fn cancel_dock_scroll(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: Option<SurfaceId>,
    ) {
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        let cancelled: Vec<_> = if let Some(surface) = surface {
            let Some(item) = dock.bound_item(surface) else {
                return;
            };
            dock.scroll.retire(|receiver| {
                matches!(receiver, ScrollReceiver::Pane(capture) if capture.placement.item == item)
            })
        } else {
            dock.scroll
                .sequences
                .drain()
                .map(|(_, stream)| stream)
                .collect()
        };
        self.retire_dock_scroll_streams(event_loop, cancelled, Instant::now());
    }

    fn retire_dock_scroll_streams(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        streams: Vec<DockScrollStream>,
        now: Instant,
    ) {
        let time_ns = self.session.drag.native.time_ns(now);
        if let Some(window) = self.session.windows.get_mut(&HostWindowId::PRIMARY) {
            for stream in &streams {
                window.trackpad.retire_source(stream.source, now);
            }
        }
        for stream in streams {
            self.end_dock_scroll_stream(event_loop, stream, time_ns, false);
        }
    }

    pub(in crate::session::driver) fn retire_blocked_scrolls(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        now: Instant,
    ) {
        let host = &mut self.session;
        let modal = host.modal_input_lock();
        let blocked: Vec<_> = host
            .windows
            .keys()
            .copied()
            .filter(|&id| host.modal_window_blocked(id, modal))
            .collect();
        let block_all = blocked.contains(&HostWindowId::PRIMARY);
        let retired = host.dock.as_mut().map_or_else(Vec::new, |dock| {
            let modal_item = modal
                .and_then(|lock| lock.pane)
                .and_then(|surface| dock.bound_item(surface));
            dock.scroll.retire(|receiver| {
                block_all || modal_item.is_some_and(|modal| {
                    !matches!(receiver, ScrollReceiver::Pane(capture) if capture.placement.item == modal)
                })
            })
        });
        let time_ns = host.drag.native.time_ns(now);
        for id in blocked {
            let docked = id == HostWindowId::PRIMARY && self.session.dock.is_some();
            let Some(window) = live_window(&mut self.session.windows, id) else {
                continue;
            };
            let sources = window.trackpad.retire(now);
            if !docked && let Some(surface) = window.active {
                for source in sources {
                    let cancel = NativeScroll::cancel(source, time_ns);
                    self.dispatch_surface_with_stamp(
                        event_loop,
                        id,
                        surface,
                        cancel.event().into(),
                        InputStamp::Scroll(cancel),
                    );
                }
            }
        }
        self.retire_dock_scroll_streams(event_loop, retired, now);
    }

    pub(in crate::session::driver) fn expire_dock_scroll(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        now: Instant,
    ) {
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        let time_ns = self.session.drag.native.time_ns(now);
        let expired: Vec<_> = dock
            .scroll
            .sequences
            .extract_if(|_, stream| {
                stream
                    .await_until_ns
                    .is_some_and(|deadline| time_ns >= deadline)
            })
            .map(|(_, stream)| stream)
            .collect();
        for stream in expired {
            self.end_dock_scroll_stream(event_loop, stream, time_ns, true);
        }
    }

    pub(super) fn end_dock_scroll_stream(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        stream: DockScrollStream,
        time_ns: u64,
        finished: bool,
    ) {
        let id = HostWindowId::PRIMARY;
        let source = stream.source;
        if let ScrollReceiver::Pane(capture) = stream.receiver
            && !finished
            && let Some(dock) = &self.session.dock
        {
            let surface = dock.surface(capture.placement.item);
            let scroll = NativeScroll {
                sample: ScrollSample {
                    source,
                    phase: ScrollPhase::Cancelled,
                    delta: [0.0; 2],
                    point: capture.local,
                    time_ns,
                },
                modifiers: Modifiers::default(),
                state: Some(ScrollSessionState::Direct),
            };
            self.dispatch_surface_with_stamp(
                event_loop,
                id,
                surface,
                scroll.event().into(),
                InputStamp::Scroll(scroll),
            );
        }
    }

    pub(in crate::session::driver) fn validate_presented_splitter(&mut self) {
        if let Some(dock) = self.session.dock.as_mut()
            && let Some(frame) = &dock.presented
            && dock.input.validate_splitter(&mut dock.dock, &frame.surface)
        {
            self.sync_splitter_focus();
            self.request_dock_redraw();
        }
    }

    pub(in crate::session::driver) fn sync_splitter_focus(&mut self) {
        let Some(dock) = self.session.dock.as_mut() else {
            return;
        };
        let focus = dock.input.focused_splitter();
        dock.titles.splitter_focus = focus;
        dock.a11y.focus_splitter(focus);
        if focus.is_some() {
            let surface = self
                .session
                .windows
                .get(&HostWindowId::PRIMARY)
                .and_then(|w| w.active)
                .unwrap_or(SurfaceId::ROOT);
            if let Some((ui, _)) = self.session.surfaces.get_mut(&surface)
                && let Some(target) = ui.tree.focused().and_then(|node| ui.tree.occupant_id(node))
            {
                dock.saved_focus = Some((surface, target));
                ui.tree.clear_focus_for_seat(fret_core::SeatId::PRIMARY);
                if let Some(window) = self.session.windows.get_mut(&HostWindowId::PRIMARY) {
                    window.validate_ime_session(Some(ui));
                }
            }
        } else if let Some((surface, target)) = dock.saved_focus.take()
            && let Some((ui, _)) = self.session.surfaces.get_mut(&surface)
            && ui.tree.focused().is_none()
            && ui.tree.occupant_id(target.node) == Some(target)
        {
            let _ = ui.tree.set_focus_in(ui.root, target.node);
        }
    }

    pub(super) fn handle_dock_popup_key(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &InputEvent,
    ) -> bool {
        self.validate_presented_splitter();
        let identity =
            |stroke: &fret_core::KeyStroke| stroke.physical_key.ok_or_else(|| stroke.key.clone());
        let Some(dock) = self.session.dock.as_mut() else {
            return false;
        };
        let stroke = match event {
            InputEvent::KeyUp { stroke } => return dock.resize_keys.remove(&identity(stroke)),
            InputEvent::KeyDown { stroke, repeat } => {
                if *repeat {
                    if !dock.resize_keys.contains(&identity(stroke))
                        && !dock.chrome.has_open_popup()
                    {
                        return false;
                    }
                    if dock.resize_keys.contains(&identity(stroke))
                        && (dock.input.focused_splitter().is_none()
                            || !matches!(stroke.key, fret_core::KeyCode::Arrow(_)))
                    {
                        return true;
                    }
                } else {
                    dock.resize_keys.remove(&identity(stroke));
                }
                stroke
            }
            _ => return false,
        };
        if !dock.chrome.has_open_popup() {
            let Some(frame) = &dock.presented else {
                return false;
            };
            let active = self
                .session
                .windows
                .get(&HostWindowId::PRIMARY)
                .and_then(|w| w.active)
                .unwrap_or(SurfaceId::ROOT);
            if self.session.surfaces.get(&active).is_some_and(|(ui, _)| {
                ui.tree.ime_owns_input(ui.root, event)
                    || ui.tree.active_ime_editors().next().is_some()
                    || ui.tree.layers().paint_order().any(|layer| {
                        matches!(
                            layer.kind,
                            fret_core::behaviors::LayerKind::Menu
                                | fret_core::behaviors::LayerKind::Modal
                        )
                    })
            }) {
                return false;
            }
            let result = dock.input.handle_stroke(
                &mut dock.dock,
                &mut dock.chrome,
                &frame.surface,
                fret_core::SeatId::PRIMARY,
                stroke,
            );
            let repaint = match result {
                Ok(Some(out)) => out.repaint,
                Ok(None) if dock.input.focused_splitter().is_some() => false,
                Ok(None) => return false,
                Err(error) => {
                    dock.input.cancel(&mut dock.dock, &mut dock.chrome);
                    self.app.on_error(HostWindowId::PRIMARY, &error.to_string());
                    true
                }
            };
            dock.resize_keys.insert(identity(stroke));
            self.sync_splitter_focus();
            if repaint {
                self.request_dock_redraw();
            }
            return true;
        }
        let Some(popup) = dock
            .presented
            .as_ref()
            .and_then(|frame| frame.surface.popup())
            .filter(|popup| dock.chrome.open_popup_node() == Some(popup.tabs_node))
        else {
            return false;
        };
        let tabs_node = popup.tabs_node;
        let rows = &popup.menu.rows;
        if rows.is_empty() {
            return false;
        }
        let current_idx = dock
            .popup_highlight
            .and_then(|key| rows.iter().position(|row| row.key == key))
            .or_else(|| rows.iter().position(|row| row.selected))
            .unwrap_or(0);
        // Navigation previews a row without changing the document or stealing pane focus.
        let index = match stroke.key {
            fret_core::KeyCode::Arrow(fret_core::NavDirection::Down) => {
                Some((current_idx + 1) % rows.len())
            }
            fret_core::KeyCode::Arrow(fret_core::NavDirection::Up) => {
                Some((current_idx + rows.len() - 1) % rows.len())
            }
            fret_core::KeyCode::Home => Some(0),
            fret_core::KeyCode::End => Some(rows.len() - 1),
            _ => None,
        };
        if let Some(index) = index {
            dock.popup_highlight = Some(rows[index].key);
            dock.reveal_popup_highlight = true;
            dock.titles.focus = Some((
                tabs_node,
                fret_dockspace::dockspace_chrome::TabStripHit::OverflowMenu,
            ));
            self.request_dock_redraw();
            return true;
        }
        match stroke.key {
            fret_core::KeyCode::Enter
            | fret_core::KeyCode::NumpadEnter
            | fret_core::KeyCode::Space => {
                let key = rows[current_idx].key;
                let _ = dock.dock.select_tab(tabs_node, key);
                if let Some(strip) = dock
                    .presented
                    .as_ref()
                    .and_then(|frame| frame.surface.strip(tabs_node))
                {
                    dock.chrome.ensure_tab_visible(tabs_node, key, strip);
                }
                dock.dismiss_overflow();
                dock.titles.focus = Some((
                    tabs_node,
                    fret_dockspace::dockspace_chrome::TabStripHit::TabBody(key),
                ));
                self.finish_dock_tab_activation(event_loop, key);
                true
            }
            fret_core::KeyCode::Escape => {
                dock.dismiss_overflow();
                self.request_dock_redraw();
                true
            }
            _ => false,
        }
    }

    pub(super) fn handle_dock_tab_cycle_key(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &InputEvent,
    ) -> bool {
        let InputEvent::KeyDown { stroke, .. } = event else {
            return false;
        };
        let mods = stroke.modifiers;
        if !mods.ctrl || mods.alt || mods.meta {
            return false;
        }
        let step: isize = match stroke.key {
            fret_core::KeyCode::Tab => {
                if mods.shift {
                    -1
                } else {
                    1
                }
            }
            fret_core::KeyCode::PageDown if !mods.shift => 1,
            fret_core::KeyCode::PageUp if !mods.shift => -1,
            _ => return false,
        };
        let active_surface = self
            .session
            .windows
            .get(&HostWindowId::PRIMARY)
            .and_then(|window| window.active);
        let Some(dock) = self.session.dock.as_mut() else {
            return false;
        };
        let Some(frame) = dock.presented.as_ref() else {
            return false;
        };
        let active_item = active_surface.and_then(|surface| dock.bound_item(surface));
        let tabs = active_item
            .and_then(|item| {
                let target_key = dockspace::TabKey::Item(item);
                frame
                    .surface
                    .layout()
                    .all_tabs()
                    .find(|group| group.members.iter().any(|member| member.key == target_key))
            })
            .or_else(|| frame.surface.layout().all_tabs().next());
        let Some(group) = tabs else {
            return false;
        };
        if group.members.len() < 2 {
            return false;
        }
        let tabs_node = group.node;
        let current = group
            .members
            .iter()
            .position(|member| member.selected)
            .unwrap_or(0);
        let len = group.members.len() as isize;
        let next = (current as isize + step).rem_euclid(len) as usize;
        let next_key = group.members[next].key;
        if dock.dock.select_tab(tabs_node, next_key).is_err() {
            return false;
        }
        if let Some(strip) = frame.surface.strip(tabs_node) {
            dock.chrome.ensure_tab_visible(tabs_node, next_key, strip);
        }
        dock.titles.focus = Some((
            tabs_node,
            fret_dockspace::dockspace_chrome::TabStripHit::TabBody(next_key),
        ));
        self.finish_dock_tab_activation(event_loop, next_key);
        true
    }

    pub(in crate::session::driver) fn finish_dock_tab_activation(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        key: dockspace::TabKey,
    ) {
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        dock.pending_focus = key.item();
        dock.pending_reveal = key.item();
        let effects = dock.dock.drain_effects();
        self.run_dock_effects(event_loop, effects);
        if let Some(surface) = self
            .session
            .dock
            .as_ref()
            .and_then(|dock| dock.presented_focus_request())
        {
            let previous = self.session.active_document_context();
            self.change_dock_focus(event_loop, Some(surface));
            self.publish_document_change(previous);
        }
        self.request_dock_redraw();
    }

    pub(super) fn route_scroll(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        device: InputDeviceId,
        (phase, motion): (Mouse, ScrollMotion),
        point: [f32; 2],
        now: Instant,
    ) {
        self.retire_blocked_scrolls(event_loop, now);
        let host = &mut self.session;
        let native = &mut host.drag.native;
        let key = (device, PointerId::Mouse);
        let Some(window) = live_window(&mut host.windows, id) else {
            return;
        };
        let dock = host.dock.as_ref().filter(|_| id == HostWindowId::PRIMARY);
        let previous_source = window.trackpad.source(key);
        let current_surface = if let Some(dock) = dock {
            dock.mouse_pane_hit(point).map(|(surface, _)| surface)
        } else {
            window.active
        };
        let owner_surface = if matches!(phase, Mouse::TrackpadScroll(.., ScrollPhase::Ended))
            && let Some(dock) = dock
        {
            dock.scroll
                .ended_surface(key, current_surface, |item| dock.surface(item))
        } else {
            current_surface
        };
        let surfaces = &host.surfaces;
        let scroll = window.trackpad.sample(
            native,
            key,
            phase,
            point,
            owner_surface,
            now,
            motion,
            |surface| {
                surface
                    .and_then(|surface| surfaces.get(&surface))
                    .is_some_and(|(ui, _)| {
                        previous_source.is_some_and(|source| {
                            ui.tree.scroll_session_state(ui.root, source)
                                == Some(ScrollSessionState::RetiredTail)
                        })
                    })
            },
        );
        let non_dock = dock.is_none();
        if let Some(scroll) = scroll {
            if non_dock
                && scroll.sample.phase == ScrollPhase::Started
                && let Some(source) = previous_source
                && let Some(surface) = owner_surface
            {
                let cancel = NativeScroll::cancel(source, scroll.sample.time_ns);
                self.dispatch_surface_with_stamp(
                    event_loop,
                    id,
                    surface,
                    cancel.event().into(),
                    InputStamp::Scroll(cancel),
                );
            }
            self.dispatch_native_sample(
                event_loop,
                id,
                scroll.event().into(),
                InputStamp::Scroll(scroll),
            );
        }
    }

    pub(in crate::session::driver) fn flush_dock_desktop_motion(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
    ) {
        let Some(device) = self
            .session
            .dock
            .as_mut()
            .and_then(|dock| dock.native.moved_device.take())
        else {
            return;
        };
        let id = HostWindowId::PRIMARY;
        let Some(press) = self
            .session
            .drag
            .native
            .primary_press(device)
            .filter(|press| press.window == id)
        else {
            return;
        };
        self.dispatch_native_pointer(
            event_loop,
            id,
            Mouse::Move([0.0, 0.0]).at(PointerId::Mouse, [f32::NAN; 2]),
            device,
            Some(press.id),
        );
    }

    pub(in crate::session::driver) fn finish_native_dock_release(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        press: crate::session::input::NativePress,
    ) -> bool {
        let id = HostWindowId::PRIMARY;
        let contact = (press.id.device, press.id.pointer);
        if press.window != id
            || !self.session.dock.as_ref().is_some_and(|dock| {
                dock.dock_presses.contains(&contact)
                    && dock.physical_presses.get(&contact) == Some(&press.id)
                    && dock.dock.is_dragging()
            })
            || self.session.modal_blocks_window(id)
        {
            return false;
        }
        self.dispatch_native_pointer(
            event_loop,
            id,
            Mouse::Up(press.id.button).at(press.id.pointer, [f32::NAN; 2]),
            press.id.device,
            Some(press.id),
        );
        true
    }
}

#[cfg(test)]
#[test]
fn native_dock_sample_preserves_device_seat_clock_and_pointer_slop() {
    use fret_core::{SeatId, UiTree, input::GestureSlop};
    let mut tree = UiTree::new();
    let device = InputDeviceId(42);
    tree.set_pointer_device_seat(device, SeatId(3));
    let slop = GestureSlop {
        mouse: 2.0,
        touch: 19.0,
    };
    tree.set_gesture_slop(slop);
    for (pointer, tolerance) in [(PointerId::Mouse, 2.0), (PointerId::Touch(7), 19.0)] {
        let now = std::time::Duration::from_millis(125);
        let button = PointerButton::Primary;
        let edge = DockPointerButton {
            device,
            pointer,
            button,
        };
        assert_eq!(
            dock_sample(Some(&tree), (device, pointer), button, now),
            DockPress::new(edge, SeatId(3), now).with_slop(tolerance)
        );
    }
}

#[test]
fn native_splitter_keyboard_owns_only_its_pressed_keys() {
    use crate::session::{
        HostSession, HostedSurface, SurfaceCoordinates, driver::native_shutdown::NoWindows,
    };
    use dockspace::{Axis, DockLayout, DockNode};
    use fret_core::{KeyCode, KeyStroke, NavDirection, NodeKind, NodeStyle, UiTree};
    let surface = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Text("edit".into()),
            NodeStyle::default().with(|s| s.focus_mode = fret_core::FocusMode::All),
        );
        tree.set_text_input(root, Some(Default::default()));
        tree.set_focus(Some(root));
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut session = HostSession::new_with_fonts(
        Default::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    let sibling = SurfaceId(SurfaceId::ROOT.0 + 1);
    assert!(session.add_tab(
        sibling,
        surface(),
        fret_core::behaviors::KeepLifecycle::Keep
    ));
    let split = DockNode::split(
        Axis::Horizontal,
        [SurfaceId::ROOT, sibling].map(|id| (DockNode::pane(ItemId::try_new(id.0).unwrap()), 1.)),
    )
    .unwrap();
    session.set_dockspace(DockLayout::single(split)).unwrap();
    let mut driver = Driver::new(session, ());
    let mapping = SurfaceCoordinates::new([900, 600], 1., 1.).mapping();
    let present = |driver: &mut Driver<()>| {
        let dock = driver.session.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&(), &mut driver.session.text, mapping.logical_size(), 1.)
            .unwrap();
        let x = frame
            .layout()
            .all_splitters()
            .next()
            .unwrap()
            .draw_bounds
            .x();
        dock.present_for_test(frame, mapping).unwrap();
        x
    };
    let key = |driver: &mut Driver<()>, key, shift| {
        let stroke = KeyStroke::logical(
            key,
            Modifiers {
                shift,
                ..Default::default()
            },
        );
        let down = driver.handle_dock_popup_key(
            &NoWindows,
            &InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
        );
        assert_eq!(
            driver.handle_dock_popup_key(&NoWindows, &InputEvent::KeyUp { stroke }),
            down
        );
        down
    };
    let before = present(&mut driver);
    let right = KeyCode::Arrow(NavDirection::Right);
    assert!(!key(&mut driver, right.clone(), false));
    assert!(key(&mut driver, KeyCode::Function(6), false));
    assert!(key(&mut driver, right, true));
    assert!((present(&mut driver) - before - 32.).abs() < 0.01);
    assert!(driver.cancel_dock_pointer(&NoWindows, HostWindowId::PRIMARY));
    assert_eq!(present(&mut driver), before);

    let focused = |driver: &Driver<()>| driver.session.surfaces[&SurfaceId::ROOT].0.tree.focused();
    let editor = focused(&driver).unwrap();
    for exit in [
        KeyCode::Enter,
        KeyCode::Escape,
        KeyCode::Tab,
        KeyCode::Space,
    ] {
        assert!(key(&mut driver, KeyCode::Function(6), true));
        assert_eq!(focused(&driver), None);
        assert!(key(&mut driver, KeyCode::Character("a".into()), false));
        let mut stroke =
            KeyStroke::logical(KeyCode::Arrow(NavDirection::Right), Default::default());
        stroke.physical_key = Some(fret_core::input::PhysicalKey(79));
        let down = |repeat| InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat,
        };
        assert!(driver.handle_dock_popup_key(&NoWindows, &down(false)));
        assert!(key(&mut driver, exit, false));
        assert!(driver.handle_dock_popup_key(&NoWindows, &down(true)));
        stroke.key = KeyCode::Unidentified;
        assert!(driver.handle_dock_popup_key(&NoWindows, &InputEvent::KeyUp { stroke }));
        assert_eq!(focused(&driver), Some(editor));
        present(&mut driver);
    }
    assert!(key(&mut driver, KeyCode::Function(6), false));
    driver.session.dock.as_mut().unwrap().dock.cancel_resize();
    assert!(!key(&mut driver, KeyCode::Character("q".into()), false));
    assert_eq!(focused(&driver), Some(editor));
    // A failed begin still owns its release, and blur retires held edges.
    driver
        .session
        .dock
        .as_mut()
        .unwrap()
        .dock
        .policy_mut()
        .allow_resizing = false;
    assert!(key(&mut driver, KeyCode::Function(6), false));
    driver
        .session
        .dock
        .as_mut()
        .unwrap()
        .dock
        .policy_mut()
        .allow_resizing = true;
    let stroke = KeyStroke::logical(KeyCode::Function(6), Default::default());
    assert!(driver.handle_dock_popup_key(
        &NoWindows,
        &InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false
        }
    ));
    driver.focus_changed(&NoWindows, HostWindowId::PRIMARY, false);
    assert!(!driver.handle_dock_popup_key(&NoWindows, &InputEvent::KeyUp { stroke }));
    assert_eq!(focused(&driver), Some(editor));
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation};
    for kind in [LayerKind::Menu, LayerKind::Modal] {
        let ui = driver.session.surface_mut(SurfaceId::ROOT).unwrap();
        let panel = ui.tree.spawn(NodeKind::Box, Default::default());
        ui.tree
            .open_presentation(OpenPresentation::surface(ui.root, Layer::new(panel, kind)))
            .unwrap();
        assert!(!key(&mut driver, KeyCode::Function(6), false));
        assert!(
            driver
                .session
                .surface_mut(SurfaceId::ROOT)
                .unwrap()
                .tree
                .close_layer(panel)
        );
    }
    let ui = driver.session.surface_mut(SurfaceId::ROOT).unwrap();
    ui.tree.set_focus(Some(editor));
    let _ = ui.tree.dispatch(
        ui.root,
        InputEvent::ImePreedit {
            text: "ni".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    assert!(ui.tree.active_ime_editors().next().is_some());
    assert!(!key(&mut driver, KeyCode::Function(6), false));
}
