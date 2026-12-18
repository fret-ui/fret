use winit::event_loop::ActiveEventLoop;

use super::super::{Driver, InputStamp};
use crate::SurfaceId;
use crate::session::HostApp;
use crate::session::docking::DOCK_SURFACE;
use crate::session::docking::DockContact;
use dockspace::{DesktopDragInput, LogicalPoint};
use fret_core::{InputEvent, PointerButton};
use fret_dockspace::{DockPointerButton, DockPress};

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
    mapping: fret_render::SurfaceMapping,
) -> Option<LogicalPoint> {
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
