use winit::window::WindowId;

use crate::HostWindowId;
use crate::SurfaceId;
use crate::session::HostSession;
use crate::session::HostedSurface;
use crate::session::docking::DockContainer;
use crate::session::window::NativeWindow;
use fret_data::frame::SurfaceFrameInput;

pub(super) fn target_window(
    session: &HostSession,
    id: HostWindowId,
    target: Option<SurfaceId>,
) -> Option<(SurfaceId, WindowId)> {
    session
        .windows
        .get(&id)
        .and_then(|window| Some((target.or(window.active)?, window.window.id())))
}

pub(in crate::session::driver::input) fn dispatch_frame_input(
    window: &NativeWindow,
    dock: Option<&DockContainer>,
    surface: SurfaceId,
    ui: &HostedSurface,
) -> Option<SurfaceFrameInput> {
    if let Some(dock) = dock {
        dock.placement(surface)
            .or(window
                .pane_placement
                .filter(|_| window.active == Some(surface)))
            .map(|pane| window.pane_input(pane, ui, 0.0, window.input_mapping()))
    } else {
        Some(window.frame_input(ui, 0.0))
    }
}
