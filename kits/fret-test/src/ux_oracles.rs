//! Universal UX craft oracles for temporal mid-frame fidelity, global focus uniqueness,
//! and deterministic interactive story sweeps (Plan 94 Part 1).

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    iter::successors,
    panic::{AssertUnwindSafe, catch_unwind},
    time::Duration,
};

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId, PseudoState,
    SeatId, UiTree, WakeDemand, WakeReason,
    behaviors::LayerKind,
    input::{NavDirection, PointerPhase},
    layout::{ContainerTopology, Display, Position},
    observe::SnapshotNode,
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::store::EvaluationFaultCounts;
use fret_render::{Color, Rect};

use crate::{
    Finder, FretTester, Output,
    semantics::{has_area, visible_in},
};

/// Default non-settled timestamps (milliseconds since action) sampled by [`TemporalCraftOracle`].
pub const DEFAULT_TEMPORAL_SAMPLES_MS: &[u64] = &[0, 16, 40, 120];

/// Default minimum panel opacity required across every enter frame to prevent ghost bleed.
pub const DEFAULT_MIN_OVERLAY_OPACITY: f32 = 0.99;

/// Default maximum allowed per-channel color delta for atomic appearance snaps.
pub const DEFAULT_MAX_SNAP_CHANNEL_DELTA: f32 = 0.0;

// ---------------------------------------------------------------------------
// Pillar 1 — TemporalCraftOracle
// ---------------------------------------------------------------------------

/// One opacity measurement captured during an overlay enter sequence.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct OpacitySample {
    pub elapsed_ms: u64,
    pub settled: bool,
    pub node: NodeId,
    pub key: Option<String>,
    pub label: Option<String>,
    pub local_opacity: f32,
    pub effective_opacity: f32,
    pub painted: bool,
}

/// Summary of an overlay enter opacity sweep across intermediate and settled frames.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct OpaqueOverlayReport {
    pub samples: Vec<OpacitySample>,
    pub min_opacity: f32,
    pub violations: Vec<OpacitySample>,
}

impl OpaqueOverlayReport {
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
                "  - {phase}: node={:?} key={:?} label={:?} painted={} local_opacity={:.4} effective_opacity={:.4}",
                sample.node,
                sample.key,
                sample.label,
                sample.painted,
                sample.local_opacity,
                sample.effective_opacity,
            );
        }
        out
    }
}

/// Per-node color comparison between Frame 0 (`t = 0ms`) and later / settled frames.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AppearanceColorSample {
    pub node: NodeId,
    pub key: Option<String>,
    pub label: Option<String>,
    pub frame0_bg: Color,
    pub settled_bg: Color,
    pub frame0_text: Color,
    pub settled_text: Color,
    pub frame0_border: Color,
    pub settled_border: Color,
    pub max_channel_delta: f32,
}

/// Summary of an atomic appearance-snap verification across target nodes.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AppearanceSnapReport {
    pub samples: Vec<AppearanceColorSample>,
    pub max_channel_delta: f32,
    pub violations: Vec<AppearanceColorSample>,
}

impl AppearanceSnapReport {
    /// Returns `true` when every target node snapped to its final settled palette on Frame 0.
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    /// Formats per-node Frame 0 vs settled color deltas for failure output.
    pub fn format_diagnostics(&self) -> String {
        let mut out = format!(
            "AppearanceSnapReport (max_channel_delta={:.6}, nodes={}, violations={}):\n",
            self.max_channel_delta,
            self.samples.len(),
            self.violations.len()
        );
        for sample in &self.violations {
            let _ = writeln!(
                out,
                "  - node={:?} key={:?} label={:?} delta={:.6}\n      bg:     frame0={:?} vs settled={:?}\n      text:   frame0={:?} vs settled={:?}\n      border: frame0={:?} vs settled={:?}",
                sample.node,
                sample.key,
                sample.label,
                sample.max_channel_delta,
                sample.frame0_bg,
                sample.settled_bg,
                sample.frame0_text,
                sample.settled_text,
                sample.frame0_border,
                sample.settled_border,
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
    /// Maximum allowed RGBA channel delta between `t = 0ms` and intermediate/settled frames.
    pub max_snap_channel_delta: f32,
    /// Frame cap passed to [`FretTester::settle`] when settling after intermediate samples.
    pub max_settle_frames: usize,
}

impl Default for TemporalCraftOracle {
    fn default() -> Self {
        Self {
            samples_ms: DEFAULT_TEMPORAL_SAMPLES_MS.to_vec(),
            min_overlay_opacity: DEFAULT_MIN_OVERLAY_OPACITY,
            max_snap_channel_delta: DEFAULT_MAX_SNAP_CHANNEL_DELTA,
            max_settle_frames: 240,
        }
    }
}

impl TemporalCraftOracle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_samples_ms(mut self, samples_ms: impl Into<Vec<u64>>) -> Self {
        self.samples_ms = samples_ms.into();
        self
    }

    pub fn with_min_overlay_opacity(mut self, min_overlay_opacity: f32) -> Self {
        self.min_overlay_opacity = min_overlay_opacity;
        self
    }

    pub fn with_max_snap_channel_delta(mut self, max_snap_channel_delta: f32) -> Self {
        self.max_snap_channel_delta = max_snap_channel_delta;
        self
    }

    /// Samples an overlay panel resolved through `panel_finder` at every configured timestamp
    /// plus `settled`, returning a structured report without panicking.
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
            let node = resolve_single_panel(ui, panel_finder, target_ms)?;
            let sample = capture_opacity_sample(ui, node, target_ms, false);
            min_opacity = min_opacity.min(sample.effective_opacity);
            if !sample.painted || sample.effective_opacity < self.min_overlay_opacity {
                violations.push(sample.clone());
            }
            samples.push(sample);
        }

        let settled_frame = settle_bounded(ui, self.max_settle_frames)
            .map_err(|err| format!("settle failed after overlay enter: {err}"))?;
        let node = resolve_single_panel(ui, panel_finder, prev_ms)?;
        let settled_ms = u64::try_from(settled_frame.elapsed.as_millis()).unwrap_or(u64::MAX);
        let settled_sample = capture_opacity_sample(ui, node, settled_ms, true);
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

    /// Samples a known panel [`NodeId`] across every configured timestamp plus `settled`.
    pub fn sample_overlay_enter_node(
        &self,
        ui: &mut FretTester,
        panel: NodeId,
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
            let sample = capture_opacity_sample(ui, panel, target_ms, false);
            min_opacity = min_opacity.min(sample.effective_opacity);
            if !sample.painted || sample.effective_opacity < self.min_overlay_opacity {
                violations.push(sample.clone());
            }
            samples.push(sample);
        }

        let settled_frame = settle_bounded(ui, self.max_settle_frames)
            .map_err(|err| format!("settle failed after overlay enter: {err}"))?;
        let settled_ms = u64::try_from(settled_frame.elapsed.as_millis()).unwrap_or(u64::MAX);
        let settled_sample = capture_opacity_sample(ui, panel, settled_ms, true);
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

    /// Triggers an appearance change, captures Frame 0 (`t = 0ms`) colors on `target_nodes`,
    /// steps intermediate frames plus `settled`, and reports any mid-transition interpolation.
    pub fn sample_atomic_appearance_snap(
        &self,
        ui: &mut FretTester,
        target_nodes: &[NodeId],
        trigger: impl FnOnce(&mut FretTester),
    ) -> Result<AppearanceSnapReport, String> {
        if target_nodes.is_empty() {
            return Err("assert_atomic_appearance_snap requires at least one target node".into());
        }
        trigger(ui);
        ui.pump(Duration::ZERO)
            .map_err(|err| format!("pump at t=0ms failed: {err}"))?;

        let frame0: Vec<(NodeId, Color, Color, Color)> = target_nodes
            .iter()
            .map(|&node| {
                let style = ui
                    .tree
                    .style(node)
                    .ok_or_else(|| format!("target node {node:?} missing style at t=0ms"))?;
                Ok((node, style.background, style.text_color, style.border_color))
            })
            .collect::<Result<Vec<_>, String>>()?;

        let mut peak_deltas = vec![0.0_f32; frame0.len()];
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
            for (index, &(node, bg0, text0, border0)) in frame0.iter().enumerate() {
                if let Some(style) = ui.tree.style(node) {
                    let delta = max_palette_delta(
                        (bg0, text0, border0),
                        (style.background, style.text_color, style.border_color),
                    );
                    peak_deltas[index] = peak_deltas[index].max(delta);
                }
            }
        }

        let _ = settle_bounded(ui, self.max_settle_frames)
            .map_err(|err| format!("settle failed after appearance trigger: {err}"))?;

        let mut samples = Vec::with_capacity(frame0.len());
        let mut violations = Vec::new();
        let mut max_channel_delta = 0.0_f32;
        for (index, (node, frame0_bg, frame0_text, frame0_border)) in frame0.into_iter().enumerate()
        {
            let style = ui
                .tree
                .style(node)
                .ok_or_else(|| format!("target node {node:?} missing style after settle"))?;
            let settled_delta = max_palette_delta(
                (frame0_bg, frame0_text, frame0_border),
                (style.background, style.text_color, style.border_color),
            );
            let node_delta = peak_deltas[index].max(settled_delta);
            max_channel_delta = max_channel_delta.max(node_delta);
            let sample = AppearanceColorSample {
                node,
                key: ui.tree.key(node).map(str::to_owned),
                label: node_label(&ui.tree, node),
                frame0_bg,
                settled_bg: style.background,
                frame0_text,
                settled_text: style.text_color,
                frame0_border,
                settled_border: style.border_color,
                max_channel_delta: node_delta,
            };
            if node_delta > self.max_snap_channel_delta {
                violations.push(sample.clone());
            }
            samples.push(sample);
        }

        Ok(AppearanceSnapReport {
            samples,
            max_channel_delta,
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

    /// Asserts that `target_nodes` reach their exact settled background/text/border colors on
    /// Frame 0 (`t = 0ms`) immediately after `trigger` with zero mid-transition interpolation.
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
            "TemporalCraftOracle detected mid-transition appearance interpolation:\n{}",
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

// ---------------------------------------------------------------------------
// Pillar 2 — SingleFocusOracle
// ---------------------------------------------------------------------------

/// Visual mechanism through which a node paints a focus-ring indicator.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FocusRingKind {
    OutlineRing {
        width: f32,
        offset: f32,
        color: Color,
    },
    InsetShadowRing {
        spread: f32,
        blur: f32,
        color: Color,
    },
}

/// One painted node exhibiting a focus-ring visual on the inspected surface.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FocusRingHit {
    pub node: NodeId,
    pub key: Option<String>,
    pub label: Option<String>,
    pub role: SemanticsRole,
    pub pseudo_state: PseudoState,
    pub bounds: Rect,
    pub kind: FocusRingKind,
}

/// Result of inspecting global keyboard focus and painted focus rings across all active layers.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SingleFocusReport {
    pub focused: Option<NodeId>,
    pub focused_nodes: Vec<NodeId>,
    pub ring_hits: Vec<FocusRingHit>,
    pub high_contrast: bool,
    max_focused_nodes: usize,
    allow_multiple_rings_in_high_contrast: bool,
}

impl SingleFocusReport {
    /// Returns `true` when keyboard focus count `<= max_focused_nodes` and painted focus rings
    /// `<= 1` (or high-contrast exemption applies).
    pub fn is_clean(&self) -> bool {
        let focus_ok = self.focused_nodes.len() <= self.max_focused_nodes;
        let rings_ok = (self.high_contrast && self.allow_multiple_rings_in_high_contrast)
            || self.ring_hits.len() <= 1;
        focus_ok && rings_ok
    }

    /// Formats a detailed diagnostic enumerating every focused node and painted focus ring.
    pub fn format_diagnostics(&self) -> String {
        let mut out = format!(
            "SingleFocusReport (high_contrast={}, focused={:?}, focused_nodes={}, ring_hits={}):\n",
            self.high_contrast,
            self.focused,
            self.focused_nodes.len(),
            self.ring_hits.len()
        );
        if self.focused_nodes.len() > self.max_focused_nodes {
            let _ = writeln!(out, "  Focused nodes (> {}):", self.max_focused_nodes);
            for &node in &self.focused_nodes {
                let _ = writeln!(out, "    - {node:?}");
            }
        }
        if !self.ring_hits.is_empty() {
            let _ = writeln!(out, "  Painted focus rings:");
            for hit in &self.ring_hits {
                let _ = writeln!(
                    out,
                    "    - node={:?} key={:?} label={:?} role={:?} state={:?} bounds={:?} kind={:?}",
                    hit.node, hit.key, hit.label, hit.role, hit.pseudo_state, hit.bounds, hit.kind,
                );
            }
        }
        out
    }
}

/// Pillar 2 oracle: enforces at most one keyboard-focused node and at most one simultaneously
/// painted focus-ring visual across active surfaces and layers in non-High-Contrast themes.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SingleFocusOracle {
    /// Minimum inset box-shadow spread (logical px) treated as a focus-ring stroke.
    pub min_inset_spread: f32,
    /// Maximum inset box-shadow blur radius (logical px) treated as a crisp ring stroke.
    pub max_inset_blur: f32,
    /// Minimum alpha required for a ring or inset stroke to count as visible.
    pub min_ring_alpha: f32,
    /// Minimum sRGB chroma (`max(r,g,b) - min(r,g,b)`) distinguishing focus/accent hues from
    /// neutral gray dividers when matching inset shadows or 1px decorative outlines.
    pub min_accent_chroma: f32,
    /// Maximum simultaneously focused nodes allowed across the snapshot (default `1`).
    pub max_focused_nodes: usize,
    /// When `true`, allows dual focus/active indicators in High Contrast themes.
    pub allow_multiple_rings_in_high_contrast: bool,
}

impl Default for SingleFocusOracle {
    fn default() -> Self {
        Self {
            min_inset_spread: 1.5,
            max_inset_blur: 1.5,
            min_ring_alpha: 0.25,
            min_accent_chroma: 0.12,
            max_focused_nodes: 1,
            allow_multiple_rings_in_high_contrast: true,
        }
    }
}

impl SingleFocusOracle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inspects every painted node across active surfaces and layers using the surface's own
    /// high-contrast flag.
    pub fn inspect(&self, ui: &FretTester) -> SingleFocusReport {
        self.inspect_with_high_contrast(ui, ui.tree.theme_high_contrast(ui.root()))
    }

    /// Inspects every painted node with an explicit `high_contrast` theme flag.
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
        snapshot: &fret_core::observe::UiSnapshot,
        high_contrast: bool,
    ) -> SingleFocusReport {
        let viewport = ui.viewport().size;
        let focused = ui.tree.focused();

        let mut focused_nodes = Vec::new();
        for node in &snapshot.nodes {
            if node.state.contains(PseudoState::FOCUSED) {
                focused_nodes.push(node.id);
            }
        }
        if let Some(primary) = focused
            && !focused_nodes.contains(&primary)
        {
            focused_nodes.push(primary);
        }

        let mut ring_hits = Vec::new();
        for id in ui.tree.node_ids() {
            if !ui.tree.is_painted(id) || ancestor_placement_hidden(&ui.tree, id) {
                continue;
            }
            if effective_node_opacity(&ui.tree, id) <= 0.01 {
                continue;
            }
            let Some(bounds) = ui.tree.visual_bounds(id) else {
                continue;
            };
            if !visible_in(&ui.tree, id, bounds, viewport) {
                continue;
            }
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

            let outline_hit =
                if decoration.ring_width > 0.0 && decoration.ring_color.a >= self.min_ring_alpha {
                    // Ignore static achromatic cutouts/hairlines on inactive nodes:
                    // - non-focusable cutouts (e.g., Avatar 2px surface.base cutouts, HUD progress tracks)
                    // - 1px neutral contrast halos on unfocused markers (e.g., ColorPicker thumb marker)
                    let static_achromatic_chrome = !focus_or_active
                        && !is_chromatic_accent(decoration.ring_color, self.min_accent_chroma)
                        && (!focusable || decoration.ring_width <= 1.0);
                    (!static_achromatic_chrome).then_some(FocusRingKind::OutlineRing {
                        width: decoration.ring_width,
                        offset: decoration.ring_offset,
                        color: decoration.ring_color,
                    })
                } else {
                    None
                };

            let kind = outline_hit.or_else(|| {
                decoration.shadows.iter().find_map(|shadow| {
                    let is_ring_shape = shadow.inset
                        && shadow.spread >= self.min_inset_spread
                        && shadow.blur <= self.max_inset_blur
                        && shadow.color.a >= self.min_ring_alpha;
                    if !is_ring_shape {
                        return None;
                    }
                    let matches_hue_or_focus =
                        is_chromatic_accent(shadow.color, self.min_accent_chroma)
                            || focus_or_active;
                    matches_hue_or_focus.then_some(FocusRingKind::InsetShadowRing {
                        spread: shadow.spread,
                        blur: shadow.blur,
                        color: shadow.color,
                    })
                })
            });

            if let Some(kind) = kind {
                ring_hits.push(FocusRingHit {
                    node: id,
                    key: ui.tree.key(id).map(str::to_owned),
                    label: node_label(&ui.tree, id),
                    role,
                    pseudo_state,
                    bounds,
                    kind,
                });
            }
        }

        SingleFocusReport {
            focused,
            focused_nodes,
            ring_hits,
            high_contrast,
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
// Pillar 4 — InteractiveStorySweep
// ---------------------------------------------------------------------------

/// Configuration for [`InteractiveStorySweep`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct StorySweepConfig {
    /// Deterministic PRNG seed controlling tie-breaking and control traversal order.
    pub seed: u64,
    /// Maximum number of interactive control steps executed in one sweep.
    pub max_steps: usize,
    /// Explicit high-contrast mode override (combined with `tree.theme_high_contrast(root)`).
    pub high_contrast: bool,
    /// Intermediate timestamps sampled whenever an interactive step opens a floating overlay.
    pub temporal_samples_ms: Vec<u64>,
    /// Minimum required opacity on opened floating overlay panels.
    pub min_overlay_opacity: f32,
    /// Minimum intersection width & height (logical px) before sibling controls count as overlapping.
    pub overlap_tolerance_px: f32,
    /// Minimum overlap area (px^2) before sibling controls count as severely overlapping.
    pub min_overlap_area_px2: f32,
    /// Minimum fraction of the smaller control's area overlapped before reporting a defect.
    pub min_overlap_ratio: f32,
    /// Whether to assert `WakeDemand::Parked` after settling once focus is blurred.
    pub check_parked_wake: bool,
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
            max_settle_frames: 180,
        }
    }
}

/// Specific UX invariant violation observed during an [`InteractiveStorySweep`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SweepDefectKind {
    EvaluationFault {
        counts: EvaluationFaultCounts,
    },
    ControllerPanic {
        message: String,
    },
    DualFocus {
        report: SingleFocusReport,
    },
    TranslucentOverlayEnter {
        overlay: NodeId,
        key: Option<String>,
        label: Option<String>,
        min_opacity: f32,
        samples: Vec<OpacitySample>,
    },
    SiblingControlOverlap {
        first_key: Option<String>,
        first_label: Option<String>,
        first_role: SemanticsRole,
        first_bounds: Rect,
        second_key: Option<String>,
        second_label: Option<String>,
        second_role: SemanticsRole,
        second_bounds: Rect,
        overlap: Rect,
    },
    UnparkedWake {
        wake: WakeDemand,
        reasons: Vec<String>,
    },
}

/// One recorded defect with the step context that produced it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SweepDefect {
    pub step_index: usize,
    pub step_description: String,
    pub kind: SweepDefectKind,
}

/// Complete report produced by [`InteractiveStorySweep::sweep`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct StorySweepReport {
    pub steps_executed: usize,
    pub controls_exercised: Vec<String>,
    pub overlays_sampled: usize,
    pub defects: Vec<SweepDefect>,
    pub final_wake: WakeDemand,
}

impl StorySweepReport {
    pub fn is_clean(&self) -> bool {
        self.defects.is_empty()
    }
}

/// Pillar 4 harness: deterministic, seeded interactive walker exercising buttons, tabs, toggles,
/// sliders/spinbuttons, text inputs, and popovers/pickers while asserting all UX craft invariants.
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
        let temporal_oracle = TemporalCraftOracle::new()
            .with_samples_ms(self.config.temporal_samples_ms.clone())
            .with_min_overlay_opacity(self.config.min_overlay_opacity);
        let mut defects = Vec::new();
        let mut controls_exercised = Vec::new();
        let mut visited_identities = BTreeSet::<String>::new();
        let mut visited_nodes = BTreeSet::<NodeId>::new();
        let mut overlays_sampled = 0usize;
        let mut steps_executed = 0usize;
        let mut prev_faults = EvaluationFaultCounts::default();
        let high_contrast = self.config.high_contrast || ui.tree.theme_high_contrast(ui.root());

        // Step 0: audit initial settled/mounted frame before any interaction.
        self.audit_step_state(
            ui,
            0,
            "initial-mount",
            high_contrast,
            &mut prev_faults,
            &mut defects,
        );

        for step in 1..=self.config.max_steps {
            let candidates = discover_interactive_controls(ui, &visited_nodes, &visited_identities);
            let Some(target) = select_candidate(&candidates, &mut rng) else {
                break;
            };
            visited_nodes.insert(target.node);
            visited_identities.insert(target.identity.clone());
            controls_exercised.push(target.description.clone());
            steps_executed += 1;

            let layers_before = active_overlay_roots(ui);
            let step_desc = target.description.clone();
            let action_result = catch_unwind(AssertUnwindSafe(|| {
                exercise_control(ui, &target);
                let output = ui.take_output();
                on_output(ui, output);
                ui.pump(Duration::ZERO)
            }));

            match action_result {
                Err(payload) => {
                    defects.push(SweepDefect {
                        step_index: step,
                        step_description: step_desc,
                        kind: SweepDefectKind::ControllerPanic {
                            message: panic_message(payload),
                        },
                    });
                    break;
                }
                Ok(Err(err)) => {
                    defects.push(SweepDefect {
                        step_index: step,
                        step_description: step_desc,
                        kind: SweepDefectKind::ControllerPanic {
                            message: err.to_string(),
                        },
                    });
                    break;
                }
                Ok(Ok(_)) => {}
            }

            // Detect any newly opened floating overlay layers and run TemporalCraftOracle on them.
            let layers_after = active_overlay_roots(ui);
            let new_overlays: Vec<NodeId> = layers_after
                .into_iter()
                .filter(|root| !layers_before.contains(root))
                .collect();

            if !new_overlays.is_empty() {
                let mut sampled_panels = Vec::new();
                for &layer_root in &new_overlays {
                    let panel = overlay_panel_node(&ui.tree, layer_root);
                    sampled_panels.push((layer_root, panel));
                }
                // Sample all newly opened overlays together along the temporal schedule.
                let schedule = normalized_schedule(&self.config.temporal_samples_ms);
                let mut per_panel: BTreeMap<NodeId, Vec<OpacitySample>> = BTreeMap::new();
                let mut prev_ms = 0u64;
                for &target_ms in &schedule {
                    if target_ms > 0 {
                        let delta = target_ms.saturating_sub(prev_ms);
                        prev_ms = target_ms;
                        let _ = ui.pump(Duration::from_millis(delta));
                    }
                    for &(_, panel) in &sampled_panels {
                        if ui.tree.kind(panel).is_some() {
                            per_panel
                                .entry(panel)
                                .or_default()
                                .push(capture_opacity_sample(ui, panel, target_ms, false));
                        }
                    }
                }
                let settled_ms = settle_bounded(ui, self.config.max_settle_frames)
                    .map(|frame| u64::try_from(frame.elapsed.as_millis()).unwrap_or(u64::MAX))
                    .unwrap_or(prev_ms);
                for &(_, panel) in &sampled_panels {
                    if ui.tree.kind(panel).is_some() {
                        per_panel
                            .entry(panel)
                            .or_default()
                            .push(capture_opacity_sample(ui, panel, settled_ms, true));
                    }
                }
                for (layer_root, panel) in sampled_panels {
                    if let Some(samples) = per_panel.remove(&panel) {
                        overlays_sampled += 1;
                        let min_opacity = samples
                            .iter()
                            .map(|s| s.effective_opacity)
                            .fold(1.0_f32, f32::min);
                        let has_translucent = samples.iter().any(|sample| {
                            !sample.painted
                                || sample.effective_opacity < temporal_oracle.min_overlay_opacity
                        });
                        if has_translucent {
                            defects.push(SweepDefect {
                                step_index: step,
                                step_description: format!("{step_desc} -> overlay"),
                                kind: SweepDefectKind::TranslucentOverlayEnter {
                                    overlay: panel,
                                    key: ui
                                        .tree
                                        .key(panel)
                                        .or_else(|| ui.tree.key(layer_root))
                                        .map(str::to_owned),
                                    label: node_label(&ui.tree, panel)
                                        .or_else(|| node_label(&ui.tree, layer_root)),
                                    min_opacity,
                                    samples,
                                },
                            });
                        }
                    }
                }
            } else if self.config.check_parked_wake {
                // Advance briefly so fast transitions/state settle before inspecting.
                let _ = ui.pump(Duration::from_millis(16));
                let _ = settle_bounded(ui, 12);
            } else {
                // Intentionally continuous story: advance one frame without spinning on settle.
                let _ = ui.pump(Duration::from_millis(16));
            }

            self.audit_step_state(
                ui,
                step,
                &step_desc,
                high_contrast,
                &mut prev_faults,
                &mut defects,
            );

            // If an overlay opened during this step, also exercise keyboard focus (Tab) inside it
            // and then dismiss via Escape so remaining controls underneath stay reachable.
            if !new_overlays.is_empty() {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    send_key(ui, KeyCode::Tab);
                    let _ = ui.pump(Duration::ZERO);
                }));
                self.audit_step_state(
                    ui,
                    step,
                    &format!("{step_desc} -> Tab"),
                    high_contrast,
                    &mut prev_faults,
                    &mut defects,
                );
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    send_key(ui, KeyCode::Escape);
                    let output = ui.take_output();
                    on_output(ui, output);
                    let _ = settle_bounded(ui, 45);
                }));
            }
        }

        // Keyboard Tab sweep (3 hops) to catch focus-visible dual rings across keyboard navigation.
        for hop in 1..=3 {
            let step_desc = format!("keyboard-tab-{hop}");
            let tab_result = catch_unwind(AssertUnwindSafe(|| {
                send_key(ui, KeyCode::Tab);
                let output = ui.take_output();
                on_output(ui, output);
                ui.pump(Duration::ZERO)
            }));
            if let Err(payload) = tab_result {
                defects.push(SweepDefect {
                    step_index: steps_executed + hop,
                    step_description: step_desc,
                    kind: SweepDefectKind::ControllerPanic {
                        message: panic_message(payload),
                    },
                });
                break;
            }
            self.audit_step_state(
                ui,
                steps_executed + hop,
                &step_desc,
                high_contrast,
                &mut prev_faults,
                &mut defects,
            );
        }

        // Dismiss any lingering overlays and clear text-caret focus before checking WakeDemand::Parked.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            send_key(ui, KeyCode::Escape);
            let output = ui.take_output();
            on_output(ui, output);
            ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
            let _ = ui.pump(Duration::ZERO);
        }));

        let final_wake = if self.config.check_parked_wake {
            match settle_bounded(ui, self.config.max_settle_frames) {
                Ok(frame) => frame.wake,
                Err(_) => ui
                    .pump(Duration::from_millis(16))
                    .map_or(WakeDemand::ContinuousFrame, |frame| frame.wake),
            }
        } else {
            ui.pump(Duration::from_millis(16))
                .map_or(WakeDemand::ContinuousFrame, |frame| frame.wake)
        };

        if self.config.check_parked_wake && final_wake != WakeDemand::Parked {
            let reasons = describe_wake_sources(ui);
            let only_caret = !reasons.is_empty()
                && reasons
                    .iter()
                    .all(|reason| reason.starts_with("Caret(") || reason == "Caret");
            if !only_caret {
                defects.push(SweepDefect {
                    step_index: steps_executed + 4,
                    step_description: "final-settle-wake".into(),
                    kind: SweepDefectKind::UnparkedWake {
                        wake: final_wake,
                        reasons,
                    },
                });
            }
        }

        StorySweepReport {
            steps_executed,
            controls_exercised,
            overlays_sampled,
            defects,
            final_wake,
        }
    }

    fn audit_step_state(
        &self,
        ui: &FretTester,
        step_index: usize,
        step_description: &str,
        high_contrast: bool,
        prev_faults: &mut EvaluationFaultCounts,
        defects: &mut Vec<SweepDefect>,
    ) {
        let focus_oracle = SingleFocusOracle::new();
        let current_faults = ui.store.evaluation_faults();
        if current_faults != *prev_faults {
            let delta = EvaluationFaultCounts {
                zero_divisor: current_faults
                    .zero_divisor
                    .saturating_sub(prev_faults.zero_divisor),
                integer_overflow: current_faults
                    .integer_overflow
                    .saturating_sub(prev_faults.integer_overflow),
                non_finite: current_faults
                    .non_finite
                    .saturating_sub(prev_faults.non_finite),
                inverted_clamp: current_faults
                    .inverted_clamp
                    .saturating_sub(prev_faults.inverted_clamp),
                animation_delay_out_of_range: current_faults
                    .animation_delay_out_of_range
                    .saturating_sub(prev_faults.animation_delay_out_of_range),
            };
            *prev_faults = current_faults;
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                kind: SweepDefectKind::EvaluationFault { counts: delta },
            });
        }

        let snapshot = ui.snapshot();
        let focus_report =
            focus_oracle.inspect_snapshot_with_high_contrast(ui, &snapshot, high_contrast);
        if !focus_report.is_clean() {
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                kind: SweepDefectKind::DualFocus {
                    report: focus_report,
                },
            });
        }

        let overlaps = detect_sibling_control_overlaps(
            ui,
            &snapshot,
            self.config.overlap_tolerance_px,
            self.config.min_overlap_area_px2,
            self.config.min_overlap_ratio,
        );
        for overlap in overlaps {
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                kind: overlap,
            });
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

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ControlCandidate {
    node: NodeId,
    role: SemanticsRole,
    identity: String,
    description: String,
    center: [f32; 2],
    bounds: Rect,
    priority: u8,
    has_text_edit: bool,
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

fn role_priority(role: SemanticsRole, has_popup: bool) -> u8 {
    if has_popup {
        return 0;
    }
    match role {
        SemanticsRole::ComboBox => 0,
        SemanticsRole::Button | SemanticsRole::Link => 1,
        SemanticsRole::Tab => 2,
        SemanticsRole::Switch | SemanticsRole::CheckBox | SemanticsRole::RadioButton => 3,
        SemanticsRole::Slider | SemanticsRole::SpinButton => 4,
        SemanticsRole::TextInput | SemanticsRole::SearchBox | SemanticsRole::MultilineTextInput => {
            5
        }
        SemanticsRole::MenuItem
        | SemanticsRole::MenuItemCheckBox
        | SemanticsRole::MenuItemRadio
        | SemanticsRole::Option
        | SemanticsRole::TreeItem => 6,
        _ => 7,
    }
}

fn discover_interactive_controls(
    ui: &FretTester,
    visited_nodes: &BTreeSet<NodeId>,
    visited_identities: &BTreeSet<String>,
) -> Vec<ControlCandidate> {
    let snapshot = ui.snapshot();
    let viewport = ui.viewport().size;
    let mut out = Vec::new();
    for node in &snapshot.nodes {
        if visited_nodes.contains(&node.id) {
            continue;
        }
        let sem = &node.semantics;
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
            .text_edit(node.id)
            .is_some_and(|edit| edit.config().is_some());
        if !is_interactive_role(sem.role) && !has_text_edit {
            continue;
        }
        let Some(bounds) = ui.tree.visual_bounds(node.id) else {
            continue;
        };
        if !visible_in(&ui.tree, node.id, bounds, viewport) {
            continue;
        }
        let center = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        if !(0.0..viewport[0]).contains(&center[0]) || !(0.0..viewport[1]).contains(&center[1]) {
            continue;
        }
        let hit = ui.tree.hit_test(ui.root(), center);
        let hittable = successors(hit, |&id| {
            ui.tree
                .parent(id)
                .filter(|_| id != ui.root() && !ui.tree.layers().is_layer_root(id))
        })
        .any(|id| id == node.id);
        if !hittable {
            continue;
        }
        let key = node.key.as_deref().unwrap_or("");
        let label = sem.label.as_deref().unwrap_or("");
        let identity = format!(
            "{:?}:{}:{}:{:.0}x{:.0}",
            sem.role,
            key,
            label,
            bounds.x.round(),
            bounds.y.round()
        );
        if visited_identities.contains(&identity) {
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
            format!("{:?}({:?})", sem.role, node.id)
        };
        out.push(ControlCandidate {
            node: node.id,
            role: sem.role,
            identity,
            description,
            center,
            bounds,
            priority: role_priority(sem.role, has_popup),
            has_text_edit,
        });
    }
    out.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.bounds.y.total_cmp(&b.bounds.y))
            .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
            .then_with(|| a.identity.cmp(&b.identity))
    });
    out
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
    let pick = (rng.next_u64() as usize) % bucket_end;
    Some(candidates[pick].clone())
}

fn exercise_control(ui: &mut FretTester, target: &ControlCandidate) {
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

fn active_overlay_roots(ui: &FretTester) -> BTreeSet<NodeId> {
    ui.tree
        .surface_layers(ui.root())
        .filter(|layer| {
            layer.root != ui.root()
                && !matches!(layer.kind, LayerKind::Tooltip)
                && ui.tree.is_painted(layer.root)
                && !ancestor_placement_hidden(&ui.tree, layer.root)
        })
        .map(|layer| layer.root)
        .collect()
}

/// Resolves the primary visible surface panel inside an overlay layer: prefers the layer root
/// itself when it paints a background/border or animates opacity `< 0.99`, otherwise locates the
/// largest painted child surface box (background alpha >= 0.5) inside the layer.
fn overlay_panel_node(tree: &UiTree, layer_root: NodeId) -> NodeId {
    let root_opacity = effective_node_opacity(tree, layer_root);
    if root_opacity < DEFAULT_MIN_OVERLAY_OPACITY {
        return layer_root;
    }
    if let Some(style) = tree.style(layer_root)
        && (style.background.a >= 0.5 || style.border_width > 0.0)
    {
        return layer_root;
    }
    let mut best: Option<(f32, NodeId)> = None;
    let mut stack = vec![layer_root];
    while let Some(node) = stack.pop() {
        for &child in tree.children(node) {
            if !tree.is_painted(child) {
                continue;
            }
            if let Some(style) = tree.style(child) {
                if style.opacity < DEFAULT_MIN_OVERLAY_OPACITY {
                    return child;
                }
                if (style.background.a >= 0.5 || style.border_width > 0.0)
                    && let Some(bounds) = tree.visual_bounds(child)
                    && has_area(bounds)
                {
                    let area = bounds.width * bounds.height;
                    if best.is_none_or(|(best_area, _)| area > best_area) {
                        best = Some((area, child));
                    }
                }
            }
            stack.push(child);
        }
    }
    best.map_or(layer_root, |(_, id)| id)
}

fn detect_sibling_control_overlaps(
    ui: &FretTester,
    snapshot: &fret_core::observe::UiSnapshot,
    tolerance_px: f32,
    min_area_px2: f32,
    min_ratio: f32,
) -> Vec<SweepDefectKind> {
    let viewport = ui.viewport().size;

    // Group painted, visible, in-flow interactive controls by their immediate parent.
    let mut by_parent: BTreeMap<NodeId, Vec<(&SnapshotNode, Rect)>> = BTreeMap::new();
    for node in &snapshot.nodes {
        let sem = &node.semantics;
        if !is_interactive_role(sem.role) {
            continue;
        }
        if sem.flags.intersects(
            SemanticsFlags::HIDDEN | SemanticsFlags::DEBUG_OVERLAY | SemanticsFlags::AGENT_HIDDEN,
        ) {
            continue;
        }
        if !ui.tree.is_painted(node.id)
            || ancestor_placement_hidden(&ui.tree, node.id)
            || effective_node_opacity(&ui.tree, node.id) <= 0.01
        {
            continue;
        }
        // Exclude intentionally overlaid / absolute / sticky controls (e.g. dual slider thumbs,
        // floating badges, positioned handles) and controls with different enclosing layer roots.
        if let Some(style) = ui.tree.style(node.id)
            && matches!(style.position, Position::Absolute | Position::Sticky)
        {
            continue;
        }
        let Some(parent) = ui.tree.parent(node.id) else {
            continue;
        };
        if let Some(parent_style) = ui.tree.style(parent)
            && (matches!(parent_style.display, Display::None)
                || parent_style.topology == Some(ContainerTopology::Stack))
        {
            continue;
        }
        let Some(bounds) = ui.tree.visual_bounds(node.id) else {
            continue;
        };
        if !visible_in(&ui.tree, node.id, bounds, viewport) {
            continue;
        }
        by_parent.entry(parent).or_default().push((node, bounds));
    }

    let mut issues = Vec::new();
    for (_, siblings) in by_parent {
        if siblings.len() < 2 {
            continue;
        }
        for i in 0..siblings.len() {
            let (a, a_bounds) = siblings[i];
            let a_layer = enclosing_layer_root(&ui.tree, a.id);
            for &(b, b_bounds) in &siblings[i + 1..] {
                if enclosing_layer_root(&ui.tree, b.id) != a_layer {
                    continue;
                }
                let Some(overlap) = a_bounds.intersection(b_bounds) else {
                    continue;
                };
                if overlap.width <= tolerance_px || overlap.height <= tolerance_px {
                    continue;
                }
                let overlap_area = overlap.width * overlap.height;
                let smaller_area =
                    (a_bounds.width * a_bounds.height).min(b_bounds.width * b_bounds.height);
                if overlap_area < min_area_px2
                    || smaller_area <= 0.0
                    || (overlap_area / smaller_area) < min_ratio
                {
                    continue;
                }
                issues.push(SweepDefectKind::SiblingControlOverlap {
                    first_key: a.key.as_deref().map(str::to_owned),
                    first_label: a.semantics.label.as_deref().map(str::to_owned),
                    first_role: a.semantics.role,
                    first_bounds: a_bounds,
                    second_key: b.key.as_deref().map(str::to_owned),
                    second_label: b.semantics.label.as_deref().map(str::to_owned),
                    second_role: b.semantics.role,
                    second_bounds: b_bounds,
                    overlap,
                });
            }
        }
    }
    issues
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

fn capture_opacity_sample(
    ui: &FretTester,
    node: NodeId,
    elapsed_ms: u64,
    settled: bool,
) -> OpacitySample {
    let painted = ui.tree.is_painted(node) && !ancestor_placement_hidden(&ui.tree, node);
    let local_opacity = ui
        .tree
        .style(node)
        .map_or(0.0, |style| clamp_opacity(style.opacity));
    let effective_opacity = if painted {
        effective_node_opacity(&ui.tree, node)
    } else {
        0.0
    };
    OpacitySample {
        elapsed_ms,
        settled,
        node,
        key: ui.tree.key(node).map(str::to_owned),
        label: node_label(&ui.tree, node),
        local_opacity,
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

fn settle_bounded(
    ui: &mut FretTester,
    max_frames: usize,
) -> Result<crate::Frame, crate::TestError> {
    ui.settle(Duration::from_secs_f64(1.0 / 60.0), max_frames.max(1))
}

fn clamp_opacity(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn color_delta(a: Color, b: Color) -> f32 {
    (a.r - b.r)
        .abs()
        .max((a.g - b.g).abs())
        .max((a.b - b.b).abs())
        .max((a.a - b.a).abs())
}

fn max_palette_delta(a: (Color, Color, Color), b: (Color, Color, Color)) -> f32 {
    color_delta(a.0, b.0)
        .max(color_delta(a.1, b.1))
        .max(color_delta(a.2, b.2))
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

fn describe_wake_sources(ui: &FretTester) -> Vec<String> {
    let Some(snapshot) = ui
        .tree
        .surface_wake_snapshot(ui.root(), ui.tree.frame_monotonic_ns())
    else {
        return Vec::new();
    };
    snapshot
        .sources
        .iter()
        .map(|source| {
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
                other => return format!("{other:?}"),
            };
            if let Some(owner) = source.owner {
                let node = owner.node;
                let key = ui.tree.key(node).unwrap_or("");
                let label = node_label(&ui.tree, node).unwrap_or_default();
                format!("{reason}(node={node:?}, key={key:?}, label={label:?})")
            } else {
                reason.to_owned()
            }
        })
        .collect()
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
