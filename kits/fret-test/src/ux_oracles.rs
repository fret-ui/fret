//! Universal UX craft oracles for temporal mid-frame fidelity, global focus uniqueness,
//! post-interaction WCAG text contrast, and deterministic interactive story sweeps (Plan 94 Part 1).

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    iter::successors,
    panic::{AssertUnwindSafe, catch_unwind},
    time::Duration,
};

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, NodeKind, PointerButton, PointerId,
    PseudoState, SeatId, UiTree, WakeDemand, WakeReason,
    behaviors::LayerKind,
    input::{NavDirection, PointerPhase, ScrollPhase},
    layout::{AxisSizing, ContainerTopology, Display, FlexDirection, Length, Overflow, Position},
    observe::{SnapshotNode, UiSnapshot},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::store::EvaluationFaultCounts;
use fret_render::{Color, Gradient, QuadDecoration, Rect};
use fret_tooling::oracle::{
    Measurements, OracleVerdict, TextContrastInput, TextContrastPaint, inspect_text_contrast,
};

use crate::{Finder, FretTester, Output, TestError, semantics::has_area};

/// Default non-settled timestamps (milliseconds since action) sampled by [`TemporalCraftOracle`].
pub const DEFAULT_TEMPORAL_SAMPLES_MS: &[u64] = &[0, 16, 40, 120];

/// Default minimum panel opacity required across every enter frame to prevent ghost bleed.
pub const DEFAULT_MIN_OVERLAY_OPACITY: f32 = 0.99;

/// Default maximum allowed per-channel color delta for atomic appearance snaps.
pub const DEFAULT_MAX_SNAP_CHANNEL_DELTA: f32 = 0.0;

/// Default display scale factors probed by [`ZeroSpuriousScrollOracle`] and [`ZeroFlushClipOracle`].
pub const DEFAULT_FRACTIONAL_DPI_SCALES: &[f32] = &[1.0, 1.25, 1.5];

// ---------------------------------------------------------------------------
// Pillar 1 — TemporalCraftOracle
// ---------------------------------------------------------------------------

/// One opacity measurement captured during an overlay enter sequence.
#[derive(Debug, Clone, PartialEq)]
pub struct OpacitySample {
    elapsed_ms: u64,
    settled: bool,
    node: NodeId,
    key: Option<String>,
    label: Option<String>,
    local_opacity: f32,
    wrapper_opacity: f32,
    panel_opacity: f32,
    effective_opacity: f32,
    painted: bool,
}

impl OpacitySample {
    /// Cumulative milliseconds elapsed since the trigger action.
    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms
    }

    /// Returns `true` when this sample was captured after settling.
    pub fn is_settled(&self) -> bool {
        self.settled
    }

    /// Resolved occluding panel node inspected for this sample.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Authored node key on the inspected panel, if present.
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// Semantic or text label on the inspected panel, if present.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Local style opacity on the resolved panel node.
    pub fn local_opacity(&self) -> f32 {
        self.local_opacity
    }

    /// Effective opacity on the presentation/layer wrapper node.
    pub fn wrapper_opacity(&self) -> f32 {
        self.wrapper_opacity
    }

    /// Effective opacity on the resolved occluding panel node.
    pub fn panel_opacity(&self) -> f32 {
        self.panel_opacity
    }

    /// Minimum effective painted opacity across both wrapper and occluding panel.
    pub fn effective_opacity(&self) -> f32 {
        self.effective_opacity
    }

    /// Returns `true` when the panel was actively painted and not hidden by placement.
    pub fn is_painted(&self) -> bool {
        self.painted
    }
}

/// Summary of an overlay enter opacity sweep across intermediate and settled frames.
#[derive(Debug, Clone, PartialEq)]
pub struct OpaqueOverlayReport {
    samples: Vec<OpacitySample>,
    min_opacity: f32,
    violations: Vec<OpacitySample>,
}

impl OpaqueOverlayReport {
    /// All captured samples in chronological order.
    pub fn samples(&self) -> &[OpacitySample] {
        &self.samples
    }

    /// Minimum effective opacity observed across all samples.
    pub fn min_opacity(&self) -> f32 {
        self.min_opacity
    }

    /// Samples that failed the opacity floor or were unpainted.
    pub fn violations(&self) -> &[OpacitySample] {
        &self.violations
    }

    /// Returns `true` when at least one sample was captured and every sample met the opacity floor.
    pub fn is_clean(&self) -> bool {
        !self.samples.is_empty() && self.violations.is_empty()
    }

    /// Formats a compact diagnostic listing every sampled frame and any violations.
    pub fn format_diagnostics(&self) -> String {
        let mut out = format!(
            "OpaqueOverlayReport (min_opacity={:.4}, samples={}, violations={}):\n",
            self.min_opacity,
            self.samples.len(),
            self.violations.len()
        );
        for sample in &self.samples {
            let phase = if sample.settled {
                "settled".to_owned()
            } else {
                format!("t={}ms", sample.elapsed_ms)
            };
            let _ = writeln!(
                out,
                "  - {phase}: node={:?} key={:?} label={:?} painted={} wrapper={:.4} panel={:.4} effective={:.4}",
                sample.node,
                sample.key,
                sample.label,
                sample.painted,
                sample.wrapper_opacity,
                sample.panel_opacity,
                sample.effective_opacity,
            );
        }
        out
    }
}

/// Per-node color comparison between Frame 0 (`t = 0ms`), intermediate frames, and settled /
/// target reference colors.
#[derive(Debug, Clone, PartialEq)]
pub struct AppearanceColorSample {
    node: NodeId,
    key: Option<String>,
    label: Option<String>,
    frame0_bg: Color,
    expected_bg: Color,
    frame0_text: Color,
    expected_text: Color,
    frame0_border: Color,
    expected_border: Color,
    decoration_delta: f32,
    max_channel_delta: f32,
    changed_from_initial: bool,
}

impl AppearanceColorSample {
    /// Target node inspected on the live surface.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Authored node key, if present.
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// Semantic or text label, if present.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Background color sampled on Frame 0 (`t = 0ms`).
    pub fn frame0_bg(&self) -> Color {
        self.frame0_bg
    }

    /// Expected settled or target-reference background color.
    pub fn expected_bg(&self) -> Color {
        self.expected_bg
    }

    /// Resolved foreground color (`UiTree::node_foreground`) sampled on Frame 0.
    pub fn frame0_text(&self) -> Color {
        self.frame0_text
    }

    /// Expected settled or target-reference foreground color.
    pub fn expected_text(&self) -> Color {
        self.expected_text
    }

    /// Border color sampled on Frame 0.
    pub fn frame0_border(&self) -> Color {
        self.frame0_border
    }

    /// Expected settled or target-reference border color.
    pub fn expected_border(&self) -> Color {
        self.expected_border
    }

    /// Maximum decoration channel delta (ring, shadows, border sides, gradients).
    pub fn decoration_delta(&self) -> f32 {
        self.decoration_delta
    }

    /// Maximum RGBA channel delta observed across Frame 0, intermediate frames, and settled state.
    pub fn max_channel_delta(&self) -> f32 {
        self.max_channel_delta
    }

    /// Returns `true` when this node's final palette actually differed from its pre-trigger state.
    pub fn changed_from_initial(&self) -> bool {
        self.changed_from_initial
    }
}

/// Summary of an atomic appearance-snap verification across target nodes.
#[derive(Debug, Clone, PartialEq)]
pub struct AppearanceSnapReport {
    samples: Vec<AppearanceColorSample>,
    max_channel_delta: f32,
    changed_nodes: usize,
    reference_verified: bool,
    require_color_change: bool,
    violations: Vec<AppearanceColorSample>,
}

impl AppearanceSnapReport {
    /// Per-node appearance comparison samples.
    pub fn samples(&self) -> &[AppearanceColorSample] {
        &self.samples
    }

    /// Largest channel delta observed across all inspected nodes and timestamps.
    pub fn max_channel_delta(&self) -> f32 {
        self.max_channel_delta
    }

    /// Number of target nodes whose settled palette actually changed from the pre-trigger state.
    pub fn changed_nodes(&self) -> usize {
        self.changed_nodes
    }

    /// Returns `true` when targets were verified against an independently mounted reference scene.
    pub fn is_reference_verified(&self) -> bool {
        self.reference_verified
    }

    /// Nodes whose Frame 0 or intermediate colors diverged from the expected target palette.
    pub fn violations(&self) -> &[AppearanceColorSample] {
        &self.violations
    }

    /// Returns `true` when every target node snapped to its expected target palette on Frame 0
    /// and (when required) at least one node actually transitioned from the initial theme.
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty() && (!self.require_color_change || self.changed_nodes > 0)
    }

    /// Formats per-node Frame 0 vs expected color deltas for failure output.
    pub fn format_diagnostics(&self) -> String {
        let mut out = format!(
            "AppearanceSnapReport (max_channel_delta={:.6}, nodes={}, changed_nodes={}, reference_verified={}, violations={}):\n",
            self.max_channel_delta,
            self.samples.len(),
            self.changed_nodes,
            self.reference_verified,
            self.violations.len()
        );
        if self.require_color_change && self.changed_nodes == 0 {
            let _ = writeln!(
                out,
                "  - NO-OP APPEARANCE TRIGGER: 0 of {} target nodes changed color from the pre-trigger state",
                self.samples.len()
            );
        }
        for sample in &self.violations {
            let _ = writeln!(
                out,
                "  - node={:?} key={:?} label={:?} delta={:.6} deco_delta={:.6}\n      bg:     frame0={:?} vs expected={:?}\n      text:   frame0={:?} vs expected={:?}\n      border: frame0={:?} vs expected={:?}",
                sample.node,
                sample.key,
                sample.label,
                sample.max_channel_delta,
                sample.decoration_delta,
                sample.frame0_bg,
                sample.expected_bg,
                sample.frame0_text,
                sample.expected_text,
                sample.frame0_border,
                sample.expected_border,
            );
        }
        out
    }
}

/// Pillar 1 oracle: samples non-settled intermediate frames (`[0ms, 16ms, 40ms, 120ms]` + settled)
/// to enforce zero translucent ghost-bleed on opaque overlays and atomic Frame 0 appearance snaps.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TemporalCraftOracle {
    /// Cumulative timestamps (in milliseconds after trigger) sampled prior to settling.
    pub samples_ms: Vec<u64>,
    /// Minimum required effective opacity for opaque floating overlay panels.
    pub min_overlay_opacity: f32,
    /// Maximum allowed RGBA channel delta between `t = 0ms` and intermediate/settled/reference frames.
    pub max_snap_channel_delta: f32,
    /// Require at least one inspected node to actually change color after the appearance trigger.
    pub require_color_change: bool,
    /// Frame cap passed to [`FretTester::settle`] when settling after intermediate samples.
    pub max_settle_frames: usize,
}

impl Default for TemporalCraftOracle {
    fn default() -> Self {
        Self {
            samples_ms: DEFAULT_TEMPORAL_SAMPLES_MS.to_vec(),
            min_overlay_opacity: DEFAULT_MIN_OVERLAY_OPACITY,
            max_snap_channel_delta: DEFAULT_MAX_SNAP_CHANNEL_DELTA,
            require_color_change: true,
            max_settle_frames: 240,
        }
    }
}

impl TemporalCraftOracle {
    /// Creates a temporal check with the default sample times and tolerances.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets cumulative sample times in milliseconds after the trigger.
    pub fn with_samples_ms(mut self, samples_ms: impl Into<Vec<u64>>) -> Self {
        self.samples_ms = samples_ms.into();
        self
    }

    /// Sets the minimum effective opacity for opaque panels.
    pub fn with_min_overlay_opacity(mut self, min_overlay_opacity: f32) -> Self {
        self.min_overlay_opacity = min_overlay_opacity;
        self
    }

    /// Sets the largest permitted per-channel change after the initial frame.
    pub fn with_max_snap_channel_delta(mut self, max_snap_channel_delta: f32) -> Self {
        self.max_snap_channel_delta = max_snap_channel_delta;
        self
    }

    /// Requires an observable color change when enabled.
    pub fn with_require_color_change(mut self, require_color_change: bool) -> Self {
        self.require_color_change = require_color_change;
        self
    }

    /// Samples an overlay panel resolved through `panel_finder` at every configured timestamp
    /// plus `settled`, inspecting BOTH the matched presentation wrapper and any inner occluding
    /// surface panel without being fooled by transparent border wrappers or decorative icons.
    pub fn sample_overlay_enter(
        &self,
        ui: &mut FretTester,
        panel_finder: &Finder<'_>,
    ) -> Result<OpaqueOverlayReport, String> {
        let schedule = normalized_schedule(&self.samples_ms);
        let mut samples = Vec::with_capacity(schedule.len() + 1);
        let mut violations = Vec::new();
        let mut min_opacity = 1.0_f32;
        let mut prev_ms = 0u64;

        for target_ms in schedule {
            let delta_ms = target_ms.saturating_sub(prev_ms);
            prev_ms = target_ms;
            ui.pump(Duration::from_millis(delta_ms))
                .map_err(|err| format!("pump at t={target_ms}ms failed: {err}"))?;
            let wrapper = resolve_single_panel(ui, panel_finder, target_ms)?;
            let panel = resolve_overlay_panel(ui, wrapper);
            let sample = capture_overlay_opacity_sample(ui, wrapper, panel, target_ms, false);
            min_opacity = min_opacity.min(sample.effective_opacity);
            if !sample.painted || sample.effective_opacity < self.min_overlay_opacity {
                violations.push(sample.clone());
            }
            samples.push(sample);
        }

        let settled_frame = settle_bounded(ui, self.max_settle_frames)
            .map_err(|err| format!("settle failed after overlay enter: {err}"))?;
        let wrapper = resolve_single_panel(ui, panel_finder, prev_ms)?;
        let panel = resolve_overlay_panel(ui, wrapper);
        let settled_ms = u64::try_from(settled_frame.elapsed.as_millis()).unwrap_or(u64::MAX);
        let settled_sample = capture_overlay_opacity_sample(ui, wrapper, panel, settled_ms, true);
        min_opacity = min_opacity.min(settled_sample.effective_opacity);
        if !settled_sample.painted || settled_sample.effective_opacity < self.min_overlay_opacity {
            violations.push(settled_sample.clone());
        }
        samples.push(settled_sample);

        Ok(OpaqueOverlayReport {
            samples,
            min_opacity,
            violations,
        })
    }

    /// Samples a known wrapper/layer [`NodeId`] across every configured timestamp plus `settled`.
    pub fn sample_overlay_enter_node(
        &self,
        ui: &mut FretTester,
        wrapper: NodeId,
    ) -> Result<OpaqueOverlayReport, String> {
        let schedule = normalized_schedule(&self.samples_ms);
        let mut samples = Vec::with_capacity(schedule.len() + 1);
        let mut violations = Vec::new();
        let mut min_opacity = 1.0_f32;
        let mut prev_ms = 0u64;

        for target_ms in schedule {
            let delta_ms = target_ms.saturating_sub(prev_ms);
            prev_ms = target_ms;
            ui.pump(Duration::from_millis(delta_ms))
                .map_err(|err| format!("pump at t={target_ms}ms failed: {err}"))?;
            let panel = resolve_overlay_panel(ui, wrapper);
            let sample = capture_overlay_opacity_sample(ui, wrapper, panel, target_ms, false);
            min_opacity = min_opacity.min(sample.effective_opacity);
            if !sample.painted || sample.effective_opacity < self.min_overlay_opacity {
                violations.push(sample.clone());
            }
            samples.push(sample);
        }

        let settled_frame = settle_bounded(ui, self.max_settle_frames)
            .map_err(|err| format!("settle failed after overlay enter: {err}"))?;
        let panel = resolve_overlay_panel(ui, wrapper);
        let settled_ms = u64::try_from(settled_frame.elapsed.as_millis()).unwrap_or(u64::MAX);
        let settled_sample = capture_overlay_opacity_sample(ui, wrapper, panel, settled_ms, true);
        min_opacity = min_opacity.min(settled_sample.effective_opacity);
        if !settled_sample.painted || settled_sample.effective_opacity < self.min_overlay_opacity {
            violations.push(settled_sample.clone());
        }
        samples.push(settled_sample);

        Ok(OpaqueOverlayReport {
            samples,
            min_opacity,
            violations,
        })
    }

    /// Triggers an appearance change, captures Frame 0 (`t = 0ms`) palette colors (background,
    /// resolved `node_foreground`, border, and decoration) on `target_nodes`, steps intermediate
    /// frames plus `settled`, and verifies that at least one target node actually changed color
    /// with zero mid-transition interpolation.
    pub fn sample_atomic_appearance_snap(
        &self,
        ui: &mut FretTester,
        target_nodes: &[NodeId],
        trigger: impl FnOnce(&mut FretTester),
    ) -> Result<AppearanceSnapReport, String> {
        self.sample_appearance_snap_internal(ui, None, target_nodes, trigger)
    }

    /// Triggers an appearance change and verifies Frame 0, intermediate frames, and settled colors
    /// directly against an independently mounted `reference` scene in the target theme.
    pub fn sample_atomic_appearance_snap_against_reference(
        &self,
        ui: &mut FretTester,
        reference: &FretTester,
        node_pairs: &[(NodeId, NodeId)],
        trigger: impl FnOnce(&mut FretTester),
    ) -> Result<AppearanceSnapReport, String> {
        let live_nodes: Vec<NodeId> = node_pairs.iter().map(|&(live, _)| live).collect();
        let ref_palettes: Vec<NodePalette> = node_pairs
            .iter()
            .map(|&(_, ref_node)| {
                capture_node_palette(&reference.tree, ref_node).ok_or_else(|| {
                    format!("reference node {ref_node:?} missing style in target theme")
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        self.sample_appearance_snap_internal(ui, Some(&ref_palettes), &live_nodes, trigger)
    }

    fn sample_appearance_snap_internal(
        &self,
        ui: &mut FretTester,
        reference_palettes: Option<&[NodePalette]>,
        target_nodes: &[NodeId],
        trigger: impl FnOnce(&mut FretTester),
    ) -> Result<AppearanceSnapReport, String> {
        if target_nodes.is_empty() {
            return Err("assert_atomic_appearance_snap requires at least one target node".into());
        }

        let initial_palettes: Vec<NodePalette> = target_nodes
            .iter()
            .map(|&node| {
                capture_node_palette(&ui.tree, node).ok_or_else(|| {
                    format!("target node {node:?} missing style before appearance trigger")
                })
            })
            .collect::<Result<Vec<_>, String>>()?;

        trigger(ui);
        ui.pump(Duration::ZERO)
            .map_err(|err| format!("pump at t=0ms failed: {err}"))?;

        let frame0_palettes: Vec<NodePalette> = target_nodes
            .iter()
            .map(|&node| {
                capture_node_palette(&ui.tree, node)
                    .ok_or_else(|| format!("target node {node:?} missing style at t=0ms"))
            })
            .collect::<Result<Vec<_>, String>>()?;

        let mut intermediate_snapshots: Vec<Vec<NodePalette>> = Vec::new();
        let schedule = normalized_schedule(&self.samples_ms);
        let mut prev_ms = 0u64;
        for target_ms in schedule {
            if target_ms == 0 {
                continue;
            }
            let delta_ms = target_ms.saturating_sub(prev_ms);
            prev_ms = target_ms;
            ui.pump(Duration::from_millis(delta_ms))
                .map_err(|err| format!("pump at t={target_ms}ms failed: {err}"))?;
            let mut step_palettes = Vec::with_capacity(target_nodes.len());
            for &node in target_nodes {
                let palette = capture_node_palette(&ui.tree, node).ok_or_else(|| {
                    format!("target node {node:?} missing style at t={target_ms}ms")
                })?;
                step_palettes.push(palette);
            }
            intermediate_snapshots.push(step_palettes);
        }

        let _ = settle_bounded(ui, self.max_settle_frames)
            .map_err(|err| format!("settle failed after appearance trigger: {err}"))?;

        let mut samples = Vec::with_capacity(target_nodes.len());
        let mut violations = Vec::new();
        let mut max_channel_delta = 0.0_f32;
        let mut changed_nodes = 0usize;

        for (index, &node) in target_nodes.iter().enumerate() {
            let settled = capture_node_palette(&ui.tree, node)
                .ok_or_else(|| format!("target node {node:?} missing style after settle"))?;
            let expected = reference_palettes
                .map(|refs| &refs[index])
                .unwrap_or(&settled);
            let frame0 = &frame0_palettes[index];
            let initial = &initial_palettes[index];

            let (frame0_delta, mut deco_delta) = palette_delta_parts(frame0, expected);
            let mut node_delta = frame0_delta;
            for step_palettes in &intermediate_snapshots {
                let (step_delta, step_deco) = palette_delta_parts(&step_palettes[index], expected);
                node_delta = node_delta.max(step_delta);
                deco_delta = deco_delta.max(step_deco);
            }
            let (settled_delta, settled_deco) = palette_delta_parts(&settled, expected);
            node_delta = node_delta.max(settled_delta);
            deco_delta = deco_delta.max(settled_deco);

            let (initial_delta, _) = palette_delta_parts(initial, &settled);
            let changed_from_initial = initial_delta > 1e-4;
            if changed_from_initial {
                changed_nodes += 1;
            }
            max_channel_delta = max_channel_delta.max(node_delta);

            let sample = AppearanceColorSample {
                node,
                key: ui.tree.key(node).map(str::to_owned),
                label: node_label(&ui.tree, node),
                frame0_bg: frame0.bg,
                expected_bg: expected.bg,
                frame0_text: frame0.foreground,
                expected_text: expected.foreground,
                frame0_border: frame0.border,
                expected_border: expected.border,
                decoration_delta: deco_delta,
                max_channel_delta: node_delta,
                changed_from_initial,
            };
            if node_delta > self.max_snap_channel_delta {
                violations.push(sample.clone());
            }
            samples.push(sample);
        }

        Ok(AppearanceSnapReport {
            samples,
            max_channel_delta,
            changed_nodes,
            reference_verified: reference_palettes.is_some(),
            require_color_change: self.require_color_change,
            violations,
        })
    }

    /// Asserts that an opening overlay panel maintains effective `opacity >= 0.99` at every
    /// timestamp in `samples_ms` and when settled.
    #[track_caller]
    pub fn assert_opaque_overlay_enter(
        ui: &mut FretTester,
        panel_finder: &Finder<'_>,
        samples_ms: &[u64],
    ) -> OpaqueOverlayReport {
        let oracle = Self::default().with_samples_ms(if samples_ms.is_empty() {
            DEFAULT_TEMPORAL_SAMPLES_MS.to_vec()
        } else {
            samples_ms.to_vec()
        });
        let report = oracle
            .sample_overlay_enter(ui, panel_finder)
            .unwrap_or_else(|err| panic!("TemporalCraftOracle overlay enter error: {err}"));
        assert!(
            report.is_clean(),
            "TemporalCraftOracle detected translucent overlay enter:\n{}",
            report.format_diagnostics()
        );
        report
    }

    /// Asserts that `target_nodes` reach their exact settled background/foreground/border/decoration
    /// colors on Frame 0 (`t = 0ms`) immediately after `trigger` with zero mid-transition
    /// interpolation and at least one real color transition.
    #[track_caller]
    pub fn assert_atomic_appearance_snap(
        ui: &mut FretTester,
        target_nodes: &[NodeId],
        trigger: impl FnOnce(&mut FretTester),
    ) -> AppearanceSnapReport {
        let oracle = Self::default();
        let report = oracle
            .sample_atomic_appearance_snap(ui, target_nodes, trigger)
            .unwrap_or_else(|err| panic!("TemporalCraftOracle appearance snap error: {err}"));
        assert!(
            report.is_clean(),
            "TemporalCraftOracle detected appearance snap failure:\n{}",
            report.format_diagnostics()
        );
        report
    }

    /// Asserts that `node_pairs` snap directly to the independently mounted `reference` theme on
    /// Frame 0 (`t = 0ms`) with zero interpolation and at least one real color transition.
    #[track_caller]
    pub fn assert_atomic_appearance_snap_against_reference(
        ui: &mut FretTester,
        reference: &FretTester,
        node_pairs: &[(NodeId, NodeId)],
        trigger: impl FnOnce(&mut FretTester),
    ) -> AppearanceSnapReport {
        let oracle = Self::default();
        let report = oracle
            .sample_atomic_appearance_snap_against_reference(ui, reference, node_pairs, trigger)
            .unwrap_or_else(|err| panic!("TemporalCraftOracle reference snap error: {err}"));
        assert!(
            report.is_clean(),
            "TemporalCraftOracle detected reference appearance snap failure:\n{}",
            report.format_diagnostics()
        );
        report
    }
}

/// Convenience wrapper for [`TemporalCraftOracle::assert_opaque_overlay_enter`].
#[track_caller]
pub fn assert_opaque_overlay_enter(
    ui: &mut FretTester,
    panel_finder: &Finder<'_>,
    samples_ms: &[u64],
) -> OpaqueOverlayReport {
    TemporalCraftOracle::assert_opaque_overlay_enter(ui, panel_finder, samples_ms)
}

/// Convenience wrapper for [`TemporalCraftOracle::assert_atomic_appearance_snap`].
#[track_caller]
pub fn assert_atomic_appearance_snap(
    ui: &mut FretTester,
    target_nodes: &[NodeId],
    trigger: impl FnOnce(&mut FretTester),
) -> AppearanceSnapReport {
    TemporalCraftOracle::assert_atomic_appearance_snap(ui, target_nodes, trigger)
}

/// Convenience wrapper for [`TemporalCraftOracle::assert_atomic_appearance_snap_against_reference`].
#[track_caller]
pub fn assert_atomic_appearance_snap_against_reference(
    ui: &mut FretTester,
    reference: &FretTester,
    node_pairs: &[(NodeId, NodeId)],
    trigger: impl FnOnce(&mut FretTester),
) -> AppearanceSnapReport {
    TemporalCraftOracle::assert_atomic_appearance_snap_against_reference(
        ui, reference, node_pairs, trigger,
    )
}

/// Computes the effective painted opacity of `id`, multiplying ancestor opacities up to its
/// enclosing layer root (matching Fret's paint order).
pub fn effective_node_opacity(tree: &UiTree, id: NodeId) -> f32 {
    let mut opacity = 1.0_f32;
    let mut current = Some(id);
    while let Some(node) = current {
        let local = tree
            .style(node)
            .map_or(1.0, |style| clamp_opacity(style.opacity));
        opacity *= local;
        if opacity <= 0.0 || tree.layers().is_layer_root(node) {
            break;
        }
        current = tree.parent(node);
    }
    clamp_opacity(opacity)
}

/// Computes the visible rectangle of `node` clipped against the surface viewport, every clipping
/// ancestor along its active clip axes, and any enclosing local portal panel surface clip.
pub fn effective_visible_rect(tree: &UiTree, node: NodeId, viewport: [f32; 2]) -> Option<Rect> {
    if !tree.is_painted(node) || ancestor_placement_hidden(tree, node) {
        return None;
    }
    let bounds = tree.visual_bounds(node)?;
    if !has_area(bounds) {
        return None;
    }
    let mut rect = bounds.intersection(Rect::new(0.0, 0.0, viewport[0], viewport[1]))?;
    let mut current = node;
    while !tree.layers().is_layer_root(current) {
        let Some(parent) = tree.parent(current) else {
            break;
        };
        let axes = tree.clip_axes(parent);
        if axes != [false; 2] {
            let clip = tree.layout_box_model(parent).and_then(|boxes| {
                let border = boxes.border();
                let padding = boxes.padding();
                tree.visual_rect(
                    parent,
                    Rect::new(
                        padding.x - border.x,
                        padding.y - border.y,
                        padding.width,
                        padding.height,
                    ),
                )
            })?;
            let mut axis_clip = clip;
            if !axes[0] {
                axis_clip.x = rect.x;
                axis_clip.width = rect.width;
            }
            if !axes[1] {
                axis_clip.y = rect.y;
                axis_clip.height = rect.height;
            }
            rect = rect.intersection(axis_clip)?;
        }
        current = parent;
    }
    if let Some(portal_clip) = tree.portal_panel_surface_clip(current) {
        rect = rect.intersection(portal_clip)?;
    }
    has_area(rect).then_some(rect)
}

// ---------------------------------------------------------------------------
// Pillar 2 — SingleFocusOracle
// ---------------------------------------------------------------------------

/// Visual mechanism through which a node paints a focus-ring indicator.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FocusRingKind {
    /// Focus indicator painted as an outline.
    OutlineRing {
        /// Outline thickness in logical units.
        width: f32,
        /// Distance of the outline from the node edge.
        offset: f32,
        /// Resolved outline paint.
        color: Color,
    },
    /// Focus indicator painted as an inset shadow.
    InsetShadowRing {
        /// Extent of the inset shadow in logical units.
        spread: f32,
        /// Shadow blur radius in logical units.
        blur: f32,
        /// Resolved shadow paint.
        color: Color,
    },
}

/// One painted focus-ring indicator observed on an inspected node.
#[derive(Debug, Clone, PartialEq)]
pub struct FocusRingHit {
    node: NodeId,
    key: Option<String>,
    label: Option<String>,
    role: SemanticsRole,
    pseudo_state: PseudoState,
    bounds: Rect,
    kind: FocusRingKind,
    layer_root: Option<NodeId>,
    node_high_contrast: bool,
}

impl FocusRingHit {
    /// Returns the node painting this indicator.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Returns the ring owner’s authored key when present.
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// Returns the accessible label of the ring owner.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Returns the owner’s semantic role.
    pub fn role(&self) -> SemanticsRole {
        self.role
    }

    /// Returns the state bits observed when the ring was detected.
    pub fn pseudo_state(&self) -> PseudoState {
        self.pseudo_state
    }

    /// Returns the inspected node’s logical bounds.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Returns the paint mechanism and measured ring properties.
    pub fn kind(&self) -> FocusRingKind {
        self.kind
    }

    /// Returns the containing layer root when available.
    pub fn layer_root(&self) -> Option<NodeId> {
        self.layer_root
    }

    /// Whether the ring owner uses high-contrast presentation.
    pub fn is_node_high_contrast(&self) -> bool {
        self.node_high_contrast
    }
}

/// Per-seat keyboard/gamepad focus ownership captured by [`SingleFocusOracle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatFocusSnapshot {
    seat: SeatId,
    focused: Option<NodeId>,
    focused_nodes: Vec<NodeId>,
}

impl SeatFocusSnapshot {
    /// Returns the input seat whose focus was inspected.
    pub fn seat(&self) -> SeatId {
        self.seat
    }

    /// Returns the focus owner reported for this seat.
    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    /// Returns nodes carrying focus for this seat at inspection time.
    pub fn focused_nodes(&self) -> &[NodeId] {
        &self.focused_nodes
    }
}

/// Result of inspecting global keyboard focus and painted focus rings across all active layers.
#[derive(Debug, Clone, PartialEq)]
pub struct SingleFocusReport {
    focused: Option<NodeId>,
    focused_nodes: Vec<NodeId>,
    seat_focuses: Vec<SeatFocusSnapshot>,
    ring_hits: Vec<FocusRingHit>,
    high_contrast: bool,
    max_focused_nodes: usize,
    allow_multiple_rings_in_high_contrast: bool,
}

impl SingleFocusReport {
    /// Primary seat (`SeatId::PRIMARY`) focus target, if any.
    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    /// Nodes holding `PseudoState::FOCUSED` on the primary seat (or orphaned outside known seats).
    pub fn focused_nodes(&self) -> &[NodeId] {
        &self.focused_nodes
    }

    /// Per-seat focus snapshots across primary and secondary seats.
    pub fn seat_focuses(&self) -> &[SeatFocusSnapshot] {
        &self.seat_focuses
    }

    /// Every painted focus-ring indicator (outline or inset ring) observed across all active layers.
    pub fn ring_hits(&self) -> &[FocusRingHit] {
        &self.ring_hits
    }

    /// Whether the inspected surface was evaluated in High Contrast mode.
    pub fn is_high_contrast(&self) -> bool {
        self.high_contrast
    }

    /// Returns `true` when every seat holds `<= max_focused_nodes` and painted focus rings obey
    /// single-focus uniqueness across non-High-Contrast nodes (allowing at most 1 ring per active
    /// focused seat and never >1 ring on the same non-HC node).
    pub fn is_clean(&self) -> bool {
        let primary_ok = self.focused_nodes.len() <= self.max_focused_nodes;
        let seats_ok = self
            .seat_focuses
            .iter()
            .all(|seat| seat.focused_nodes.len() <= self.max_focused_nodes);
        if !primary_ok || !seats_ok {
            return false;
        }
        let non_hc_hits: Vec<&FocusRingHit> = self
            .ring_hits
            .iter()
            .filter(|hit| {
                !(self.allow_multiple_rings_in_high_contrast
                    && (self.high_contrast || hit.node_high_contrast))
            })
            .collect();
        if non_hc_hits.is_empty() {
            return true;
        }
        // A single non-High-Contrast node must never paint multiple focus rings simultaneously
        // (e.g., both an outline ring and an inset-shadow focus stroke).
        let mut counts_by_node: BTreeMap<NodeId, usize> = BTreeMap::new();
        for hit in &non_hc_hits {
            *counts_by_node.entry(hit.node).or_default() += 1;
        }
        if counts_by_node.values().any(|&count| count > 1) {
            return false;
        }
        let active_seats = self
            .seat_focuses
            .iter()
            .filter(|seat| seat.focused.is_some())
            .count()
            .max(1);
        non_hc_hits.len() <= active_seats
    }

    /// Formats a detailed diagnostic enumerating every focused seat and painted focus ring.
    pub fn format_diagnostics(&self) -> String {
        let mut out = format!(
            "SingleFocusReport (high_contrast={}, focused={:?}, primary_focused_nodes={}, seats={}, ring_hits={}):\n",
            self.high_contrast,
            self.focused,
            self.focused_nodes.len(),
            self.seat_focuses.len(),
            self.ring_hits.len()
        );
        if self.focused_nodes.len() > self.max_focused_nodes {
            let _ = writeln!(
                out,
                "  Primary focused nodes (> {}):",
                self.max_focused_nodes
            );
            for &node in &self.focused_nodes {
                let _ = writeln!(out, "    - {node:?}");
            }
        }
        for seat in &self.seat_focuses {
            if seat.focused_nodes.len() > self.max_focused_nodes {
                let _ = writeln!(
                    out,
                    "  Seat {:?} focused nodes (> {}): {:?}",
                    seat.seat, self.max_focused_nodes, seat.focused_nodes
                );
            }
        }
        if !self.ring_hits.is_empty() {
            let _ = writeln!(out, "  Painted focus rings:");
            for hit in &self.ring_hits {
                let _ = writeln!(
                    out,
                    "    - node={:?} key={:?} label={:?} role={:?} state={:?} layer={:?} hc={} bounds={:?} kind={:?}",
                    hit.node,
                    hit.key,
                    hit.label,
                    hit.role,
                    hit.pseudo_state,
                    hit.layer_root,
                    hit.node_high_contrast,
                    hit.bounds,
                    hit.kind,
                );
            }
        }
        out
    }
}

/// Pillar 2 oracle: enforces per-seat keyboard focus uniqueness and at most one simultaneously
/// painted focus-ring visual per active seat across all surfaces and layers in non-High-Contrast themes.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SingleFocusOracle {
    /// Minimum inset box-shadow spread (logical px) treated as a focus-ring stroke.
    pub min_inset_spread: f32,
    /// Maximum inset box-shadow blur radius (logical px) treated as a crisp ring stroke.
    pub max_inset_blur: f32,
    /// Minimum alpha required for a ring or inset stroke to count as visible.
    /// Defaults to `0.15` so valid low-alpha rings (e.g., App Light `0.20` invalid halo) are detected.
    pub min_ring_alpha: f32,
    /// Minimum sRGB chroma (`max(r,g,b) - min(r,g,b)`) used to separate chromatic focus/accent
    /// inset strokes on unfocused nodes from subtle neutral inner dividers.
    pub min_accent_chroma: f32,
    /// Maximum simultaneously focused nodes allowed per seat (default `1`).
    pub max_focused_nodes: usize,
    /// When `true`, allows dual focus/active indicators in High Contrast themes.
    pub allow_multiple_rings_in_high_contrast: bool,
}

impl Default for SingleFocusOracle {
    fn default() -> Self {
        Self {
            min_inset_spread: 1.5,
            max_inset_blur: 1.5,
            min_ring_alpha: 0.15,
            min_accent_chroma: 0.12,
            max_focused_nodes: 1,
            allow_multiple_rings_in_high_contrast: true,
        }
    }
}

impl SingleFocusOracle {
    /// Creates the default focus ownership and ring check.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inspects every painted node across active surfaces and layers using the surface's
    /// environment and root theme high-contrast flags.
    pub fn inspect(&self, ui: &FretTester) -> SingleFocusReport {
        let high_contrast =
            ui.environment().high_contrast || ui.tree.theme_high_contrast(ui.root());
        self.inspect_with_high_contrast(ui, high_contrast)
    }

    /// Inspects every painted node with an explicit `high_contrast` override combined with
    /// the surface environment and node theme context.
    pub fn inspect_with_high_contrast(
        &self,
        ui: &FretTester,
        high_contrast: bool,
    ) -> SingleFocusReport {
        let snapshot = ui.snapshot();
        self.inspect_snapshot_with_high_contrast(ui, &snapshot, high_contrast)
    }

    fn inspect_snapshot_with_high_contrast(
        &self,
        ui: &FretTester,
        snapshot: &UiSnapshot,
        high_contrast: bool,
    ) -> SingleFocusReport {
        let viewport = ui.viewport().size();
        let effective_hc = high_contrast
            || ui.environment().high_contrast
            || ui.tree.theme_high_contrast(ui.root());
        let primary_focused = ui.tree.focused_for_seat(SeatId::PRIMARY);

        // Collect per-seat focus ownership first so secondary seats (e.g. player-two gamepad in
        // Game HUD stories) are tracked separately from primary keyboard focus.
        let mut seat_targets: BTreeMap<SeatId, NodeId> = BTreeMap::new();
        let mut secondary_focused_nodes: BTreeSet<NodeId> = BTreeSet::new();
        for (seat, target) in ui.tree.focused_seats() {
            seat_targets.insert(seat, target);
            if seat != SeatId::PRIMARY {
                secondary_focused_nodes.insert(target);
            }
        }

        let mut primary_focused_nodes = Vec::new();
        for node in snapshot.nodes() {
            if node.state().contains(PseudoState::FOCUSED)
                && !secondary_focused_nodes.contains(&node.id())
            {
                primary_focused_nodes.push(node.id());
            }
        }
        if let Some(primary) = primary_focused
            && !primary_focused_nodes.contains(&primary)
        {
            primary_focused_nodes.push(primary);
        }

        let mut seat_focuses = Vec::new();
        seat_focuses.push(SeatFocusSnapshot {
            seat: SeatId::PRIMARY,
            focused: primary_focused,
            focused_nodes: primary_focused_nodes.clone(),
        });
        for (&seat, &target) in &seat_targets {
            if seat == SeatId::PRIMARY {
                continue;
            }
            seat_focuses.push(SeatFocusSnapshot {
                seat,
                focused: Some(target),
                focused_nodes: vec![target],
            });
        }

        let mut ring_hits = Vec::new();
        for id in ui.tree.node_ids() {
            if !ui.tree.is_painted(id) || ancestor_placement_hidden(&ui.tree, id) {
                continue;
            }
            if effective_node_opacity(&ui.tree, id) <= 0.01 {
                continue;
            }
            let Some(visible_bounds) = effective_visible_rect(&ui.tree, id, viewport) else {
                continue;
            };
            let Some(style) = ui.tree.style(id) else {
                continue;
            };
            let Some(decoration) = style.decoration.as_ref() else {
                continue;
            };
            let pseudo_state = ui.tree.pseudo_state(id);
            let semantics = ui.tree.semantic_node(id);
            let role = semantics
                .as_ref()
                .map_or(SemanticsRole::Auto, |sem| sem.role);
            let focusable = semantics
                .as_ref()
                .is_some_and(|sem| sem.flags.contains(SemanticsFlags::FOCUSABLE));
            let focus_or_active = pseudo_state.intersects(
                PseudoState::FOCUSED
                    | PseudoState::FOCUS_VISIBLE
                    | PseudoState::FOCUS_VISIBLE_WITHIN
                    | PseudoState::ACTIVE,
            );
            let layer_root = enclosing_layer_root(&ui.tree, id);
            let node_high_contrast = effective_hc || ui.tree.theme_high_contrast(id);
            let key = ui.tree.key(id).map(str::to_owned);
            let label = node_label(&ui.tree, id);

            // 1. Collect visible outline focus ring (never broadly exempting gray/achromatic rings,
            //    since real App Light/Dark focus rings are neutral gray #A1A1A1 / #737373).
            if decoration.ring_width > 0.0
                && decoration.ring_color.a >= self.min_ring_alpha
                && !is_static_decorative_outline(
                    ui,
                    OutlineExemptInput {
                        id,
                        role,
                        focusable,
                        focus_or_active,
                        style: &style,
                        bounds: visible_bounds,
                        decoration,
                        min_accent_chroma: self.min_accent_chroma,
                    },
                )
            {
                ring_hits.push(FocusRingHit {
                    node: id,
                    key: key.clone(),
                    label: label.clone(),
                    role,
                    pseudo_state,
                    bounds: visible_bounds,
                    kind: FocusRingKind::OutlineRing {
                        width: decoration.ring_width,
                        offset: decoration.ring_offset,
                        color: decoration.ring_color,
                    },
                    layer_root,
                    node_high_contrast,
                });
            }

            // 2. Independently collect ALL visible inset-shadow focus rings on the same node
            //    (do not collapse an outline + inset shadow on one node via `.or_else`).
            for shadow in &decoration.shadows {
                let is_ring_shape = shadow.inset()
                    && shadow.spread() >= self.min_inset_spread
                    && shadow.blur() <= self.max_inset_blur
                    && shadow.color().a >= self.min_ring_alpha;
                if !is_ring_shape {
                    continue;
                }
                let counts_as_ring = focus_or_active
                    || is_chromatic_accent(shadow.color(), self.min_accent_chroma)
                    || (focusable && shadow.spread() >= 2.0);
                if counts_as_ring {
                    ring_hits.push(FocusRingHit {
                        node: id,
                        key: key.clone(),
                        label: label.clone(),
                        role,
                        pseudo_state,
                        bounds: visible_bounds,
                        kind: FocusRingKind::InsetShadowRing {
                            spread: shadow.spread(),
                            blur: shadow.blur(),
                            color: shadow.color(),
                        },
                        layer_root,
                        node_high_contrast,
                    });
                }
            }
        }

        SingleFocusReport {
            focused: primary_focused,
            focused_nodes: primary_focused_nodes,
            seat_focuses,
            ring_hits,
            high_contrast: effective_hc,
            max_focused_nodes: self.max_focused_nodes,
            allow_multiple_rings_in_high_contrast: self.allow_multiple_rings_in_high_contrast,
        }
    }

    /// Asserts focus uniqueness and single painted focus ring across active layers.
    #[track_caller]
    pub fn assert_unique(&self, ui: &FretTester) -> SingleFocusReport {
        let report = self.inspect(ui);
        assert!(
            report.is_clean(),
            "SingleFocusOracle violation:\n{}",
            report.format_diagnostics()
        );
        report
    }

    /// Asserts focus uniqueness with an explicit `high_contrast` override.
    #[track_caller]
    pub fn assert_unique_with_high_contrast(
        &self,
        ui: &FretTester,
        high_contrast: bool,
    ) -> SingleFocusReport {
        let report = self.inspect_with_high_contrast(ui, high_contrast);
        assert!(
            report.is_clean(),
            "SingleFocusOracle violation:\n{}",
            report.format_diagnostics()
        );
        report
    }
}

// ---------------------------------------------------------------------------
// Pillar 3A — ZeroSpuriousScrollOracle & ZeroFlushClipOracle
// ---------------------------------------------------------------------------

/// Axis reported by [`ZeroSpuriousScrollOracle`] and [`ZeroFlushClipOracle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScrollOracleAxis {
    /// Horizontal scrolling or clipping.
    X,
    /// Vertical scrolling or clipping.
    Y,
}

impl ScrollOracleAxis {
    fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
        }
    }

    /// Lowercase axis tag (`"x"` or `"y"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
        }
    }
}

/// One spurious scroll or overscroll-bounce violation detected on an uncapped adaptive container.
#[derive(Debug, Clone, PartialEq)]
pub struct SpuriousScrollViolation {
    scale_factor: f32,
    scroll_view: NodeId,
    scroll_key: Option<String>,
    scroll_path: String,
    container: NodeId,
    container_key: Option<String>,
    container_path: String,
    overlay_context: String,
    axis: ScrollOracleAxis,
    resolved_extent: f32,
    max_extent: f32,
    scroll_limit: [f32; 2],
    scroll_offset: [f32; 2],
    visual_scroll_offset: [f32; 2],
}

impl SpuriousScrollViolation {
    /// Returns physical pixels per logical unit at detection time.
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Returns the scroll node that exhibited unintended movement or range.
    pub fn scroll_view(&self) -> NodeId {
        self.scroll_view
    }

    /// Returns the scroll node’s authored key if present.
    pub fn scroll_key(&self) -> Option<&str> {
        self.scroll_key.as_deref()
    }

    /// Returns the diagnostic path to the scroll node.
    pub fn scroll_path(&self) -> &str {
        &self.scroll_path
    }

    /// Returns the adaptive container measured against its cap.
    pub fn container(&self) -> NodeId {
        self.container
    }

    /// Returns the adaptive container’s authored key.
    pub fn container_key(&self) -> Option<&str> {
        self.container_key.as_deref()
    }

    /// Returns the diagnostic path to the adaptive container.
    pub fn container_path(&self) -> &str {
        &self.container_path
    }

    /// Describes the enclosing overlay for failure reports.
    pub fn overlay_context(&self) -> &str {
        &self.overlay_context
    }

    /// Returns the direction in which scrolling was detected.
    pub fn axis(&self) -> ScrollOracleAxis {
        self.axis
    }

    /// Returns the container’s resolved length along this axis in logical units.
    pub fn resolved_extent(&self) -> f32 {
        self.resolved_extent
    }

    /// Returns the configured cap on that length in logical units.
    pub fn max_extent(&self) -> f32 {
        self.max_extent
    }

    /// Returns horizontal and vertical scroll limits in logical units.
    pub fn scroll_limit(&self) -> [f32; 2] {
        self.scroll_limit
    }

    /// Returns the logical scroll position on both axes.
    pub fn scroll_offset(&self) -> [f32; 2] {
        self.scroll_offset
    }

    /// Returns the displayed displacement including overscroll.
    pub fn visual_scroll_offset(&self) -> [f32; 2] {
        self.visual_scroll_offset
    }

    /// Stable target identity suitable for exact ticket matching, disambiguated by structural path.
    pub fn target_identity(&self) -> String {
        let host = self
            .container_key
            .as_deref()
            .filter(|k| !k.is_empty())
            .or_else(|| self.scroll_key.as_deref().filter(|k| !k.is_empty()))
            .unwrap_or("<unnamed-scroll-view>");
        format!(
            "{host}({}):{}@{:.2}x",
            self.scroll_path,
            self.axis.as_str(),
            self.scale_factor
        )
    }
}

/// Summary report produced by [`ZeroSpuriousScrollOracle`].
#[derive(Debug, Clone, PartialEq)]
pub struct SpuriousScrollReport {
    scales_checked: Vec<f32>,
    candidates: usize,
    probed: usize,
    skipped: usize,
    violations: Vec<SpuriousScrollViolation>,
}

impl SpuriousScrollReport {
    /// Returns display scale factors sampled during inspection.
    pub fn scales_checked(&self) -> &[f32] {
        &self.scales_checked
    }

    /// Total uncapped adaptive scroll candidates discovered across all checked scales.
    pub fn scroll_views_checked(&self) -> usize {
        self.candidates
    }

    /// Number of uncapped adaptive scroll candidates discovered.
    pub fn candidates(&self) -> usize {
        self.candidates
    }

    /// Number of candidates actively probed with pointer wheel and trackpad scroll events.
    pub fn probed(&self) -> usize {
        self.probed
    }

    /// Number of candidates whose visible area had no unobstructed hit point for pointer probes
    /// (their `scroll_limit` was still verified).
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// Lists failures for adaptive containers below their size caps.
    pub fn violations(&self) -> &[SpuriousScrollViolation] {
        &self.violations
    }

    /// Whether all inspected candidates passed the scroll checks.
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    /// Formats the measured scroll ranges and locations for failure output.
    pub fn format_diagnostics(&self) -> String {
        let mut out = format!(
            "SpuriousScrollReport (scales={:?}, candidates={}, probed={}, skipped={}, violations={}):\n",
            self.scales_checked,
            self.candidates,
            self.probed,
            self.skipped,
            self.violations.len()
        );
        for v in &self.violations {
            let _ = writeln!(
                out,
                "  - scale={:.2}x axis={} ctx={} scroll={:?}(key={:?},path={}) container={:?}(key={:?},path={}) extent={:.3}/{:.3} limit={:?} offset={:?} visual={:?}",
                v.scale_factor,
                v.axis.as_str(),
                v.overlay_context,
                v.scroll_view,
                v.scroll_key,
                v.scroll_path,
                v.container,
                v.container_key,
                v.container_path,
                v.resolved_extent,
                v.max_extent,
                v.scroll_limit,
                v.scroll_offset,
                v.visual_scroll_offset,
            );
        }
        out
    }
}

/// Universal oracle asserting that every adaptive container whose resolved extent stays below
/// `max_extent - uncapped_margin_dp` exposes `scroll_limit == [0.0, 0.0]` on its inner
/// `scroll_view` and ignores wheel input with zero scroll offset and zero bounce overshoot across
/// fractional DPI scales (`[1.0, 1.25, 1.5]`).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ZeroSpuriousScrollOracle {
    /// Display scale factors probed by [`Self::inspect`] (defaults to `[1.0, 1.25, 1.5]`).
    pub scales: Vec<f32>,
    /// Minimum headroom below `max_height` / `max_width` required before an adaptive container
    /// is asserted to be uncapped (`resolved < max - uncapped_margin_dp`).
    pub uncapped_margin_dp: f32,
    /// Wheel impulse magnitude (logical px) injected into each uncapped adaptive `scroll_view`.
    pub wheel_delta_dp: f32,
}

impl Default for ZeroSpuriousScrollOracle {
    fn default() -> Self {
        Self {
            scales: DEFAULT_FRACTIONAL_DPI_SCALES.to_vec(),
            uncapped_margin_dp: 1.0,
            wheel_delta_dp: 48.0,
        }
    }
}

impl ZeroSpuriousScrollOracle {
    /// Creates a scroll check with the default fractional display scales.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the display scale factors used for probing.
    pub fn with_scales(mut self, scales: impl Into<Vec<f32>>) -> Self {
        self.scales = scales.into();
        self
    }

    /// Sets the minimum headroom below a size cap in density-independent pixels.
    pub fn with_uncapped_margin_dp(mut self, margin_dp: f32) -> Self {
        self.uncapped_margin_dp = margin_dp;
        self
    }

    /// Inspects the surface at its current scale factor without changing scale or screen overlay.
    pub fn inspect_current_scale(
        &self,
        ui: &mut FretTester,
    ) -> Result<SpuriousScrollReport, String> {
        let scale = ui.scale_factor();
        let (candidates, probed, skipped, violations) = self.probe_at_active_scale(ui, scale)?;
        Ok(SpuriousScrollReport {
            scales_checked: vec![scale],
            candidates,
            probed,
            skipped,
            violations,
        })
    }

    /// Inspects the surface across all configured `scales` (with `screen_overlay` active so pixel
    /// snapping matches real displays) and restores the original scale and overlay mode afterward.
    pub fn inspect(&self, ui: &mut FretTester) -> Result<SpuriousScrollReport, String> {
        let per_scale = run_with_fractional_scales(ui, &self.scales, |ui, scale| {
            self.probe_at_active_scale(ui, scale)
        })?;
        let mut scales_checked = Vec::with_capacity(per_scale.len());
        let mut candidates = 0usize;
        let mut probed = 0usize;
        let mut skipped = 0usize;
        let mut violations = Vec::new();
        for (scale, (c, p, s, mut found)) in per_scale {
            scales_checked.push(scale);
            candidates += c;
            probed += p;
            skipped += s;
            violations.append(&mut found);
        }
        Ok(SpuriousScrollReport {
            scales_checked,
            candidates,
            probed,
            skipped,
            violations,
        })
    }

    /// Asserts zero spurious scroll or bounce overshoot across all configured fractional scales.
    #[track_caller]
    pub fn assert_clean(&self, ui: &mut FretTester) -> SpuriousScrollReport {
        let report = self
            .inspect(ui)
            .unwrap_or_else(|err| panic!("ZeroSpuriousScrollOracle error: {err}"));
        assert!(
            report.is_clean(),
            "ZeroSpuriousScrollOracle detected spurious scroll:\n{}",
            report.format_diagnostics()
        );
        report
    }

    fn probe_at_active_scale(
        &self,
        ui: &mut FretTester,
        scale: f32,
    ) -> Result<(usize, usize, usize, Vec<SpuriousScrollViolation>), String> {
        let viewport = ui.viewport().size();
        let mut targets: Vec<(NodeId, ScrollOracleAxis, NodeId, f32, f32, Rect)> = Vec::new();
        for sv in ui.tree.node_ids() {
            let axes = ui.tree.scroll_axes(sv);
            if axes == [false; 2] {
                continue;
            }
            if !ui.tree.is_painted(sv)
                || ancestor_placement_hidden(&ui.tree, sv)
                || effective_node_opacity(&ui.tree, sv) <= 0.01
            {
                continue;
            }
            let Some(visible) = effective_visible_rect(&ui.tree, sv, viewport) else {
                continue;
            };
            for (axis_idx, axis) in [ScrollOracleAxis::X, ScrollOracleAxis::Y]
                .into_iter()
                .enumerate()
            {
                if !axes[axis_idx] {
                    continue;
                }
                if let Some((container, resolved, max_ext)) = find_uncapped_adaptive_container(
                    &ui.tree,
                    sv,
                    axis_idx,
                    viewport,
                    self.uncapped_margin_dp,
                ) {
                    targets.push((sv, axis, container, resolved, max_ext, visible));
                }
            }
        }

        let mut probed = 0usize;
        let mut skipped = 0usize;
        let mut violations = Vec::new();
        for &(sv, axis, container, resolved_extent, max_extent, visible) in &targets {
            let axis_idx = axis.index();
            let limit = ui.tree.scroll_limit(sv);
            let before_offset = ui.tree.scroll_offset(sv);
            let before_visual = ui.tree.visual_scroll_offset(sv);
            let mut worst_offset = before_offset;
            let mut worst_visual = before_visual;
            let mut moved = limit[axis_idx] != 0.0;

            if let Some(probe_point) = find_hittable_probe_point(ui, sv, visible, viewport) {
                probed += 1;
                // Snapshot EVERY scroll node in the tree (ancestors, descendants, siblings) so
                // wheel/trackpad routing or chaining can never pollute caller/sweep state.
                let saved_scrolls: Vec<(NodeId, [f32; 2])> = ui
                    .tree
                    .node_ids()
                    .filter(|&n| ui.tree.node_scrolls(n))
                    .map(|n| (n, ui.tree.scroll_offset(n)))
                    .collect();

                let deltas = match axis {
                    ScrollOracleAxis::X => {
                        [[-self.wheel_delta_dp, 0.0], [self.wheel_delta_dp, 0.0]]
                    }
                    ScrollOracleAxis::Y => {
                        [[0.0, -self.wheel_delta_dp], [0.0, self.wheel_delta_dp]]
                    }
                };
                let mut probe_err: Option<String> = None;
                let mut sample_sv = |ui: &mut FretTester, dt: Duration, label: &str| {
                    if let Err(err) = ui.pump(dt) {
                        return Err(format!("{label} pump at scale={scale} failed: {err}"));
                    }
                    let after_offset = ui.tree.scroll_offset(sv);
                    let after_visual = ui.tree.visual_scroll_offset(sv);
                    if (after_offset[axis_idx] - before_offset[axis_idx]).abs() > 1e-4 {
                        moved = true;
                        worst_offset = after_offset;
                    }
                    if (after_visual[axis_idx] - before_visual[axis_idx]).abs() > 1e-4 {
                        moved = true;
                        worst_visual = after_visual;
                    }
                    Ok(())
                };

                'probe: for delta in deltas {
                    // 1) Discrete mouse wheel probe (t=0ms + 16ms frame tick).
                    ui.dispatch(
                        PointerPhase::Wheel(delta, Modifiers::default())
                            .at(PointerId::Mouse, probe_point),
                    );
                    if let Err(err) = sample_sv(ui, Duration::ZERO, "wheel probe t=0")
                        .and_then(|()| sample_sv(ui, Duration::from_millis(16), "wheel probe t=16"))
                    {
                        probe_err = Some(err);
                        break 'probe;
                    }

                    // 2) Phased trackpad scroll probe (Started -> Moved -> Ended with non-zero dt)
                    //    to catch bounce overshoot springs that only engage on phased gestures.
                    for (phase, step_delta, label) in [
                        (ScrollPhase::Started, [0.0, 0.0], "trackpad started"),
                        (ScrollPhase::Moved, delta, "trackpad moved"),
                        (ScrollPhase::Ended, [0.0, 0.0], "trackpad ended"),
                    ] {
                        ui.dispatch(
                            PointerPhase::TrackpadScroll(step_delta, Modifiers::default(), phase)
                                .at(PointerId::Mouse, probe_point),
                        );
                        if let Err(err) = sample_sv(ui, Duration::from_millis(16), label) {
                            probe_err = Some(err);
                            break 'probe;
                        }
                    }
                }

                // Always restore ALL touched scroll nodes and stop any residual scroll motion.
                let mut restored_any = false;
                for (node, saved) in saved_scrolls {
                    if ui.tree.kind(node).is_some()
                        && (ui.tree.scroll_offset(node) != saved
                            || ui.tree.visual_scroll_offset(node) != saved)
                    {
                        let _ = ui.tree.set_scroll_offset(node, saved);
                        restored_any = true;
                    }
                }
                let restore_err = if restored_any {
                    ui.pump(Duration::ZERO)
                        .err()
                        .map(|err| format!("scroll probe restore pump failed: {err}"))
                } else {
                    None
                };
                match (probe_err, restore_err) {
                    (None, None) => {}
                    (Some(p), None) => return Err(p),
                    (None, Some(r)) => return Err(r),
                    (Some(p), Some(r)) => return Err(format!("{p}; additionally {r}")),
                }
            } else {
                skipped += 1;
            }

            if moved {
                violations.push(SpuriousScrollViolation {
                    scale_factor: scale,
                    scroll_view: sv,
                    scroll_key: ui.tree.key(sv).map(str::to_owned),
                    scroll_path: node_structural_path(&ui.tree, sv),
                    container,
                    container_key: ui.tree.key(container).map(str::to_owned),
                    container_path: node_structural_path(&ui.tree, container),
                    overlay_context: overlay_context_tag(&ui.tree, sv),
                    axis,
                    resolved_extent,
                    max_extent,
                    scroll_limit: limit,
                    scroll_offset: worst_offset,
                    visual_scroll_offset: worst_visual,
                });
            }
        }
        Ok((targets.len(), probed, skipped, violations))
    }
}

/// One flush-child clipping violation detected inside a non-scrolling `scroll_view`.
#[derive(Debug, Clone, PartialEq)]
pub struct FlushClipViolation {
    scale_factor: f32,
    scroll_view: NodeId,
    scroll_key: Option<String>,
    scroll_path: String,
    child: NodeId,
    child_key: Option<String>,
    child_path: String,
    child_label: Option<String>,
    overlay_context: String,
    axis: ScrollOracleAxis,
    clip_bounds: Rect,
    child_bounds: Rect,
    clipped_physical_px: f32,
}

impl FlushClipViolation {
    /// Returns the display scale at which clipping occurred.
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Returns the scroll node responsible for clipping.
    pub fn scroll_view(&self) -> NodeId {
        self.scroll_view
    }

    /// Returns the scroll node’s authored key.
    pub fn scroll_key(&self) -> Option<&str> {
        self.scroll_key.as_deref()
    }

    /// Returns the diagnostic path to the scroll node.
    pub fn scroll_path(&self) -> &str {
        &self.scroll_path
    }

    /// Returns the child whose edge was clipped.
    pub fn child(&self) -> NodeId {
        self.child
    }

    /// Returns the clipped child’s authored key.
    pub fn child_key(&self) -> Option<&str> {
        self.child_key.as_deref()
    }

    /// Returns the diagnostic path to the clipped child.
    pub fn child_path(&self) -> &str {
        &self.child_path
    }

    /// Returns the child’s accessible label when available.
    pub fn child_label(&self) -> Option<&str> {
        self.child_label.as_deref()
    }

    /// Describes the overlay enclosing the clipped child.
    pub fn overlay_context(&self) -> &str {
        &self.overlay_context
    }

    /// Returns the direction of the measured deficit.
    pub fn axis(&self) -> ScrollOracleAxis {
        self.axis
    }

    /// Returns the logical rectangle available after clipping.
    pub fn clip_bounds(&self) -> Rect {
        self.clip_bounds
    }

    /// Returns the logical rectangle occupied by the child.
    pub fn child_bounds(&self) -> Rect {
        self.child_bounds
    }

    /// Returns the clipped distance in physical pixels.
    pub fn clipped_physical_px(&self) -> f32 {
        self.clipped_physical_px
    }

    /// Stable target identity suitable for exact ticket matching, disambiguated by structural paths.
    pub fn target_identity(&self) -> String {
        let sv = self
            .scroll_key
            .as_deref()
            .filter(|k| !k.is_empty())
            .unwrap_or("scroll_view");
        let child = self
            .child_key
            .as_deref()
            .filter(|k| !k.is_empty())
            .or_else(|| self.child_label.as_deref().filter(|l| !l.is_empty()))
            .unwrap_or("<unnamed-child>");
        format!(
            "{sv}({})->{child}({}):{}@{:.2}x",
            self.scroll_path,
            self.child_path,
            self.axis.as_str(),
            self.scale_factor
        )
    }
}

/// Summary report produced by [`ZeroFlushClipOracle`].
#[derive(Debug, Clone, PartialEq)]
pub struct FlushClipReport {
    scales_checked: Vec<f32>,
    scroll_views_checked: usize,
    children_checked: usize,
    violations: Vec<FlushClipViolation>,
}

impl FlushClipReport {
    /// Returns the display scale factors used for clip inspection.
    pub fn scales_checked(&self) -> &[f32] {
        &self.scales_checked
    }

    /// Counts scroll views inspected across display scales.
    pub fn scroll_views_checked(&self) -> usize {
        self.scroll_views_checked
    }

    /// Counts child bounds inspected across display scales.
    pub fn children_checked(&self) -> usize {
        self.children_checked
    }

    /// Lists children clipped beyond the allowed pixel deficit.
    pub fn violations(&self) -> &[FlushClipViolation] {
        &self.violations
    }

    /// Whether every inspected child met the clipping tolerance.
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    /// Formats failing bounds and pixel deficits for test output.
    pub fn format_diagnostics(&self) -> String {
        let mut out = format!(
            "FlushClipReport (scales={:?}, scroll_views={}, children={}, violations={}):\n",
            self.scales_checked,
            self.scroll_views_checked,
            self.children_checked,
            self.violations.len()
        );
        for v in &self.violations {
            let _ = writeln!(
                out,
                "  - scale={:.2}x axis={} ctx={} scroll={:?}(key={:?},path={}) child={:?}(key={:?},path={},label={:?}) clipped={:.3}px clip={:?} child_snapped={:?}",
                v.scale_factor,
                v.axis.as_str(),
                v.overlay_context,
                v.scroll_view,
                v.scroll_key,
                v.scroll_path,
                v.child,
                v.child_key,
                v.child_path,
                v.child_label,
                v.clipped_physical_px,
                v.clip_bounds,
                v.child_bounds,
            );
        }
        out
    }
}

/// Universal oracle asserting that non-scrolling `scroll_view` containers at fractional DPI scales
/// (`[1.0, 1.25, 1.5]`) do not chop snapped paint bounds or borders of flush/contained descendants.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ZeroFlushClipOracle {
    /// Display scale factors probed by [`Self::inspect`] (defaults to `[1.0, 1.25, 1.5]`).
    pub scales: Vec<f32>,
    /// Maximum allowed clipped physical-pixel deficit before flagging a violation (defaults to `0.25`).
    pub max_clipped_physical_px: f32,
}

impl Default for ZeroFlushClipOracle {
    fn default() -> Self {
        Self {
            scales: DEFAULT_FRACTIONAL_DPI_SCALES.to_vec(),
            max_clipped_physical_px: 0.25,
        }
    }
}

impl ZeroFlushClipOracle {
    /// Creates a clip check with the default scale and pixel tolerances.
    pub fn new() -> Self {
        Self::default()
    }

    /// Selects the display scale factors for clip inspection.
    pub fn with_scales(mut self, scales: impl Into<Vec<f32>>) -> Self {
        self.scales = scales.into();
        self
    }

    /// Sets the allowed edge deficit in physical pixels.
    pub fn with_max_clipped_physical_px(mut self, max_px: f32) -> Self {
        self.max_clipped_physical_px = max_px;
        self
    }

    /// Inspects the surface at its active scale factor without mutating scale or overlay mode.
    pub fn inspect_current_scale(&self, ui: &FretTester) -> FlushClipReport {
        let scale = ui.scale_factor();
        let (scroll_views, children, violations) = self.inspect_at_active_scale(ui, scale);
        FlushClipReport {
            scales_checked: vec![scale],
            scroll_views_checked: scroll_views,
            children_checked: children,
            violations,
        }
    }

    /// Inspects the surface across all configured fractional `scales` (with `screen_overlay` active
    /// so `PixelSnap` runs identically to real displays) and restores original settings afterward.
    pub fn inspect(&self, ui: &mut FretTester) -> Result<FlushClipReport, String> {
        let per_scale = run_with_fractional_scales(ui, &self.scales, |ui, scale| {
            Ok(self.inspect_at_active_scale(ui, scale))
        })?;
        let mut scales_checked = Vec::with_capacity(per_scale.len());
        let mut total_scroll_views = 0usize;
        let mut total_children = 0usize;
        let mut violations = Vec::new();
        for (scale, (sv_count, child_count, mut found)) in per_scale {
            scales_checked.push(scale);
            total_scroll_views += sv_count;
            total_children += child_count;
            violations.append(&mut found);
        }
        Ok(FlushClipReport {
            scales_checked,
            scroll_views_checked: total_scroll_views,
            children_checked: total_children,
            violations,
        })
    }

    /// Asserts zero flush-child clipping across all configured fractional DPI scales.
    #[track_caller]
    pub fn assert_clean(&self, ui: &mut FretTester) -> FlushClipReport {
        let report = self
            .inspect(ui)
            .unwrap_or_else(|err| panic!("ZeroFlushClipOracle error: {err}"));
        assert!(
            report.is_clean(),
            "ZeroFlushClipOracle detected flush child clipping:\n{}",
            report.format_diagnostics()
        );
        report
    }

    fn inspect_at_active_scale(
        &self,
        ui: &FretTester,
        scale: f32,
    ) -> (usize, usize, Vec<FlushClipViolation>) {
        let viewport = ui.viewport().size();
        let deadzone = (0.5 / scale.max(f32::MIN_POSITIVE)).clamp(1.0e-2, 0.5);
        let mut scroll_views_checked = 0usize;
        let mut children_checked = 0usize;
        let mut violations = Vec::new();

        for sv in ui.tree.node_ids() {
            if ui.tree.scroll_axes(sv) == [false; 2] {
                continue;
            }
            let Some(sv_style) = ui.tree.style(sv) else {
                continue;
            };
            if sv_style.clip_children {
                continue;
            }
            if !ui.tree.is_painted(sv)
                || ancestor_placement_hidden(&ui.tree, sv)
                || effective_node_opacity(&ui.tree, sv) <= 0.01
                || effective_visible_rect(&ui.tree, sv, viewport).is_none()
            {
                continue;
            }
            let limit = ui.tree.scroll_limit(sv);
            let visual = ui.tree.visual_scroll_offset(sv);
            let clip_axes = ui.tree.clip_axes(sv);
            let overflow_policy = [sv_style.overflow_x, sv_style.overflow_y];
            // Track eligibility per axis so scrolling or clipping on one axis does not blind the
            // orthogonal non-scrolling axis.
            let eligible = std::array::from_fn(|axis| {
                clip_axes[axis]
                    && !matches!(overflow_policy[axis], Overflow::Clip | Overflow::Hidden)
                    && limit[axis] == 0.0
                    && visual[axis] == 0.0
            });
            if eligible == [false; 2] {
                continue;
            }
            let Some(clip_rect) = ui.tree.snapped_child_clip_rect(sv) else {
                continue;
            };
            let Some(sv_pad) = ui.tree.layout_box_model(sv).and_then(|boxes| {
                let border = boxes.border();
                let padding = boxes.padding();
                ui.tree.visual_rect(
                    sv,
                    Rect::new(
                        padding.x - border.x,
                        padding.y - border.y,
                        padding.width,
                        padding.height,
                    ),
                )
            }) else {
                continue;
            };
            scroll_views_checked += 1;

            let mut stack: Vec<(NodeId, [bool; 2])> = ui
                .tree
                .children(sv)
                .iter()
                .map(|&child| (child, eligible))
                .collect();
            while let Some((child, active_axes)) = stack.pop() {
                if ui.tree.layers().is_layer_root(child) {
                    continue;
                }
                let Some(child_style) = ui.tree.style(child) else {
                    continue;
                };
                if matches!(child_style.display, Display::None)
                    || !ui.tree.is_painted(child)
                    || effective_node_opacity(&ui.tree, child) <= 0.01
                {
                    continue;
                }
                if paints_visible_box_or_glyph(&ui.tree, child, &child_style)
                    && let (Some(unsnapped), Some(snapped)) = (
                        ui.tree.paint_bounds(child),
                        ui.tree.snapped_paint_bounds(child),
                    )
                    && has_area(snapped)
                {
                    children_checked += 1;
                    for (axis_idx, axis) in [ScrollOracleAxis::X, ScrollOracleAxis::Y]
                        .into_iter()
                        .enumerate()
                    {
                        if !active_axes[axis_idx] {
                            continue;
                        }
                        let (pad_start, pad_end, u_start, u_end, c_start, c_end, s_start, s_end) =
                            if axis_idx == 0 {
                                (
                                    sv_pad.x,
                                    sv_pad.x + sv_pad.width,
                                    unsnapped.x,
                                    unsnapped.x + unsnapped.width,
                                    clip_rect.x,
                                    clip_rect.x + clip_rect.width,
                                    snapped.x,
                                    snapped.x + snapped.width,
                                )
                            } else {
                                (
                                    sv_pad.y,
                                    sv_pad.y + sv_pad.height,
                                    unsnapped.y,
                                    unsnapped.y + unsnapped.height,
                                    clip_rect.y,
                                    clip_rect.y + clip_rect.height,
                                    snapped.y,
                                    snapped.y + snapped.height,
                                )
                            };
                        // Skip children that intentionally overflow beyond the sub-pixel deadzone
                        // (e.g., wide content legitimately clipped on a non-scrolling cross-axis).
                        if u_start < pad_start - deadzone || u_end > pad_end + deadzone {
                            continue;
                        }
                        let clipped_px = ((c_start - s_start).max(0.0).max(s_end - c_end)) * scale;
                        if clipped_px > self.max_clipped_physical_px {
                            violations.push(FlushClipViolation {
                                scale_factor: scale,
                                scroll_view: sv,
                                scroll_key: ui.tree.key(sv).map(str::to_owned),
                                scroll_path: node_structural_path(&ui.tree, sv),
                                child,
                                child_key: ui.tree.key(child).map(str::to_owned),
                                child_path: node_structural_path(&ui.tree, child),
                                child_label: node_label(&ui.tree, child),
                                overlay_context: overlay_context_tag(&ui.tree, sv),
                                axis,
                                clip_bounds: clip_rect,
                                child_bounds: snapped,
                                clipped_physical_px: clipped_px,
                            });
                        }
                    }
                }
                // Narrow active checkable axes per axis when descending through intermediate clips
                // (e.g., a horizontal single-axis clip still lets the vertical axis be checked).
                let child_clips = ui.tree.clip_axes(child);
                let next_axes = [
                    active_axes[0] && !child_clips[0],
                    active_axes[1] && !child_clips[1],
                ];
                if next_axes != [false; 2] {
                    for &grandchild in ui.tree.children(child) {
                        stack.push((grandchild, next_axes));
                    }
                }
            }
        }
        (scroll_views_checked, children_checked, violations)
    }
}

// ---------------------------------------------------------------------------
// Pillar 4 — InteractiveStorySweep
// ---------------------------------------------------------------------------

/// Configuration for [`InteractiveStorySweep`].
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
    /// Whether to run [`ZeroSpuriousScrollOracle`] on adaptive `scroll_view` containers.
    pub check_spurious_scroll: bool,
    /// Whether to run [`ZeroFlushClipOracle`] on non-scrolling `scroll_view` containers.
    pub check_flush_clip: bool,
    /// Display scale factors probed on initial mount and newly opened overlays by
    /// [`ZeroSpuriousScrollOracle`] and [`ZeroFlushClipOracle`].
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
    discovered: Vec<String>,
    attempted: Vec<String>,
    succeeded: Vec<String>,
    unreachable: Vec<String>,
    by_role: BTreeMap<String, usize>,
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
    node: NodeId,
    key: Option<String>,
    text: String,
    ratio: Option<f32>,
    min_ratio: f32,
    bounds: Option<Rect>,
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

/// Specific UX invariant violation observed during an [`InteractiveStorySweep`].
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
    step_index: usize,
    step_description: String,
    trigger_identity: String,
    kind: SweepDefectKind,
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

/// Complete report produced by [`InteractiveStorySweep::sweep`].
#[derive(Debug, Clone, PartialEq)]
pub struct StorySweepReport {
    steps_executed: usize,
    controls_exercised: Vec<String>,
    inventory: StoryControlInventory,
    overlays_sampled: usize,
    defects: Vec<SweepDefect>,
    final_wake: WakeDemand,
    observed_wake_reasons: Vec<WakeReason>,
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

/// Pillar 4 harness: deterministic, seeded interactive walker exercising buttons, tabs, toggles,
/// sliders/spinbuttons, splitters, scroll views, text inputs, and popovers/pickers (including
/// controls inside opened overlays) while asserting all UX craft invariants.
#[derive(Debug, Clone)]
pub struct InteractiveStorySweep {
    config: StorySweepConfig,
}

impl Default for InteractiveStorySweep {
    fn default() -> Self {
        Self::new(StorySweepConfig::default())
    }
}

impl InteractiveStorySweep {
    /// Builds an interaction sweep using the supplied limits and checks.
    pub fn new(config: StorySweepConfig) -> Self {
        Self { config }
    }

    /// Walks the mounted story without a host action hook.
    pub fn sweep(&self, ui: &mut FretTester) -> StorySweepReport {
        self.sweep_with_hook(ui, |_, _| {})
    }

    /// Walks the mounted story, invoking `on_output` after each interactive action so story
    /// fixtures can apply emitted host actions (e.g., opening dialogs or updating search matches).
    pub fn sweep_with_hook(
        &self,
        ui: &mut FretTester,
        mut on_output: impl FnMut(&mut FretTester, Output),
    ) -> StorySweepReport {
        let mut rng = SplitMix64::new(self.config.seed);
        let mut state = SweepState {
            defects: Vec::new(),
            controls_exercised: Vec::new(),
            visited_identities: BTreeSet::new(),
            visited_nodes: BTreeSet::new(),
            discovered_all: BTreeSet::new(),
            reachable_all: BTreeSet::new(),
            attempted: Vec::new(),
            succeeded: Vec::new(),
            by_role: BTreeMap::new(),
            overlays_sampled: 0,
            steps_executed: 0,
            prev_faults: EvaluationFaultCounts::default(),
            active_overlays: BTreeSet::new(),
            last_contrast_fingerprint: None,
            reported_contrast_nodes: BTreeMap::new(),
            reported_overlap_pairs: BTreeSet::new(),
            reported_spurious_scroll: BTreeSet::new(),
            active_spurious_scroll: BTreeSet::new(),
            reported_flush_clip: BTreeSet::new(),
            active_flush_clip: BTreeSet::new(),
            audited_multiscale_overlays: BTreeSet::new(),
            high_contrast: self.config.high_contrast
                || ui.environment().high_contrast
                || ui.tree.theme_high_contrast(ui.root()),
        };

        // Step 0: audit initial mounted frame and any initially open overlay layers.
        let initial_overlays = active_overlay_instances(ui);
        if !initial_overlays.is_empty() {
            let new_vec: Vec<OverlayInstance> = initial_overlays.iter().copied().collect();
            self.audit_new_overlays(ui, 0, "initial-mount", "initial-mount", new_vec, &mut state);
        } else {
            state.active_overlays = initial_overlays;
        }
        self.audit_step_state(ui, 0, "initial-mount", "initial-mount", &mut state);
        self.audit_scroll_and_clip_oracles(
            ui,
            0,
            "initial-mount",
            "initial-mount",
            true,
            &mut state,
        );

        let mut aborted = false;
        for step in 1..=self.config.max_steps {
            let candidates = discover_interactive_controls(
                ui,
                &state.visited_nodes,
                &state.visited_identities,
                None,
                &mut state.discovered_all,
                &mut state.reachable_all,
            );
            let Some(target) = select_candidate(&candidates, &mut rng) else {
                break;
            };
            state.visited_nodes.insert(target.node);
            state.visited_identities.insert(target.identity.clone());
            state.attempted.push(target.description.clone());
            state.steps_executed += 1;

            let step_desc = target.description.clone();
            let trigger_id = target.trigger_key.clone();

            let dispatched =
                run_checked_action(step, &step_desc, &trigger_id, &mut state.defects, || {
                    let hit = exercise_control(ui, &target);
                    let output = ui.take_output();
                    on_output(ui, output);
                    ui.pump(Duration::ZERO)?;
                    Ok(hit)
                });
            let Some(dispatched) = dispatched else {
                aborted = true;
                break;
            };
            if dispatched {
                state.controls_exercised.push(step_desc.clone());
                state.succeeded.push(step_desc.clone());
                *state
                    .by_role
                    .entry(format!("{:?}", target.role))
                    .or_default() += 1;
            }

            // Detect newly opened or replaced overlays immediately at t=0ms AND after a 16ms probe
            // so delayed overlay mounts (e.g., t=16ms) never slip past temporal auditing.
            let mut opened_layers = self.detect_and_audit_overlays_after_action(
                ui,
                step,
                &step_desc,
                &trigger_id,
                &mut state,
            );
            if opened_layers.is_none() {
                aborted = true;
                break;
            }
            let opened_this_step = opened_layers.take().unwrap_or_default();

            if opened_this_step.is_empty() {
                let settle_ok = self.settle_step(ui, step, &step_desc, &trigger_id, 12, &mut state);
                if !settle_ok {
                    aborted = true;
                    break;
                }
            }

            self.audit_step_state(ui, step, &step_desc, &trigger_id, &mut state);

            // If an overlay opened during this step, exercise at least one interactive control
            // inside the overlay, send Tab, audit, and dismiss via Escape. Multi-scale scroll/clip
            // auditing for every newly opened overlay batch (including nested and Tab-triggered
            // overlays) runs inside `audit_new_overlays`.
            if !opened_this_step.is_empty() {
                let overlay_roots: BTreeSet<NodeId> =
                    opened_this_step.iter().map(|o| o.layer_root).collect();
                let interior_candidates = discover_interactive_controls(
                    ui,
                    &state.visited_nodes,
                    &state.visited_identities,
                    Some(&overlay_roots),
                    &mut state.discovered_all,
                    &mut state.reachable_all,
                );
                if let Some(inner) = select_candidate(&interior_candidates, &mut rng) {
                    state.visited_nodes.insert(inner.node);
                    state.visited_identities.insert(inner.identity.clone());
                    state.attempted.push(inner.description.clone());
                    let inner_desc = format!("{step_desc} -> {}", inner.description);
                    let inner_trigger = format!("{trigger_id} -> {}", inner.trigger_key);
                    let inner_ok = run_checked_action(
                        step,
                        &inner_desc,
                        &inner_trigger,
                        &mut state.defects,
                        || {
                            let hit = exercise_control(ui, &inner);
                            let output = ui.take_output();
                            on_output(ui, output);
                            ui.pump(Duration::ZERO)?;
                            Ok(hit)
                        },
                    );
                    let Some(inner_hit) = inner_ok else {
                        aborted = true;
                        break;
                    };
                    if inner_hit {
                        state.controls_exercised.push(inner_desc.clone());
                        state.succeeded.push(inner_desc.clone());
                        *state
                            .by_role
                            .entry(format!("{:?}", inner.role))
                            .or_default() += 1;
                    }
                    if self
                        .detect_and_audit_overlays_after_action(
                            ui,
                            step,
                            &inner_desc,
                            &inner_trigger,
                            &mut state,
                        )
                        .is_none()
                    {
                        aborted = true;
                        break;
                    }
                    self.audit_step_state(ui, step, &inner_desc, &inner_trigger, &mut state);
                }

                let tab_desc = format!("{step_desc} -> Tab");
                let tab_trigger = format!("{trigger_id} -> Tab");
                if run_checked_action(step, &tab_desc, &tab_trigger, &mut state.defects, || {
                    send_key(ui, KeyCode::Tab);
                    let output = ui.take_output();
                    on_output(ui, output);
                    ui.pump(Duration::ZERO)
                })
                .is_none()
                {
                    aborted = true;
                    break;
                }
                if self
                    .detect_and_audit_overlays_after_action(
                        ui,
                        step,
                        &tab_desc,
                        &tab_trigger,
                        &mut state,
                    )
                    .is_none()
                {
                    aborted = true;
                    break;
                }
                self.audit_step_state(ui, step, &tab_desc, &tab_trigger, &mut state);

                let esc_desc = format!("{step_desc} -> Escape");
                let esc_trigger = format!("{trigger_id} -> Escape");
                if run_checked_action(step, &esc_desc, &esc_trigger, &mut state.defects, || {
                    send_key(ui, KeyCode::Escape);
                    let output = ui.take_output();
                    on_output(ui, output);
                    ui.pump(Duration::ZERO)
                })
                .is_none()
                {
                    aborted = true;
                    break;
                }
                if !self.settle_step(ui, step, &esc_desc, &esc_trigger, 45, &mut state) {
                    aborted = true;
                    break;
                }
                state.active_overlays = active_overlay_instances(ui);
            }
        }

        // Keyboard Tab sweep (3 hops) to catch focus-visible dual rings and Tab-triggered overlays.
        if !aborted {
            for hop in 1..=3 {
                let step_desc = format!("keyboard-tab-{hop}");
                let step_index = state.steps_executed + hop;
                if run_checked_action(
                    step_index,
                    &step_desc,
                    &step_desc,
                    &mut state.defects,
                    || {
                        send_key(ui, KeyCode::Tab);
                        let output = ui.take_output();
                        on_output(ui, output);
                        ui.pump(Duration::ZERO)
                    },
                )
                .is_none()
                {
                    aborted = true;
                    break;
                }
                if self
                    .detect_and_audit_overlays_after_action(
                        ui, step_index, &step_desc, &step_desc, &mut state,
                    )
                    .is_none()
                {
                    aborted = true;
                    break;
                }
                self.audit_step_state(ui, step_index, &step_desc, &step_desc, &mut state);
            }
        }

        // Dismiss lingering overlays and clear PRIMARY focus before checking WakeDemand::Parked.
        let final_step = state.steps_executed + 4;
        if !aborted {
            let dismiss_ok = run_checked_action(
                final_step,
                "final-dismiss-and-blur",
                "final-dismiss-and-blur",
                &mut state.defects,
                || {
                    send_key(ui, KeyCode::Escape);
                    let output = ui.take_output();
                    on_output(ui, output);
                    ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
                    ui.pump(Duration::ZERO)
                },
            );
            if dismiss_ok.is_none() {
                aborted = true;
            }
        }

        let mut observed_wake_reasons = Vec::new();
        let final_wake = if aborted {
            WakeDemand::ContinuousFrame
        } else if self.config.check_parked_wake {
            match settle_respecting_continuous(
                ui,
                self.config.max_settle_frames,
                &self.config.allowed_continuous_wakes,
            ) {
                Ok(frame) => {
                    observed_wake_reasons = collect_wake_reasons(ui);
                    frame.wake
                }
                Err(TestError::Unsettled(frames)) => {
                    observed_wake_reasons = collect_wake_reasons(ui);
                    let reasons = describe_wake_sources(ui);
                    state.defects.push(SweepDefect {
                        step_index: final_step,
                        step_description: "final-settle-wake".into(),
                        trigger_identity: "final-settle-wake".into(),
                        kind: SweepDefectKind::SettleFailure {
                            message: format!(
                                "final settle did not converge within {frames} frames (reasons={reasons:?})"
                            ),
                        },
                    });
                    WakeDemand::ContinuousFrame
                }
                Err(err) => {
                    state.defects.push(SweepDefect {
                        step_index: final_step,
                        step_description: "final-settle-wake".into(),
                        trigger_identity: "final-settle-wake".into(),
                        kind: SweepDefectKind::PumpError {
                            message: err.to_string(),
                        },
                    });
                    WakeDemand::ContinuousFrame
                }
            }
        } else {
            match run_checked_action(
                final_step,
                "final-pump",
                "final-pump",
                &mut state.defects,
                || ui.pump(Duration::from_millis(16)),
            ) {
                Some(frame) => {
                    observed_wake_reasons = collect_wake_reasons(ui);
                    frame.wake
                }
                None => WakeDemand::ContinuousFrame,
            }
        };

        // Enforce WakeDemand::Parked (never silently exempting residual WakeReason::Caret).
        if !aborted && self.config.check_parked_wake && final_wake != WakeDemand::Parked {
            let reasons = describe_wake_sources(ui);
            let allowed = !self.config.allowed_continuous_wakes.is_empty()
                && !observed_wake_reasons.is_empty()
                && observed_wake_reasons
                    .iter()
                    .all(|reason| self.config.allowed_continuous_wakes.contains(reason));
            if !allowed {
                state.defects.push(SweepDefect {
                    step_index: final_step,
                    step_description: "final-settle-wake".into(),
                    trigger_identity: "final-settle-wake".into(),
                    kind: SweepDefectKind::UnparkedWake {
                        wake: final_wake,
                        reasons,
                        wake_reasons: observed_wake_reasons.clone(),
                    },
                });
            }
        }

        let unreachable: Vec<String> = state
            .discovered_all
            .difference(&state.reachable_all)
            .cloned()
            .collect();
        let inventory = StoryControlInventory {
            discovered: state.discovered_all.into_iter().collect(),
            attempted: state.attempted,
            succeeded: state.succeeded,
            unreachable,
            by_role: state.by_role,
        };

        StorySweepReport {
            steps_executed: state.steps_executed,
            controls_exercised: state.controls_exercised,
            inventory,
            overlays_sampled: state.overlays_sampled,
            defects: state.defects,
            final_wake,
            observed_wake_reasons,
        }
    }

    fn settle_step(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_desc: &str,
        trigger_id: &str,
        max_frames: usize,
        state: &mut SweepState,
    ) -> bool {
        if !self.config.check_parked_wake {
            return run_checked_action(
                step_index,
                step_desc,
                trigger_id,
                &mut state.defects,
                || ui.pump(Duration::from_millis(16)),
            )
            .is_some();
        }
        // Bounded step settle: pump once and converge short micro-transitions without failing on
        // longer ambient animations until final settle, while NEVER swallowing pump errors/panics.
        let result = catch_unwind(AssertUnwindSafe(|| {
            match settle_respecting_continuous(
                ui,
                max_frames,
                &self.config.allowed_continuous_wakes,
            ) {
                Ok(_) | Err(TestError::Unsettled(_)) => Ok(()),
                Err(err) => Err(err),
            }
        }));
        match result {
            Ok(Ok(())) => true,
            Ok(Err(err)) => {
                state.defects.push(SweepDefect {
                    step_index,
                    step_description: step_desc.to_owned(),
                    trigger_identity: trigger_id.to_owned(),
                    kind: SweepDefectKind::PumpError {
                        message: err.to_string(),
                    },
                });
                false
            }
            Err(payload) => {
                state.defects.push(SweepDefect {
                    step_index,
                    step_description: step_desc.to_owned(),
                    trigger_identity: trigger_id.to_owned(),
                    kind: SweepDefectKind::ControllerPanic {
                        message: panic_message(payload),
                    },
                });
                false
            }
        }
    }

    /// Checks for overlays opened/replaced immediately at `t = 0ms` and also probes one `16ms`
    /// tick to catch delayed mounts. Returns `None` if an unrecoverable panic or pump error aborts.
    fn detect_and_audit_overlays_after_action(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_desc: &str,
        trigger_id: &str,
        state: &mut SweepState,
    ) -> Option<Vec<OverlayInstance>> {
        let mut all_opened = Vec::new();
        let immediate_after = active_overlay_instances(ui);
        let immediate_new: Vec<OverlayInstance> = immediate_after
            .difference(&state.active_overlays)
            .copied()
            .collect();

        if !immediate_new.is_empty() {
            all_opened.extend(immediate_new.iter().copied());
            if !self.audit_new_overlays(ui, step_index, step_desc, trigger_id, immediate_new, state)
            {
                return None;
            }
            return Some(all_opened);
        }

        // Update active set in case an existing overlay closed at t=0ms.
        state.active_overlays = immediate_after;

        // Probe one 16ms frame to catch delayed overlay mounts (e.g., async/deferred open).
        run_checked_action(
            step_index,
            step_desc,
            trigger_id,
            &mut state.defects,
            || ui.pump(Duration::from_millis(16)),
        )?;
        let delayed_after = active_overlay_instances(ui);
        let delayed_new: Vec<OverlayInstance> = delayed_after
            .difference(&state.active_overlays)
            .copied()
            .collect();
        if !delayed_new.is_empty() {
            all_opened.extend(delayed_new.iter().copied());
            if !self.audit_new_overlays(ui, step_index, step_desc, trigger_id, delayed_new, state) {
                return None;
            }
        } else {
            state.active_overlays = delayed_after;
        }
        Some(all_opened)
    }

    /// Samples every newly opened/replaced overlay across `[0, 16, 40, 120, settled]`, tracking
    /// mid-schedule secondary mounts, premature vanishes, and settle convergence failures.
    fn audit_new_overlays(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_desc: &str,
        trigger_id: &str,
        initial_new: Vec<OverlayInstance>,
        state: &mut SweepState,
    ) -> bool {
        let schedule = normalized_schedule(&self.config.temporal_samples_ms);
        let overlay_desc = format!("{step_desc} -> overlay");
        let mut pending_batches: Vec<Vec<OverlayInstance>> = vec![initial_new];

        while let Some(batch) = pending_batches.pop() {
            let mut tracked: Vec<(OverlayInstance, NodeId, Option<String>, Option<String>)> = batch
                .iter()
                .map(|&inst| {
                    let panel = resolve_overlay_panel(ui, inst.layer_root);
                    let key = ui
                        .tree
                        .key(panel)
                        .or_else(|| ui.tree.key(inst.layer_root))
                        .map(str::to_owned);
                    let label = node_label(&ui.tree, panel)
                        .or_else(|| node_label(&ui.tree, inst.layer_root));
                    state.active_overlays.insert(inst);
                    (inst, panel, key, label)
                })
                .collect();
            let mut per_overlay: BTreeMap<OverlayInstance, Vec<OpacitySample>> = BTreeMap::new();
            let mut vanished: BTreeSet<OverlayInstance> = BTreeSet::new();
            let mut prev_ms = 0u64;

            for &target_ms in &schedule {
                if target_ms > 0 {
                    let delta = target_ms.saturating_sub(prev_ms);
                    prev_ms = target_ms;
                    if run_checked_action(
                        step_index,
                        &overlay_desc,
                        trigger_id,
                        &mut state.defects,
                        || ui.pump(Duration::from_millis(delta)),
                    )
                    .is_none()
                    {
                        return false;
                    }
                }
                let current_active = active_overlay_instances(ui);
                let secondary_new: Vec<OverlayInstance> = current_active
                    .difference(&state.active_overlays)
                    .copied()
                    .collect();
                if !secondary_new.is_empty() {
                    for &sec in &secondary_new {
                        state.active_overlays.insert(sec);
                    }
                    pending_batches.push(secondary_new);
                }

                for (inst, panel, key, label) in &mut tracked {
                    if vanished.contains(inst) {
                        continue;
                    }
                    if !current_active.contains(inst) {
                        vanished.insert(*inst);
                        state.defects.push(SweepDefect {
                            step_index,
                            step_description: overlay_desc.clone(),
                            trigger_identity: trigger_id.to_owned(),
                            kind: SweepDefectKind::OverlayLifecycleViolation {
                                overlay: *panel,
                                layer_root: inst.layer_root,
                                key: key.clone(),
                                label: label.clone(),
                                phase: format!("t={target_ms}ms"),
                                reason: "overlay vanished or was replaced prematurely before completing enter schedule".into(),
                            },
                        });
                        continue;
                    }
                    let resolved = resolve_overlay_panel(ui, inst.layer_root);
                    *panel = resolved;
                    per_overlay
                        .entry(*inst)
                        .or_default()
                        .push(capture_overlay_opacity_sample(
                            ui,
                            inst.layer_root,
                            resolved,
                            target_ms,
                            false,
                        ));
                }
            }

            // Settle without swallowing errors or forging a fake settled sample.
            let settle_result = catch_unwind(AssertUnwindSafe(|| {
                settle_respecting_continuous(
                    ui,
                    self.config.max_settle_frames,
                    &self.config.allowed_continuous_wakes,
                )
            }));
            let settled_frame = match settle_result {
                Ok(Ok(frame)) => Some(frame),
                Ok(Err(TestError::Unsettled(frames))) => {
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: overlay_desc.clone(),
                        trigger_identity: trigger_id.to_owned(),
                        kind: SweepDefectKind::SettleFailure {
                            message: format!("overlay did not settle within {frames} frames"),
                        },
                    });
                    for (inst, panel, key, label) in &tracked {
                        if !vanished.contains(inst) {
                            state.defects.push(SweepDefect {
                                step_index,
                                step_description: overlay_desc.clone(),
                                trigger_identity: trigger_id.to_owned(),
                                kind: SweepDefectKind::OverlayLifecycleViolation {
                                    overlay: *panel,
                                    layer_root: inst.layer_root,
                                    key: key.clone(),
                                    label: label.clone(),
                                    phase: "settle".into(),
                                    reason: format!(
                                        "overlay failed to converge within {frames} frames"
                                    ),
                                },
                            });
                        }
                    }
                    None
                }
                Ok(Err(err)) => {
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: overlay_desc.clone(),
                        trigger_identity: trigger_id.to_owned(),
                        kind: SweepDefectKind::PumpError {
                            message: err.to_string(),
                        },
                    });
                    return false;
                }
                Err(payload) => {
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: overlay_desc.clone(),
                        trigger_identity: trigger_id.to_owned(),
                        kind: SweepDefectKind::ControllerPanic {
                            message: panic_message(payload),
                        },
                    });
                    return false;
                }
            };

            let current_active = active_overlay_instances(ui);
            let secondary_after_settle: Vec<OverlayInstance> = current_active
                .difference(&state.active_overlays)
                .copied()
                .collect();
            if !secondary_after_settle.is_empty() {
                for &sec in &secondary_after_settle {
                    state.active_overlays.insert(sec);
                }
                pending_batches.push(secondary_after_settle);
            }

            for (inst, panel, key, label) in tracked {
                if let Some(frame) = settled_frame
                    && !vanished.contains(&inst)
                {
                    if !current_active.contains(&inst) {
                        state.defects.push(SweepDefect {
                            step_index,
                            step_description: overlay_desc.clone(),
                            trigger_identity: trigger_id.to_owned(),
                            kind: SweepDefectKind::OverlayLifecycleViolation {
                                overlay: panel,
                                layer_root: inst.layer_root,
                                key: key.clone(),
                                label: label.clone(),
                                phase: "settled".into(),
                                reason:
                                    "overlay vanished during settle before reaching steady state"
                                        .into(),
                            },
                        });
                    } else {
                        let resolved = resolve_overlay_panel(ui, inst.layer_root);
                        let settled_ms =
                            u64::try_from(frame.elapsed.as_millis()).unwrap_or(u64::MAX);
                        per_overlay
                            .entry(inst)
                            .or_default()
                            .push(capture_overlay_opacity_sample(
                                ui,
                                inst.layer_root,
                                resolved,
                                settled_ms,
                                true,
                            ));
                    }
                }

                if let Some(samples) = per_overlay.remove(&inst) {
                    state.overlays_sampled += 1;
                    let min_opacity = samples
                        .iter()
                        .map(OpacitySample::effective_opacity)
                        .fold(1.0_f32, f32::min);
                    let has_translucent = samples.iter().any(|sample| {
                        !sample.is_painted()
                            || sample.effective_opacity() < self.config.min_overlay_opacity
                    });
                    if has_translucent {
                        state.defects.push(SweepDefect {
                            step_index,
                            step_description: overlay_desc.clone(),
                            trigger_identity: trigger_id.to_owned(),
                            kind: SweepDefectKind::TranslucentOverlayEnter {
                                overlay: panel,
                                layer_root: inst.layer_root,
                                key: key.or_else(|| {
                                    ui.tree
                                        .key(panel)
                                        .or_else(|| ui.tree.key(inst.layer_root))
                                        .map(str::to_owned)
                                }),
                                label: label.or_else(|| {
                                    node_label(&ui.tree, panel)
                                        .or_else(|| node_label(&ui.tree, inst.layer_root))
                                }),
                                min_opacity,
                                samples,
                            },
                        });
                    }
                }
            }
            state.active_overlays = current_active.clone();

            // Audit fractional-DPI scroll/clip invariants on EVERY newly opened overlay batch
            // (including nested overlays opened from inside another overlay, Tab-triggered
            // overlays, and mid-schedule secondary mounts), deduplicated per overlay instance.
            let fresh_live: Vec<OverlayInstance> = batch
                .iter()
                .copied()
                .filter(|inst| {
                    current_active.contains(inst)
                        && !state.audited_multiscale_overlays.contains(inst)
                })
                .collect();
            if !fresh_live.is_empty() {
                for inst in fresh_live {
                    state.audited_multiscale_overlays.insert(inst);
                }
                self.audit_scroll_and_clip_oracles(
                    ui,
                    step_index,
                    &overlay_desc,
                    trigger_id,
                    true,
                    state,
                );
            }
        }
        true
    }

    fn audit_step_state(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_description: &str,
        trigger_identity: &str,
        state: &mut SweepState,
    ) {
        let focus_oracle = SingleFocusOracle::new();
        let current_faults = ui.store.evaluation_faults();
        if current_faults != state.prev_faults {
            let delta = EvaluationFaultCounts::default().with(|options| {
                options.zero_divisor = current_faults
                    .zero_divisor
                    .saturating_sub(state.prev_faults.zero_divisor);
                options.integer_overflow = current_faults
                    .integer_overflow
                    .saturating_sub(state.prev_faults.integer_overflow);
                options.non_finite = current_faults
                    .non_finite
                    .saturating_sub(state.prev_faults.non_finite);
                options.inverted_clamp = current_faults
                    .inverted_clamp
                    .saturating_sub(state.prev_faults.inverted_clamp);
                options.animation_delay_out_of_range = current_faults
                    .animation_delay_out_of_range
                    .saturating_sub(state.prev_faults.animation_delay_out_of_range);
            });
            state.prev_faults = current_faults;
            state.defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::EvaluationFault { counts: delta },
            });
        }

        let snapshot = ui.snapshot();
        let focus_report =
            focus_oracle.inspect_snapshot_with_high_contrast(ui, &snapshot, state.high_contrast);
        if !focus_report.is_clean() {
            state.defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::DualFocus {
                    report: focus_report,
                },
            });
        }

        let overlaps = detect_control_overlaps(
            ui,
            &snapshot,
            self.config.overlap_tolerance_px,
            self.config.min_overlap_area_px2,
            self.config.min_overlap_ratio,
        );
        let mut active_pairs = BTreeSet::new();
        for overlap in overlaps {
            if let SweepDefectKind::SiblingControlOverlap {
                ref first_key,
                ref first_label,
                first_role,
                ref second_key,
                ref second_label,
                second_role,
                ..
            } = overlap
            {
                let mut pair = [
                    overlap_identity(first_key.as_deref(), first_label.as_deref(), first_role),
                    overlap_identity(second_key.as_deref(), second_label.as_deref(), second_role),
                ];
                pair.sort();
                active_pairs.insert(pair.clone());
                if !state.reported_overlap_pairs.insert(pair) {
                    continue;
                }
            }
            state.defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: overlap,
            });
        }
        state
            .reported_overlap_pairs
            .retain(|pair| active_pairs.contains(pair));

        if self.config.check_text_contrast {
            let fingerprint = ui.draw_list().fingerprint();
            if state.last_contrast_fingerprint != Some(fingerprint) {
                state.last_contrast_fingerprint = Some(fingerprint);
                let contrast_violations = inspect_surface_text_contrast(ui, state.high_contrast);
                for violation in contrast_violations {
                    let ratio_bits = violation.ratio().map(f32::to_bits);
                    let sig = (violation.text().to_owned(), ratio_bits);
                    if state.reported_contrast_nodes.get(&violation.node()) == Some(&sig) {
                        continue;
                    }
                    state.reported_contrast_nodes.insert(violation.node(), sig);
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: step_description.to_owned(),
                        trigger_identity: trigger_identity.to_owned(),
                        kind: SweepDefectKind::LowTextContrast { violation },
                    });
                }
            }
        }

        self.audit_scroll_and_clip_oracles(
            ui,
            step_index,
            step_description,
            trigger_identity,
            false,
            state,
        );
    }

    fn audit_scroll_and_clip_oracles(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_description: &str,
        trigger_identity: &str,
        multi_scale: bool,
        state: &mut SweepState,
    ) {
        if self.config.check_spurious_scroll {
            let oracle =
                ZeroSpuriousScrollOracle::new().with_scales(self.config.scroll_clip_scales.clone());
            let report = if multi_scale {
                oracle.inspect(ui)
            } else {
                oracle.inspect_current_scale(ui)
            };
            match report {
                Ok(report) => {
                    let mut current_active = BTreeSet::new();
                    for violation in report.violations {
                        let instance_key = (
                            violation.overlay_context.clone(),
                            violation.container_path.clone(),
                            violation.scroll_path.clone(),
                            violation.axis.index() as u8,
                            violation.scale_factor.to_bits(),
                        );
                        current_active.insert(instance_key.clone());
                        // Suppress re-emitting an unchanged lingering defect on subsequent
                        // unrelated steps, while recording fresh triggers/re-occurrences and
                        // keeping distinct same-keyed widgets separate via full structural paths.
                        if state.active_spurious_scroll.contains(&instance_key) {
                            continue;
                        }
                        let sig = (
                            trigger_identity.to_owned(),
                            instance_key.0,
                            instance_key.1,
                            instance_key.2,
                            instance_key.3,
                            instance_key.4,
                        );
                        if !state.reported_spurious_scroll.insert(sig) {
                            continue;
                        }
                        state.defects.push(SweepDefect {
                            step_index,
                            step_description: step_description.to_owned(),
                            trigger_identity: trigger_identity.to_owned(),
                            kind: SweepDefectKind::SpuriousScroll { violation },
                        });
                    }
                    if !multi_scale {
                        state.active_spurious_scroll = current_active;
                    } else {
                        state.active_spurious_scroll.extend(current_active);
                    }
                }
                Err(message) => {
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: step_description.to_owned(),
                        trigger_identity: trigger_identity.to_owned(),
                        kind: SweepDefectKind::PumpError { message },
                    });
                }
            }
        }

        if self.config.check_flush_clip {
            let oracle =
                ZeroFlushClipOracle::new().with_scales(self.config.scroll_clip_scales.clone());
            let report = if multi_scale {
                oracle.inspect(ui)
            } else {
                Ok(oracle.inspect_current_scale(ui))
            };
            match report {
                Ok(report) => {
                    let mut current_active = BTreeSet::new();
                    for violation in report.violations {
                        let instance_key = (
                            violation.overlay_context.clone(),
                            violation.scroll_path.clone(),
                            violation.child_path.clone(),
                            violation.axis.index() as u8,
                            violation.scale_factor.to_bits(),
                        );
                        current_active.insert(instance_key.clone());
                        if state.active_flush_clip.contains(&instance_key) {
                            continue;
                        }
                        let sig = (
                            trigger_identity.to_owned(),
                            instance_key.0,
                            instance_key.1,
                            instance_key.2,
                            instance_key.3,
                            instance_key.4,
                        );
                        if !state.reported_flush_clip.insert(sig) {
                            continue;
                        }
                        state.defects.push(SweepDefect {
                            step_index,
                            step_description: step_description.to_owned(),
                            trigger_identity: trigger_identity.to_owned(),
                            kind: SweepDefectKind::FlushClip { violation },
                        });
                    }
                    if !multi_scale {
                        state.active_flush_clip = current_active;
                    } else {
                        state.active_flush_clip.extend(current_active);
                    }
                }
                Err(message) => {
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: step_description.to_owned(),
                        trigger_identity: trigger_identity.to_owned(),
                        kind: SweepDefectKind::PumpError { message },
                    });
                }
            }
        }
    }
}

/// Measures steady-state retained paint heap allocations across `frames` frames after warming
/// the paint cache and draw list for two frames.
#[cfg(feature = "allocations")]
pub fn measure_warmed_paint_allocations(ui: &mut FretTester, frames: usize) -> u64 {
    use fret_core::paint::{PaintCache, extract_draw_list_unobserved};
    use fret_render::DrawList;

    let root = ui.root();
    let scale = ui.scale_factor();
    let mut cache = PaintCache::new();
    let mut list = DrawList::new();
    let mut paint = || {
        let (tree, text) = ui.tree_and_text_cache();
        extract_draw_list_unobserved(tree, root, text, &mut cache, scale, &mut list);
    };
    paint();
    paint();
    let (_, allocations) = crate::measure_allocations(|| {
        for _ in 0..frames {
            paint();
        }
    });
    allocations
}

/// Measures production `FretTester::pump(16ms)` heap allocations across `measured_frames` steady
/// frames after running `warmup_frames` warmup pumps (strictly separating warmup from measurement,
/// and disabling the test-only `UiSnapshot` observer so only production runtime allocations count).
#[cfg(feature = "allocations")]
pub fn measure_warmed_pump_allocations(
    ui: &mut FretTester,
    warmup_frames: usize,
    measured_frames: usize,
) -> Result<u64, TestError> {
    let dt = Duration::from_millis(16);
    ui.with_test_observer_disabled(|ui| {
        for _ in 0..warmup_frames {
            ui.pump(dt)?;
        }
        let (result, allocations) = crate::measure_allocations(|| -> Result<(), TestError> {
            for _ in 0..measured_frames {
                ui.pump(dt)?;
            }
            Ok(())
        });
        result?;
        Ok(allocations)
    })
}

/// Measures heap allocations across a caller-defined steady-state interaction/scroll step after
/// an explicit pre-measurement warmup phase (never re-warming after the target interaction, and
/// disabling the test-only `UiSnapshot` observer so only production runtime allocations count).
#[cfg(feature = "allocations")]
pub fn measure_warmed_interaction_allocations(
    ui: &mut FretTester,
    mut warmup: impl FnMut(&mut FretTester) -> Result<(), TestError>,
    mut measured: impl FnMut(&mut FretTester) -> Result<(), TestError>,
) -> Result<u64, TestError> {
    ui.with_test_observer_disabled(|ui| {
        warmup(ui)?;
        let (result, allocations) = crate::measure_allocations(|| measured(ui));
        result?;
        Ok(allocations)
    })
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

struct SweepState {
    defects: Vec<SweepDefect>,
    controls_exercised: Vec<String>,
    visited_identities: BTreeSet<String>,
    visited_nodes: BTreeSet<NodeId>,
    discovered_all: BTreeSet<String>,
    reachable_all: BTreeSet<String>,
    attempted: Vec<String>,
    succeeded: Vec<String>,
    by_role: BTreeMap<String, usize>,
    overlays_sampled: usize,
    steps_executed: usize,
    prev_faults: EvaluationFaultCounts,
    active_overlays: BTreeSet<OverlayInstance>,
    last_contrast_fingerprint: Option<u64>,
    reported_contrast_nodes: BTreeMap<NodeId, (String, Option<u32>)>,
    reported_overlap_pairs: BTreeSet<[String; 2]>,
    reported_spurious_scroll: BTreeSet<(String, String, String, String, u8, u32)>,
    active_spurious_scroll: BTreeSet<(String, String, String, u8, u32)>,
    reported_flush_clip: BTreeSet<(String, String, String, String, u8, u32)>,
    active_flush_clip: BTreeSet<(String, String, String, u8, u32)>,
    audited_multiscale_overlays: BTreeSet<OverlayInstance>,
    high_contrast: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct OverlayInstance {
    layer_root: NodeId,
    generation: u64,
}

#[derive(Debug, Clone)]
struct NodePalette {
    bg: Color,
    foreground: Color,
    border: Color,
    decoration: Option<QuadDecoration>,
}

#[derive(Debug, Clone)]
struct ControlCandidate {
    node: NodeId,
    role: SemanticsRole,
    identity: String,
    trigger_key: String,
    description: String,
    center: [f32; 2],
    bounds: Rect,
    priority: u8,
    has_text_edit: bool,
    preorder_index: usize,
}

fn run_checked_action<T>(
    step_index: usize,
    step_description: &str,
    trigger_identity: &str,
    defects: &mut Vec<SweepDefect>,
    action: impl FnOnce() -> Result<T, TestError>,
) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(action)) {
        Ok(Ok(value)) => Some(value),
        Ok(Err(TestError::Unsettled(frames))) => {
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::SettleFailure {
                    message: format!("UI motion did not settle within {frames} frames"),
                },
            });
            None
        }
        Ok(Err(err)) => {
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::PumpError {
                    message: err.to_string(),
                },
            });
            None
        }
        Err(payload) => {
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::ControllerPanic {
                    message: panic_message(payload),
                },
            });
            None
        }
    }
}

fn is_interactive_role(role: SemanticsRole) -> bool {
    matches!(
        role,
        SemanticsRole::Button
            | SemanticsRole::Tab
            | SemanticsRole::CheckBox
            | SemanticsRole::Switch
            | SemanticsRole::RadioButton
            | SemanticsRole::Slider
            | SemanticsRole::SpinButton
            | SemanticsRole::Splitter
            | SemanticsRole::ScrollView
            | SemanticsRole::TextInput
            | SemanticsRole::MultilineTextInput
            | SemanticsRole::SearchBox
            | SemanticsRole::ComboBox
            | SemanticsRole::MenuItem
            | SemanticsRole::MenuItemCheckBox
            | SemanticsRole::MenuItemRadio
            | SemanticsRole::Option
            | SemanticsRole::TreeItem
            | SemanticsRole::Link
    )
}

fn is_overlap_control_role(role: SemanticsRole) -> bool {
    is_interactive_role(role) && !matches!(role, SemanticsRole::ScrollView)
}

fn role_priority(role: SemanticsRole, has_popup: bool) -> u8 {
    if has_popup {
        return 0;
    }
    match role {
        SemanticsRole::ComboBox => 0,
        SemanticsRole::Button | SemanticsRole::Link => 1,
        SemanticsRole::Tab => 2,
        SemanticsRole::Switch | SemanticsRole::CheckBox | SemanticsRole::RadioButton => 3,
        SemanticsRole::Slider | SemanticsRole::SpinButton | SemanticsRole::Splitter => 4,
        SemanticsRole::TextInput | SemanticsRole::SearchBox | SemanticsRole::MultilineTextInput => {
            5
        }
        SemanticsRole::MenuItem
        | SemanticsRole::MenuItemCheckBox
        | SemanticsRole::MenuItemRadio
        | SemanticsRole::Option
        | SemanticsRole::TreeItem
        | SemanticsRole::ScrollView => 6,
        _ => 7,
    }
}

fn discover_interactive_controls(
    ui: &FretTester,
    visited_nodes: &BTreeSet<NodeId>,
    visited_identities: &BTreeSet<String>,
    restrict_to_layers: Option<&BTreeSet<NodeId>>,
    discovered_all: &mut BTreeSet<String>,
    reachable_all: &mut BTreeSet<String>,
) -> Vec<ControlCandidate> {
    let snapshot = ui.snapshot();
    let viewport = ui.viewport().size();
    let mut out = Vec::new();
    for (preorder_index, node) in snapshot.nodes().iter().enumerate() {
        let sem = node.semantics();
        if sem.flags.intersects(
            SemanticsFlags::DISABLED
                | SemanticsFlags::HIDDEN
                | SemanticsFlags::SECRET
                | SemanticsFlags::DEBUG_OVERLAY
                | SemanticsFlags::AGENT_HIDDEN,
        ) {
            continue;
        }
        let has_text_edit = ui
            .tree
            .text_edit(node.id())
            .is_some_and(|edit| edit.config().is_some());
        if !is_interactive_role(sem.role) && !has_text_edit {
            continue;
        }
        if sem.role == SemanticsRole::ScrollView {
            let max_scroll = ui.tree.scroll_limit(node.id());
            if max_scroll[0] <= 1.0 && max_scroll[1] <= 1.0 {
                continue;
            }
        }
        if let Some(allowed_layers) = restrict_to_layers {
            let Some(layer_root) = enclosing_layer_root(&ui.tree, node.id()) else {
                continue;
            };
            if !allowed_layers.contains(&layer_root) {
                continue;
            }
        }

        let key = node.key().unwrap_or("");
        let label = sem.label.as_deref().unwrap_or("");
        let raw_bounds = ui.tree.visual_bounds(node.id()).unwrap_or_default();
        let identity = format!(
            "{:?}:{}:{}:{:.0}x{:.0}",
            sem.role,
            key,
            label,
            raw_bounds.x.round(),
            raw_bounds.y.round()
        );
        let trigger_key = if !label.is_empty() {
            format!("{:?}({label:?})", sem.role)
        } else if !key.is_empty() {
            format!("{:?}[{key}]", sem.role)
        } else {
            format!("{:?}#{}", sem.role, preorder_index)
        };
        discovered_all.insert(identity.clone());

        let Some(visible) = effective_visible_rect(&ui.tree, node.id(), viewport) else {
            continue;
        };
        let center = [
            visible.x + visible.width * 0.5,
            visible.y + visible.height * 0.5,
        ];
        if !(0.0..viewport[0]).contains(&center[0]) || !(0.0..viewport[1]).contains(&center[1]) {
            continue;
        }
        if !point_hits_node(ui, center, node.id()) {
            continue;
        }
        reachable_all.insert(identity.clone());

        if visited_nodes.contains(&node.id()) || visited_identities.contains(&identity) {
            continue;
        }
        let has_popup = !sem.controls.is_empty()
            || matches!(sem.role, SemanticsRole::ComboBox)
            || key.contains("trigger")
            || key.contains("picker")
            || key.contains("popover")
            || key.contains("menu")
            || key.contains("select");
        let description = if !label.is_empty() {
            format!("{:?}({label:?})", sem.role)
        } else if !key.is_empty() {
            format!("{:?}[{key}]", sem.role)
        } else {
            format!("{:?}({:?})", sem.role, node.id())
        };
        out.push(ControlCandidate {
            node: node.id(),
            role: sem.role,
            identity,
            trigger_key,
            description,
            center,
            bounds: visible,
            priority: role_priority(sem.role, has_popup),
            has_text_edit,
            preorder_index,
        });
    }
    out.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.bounds.y.total_cmp(&b.bounds.y))
            .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
            .then_with(|| a.identity.cmp(&b.identity))
            .then_with(|| a.preorder_index.cmp(&b.preorder_index))
    });
    out
}

fn point_hits_node(ui: &FretTester, point: [f32; 2], target: NodeId) -> bool {
    let hit = ui.tree.hit_test(ui.root(), point);
    successors(hit, |&id| {
        ui.tree
            .parent(id)
            .filter(|_| id != ui.root() && !ui.tree.layers().is_layer_root(id))
    })
    .any(|id| id == target)
}

fn select_candidate(
    candidates: &[ControlCandidate],
    rng: &mut SplitMix64,
) -> Option<ControlCandidate> {
    let min_priority = candidates.first()?.priority;
    let bucket_end = candidates
        .iter()
        .take_while(|c| c.priority == min_priority)
        .count();
    let pick = deterministic_bucket_index(rng, bucket_end);
    Some(candidates[pick].clone())
}

/// Computes a bucket index strictly in `u64` before casting to `usize` so 32-bit (`wasm32`) and
/// 64-bit targets pick identical candidates for the same seed.
fn deterministic_bucket_index(rng: &mut SplitMix64, bucket_len: usize) -> usize {
    debug_assert!(bucket_len > 0);
    let idx = rng.next_u64() % (bucket_len as u64);
    usize::try_from(idx).unwrap_or(0)
}

/// Exercises `target` and returns `true` only when the target was still live and hittable and
/// its interaction sequence actually dispatched.
fn exercise_control(ui: &mut FretTester, target: &ControlCandidate) -> bool {
    if ui.tree.kind(target.node).is_none() || !point_hits_node(ui, target.center, target.node) {
        return false;
    }
    let mouse = PointerId::Mouse;
    let button = PointerButton::Primary;
    let pt = target.center;

    match target.role {
        SemanticsRole::Slider | SemanticsRole::SpinButton => {
            ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(mouse, pt));
            ui.dispatch(PointerPhase::Down(button).at(mouse, pt));
            let moved = [pt[0] + 24.0, pt[1]];
            ui.dispatch(PointerPhase::Move([24.0, 0.0]).at(mouse, moved));
            let returned = [pt[0] + 12.0, pt[1]];
            ui.dispatch(PointerPhase::Move([-12.0, 0.0]).at(mouse, returned));
            ui.dispatch(PointerPhase::Up(button).at(mouse, returned));
            send_key(ui, KeyCode::Arrow(NavDirection::Right));
        }
        SemanticsRole::Splitter => {
            let horizontal_bar = target.bounds.width > target.bounds.height;
            let (d1, d2, nav) = if horizontal_bar {
                ([0.0, 24.0], [0.0, -12.0], NavDirection::Down)
            } else {
                ([24.0, 0.0], [-12.0, 0.0], NavDirection::Right)
            };
            ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(mouse, pt));
            ui.dispatch(PointerPhase::Down(button).at(mouse, pt));
            let p1 = [pt[0] + d1[0], pt[1] + d1[1]];
            ui.dispatch(PointerPhase::Move(d1).at(mouse, p1));
            let p2 = [p1[0] + d2[0], p1[1] + d2[1]];
            ui.dispatch(PointerPhase::Move(d2).at(mouse, p2));
            ui.dispatch(PointerPhase::Up(button).at(mouse, p2));
            send_key(ui, KeyCode::Arrow(nav));
        }
        SemanticsRole::ScrollView => {
            let max_scroll = ui.tree.scroll_limit(target.node);
            let (first_delta, second_delta) = if max_scroll[1] > 1.0 {
                ([0.0, -48.0], [0.0, 24.0])
            } else {
                ([-48.0, 0.0], [24.0, 0.0])
            };
            ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(mouse, pt));
            ui.dispatch(PointerPhase::Wheel(first_delta, Modifiers::default()).at(mouse, pt));
            ui.dispatch(PointerPhase::Wheel(second_delta, Modifiers::default()).at(mouse, pt));
        }
        SemanticsRole::TextInput | SemanticsRole::SearchBox | SemanticsRole::MultilineTextInput => {
            click_point(ui, pt);
            ui.dispatch(InputEvent::TextCommit("a".into()));
            send_key(ui, KeyCode::Arrow(NavDirection::Down));
        }
        SemanticsRole::ComboBox => {
            click_point(ui, pt);
            if target.has_text_edit {
                ui.dispatch(InputEvent::TextCommit("a".into()));
            }
            send_key(ui, KeyCode::Arrow(NavDirection::Down));
        }
        _ => {
            click_point(ui, pt);
            if target.has_text_edit {
                ui.dispatch(InputEvent::TextCommit("a".into()));
            }
        }
    }
    true
}

fn click_point(ui: &mut FretTester, point: [f32; 2]) {
    let mouse = PointerId::Mouse;
    let button = PointerButton::Primary;
    for phase in [
        PointerPhase::Move([0.0, 0.0]),
        PointerPhase::Down(button),
        PointerPhase::Up(button),
    ] {
        ui.dispatch(phase.at(mouse, point));
    }
}

fn send_key(ui: &mut FretTester, key: KeyCode) {
    let stroke = KeyStroke::logical(key, Modifiers::default());
    ui.dispatch(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { stroke });
}

fn active_overlay_instances(ui: &FretTester) -> BTreeSet<OverlayInstance> {
    ui.tree
        .surface_layers(ui.root())
        .filter(|layer| {
            layer.root != ui.root()
                && !matches!(layer.kind, LayerKind::Tooltip)
                && !(layer.kind == LayerKind::Persistent
                    && is_scrollbar_overlay_layer(ui, layer.root))
                && !ui.tree.is_exiting_subtree(layer.root)
                && ui.tree.is_painted(layer.root)
                && !ancestor_placement_hidden(&ui.tree, layer.root)
        })
        .map(|layer| OverlayInstance {
            layer_root: layer.root,
            generation: ui.tree.layer_open_generation(layer.root).unwrap_or(0),
        })
        .collect()
}

fn is_scrollbar_overlay_layer(ui: &FretTester, layer_root: NodeId) -> bool {
    let mut stack = vec![layer_root];
    while let Some(node) = stack.pop() {
        if node != layer_root && ui.tree.layers().is_layer_root(node) {
            continue;
        }
        let key = ui.tree.key(node).unwrap_or("");
        if key.contains("scroll_bar")
            || key.contains("scrollbar")
            || key.contains("scroll_area_track")
            || key.contains("scroll_area_thumb")
        {
            return true;
        }
        if matches!(
            ui.mounted_part(node),
            Some("vertical_track" | "horizontal_track" | "vertical_thumb" | "horizontal_thumb")
        ) {
            return true;
        }
        for &child in ui.tree.children(node) {
            stack.push(child);
        }
    }
    false
}

/// Runs `body` across `scales` with `screen_overlay = true`, always restoring the original
/// overlay mode and scale factor and propagating both probe and restore failures without dropping.
fn run_with_fractional_scales<T>(
    ui: &mut FretTester,
    scales: &[f32],
    mut body: impl FnMut(&mut FretTester, f32) -> Result<T, String>,
) -> Result<Vec<(f32, T)>, String> {
    let scales = if scales.is_empty() {
        DEFAULT_FRACTIONAL_DPI_SCALES
    } else {
        scales
    };
    let original_scale = ui.scale_factor();
    let original_overlay = ui.screen_overlay;
    let mut results = Vec::with_capacity(scales.len());
    let mut probe_err: Option<String> = None;

    ui.set_screen_overlay(true);
    for &scale in scales {
        if let Err(err) = ui
            .set_scale_factor(scale)
            .and_then(|()| ui.pump(Duration::ZERO).map(|_| ()))
        {
            probe_err = Some(format!("scale={scale} pump failed: {err}"));
            break;
        }
        match body(ui, scale) {
            Ok(value) => results.push((scale, value)),
            Err(err) => {
                probe_err = Some(err);
                break;
            }
        }
    }

    ui.set_screen_overlay(original_overlay);
    let restore_err = ui
        .set_scale_factor(original_scale)
        .and_then(|()| ui.pump(Duration::ZERO).map(|_| ()))
        .err()
        .map(|err| format!("restore scale={original_scale} pump failed: {err}"));

    match (probe_err, restore_err) {
        (None, None) => Ok(results),
        (Some(p), None) => Err(p),
        (None, Some(r)) => Err(r),
        (Some(p), Some(r)) => Err(format!("{p}; additionally {r}")),
    }
}

fn node_structural_path(tree: &UiTree, node: NodeId) -> String {
    let mut segments = Vec::new();
    let mut cur = Some(node);
    while let Some(id) = cur {
        let ordinal = tree
            .parent(id)
            .and_then(|parent| tree.children(parent).iter().position(|&c| c == id))
            .unwrap_or(0);
        let segment = match tree.key(id).filter(|k| !k.is_empty()) {
            Some(key) => format!("#{key}[{ordinal}]"),
            None => format!("@{ordinal}"),
        };
        segments.push(segment);
        if tree.layers().is_layer_root(id) {
            break;
        }
        cur = tree.parent(id);
    }
    segments.reverse();
    segments.join("/")
}

fn overlay_context_tag(tree: &UiTree, node: NodeId) -> String {
    let mut cur = Some(node);
    while let Some(id) = cur {
        if tree.layers().is_layer_root(id) {
            let generation = tree.layer_open_generation(id).unwrap_or(0);
            return format!("layer:{}@gen={generation}", node_structural_path(tree, id));
        }
        cur = tree.parent(id);
    }
    "base".to_owned()
}

fn find_hittable_probe_point(
    ui: &mut FretTester,
    sv: NodeId,
    visible: Rect,
    viewport: [f32; 2],
) -> Option<[f32; 2]> {
    let mut candidates = Vec::with_capacity(13);
    for (fx, fy) in [
        (0.5_f32, 0.5_f32),
        (0.25, 0.5),
        (0.75, 0.5),
        (0.5, 0.25),
        (0.5, 0.75),
        (0.25, 0.25),
        (0.75, 0.25),
        (0.25, 0.75),
        (0.75, 0.75),
    ] {
        candidates.push([
            visible.x + visible.width * fx,
            visible.y + visible.height * fy,
        ]);
    }
    if visible.width > 6.0 && visible.height > 6.0 {
        candidates.push([visible.x + 2.0, visible.y + 2.0]);
        candidates.push([visible.x + visible.width - 2.0, visible.y + 2.0]);
        candidates.push([visible.x + 2.0, visible.y + visible.height - 2.0]);
        candidates.push([
            visible.x + visible.width - 2.0,
            visible.y + visible.height - 2.0,
        ]);
    }
    candidates.into_iter().find(|&pt| {
        (0.0..viewport[0]).contains(&pt[0])
            && (0.0..viewport[1]).contains(&pt[1])
            && point_hits_node(ui, pt, sv)
    })
}

fn is_adaptive_axis(style: &fret_core::NodeStyle, axis: usize) -> bool {
    let slot = if axis == 0 { style.w } else { style.h };
    match slot {
        Some(
            AxisSizing::Auto
            | AxisSizing::Fit
            | AxisSizing::BoundedFit { .. }
            | AxisSizing::ShrinkableFit { .. }
            | AxisSizing::FlexFit(_),
        ) => true,
        Some(AxisSizing::Clamp { value, .. }) => matches!(value, Length::Auto),
        Some(_) => false,
        None => {
            let len = if axis == 0 { style.width } else { style.height };
            matches!(len, Length::Auto)
        }
    }
}

fn rect_axis_span(rect: Rect, axis: usize) -> (f32, f32, f32) {
    if axis == 0 {
        (rect.x, rect.x + rect.width, rect.width)
    } else {
        (rect.y, rect.y + rect.height, rect.height)
    }
}

fn collect_inflow_layout_children(tree: &UiTree, parent: NodeId, out: &mut Vec<NodeId>) {
    for &child in tree.children(parent) {
        if tree.layers().is_layer_root(child) {
            continue;
        }
        let Some(style) = tree.style(child) else {
            continue;
        };
        if matches!(style.display, Display::None) {
            continue;
        }
        if matches!(style.display, Display::Contents) {
            collect_inflow_layout_children(tree, child, out);
            continue;
        }
        if matches!(style.position, Position::Absolute) {
            continue;
        }
        out.push(child);
    }
}

fn resolved_parent_gap_dp(parent_style: &fret_core::NodeStyle, axis: usize) -> f32 {
    let raw = if axis == 0 {
        parent_style.column_gap.unwrap_or(parent_style.gap)
    } else {
        parent_style.row_gap.unwrap_or(parent_style.gap)
    };
    match raw {
        Length::Px(px) if px.is_finite() => px.max(0.0),
        _ => 0.0,
    }
}

fn is_percent_axis(style: &fret_core::NodeStyle, axis: usize) -> bool {
    let slot = if axis == 0 { style.w } else { style.h };
    match slot {
        Some(AxisSizing::Length(Length::Percent(_))) => true,
        Some(_) => false,
        None => {
            let len = if axis == 0 { style.width } else { style.height };
            matches!(len, Length::Percent(_))
        }
    }
}

fn is_shrinkable_fit_axis(style: &fret_core::NodeStyle, axis: usize) -> bool {
    let slot = if axis == 0 { style.w } else { style.h };
    matches!(slot, Some(AxisSizing::ShrinkableFit { .. }))
}

fn authored_max_extent(tree: &UiTree, id: NodeId, axis: usize) -> Option<f32> {
    let style = tree.style(id)?;
    // `ShrinkableFit` (`clamp(0dp, .fit, 1fr)`) lowers to `max_size: 100%` on cross/stack axes,
    // which mirrors the parent's extent rather than declaring an independent cap on `id`.
    if is_shrinkable_fit_axis(&style, axis) {
        return None;
    }
    tree.resolved_max_size(id)[axis].filter(|v| v.is_finite())
}

/// Checks whether `node` (or any tight ancestor along `axis`) is constrained by its parent's
/// available space, flex/grid sibling allocation, overlay placement bounds, or viewport limits.
fn is_externally_constrained_on_axis(
    tree: &UiTree,
    start: NodeId,
    axis: usize,
    viewport: [f32; 2],
    uncapped_margin_dp: f32,
) -> bool {
    let mut cur = start;
    loop {
        let Some(cur_style) = tree.style(cur) else {
            return true;
        };
        let Some(cur_bounds) = tree.bounds(cur) else {
            return true;
        };
        let (_, cur_end, cur_ext) = rect_axis_span(cur_bounds, axis);
        if let Some(max_ext) = authored_max_extent(tree, cur, axis)
            && cur_ext >= max_ext - uncapped_margin_dp
        {
            return true;
        }
        if tree.layers().is_layer_root(cur) {
            if let Some(placed) = tree.layer_placement(cur) {
                let avail = placed.available_size[axis];
                if avail.is_finite() && cur_ext >= avail - uncapped_margin_dp {
                    return true;
                }
            }
            return cur_ext >= viewport[axis] - uncapped_margin_dp;
        }

        // Find nearest non-Display::Contents layout parent.
        let mut parent_opt = tree.parent(cur);
        while let Some(p) = parent_opt {
            if tree
                .style(p)
                .is_some_and(|s| matches!(s.display, Display::Contents))
            {
                if tree.layers().is_layer_root(p) {
                    if let Some(placed) = tree.layer_placement(p) {
                        let avail = placed.available_size[axis];
                        if avail.is_finite() && cur_ext >= avail - uncapped_margin_dp {
                            return true;
                        }
                    }
                    return cur_ext >= viewport[axis] - uncapped_margin_dp;
                }
                parent_opt = tree.parent(p);
            } else {
                break;
            }
        }
        let Some(parent) = parent_opt else {
            return cur_ext >= viewport[axis] - uncapped_margin_dp;
        };
        let Some(parent_style) = tree.style(parent) else {
            return true;
        };
        let Some(parent_content) = tree.content_bounds(parent) else {
            return true;
        };
        let (_, parent_content_end, parent_content_ext) = rect_axis_span(parent_content, axis);

        let tight = if matches!(cur_style.position, Position::Absolute) {
            cur_ext >= parent_content_ext - uncapped_margin_dp
                || cur_end >= parent_content_end - uncapped_margin_dp
        } else if parent_style.topology == Some(ContainerTopology::Stack) {
            // Stacked children share the full parent content box along both axes rather than
            // summing their extents sequentially.
            cur_ext >= parent_content_ext - uncapped_margin_dp
        } else if matches!(parent_style.display, Display::Grid | Display::GridLanes) {
            let explicit_tracks = if axis == 0 {
                !parent_style.grid_template_columns.is_empty()
            } else {
                !parent_style.grid_template_rows.is_empty()
            };
            if explicit_tracks {
                // Explicit grid tracks can cap a child below parent_content_ext.
                true
            } else {
                cur_ext >= parent_content_ext - uncapped_margin_dp
            }
        } else {
            let main_axis = match parent_style.topology {
                Some(ContainerTopology::Row) => 0,
                Some(ContainerTopology::Col) => 1,
                Some(ContainerTopology::Flow) => usize::from(!matches!(
                    parent_style.flow_axis,
                    fret_core::layout::LayoutAxis::X
                )),
                _ => usize::from(!matches!(
                    parent_style.flex_direction,
                    FlexDirection::Row | FlexDirection::RowReverse
                )),
            };
            if main_axis == axis {
                let mut siblings = Vec::new();
                collect_inflow_layout_children(tree, parent, &mut siblings);
                let mut occupied = 0.0_f32;
                let mut count = 0usize;
                for sib in siblings {
                    let Some(sib_box) = tree.layout_box_model(sib) else {
                        continue;
                    };
                    let (_, _, sib_ext) = rect_axis_span(sib_box.margin(), axis);
                    occupied += sib_ext;
                    count += 1;
                }
                if count > 1 {
                    occupied += resolved_parent_gap_dp(&parent_style, axis) * (count - 1) as f32;
                }
                parent_content_ext - occupied <= uncapped_margin_dp
            } else {
                parent_content_ext - cur_ext <= uncapped_margin_dp
            }
        };

        if !tight {
            // `cur` has genuine unused room inside `parent` along `axis`.
            return false;
        }
        // An adaptive parent OR a percentage-sized parent (which is indefinite whenever its own
        // ancestor is indefinite, e.g., `col(h: 100%)` under an auto-sized root) defers constraint
        // ownership upward; a fixed/definite parent caps `cur` right here.
        if !is_adaptive_axis(&parent_style, axis) && !is_percent_axis(&parent_style, axis) {
            return true;
        }
        cur = parent;
    }
}

fn find_uncapped_adaptive_container(
    tree: &UiTree,
    sv: NodeId,
    axis: usize,
    viewport: [f32; 2],
    uncapped_margin_dp: f32,
) -> Option<(NodeId, f32, f32)> {
    let sv_style = tree.style(sv)?;
    if !is_adaptive_axis(&sv_style, axis) {
        return None;
    }
    let axis_extent = |id: NodeId| {
        let bounds = tree.local_bounds(id)?;
        Some(if axis == 0 {
            bounds.width
        } else {
            bounds.height
        })
    };
    let mut candidate: Option<(NodeId, f32, f32)> = None;
    if let Some(max_ext) = authored_max_extent(tree, sv, axis) {
        let ext = axis_extent(sv)?;
        if ext > 0.0 && ext < max_ext - uncapped_margin_dp {
            candidate = Some((sv, ext, max_ext));
        } else {
            return None;
        }
    }
    if candidate.is_none() {
        let mut current = sv;
        while !tree.layers().is_layer_root(current) {
            let Some(parent) = tree.parent(current) else {
                break;
            };
            current = parent;
            let Some(style) = tree.style(parent) else {
                break;
            };
            if matches!(style.display, Display::Contents) {
                continue;
            }
            if !is_adaptive_axis(&style, axis) {
                return None;
            }
            if let Some(max_ext) = authored_max_extent(tree, parent, axis) {
                let ext = axis_extent(parent)?;
                if ext > 0.0 && ext < max_ext - uncapped_margin_dp {
                    candidate = Some((parent, ext, max_ext));
                } else {
                    return None;
                }
                break;
            }
        }
    }
    let (container, ext, max_ext) = candidate?;
    if is_externally_constrained_on_axis(tree, sv, axis, viewport, uncapped_margin_dp) {
        return None;
    }
    Some((container, ext, max_ext))
}

fn paints_visible_box_or_glyph(tree: &UiTree, node: NodeId, style: &fret_core::NodeStyle) -> bool {
    let has_border = (style.border_width > 0.0 && style.border_color.a > 0.0)
        || style.decoration.as_ref().is_some_and(|deco| {
            deco.border_gradient.is_some()
                || deco
                    .border_colors
                    .is_some_and(fret_render::BorderColors::any_visible)
        });
    let has_fill = style.background.a > 0.0
        || style
            .decoration
            .as_ref()
            .is_some_and(|deco| deco.gradient.is_some());
    has_fill
        || has_border
        || tree.text_content(node).is_some()
        || matches!(tree.kind(node), Some(NodeKind::Icon(_)))
}

fn has_occluding_surface(style: &fret_core::NodeStyle) -> bool {
    style.background.a >= 0.5
        || style
            .decoration
            .as_ref()
            .is_some_and(|deco| deco.gradient.is_some())
}

fn is_semantic_panel_candidate(ui: &FretTester, node: NodeId) -> bool {
    let part = ui.mounted_part(node);
    if matches!(
        part,
        Some(
            "content"
                | "panel"
                | "surface"
                | "dialog"
                | "menu"
                | "listbox"
                | "sheet"
                | "drawer"
                | "popover"
                | "options"
        )
    ) {
        return true;
    }
    if let Some(sem) = ui.tree.semantic_node(node)
        && matches!(
            sem.role,
            SemanticsRole::Dialog
                | SemanticsRole::AlertDialog
                | SemanticsRole::Menu
                | SemanticsRole::ListBox
        )
    {
        return true;
    }
    let key = ui.tree.key(node).unwrap_or("");
    key.ends_with("_panel")
        || key.ends_with("-panel")
        || key.ends_with("_content")
        || key.ends_with("-content")
        || key.ends_with("_options")
        || key.ends_with("_menu")
}

/// Resolves the actual occluding panel inside an overlay wrapper/layer root:
/// 1. Prefers explicit panel/content parts, dialog/menu/listbox roles, or panel-keyed surfaces
///    that paint an occluding fill (`background.a >= 0.5` or gradient);
/// 2. Otherwise selects the largest painted occluding surface box in the layer without stopping
///    on a transparent border wrapper or picking a small decorative child icon.
fn resolve_overlay_panel(ui: &FretTester, root: NodeId) -> NodeId {
    let tree = &ui.tree;
    let mut best_semantic_surface: Option<(f32, NodeId)> = None;
    let mut best_any_surface: Option<(f32, NodeId)> = None;
    let mut best_semantic_any: Option<(f32, NodeId)> = None;

    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node != root && tree.layers().is_layer_root(node) {
            continue;
        }
        if !tree.is_painted(node) {
            continue;
        }
        let area = tree
            .visual_bounds(node)
            .filter(|&b| has_area(b))
            .map_or(0.0, |b| b.width * b.height);
        let semantic = is_semantic_panel_candidate(ui, node);
        let occluding = tree
            .style(node)
            .is_some_and(|style| has_occluding_surface(&style));

        if occluding && area > 0.0 {
            if semantic && best_semantic_surface.is_none_or(|(best, _)| area > best) {
                best_semantic_surface = Some((area, node));
            }
            if best_any_surface.is_none_or(|(best, _)| area > best) {
                best_any_surface = Some((area, node));
            }
        } else if semantic && area > 0.0 && best_semantic_any.is_none_or(|(best, _)| area > best) {
            best_semantic_any = Some((area, node));
        }

        for &child in tree.children(node) {
            stack.push(child);
        }
    }

    if let Some((_, id)) = best_semantic_surface {
        return id;
    }
    if let Some((_, id)) = best_any_surface {
        return id;
    }
    if let Some((_, id)) = best_semantic_any {
        return id;
    }
    root
}

struct OutlineExemptInput<'a> {
    id: NodeId,
    role: SemanticsRole,
    focusable: bool,
    focus_or_active: bool,
    style: &'a fret_core::NodeStyle,
    bounds: Rect,
    decoration: &'a QuadDecoration,
    min_accent_chroma: f32,
}

fn is_static_decorative_outline(ui: &FretTester, input: OutlineExemptInput<'_>) -> bool {
    let OutlineExemptInput {
        id,
        role,
        focusable,
        focus_or_active,
        style,
        bounds,
        decoration,
        min_accent_chroma,
    } = input;
    if focus_or_active || decoration.ring_offset.abs() > 0.01 {
        return false;
    }
    let ring_width = decoration.ring_width;
    let ring_color = decoration.ring_color;
    let key = ui.tree.key(id).unwrap_or("");
    let part = ui.mounted_part(id);
    // 1. Avatar / AvatarBadge / AvatarGroupCount cutout ring (surface.base separation on non-focusable avatar chrome).
    if !focusable
        && (key == "avatar_root"
            || key == "avatar_badge"
            || key == "avatar_group_count"
            || matches!(part, Some("avatar" | "badge" | "avatar_group_count"))
            || role == SemanticsRole::Image)
    {
        return true;
    }
    // 2. Game HUD progress/cast-bar track hairline outline (<= 1px on non-focusable track/meter).
    if !focusable
        && ring_width <= 1.0
        && (matches!(
            role,
            SemanticsRole::ProgressIndicator | SemanticsRole::Meter
        ) || matches!(part, Some("track")))
    {
        return true;
    }
    // 3. Studio ColorMarkerSkin non-focusable 12dp circular dot: 1px dark contrast halo
    //    (#111111/#111214) paired with a bright inner border (border_width >= 1.5px).
    let is_color_dot = !focusable
        && ring_width <= 1.0
        && bounds.width <= 20.0
        && bounds.height <= 20.0
        && !is_chromatic_accent(ring_color, min_accent_chroma)
        && relative_luminance(ring_color) < 0.03
        && style.border_width >= 1.5
        && relative_luminance(style.border_color) > 0.4;
    if is_color_dot {
        return true;
    }
    // 4. Unfocused Slider thumb contrast hairline (<= 1px achromatic ring at offset 0).
    matches!(role, SemanticsRole::Slider)
        && ring_width <= 1.0
        && !is_chromatic_accent(ring_color, min_accent_chroma)
        && (key.contains("color")
            || key.contains("marker")
            || key.contains("swatch")
            || matches!(part, Some("thumb")))
}

fn detect_control_overlaps(
    ui: &FretTester,
    snapshot: &UiSnapshot,
    tolerance_px: f32,
    min_area_px2: f32,
    min_ratio: f32,
) -> Vec<SweepDefectKind> {
    let viewport = ui.viewport().size();

    // Group all visible interactive controls by their enclosing layer root so in-flow, Stack,
    // Absolute, and Sticky controls in the same layer are checked against clipped visible rects.
    let mut by_layer: BTreeMap<Option<NodeId>, Vec<(&SnapshotNode, Rect)>> = BTreeMap::new();
    for node in snapshot.nodes() {
        let sem = node.semantics();
        if !is_overlap_control_role(sem.role) {
            continue;
        }
        if sem.flags.intersects(
            SemanticsFlags::HIDDEN | SemanticsFlags::DEBUG_OVERLAY | SemanticsFlags::AGENT_HIDDEN,
        ) {
            continue;
        }
        if effective_node_opacity(&ui.tree, node.id()) <= 0.01 {
            continue;
        }
        let Some(parent) = ui.tree.parent(node.id()) else {
            continue;
        };
        if ui
            .tree
            .style(parent)
            .is_some_and(|s| matches!(s.display, Display::None))
        {
            continue;
        }
        let Some(visible) = effective_visible_rect(&ui.tree, node.id(), viewport) else {
            continue;
        };
        let layer = enclosing_layer_root(&ui.tree, node.id());
        by_layer.entry(layer).or_default().push((node, visible));
    }

    let mut issues = Vec::new();
    for (_, controls) in by_layer {
        if controls.len() < 2 {
            continue;
        }
        for i in 0..controls.len() {
            let (a, a_bounds) = controls[i];
            for &(b, b_bounds) in &controls[i + 1..] {
                let Some(overlap) = a_bounds.intersection(b_bounds) else {
                    continue;
                };
                if overlap.width <= tolerance_px || overlap.height <= tolerance_px {
                    continue;
                }
                let overlap_area = overlap.width * overlap.height;
                let a_area = a_bounds.width * a_bounds.height;
                let b_area = b_bounds.width * b_bounds.height;
                let smaller_area = a_area.min(b_area);
                if overlap_area < min_area_px2
                    || smaller_area <= 0.0
                    || (overlap_area / smaller_area) < min_ratio
                {
                    continue;
                }
                // Exempt genuine ancestor/descendant nested controls (e.g., action button inside row).
                if is_ancestor(&ui.tree, a.id(), b.id()) || is_ancestor(&ui.tree, b.id(), a.id()) {
                    continue;
                }
                // Exempt composite sub-parts belonging to the same single controller widget
                // (e.g., ComboBox input + trigger or dual-thumb RangeSlider thumbs), while still
                // catching overlapping peer items (Tabs, RadioButtons, Options) in a collection.
                if is_same_composite_widget(ui, a, b) {
                    continue;
                }
                // Exempt an intentional Stack full-surface backdrop overlaid by a small hittable
                // accessory button (<= 35% of backdrop area), while still catching peer collisions.
                if is_intentional_stack_accessory(ui, viewport, a.id(), a_bounds, b.id(), b_bounds)
                {
                    continue;
                }
                // Verify real occlusion / hit-test collision at the overlap center.
                let overlap_center = [
                    overlap.x + overlap.width * 0.5,
                    overlap.y + overlap.height * 0.5,
                ];
                let hit_conflict = point_hits_node(ui, overlap_center, a.id())
                    || point_hits_node(ui, overlap_center, b.id());
                if !hit_conflict {
                    continue;
                }

                issues.push(SweepDefectKind::SiblingControlOverlap {
                    first_key: a.key().map(str::to_owned),
                    first_label: a.semantics().label.as_deref().map(str::to_owned),
                    first_role: a.semantics().role,
                    first_bounds: a_bounds,
                    second_key: b.key().map(str::to_owned),
                    second_label: b.semantics().label.as_deref().map(str::to_owned),
                    second_role: b.semantics().role,
                    second_bounds: b_bounds,
                    overlap,
                });
            }
        }
    }
    issues
}

fn overlap_identity(key: Option<&str>, label: Option<&str>, role: SemanticsRole) -> String {
    if let Some(key) = key.filter(|k| !k.is_empty()) {
        key.to_owned()
    } else if let Some(label) = label.filter(|l| !l.is_empty()) {
        format!("{role:?}:{label:?}")
    } else {
        format!("{role:?}")
    }
}

fn is_ancestor(tree: &UiTree, ancestor: NodeId, descendant: NodeId) -> bool {
    successors(tree.parent(descendant), |&n| tree.parent(n)).any(|n| n == ancestor)
}

fn is_same_composite_widget(ui: &FretTester, a: &SnapshotNode, b: &SnapshotNode) -> bool {
    let (Some(oa), Some(ob)) = (ui.base.part_owner(a.id()), ui.base.part_owner(b.id())) else {
        return false;
    };
    if oa.control() != ob.control() {
        return false;
    }
    // Distinct parts of one composite control (e.g., input + clear/trigger button) OR two thumbs
    // of the same RangeSlider intentionally share a bounding box.
    oa.part() != ob.part()
        || (a.semantics().role == SemanticsRole::Slider
            && b.semantics().role == SemanticsRole::Slider)
}

fn lowest_common_ancestor_in_layer(tree: &UiTree, a: NodeId, b: NodeId) -> Option<NodeId> {
    let a_ancestors: BTreeSet<NodeId> = successors(tree.parent(a), |&n| {
        (!tree.layers().is_layer_root(n))
            .then(|| tree.parent(n))
            .flatten()
    })
    .collect();
    successors(tree.parent(b), |&n| {
        (!tree.layers().is_layer_root(n))
            .then(|| tree.parent(n))
            .flatten()
    })
    .find(|n| a_ancestors.contains(n))
}

fn is_intentional_stack_accessory(
    ui: &FretTester,
    viewport: [f32; 2],
    a: NodeId,
    a_bounds: Rect,
    b: NodeId,
    b_bounds: Rect,
) -> bool {
    let Some(lca) = lowest_common_ancestor_in_layer(&ui.tree, a, b) else {
        return false;
    };
    let is_stack = ui
        .tree
        .style(lca)
        .is_some_and(|s| s.topology == Some(ContainerTopology::Stack));
    if !is_stack {
        return false;
    }
    let Some(parent_bounds) =
        effective_visible_rect(&ui.tree, lca, viewport).or_else(|| ui.tree.visual_bounds(lca))
    else {
        return false;
    };
    let parent_area = parent_bounds.width * parent_bounds.height;
    if parent_area <= 0.0 {
        return false;
    }
    let a_area = a_bounds.width * a_bounds.height;
    let b_area = b_bounds.width * b_bounds.height;
    let (large_area, small_id, small_bounds, small_area) = if a_area >= b_area {
        (a_area, b, b_bounds, b_area)
    } else {
        (b_area, a, a_bounds, a_area)
    };
    if large_area < parent_area * 0.75 || small_area > large_area * 0.35 {
        return false;
    }
    let small_center = [
        small_bounds.x + small_bounds.width * 0.5,
        small_bounds.y + small_bounds.height * 0.5,
    ];
    point_hits_node(ui, small_center, small_id)
}

fn inspect_surface_text_contrast(
    ui: &mut FretTester,
    high_contrast: bool,
) -> Vec<TextContrastViolation> {
    let root = ui.root();
    let [w, h] = ui.viewport().size();
    let viewport_rect = Rect::new(0.0, 0.0, w, h);
    let scale = ui.scale_factor();
    let root_font_size = 16.0 * ui.environment().font_scale;
    let backdrop = ui
        .tree
        .style(root)
        .map(|style| style.background)
        .filter(|color| color.a >= 0.999)
        .unwrap_or(Color::WHITE);
    let modal_roots: Vec<NodeId> = ui
        .tree
        .surface_layers(root)
        .filter(|layer| layer.kind == LayerKind::Modal && ui.tree.is_painted(layer.root))
        .map(|layer| layer.root)
        .collect();

    let paint = {
        let (tree, text, draw) = ui.tree_text_and_draw_list();
        TextContrastPaint::capture(tree, root, text, draw, scale, viewport_rect, backdrop)
    };
    let empty_uris = BTreeMap::new();
    let mut violations = Vec::new();
    for id in ui.tree.node_ids() {
        if effective_node_opacity(&ui.tree, id) <= 0.01 || ancestor_placement_hidden(&ui.tree, id) {
            continue;
        }
        // Skip inert background text intentionally dimmed behind an active modal scrim.
        if !modal_roots.is_empty()
            && !successors(Some(id), |&n| ui.tree.parent(n)).any(|n| modal_roots.contains(&n))
        {
            continue;
        }
        let node_hc = high_contrast || ui.tree.theme_high_contrast(id);
        let Some(finding) = inspect_text_contrast(
            TextContrastInput::new(
                &ui.tree,
                id,
                &empty_uris,
                viewport_rect,
                &paint,
                root_font_size,
            )
            .with_high_contrast(node_hc),
        ) else {
            continue;
        };
        if finding.verdict() == OracleVerdict::Fail {
            let (ratio, min_ratio) = match finding.measurements() {
                Measurements::Contrast { ratio, min, .. } => (*ratio, *min),
                _ => (None, if node_hc { 7.0 } else { 4.5 }),
            };
            let text = ui
                .tree
                .text_content(id)
                .map(|t| t.as_str().to_owned())
                .unwrap_or_default();
            violations.push(TextContrastViolation {
                node: id,
                key: ui.tree.key(id).map(str::to_owned),
                text,
                ratio,
                min_ratio,
                bounds: finding.visual_bounds(),
            });
        }
    }
    violations
}

fn enclosing_layer_root(tree: &UiTree, id: NodeId) -> Option<NodeId> {
    successors(Some(id), |&n| tree.parent(n)).find(|&n| tree.layers().is_layer_root(n))
}

fn ancestor_placement_hidden(tree: &UiTree, id: NodeId) -> bool {
    successors(Some(id), |&n| tree.parent(n)).any(|n| {
        tree.layers().contains(n)
            && (!tree.is_painted(n) || tree.visual_bounds(n).is_none_or(|b| !has_area(b)))
    })
}

fn resolve_single_panel(
    ui: &FretTester,
    finder: &Finder<'_>,
    at_ms: u64,
) -> Result<NodeId, String> {
    if let Finder::Id(id) = finder {
        return ui
            .tree
            .kind(*id)
            .map(|_| *id)
            .ok_or_else(|| format!("panel node {id:?} was despawned at t={at_ms}ms"));
    }
    let snapshot = ui.snapshot();
    let matches = finder.find(&snapshot);
    match matches.as_slice() {
        [single] => Ok(*single),
        [] => Err(format!(
            "panel finder {finder:?} matched 0 nodes at t={at_ms}ms"
        )),
        many => Err(format!(
            "panel finder {finder:?} matched {} nodes ({many:?}) at t={at_ms}ms; expected 1",
            many.len()
        )),
    }
}

fn capture_overlay_opacity_sample(
    ui: &FretTester,
    wrapper: NodeId,
    panel: NodeId,
    elapsed_ms: u64,
    settled: bool,
) -> OpacitySample {
    let wrapper_painted =
        ui.tree.is_painted(wrapper) && !ancestor_placement_hidden(&ui.tree, wrapper);
    let panel_painted = ui.tree.is_painted(panel) && !ancestor_placement_hidden(&ui.tree, panel);
    let painted = wrapper_painted && panel_painted;
    let local_opacity = ui
        .tree
        .style(panel)
        .map_or(0.0, |style| clamp_opacity(style.opacity));
    let wrapper_opacity = if wrapper_painted {
        effective_node_opacity(&ui.tree, wrapper)
    } else {
        0.0
    };
    let panel_opacity = if panel_painted {
        effective_node_opacity(&ui.tree, panel)
    } else {
        0.0
    };
    let effective_opacity = wrapper_opacity.min(panel_opacity);
    OpacitySample {
        elapsed_ms,
        settled,
        node: panel,
        key: ui
            .tree
            .key(panel)
            .or_else(|| ui.tree.key(wrapper))
            .map(str::to_owned),
        label: node_label(&ui.tree, panel).or_else(|| node_label(&ui.tree, wrapper)),
        local_opacity,
        wrapper_opacity,
        panel_opacity,
        effective_opacity,
        painted,
    }
}

fn normalized_schedule(samples_ms: &[u64]) -> Vec<u64> {
    let mut schedule = if samples_ms.is_empty() {
        DEFAULT_TEMPORAL_SAMPLES_MS.to_vec()
    } else {
        samples_ms.to_vec()
    };
    schedule.sort_unstable();
    schedule.dedup();
    schedule
}

fn settle_bounded(ui: &mut FretTester, max_frames: usize) -> Result<crate::Frame, TestError> {
    ui.settle(Duration::from_secs_f64(1.0 / 60.0), max_frames.max(1))
}

fn settle_respecting_continuous(
    ui: &mut FretTester,
    max_frames: usize,
    allowed_continuous_wakes: &[WakeReason],
) -> Result<crate::Frame, TestError> {
    if allowed_continuous_wakes.is_empty() {
        return settle_bounded(ui, max_frames);
    }
    let step = Duration::from_secs_f64(1.0 / 60.0);
    let limit = max_frames.max(1);
    let continuous_window = limit.min(30);
    for frame_idx in 0..limit {
        let frame = ui.pump(step)?;
        let active = collect_wake_reasons(ui);
        let pending_motion = match frame.wake {
            WakeDemand::Parked => false,
            WakeDemand::ContinuousFrame => true,
            WakeDemand::OneShotDeadline { .. } => active.iter().any(|reason| {
                matches!(
                    reason,
                    WakeReason::Animation
                        | WakeReason::Transition
                        | WakeReason::Entrance
                        | WakeReason::Exit
                        | WakeReason::Flip
                        | WakeReason::Scroll
                )
            }),
        };
        if !frame.motion_busy && !pending_motion {
            return Ok(frame);
        }
        // On intentionally continuous demos (e.g., Skeleton pulse / Spinner / Carousel autoplay),
        // stop once transient enter/exit/transition motion finishes and only allowed wake reasons remain.
        if frame_idx + 1 >= continuous_window
            && !active.is_empty()
            && active
                .iter()
                .all(|reason| allowed_continuous_wakes.contains(reason))
        {
            return Ok(frame);
        }
    }
    Err(TestError::Unsettled(limit))
}

fn clamp_opacity(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn capture_node_palette(tree: &UiTree, node: NodeId) -> Option<NodePalette> {
    let style = tree.style(node)?;
    Some(NodePalette {
        bg: style.background,
        foreground: tree.node_foreground(node),
        border: style.border_color,
        decoration: style.decoration,
    })
}

fn color_delta(a: Color, b: Color) -> f32 {
    (a.r - b.r)
        .abs()
        .max((a.g - b.g).abs())
        .max((a.b - b.b).abs())
        .max((a.a - b.a).abs())
}

fn gradient_delta(a: Option<&Gradient>, b: Option<&Gradient>) -> f32 {
    match (a, b) {
        (None, None) => 0.0,
        (Some(_), None) | (None, Some(_)) => 1.0,
        (Some(ga), Some(gb)) => {
            let sa = ga.stops();
            let sb = gb.stops();
            let max_len = sa.len().max(sb.len());
            let mut delta = 0.0_f32;
            for i in 0..max_len {
                let ca = sa.get(i).map_or(Color::TRANSPARENT, |s| s.color);
                let cb = sb.get(i).map_or(Color::TRANSPARENT, |s| s.color);
                delta = delta.max(color_delta(ca, cb));
            }
            delta
        }
    }
}

fn decoration_delta(a: Option<&QuadDecoration>, b: Option<&QuadDecoration>) -> f32 {
    let default = QuadDecoration::default();
    let da = a.unwrap_or(&default);
    let db = b.unwrap_or(&default);
    let mut delta = 0.0_f32;
    if da.ring_width > 0.0 || db.ring_width > 0.0 {
        delta = delta.max(color_delta(da.ring_color, db.ring_color));
    }
    let shadow_len = da.shadows.len().max(db.shadows.len());
    for i in 0..shadow_len {
        let ca = da.shadows.get(i).map_or(Color::TRANSPARENT, |s| s.color());
        let cb = db.shadows.get(i).map_or(Color::TRANSPARENT, |s| s.color());
        delta = delta.max(color_delta(ca, cb));
    }
    if let (Some(ba), Some(bb)) = (&da.border_colors, &db.border_colors) {
        delta = delta
            .max(color_delta(ba.top, bb.top))
            .max(color_delta(ba.right, bb.right))
            .max(color_delta(ba.bottom, bb.bottom))
            .max(color_delta(ba.left, bb.left));
    } else if da.border_colors.is_some() != db.border_colors.is_some() {
        delta = delta.max(1.0);
    }
    delta = delta.max(gradient_delta(da.gradient.as_ref(), db.gradient.as_ref()));
    delta = delta.max(gradient_delta(
        da.border_gradient.as_deref(),
        db.border_gradient.as_deref(),
    ));
    delta
}

fn palette_delta_parts(a: &NodePalette, b: &NodePalette) -> (f32, f32) {
    let base = color_delta(a.bg, b.bg)
        .max(color_delta(a.foreground, b.foreground))
        .max(color_delta(a.border, b.border));
    let deco = decoration_delta(a.decoration.as_ref(), b.decoration.as_ref());
    (base.max(deco), deco)
}

fn linear_to_srgb(c: f32) -> f32 {
    let clamped = if c.is_finite() {
        c.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if clamped <= 0.003_130_8 {
        12.92 * clamped
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    }
}

fn relative_luminance(color: Color) -> f32 {
    0.2126 * color.r.clamp(0.0, 1.0)
        + 0.7152 * color.g.clamp(0.0, 1.0)
        + 0.0722 * color.b.clamp(0.0, 1.0)
}

fn is_chromatic_accent(color: Color, min_chroma: f32) -> bool {
    if color.a <= 0.01 {
        return false;
    }
    let r = linear_to_srgb(color.r);
    let g = linear_to_srgb(color.g);
    let b = linear_to_srgb(color.b);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    (max - min) >= min_chroma
}

fn node_label(tree: &UiTree, id: NodeId) -> Option<String> {
    tree.semantic_node(id)
        .and_then(|sem| sem.label.as_deref().map(str::to_owned))
        .or_else(|| tree.text_content(id).map(|t| t.as_str().to_owned()))
}

fn collect_wake_reasons(ui: &FretTester) -> Vec<WakeReason> {
    let now_ns = ui.tree.frame_monotonic_ns();
    let mut reasons = Vec::new();
    if let Some(snapshot) = ui.tree.surface_wake_snapshot(ui.root(), now_ns) {
        for source in &snapshot.sources {
            if !reasons.contains(&source.reason) {
                reasons.push(source.reason);
            }
        }
    }
    if ui
        .base
        .surface_timer_wake_demand(&ui.tree, ui.root(), now_ns)
        .demand()
        != WakeDemand::Parked
        && !reasons.contains(&WakeReason::Controller)
    {
        reasons.push(WakeReason::Controller);
    }
    reasons
}

fn describe_wake_sources(ui: &FretTester) -> Vec<String> {
    let now_ns = ui.tree.frame_monotonic_ns();
    let mut out = Vec::new();
    if let Some(snapshot) = ui.tree.surface_wake_snapshot(ui.root(), now_ns) {
        for source in &snapshot.sources {
            let reason = match source.reason {
                WakeReason::Caret => "Caret",
                WakeReason::Animation => "Animation",
                WakeReason::Transition => "Transition",
                WakeReason::Entrance => "Entrance",
                WakeReason::Exit => "Exit",
                WakeReason::Flip => "Flip",
                WakeReason::Scroll => "Scroll",
                WakeReason::Toast => "Toast",
                WakeReason::Tooltip => "Tooltip",
                WakeReason::TextEffect => "TextEffect",
                WakeReason::Controller => "Controller",
                other => {
                    out.push(format!("{other:?}"));
                    continue;
                }
            };
            if let Some(owner) = source.owner {
                let node = owner.node();
                let key = ui.tree.key(node).unwrap_or("");
                let label = node_label(&ui.tree, node).unwrap_or_default();
                out.push(format!(
                    "{reason}(node={node:?}, key={key:?}, label={label:?})"
                ));
            } else {
                out.push(reason.to_owned());
            }
        }
    }
    if ui
        .base
        .surface_timer_wake_demand(&ui.tree, ui.root(), now_ns)
        .demand()
        != WakeDemand::Parked
    {
        out.push("Controller(base_timer)".to_owned());
    }
    out
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        (*msg).to_owned()
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

#[derive(Debug, Clone, Copy)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[cfg(test)]
mod tests {
    use super::{SplitMix64, deterministic_bucket_index};

    #[test]
    fn cross_width_bucket_selection_matches_64bit_modulo_without_32bit_truncation() {
        let mut rng_a = SplitMix64::new(0x5EED_9401);
        let mut rng_b = SplitMix64::new(0x5EED_9401);
        let buckets = [3usize, 5, 7, 11, 13, 17, 19, 23];
        let mut picked_a = Vec::new();
        let mut picked_b = Vec::new();
        let mut differed_from_u32_truncation = false;
        for &len in &buckets {
            let idx = deterministic_bucket_index(&mut rng_a, len);
            let raw = rng_b.next_u64();
            let expected_u64 = (raw % (len as u64)) as usize;
            let truncated_u32 = ((raw as u32) as usize) % len;
            if expected_u64 != truncated_u32 {
                differed_from_u32_truncation = true;
            }
            picked_a.push(idx);
            picked_b.push(expected_u64);
        }
        assert_eq!(picked_a, picked_b);
        assert!(
            differed_from_u32_truncation,
            "test seed/buckets should prove u64 modulo diverges from naive u32 truncation"
        );
    }
}
