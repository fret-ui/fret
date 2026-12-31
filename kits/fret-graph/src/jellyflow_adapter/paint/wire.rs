use super::{
    WireCap, WireSegmentDesc, dot, fade, mix, polygon, stroke, triangle, wire_segment, xy,
};
use crate::{GraphPaint, jellyflow_adapter::EdgeInk};
use fret_canvas::{Painter2D, Stroke};
use fret_render::{Color, DrawList, MaterialId};
use jellyflow::{
    CanvasView, EdgeCrossingGap, EdgeCrossingPolicy, EdgeId, EdgeInkInput, EdgeInkPalette,
    EdgeInkPlan, EdgeInkPlanOptions, EdgeMarkerKind, EdgePaintItem, EdgePaintOrderItem, EdgeStyle,
    EdgeStyleTarget, EdgeVisualRole, FramePlan, MarkerPose, PathCommand, PreparedEdgeStroke,
    ResolvedEdgeInk, RibbonScratch, StrokeCap, StrokeSample, StrokeWalkScratch, ViewPoint,
    ViewRect, build_bridge_path_into, crossing_coverage, prepare_crossing_fades_into,
    prepare_edge_stroke_into, resolve_edge_ink, solve_ribbon_sections_with_stops,
    walk_tapered_stroke_outlines_into, walk_visible_stroke_runs_with_scratch,
};
use std::ops::Range;

#[derive(Debug, Default)]
pub(super) struct WirePainter {
    ink: EdgeInkPlan<Color>,
    scratch: StrokeScratch,
}

#[derive(Debug, Default)]
struct StrokeScratch {
    walk: StrokeWalkScratch,
    bridge: Vec<PathCommand>,
    ribbon: RibbonPainter,
}

#[derive(Debug, Default)]
struct RibbonPainter {
    fades: Vec<Range<f64>>,
    stops: Vec<f64>,
    scratch: RibbonScratch,
    outline: Vec<ViewPoint>,
    ramp: Vec<StrokeSample>,
}

fn edge_palette(paint: GraphPaint) -> EdgeInkPalette<Color> {
    EdgeInkPalette::new(paint.background, paint.port)
        .with_selected(paint.selection)
        .with_hover(paint.selection)
        .with_cut(paint.connection_rejected)
        .with_splice(paint.connection_ok)
        .with_attach(paint.connection_ok)
        .with_valid(paint.connection_ok)
        .with_invalid(paint.connection_rejected)
}

impl WirePainter {
    pub(super) fn paint(
        &mut self,
        out: &mut DrawList,
        frame: &FramePlan,
        view: &CanvasView,
        paint: GraphPaint,
        options: EdgeInkPlanOptions,
        edge_style: &dyn Fn(EdgeId, EdgeVisualRole) -> Option<EdgeInk>,
    ) {
        let palette = edge_palette(paint);
        let Self { ink, scratch } = self;
        // Only live authored edges consult the host. The plan retains deleted styles and
        // their last junctions, even when other legs still use the live stem.
        ink.resolve_frame_into(
            frame,
            &palette,
            options,
            fade,
            |c| c.a > 0.,
            |target| {
                let mut style = EdgeStyle::new();
                match target {
                    EdgeStyleTarget::Edge { item, role } => {
                        if let Some(custom) =
                            item.authored_edge().and_then(|id| edge_style(id, role))
                        {
                            style = style.with_gradient(custom.start, custom.end);
                            style.width = custom.width_px;
                            style.end_width = custom.end_width_px;
                            style.target_marker = custom.target_marker;
                        }
                        if !paint.show_default_arrows && item.target_marker == EdgeMarkerKind::Arrow
                        {
                            style.target_marker.get_or_insert(EdgeMarkerKind::None);
                        }
                    }
                    EdgeStyleTarget::SummaryBracket { .. } => style.width = Some(1.5),
                    _ => {}
                }
                style
            },
        );
        let plan = &frame.edge_plan;
        let mut path = |commands: &[PathCommand],
                        gaps: &[EdgeCrossingGap],
                        live: Option<&EdgePaintItem>,
                        style: Option<&ResolvedEdgeInk<Color>>| {
            if let Some(style) = style {
                scratch.paint(
                    out,
                    StrokeDrawCtx {
                        frame,
                        commands,
                        gaps,
                        live: live.map(|item| (item, view)),
                        ink: style,
                        scale_factor: paint.scale_factor,
                        wire_material: paint.wire_material,
                    },
                );
            }
        };
        for (i, trunk) in frame.exiting_trunks.iter().enumerate() {
            path(trunk.commands(), &[], None, ink.exiting_trunk(i));
        }
        for (i, edge) in frame.exiting_edges.iter().enumerate() {
            path(&edge.path.commands, &[], None, ink.exiting_edge(i));
        }
        for layer in plan.draw_order() {
            use EdgePaintOrderItem::*;
            let (edge, style) = match layer {
                SharedTrunk(i) => {
                    if let Some(trunk) = plan.shared_trunks.get(i)
                        && let Some(commands) = plan.trunk_commands(trunk)
                    {
                        path(
                            commands,
                            plan.trunk_crossing_gaps(trunk),
                            None,
                            ink.shared_trunk(i),
                        );
                    }
                    continue;
                }
                RestingBracket(i) | ElevatedBracket(i) => {
                    if let Some(bracket) = plan.summary_brackets.get(i)
                        && let Some(route) = plan.bracket_path(bracket)
                    {
                        path(route.commands, &[], None, ink.summary_bracket(i));
                    }
                    continue;
                }
                RestingEdge(i) => (plan.resting_edges.get(i), ink.resting_edge(i)),
                ElevatedEdge(i) => (plan.elevated_edges.get(i), ink.elevated_edge(i)),
            };
            if let Some(edge) = edge
                && let Some(commands) = plan.paint_commands(edge, view)
            {
                path(commands, plan.crossing_gaps(edge), Some(edge), style);
            }
        }
    }

    pub(super) fn preview(
        &mut self,
        out: &mut DrawList,
        frame: &FramePlan,
        paint: GraphPaint,
        options: EdgeInkPlanOptions,
    ) {
        let Some(preview) = &frame.presentation.connection_preview else {
            return;
        };
        let Some(path) = &preview.path else {
            return;
        };
        // A feedback slot can paint independently and inherit a different opacity.
        let palette = edge_palette(paint);
        let input = EdgeInkInput::from_connection_preview(
            preview,
            EdgeStyle::new()
                .with_color(paint.connection_ok)
                .with_width(2.),
            &palette,
            frame.viewport.zoom,
            options.default_width_px,
        )
        .with_emphasis_mode(options.emphasis_mode)
        .with_dimmed_edge_opacity(options.dimmed_edge_opacity)
        .with_motion(options.reduce_motion, options.elapsed_secs);
        if let Some(ink) = resolve_edge_ink(input, &palette, fade, |c| c.a > 0.) {
            self.scratch.paint(
                out,
                StrokeDrawCtx {
                    frame,
                    commands: &path.commands,
                    gaps: &[],
                    live: None,
                    ink: &ink,
                    scale_factor: paint.scale_factor,
                    wire_material: paint.wire_material,
                },
            );
        }
    }
}

struct StrokeDrawCtx<'a> {
    frame: &'a FramePlan,
    commands: &'a [PathCommand],
    gaps: &'a [EdgeCrossingGap],
    live: Option<(&'a EdgePaintItem, &'a CanvasView)>,
    ink: &'a ResolvedEdgeInk<Color>,
    scale_factor: f32,
    wire_material: Option<MaterialId>,
}

impl StrokeScratch {
    fn paint(&mut self, out: &mut DrawList, ctx: StrokeDrawCtx<'_>) {
        let StrokeDrawCtx {
            frame,
            commands,
            gaps,
            live,
            ink,
            scale_factor,
            wire_material,
        } = ctx;
        let clip = ViewRect::new(ViewPoint::default(), frame.viewport_size);
        let tapered =
            ink.tapered && (ink.width_px != ink.end_width_px || ink.role_multiplier != 1.);
        // A straight, uninterrupted taper fits one convex Fret clip. Curves and cut runs
        // need individual ribbon sections to preserve joins and global arc distances.
        if tapered
            && !ink.has_gradient
            && !ink.shared_leg
            && ink.dash.is_none()
            && gaps.is_empty()
            && ink.source_marker == EdgeMarkerKind::None
            && ink.target_marker == EdgeMarkerKind::None
            && ink.source_backoff_px == 0.
            && ink.target_backoff_px == 0.
            && let [PathCommand::MoveTo(start), PathCommand::LineTo(end)] = commands
            && [start, end].iter().all(|p| {
                p.to_view_point(frame.viewport)
                    .is_some_and(|point| clip.contains_point(point))
            })
        {
            let mut painted = false;
            walk_tapered_stroke_outlines_into(
                commands,
                frame.viewport,
                ink.width_px,
                ink.end_width_px,
                StrokeCap::Butt,
                &mut self.walk,
                &mut self.ribbon.scratch,
                &mut self.ribbon.outline,
                |points| {
                    if let &[a, b, c, d, _] = points {
                        painted = polygon(out, &[a, b, c, d].map(xy), ink.start_color);
                    }
                },
            );
            // Deduplication can collapse the outline. Only skip the clipped pass if
            // the renderer actually accepted a convex quad.
            if painted {
                return;
            }
        }
        let policy = frame.edge_plan.edge_crossings;
        let options = ink.stroke_prepare_options();
        let bridged = !gaps.is_empty()
            && matches!(policy, EdgeCrossingPolicy::Bridge { .. })
            && build_bridge_path_into(
                commands,
                frame.viewport,
                gaps,
                &mut self.walk,
                &mut self.bridge,
            );
        let prepared = if bridged {
            prepare_edge_stroke_into(
                &self.bridge,
                frame.viewport,
                &[],
                &[],
                options,
                &mut self.walk,
            )
        } else if let Some((edge, view)) = live {
            frame.prepare_edge_stroke_into(edge, view, &[], options, &mut self.walk)
        } else {
            prepare_edge_stroke_into(commands, frame.viewport, gaps, &[], options, &mut self.walk)
        };
        let Some(prepared) = prepared else {
            return;
        };
        // Endpoint crossings cannot form a raised arc. Keep the original shaft intact.
        if matches!(policy, EdgeCrossingPolicy::Bridge { .. }) {
            self.walk.gaps.clear();
        }
        let ribbon = &mut self.ribbon;
        ribbon.prepare(
            &mut self.walk.gaps,
            policy,
            tapered,
            wire_material.is_some(),
            ink,
            &prepared,
        );
        let scratch = &mut self.walk;
        let interval = &prepared.interval;
        walk_visible_stroke_runs_with_scratch(
            &scratch.screen_segments,
            interval.shaft.clone(),
            clip,
            &scratch.knockouts,
            &scratch.gaps,
            ink.dash,
            ink.phase_px,
            jellyflow::MAX_VISIBLE_DASHES,
            &mut scratch.intervals,
            &mut scratch.run,
            |run| {
                if tapered {
                    ribbon.paint_run(out, run, &prepared, ink);
                } else {
                    paint_uniform_run(
                        out,
                        UniformRunCtx {
                            run,
                            prepared: &prepared,
                            ink,
                            fades: &ribbon.fades,
                            stops: &ribbon.stops,
                            scale_factor,
                            wire_material,
                        },
                    );
                }
            },
        );
        paint_markers(out, &prepared, ink);
    }
}

impl RibbonPainter {
    fn prepare(
        &mut self,
        gaps: &mut [Range<f64>],
        policy: EdgeCrossingPolicy,
        tapered: bool,
        gpu_wires: bool,
        ink: &ResolvedEdgeInk<Color>,
        prepared: &PreparedEdgeStroke,
    ) {
        prepare_crossing_fades_into(
            matches!(policy, EdgeCrossingPolicy::Halo { .. }),
            gaps,
            &mut self.fades,
            &mut self.stops,
        );
        if tapered || !self.fades.is_empty() {
            // CPU/tapered strokes sample crossing feathers in discrete constant-alpha steps;
            // GPU wires interpolate alpha linearly per pixel across [span.start, cut.start] and
            // [cut.end, span.end], so only the exact ramp endpoints are needed.
            if tapered || !gpu_wires {
                for span in &self.fades {
                    let cut = jellyflow::halo_fade_boundaries(span);
                    for step in 1..4 {
                        let delta = (cut.start - span.start) * f64::from(step) / 4.;
                        self.stops.extend([span.start + delta, span.end - delta]);
                    }
                }
            }
            if tapered && ink.has_gradient {
                let n = (prepared.total_length_px / 8.).ceil().clamp(1., 128.) as usize;
                self.stops
                    .extend((1..n).map(|i| prepared.total_length_px * i as f64 / n as f64));
            }
            self.stops.sort_unstable_by(f64::total_cmp);
        }
    }

    fn paint_run(
        &mut self,
        out: &mut DrawList,
        run: &[StrokeSample],
        prepared: &PreparedEdgeStroke,
        ink: &ResolvedEdgeInk<Color>,
    ) {
        let interval = &prepared.interval;
        let samples = ink.ramp_samples(run, interval, &mut self.ramp);
        solve_ribbon_sections_with_stops(
            samples,
            [StrokeCap::Butt; 2],
            &self.stops,
            |d| 0.5 * ink.width_at(interval.progress(d) as f32),
            |sections| {
                for pair in sections.windows(2) {
                    let [a, b] = [pair[0], pair[1]];
                    let mid = (a.distance_px + b.distance_px) * 0.5;
                    let color = fade(
                        mix(
                            ink.start_color,
                            ink.end_color,
                            interval.progress(mid) as f32,
                        ),
                        crossing_coverage(&self.fades, mid),
                    );
                    if a.left == b.left {
                        triangle(out, [a.left, b.right, a.right].map(xy), color);
                    } else if a.right == b.right {
                        triangle(out, [a.left, b.left, a.right].map(xy), color);
                    } else {
                        polygon(out, &[a.left, b.left, b.right, a.right].map(xy), color);
                    }
                }
            },
            &mut self.scratch,
        );
    }
}

struct UniformRunCtx<'a> {
    run: &'a [StrokeSample],
    prepared: &'a PreparedEdgeStroke,
    ink: &'a ResolvedEdgeInk<Color>,
    fades: &'a [Range<f64>],
    stops: &'a [f64],
    scale_factor: f32,
    wire_material: Option<MaterialId>,
}

fn unit_dir(from: ViewPoint, to: ViewPoint) -> Option<[f32; 2]> {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let len = dx.hypot(dy);
    (len > 1e-4 && len.is_finite()).then_some([dx / len, dy / len])
}

/// Computes the half-angle miter tangent `k = dot(other, norm(cur)) / (1 + dot(other, cur))`
/// for a join between adjacent unit directions, returning `None` for acute hairpins (`dot <= -0.2`).
fn bisector_miter_k(cur: [f32; 2], other: [f32; 2]) -> Option<f32> {
    let dot = cur[0] * other[0] + cur[1] * other[1];
    if dot <= -0.2 {
        return None;
    }
    let norm_cur = [-cur[1], cur[0]];
    let k = (other[0] * norm_cur[0] + other[1] * norm_cur[1]) / (1.0 + dot);
    k.is_finite().then_some(k)
}

fn distance_to_nearest_halo_cut(fades: &[Range<f64>], d: f64) -> f64 {
    let mut best = f64::INFINITY;
    for span in fades {
        let cut = jellyflow::halo_fade_boundaries(span);
        let dist = if d < cut.start {
            cut.start - d
        } else if d > cut.end {
            d - cut.end
        } else {
            0.0
        };
        best = best.min(dist);
    }
    best
}

fn paint_uniform_run(out: &mut DrawList, ctx: UniformRunCtx<'_>) {
    let UniformRunCtx {
        run,
        prepared,
        ink,
        fades,
        stops,
        scale_factor,
        wire_material,
    } = ctx;
    let run_start_d = run.first().map_or(0.0, |s| s.distance_px);
    let run_end_d = run.last().map_or(0.0, |s| s.distance_px);
    // Match SegmentInstance's physical footprint, including attenuation below one pixel.
    let scale = if scale_factor.is_finite() {
        scale_factor.clamp(0.25, 8.0)
    } else {
        1.0
    };
    let half_w = f64::from((ink.width_px * 0.5).max(0.5 / scale));
    let mut overlap = 0.0f32;
    let mut prev_opaque = false;
    let emit_subspan = |out: &mut DrawList,
                        a: StrokeSample,
                        b: StrokeSample,
                        d0: f64,
                        d1: f64,
                        prev_dir: Option<[f32; 2]>,
                        next_dir: Option<[f32; 2]>,
                        overlap: &mut f32,
                        prev_opaque: &mut bool| {
        let span = b.distance_px - a.distance_px;
        let sub_span = d1 - d0;
        if span <= 0. || sub_span <= 0. {
            return;
        }
        let p_at = |d: f64| {
            let u = ((d - a.distance_px) / span).clamp(0., 1.) as f32;
            [
                a.point.x + (b.point.x - a.point.x) * u,
                a.point.y + (b.point.y - a.point.y) * u,
            ]
        };
        if let Some(material) = wire_material {
            let from = p_at(d0);
            // Preserve the exact shared endpoint used by the next half-open cap.
            let to = if d1 == b.distance_px {
                [b.point.x, b.point.y]
            } else {
                p_at(d1)
            };
            let mut color_a = mix(
                ink.start_color,
                ink.end_color,
                prepared.interval.progress(d0) as f32,
            );
            let mut color_b = mix(
                ink.start_color,
                ink.end_color,
                prepared.interval.progress(d1) as f32,
            );
            if !fades.is_empty() {
                color_a = fade(color_a, crossing_coverage(fades, d0));
                color_b = fade(color_b, crossing_coverage(fades, d1));
            }
            if color_a.a > 0. || color_b.a > 0. {
                let cur_dir = unit_dir(a.point, b.point);
                let pick_cap = |d: f64,
                                at_run_edge: bool,
                                at_poly_vertex: bool,
                                endpoint_alpha: f32,
                                neighbor_dir: Option<[f32; 2]>|
                 -> WireCap {
                    if at_run_edge || endpoint_alpha <= 0. {
                        return WireCap::Butt;
                    }
                    // Collinear internal splits (Halo fade shoulders, gradient stops) use an exact
                    // perpendicular half-open seam so adjacent segments never double-AA.
                    if !at_poly_vertex {
                        return WireCap::Miter(0.0);
                    }
                    let clearance = (d - run_start_d)
                        .min(run_end_d - d)
                        .min(distance_to_nearest_halo_cut(fades, d));
                    // Round caps only when fully opaque AND strictly unable to protrude into any
                    // run boundary, gap, dash, or Halo cut.
                    if ink.width_px * scale >= 1.0
                        && color_a.a >= 0.999
                        && color_b.a >= 0.999
                        && clearance >= half_w + 0.5
                    {
                        return WireCap::Round;
                    }
                    if let (Some(cur), Some(other)) = (cur_dir, neighbor_dir)
                        && let Some(k) = bisector_miter_k(cur, other)
                    {
                        let miter_reach = half_w * f64::from(k.abs().min(WireCap::MAX_MITER_K));
                        if clearance >= miter_reach + 0.5 {
                            return WireCap::Miter(k);
                        }
                        return WireCap::Miter(0.0);
                    }
                    WireCap::Butt
                };
                let start_cap = pick_cap(
                    d0,
                    d0 <= run_start_d + 1e-4,
                    d0 <= a.distance_px + 1e-4,
                    color_a.a,
                    prev_dir,
                );
                let end_cap = pick_cap(
                    d1,
                    d1 >= run_end_d - 1e-4,
                    d1 >= b.distance_px - 1e-4,
                    color_b.a,
                    next_dir,
                );
                wire_segment(
                    out,
                    WireSegmentDesc {
                        material,
                        start: from,
                        end: to,
                        width: ink.width_px,
                        scale: scale_factor,
                        start_cap,
                        end_cap,
                        start_color: color_a,
                        end_color: color_b,
                    },
                );
            }
            return;
        }
        let n = if ink.has_gradient {
            (sub_span / 8.).ceil().clamp(1., 128.) as usize
        } else {
            1
        };
        let mut from = p_at(d0);
        for i in 1..=n {
            let seg_d0 = d0 + sub_span * (i - 1) as f64 / n as f64;
            let seg_d1 = d0 + sub_span * i as f64 / n as f64;
            let to = p_at(seg_d1);
            let mid_d = (seg_d0 + seg_d1) * 0.5;
            let mid = prepared.interval.progress(mid_d) as f32;
            let mut color = mix(ink.start_color, ink.end_color, mid);
            if !fades.is_empty() {
                color = fade(color, crossing_coverage(fades, mid_d));
            }
            let seg_len = (seg_d1 - seg_d0) as f32;
            let opaque = color.a >= 1.0;
            // Cover the antialiased butt joint inside an opaque run. Keep
            // exact ends at dashes, crossing gaps and translucent halo fades.
            let mut start = from;
            if opaque && *prev_opaque && seg_len > 0. {
                let factor = *overlap / seg_len;
                start[0] -= (to[0] - from[0]) * factor;
                start[1] -= (to[1] - from[1]) * factor;
            }
            *overlap = (0.5 / scale_factor.max(0.5)).min(seg_len);
            *prev_opaque = opaque;
            if color.a > 0. {
                Painter2D::emit_segments(out, [[start, to]], stroke(color, ink.width_px));
            }
            from = to;
        }
    };
    for (seg_idx, pair) in run.windows(2).enumerate() {
        let [a, b] = [pair[0], pair[1]];
        let prev_dir = seg_idx
            .checked_sub(1)
            .and_then(|p| unit_dir(run[p].point, a.point));
        let next_dir = run
            .get(seg_idx + 2)
            .and_then(|n| unit_dir(b.point, n.point));
        if stops.is_empty() {
            emit_subspan(
                out,
                a,
                b,
                a.distance_px,
                b.distance_px,
                prev_dir,
                next_dir,
                &mut overlap,
                &mut prev_opaque,
            );
            continue;
        }
        let mut cursor = a.distance_px;
        let idx = stops.partition_point(|&s| s <= cursor);
        for &stop in &stops[idx..] {
            if stop >= b.distance_px {
                break;
            }
            if stop > cursor {
                emit_subspan(
                    out,
                    a,
                    b,
                    cursor,
                    stop,
                    prev_dir,
                    next_dir,
                    &mut overlap,
                    &mut prev_opaque,
                );
                cursor = stop;
            }
        }
        if b.distance_px > cursor {
            emit_subspan(
                out,
                a,
                b,
                cursor,
                b.distance_px,
                prev_dir,
                next_dir,
                &mut overlap,
                &mut prev_opaque,
            );
        }
    }
}
fn paint_markers(out: &mut DrawList, prepared: &PreparedEdgeStroke, ink: &ResolvedEdgeInk<Color>) {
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
