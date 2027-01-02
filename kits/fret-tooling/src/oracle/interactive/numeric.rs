use fret_core::{EditMode, NodeId, UiTree};

use crate::oracle::{Measurements, OracleFinding, OracleStatus, OracleVerdict};

/// Captured multi-channel scrub before/after values for `FRT-RT-010`.
#[derive(Debug, Clone, PartialEq)]
pub struct MixedChannelScrubObservation {
    pub(super) initial_values: Vec<f64>,
    pub(super) edited_values: Vec<f64>,
    pub(super) expected_delta: Option<f64>,
    pub(super) expected_scale: Option<f64>,
    pub(super) tolerance: f64,
}

impl MixedChannelScrubObservation {
    /// Pairs channel samples with the expected additive or multiplicative edit.
    pub fn new(
        initial_values: Vec<f64>,
        edited_values: Vec<f64>,
        expected_delta: Option<f64>,
        expected_scale: Option<f64>,
        tolerance: f64,
    ) -> Self {
        Self {
            initial_values,
            edited_values,
            expected_delta,
            expected_scale,
            tolerance,
        }
    }

    /// Channel values before the scrub began.
    pub fn initial_values(&self) -> &[f64] {
        &self.initial_values
    }

    /// Resulting values in the original channel order.
    pub fn edited_values(&self) -> &[f64] {
        &self.edited_values
    }

    /// Expected additive delta applied equally to every channel (`EditMode::RelativeDelta`).
    pub fn expected_delta(&self) -> Option<f64> {
        self.expected_delta
    }

    /// Expected multiplicative ratio applied equally to every channel (`EditMode::ScaleRatio`).
    pub fn expected_scale(&self) -> Option<f64> {
        self.expected_scale
    }

    /// Comparison tolerance per channel (defaults to `1e-4` if non-positive or non-finite).
    pub fn tolerance(&self) -> f64 {
        self.tolerance
    }
}

/// `FRT-RT-010` (`mixed-channel-scrub`): verifies multi-selection scrubbing preserves each
/// channel's relative offset instead of overwriting all channels with one absolute value.
pub fn inspect_mixed_channel_scrub(
    observation: &MixedChannelScrubObservation,
    tree: Option<&UiTree>,
    node: Option<NodeId>,
) -> OracleFinding {
    mixed_channel_finding(
        mixed_channel_guards(observation),
        "Mixed-channel scrub preserved initial offsets across all channels",
        "Mixed-channel scrub failed to preserve per-channel relative edits",
        tree.zip(node),
    )
}

/// Companion check for `FRT-RT-010` for one keyboard, wheel, or accessibility step.
/// Supply the emitted edit and the independently expected signed delta in `observation`.
pub fn inspect_mixed_channel_step(
    observation: &MixedChannelScrubObservation,
    mode: &EditMode,
    tree: Option<&UiTree>,
    node: Option<NodeId>,
) -> OracleFinding {
    let mut guards = mixed_channel_guards(observation);
    let tol = comparison_tolerance(observation.tolerance);
    match (mode, observation.expected_delta, observation.expected_scale) {
        (EditMode::RelativeDelta(delta), Some(expected), None)
            if expected.is_finite() && delta.is_finite() && (*delta - expected).abs() <= tol => {}
        _ => guards.push("expected_relative_step_delta".into()),
    }
    mixed_channel_finding(
        guards,
        "Mixed-channel step emitted a relative edit and preserved the channel offsets",
        "Mixed-channel step intent or settled values differ from the expected relative edit",
        tree.zip(node),
    )
}

/// Captured values from a single-axis proportional drag with an unclamped preview and a vetoed
/// commit. Include every axis in the same order in each sample, including zero-valued axes.
#[derive(Debug, Clone, Copy)]
pub struct ProportionalLockObservation<'a> {
    initial_values: &'a [f64],
    preview_values: &'a [f64],
    accepted_while_pending: &'a [f64],
    displayed_after_rejection: &'a [f64],
    accepted_after_rejection: &'a [f64],
    expected_ratio: f64,
    tolerance: f64,
}

impl<'a> ProportionalLockObservation<'a> {
    /// Pairs the samples before, during and after a vetoed edit with the expected ratio.
    pub fn new(
        initial_values: &'a [f64],
        preview_values: &'a [f64],
        accepted_while_pending: &'a [f64],
        displayed_after_rejection: &'a [f64],
        accepted_after_rejection: &'a [f64],
        expected_ratio: f64,
        tolerance: f64,
    ) -> Self {
        Self {
            initial_values,
            preview_values,
            accepted_while_pending,
            displayed_after_rejection,
            accepted_after_rejection,
            expected_ratio,
            tolerance,
        }
    }

    /// Sets the displayed values while the drag is in progress.
    pub fn with_preview_values(mut self, preview_values: &'a [f64]) -> Self {
        self.preview_values = preview_values;
        self
    }

    /// Sets the committed values while the host decision is outstanding.
    pub fn with_accepted_while_pending(mut self, accepted_while_pending: &'a [f64]) -> Self {
        self.accepted_while_pending = accepted_while_pending;
        self
    }

    /// Sets the values shown after the host vetoed the edit.
    pub fn with_displayed_after_rejection(mut self, displayed_after_rejection: &'a [f64]) -> Self {
        self.displayed_after_rejection = displayed_after_rejection;
        self
    }

    /// Sets the committed values after the veto.
    pub fn with_accepted_after_rejection(mut self, accepted_after_rejection: &'a [f64]) -> Self {
        self.accepted_after_rejection = accepted_after_rejection;
        self
    }

    /// Accepted values before the proportional drag.
    pub fn initial_values(&self) -> &'a [f64] {
        self.initial_values
    }

    /// Displayed values while the drag is in progress.
    pub fn preview_values(&self) -> &'a [f64] {
        self.preview_values
    }

    /// Committed values while the host decision is outstanding.
    pub fn accepted_while_pending(&self) -> &'a [f64] {
        self.accepted_while_pending
    }

    /// Values shown after the host vetoed the edit.
    pub fn displayed_after_rejection(&self) -> &'a [f64] {
        self.displayed_after_rejection
    }

    /// Committed values after the veto.
    pub fn accepted_after_rejection(&self) -> &'a [f64] {
        self.accepted_after_rejection
    }

    /// Ratio expected from the injected horizontal travel, independent of the observed edits.
    pub fn expected_ratio(&self) -> f64 {
        self.expected_ratio
    }

    /// Per-axis absolute tolerance (defaults to `1e-4` if non-positive or non-finite).
    pub fn tolerance(&self) -> f64 {
        self.tolerance
    }
}

/// Companion check for `FRT-RT-010` for the group preview, pending truth, and rejection
/// of a single-axis proportional drag. The pending and rejected samples are whole frames.
pub fn inspect_proportional_lock(
    observation: &ProportionalLockObservation<'_>,
    tree: Option<&UiTree>,
    node: Option<NodeId>,
) -> OracleFinding {
    let initial = observation.initial_values;
    let samples = [
        observation.preview_values,
        observation.accepted_while_pending,
        observation.displayed_after_rejection,
        observation.accepted_after_rejection,
    ];
    let ratio = observation.expected_ratio;
    let tol = comparison_tolerance(observation.tolerance);
    let matches_initial = |values: &[f64]| {
        initial
            .iter()
            .zip(values)
            .all(|(initial, current)| (initial - current).abs() <= tol)
    };
    let mut guards = Vec::new();
    if initial.len() < 2 || samples.iter().any(|sample| sample.len() != initial.len()) {
        guards.push("channel_count_mismatch".into());
    } else if !samples
        .into_iter()
        .chain([initial])
        .flatten()
        .all(|v| v.is_finite())
    {
        guards.push("non_finite_channel_value".into());
    } else {
        if !ratio.is_finite() || ratio <= 0.0 {
            guards.push("invalid_scale_ratio".into());
        } else if initial
            .iter()
            .zip(observation.preview_values)
            .any(|(initial, preview)| (initial * ratio - preview).abs() > tol)
        {
            guards.push("scale_ratio_drift".into());
        }
        if matches_initial(observation.preview_values) {
            guards.push("no_proportional_movement".into());
        }
        if !matches_initial(observation.accepted_while_pending) {
            guards.push("accepted_axis_changed_before_receipt".into());
        }
        if !matches_initial(observation.displayed_after_rejection)
            || !matches_initial(observation.accepted_after_rejection)
        {
            guards.push("axis_not_restored_after_rejection".into());
        }
    }
    mixed_channel_finding(
        guards,
        "Single-axis drag scaled the group and rejection restored all axes together",
        "Proportional drag failed its group preview or atomic rejection contract",
        tree.zip(node),
    )
}

fn comparison_tolerance(tolerance: f64) -> f64 {
    if tolerance.is_finite() && tolerance > 0.0 {
        tolerance
    } else {
        1e-4
    }
}

fn mixed_channel_guards(observation: &MixedChannelScrubObservation) -> Vec<String> {
    let tol = comparison_tolerance(observation.tolerance);
    let mut guards = Vec::new();
    if observation.initial_values.len() < 2
        || observation.initial_values.len() != observation.edited_values.len()
    {
        guards.push("channel_count_mismatch".into());
    } else if !observation
        .initial_values
        .iter()
        .chain(&observation.edited_values)
        .all(|v| v.is_finite())
    {
        guards.push("non_finite_channel_value".into());
    } else {
        let initial_span = observation
            .initial_values
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min)
            ..=observation
                .initial_values
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
        if (initial_span.end() - initial_span.start()).abs() <= tol {
            guards.push("identical_initial_channels".into());
        } else if let Some(scale) = observation.expected_scale {
            if !scale.is_finite() {
                guards.push("non_finite_scale".into());
            } else {
                for (&init, &edit) in observation
                    .initial_values
                    .iter()
                    .zip(&observation.edited_values)
                {
                    if (edit - init * scale).abs() > tol {
                        guards.push("scale_ratio_drift".into());
                        break;
                    }
                }
            }
        } else if observation.expected_delta.is_some_and(|d| !d.is_finite()) {
            guards.push("non_finite_delta".into());
        } else {
            let deltas: Vec<f64> = observation
                .initial_values
                .iter()
                .zip(&observation.edited_values)
                .map(|(init, edit)| edit - init)
                .collect();
            if !deltas.iter().all(|d| d.is_finite()) {
                guards.push("non_finite_delta".into());
            } else {
                let reference = observation.expected_delta.unwrap_or(deltas[0]);
                let all_edited_equal = observation
                    .edited_values
                    .windows(2)
                    .all(|pair| (pair[0] - pair[1]).abs() <= tol);
                if all_edited_equal {
                    guards.push("absolute_value_collapse".into());
                }
                if deltas.iter().any(|&d| (d - reference).abs() > tol) {
                    guards.push("relative_delta_mismatch".into());
                }
                if observation.expected_delta.is_none_or(|d| d.abs() > tol)
                    && deltas.iter().all(|&d| d.abs() <= tol)
                {
                    guards.push("no_scrub_movement".into());
                }
            }
        }
    }

    guards
}

fn mixed_channel_finding(
    guards: Vec<String>,
    pass: &str,
    fail: &str,
    location: Option<(&UiTree, NodeId)>,
) -> OracleFinding {
    let (verdict, message) = if guards.is_empty() {
        (OracleVerdict::Pass, pass)
    } else {
        (OracleVerdict::Fail, fail)
    };
    let mut finding = OracleFinding::new(
        "mixed-channel-scrub",
        verdict,
        OracleStatus::Enforced,
        message,
        Measurements::Constraints { guards },
    );
    if let Some((tree, node)) = location {
        finding = finding.at(tree, node);
    }
    finding
}
