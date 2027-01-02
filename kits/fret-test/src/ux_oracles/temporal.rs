use std::{fmt::Write as _, time::Duration};

use fret_core::NodeId;
use fret_render::Color;

use crate::{Finder, FretTester};

use super::{
    DEFAULT_MAX_SNAP_CHANNEL_DELTA, DEFAULT_MIN_OVERLAY_OPACITY, DEFAULT_TEMPORAL_SAMPLES_MS,
    helpers::{
        NodePalette, ancestor_placement_hidden, capture_node_palette, clamp_opacity,
        effective_node_opacity, node_label, normalized_schedule, palette_delta_parts,
        resolve_overlay_panel, resolve_single_panel, settle_bounded,
    },
};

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
        self.sample_overlay_with(ui, |ui, at_ms| {
            resolve_single_panel(ui, panel_finder, at_ms)
        })
    }

    /// Samples a known wrapper/layer [`NodeId`] across every configured timestamp plus `settled`.
    pub fn sample_overlay_enter_node(
        &self,
        ui: &mut FretTester,
        wrapper: NodeId,
    ) -> Result<OpaqueOverlayReport, String> {
        self.sample_overlay_with(ui, |_, _| Ok(wrapper))
    }

    fn sample_overlay_with(
        &self,
        ui: &mut FretTester,
        mut resolve_wrapper: impl FnMut(&FretTester, u64) -> Result<NodeId, String>,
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
            let wrapper = resolve_wrapper(ui, target_ms)?;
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
        let wrapper = resolve_wrapper(ui, prev_ms)?;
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

pub(super) fn capture_overlay_opacity_sample(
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
