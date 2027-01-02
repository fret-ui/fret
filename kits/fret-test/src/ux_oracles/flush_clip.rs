use std::fmt::Write as _;

use fret_core::{
    NodeId, NodeKind, UiTree,
    layout::{Display, Overflow},
};
use fret_render::Rect;

use crate::{FretTester, semantics::has_area};

use super::{
    DEFAULT_FRACTIONAL_DPI_SCALES,
    helpers::{
        ancestor_placement_hidden, effective_node_opacity, effective_visible_rect, node_label,
        node_structural_path, overlay_context_tag, run_with_fractional_scales,
    },
    spurious_scroll::ScrollOracleAxis,
};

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
    pub(super) violations: Vec<FlushClipViolation>,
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
