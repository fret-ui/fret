//! Pure hostless interactive runtime oracles (`FRT-RT-009` through `FRT-RT-012`).
//!
//! All checks inspect settled `UiTree`, `BaseRuntime`, `PaintCache`, `DrawList`, and
//! caller-captured observations with zero wall-clock, filesystem, or GPU dependencies.

mod focus;
mod forms;
mod geometry;
mod modals;
mod numeric;
mod paint_bands;
mod preferences;
mod scroll;
#[cfg(test)]
mod tests;

use fret_core::{NodeId, SeatId};

pub use focus::{
    inspect_drawlist_focus, inspect_high_contrast_disabled, inspect_text_scale_overlay_focus,
};
pub use forms::{
    FormResetFrame, FormResetReplay, ValidationCue, ValidationFrame, inspect_form_initial_reset,
    inspect_validation_persistence,
};
pub(super) use geometry::{is_ancestor_of, surface_scroll_viewport};
pub use modals::{
    ModalExitProbe, OverlayOutsidePressReplay, SeatModalProbe, inspect_dual_seat_modal_geometry,
    inspect_dual_seat_modals, inspect_overlay_outside_press, inspect_stale_modal_backdrop,
};
pub use numeric::{
    MixedChannelScrubObservation, ProportionalLockObservation, inspect_mixed_channel_scrub,
    inspect_mixed_channel_step, inspect_proportional_lock,
};
pub use preferences::{
    InteractiveOverlayReplay, PreferenceKind, PreferenceSnapshot,
    inspect_interactive_preference_replay, overlay_focus_restored,
};
pub use scroll::{
    find_overlay_vertical_scroller, inspect_long_overlay_scrollability,
    inspect_overlay_tail_reachability,
};

/// A surface or node and the seat whose interaction the oracle inspects.
#[derive(Debug, Clone, Copy)]
pub struct SeatTarget {
    pub(super) node: NodeId,
    pub(super) seat: SeatId,
}

impl From<NodeId> for SeatTarget {
    fn from(node: NodeId) -> Self {
        (node, SeatId::PRIMARY).into()
    }
}

impl From<(NodeId, SeatId)> for SeatTarget {
    fn from((node, seat): (NodeId, SeatId)) -> Self {
        Self { node, seat }
    }
}
