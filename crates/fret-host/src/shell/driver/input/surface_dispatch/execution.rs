use std::time::Instant;

use fret_core::{InputEvent, InputOrigin, InputResponse};

use crate::session::HostedSurface;
use crate::session::input::dispatch_surface_input_at;

pub(super) fn dispatch_surface_input(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    scroll: Option<crate::session::input::NativeScroll>,
    pointer: (
        Option<fret_core::input::InputDeviceId>,
        Option<crate::session::input::PhysicalPress>,
    ),
    now: Instant,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    dispatch_surface_input_at(ui, event, origin, scroll, pointer, now, clipboard)
}
