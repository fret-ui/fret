use fret_core::{
    EditPhase, NodeId, OccupantId, UiAction, UiTree, paint::PaintCache, semantics::SemanticsFlags,
};
use fret_render::{Color, DrawList, Rect};

use crate::oracle::{
    CoverageLimit, Measurements, OracleFinding, OracleStatus, OracleVerdict, constraint_finding,
    presents_public_text,
};

use super::{
    geometry::{close_color, paint_owner_matches, quad_rect_matches_owner},
    paint_bands::extract_paint_bands,
};

/// A settled form sample. The numeric value belongs to the public field under test.
/// Sensitive inputs are recorded only as a redaction result.
#[derive(Debug, Clone, Copy)]
pub struct FormResetFrame {
    value: Option<f64>,
    dirty: bool,
    invalid: bool,
    commits: usize,
    sensitive_redacted: bool,
}

impl FormResetFrame {
    /// Records one settled sample of a public form field.
    pub fn new(
        value: Option<f64>,
        dirty: bool,
        invalid: bool,
        commits: usize,
        sensitive_redacted: bool,
    ) -> Self {
        Self {
            value,
            dirty,
            invalid,
            commits,
            sensitive_redacted,
        }
    }

    /// Accepted numeric value of the public field when available.
    pub fn value(&self) -> Option<f64> {
        self.value
    }

    /// Whether the sampled form or fields report unsaved changes.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Whether the sampled form or fields report a validation failure.
    pub fn invalid(&self) -> bool {
        self.invalid
    }

    /// Number of commits in this step’s drained output.
    pub fn commits(&self) -> usize {
        self.commits
    }

    /// Whether sensitive fields remained hidden from diagnostics.
    pub fn sensitive_redacted(&self) -> bool {
        self.sensitive_redacted
    }

    /// `state_nodes` contains the form and the fields whose projected state must reset.
    /// `actions` contains the drained output of this step only.
    pub fn capture(
        tree: &UiTree,
        state_nodes: &[NodeId],
        value: Option<f64>,
        actions: &[UiAction],
        sensitive: NodeId,
    ) -> Self {
        let dirty = state_nodes
            .iter()
            .any(|&node| tree.state_attr(node, "data-dirty") == Some("true"));
        let invalid = state_nodes.iter().any(|&node| {
            tree.semantic_flags(node).contains(SemanticsFlags::INVALID)
                || tree.state_attr(node, "data-error-code").is_some()
        });
        let commits = actions
            .iter()
            .filter(|action| {
                matches!(
                    action,
                    UiAction::SetPath {
                        phase: EditPhase::Commit,
                        ..
                    }
                )
            })
            .count();
        let sensitive_redacted = tree
            .semantic_node(sensitive)
            .is_some_and(|sem| sem.flags.contains(SemanticsFlags::SECRET) && sem.value.is_none());
        Self {
            value,
            dirty,
            invalid,
            commits,
            sensitive_redacted,
        }
    }
}

/// Samples bracketing a reset, a late receipt from the first edit, and a second reset.
#[derive(Debug, Clone, Copy)]
pub struct FormResetReplay {
    initial: FormResetFrame,
    edited: FormResetFrame,
    reset: FormResetFrame,
    late_receipt: FormResetFrame,
    second_reset: FormResetFrame,
    late_receipt_accepted: bool,
}

impl FormResetReplay {
    /// Pairs the initial and edited samples with the two resets and intervening receipt.
    pub fn new(
        initial: FormResetFrame,
        edited: FormResetFrame,
        reset: FormResetFrame,
        late_receipt: FormResetFrame,
        second_reset: FormResetFrame,
        late_receipt_accepted: bool,
    ) -> Self {
        Self {
            initial,
            edited,
            reset,
            late_receipt,
            second_reset,
            late_receipt_accepted,
        }
    }

    /// Settled state before editing.
    pub fn initial(&self) -> FormResetFrame {
        self.initial
    }

    /// State after introducing an invalid change.
    pub fn edited(&self) -> FormResetFrame {
        self.edited
    }

    /// First observation after resetting to initial values.
    pub fn reset(&self) -> FormResetFrame {
        self.reset
    }

    /// Observation after delivery of the old edit receipt.
    pub fn late_receipt(&self) -> FormResetFrame {
        self.late_receipt
    }

    /// State after repeating reset to check idempotence.
    pub fn second_reset(&self) -> FormResetFrame {
        self.second_reset
    }

    /// Whether the obsolete receipt was applied.
    pub fn late_receipt_accepted(&self) -> bool {
        self.late_receipt_accepted
    }
}

/// Checks restoration of initial values, validation state, redaction and stale receipt handling.
pub fn inspect_form_initial_reset(replay: &FormResetReplay) -> OracleFinding {
    let mut guards = Vec::new();
    if !replay.initial.value.is_some_and(f64::is_finite)
        || !replay.edited.value.is_some_and(f64::is_finite)
        || replay.edited.value == replay.initial.value
        || !replay.edited.dirty
        || !replay.edited.invalid
    {
        guards.push("edited_invalid_state_not_exercised".into());
    }
    if replay.late_receipt_accepted {
        guards.push("late_edit_receipt_accepted".into());
    }
    if replay.reset.commits > 1 {
        guards.push("reset_emitted_duplicate_writes".into());
    }
    for (stage, frame) in [
        ("reset", replay.reset),
        ("late_receipt", replay.late_receipt),
        ("second_reset", replay.second_reset),
    ] {
        if frame.value != replay.initial.value || frame.dirty || frame.invalid {
            guards.push(format!("{stage}_initial_state_not_restored"));
        }
        if stage != "reset" && frame.commits != 0 {
            guards.push(format!("{stage}_emitted_a_write"));
        }
    }
    if ![
        replay.initial,
        replay.edited,
        replay.reset,
        replay.late_receipt,
        replay.second_reset,
    ]
    .iter()
    .all(|frame| frame.sensitive_redacted)
    {
        guards.push("sensitive_value_not_redacted".into());
    }
    constraint_finding(
        "form-initial-value-reset",
        guards,
        "The form restores its initial value and ignores the late edit while preserving redaction",
        "The form reset replay lost its initial state, write isolation, or redaction",
    )
}

/// Identifies the authored invalid-state cue whose visibility the scenario expects.
#[derive(Debug, Clone, Copy)]
pub enum ValidationCue {
    /// A dedicated feedback node, such as error text, an icon, or an error badge.
    Marker(NodeId),
    /// A border, ring, or inset shadow of the given color on the named node.
    Stroke {
        /// Node expected to paint validation feedback.
        owner: NodeId,
        /// Expected color of the painted cue.
        color: Color,
    },
}

/// Captures one phase of validation from the retained tree and its painted frame.
#[derive(Debug, Clone, Copy)]
pub struct ValidationFrame {
    target: Option<OccupantId>,
    focused: bool,
    invalid: Option<bool>,
    error: Option<NodeId>,
    visible_cue: Option<bool>,
}

impl ValidationFrame {
    /// Supply a settled frame and its damage-tracked paint cache. The semantic
    /// target is the field's focus owner, and the cue may be on a different node.
    pub fn capture(
        tree: &UiTree,
        root: NodeId,
        surface: Rect,
        target: NodeId,
        cue: ValidationCue,
        draw: &DrawList,
        paint: &PaintCache,
    ) -> Self {
        let exposed = |node| {
            tree.interaction_root(node) == root
                && tree.eligibility(node).is_a11y_projected()
                && !tree
                    .semantic_flags(node)
                    .intersects(SemanticsFlags::HIDDEN | SemanticsFlags::DEBUG_OVERLAY)
        };
        let semantic = tree.semantic_node(target).filter(|_| exposed(target));
        Self {
            target: tree.occupant_id(target),
            focused: tree.focused() == Some(target),
            invalid: semantic
                .as_ref()
                .map(|node| node.flags.contains(SemanticsFlags::INVALID)),
            error: semantic
                .and_then(|node| node.properties?.error_message)
                .filter(|&node| {
                    node != target
                        && exposed(node)
                        && !tree.semantic_flags(node).contains(SemanticsFlags::SECRET)
                }),
            visible_cue: validation_cue_visible(tree, root, surface, cue, draw, paint),
        }
    }
}

fn validation_cue_visible(
    tree: &UiTree,
    root: NodeId,
    surface: Rect,
    cue: ValidationCue,
    draw: &DrawList,
    paint: &PaintCache,
) -> Option<bool> {
    let owner = match cue {
        ValidationCue::Marker(node) | ValidationCue::Stroke { owner: node, .. } => node,
    };
    let mut records = paint.inspect_paint_bounds(tree.id(), root)?;
    let painted = presents_public_text(tree, owner)
        && !tree.is_exiting_subtree(owner)
        && records.any(|(node, bounds)| {
            node == owner && bounds.is_some_and(|bounds| surface.intersection(bounds).is_some())
        });
    let ValidationCue::Stroke { color, .. } = cue else {
        return Some(painted);
    };
    let same_ink =
        |ink: Color| ink.a > 0.0 && close_color(Color { a: 1.0, ..ink }, Color { a: 1.0, ..color });
    let declares_ink = tree.style(owner).is_some_and(|style| {
        same_ink(style.border_color)
            || style.decoration.as_ref().is_some_and(|decoration| {
                same_ink(decoration.ring_color)
                    || decoration
                        .shadows
                        .iter()
                        .any(|shadow| shadow.inset() && same_ink(shadow.color()))
            })
    });
    Some(
        painted
            && declares_ink
            && tree.visual_bounds(owner).is_some_and(|bounds| {
                extract_paint_bands(draw, surface).iter().any(|band| {
                    same_ink(band.color)
                        && quad_rect_matches_owner(band.quad_rect, bounds)
                        && band.visible().is_some_and(|visible| {
                            paint_owner_matches(tree, paint, root, owner, visible)
                        })
                        && !band.imprecise
                        && !band.occluded_translucent
                })
            }),
    )
}

/// Checks `valid → invalid+focused → invalid+blurred → fixed` for one retained
/// field. An optional expected error relation is required in both invalid frames.
/// A relation observed in the focused frame must also survive blur.
pub fn inspect_validation_persistence(
    tree: &UiTree,
    [valid, focused, blurred, fixed]: [ValidationFrame; 4],
    expected_error: Option<NodeId>,
) -> OracleFinding {
    let expected_error = expected_error.or(focused.error);
    let mut guards = Vec::new();
    if valid.target.is_none()
        || [focused, blurred, fixed]
            .iter()
            .any(|frame| frame.target != valid.target)
        || !fixed.target.is_some_and(|target| target.is_live_in(tree))
    {
        guards.push("validation_target_changed".into());
    }
    if !focused.focused || blurred.focused {
        guards.push("validation_focus_transition_missing".into());
    }
    let mut missing_paint = false;
    for (name, frame, invalid) in [
        ("valid", valid, false),
        ("invalid_focused", focused, true),
        ("invalid_blurred", blurred, true),
        ("fixed", fixed, false),
    ] {
        if frame.invalid != Some(invalid) {
            guards.push(format!("{name}_invalid_semantics_mismatch"));
        }
        if frame.error != expected_error.filter(|_| invalid) {
            guards.push(format!("{name}_error_relation_mismatch"));
        }
        match frame.visible_cue {
            Some(visible) if visible != invalid => {
                guards.push(format!("{name}_invalid_paint_mismatch"))
            }
            None => missing_paint = true,
            _ => {}
        }
    }
    let (verdict, status, message) = if !guards.is_empty() {
        (
            OracleVerdict::Fail,
            OracleStatus::Enforced,
            "The field's invalid paint or accessibility did not track validation through blur and correction",
        )
    } else if missing_paint {
        (
            OracleVerdict::NeedsReview,
            OracleStatus::Measured,
            "The validation replay needs tracked paint in all four frames",
        )
    } else {
        (
            OracleVerdict::Pass,
            OracleStatus::Enforced,
            "The field retains invalid paint and accessibility on blur and clears both after correction",
        )
    };
    let mut finding = OracleFinding::new(
        "validation-persistence",
        verdict,
        status,
        message,
        Measurements::Constraints { guards },
    );
    if let Some(target) = fixed.target.filter(|target| target.is_live_in(tree)) {
        finding = finding.at(tree, target.node());
    }
    if missing_paint {
        finding.coverage_limit = Some(CoverageLimit::HostFixtureIncomplete);
    }
    finding
}
