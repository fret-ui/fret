//! Read-only QA for settled headless surfaces. Callers supply their own frame clock and assets.

mod annotate;
pub mod baseline;
mod contrast;
mod descenders;
mod geometry;
mod interactive;
mod layout;
mod renderer;
mod table;
mod text_scale;
mod truncation;
mod visual;
mod wake;

pub use annotate::{OverlayMark, append_overlay, overlay_marks};
pub use contrast::{TextContrastInput, TextContrastPaint, inspect_text_contrast};
pub use descenders::{DescenderCheck, inspect_glyph_descenders};
pub use geometry::{inspect_bounded_carrier_center_drift, inspect_geometry};
pub use interactive::{
    FormResetFrame, FormResetReplay, InteractiveOverlayReplay, MixedChannelScrubObservation,
    ModalExitProbe, OverlayOutsidePressReplay, PreferenceKind, PreferenceSnapshot,
    ProportionalLockObservation, SeatModalProbe, ValidationCue, ValidationFrame,
    find_overlay_vertical_scroller, inspect_drawlist_focus, inspect_dual_seat_modal_geometry,
    inspect_dual_seat_modals, inspect_form_initial_reset, inspect_high_contrast_disabled,
    inspect_interactive_preference_replay, inspect_long_overlay_scrollability,
    inspect_mixed_channel_scrub, inspect_mixed_channel_step, inspect_overlay_outside_press,
    inspect_overlay_tail_reachability, inspect_proportional_lock, inspect_stale_modal_backdrop,
    inspect_text_scale_overlay_focus, inspect_validation_persistence, overlay_focus_restored,
};
pub use layout::{
    LayoutInput, LayoutInspection, LayoutIssue, LayoutIssueKind, LayoutNode, LayoutPolicy,
    LayoutPosition, LayoutSource, inspect_layout, inspect_layout_in_viewport,
    inspect_layout_with_file_uris,
};
pub use renderer::{RestingQuads, inspect_resting_quads, inspect_zero_ink, warmed_upload_finding};
pub use table::inspect_static_table_column_alignment;
pub use text_scale::{
    TextScaleSample, inspect_text_scale, inspect_text_scale_glyph_coverage,
    inspect_text_scale_overlay_tail_glyphs,
};
pub use visual::{FocusBaseline, inspect_focus, inspect_resting_border};
pub use wake::{
    NumberFieldRepeatSample, WakeAttribution, WakeObservation, inspect_idle,
    inspect_number_field_hold_repeat, inspect_number_field_repeat_stopped, inspect_wake_pair,
    wake_finding,
};

use fret_core::{NodeId, UiTree, semantics::SemanticsFlags};
use fret_render::Rect;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use self::baseline::{AuditBaseline, AuditBaselineMatch, AuditDate};
use crate::{Applicability, RelatedSpan};

/// Serialization revision of the audit report.
pub const SCHEMA_VERSION: u32 = 1;
/// Rule identifying distinct sibling labels that truncate to the same text.
pub const SIBLING_TRUNCATION_COLLISION_RULE: &str = "layout.sibling_truncation_collision";

/// Outcome of a single check or aggregate audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OracleVerdict {
    /// The inspected requirements were satisfied.
    Pass,
    /// A checked requirement was violated.
    Fail,
    /// Evidence is insufficient or requires manual assessment.
    NeedsReview,
}

/// Reporting priority of an audit finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OracleSeverity {
    /// Enforced failure requiring correction.
    Error,
    /// Issue requiring attention or review.
    Warning,
    /// Informational measurement or success.
    Info,
}

/// How a finding affects the aggregate verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OracleStatus {
    /// Record the measurement and escalate failures to review.
    Measured,
    /// Allow a failed check to fail the whole report.
    Enforced,
}

/// Reason a fixture cannot fully exercise a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageLimit {
    /// Fixed pixel font sizes prevent the requested scaling probe.
    NonScalablePxFonts,
    /// Motion was still active at the observation boundary.
    UnsettledMotion,
    /// Backdrop paint could not be resolved for contrast measurement.
    UnknownPaintBackdrop,
    /// The requested surface was unavailable for sampling.
    SurfaceUnavailable,
    /// Host data or capabilities required by the scenario are missing.
    HostFixtureIncomplete,
}

/// Environment and input sequence needed to reproduce a finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OracleRepro {
    viewport: [u32; 2],
    theme: String,
    #[serde(default = "one")]
    text_scale: f32,
    #[serde(default)]
    warmup_frames: u32,
    #[serde(default)]
    sampled_frames: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    steps: Vec<String>,
}

impl OracleRepro {
    /// Replaces the instructions while retaining the fixture and frame counts.
    pub fn with_steps(mut self, steps: Vec<String>) -> Self {
        self.steps = steps;
        self
    }

    /// Appends a reproduction step after the fixture instructions.
    pub fn push_step(&mut self, step: String) {
        self.steps.push(step);
    }

    /// Records the environment, frame counts and steps for reproducing a finding.
    pub fn new(
        viewport: [u32; 2],
        theme: String,
        text_scale: f32,
        warmup_frames: u32,
        sampled_frames: u32,
        steps: Vec<String>,
    ) -> Self {
        Self {
            viewport,
            theme,
            text_scale,
            warmup_frames,
            sampled_frames,
            steps,
        }
    }

    /// Viewport width and height used for the run.
    pub fn viewport(&self) -> [u32; 2] {
        self.viewport
    }

    /// Selected theme identifier.
    pub fn theme(&self) -> &str {
        &self.theme
    }

    /// Multiplier applied to the root text size.
    pub fn text_scale(&self) -> f32 {
        self.text_scale
    }

    /// Frames presented before measurements began.
    pub fn warmup_frames(&self) -> u32 {
        self.warmup_frames
    }

    /// Number of frames used to collect evidence.
    pub fn sampled_frames(&self) -> u32 {
        self.sampled_frames
    }

    /// Ordered reproduction instructions.
    pub fn steps(&self) -> &[String] {
        &self.steps
    }
}

fn one() -> f32 {
    1.0
}

/// Rule-specific observations retained in an audit finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Measurements {
    /// Measured node geometry relative to clipping bounds.
    Geometry {
        /// Observed node rectangle when available.
        bounds: Option<Rect>,
        /// Effective clipping rectangle when known.
        clip: Option<Rect>,
    },
    /// Shaped text compared with its available space.
    Text {
        /// Width and height available for text in logical units.
        available: [f32; 2],
        /// Width and height required by the shaped text.
        measured: [f32; 2],
        /// Actual line count followed by the configured maximum.
        lines: Option<[usize; 2]>,
        /// Evidence of distinct labels becoming indistinguishable.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        truncation_collision: Option<SiblingTruncationCollision>,
    },
    /// Corner fit of a nested box inside a rounded parent.
    ConcentricRadius {
        /// Outer corner radius in logical units.
        outer: f32,
        /// Inner corner radius in logical units.
        inner: f32,
        /// Distance between the nested edges in logical units.
        inset: f32,
        /// Zero-based corner index clockwise from the top left.
        corner: usize,
    },
    /// Visible evidence of keyboard focus.
    Focus {
        /// Node painting the indicator, if resolved.
        indicator_node_id: Option<NodeId>,
        /// Visible portion of the focus indicator.
        visible_bounds: Option<Rect>,
        /// Contrast ratio of the indicator when measurable.
        contrast: Option<f32>,
    },
    /// Measured contrast against the configured bounds.
    Contrast {
        /// Observed luminance ratio when the backdrop is known.
        ratio: Option<f32>,
        /// Minimum accepted ratio.
        min: f32,
        /// Optional upper limit for this contrast rule.
        max: Option<f32>,
    },
    /// Paint and scheduling evidence across interaction phases.
    Wake {
        /// Optional sample taken during active interaction.
        #[serde(skip_serializing_if = "Option::is_none")]
        active: Option<WakeObservation>,
        /// Sample taken at the idle checkpoint.
        idle: WakeObservation,
    },
    /// Coverage of relative and fixed font sizing.
    TextScale {
        /// Requested multiplier of the root font size.
        factor: f32,
        /// Number of scalable text samples.
        scalable: usize,
        /// Number of fixed-size text samples.
        fixed: usize,
    },
    /// Paired evidence from normal and doubled text fixtures.
    TextScalePair {
        /// Matched baseline and enlarged sizes in physical pixels per em.
        physical_ppem: Vec<[f32; 2]>,
        /// Number of scalable baseline sizes expected to match.
        expected_sizes: usize,
        /// Intersection introduced by enlarged text, if detected.
        new_overlap: Option<Rect>,
        /// Layout failures observed in the scale comparison.
        layout_failures: usize,
    },
    /// Glyph visibility compared with clipping geometry.
    GlyphCoverage {
        /// Number of glyphs checked for visible ink.
        sampled_glyphs: usize,
        /// Number of sampled glyphs whose ink was clipped.
        clipped_glyphs: usize,
        /// Clipped glyph count at the original scale when compared.
        baseline_clipped_glyphs: Option<usize>,
    },
    /// Raster evidence of ink cut off below the text baseline.
    QuadFastPath {
        /// Measured ink rectangle for the glyph.
        eligible_quads: usize,
        /// Painted clip of the text node itself.
        total_quads: usize,
        /// Vertical position of the glyph baseline.
        ratio: f64,
        /// Eligibility of resting quads for the simple fragment shader.
        min: f64,
    },
    /// Quads eligible for the simple shader.
    GlyphDescender {
        /// All resting quads in the sample.
        ink: Rect,
        /// Eligible fraction of the sampled quads.
        own_clip: Rect,
        /// Target minimum eligible fraction.
        baseline: f32,
    },
    /// Transfers observed on a repeated warmed frame.
    RendererUpload {
        /// Bytes uploaded for instances and clips.
        instance_bytes: u64,
        /// Bytes uploaded to texture atlases.
        atlas_bytes: u64,
    },
    /// Visible paint compared with nonempty layout.
    PaintCoverage {
        /// Nodes occupying nonempty layout space.
        laid_out_nodes: usize,
        /// Visible primitives emitted for the surface.
        emitted_primitives: usize,
        /// Nodes suppressed by paint visibility.
        paint_hidden_nodes: usize,
    },
    /// Evidence from a group of logical checks.
    Constraints {
        /// Names of the conditions relevant to this check.
        guards: Vec<String>,
    },
}

fn constraint_finding(rule: &str, guards: Vec<String>, pass: &str, fail: &str) -> OracleFinding {
    let (verdict, message) = if guards.is_empty() {
        (OracleVerdict::Pass, pass)
    } else {
        (OracleVerdict::Fail, fail)
    };
    OracleFinding::new(
        rule,
        verdict,
        OracleStatus::Enforced,
        message,
        Measurements::Constraints { guards },
    )
}

/// One audit outcome with measurements and optional reproduction context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OracleFinding {
    rule_id: String,
    verdict: OracleVerdict,
    severity: OracleSeverity,
    status: OracleStatus,
    message: String,
    node_key: Option<String>,
    node_id: Option<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    visual_bounds: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overflow_px: Option<[f32; 4]>,
    related_spans: Vec<RelatedSpan>,
    applicability: Applicability,
    measurements: Measurements,
    #[serde(skip_serializing_if = "Option::is_none")]
    repro: Option<OracleRepro>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage_limit: Option<CoverageLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline: Option<BaselineEvidence>,
}

/// Sibling labels that share a displayed spelling after truncation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SiblingTruncationCollision {
    /// Indistinguishable text displayed to the user.
    pub visible: String,
    /// Distinct labels before truncation.
    pub originals: Vec<String>,
}

impl SiblingTruncationCollision {
    /// Pairs the shared visible spelling with its original labels.
    pub fn new(visible: impl Into<String>, originals: Vec<String>) -> Self {
        Self {
            visible: visible.into(),
            originals,
        }
    }
}

/// Audit waiver metadata preserved for reporting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineEvidence {
    owner: String,
    rationale: String,
    expires: String,
    expired: bool,
}

impl BaselineEvidence {
    /// Party responsible for the waiver.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Reason the waiver was granted.
    pub fn rationale(&self) -> &str {
        &self.rationale
    }

    /// Expiration date in calendar notation.
    pub fn expires(&self) -> &str {
        &self.expires
    }

    /// Whether the waiver was already expired on the audit date.
    pub fn expired(&self) -> bool {
        self.expired
    }
}

impl OracleFinding {
    /// Reclassifies a finding under a host policy while preserving the measured evidence.
    pub fn with_outcome(
        mut self,
        verdict: OracleVerdict,
        status: OracleStatus,
        severity: OracleSeverity,
        message: impl Into<String>,
    ) -> Self {
        self.verdict = verdict;
        self.status = status;
        self.severity = severity;
        self.message = message.into();
        self
    }

    /// Returns the message, source locations, measurements and waiver for an audit report.
    pub fn into_evidence(
        self,
    ) -> (
        String,
        Vec<RelatedSpan>,
        Measurements,
        Option<BaselineEvidence>,
    ) {
        (
            self.message,
            self.related_spans,
            self.measurements,
            self.baseline,
        )
    }

    /// Extracts the rule-specific measurements.
    pub fn into_measurements(self) -> Measurements {
        self.measurements
    }

    /// Sets the retained node identifier for this observation, clearing any
    /// derived key and visual bounds if the target node changes.
    #[must_use]
    pub fn with_node_id(mut self, node_id: NodeId) -> Self {
        if self.node_id != Some(node_id) {
            self.node_key = None;
            self.visual_bounds = None;
        }
        self.node_id = Some(node_id);
        self
    }

    /// Binds this observation to a live node, populating its identifier, public
    /// key, and valid visual bounds atomically.
    #[must_use]
    pub fn with_node(self, tree: &UiTree, node: NodeId) -> Self {
        self.at(tree, node)
    }

    /// Sets the optional scenario settings and steps for reproduction.
    #[must_use]
    pub fn with_repro(mut self, repro: OracleRepro) -> Self {
        self.repro = Some(repro);
        self
    }

    /// Stable identifier of the check that ran.
    pub fn rule_id(&self) -> &str {
        &self.rule_id
    }

    /// Outcome before aggregation with other findings.
    pub fn verdict(&self) -> OracleVerdict {
        self.verdict
    }

    /// Priority for diagnostic presentation.
    pub fn severity(&self) -> OracleSeverity {
        self.severity
    }

    /// Whether failure is enforced or reported for review.
    pub fn status(&self) -> OracleStatus {
        self.status
    }

    /// Human-readable description of the observation.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Publicly visible key of the affected node.
    pub fn node_key(&self) -> Option<&str> {
        self.node_key.as_deref()
    }

    /// Retained node identifier for this observation.
    pub fn node_id(&self) -> Option<NodeId> {
        self.node_id
    }

    /// Logical bounds for visual annotation when available.
    pub fn visual_bounds(&self) -> Option<Rect> {
        self.visual_bounds
    }

    /// Logical pixels beyond the left, top, right, and bottom clip edges.
    pub fn overflow_px(&self) -> Option<[f32; 4]> {
        self.overflow_px
    }

    /// Source locations associated with the observation.
    pub fn related_spans(&self) -> &[RelatedSpan] {
        &self.related_spans
    }

    /// Assessment of the applicability of suggested remediation.
    pub fn applicability(&self) -> Applicability {
        self.applicability
    }

    /// Evidence specific to the rule that produced this finding.
    pub fn measurements(&self) -> &Measurements {
        &self.measurements
    }

    /// Optional scenario settings and steps for reproduction.
    pub fn repro(&self) -> Option<&OracleRepro> {
        self.repro.as_ref()
    }

    /// Reason a conclusive measurement was unavailable.
    pub fn coverage_limit(&self) -> Option<CoverageLimit> {
        self.coverage_limit
    }

    /// Matching waiver details retained alongside the original result.
    pub fn baseline(&self) -> Option<&BaselineEvidence> {
        self.baseline.as_ref()
    }

    /// The layout-specific rule within preview's existing issue families.
    pub fn layout_rule_id(&self) -> Option<&str> {
        match self.rule_id.as_str() {
            "invalid_rect"
            | "zero_width"
            | "zero_height"
            | "clipped_child"
            | "truncated_text"
            | SIBLING_TRUNCATION_COLLISION_RULE => Some(&self.rule_id),
            _ => None,
        }
    }

    /// Structured sibling-truncation collision details carried inside v1 `Measurements::Text`.
    pub fn truncation_collision(&self) -> Option<&SiblingTruncationCollision> {
        match &self.measurements {
            Measurements::Text {
                truncation_collision,
                ..
            } => truncation_collision.as_ref(),
            _ => None,
        }
    }

    /// Creates an outcome whose severity follows the verdict and enforcement status.
    pub fn new(
        rule: &str,
        verdict: OracleVerdict,
        status: OracleStatus,
        message: impl Into<String>,
        measurements: Measurements,
    ) -> Self {
        Self {
            rule_id: rule.into(),
            verdict,
            severity: match (verdict, status) {
                (OracleVerdict::Fail, OracleStatus::Enforced) => OracleSeverity::Error,
                (OracleVerdict::Pass, _) => OracleSeverity::Info,
                _ => OracleSeverity::Warning,
            },
            status,
            message: message.into(),
            node_key: None,
            node_id: None,
            visual_bounds: None,
            overflow_px: None,
            related_spans: Vec::new(),
            applicability: Applicability::Unspecified,
            measurements,
            repro: None,
            coverage_limit: None,
            baseline: None,
        }
    }

    fn at(mut self, tree: &UiTree, node: NodeId) -> Self {
        self.node_key = public_key(tree, node).map(str::to_owned);
        self.node_id = Some(node);
        self.visual_bounds = tree
            .visual_bounds(node)
            .filter(|bounds| valid_bounds(*bounds));
        self
    }

    fn limited(mut self, limit: CoverageLimit) -> Self {
        self.coverage_limit = Some(limit);
        self
    }

    /// Builds an enforced accessibility failure optionally attributed to a node.
    pub fn accessibility_failure(
        rule: &str,
        message: &str,
        tree: &UiTree,
        node: Option<NodeId>,
    ) -> Self {
        let mut finding = Self::new(
            rule,
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            message,
            Measurements::Constraints {
                guards: vec!["accessibility_projection".into()],
            },
        );
        if let Some(node) = node {
            finding = finding.at(tree, node);
        }
        finding
    }
}

fn valid_bounds(rect: Rect) -> bool {
    [
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        rect.x + rect.width,
        rect.y + rect.height,
    ]
    .into_iter()
    .all(f32::is_finite)
        && rect.width >= 0.0
        && rect.height >= 0.0
}

/// Returns the node key only when its text is eligible for public inspection.
pub fn public_key(tree: &UiTree, node: NodeId) -> Option<&str> {
    presents_public_text(tree, node)
        .then(|| tree.key(node))
        .flatten()
}

/// Whether public observations can include the node's text and editing affordances.
pub fn presents_public_text(tree: &UiTree, node: NodeId) -> bool {
    !tree.semantic_flags(node).intersects(
        SemanticsFlags::SECRET | SemanticsFlags::AGENT_HIDDEN | SemanticsFlags::DEBUG_OVERLAY,
    )
}

/// Aggregate audit result retaining the evidence for every check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OracleReport {
    schema_version: u32,
    verdict: OracleVerdict,
    cannot_satisfy_constraints: bool,
    findings: Vec<OracleFinding>,
}

impl Default for OracleReport {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            verdict: OracleVerdict::Pass,
            cannot_satisfy_constraints: false,
            findings: Vec::new(),
        }
    }
}

impl OracleReport {
    /// Supplies fixture instructions only for findings without their own reproduction steps.
    pub fn fill_missing_repro(&mut self, mut make: impl FnMut() -> OracleRepro) {
        for finding in &mut self.findings {
            finding.repro.get_or_insert_with(&mut make);
        }
    }

    /// Format revision of the serialized report.
    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Combined outcome accounting for enforcement and review status.
    pub fn verdict(&self) -> OracleVerdict {
        self.verdict
    }

    /// Whether required conditions could only be met separately.
    pub fn cannot_satisfy_constraints(&self) -> bool {
        self.cannot_satisfy_constraints
    }

    /// Findings in reporting order.
    pub fn findings(&self) -> &[OracleFinding] {
        &self.findings
    }

    /// Takes ownership of the findings.
    pub fn into_findings(self) -> Vec<OracleFinding> {
        self.findings
    }

    /// Adds a finding and updates the verdict according to its enforcement status.
    pub fn push(&mut self, finding: OracleFinding) {
        self.verdict = combined_verdict(self.verdict, &finding);
        self.findings.push(finding);
    }

    /// Record a scenario whose paired requirements could only be met individually.
    pub fn cannot_satisfy(&mut self, guards: Vec<String>, message: impl Into<String>) {
        self.cannot_satisfy_constraints = true;
        self.push(OracleFinding::new(
            "cannot_satisfy_constraints",
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            message,
            Measurements::Constraints { guards },
        ));
    }

    /// Records an inconclusive measurement with the reason coverage was limited.
    pub fn limit(&mut self, limit: CoverageLimit, message: impl Into<String>) {
        self.push(
            OracleFinding::new(
                "coverage",
                OracleVerdict::NeedsReview,
                OracleStatus::Measured,
                message,
                Measurements::Constraints { guards: Vec::new() },
            )
            .limited(limit),
        );
    }

    /// Whether the aggregate verdict is a failure.
    pub fn failed(&self) -> bool {
        self.verdict == OracleVerdict::Fail
    }

    /// Applies exact file/story waivers while retaining raw failures as evidence.
    pub fn apply_baseline(
        &mut self,
        baseline: &AuditBaseline,
        file: &str,
        story: Option<&str>,
        today: AuditDate,
    ) -> BTreeSet<String> {
        let mut waived = BTreeSet::new();
        self.verdict = OracleVerdict::Pass;
        for finding in &mut self.findings {
            finding.baseline = None;
            if finding.verdict == OracleVerdict::Fail
                && finding.status == OracleStatus::Enforced
                && finding.rule_id != "cannot_satisfy_constraints"
                && let Some(entry) = baseline.lookup(&finding.rule_id, file, story, today)
            {
                let (entry, expired) = match entry {
                    AuditBaselineMatch::Active(entry) => (entry, false),
                    AuditBaselineMatch::Expired(entry) => (entry, true),
                };
                finding.baseline = Some(BaselineEvidence {
                    owner: entry.owner().to_owned(),
                    rationale: entry.rationale().to_owned(),
                    expires: entry.expires().to_string(),
                    expired,
                });
                if !expired {
                    waived.insert(finding.rule_id.clone());
                    continue;
                }
            }
            self.verdict = combined_verdict(self.verdict, finding);
        }
        waived
    }
}

fn combined_verdict(verdict: OracleVerdict, finding: &OracleFinding) -> OracleVerdict {
    use OracleVerdict::*;
    match (verdict, finding.verdict, finding.status) {
        (Fail, _, _) | (_, Fail, OracleStatus::Enforced) => Fail,
        (NeedsReview, _, _) | (_, NeedsReview | Fail, _) => NeedsReview,
        _ => Pass,
    }
}
