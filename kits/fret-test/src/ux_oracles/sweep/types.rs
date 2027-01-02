use std::collections::BTreeMap;

use fret_core::{NodeId, WakeDemand, WakeReason, semantics::SemanticsRole};
use fret_data::store::EvaluationFaultCounts;
use fret_render::Rect;

use super::super::{
    DEFAULT_FRACTIONAL_DPI_SCALES, DEFAULT_MIN_OVERLAY_OPACITY, DEFAULT_TEMPORAL_SAMPLES_MS,
    flush_clip::FlushClipViolation, single_focus::SingleFocusReport,
    spurious_scroll::SpuriousScrollViolation, temporal::OpacitySample,
};

/// Configuration for [`super::InteractiveStorySweep`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct StorySweepConfig {
    /// Deterministic PRNG seed controlling tie-breaking and control traversal order.
    pub seed: u64,
    /// Maximum number of top-level interactive control steps executed in one sweep.
    pub max_steps: usize,
    /// Explicit high-contrast mode override (combined with surface environment & node theme).
    pub high_contrast: bool,
    /// Intermediate timestamps sampled whenever an interactive step opens a floating overlay.
    pub temporal_samples_ms: Vec<u64>,
    /// Minimum required opacity on opened floating overlay panels.
    pub min_overlay_opacity: f32,
    /// Minimum intersection width & height (logical px) before controls count as overlapping.
    pub overlap_tolerance_px: f32,
    /// Minimum overlap area (px^2) before controls count as severely overlapping.
    pub min_overlap_area_px2: f32,
    /// Minimum fraction of the smaller control's visible area overlapped before reporting a defect.
    pub min_overlap_ratio: f32,
    /// Whether to enforce `WakeDemand::Parked` after settling once PRIMARY focus is cleared.
    pub check_parked_wake: bool,
    /// Specific wake reasons explicitly expected to remain active on intentionally continuous demos
    /// (e.g., `WakeReason::Animation` for a pulsing Skeleton/Spinner). Residual `WakeReason::Caret`
    /// is never silently exempted.
    pub allowed_continuous_wakes: Vec<WakeReason>,
    /// Whether to run post-interaction WCAG text contrast checks (`>= 4.5:1` normal / `>= 7.0:1` HC).
    pub check_text_contrast: bool,
    /// Whether to run [`super::super::ZeroSpuriousScrollOracle`] on adaptive `scroll_view` containers.
    pub check_spurious_scroll: bool,
    /// Whether to run [`super::super::ZeroFlushClipOracle`] on non-scrolling `scroll_view` containers.
    pub check_flush_clip: bool,
    /// Display scale factors probed on initial mount and newly opened overlays by
    /// [`super::super::ZeroSpuriousScrollOracle`] and [`super::super::ZeroFlushClipOracle`].
    pub scroll_clip_scales: Vec<f32>,
    /// Frame limit used when settling between steps (at 60 Hz).
    pub max_settle_frames: usize,
}

impl Default for StorySweepConfig {
    fn default() -> Self {
        Self {
            seed: 0x5EED_9401,
            max_steps: 24,
            high_contrast: false,
            temporal_samples_ms: DEFAULT_TEMPORAL_SAMPLES_MS.to_vec(),
            min_overlay_opacity: DEFAULT_MIN_OVERLAY_OPACITY,
            overlap_tolerance_px: 1.5,
            min_overlap_area_px2: 16.0,
            min_overlap_ratio: 0.15,
            check_parked_wake: true,
            allowed_continuous_wakes: Vec::new(),
            check_text_contrast: true,
            check_spurious_scroll: true,
            check_flush_clip: true,
            scroll_clip_scales: DEFAULT_FRACTIONAL_DPI_SCALES.to_vec(),
            max_settle_frames: 180,
        }
    }
}

/// Interactive control discovery and execution coverage recorded during a sweep.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoryControlInventory {
    pub(super) discovered: Vec<String>,
    pub(super) attempted: Vec<String>,
    pub(super) succeeded: Vec<String>,
    pub(super) unreachable: Vec<String>,
    pub(super) by_role: BTreeMap<String, usize>,
}

impl StoryControlInventory {
    /// Unique identities of enabled interactive controls discovered across the sweep.
    pub fn discovered(&self) -> &[String] {
        &self.discovered
    }

    /// Controls selected and attempted during the sweep.
    pub fn attempted(&self) -> &[String] {
        &self.attempted
    }

    /// Controls whose input actually hit and dispatched cleanly.
    pub fn succeeded(&self) -> &[String] {
        &self.succeeded
    }

    /// Discovered controls that were never hittable/reachable during the sweep.
    pub fn unreachable(&self) -> &[String] {
        &self.unreachable
    }

    /// Count of succeeded interactive controls grouped by semantic role name.
    pub fn by_role(&self) -> &BTreeMap<String, usize> {
        &self.by_role
    }

    /// Counts unique enabled controls found during the sweep.
    pub fn discovered_total(&self) -> usize {
        self.discovered.len()
    }

    /// Counts controls whose input reached the intended target successfully.
    pub fn succeeded_count(&self) -> usize {
        self.succeeded.len()
    }
}

/// One post-interaction WCAG text contrast failure observed during a sweep.
#[derive(Debug, Clone, PartialEq)]
pub struct TextContrastViolation {
    pub(super) node: NodeId,
    pub(super) key: Option<String>,
    pub(super) text: String,
    pub(super) ratio: Option<f32>,
    pub(super) min_ratio: f32,
    pub(super) bounds: Option<Rect>,
}

impl TextContrastViolation {
    /// Returns the node containing low-contrast text.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Returns the authored key of the text node.
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// Returns the text associated with the contrast finding.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the measured contrast ratio when it could be resolved.
    pub fn ratio(&self) -> Option<f32> {
        self.ratio
    }

    /// Returns the required minimum WCAG contrast ratio.
    pub fn min_ratio(&self) -> f32 {
        self.min_ratio
    }

    /// Returns the text bounds when available.
    pub fn bounds(&self) -> Option<Rect> {
        self.bounds
    }
}

/// Specific UX invariant violation observed during an [`super::InteractiveStorySweep`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SweepDefectKind {
    /// Expression evaluation reported faults during the sweep.
    EvaluationFault {
        /// Fault totals grouped by evaluation category.
        counts: EvaluationFaultCounts,
    },
    /// A controller panicked while processing an interaction.
    ControllerPanic {
        /// Captured panic description.
        message: String,
    },
    /// Advancing a frame failed.
    PumpError {
        /// Failure returned by the frame pump.
        message: String,
    },
    /// The UI failed to reach a settled state.
    SettleFailure {
        /// Reason the settling check failed.
        message: String,
    },
    /// Focus ownership or indicator count violated the active policy.
    DualFocus {
        /// Focus owners and visible ring evidence.
        report: SingleFocusReport,
    },
    /// An opaque overlay became translucent during presentation.
    TranslucentOverlayEnter {
        /// Panel sampled during its entrance.
        overlay: NodeId,
        /// Root of the overlay’s presentation layer.
        layer_root: NodeId,
        /// Authored key of the sampled panel.
        key: Option<String>,
        /// Accessible label of the sampled panel.
        label: Option<String>,
        /// Minimum opacity used by the entrance check.
        min_opacity: f32,
        /// Opacity observations over the entrance timeline.
        samples: Vec<OpacitySample>,
    },
    /// An overlay violated its expected presentation lifecycle.
    OverlayLifecycleViolation {
        /// Affected panel node.
        overlay: NodeId,
        /// Root of the affected overlay layer.
        layer_root: NodeId,
        /// Authored key of the affected panel.
        key: Option<String>,
        /// Accessible label of the affected panel.
        label: Option<String>,
        /// Lifecycle phase under observation.
        phase: String,
        /// Condition that failed during this phase.
        reason: String,
    },
    /// Two sibling controls occupy overlapping space.
    SiblingControlOverlap {
        /// Authored key of the first control.
        first_key: Option<String>,
        /// Accessible label of the first control.
        first_label: Option<String>,
        /// Semantic role of the first control.
        first_role: SemanticsRole,
        /// Logical rectangle of the first control.
        first_bounds: Rect,
        /// Authored key of the second control.
        second_key: Option<String>,
        /// Accessible label of the second control.
        second_label: Option<String>,
        /// Semantic role of the second control.
        second_role: SemanticsRole,
        /// Logical rectangle of the second control.
        second_bounds: Rect,
        /// Intersection of the two control rectangles.
        overlap: Rect,
    },
    /// Text failed the configured contrast threshold.
    LowTextContrast {
        /// Measured text and contrast evidence.
        violation: TextContrastViolation,
    },
    /// An uncapped container allowed unintended scrolling.
    SpuriousScroll {
        /// Scroll metrics and affected container.
        violation: SpuriousScrollViolation,
    },
    /// Scrolling geometry clipped a flush child edge.
    FlushClip {
        /// Bounds and physical pixel deficit at the clipped edge.
        violation: FlushClipViolation,
    },
    /// The surface still requested work at the observation boundary.
    UnparkedWake {
        /// Outstanding scheduling demand.
        wake: WakeDemand,
        /// Human-readable descriptions of outstanding work.
        reasons: Vec<String>,
        /// Typed sources of wake activity.
        wake_reasons: Vec<WakeReason>,
    },
}

/// One recorded defect with the exact step and trigger context that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct SweepDefect {
    pub(super) step_index: usize,
    pub(super) step_description: String,
    pub(super) trigger_identity: String,
    pub(super) kind: SweepDefectKind,
}

impl SweepDefect {
    /// Returns the sweep step that exposed this defect.
    pub fn step_index(&self) -> usize {
        self.step_index
    }

    /// Describes the operation that exposed this defect.
    pub fn step_description(&self) -> &str {
        &self.step_description
    }

    /// Returns the identity of the triggering control.
    pub fn trigger_identity(&self) -> &str {
        &self.trigger_identity
    }

    /// Borrows the classified failure and supporting observations.
    pub fn kind(&self) -> &SweepDefectKind {
        &self.kind
    }
}

/// Complete report produced by [`super::InteractiveStorySweep::sweep`].
#[derive(Debug, Clone, PartialEq)]
pub struct StorySweepReport {
    pub(super) steps_executed: usize,
    pub(super) controls_exercised: Vec<String>,
    pub(super) inventory: StoryControlInventory,
    pub(super) overlays_sampled: usize,
    pub(super) defects: Vec<SweepDefect>,
    pub(super) final_wake: WakeDemand,
    pub(super) observed_wake_reasons: Vec<WakeReason>,
}

impl StorySweepReport {
    /// Counts operations performed during the sweep.
    pub fn steps_executed(&self) -> usize {
        self.steps_executed
    }

    /// Lists control identities exercised by the sweep.
    pub fn controls_exercised(&self) -> &[String] {
        &self.controls_exercised
    }

    /// Borrows discovery, reachability and successful dispatch counts.
    pub fn inventory(&self) -> &StoryControlInventory {
        &self.inventory
    }

    /// Counts overlays sampled during interactions.
    pub fn overlays_sampled(&self) -> usize {
        self.overlays_sampled
    }

    /// Returns all defects detected by the sweep.
    pub fn defects(&self) -> &[SweepDefect] {
        &self.defects
    }

    /// Returns scheduling demand at the final observation.
    pub fn final_wake(&self) -> WakeDemand {
        self.final_wake
    }

    /// Returns wake reasons encountered during the sweep.
    pub fn observed_wake_reasons(&self) -> &[WakeReason] {
        &self.observed_wake_reasons
    }

    /// Whether the sweep completed without recording defects.
    pub fn is_clean(&self) -> bool {
        self.defects.is_empty()
    }
}
