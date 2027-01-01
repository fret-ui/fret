use std::time::Instant;

use fret_core::input::{InputDeviceId, ScrollPhase, ScrollSessionState};
use fret_core::{InputEvent, InputOrigin, InputResponse};

use super::super::InputStamp;
use crate::session::HostedSurface;

pub(super) fn reconcile_accessibility(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    stamp: InputStamp,
    response: &InputResponse,
    now: Instant,
    active: bool,
) {
    if !active {
        return;
    }
    if let Some(mut scroll) = stamp.scroll(event) {
        if matches!(
            ui.tree
                .scroll_session_state(ui.root, scroll.sample.source()),
            Some(ScrollSessionState::RetiredTail)
        ) && !matches!(scroll.sample.phase(), ScrollPhase::Ended)
        {
            scroll.state = Some(ScrollSessionState::RetiredTail);
        }
        if response.consumed
            || matches!(
                scroll.sample.phase(),
                ScrollPhase::Ended | ScrollPhase::Cancelled
            )
        {
            ui.accessibility_scroll.observe(scroll, now);
        }
    } else if origin == InputOrigin::Real
        && let InputEvent::PointerDown { id: pointer, .. }
        | InputEvent::PointerMove { id: pointer, .. } = event
    {
        ui.observe_accessibility_pointer(
            stamp.device().unwrap_or(InputDeviceId::DEFAULT),
            *pointer,
        );
    }
}
