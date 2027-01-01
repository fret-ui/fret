//! One bounded operation stream for deterministic properties, corpus replay, and libFuzzer.

mod collections;
mod controls;
mod fixture;
mod form_range;
mod game_seat;
mod gesture_nest;
mod hover_toast;
mod menu;
mod number;
mod ops;
mod overlay;
mod palette;
mod runner;
mod tree_drag;
mod virtual_a11y;

use crate::FretTester;
use fixture::{key, node};

pub use ops::{UiOp, decode_ops};
pub use runner::run_ops;

macro_rules! observations {
    ($(#[doc = $description:literal] $field:ident: $ty:ty,)+) => {
        /// Transitions that occurred and passed their oracle checks during a replay.
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
        pub struct Observations {
            $(pub(crate) $field: $ty,)+
        }

        impl Observations {
            /// Starts with no observed transitions.
            pub fn new() -> Self {
                Self::default()
            }

            $(
                #[doc = $description]
                pub fn $field(&self) -> $ty {
                    self.$field
                }
            )+
        }
    };
}

observations! {
    /// Frames that passed the replay invariants.
    checked_frames: usize,
    /// List mutations that preserved the visible scroll anchor.
    preserved_list_anchors: usize,
    /// Whether a pinned list row remained mounted offscreen.
    offscreen_list_pin: bool,
    /// Focus requests issued for unmounted tree rows.
    pending_offscreen_focus: usize,
    /// Pending offscreen requests cancelled before completion.
    cancelled_offscreen_focus: usize,
    /// Offscreen requests that revealed and focused the target row.
    revealed_offscreen_focus: usize,
    /// Whether a row editor entered IME composition.
    ime_preedit: bool,
    /// Whether row reuse was exercised during composition.
    ime_row_reuse: bool,
    /// Whether a preedit cancellation was observed.
    ime_cancelled: bool,
    /// Whether a composing editor committed text.
    ime_committed: bool,
    /// Whether a numeric draft entered the receipt wait phase.
    awaiting_receipt: bool,
    /// Acknowledgments received while the draft was settling.
    immediate_receipts: usize,
    /// Acknowledgments received after entering the wait phase.
    delayed_receipts: usize,
    /// Numeric submissions explicitly rejected by the host.
    rejected_receipts: usize,
    /// Whether a stale reply arrived while an edit was active.
    stale_receipt_during_edit: bool,
    /// Patch attempts rejected without publishing changes.
    rejected_patches: usize,
    /// Whether a patch was rejected during active composition.
    rejected_patch_with_preedit: bool,
    /// Overlay anchors retired by deletion.
    overlay_anchor_retirements: usize,
    /// Anchor width changes checked against a matched overlay.
    overlay_anchor_width_resizes: usize,
    /// Clip operations exercised on active anchors.
    clipped_anchors: usize,
    /// Detach operations exercised on active anchors.
    detached_anchors: usize,
    /// Whether repeated node removal was exercised.
    removal_storm: bool,
    /// Gesture contention sequences checked.
    gesture_storms: usize,
    /// Gestures with a resolved winning recognizer.
    gesture_winners: usize,
    /// Editor sessions started during replay.
    edit_begins: usize,
    /// Editor sessions completed with a commit.
    edit_commits: usize,
    /// Editor sessions terminated by cancellation.
    edit_cancels: usize,
    /// Editing occupants retired from their slots.
    retired_edit_occupants: usize,
    /// Multi-seat input stress sequences checked.
    seat_storms: usize,
    /// Seat disconnections exercised during replay.
    seat_disconnects: usize,
    /// Drag sequences interrupted by reload and Escape.
    drag_reload_escapes: usize,
    /// Virtual list filter and restoration cycles.
    virtual_filter_cycles: usize,
    /// Environment preference changes exercised.
    preference_toggles: usize,
    /// Preference changes while an overlay was active.
    preference_toggles_with_overlay: usize,
    /// External numeric replacements tested during preedit.
    ime_external_replaces: usize,
    /// Accessibility actions dispatched to the numeric control.
    accesskit_actions: usize,
    /// Caption changes processed by the fixture.
    caption_updates: usize,
    /// PIN entry submissions checked.
    pin_submissions: usize,
    /// Tab selection changes verified.
    tab_selections: usize,
    /// Holds that reached activation.
    hold_completions: usize,
    /// Holds interrupted before activation.
    hold_cancellations: usize,
    /// Virtual items revealed through accessibility actions.
    virtual_accesskit_reveals: usize,
    /// Palette reveals waiting for a target to mount.
    palette_pending_reveals: usize,
    /// Palette result rerankings triggered by query changes.
    palette_query_reranks: usize,
    /// Pending palette reveals reconciled against current results.
    palette_reconciled_reveals: usize,
    /// Enter presses prevented from executing an unresolved result.
    palette_blocked_enters: usize,
    /// Palette commands successfully dispatched.
    palette_executions: usize,
    /// Tree drags invalidated by changes to their targets.
    tree_drag_invalidations: usize,
    /// Recycled row slots encountered during tree drags.
    tree_drag_slot_reuses: usize,
    /// Stale pointer samples exercised during tree drags.
    tree_drag_stale_samples: usize,
    /// Tree drags tested with competing input seats.
    tree_drag_concurrent_seats: usize,
    /// Tree row drops completed during replay.
    tree_drag_drops: usize,
    /// Wheel events exercised in the submenu pointer corridor.
    menu_corridor_wheels: usize,
    /// Menu branches switched by hover.
    menu_hover_switches: usize,
    /// Context menu reopenings verified.
    menu_context_reopens: usize,
    /// Reloads exercised against an active menu.
    menu_reloads: usize,
    /// Hover surfaces reopened within the warm interval.
    hover_warm_reopens: usize,
    /// Input seats retired during hover interaction.
    hover_seat_retirements: usize,
    /// Toast dismissals completed by swiping.
    toast_swipe_dismissals: usize,
    /// Recycled toast slots observed during replay.
    toast_slot_reuses: usize,
    /// Paused toast timers resumed.
    toast_timer_resumes: usize,
    /// Nested gestures awarded to the carousel.
    gesture_nest_carousel_wins: usize,
    /// Nested gestures awarded to the drawer.
    gesture_nest_drawer_wins: usize,
    /// Nested gestures awarded to the scroll container.
    gesture_nest_scroll_wins: usize,
    /// Nested gesture sequences cancelled.
    gesture_nest_cancels: usize,
    /// Validation responses processed by the form.
    form_validation_receipts: usize,
    /// Form submissions acknowledged by the host.
    form_submit_acks: usize,
    /// Form submissions rejected by the host.
    form_submit_rejections: usize,
    /// Pending submissions retired during replay.
    form_submit_retirements: usize,
    /// Range adjustments completed with a commit.
    range_commits: usize,
    /// Range adjustments rolled back by cancellation.
    range_cancels: usize,
    /// Game input seats retired during interaction.
    game_seat_retirements: usize,
    /// Inventory slot transfers completed.
    game_slot_transfers: usize,
    /// Radial menu selections verified.
    game_radial_selections: usize,
    /// Bindings accepted by the game input capture control.
    game_capture_bindings: usize,
}
