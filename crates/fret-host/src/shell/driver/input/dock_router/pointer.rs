#![warn(missing_docs)]

use std::time::Instant;

use winit::event_loop::ActiveEventLoop;

use super::super::{Driver, InputStamp};
use crate::session::docking::{DOCK_SURFACE, DockContact, DockContainer};
use crate::session::{
    HostApp, HostSession, HostedSurface, PointerClearance, window::pane_frame_input,
};
use crate::{HostCommand, HostError, HostWindowId, SurfaceId, TitlebarHitZone, TitlebarState};
use dockspace::{DesktopDragInput, LogicalPoint};
use fret_core::{
    EventKind, FocusMode, InputDeviceId, InputEvent, InputOrigin, InputResponse, NodeKind,
    PointerButton, PointerId, input::PointerPhase,
};
use fret_dockspace::{DockPointerButton, DockPress};

pub(in crate::session::driver::input) enum TitlebarRoute {
    Pass,
    Claimed(Option<HostCommand>),
}

fn blocks_titlebar(ui: &HostedSurface) -> bool {
    ui.tree.pointer_captures().next().is_some()
        || ui.tree.layers().top_overlay(ui.root).is_some()
        || ui.tree.has_interactive_modal(ui.root)
        || ui.tree.drag_session().is_some()
}

// A regular core down on *any* hit, including a plain Box, captures the
// pointer and reports consumed. Ask the retained hit path before starting
// that sequence, leaving the original down intact for every interactive hit.
fn interactive_hit(ui: &HostedSurface, local: [f32; 2]) -> bool {
    let tree = &ui.tree;
    let mut hit = tree.hit_test(ui.root, local);
    while let Some(node) = hit {
        if ui.controls.control(node).is_some()
            || tree.focus_mode(node) != FocusMode::None
            || tree.text_edit(node).is_some()
            || tree.is_text_selectable(node)
            || matches!(
                tree.kind(node),
                Some(NodeKind::Viewport {
                    interactive: true,
                    ..
                })
            )
            || [
                EventKind::Click,
                EventKind::DoubleClick,
                EventKind::PointerDown,
                EventKind::PointerUp,
                EventKind::PointerMove,
                EventKind::PointerEnter,
                EventKind::PointerLeave,
                EventKind::DragStart,
                EventKind::ContextMenu,
            ]
            .iter()
            .any(|event| tree.has_node_event(node, event))
        {
            return true;
        }
        if node == ui.root {
            break;
        }
        hit = tree.parent(node);
    }
    false
}

impl HostSession {
    pub(in crate::session::driver::input) fn titlebar_route(
        &mut self,
        app: &mut impl HostApp,
        state: &mut TitlebarState,
        event: &InputEvent,
        device: InputDeviceId,
        now: Instant,
    ) -> Result<TitlebarRoute, HostError> {
        use TitlebarRoute::{Claimed, Pass};
        let mut candidate = *state;
        let (point, down) = match *event {
            InputEvent::PointerDown { id, button, point } => {
                state.reset();
                if id != PointerId::Mouse || button != PointerButton::Primary {
                    return Ok(Pass);
                }
                (point, true)
            }
            InputEvent::PointerMove {
                id: PointerId::Mouse,
                point,
                ..
            } => (point, false),
            InputEvent::PointerLeave {
                id: PointerId::Mouse,
            } => {
                state.clear_cursor();
                return Ok(Pass);
            }
            InputEvent::WindowFocus(false) => {
                state.reset();
                return Ok(Pass);
            }
            _ => return Ok(Pass),
        };
        state.clear_cursor();
        let window = state.window;
        let dock = self
            .dock
            .as_deref()
            .filter(|_| window == HostWindowId::PRIMARY);
        let native = self.windows.get(&window);
        let popout = native.and_then(|w| {
            w.popout_titlebar
                .as_ref()
                .map(|bar| (bar, w.coordinates.dpi()))
        });
        let policy = dock
            .and_then(DockContainer::titlebar_policy)
            .or_else(|| popout.map(|(bar, _)| (bar.policy(), 0)));
        if !state.enabled && policy.is_none() {
            return Ok(Pass);
        }
        let frame = dock.and_then(|dock| dock.presented.as_ref());
        // Only the content hit uses canvas coordinates. The OS border is measured
        // in client pixels divided by monitor DPI, independent of zoom and bars.
        let client_point = if let Some(native) = native {
            let dpi = native.coordinates.dpi() as f32;
            state.size = native.client_size();
            self.drag
                .native
                .cursor(window, device)
                .position
                .map_or_else(
                    || native.input_mapping().physical_point(point),
                    |p| [p.x as f32, p.y as f32],
                )
                .map(|v| v / dpi)
        } else if let Some(frame) = frame {
            let mapping = frame.mapping;
            let (w, h) = mapping.render_surface().logical_size();
            state.size = [w, h].map(|v| v * mapping.scale() / mapping.dpi());
            mapping.physical_point(point).map(|v| v / mapping.dpi())
        } else {
            point
        };
        let border = policy
            .map(|p| p.0)
            .unwrap_or_default()
            .resize_border_width();
        if popout.is_some_and(|(bar, _)| bar.excludes(client_point)) {
            return Ok(Pass);
        }
        let zone = popout.map(|(bar, dpi)| state.popout_hit_zone(bar, dpi, client_point));
        let maximize = zone == Some(TitlebarHitZone::MaximizeButton);
        let resize = state.resize_hit(client_point, border).filter(|_| !maximize);
        let gesture = policy.filter(|(config, _)| {
            down && (zone == Some(TitlebarHitZone::Caption)
                || maximize
                || (config.drag_empty_top_chrome() || config.double_click_maximize())
                    && frame
                        .and_then(|f| f.surface.bars[0])
                        .is_some_and(|pane| pane.clip.contains(point[0], point[1])))
        });
        if resize.is_none() && gesture.is_none() {
            return Ok(Pass);
        }
        if self.pointer_lock.held_in(window)
            || !self.drag.is_empty()
            || native.is_some_and(|w| w.popup.is_some() || w.occluded || w.retiring)
            || self.windows.iter().any(|(&id, w)| {
                !w.retiring
                    && w.popup.is_some()
                    && self.popup_ancestors(id).any(|owner| owner == window)
            })
            || dock.is_some_and(|dock| {
                !self.overlay_menus.is_empty()
                    || !dock.captures.is_empty()
                    || !dock.dock_presses.is_empty()
                    || dock.middle_press.is_some()
                    || dock.has_active_manipulation()
                    || dock.chrome.open_popup_node().is_some()
                    || dock
                        .overlay_hit_allowed(
                            &self.surfaces,
                            (device, PointerId::Mouse),
                            point,
                            |_| true,
                        )
                        .is_some()
                    || frame.is_some_and(|f| {
                        f.surface.popup().is_some()
                            || f.surface.all_panes().any(|pane| {
                                dock.is_primary_item(pane.item)
                                    && self
                                        .surface(dock.surface(pane.item))
                                        .is_some_and(blocks_titlebar)
                            })
                    })
            })
            || native
                .and_then(|w| w.active)
                .and_then(|id| self.surface(id))
                .is_some_and(blocks_titlebar)
        {
            state.clear_cursor();
            return Ok(Pass);
        }
        // Use the same presented hit for hover and press. A dock handle or tab
        // owns its entire hit area, including the part flush with a window edge.
        let hit = if let (Some(dock), Some(frame)) = (dock, frame) {
            let pos = LogicalPoint::new(point[0].into(), point[1].into()).ok();
            match pos.and_then(|pos| frame.surface.hit_test(pos)) {
                Some(fret_dockspace::SurfaceHit::Pane {
                    placement, local, ..
                }) => Some((
                    dock.surface(placement.item),
                    local,
                    Some((placement, frame.mapping)),
                )),
                Some(_) => return Ok(Pass),
                None => None,
            }
        } else {
            native
                .filter(|w| w.input_mapping().contains_logical_point(point))
                .and_then(|w| w.active)
                .map(|surface| (surface, point, None))
        };
        if let Some((surface, local, pane)) = hit {
            let phase = if down {
                PointerPhase::Down(PointerButton::Primary)
            } else {
                PointerPhase::Move([0.; 2])
            };
            let event = phase.at(PointerId::Mouse, local);
            let (ui, _) = self
                .surfaces
                .get_mut(&surface)
                .ok_or(HostError::MissingSurface(surface))?;
            // Pending edits and inspector picks must run through normal admission.
            #[cfg(feature = "devtools")]
            if ui.inspector.is_open() {
                return Ok(Pass);
            }
            if ui.store.has_pending_publication(&ui.tree) || !ui.delivered_edits.is_empty() {
                return Ok(Pass);
            }
            let input = match (pane, native) {
                (Some((pane, mapping)), Some(w)) => w.pane_input(pane, ui, 0., mapping),
                (Some((pane, mapping)), None) => pane_frame_input(pane, ui, 0., mapping),
                (None, Some(w)) => w.frame_input(ui, 0.),
                (None, None) => return Ok(Pass),
            };
            ui.prepare_input_layout(surface, &event, input, &mut self.text, app)?;
            if down {
                ui.pane.input();
            }
            if blocks_titlebar(ui)
                || interactive_hit(ui, local)
                || ui.tree.ime_owns_input(ui.root, &event)
            {
                return Ok(Pass);
            }
            if app.pointer_clearance(surface, ui, local) == PointerClearance::Blocked
                || down
                    && (app.intercept_input_for_device(surface, ui, device, &event)
                        || blocks_titlebar(ui)
                        || interactive_hit(ui, local))
            {
                return Ok(if down { Claimed(None) } else { Pass });
            }
        }
        if let Some(direction) = resize {
            state.show_resize_cursor(direction);
            return Ok(if down {
                Claimed(Some(HostCommand::DragResizeWindow { window, direction }))
            } else {
                Pass
            });
        }
        let Some(policy) = gesture else {
            return Ok(Pass);
        };
        if maximize {
            return Ok(state
                .maximize_button()
                .map_or(Pass, |command| Claimed(Some(command))));
        }
        candidate.size = state.size;
        candidate.clear_cursor();
        let press = if popout.is_some() {
            client_point
        } else {
            point
        };
        let command = candidate.empty_press(device, press, now, policy);
        *state = candidate;
        Ok(Claimed(command))
    }

    /// Dispatch a headless mouse sample to window borders or the presented top bar.
    /// Keep one state per window and inject a monotonic instant for each sample.
    /// Pass unrestricted canvas coordinates from SurfaceMapping::logical_point,
    /// including positions in the letterbox bars. Reset the state on native moves
    /// and modal transitions that occur between input samples.
    /// Returns the surface response and any native command for the caller to apply.
    /// Other panes and overlays remain the caller's responsibility.
    pub fn dispatch_titlebar_input(
        &mut self,
        app: &mut impl HostApp,
        state: &mut TitlebarState,
        event: &InputEvent,
        now: Instant,
    ) -> Result<(InputResponse, Option<HostCommand>), HostError> {
        // Headless callers can deliver a keyboard dismissal without any mouse
        // samples during the modal lifetime. Native modal transitions also reset
        // all affected windows in modal_input_lock.
        if state.awaiting_second_press()
            && state.window == HostWindowId::PRIMARY
            && self.dock_modal_pane().is_some()
        {
            state.reset();
        }
        let device = InputDeviceId::DEFAULT;
        if matches!(
            event,
            InputEvent::PointerUp {
                id: PointerId::Mouse,
                button: PointerButton::Primary,
                ..
            }
        ) && state.take_release(device)
        {
            return Ok((InputResponse::default().with(|r| r.consumed = true), None));
        }
        if let TitlebarRoute::Claimed(command) =
            self.titlebar_route(app, state, event, device, now)?
        {
            state.claim_press(device);
            return Ok((
                InputResponse::default().with(|r| r.consumed = true),
                command,
            ));
        }
        let pass = (InputResponse::default(), None);
        let Some(dock) = self
            .dock
            .as_deref()
            .filter(|_| state.window == HostWindowId::PRIMARY)
        else {
            return Ok(pass);
        };
        let Some(frame) = &dock.presented else {
            return Ok(pass);
        };
        let Some(top) = frame.surface.bars[0] else {
            return Ok(pass);
        };
        let surface = dock.surface(top.item);
        let (phase, point) = match *event {
            InputEvent::PointerDown { button, point, .. } => (PointerPhase::Down(button), point),
            InputEvent::PointerUp { button, point, .. } => (PointerPhase::Up(button), point),
            InputEvent::PointerMove { delta, point, .. } => (PointerPhase::Move(delta), point),
            _ => return Ok(pass),
        };
        if event.pointer_id() != Some(PointerId::Mouse)
            || self.dock_modal_pane().is_some_and(|owner| owner != surface)
            || dock
                .overlay_hit_allowed(&self.surfaces, (device, PointerId::Mouse), point, |_| true)
                .is_some()
            || frame.surface.popup().is_some()
            || !self.overlay_menus.is_empty()
        {
            return Ok(pass);
        }
        let (ui, _) = self
            .surfaces
            .get_mut(&surface)
            .ok_or(HostError::MissingSurface(surface))?;
        if !top.clip.contains(point[0], point[1])
            && ui.tree.pointer_capture(PointerId::Mouse).is_none()
        {
            return Ok(pass);
        }
        let local = top.captured_point(point);
        let event = phase.at(PointerId::Mouse, local);
        let input = pane_frame_input(top, ui, 0., frame.mapping);
        ui.prepare_input_layout(surface, &event, input, &mut self.text, app)?;
        ui.pane.input();
        if app.pointer_clearance(surface, ui, local) != PointerClearance::Unobstructed
            || app.intercept_input_for_device(surface, ui, device, &event)
        {
            return Ok((InputResponse::default().with(|r| r.consumed = true), None));
        }
        let response = crate::session::input::dispatch_surface_input_at(
            ui,
            &event,
            InputOrigin::Real,
            None,
            (Some(device), None),
            now,
            |_| None,
        );
        Ok((response, None))
    }
}

impl<A: HostApp> Driver<A> {
    pub(in crate::session::driver::input) fn dock_pointer(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        event: &mut InputEvent,
        stamp: InputStamp,
    ) -> Option<(SurfaceId, InputEvent)> {
        self.dock_pointer_impl(event_loop, event, stamp)
    }
}

pub(in crate::session::driver::input) fn dock_pointer_position(
    phase: fret_core::input::PointerPhase,
    point: [f32; 2],
    desktop: Option<&DesktopDragInput>,
) -> Option<LogicalPoint> {
    let local = LogicalPoint::new(f64::from(point[0]), f64::from(point[1])).ok();
    let from_desktop = || {
        let desktop = desktop?;
        let viewport = desktop.viewport(DOCK_SURFACE)?;
        viewport.desktop_to_local(desktop.cursor).ok()
    };
    match phase {
        fret_core::input::PointerPhase::Up(PointerButton::Primary) => from_desktop().or(local),
        fret_core::input::PointerPhase::Move(_) => local.or_else(from_desktop),
        _ => local,
    }
}

pub(super) fn dock_sample(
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
