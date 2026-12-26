use super::{dot, fade, mix, stroke, triangle, xy};
use crate::{GraphPaint, jellyflow_adapter::EdgeInk};
use fret_canvas::{Painter2D, Stroke};
use fret_render::{Color, DrawList};
use jellyflow::{
    CanvasView, EdgeCrossingGap, EdgeId, EdgeInkInput, EdgeInkPalette, EdgeMarkerKind, EdgeStyle,
    EdgeStyleTarget, EdgeVisualRole, FramePlan, MarkerPose, PathCommand, PreparedEdgeStroke,
    ResolvedEdgeInk, StrokeWalkScratch, TrunkStyleAccumulator, ViewPoint, ViewRect,
    ViewportTransform, flatten_edge_path_to_screen_into, prepare_edge_stroke_into,
    resolve_edge_ink, walk_visible_stroke_runs_with_scratch,
};

const EDGE_WIDTH: f32 = 1.9;

#[derive(Debug, Default)]
pub(super) struct WirePainter {
    scratch: StrokeWalkScratch,
    groups: TrunkStyleAccumulator<Color>,
    styles: Vec<EdgeStyle<Color>>,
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
        let plan = &frame.edge_plan;
        let zoom = frame.viewport.zoom;
        let palette = EdgeInkPalette::new(paint.background, paint.port)
            .with_selected(paint.selection)
            .with_hover(paint.selection)
            .with_cut(paint.connection_rejected)
            .with_splice(paint.connection_ok)
            .with_attach(paint.connection_ok);
        let resolve = |mut input: EdgeInkInput<Color>| {
            // Explicit style markers take precedence over the constructor's open arrow.
            if input.target_marker == EdgeMarkerKind::Arrow && !paint.show_default_arrows {
                input.target_marker = EdgeMarkerKind::None;
            }
            resolve_edge_ink(input, &palette, fade, |c| c.a > 0.)
        };
        let clip = ViewRect::new(ViewPoint::default(), frame.viewport_size);
        let mut path =
            |commands: &[PathCommand], gaps: &[EdgeCrossingGap], ink: &ResolvedEdgeInk<Color>| {
                if let Some(prepared) = prepare_edge_stroke_into(
                    commands,
                    frame.viewport,
                    gaps,
                    &[],
                    ink.stroke_prepare_options(),
                    &mut self.scratch,
                ) {
                    paint_stroke(
                        &mut self.scratch,
                        out,
                        clip,
                        prepared,
                        ink,
                        paint.scale_factor,
                    );
                }
            };

        // Capture styles before clearing the last live frame. Deleted edges no longer
        // have a graph row that the host's style callback can safely consult.
        self.groups.retain_frame_exits(frame);
        for trunk in &frame.exiting_trunks {
            let input = self.groups.exiting_input(trunk, zoom, EDGE_WIDTH);
            if let Some(mut ink) = resolve(input) {
                self.groups.finish_stem(&trunk.trunk, &mut ink);
                path(trunk.commands(), &[], &ink);
            }
        }
        for edge in &frame.exiting_edges {
            let input = self
                .groups
                .exiting_edge_input(edge, EdgeStyle::new(), zoom, EDGE_WIDTH);
            if let Some(ink) = resolve(input) {
                path(&edge.path.commands, &[], &ink);
            }
        }

        // Resolve each authored edge once. All legs contribute to the shared stem
        // before any leg is drawn, regardless of selection and paint order.
        self.groups.clear();
        self.styles.clear();
        let edges = plan.resting_edges.iter().chain(&plan.elevated_edges);
        for edge in edges.clone() {
            let target = EdgeStyleTarget::from_edge_item(edge, &frame.presentation);
            let mut style = EdgeStyle::new();
            if let Some(ink) = target
                .authored_edge()
                .and_then(|id| edge_style(id, target.role()))
            {
                style = style.with_gradient(ink.start, ink.end);
                style.width = ink.width_px;
                style.target_marker = ink.target_marker;
            }
            self.groups.record_edge_item(
                edge,
                style,
                palette.base_color(edge.kind, edge.proxied),
                EDGE_WIDTH,
            );
            self.styles.push(style);
        }
        for trunk in &plan.shared_trunks {
            let Some(commands) = plan.trunk_commands(trunk) else {
                continue;
            };
            let input = self
                .groups
                .resolve(trunk, EdgeStyle::new(), zoom, EDGE_WIDTH);
            if let Some(mut ink) = resolve(input) {
                self.groups.finish_stem(trunk, &mut ink);
                path(commands, plan.trunk_crossing_gaps(trunk), &ink);
            }
        }
        for bracket in &plan.summary_brackets {
            let input = EdgeInkInput::from_summary_bracket(bracket, EdgeStyle::new(), zoom, 1.5);
            if let Some(route) = plan.bracket_path(bracket)
                && let Some(ink) = resolve(input)
            {
                path(route.commands, &[], &ink);
            }
        }
        for (edge, &style) in edges.zip(&self.styles) {
            let input =
                EdgeInkInput::from_edge_item(edge, &frame.presentation, style, zoom, EDGE_WIDTH);
            if let Some(mut ink) = resolve(input) {
                self.groups.join_leg(edge, &mut ink);
                // Reuse the frame's projected paint span when available.
                if let Some(prepared) = frame.prepare_edge_stroke_into(
                    edge,
                    view,
                    &[],
                    ink.stroke_prepare_options(),
                    &mut self.scratch,
                ) {
                    paint_stroke(
                        &mut self.scratch,
                        out,
                        clip,
                        prepared,
                        &ink,
                        paint.scale_factor,
                    );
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

fn paint_stroke(
    scratch: &mut StrokeWalkScratch,
    out: &mut DrawList,
    clip: ViewRect,
    prepared: PreparedEdgeStroke,
    ink: &ResolvedEdgeInk<Color>,
    scale_factor: f32,
) {
    walk_visible_stroke_runs_with_scratch(
        &scratch.screen_segments,
        prepared.interval.shaft.clone(),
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
                // Sample color and junction width even on long straight segments.
                let n = if ink.has_gradient || (ink.tapered && ink.width_px != ink.end_width_px) {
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
                    let mid = prepared
                        .interval
                        .progress(a.distance_px + span * (i as f64 - 0.5) / n as f64)
                        as f32;
                    let color = mix(ink.start_color, ink.end_color, mid);
                    // Cover the antialiased butt joint inside an opaque run. Keep
                    // exact ends at dashes, crossing gaps and translucent fades.
                    let mut start = from;
                    if color.a >= 1.0 && span > 0. {
                        let factor = overlap * n as f32 / span as f32;
                        start[0] -= (to[0] - from[0]) * factor;
                        start[1] -= (to[1] - from[1]) * factor;
                    }
                    overlap = (0.5 / scale_factor.max(0.5)).min(span as f32 / n as f32);
                    Painter2D::emit_segments(out, [[start, to]], stroke(color, ink.width_at(mid)));
                    from = to;
                }
            }
        },
    );
    for (pose, kind, color, width) in [
        (
            prepared.marker_poses[0],
            ink.source_marker,
            ink.source_marker_color,
            ink.width_px,
        ),
        (
            prepared.marker_poses[1],
            ink.target_marker,
            ink.target_marker_color,
            ink.end_width_px,
        ),
    ] {
        if let Some(pose) = pose {
            marker(out, pose, kind, stroke(color, width));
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
