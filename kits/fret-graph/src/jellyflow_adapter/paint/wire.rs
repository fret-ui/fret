use super::{dot, fade, mix, stroke, triangle, xy};
use crate::{GraphPaint, jellyflow_adapter::EdgeInk};
use fret_canvas::{Painter2D, Stroke};
use fret_render::{Color, DrawList};
use jellyflow::{
    CanvasView, EdgeId, EdgeInkInput, EdgeInkPalette, EdgeMarkerKind, EdgeStyle, EdgeVisualRole,
    FramePlan, MarkerPose, PathCommand, StrokeWalkScratch, ViewPoint, ViewRect, ViewportTransform,
    flatten_edge_path_to_screen_into, resolve_edge_ink, walk_visible_stroke_runs_with_scratch,
};

#[derive(Debug, Default)]
pub(super) struct WirePainter {
    scratch: StrokeWalkScratch,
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
            if let Some(path) = frame.edge_plan.bracket_path(bracket) {
                self.plain(out, path.commands, viewport, stroke(color, 1.5));
            }
        }
        for edge in &frame.exiting_edges {
            self.plain(
                out,
                &edge.path.commands,
                viewport,
                stroke(fade(paint.port, edge.opacity), 1.5),
            );
        }
        let palette = EdgeInkPalette::new(paint.background, paint.port)
            .with_selected(paint.selection)
            .with_hover(paint.selection)
            .with_cut(paint.connection_rejected)
            .with_splice(paint.connection_ok)
            .with_attach(paint.connection_ok);
        for edge in frame
            .edge_plan
            .resting_edges
            .iter()
            .chain(&frame.edge_plan.elevated_edges)
        {
            let mut input = EdgeInkInput::from_edge_item(
                edge,
                &frame.presentation,
                EdgeStyle::default(),
                viewport.zoom,
                1.9,
            );
            if input.target_marker == EdgeMarkerKind::Arrow && !paint.show_default_arrows {
                input.target_marker = EdgeMarkerKind::None;
            }
            if let Some(ink) = edge
                .authored_edge()
                .and_then(|id| edge_style(id, input.role))
            {
                input.style.color = Some(ink.start);
                input.style.target_color = Some(ink.end);
                input.style.width = ink.width_px;
                if let Some(marker) = ink.target_marker {
                    input.target_marker = marker;
                }
            }
            let Some(ink) = resolve_edge_ink(input, &palette, fade, |c| c.a > 0.) else {
                continue;
            };
            // FramePlan borrows the route and crossing gaps from its edge arena.
            let scratch = &mut self.scratch;
            let Some(prepared) = frame.prepare_edge_stroke_into(
                edge,
                view,
                &[],
                ink.stroke_prepare_options(),
                scratch,
            ) else {
                continue;
            };
            let clip = ViewRect::new(ViewPoint::default(), frame.viewport_size);
            walk_visible_stroke_runs_with_scratch(
                &scratch.screen_segments,
                prepared.interval.shaft,
                clip,
                &scratch.knockouts,
                &scratch.gaps,
                ink.dash,
                ink.phase_px,
                4096,
                &mut scratch.intervals,
                &mut scratch.run,
                |run| {
                    let mut overlap = 0.0;
                    for pair in run.windows(2) {
                        let [a, b] = [pair[0], pair[1]];
                        let span = b.distance_px - a.distance_px;
                        // Long linear spans also need intermediate color stops.
                        let n = if ink.has_gradient {
                            (span / 5.).ceil().clamp(1., 128.) as usize
                        } else {
                            1
                        };
                        let mut from = xy(a.point);
                        for i in 1..=n {
                            let t = i as f32 / n as f32;
                            let to = [
                                a.point.x + (b.point.x - a.point.x) * t,
                                a.point.y + (b.point.y - a.point.y) * t,
                            ];
                            let mid = (a.distance_px + span * (i as f64 - 0.5) / n as f64)
                                / prepared.total_length_px;
                            let color = mix(ink.start_color, ink.end_color, mid as f32);
                            // Cover the antialiased butt joint inside an opaque run. Keep
                            // exact ends at dashes, crossing gaps and translucent fades.
                            let mut start = from;
                            if color.a >= 1.0 && span > 0. {
                                let factor = overlap * n as f32 / span as f32;
                                start[0] -= (to[0] - from[0]) * factor;
                                start[1] -= (to[1] - from[1]) * factor;
                            }
                            overlap =
                                (0.5 / paint.scale_factor.max(0.5)).min(span as f32 / n as f32);
                            Painter2D::emit_segments(
                                out,
                                [[start, to]],
                                stroke(color, ink.width_px),
                            );
                            from = to;
                        }
                    }
                },
            );
            for (pose, kind, color) in [
                (
                    prepared.marker_poses[0],
                    ink.source_marker,
                    ink.source_marker_color,
                ),
                (
                    prepared.marker_poses[1],
                    ink.target_marker,
                    ink.target_marker_color,
                ),
            ] {
                if let Some(pose) = pose {
                    marker(out, pose, kind, stroke(color, ink.width_px));
                }
            }
        }
    }
    pub(super) fn plain(
        &mut self,
        out: &mut DrawList,
        commands: &[PathCommand],
        viewport: ViewportTransform,
        ink: Stroke,
    ) {
        if flatten_edge_path_to_screen_into(commands, viewport, 0.1, &mut self.scratch).is_some() {
            Painter2D::emit_segments(
                out,
                self.scratch
                    .screen_segments
                    .iter()
                    .map(|&(a, b, _)| [xy(a), xy(b)]),
                ink,
            );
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
