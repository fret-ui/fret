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

/// Transitions that actually occurred and passed their oracle checks during a replay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Observations {
    /// Frames that passed the replay invariants.
    pub checked_frames: usize,
    /// List mutations that preserved the visible scroll anchor.
    pub preserved_list_anchors: usize,
    /// Whether a pinned list row remained mounted offscreen.
    pub offscreen_list_pin: bool,
    /// Focus requests issued for unmounted tree rows.
    pub pending_offscreen_focus: usize,
    /// Pending offscreen requests cancelled before completion.
    pub cancelled_offscreen_focus: usize,
    /// Offscreen requests that revealed and focused the target row.
    pub revealed_offscreen_focus: usize,
    /// Whether a row editor entered IME composition.
    pub ime_preedit: bool,
    /// Whether row reuse was exercised during composition.
    pub ime_row_reuse: bool,
    /// Whether a preedit cancellation was observed.
    pub ime_cancelled: bool,
    /// Whether a composing editor committed text.
    pub ime_committed: bool,
    /// Whether a numeric draft entered the receipt wait phase.
    pub awaiting_receipt: bool,
    /// Acknowledgments received while the draft was settling.
    pub immediate_receipts: usize,
    /// Acknowledgments received after entering the wait phase.
    pub delayed_receipts: usize,
    /// Numeric submissions explicitly rejected by the host.
    pub rejected_receipts: usize,
    /// Whether a stale reply arrived while an edit was active.
    pub stale_receipt_during_edit: bool,
    /// Patch attempts rejected without publishing changes.
    pub rejected_patches: usize,
    /// Whether a patch was rejected during active composition.
    pub rejected_patch_with_preedit: bool,
    /// Overlay anchors retired by deletion.
    pub overlay_anchor_retirements: usize,
    /// Anchor width changes checked against a matched overlay.
    pub overlay_anchor_width_resizes: usize,
    /// Clip operations exercised on active anchors.
    pub clipped_anchors: usize,
    /// Detach operations exercised on active anchors.
    pub detached_anchors: usize,
    /// Whether repeated node removal was exercised.
    pub removal_storm: bool,
    /// Gesture contention sequences checked.
    pub gesture_storms: usize,
    /// Gestures with a resolved winning recognizer.
    pub gesture_winners: usize,
    /// Editor sessions started during replay.
    pub edit_begins: usize,
    /// Editor sessions completed with a commit.
    pub edit_commits: usize,
    /// Editor sessions terminated by cancellation.
    pub edit_cancels: usize,
    /// Editing occupants retired from their slots.
    pub retired_edit_occupants: usize,
    /// Multi-seat input stress sequences checked.
    pub seat_storms: usize,
    /// Seat disconnections exercised during replay.
    pub seat_disconnects: usize,
    /// Drag sequences interrupted by reload and Escape.
    pub drag_reload_escapes: usize,
    /// Virtual list filter and restoration cycles.
    pub virtual_filter_cycles: usize,
    /// Environment preference changes exercised.
    pub preference_toggles: usize,
    /// Preference changes while an overlay was active.
    pub preference_toggles_with_overlay: usize,
    /// External numeric replacements tested during preedit.
    pub ime_external_replaces: usize,
    /// Accessibility actions dispatched to the numeric control.
    pub accesskit_actions: usize,
    /// Caption changes processed by the fixture.
    pub caption_updates: usize,
    /// PIN entry submissions checked.
    pub pin_submissions: usize,
    /// Tab selection changes verified.
    pub tab_selections: usize,
    /// Holds that reached activation.
    pub hold_completions: usize,
    /// Holds interrupted before activation.
    pub hold_cancellations: usize,
    /// Virtual items revealed through accessibility actions.
    pub virtual_accesskit_reveals: usize,
    /// Palette reveals waiting for a target to mount.
    pub palette_pending_reveals: usize,
    /// Palette result rerankings triggered by query changes.
    pub palette_query_reranks: usize,
    /// Pending palette reveals reconciled against current results.
    pub palette_reconciled_reveals: usize,
    /// Enter presses prevented from executing an unresolved result.
    pub palette_blocked_enters: usize,
    /// Palette commands successfully dispatched.
    pub palette_executions: usize,
    /// Tree drags invalidated by changes to their targets.
    pub tree_drag_invalidations: usize,
    /// Recycled row slots encountered during tree drags.
    pub tree_drag_slot_reuses: usize,
    /// Stale pointer samples exercised during tree drags.
    pub tree_drag_stale_samples: usize,
    /// Tree drags tested with competing input seats.
    pub tree_drag_concurrent_seats: usize,
    /// Tree row drops completed during replay.
    pub tree_drag_drops: usize,
    /// Wheel events exercised in the submenu pointer corridor.
    pub menu_corridor_wheels: usize,
    /// Menu branches switched by hover.
    pub menu_hover_switches: usize,
    /// Context menu reopenings verified.
    pub menu_context_reopens: usize,
    /// Reloads exercised against an active menu.
    pub menu_reloads: usize,
    /// Hover surfaces reopened within the warm interval.
    pub hover_warm_reopens: usize,
    /// Input seats retired during hover interaction.
    pub hover_seat_retirements: usize,
    /// Toast dismissals completed by swiping.
    pub toast_swipe_dismissals: usize,
    /// Recycled toast slots observed during replay.
    pub toast_slot_reuses: usize,
    /// Paused toast timers resumed.
    pub toast_timer_resumes: usize,
    /// Nested gestures awarded to the carousel.
    pub gesture_nest_carousel_wins: usize,
    /// Nested gestures awarded to the drawer.
    pub gesture_nest_drawer_wins: usize,
    /// Nested gestures awarded to the scroll container.
    pub gesture_nest_scroll_wins: usize,
    /// Nested gesture sequences cancelled.
    pub gesture_nest_cancels: usize,
    /// Validation responses processed by the form.
    pub form_validation_receipts: usize,
    /// Form submissions acknowledged by the host.
    pub form_submit_acks: usize,
    /// Form submissions rejected by the host.
    pub form_submit_rejections: usize,
    /// Pending submissions retired during replay.
    pub form_submit_retirements: usize,
    /// Range adjustments completed with a commit.
    pub range_commits: usize,
    /// Range adjustments rolled back by cancellation.
    pub range_cancels: usize,
    /// Game input seats retired during interaction.
    pub game_seat_retirements: usize,
    /// Inventory slot transfers completed.
    pub game_slot_transfers: usize,
    /// Radial menu selections verified.
    pub game_radial_selections: usize,
    /// Bindings accepted by the game input capture control.
    pub game_capture_bindings: usize,
}
