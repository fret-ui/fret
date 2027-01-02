//! Universal UX craft oracles for temporal mid-frame fidelity, global focus uniqueness,
//! post-interaction WCAG text contrast, and deterministic interactive story sweeps (Plan 94 Part 1).

#[cfg(feature = "allocations")]
mod allocations;
mod flush_clip;
mod helpers;
mod single_focus;
mod spurious_scroll;
mod sweep;
mod temporal;

#[cfg(feature = "allocations")]
pub use allocations::{
    measure_warmed_interaction_allocations, measure_warmed_paint_allocations,
    measure_warmed_pump_allocations,
};
pub use flush_clip::{FlushClipReport, FlushClipViolation, ZeroFlushClipOracle};
pub use helpers::{effective_node_opacity, effective_visible_rect};
pub use single_focus::{
    FocusRingHit, FocusRingKind, SeatFocusSnapshot, SingleFocusOracle, SingleFocusReport,
};
pub use spurious_scroll::{
    ScrollOracleAxis, SpuriousScrollReport, SpuriousScrollViolation, ZeroSpuriousScrollOracle,
};
pub use sweep::{
    InteractiveStorySweep, StoryControlInventory, StorySweepConfig, StorySweepReport, SweepDefect,
    SweepDefectKind, TextContrastViolation,
};
pub use temporal::{
    AppearanceColorSample, AppearanceSnapReport, OpacitySample, OpaqueOverlayReport,
    TemporalCraftOracle, assert_atomic_appearance_snap,
    assert_atomic_appearance_snap_against_reference, assert_opaque_overlay_enter,
};

/// Default non-settled timestamps (milliseconds since action) sampled by [`TemporalCraftOracle`].
pub const DEFAULT_TEMPORAL_SAMPLES_MS: &[u64] = &[0, 16, 40, 120];

/// Default minimum panel opacity required across every enter frame to prevent ghost bleed.
pub const DEFAULT_MIN_OVERLAY_OPACITY: f32 = 0.99;

/// Default maximum allowed per-channel color delta for atomic appearance snaps.
pub const DEFAULT_MAX_SNAP_CHANNEL_DELTA: f32 = 0.0;

/// Default display scale factors probed by [`ZeroSpuriousScrollOracle`] and [`ZeroFlushClipOracle`].
pub const DEFAULT_FRACTIONAL_DPI_SCALES: &[f32] = &[1.0, 1.25, 1.5];
