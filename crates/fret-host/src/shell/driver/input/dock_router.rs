//! Route dock chrome, pane capture, and scroll streams using presented geometry.

use std::time::Instant;

use dockspace::DragModifiers;
use fret_core::input::{
    InputDeviceId, PointerPhase as Mouse, ScrollPhase, ScrollSample, ScrollSessionState,
};
use fret_core::{
    CursorIcon, InputEvent, InputResponse, InputSample, Modifiers, PointerButton, PointerId,
};
use fret_dockspace::{
    DockInputOutcome, PaneCapture, PointerClearance, PointerRoute, SurfaceHit,
    dockspace_chrome::TabStripHit,
};
use winit::event_loop::{ActiveEventLoop, DeviceEvents};

use super::{Driver, InputStamp};
use crate::session::docking::{DockContact, DockContainer};
use crate::session::input::{NativeScroll, PhysicalPress, ScrollMotion};
use crate::session::window::live_window;
use crate::session::{HostApp, Surfaces};
use crate::{HostWindowId, SurfaceId};

mod keyboard;
mod keyboard_dispatch;
mod overlay;
mod pointer;
mod pointer_dispatch;
mod scroll;
mod scroll_dispatch;

pub(super) use pointer::TitlebarRoute;
pub(super) use pointer::dock_pointer_position;
use pointer::dock_sample;
pub(in crate::session) use scroll::DockGestures;
pub(in crate::session) use scroll::DockScroll;
pub(super) use scroll::ScrollReceiver;
pub(in crate::session::driver) use scroll::{DockGestureKind, DockGestureStream, DockScrollStream};

impl DockContainer {
    pub(in crate::session::driver) fn overlay_hit_allowed(
        &self,
        surfaces: &Surfaces,
        contact: DockContact,
        point: [f32; 2],
        overlay_allowed: impl FnOnce(SurfaceId) -> bool,
    ) -> Option<PaneCapture> {
        let frame = self.presented.as_ref()?;
        let placement = frame.surface.overlay?;
        let overlay_surface = frame.surface.overlay_surface()?;
        if !overlay_allowed(overlay_surface) {
            return None;
        }
        let (ui, _) = surfaces.get(&overlay_surface)?;
        let local = placement.captured_point(point);
        let captured = self
            .captures
            .get(&contact)
            .is_some_and(|capture| capture.pane.placement().item() == placement.item());
        let scrolling = self.scroll.sequences.get(&contact).is_some_and(|stream| {
            stream.await_until_ns.is_none()
                && matches!(stream.receiver, ScrollReceiver::Pane(pane) if pane.placement().item() == placement.item())
        });
        (captured
            || scrolling
            || frame.mapping.contains_logical_point(point)
                && overlay::claims_pointer(&ui.tree, ui.root, contact, local))
        .then_some(PaneCapture::new(placement, local))
    }

    pub(in crate::session::driver) fn primary_surface_hit(
        &self,
        surfaces: &Surfaces,
        contact: DockContact,
        point: [f32; 2],
        overlay_allowed: impl FnOnce(SurfaceId) -> bool,
    ) -> Option<(SurfaceId, [f32; 2])> {
        self.overlay_hit_allowed(surfaces, contact, point, overlay_allowed)
            .map(|hit| (self.surface(hit.placement().item()), hit.local()))
            .or_else(|| self.mouse_pane_hit(point))
    }

    pub(super) fn scroll_pane_hit(
        &self,
        surfaces: &Surfaces,
        device: InputDeviceId,
        point: [f32; 2],
    ) -> Option<(SurfaceId, [f32; 2])> {
        let overlay_excluded = self.presented.as_ref().is_some_and(|frame| {
            let overlay = frame.surface.overlay_surface();
            let overlay_has_modal = overlay.is_some_and(|surface| {
                surfaces
                    .get(&surface)
                    .is_some_and(|(ui, _)| ui.tree.has_interactive_modal(ui.root))
            });
            !overlay_has_modal
                && frame.surface.all_panes().any(|pane| {
                    let surface = self.surface(pane.item());
                    Some(surface) != overlay
                        && self.is_primary_item(pane.item())
                        && surfaces
                            .get(&surface)
                            .is_some_and(|(ui, _)| ui.tree.has_interactive_modal(ui.root))
                })
        });
        self.primary_surface_hit(surfaces, (device, PointerId::Mouse), point, |_| {
            !overlay_excluded
        })
    }
}

#[cfg(test)]
use dockspace::ItemId;
#[cfg(test)]
use fret_dockspace::{DockPointerButton, DockPress};

#[cfg(test)]
#[path = "scroll_source_tests.rs"]
mod scroll_source_tests;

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
        let clear_mouse = only.is_none() || only.is_some_and(|(_, p)| p == PointerId::Mouse);
        let hover_changed = clear_mouse && dock.titles.clear_hover();
        if clear_mouse {
            dock.titles.cancel_buttons();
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
        }
        if cancelled || hover_changed {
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
        if let Some((group, action)) = outcome.header_action {
            self.activate_dock_header(group, action);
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
                .map(|capture| capture.placement().item())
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
            .map(|capture| capture.placement().item())
            .or(hovered)
            .map(|item| dock.surface(item));
        let dock_press = dock.dock_presses.remove(&contact);
        if button.is_none() {
            dock.forget_middle_press(contact);
        }
        if dock_press && dock.input.cancel_pointer(&mut dock.dock, owner) {
            if source == PointerId::Mouse {
                dock.titles.cancel_buttons();
            }
            if self.session.drag.is_empty() && !dock.has_active_manipulation() {
                event_loop.listen_device_events(DeviceEvents::WhenFocused);
            }
            self.request_dock_redraw();
        }
        target
    }

    pub(super) fn dispatch_dock_sample(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        sample: &mut InputSample,
        stamp: InputStamp,
    ) -> InputResponse {
        let scroll = stamp.scroll(sample.event());
        let Some((surface, event)) = self.dock_pointer(event_loop, sample.event_mut(), stamp)
        else {
            return InputResponse::default();
        };
        let stamp = scroll.map_or(stamp, |scroll| InputStamp::Scroll(scroll.routed(&event)));
        let response = self.dispatch_surface_with_stamp(
            event_loop,
            HostWindowId::PRIMARY,
            surface,
            event.with_origin(sample.origin()),
            stamp,
        );
        let _ = self.reconcile_overlay_menus(event_loop);
        self.settle_overlay_modal_focus(event_loop);
        response
    }

    pub(super) fn finish_dock_touch(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        pointer: PointerId,
    ) {
        self.finish_dock_touch_at(event_loop, id, surface, pointer, Instant::now());
    }

    pub(in crate::session) fn finish_dock_touch_at(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        surface: SurfaceId,
        pointer: PointerId,
        now: Instant,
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
            self.dispatch_to_at(
                event_loop,
                id,
                Some(surface),
                InputEvent::WindowFocus(false).into(),
                InputStamp::Unstamped,
                now,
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
            .filter(|(_, capture)| capture.pane.placement().item() == item)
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
            && ui.tree.occupant_id(target.node()) == Some(target)
        {
            let _ = ui.tree.set_focus_in(ui.root, target.node());
        }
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
        self.run_dock_effects(event_loop, Vec::new());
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
    let slop = GestureSlop::default().with(|options| {
        options.mouse = 2.0;
        options.touch = 19.0;
    });
    tree.set_gesture_slop(slop);
    for (pointer, tolerance) in [(PointerId::Mouse, 2.0), (PointerId::Touch(7), 19.0)] {
        let now = std::time::Duration::from_millis(125);
        let button = PointerButton::Primary;
        let edge = DockPointerButton::new(device, pointer, button);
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

#[test]
fn splitter_focus_releases_on_modified_shortcuts_and_overflow_popup_traps_typing() {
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
    let send = |driver: &mut Driver<()>, stroke: KeyStroke| {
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
    let editor = driver.session.surfaces[&SurfaceId::ROOT]
        .0
        .tree
        .focused()
        .unwrap();

    // Enter splitter focus, move it, then press Ctrl+S: movement commits, focus returns to
    // the editor, and Ctrl+S is NOT swallowed (returns false so the app receives it).
    assert!(send(
        &mut driver,
        KeyStroke::logical(KeyCode::Function(6), Modifiers::default())
    ));
    assert!(send(
        &mut driver,
        KeyStroke::logical(
            KeyCode::Arrow(NavDirection::Right),
            Modifiers {
                shift: true,
                ..Default::default()
            }
        )
    ));
    assert!(!send(
        &mut driver,
        KeyStroke::logical(
            KeyCode::Character("s".into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            }
        )
    ));
    assert!(
        driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .input
            .focused_splitter()
            .is_none()
    );
    assert_eq!(
        driver.session.surfaces[&SurfaceId::ROOT].0.tree.focused(),
        Some(editor)
    );
    assert!((present(&mut driver) - before - 32.).abs() < 0.01);

    // Overflow popup opened before its next presented frame: non-shortcut typing/Backspace
    // must be consumed (never leak behind it), and Escape MUST still dismiss it.
    let dock = driver.session.dock.as_mut().unwrap();
    let tabs_node = dock
        .dock
        .item_location(ItemId::try_new(SurfaceId::ROOT.0).unwrap())
        .unwrap()
        .node;
    dock.chrome.open_popup(
        tabs_node,
        dockspace::LogicalRect::new(0., 0., 20., 20.).unwrap(),
    );
    assert!(dock.chrome.has_open_popup());
    assert!(send(
        &mut driver,
        KeyStroke::logical(KeyCode::Character("x".into()), Modifiers::default())
    ));
    assert!(send(
        &mut driver,
        KeyStroke::logical(KeyCode::Backspace, Modifiers::default())
    ));
    assert!(
        driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .chrome
            .has_open_popup()
    );
    assert!(send(
        &mut driver,
        KeyStroke::logical(KeyCode::Escape, Modifiers::default())
    ));
    assert!(
        !driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .chrome
            .has_open_popup()
    );

    // Modified shortcuts while overflow popup is open dismiss the popup and reach the app.
    driver.session.dock.as_mut().unwrap().chrome.open_popup(
        tabs_node,
        dockspace::LogicalRect::new(0., 0., 20., 20.).unwrap(),
    );
    assert!(!send(
        &mut driver,
        KeyStroke::logical(
            KeyCode::Character("w".into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            }
        )
    ));
    assert!(
        !driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .chrome
            .has_open_popup()
    );
}

#[test]
fn modal_pane_under_overlay_bypasses_non_modal_overlay_for_pointer_and_scroll() {
    use crate::session::{HostSession, HostedSurface, SurfaceCoordinates, WindowChromeSlots};
    use dockspace::{DockLayout, DockNode};
    use fret_core::layout::{LayoutPass, Length, ViewportMetrics};
    use fret_core::{NodeKind, NodeStyle, PointerFilter, UiTree, behaviors::KeepLifecycle};

    const DOC: SurfaceId = SurfaceId::ROOT;
    const OVERLAY: SurfaceId = SurfaceId(2);

    let make_doc = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
            }),
        );
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let make_overlay = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
                s.pointer_filter = PointerFilter::IgnoreSelf;
            }),
        );
        let _panel = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(120.);
                    s.height = Length::Px(120.);
                }),
            )
            .unwrap();
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };

    let mut host = HostSession::new_with_fonts(
        Default::default(),
        make_doc(),
        crate::FontPolicy::BundledOnly,
    );
    assert!(host.add_tab(OVERLAY, make_overlay(), KeepLifecycle::Keep));
    host.set_dockspace(DockLayout::single(DockNode::pane(
        ItemId::try_new(DOC.0).unwrap(),
    )))
    .unwrap();
    host.set_window_chrome_slots(WindowChromeSlots::default().with_overlay(OVERLAY))
        .unwrap();

    let mapping = SurfaceCoordinates::new([320, 200], 1., 1.).mapping();
    let dock = host.dock.as_mut().unwrap();
    let frame = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
        .unwrap();
    dock.present_for_test(frame, mapping).unwrap();
    for id in [DOC, OVERLAY] {
        let ui = host.surface_mut(id).unwrap();
        ui.tree
            .layout(LayoutPass::new(ViewportMetrics::new([320., 200.])));
    }

    let contact = (InputDeviceId::DEFAULT, PointerId::Mouse);
    let over_panel = [40., 60.];
    let over_transparent = [240., 140.];
    let dock = host.dock.as_ref().unwrap();

    assert_eq!(host.audit_overlay_passthrough(), None);
    // Without a modal excluding the overlay, hits over the opaque panel go to OVERLAY
    // and hits over the transparent overlay root pass through to DOC.
    assert_eq!(
        dock.primary_surface_hit(&host.surfaces, contact, over_panel, |_| true)
            .map(|(surface, _)| surface),
        Some(OVERLAY)
    );
    assert_eq!(
        dock.primary_surface_hit(&host.surfaces, contact, over_transparent, |_| true)
            .map(|(surface, _)| surface),
        Some(DOC)
    );

    // When a dock pane modal excludes the overlay, hits over the opaque overlay panel
    // skip OVERLAY completely and reach DOC underneath.
    assert!(
        dock.overlay_hit_allowed(&host.surfaces, contact, over_panel, |_| false)
            .is_none()
    );
    assert_eq!(
        dock.primary_surface_hit(&host.surfaces, contact, over_panel, |_| false)
            .map(|(surface, _)| surface),
        Some(DOC)
    );

    let ui = host.surface_mut(OVERLAY).unwrap();
    ui.tree
        .node_mut(ui.root)
        .unwrap()
        .edit_style(|style| style.pointer_filter = PointerFilter::Pass)
        .unwrap();
    ui.tree
        .layout(LayoutPass::new(ViewportMetrics::new([320., 200.])));
    assert_eq!(host.audit_overlay_passthrough(), Some(OVERLAY));
    assert_eq!(
        host.dock
            .as_ref()
            .unwrap()
            .primary_surface_hit(&host.surfaces, contact, over_transparent, |_| true)
            .map(|(surface, _)| surface),
        Some(OVERLAY)
    );
}

#[cfg(test)]
mod composition_tests;
