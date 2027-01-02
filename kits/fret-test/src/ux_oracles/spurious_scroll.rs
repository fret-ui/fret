use std::{fmt::Write as _, time::Duration};

use fret_core::{
    Modifiers, NodeId, PointerId, UiTree,
    input::{PointerPhase, ScrollPhase},
    layout::{AxisSizing, ContainerTopology, Display, FlexDirection, Length, Position},
};
use fret_render::Rect;

use crate::FretTester;

use super::{
    DEFAULT_FRACTIONAL_DPI_SCALES,
    helpers::{
        ancestor_placement_hidden, effective_node_opacity, effective_visible_rect,
        node_structural_path, overlay_context_tag, point_hits_node, run_with_fractional_scales,
    },
};

/// Axis reported by [`ZeroSpuriousScrollOracle`] and [`super::ZeroFlushClipOracle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScrollOracleAxis {
    /// Horizontal scrolling or clipping.
    X,
    /// Vertical scrolling or clipping.
    Y,
}

impl ScrollOracleAxis {
    pub(super) fn index(self) -> usize {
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
    pub(super) violations: Vec<SpuriousScrollViolation>,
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

fn resolved_parent_gap_dp(
    tree: &UiTree,
    parent: NodeId,
    parent_style: &fret_core::NodeStyle,
    axis: usize,
) -> f32 {
    let raw = if axis == 0 {
        parent_style.column_gap.unwrap_or(parent_style.gap)
    } else {
        parent_style.row_gap.unwrap_or(parent_style.gap)
    };
    tree.layout_view(parent)
        .unwrap_or_else(|| fret_core::layout::ViewportMetrics::new([0.0, 0.0]))
        .resolve_length(raw)
        .map_or(0.0, |px| px.max(0.0))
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
                    occupied += resolved_parent_gap_dp(tree, parent, &parent_style, axis)
                        * (count - 1) as f32;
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

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{
        NodeKind, NodeStyle,
        layout::{LayoutPass, ViewportMetrics},
    };

    #[test]
    fn resolved_parent_gap_dp_handles_rem_and_viewport_units() {
        let mut tree = UiTree::new();
        let parent = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.column_gap = Some(Length::Rem(1.5));
                s.row_gap = Some(Length::Vh(5.0));
            }),
        );
        tree.layout(LayoutPass::new(
            ViewportMetrics::new([400.0, 200.0]).with_root_font_size(20.0),
        ));
        let style = tree.style(parent).unwrap();
        assert!((resolved_parent_gap_dp(&tree, parent, &style, 0) - 30.0).abs() < 1e-4);
        assert!((resolved_parent_gap_dp(&tree, parent, &style, 1) - 10.0).abs() < 1e-4);
    }
}
