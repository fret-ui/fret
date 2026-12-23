use std::ops::Range;

use fret_canvas::{Painter2D, PathBuilder, Stroke};
use fret_render::{Color, DrawList};
use jellyflow::{
    CanvasView, EdgeCrossingGap, EdgeId, EdgeMarkerKind, EdgePaintItem, EdgePath,
    EdgeVisualOptions, EdgeVisualRole, FramePlan, MarkerPose, PathCommand, ViewEdgeId, ViewPoint,
    ViewportTransform, resolve_edge_stroke_interval, resolve_edge_visual_spec,
    resolve_edge_visual_state, sample_polyline_marker_pose,
};

use super::{dot, fade, mix, stroke, triangle, xy};
use crate::{GraphPaint, jellyflow_adapter::EdgeInk};

/// Storage is reused across edges and frames. Only the largest single route and its gaps
/// determine the high-water mark. Output storage belongs to the caller's draw list.
#[derive(Debug, Default)]
pub(super) struct WirePainter {
    path: PathBuilder,
    chords: Vec<(ViewPoint, ViewPoint, f64)>,
    gaps: Vec<Range<f64>>,
}

impl WirePainter {
    pub(super) fn paint(
        &mut self,
        out: &mut DrawList,
        frame: &FramePlan,
        view: &CanvasView,
        paint: GraphPaint,
        edge_style: &dyn Fn(EdgeId, EdgeVisualRole) -> Option<EdgeInk>,
    ) {
        let viewport = frame.viewport;
        let project = |point| viewport.screen_point_for_canvas(point).map(xy);
        let trunks = frame
            .edge_plan
            .fork_trunks
            .iter()
            .filter_map(|item| Some([project(item.start)?, project(item.end)?]));
        Painter2D::emit_segments(out, trunks, stroke(paint.port, 2.0));
        for bracket in &frame.edge_plan.summary_brackets {
            let color = if bracket.is_elevated() {
                paint.selection
            } else {
                paint.port
            };
            self.plain(out, &bracket.path, viewport, stroke(color, 1.5));
        }
        for edge in &frame.exiting_edges {
            self.plain(
                out,
                &edge.path,
                viewport,
                stroke(fade(paint.port, edge.opacity), 1.5),
            );
        }
        for edge in frame
            .edge_plan
            .resting_edges
            .iter()
            .chain(&frame.edge_plan.elevated_edges)
        {
            let Some(path) = edge.path.path(view) else {
                continue;
            };
            let role = resolve_edge_visual_state(edge, &frame.presentation);
            let visual = EdgeVisualOptions::new(edge.kind, viewport.zoom, 2.0)
                .with_role(role)
                .with_hover_progress(edge.hover_progress)
                .with_emphasis_dim(edge.emphasis_dim);
            let Some(spec) = resolve_edge_visual_spec(visual) else {
                continue;
            };
            let fallback = match role {
                EdgeVisualRole::KnifeCut => paint.connection_rejected,
                EdgeVisualRole::SpliceTarget | EdgeVisualRole::AttachTarget { .. } => {
                    paint.connection_ok
                }
                EdgeVisualRole::Selected | EdgeVisualRole::Hovered | EdgeVisualRole::Emphasized => {
                    paint.selection
                }
                _ => paint.port,
            };
            let custom = match edge.view_edge {
                ViewEdgeId::Authored(id) => edge_style(id, role),
                _ => None,
            };
            let alpha = edge.lod_opacity * (1.0 - 0.65 * edge.emphasis_dim);
            let (start, end, width_px) = match custom {
                Some(ink) => (
                    fade(ink.start_color(), alpha),
                    fade(ink.end_color(), alpha),
                    ink.width_px().unwrap_or(spec.width_px),
                ),
                None => (fade(fallback, alpha), fade(fallback, alpha), spec.width_px),
            };
            self.edge(out, edge, path, viewport, start, end, width_px);
        }
    }

    pub(super) fn plain(
        &mut self,
        out: &mut DrawList,
        path: &EdgePath,
        viewport: ViewportTransform,
        ink: Stroke,
    ) {
        self.flatten(path, viewport);
        Painter2D::emit_segments(
            out,
            self.chords.iter().map(|&(a, b, _)| [xy(a), xy(b)]),
            ink,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn edge(
        &mut self,
        out: &mut DrawList,
        edge: &EdgePaintItem,
        path: &EdgePath,
        viewport: ViewportTransform,
        start_color: Color,
        end_color: Color,
        width_px: f32,
    ) {
        let length = self.flatten(path, viewport);
        let (source, target) = if edge.hide_markers {
            (EdgeMarkerKind::None, EdgeMarkerKind::None)
        } else {
            (edge.source_marker, edge.target_marker)
        };
        let backoff = if target == EdgeMarkerKind::None {
            0.0
        } else {
            edge.target_marker_backoff_px
        };
        let Some(interval) = resolve_edge_stroke_interval(
            length,
            0.0,
            f64::from(backoff),
            viewport.zoom,
            1.0,
            source,
            target,
        ) else {
            return;
        };
        self.resolve_gaps(length, &edge.crossing_gaps);
        self.paint_shaft(
            out,
            interval.shaft,
            length,
            start_color,
            end_color,
            width_px,
        );
        for (from_start, tip, metrics, kind, color) in [
            (
                true,
                interval.source_tip_px,
                interval.source_metrics,
                source,
                start_color,
            ),
            (
                false,
                interval.target_tip_px,
                interval.target_metrics,
                target,
                end_color,
            ),
        ] {
            if let Some(pose) = sample_polyline_marker_pose(
                &self.chords,
                interval.source_tip_px,
                interval.target_tip_px,
                tip,
                from_start,
                metrics,
            ) {
                marker(out, pose, kind, stroke(color, width_px));
            }
        }
    }

    fn flatten(&mut self, path: &EdgePath, viewport: ViewportTransform) -> f64 {
        self.path.clear();
        self.chords.clear();
        let point = |p| viewport.screen_point_for_canvas(p).map(xy);
        for command in &path.commands {
            let added = match *command {
                PathCommand::MoveTo(p) => point(p).map(|p| {
                    self.path.move_to(p);
                }),
                PathCommand::LineTo(p) => point(p).map(|p| {
                    self.path.line_to(p);
                }),
                PathCommand::CubicTo {
                    control1,
                    control2,
                    to,
                } => point(control1)
                    .zip(point(control2))
                    .zip(point(to))
                    .map(|((a, b), to)| {
                        self.path.cubic_to(a, b, to);
                    }),
            };
            if added.is_none() {
                return 0.0;
            }
        }
        let mut length = 0.0;
        self.path.as_path().flatten(0.35, |edge| {
            let [[ax, ay], [bx, by]] = edge.points;
            let [start, end] = edge.arc_length;
            self.chords
                .push((ViewPoint::new(ax, ay), ViewPoint::new(bx, by), end - start));
            length = end;
        });
        length
    }

    fn resolve_gaps(&mut self, length: f64, gaps: &[EdgeCrossingGap]) {
        self.gaps.clear();
        self.gaps.extend(gaps.iter().filter_map(|gap| {
            let at = f64::from(gap.arc_fraction) * length;
            let radius = f64::from(gap.width_px) * 0.5;
            (at.is_finite() && radius.is_finite() && radius > 0.0)
                .then_some(at - radius..at + radius)
        }));
        self.gaps
            .sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
    }

    fn paint_shaft(
        &self,
        out: &mut DrawList,
        extent: Range<f64>,
        total_length: f64,
        start_color: Color,
        end_color: Color,
        width_px: f32,
    ) {
        let gradient = start_color != end_color && total_length > 1e-4;
        let mut base: f64 = 0.0;
        let mut gaps = self.gaps.iter().peekable();
        for &(a, b, length) in &self.chords {
            let start = base.max(extent.start);
            let end = (base + length).min(extent.end);
            let emit = |out: &mut DrawList, start: f64, end: f64| {
                if start < end {
                    let at = |distance| {
                        let t = ((distance - base) / length) as f32;
                        [a.x * (1.0 - t) + b.x * t, a.y * (1.0 - t) + b.y * t]
                    };
                    let color = if gradient {
                        let mid = ((start + end) * 0.5 / total_length) as f32;
                        mix(start_color, end_color, mid)
                    } else {
                        start_color
                    };
                    Painter2D::emit_segments(out, [[at(start), at(end)]], stroke(color, width_px));
                }
            };
            if start < end {
                let mut next = start;
                while let Some(gap) = gaps.peek().filter(|gap| gap.start < end) {
                    emit(out, next, gap.start);
                    next = next.max(gap.end);
                    if gap.end > end {
                        break;
                    }
                    gaps.next();
                }
                emit(out, next, end);
            }
            base += length;
        }
    }
}

fn marker(out: &mut DrawList, pose: MarkerPose, kind: EdgeMarkerKind, ink: Stroke) {
    let tip = xy(pose.tip);
    let [dx, dy] = xy(pose.direction);
    let metrics = pose.metrics;
    let offset = |axial: f32, lateral: f32| {
        [
            tip[0] - axial * dx - lateral * dy,
            tip[1] - axial * dy + lateral * dx,
        ]
    };
    let left = offset(metrics.length_px, metrics.wing_px);
    let right = offset(metrics.length_px, -metrics.wing_px);
    match kind {
        EdgeMarkerKind::Arrow => Painter2D::emit_segments(out, [[left, tip], [tip, right]], ink),
        EdgeMarkerKind::ArrowClosed => triangle(out, [tip, left, right], ink.color),
        EdgeMarkerKind::Circle => dot(
            out,
            pose.inset_center(),
            metrics.radius_px,
            ink.color,
            Color::TRANSPARENT,
        ),
        EdgeMarkerKind::CircleOpen => dot(
            out,
            pose.inset_center(),
            metrics.radius_px,
            Color::TRANSPARENT,
            ink.color,
        ),
        EdgeMarkerKind::Diamond | EdgeMarkerKind::DiamondOpen => {
            let left = offset(metrics.length_px * 0.5, metrics.wing_px);
            let right = offset(metrics.length_px * 0.5, -metrics.wing_px);
            let back = offset(metrics.length_px, 0.0);
            if kind == EdgeMarkerKind::Diamond {
                triangle(out, [tip, left, right], ink.color);
                triangle(out, [back, right, left], ink.color);
            } else {
                Painter2D::emit_segments(
                    out,
                    [[tip, left], [left, back], [back, right], [right, tip]],
                    ink,
                );
            }
        }
        EdgeMarkerKind::Bar => Painter2D::emit_segments(
            out,
            [[
                offset(metrics.center_inset_px, metrics.wing_px),
                offset(metrics.center_inset_px, -metrics.wing_px),
            ]],
            ink,
        ),
        EdgeMarkerKind::CrowFoot => {
            let joint = offset(metrics.length_px, 0.0);
            Painter2D::emit_segments(
                out,
                [
                    [joint, offset(0.0, metrics.wing_px)],
                    [joint, tip],
                    [joint, offset(0.0, -metrics.wing_px)],
                ],
                ink,
            );
        }
        _ => {}
    }
}
