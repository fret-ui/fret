use fret_core::{InputEvent, InputOrigin, InputResponse};

use crate::session::HostedSurface;
use crate::session::input::dispatch_surface_input as core_dispatch_surface_input;

pub(super) fn dispatch_surface_input(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    scroll: Option<crate::session::input::NativeScroll>,
    pointer: (
        Option<fret_core::input::InputDeviceId>,
        Option<crate::session::input::PhysicalPress>,
    ),
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    core_dispatch_surface_input(ui, event, origin, scroll, pointer, clipboard)
}
