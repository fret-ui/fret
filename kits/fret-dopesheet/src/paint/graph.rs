use super::*;
use dopesheet::{
    SegmentEndpointFlags, SegmentEndpoints, SegmentOriginFlags, VisibleCurveSegment,
    curve::TangentMode,
    model::KeyframeType,
    view::{CurveVisualFlags, GraphSeriesKind, QuatDiscontinuityKind},
};
use fret_canvas::SdfCurveInstance;
use fret_render::{MaterialId, StrokeLineCap};

// Delay one chord so both sides of each joint use the same bisector, including
// after a collapsed step or a repeated M4 point. No flattened point buffer.
struct Segments<'a> {
    out: &'a mut DrawList,
    material: MaterialId,
    scale: f32,
    stroke: Stroke,
    endpoints: SegmentEndpoints,
    pending: Option<([[f32; 2]; 2], SegmentCap)>,
}

impl<'a> Segments<'a> {
    fn new(
        out: &'a mut DrawList,
        material: MaterialId,
        scale: f32,
        stroke: Stroke,
        endpoints: SegmentEndpoints,
    ) -> Self {
        Self {
            out,
            material,
            scale,
            stroke,
            endpoints,
            pending: None,
        }
    }

    fn push(&mut self, [a, b]: [[f32; 2]; 2]) {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        if dx * dx + dy * dy <= 1e-8 {
            return;
        }
        let mut start = cap(self.endpoints.start);
        if let Some(([p, q], cap)) = self.pending.take() {
            let (end, next) = if q != a {
                (SegmentCap::Butt, SegmentCap::Butt)
            } else if self.stroke.color.a >= 1.0 && self.stroke.width * self.scale >= 1.0 {
                (SegmentCap::Round, SegmentCap::Round)
            } else {
                // tan(turn / 2) changes sign in the outgoing tangent frame.
                let [x, y] = [q[0] - p[0], q[1] - p[1]];
                let denom = ((x * x + y * y) * (dx * dx + dy * dy)).sqrt() + x * dx + y * dy;
                let k = (x * dy - y * dx) / denom;
                let k = if k.abs() <= SegmentCap::MAX_MITER_K {
                    k
                } else {
                    0.0
                };
                (SegmentCap::Miter(k), SegmentCap::Miter(-k))
            };
            self.emit([p, q], cap, end);
            start = next;
        }
        self.pending = Some(([a, b], start));
    }

    fn emit(&mut self, [a, b]: [[f32; 2]; 2], start: SegmentCap, end: SegmentCap) {
        if let Some(segment) = SegmentInstance::solid(
            a,
            b,
            self.stroke.width,
            self.scale,
            start,
            end,
            self.stroke.color,
        ) {
            segment.emit(self.out, self.material, 1.0);
        }
    }

    fn finish(mut self) {
        if let Some((edge, start)) = self.pending.take() {
            self.emit(edge, start, cap(self.endpoints.end));
        }
    }
}

fn cap(flags: SegmentEndpointFlags) -> SegmentCap {
    if flags.is_clipped() {
        SegmentCap::Butt
    } else if flags.is_internal_split() {
        SegmentCap::Miter(0.)
    } else if flags.is_authored_cap() {
        SegmentCap::Round
    } else {
        SegmentCap::Butt
    }
}

// The cubic material has a single cap mode. For mixed ends, add a disc only at
// the authored knot. Portable paths also terminate in butt caps.
fn authored_caps(
    out: &mut DrawList,
    endpoints: SegmentEndpoints,
    ends: [[f32; 2]; 2],
    stroke: Stroke,
) {
    let r = stroke.width * 0.5;
    for (flags, [x, y]) in [endpoints.start, endpoints.end].into_iter().zip(ends) {
        if flags.is_authored_cap() {
            panel(
                out,
                Rect::new(x - r, y - r, stroke.width, stroke.width),
                stroke.color,
                Color::TRANSPARENT,
                0.,
                r,
            );
        }
    }
}

impl DopesheetGpuConfig {
    pub(super) fn polyline(self, out: &mut DrawList, points: &[[f32; 2]], stroke: Stroke) -> bool {
        self.capped_polyline(out, points, stroke, SegmentEndpoints::default())
    }

    fn capped_polyline(
        self,
        out: &mut DrawList,
        points: &[[f32; 2]],
        stroke: Stroke,
        endpoints: SegmentEndpoints,
    ) -> bool {
        let Some(material) = self.materials.segment else {
            return false;
        };
        let mut segments = Segments::new(out, material, self.scale_factor, stroke, endpoints);
        for pair in points.windows(2) {
            segments.push([pair[0], pair[1]]);
        }
        segments.finish();
        true
    }

    fn cubic(
        self,
        out: &mut DrawList,
        points: [[f32; 2]; 4],
        stroke: Stroke,
        area: Rect,
        endpoints: SegmentEndpoints,
    ) -> bool {
        let scale = self.scale_factor;
        let Some(material) = self.materials.curve else {
            return false;
        };
        // Round caps on split inflection spans double-blend translucent or hairline strokes;
        // route those through half-open mitered chords instead.
        if stroke.color.a < 1.0 || stroke.width * scale < 1.0 {
            return false;
        }
        let round = endpoints.start.is_authored_cap() && endpoints.end.is_authored_cap();
        let mode = if round {
            StrokeLineCap::Round
        } else {
            StrokeLineCap::Butt
        };
        let Some(curve) = SdfCurveInstance::new(points, stroke.width, mode, stroke.color) else {
            return false;
        };
        let Some(bounds) = curve.bounds(scale) else {
            return false;
        };
        let Some(clipped) = bounds.intersection(area) else {
            return true;
        };
        if clipped.width * clipped.height * scale * scale > self.max_cubic_sdf_area_px
            || !curve.emit_clipped_with_opacity(out, material, scale, clipped, 1.0)
        {
            return false;
        }
        if !round {
            authored_caps(out, endpoints, [points[0], points[3]], stroke);
        }
        true
    }
}

fn curve_visual_style(flags: CurveVisualFlags, base_width: f32) -> (f32, f32) {
    let dimmed = flags.contains(CurveVisualFlags::ISOLATION_DIMMED)
        || flags.contains(CurveVisualFlags::MUTED)
        || flags.contains(CurveVisualFlags::SOLO_DIMMED);
    if dimmed {
        (0.28, base_width * 0.85)
    } else if flags.contains(CurveVisualFlags::PINNED) {
        (1.0, base_width * 1.15)
    } else {
        (1.0, base_width)
    }
}

pub(super) fn curves(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    doc: &TimelineDoc,
    frame: &PaintFrame,
    area: Rect,
    painter: &mut Painter2D,
    path: &mut PathBuilder,
) {
    let Some(area) = area.intersection(frame.visible) else {
        return;
    };
    let style = frame.style;
    let gpu = frame.gpu;
    // Both backends consume the same stock quads. In Both mode only the
    // chronological stroke needs the strips, never a second extrema pass.
    for i in 0..s.curve_count() {
        let flags = s.curve_flags(i);
        let (alpha, _) = curve_visual_style(flags, style.curve_width);
        let spans = s.m4_spans_for(i);
        for span in spans {
            let height = span.max_y - span.min_y;
            let width = span.x1 - span.x0;
            let h = height.max(style.curve_width * 0.5);
            quad(
                out,
                Rect::new(span.x0, span.min_y - (h - height) * 0.5, width, h),
                faded(style.modifier_fill, alpha),
            );
        }
        for strip in s.m4_strips_for(i) {
            let points = slice(&s.m4_points, strip.point_start, strip.point_len);
            if spans.is_empty() {
                envelope(out, points, faded(style.modifier_fill, alpha), 0.0);
            }
            let stroke = Stroke::new(
                style.curve_width * 0.5,
                faded(style.curves[strip.color_token as usize % 4], 0.55 * alpha),
            );
            if !gpu.polyline(out, points, stroke) {
                Painter2D::emit_segments(out, points.windows(2).map(|p| [p[0], p[1]]), stroke);
            }
        }
    }
    let mut brush = CurveBrush {
        polylines: &s.polyline_points,
        frame,
        area,
        painter,
        path,
    };
    if s.curve_count() > 0 {
        for i in 0..s.curve_count() {
            let flags = s.curve_flags(i);
            let series = s
                .curve_ranges(i)
                .map_or(GraphSeriesKind::ScalarCurve, |r| r.series_kind);
            let (alpha, width) = curve_visual_style(flags, style.curve_width);
            let series_color_override = match series {
                GraphSeriesKind::ScalarCurve => None,
                GraphSeriesKind::QuatComponent(c) => Some(style.curves[c as usize % 4]),
                GraphSeriesKind::QuatAngularVelocity => Some(style.warp_badge),
            };
            for &segment in s.curve_segments_for(i) {
                if let VisibleCurveSegment::Polyline {
                    track_id,
                    point_start,
                    point_len,
                    ..
                } = segment
                    && doc
                        .curve_track(track_id)
                        .is_ok_and(|curve| !curve.modifiers().is_empty())
                {
                    envelope(
                        out,
                        slice(&s.polyline_points, point_start, point_len),
                        faded(style.modifier_fill, alpha),
                        style.curve_width,
                    );
                }
                brush.draw(out, segment, width, alpha, series_color_override);
            }
        }
    } else {
        // Fallback for manually constructed test snapshots without `curve_offsets`.
        for &segment in &s.curve_segments {
            if let VisibleCurveSegment::Polyline {
                track_id,
                point_start,
                point_len,
                ..
            } = segment
                && doc
                    .curve_track(track_id)
                    .is_ok_and(|curve| !curve.modifiers().is_empty())
            {
                envelope(
                    out,
                    slice(&s.polyline_points, point_start, point_len),
                    style.modifier_fill,
                    style.curve_width,
                );
            }
            brush.draw(out, segment, style.curve_width, 1.0, None);
        }
    }
}

pub(super) fn keys_and_badges(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    area: Rect,
    style: DopesheetStyle,
    text: &mut TextBrush<'_>,
) {
    if s.curve_count() > 0 {
        for i in 0..s.curve_count() {
            let flags = s.curve_flags(i);
            let (flag_alpha, _) = curve_visual_style(flags, style.curve_width);
            let lod_alpha = f32::from(s.curve_key_lod_alpha(i)) / 255.0;
            let alpha = flag_alpha * lod_alpha;
            if alpha <= 0.01 {
                continue;
            }
            for k in s.graph_keys_for(i) {
                sheet::key_typed(
                    out,
                    k.position_px,
                    k.interpolation,
                    k.key_type,
                    false,
                    alpha,
                    style,
                );
            }
        }
    } else {
        for k in &s.graph_keys {
            sheet::key_typed(
                out,
                k.position_px,
                k.interpolation,
                k.key_type,
                false,
                1.0,
                style,
            );
        }
    }
    quat_discontinuities(out, s, area, style, text);
}

fn quat_discontinuities(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    area: Rect,
    style: DopesheetStyle,
    text: &mut TextBrush<'_>,
) {
    for d in &s.quat_discontinuities {
        if d.x_px < area.x || d.x_px > area.x + area.width {
            continue;
        }
        let color = match d.kind {
            QuatDiscontinuityKind::DoubleCoverAutoAligned => style.quat_discontinuity_info,
            QuatDiscontinuityKind::DoubleCoverHermiteFlip => style.quat_discontinuity_warn,
        };
        quad(
            out,
            Rect::new(d.x_px.round(), area.y, 1.0, area.height),
            faded(color, 0.55),
        );
        let badge_w = 24.0;
        let badge_h = 14.0;
        let bx = (d.x_px - badge_w * 0.5).clamp(
            area.x + 2.0,
            (area.x + area.width - badge_w - 2.0).max(area.x + 2.0),
        );
        let by = area.y + 4.0;
        let rect = Rect::new(bx, by, badge_w, badge_h);
        panel(out, rect, faded(style.background, 0.92), color, 1.0, 3.0);
        text.draw(
            out,
            "±q",
            [bx + 4.0, by + 1.0],
            color,
            (style.font_size - 1.5).max(8.5),
            Some(badge_w - 4.0),
        );
    }
}

pub(super) fn selection(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    frame: &PaintFrame,
    area: Rect,
    painter: &mut Painter2D,
    path: &mut PathBuilder,
) {
    let Some(area) = area.intersection(frame.visible) else {
        return;
    };
    let mut brush = CurveBrush {
        polylines: &s.polyline_points,
        frame,
        area,
        painter,
        path,
    };
    for &i in &s.interaction.selected_curve_segments {
        brush.draw(
            out,
            s.curve_segments[i as usize],
            frame.style.curve_width * 1.35,
            1.0,
            None,
        );
    }
}

struct CurveBrush<'a> {
    polylines: &'a [[f32; 2]],
    frame: &'a PaintFrame,
    area: Rect,
    painter: &'a mut Painter2D,
    path: &'a mut PathBuilder,
}

impl CurveBrush<'_> {
    fn draw(
        &mut self,
        out: &mut DrawList,
        segment: VisibleCurveSegment,
        width: f32,
        alpha: f32,
        color_override: Option<Color>,
    ) {
        use VisibleCurveSegment::*;
        let endpoints = segment.endpoints();
        let gpu = self.frame.gpu;
        let path = &mut *self.path;
        let mut color =
            color_override.unwrap_or(self.frame.style.curves[segment.color_token() as usize % 4]);
        if segment.origin().contains(SegmentOriginFlags::EXTRAPOLATED) {
            color = faded(color, 0.55);
        }
        if alpha < 1.0 {
            color = faded(color, alpha);
        }
        let stroke = Stroke::new(width, color);
        path.clear();
        let points: &[[f32; 2]] = match segment {
            CubicBezier { p0, p1, p2, p3, .. } => {
                if gpu.cubic(out, [p0, p1, p2, p3], stroke, self.area, endpoints) {
                    return;
                }
                path.move_to(p0).cubic_to(p1, p2, p3);
                if let Some(material) = gpu.materials.segment {
                    let mut segments =
                        Segments::new(out, material, gpu.scale_factor, stroke, endpoints);
                    path.as_path()
                        .flatten(TOLERANCE / gpu.scale_factor, |edge| {
                            segments.push(edge.points)
                        });
                    segments.finish();
                    return;
                }
                authored_caps(out, endpoints, [p0, p3], stroke);
                &[]
            }
            Line { p0, p1, .. } => &[p0, p1],
            Step { p0, p1, p2, .. } => &[p0, p1, p2],
            Polyline {
                point_start,
                point_len,
                ..
            } => slice(self.polylines, point_start, point_len),
        };
        if let Some((&first, rest)) = points.split_first() {
            if gpu.capped_polyline(out, points, stroke, endpoints) {
                return;
            }
            if let Some(&last) = rest.last() {
                authored_caps(out, endpoints, [first, last], stroke);
            }
            path.move_to(first);
            for &point in rest {
                path.line_to(point);
            }
        }
        self.painter
            .emit_dynamic_path(path.as_path(), stroke, TOLERANCE, out);
    }
}

pub(super) fn selected_keys(out: &mut DrawList, s: &TimelineViewSnapshot, style: DopesheetStyle) {
    let state = &s.interaction;
    for &i in &state.selected_graph_keys {
        let key = &s.graph_keys[i as usize];
        sheet::key_typed(
            out,
            key.position_px,
            key.interpolation,
            key.key_type,
            true,
            1.0,
            style,
        );
    }
    for &i in &state.selected_dense_graph_keys {
        let key = &state.dense_graph_keys[i as usize];
        sheet::key_typed(
            out,
            key.position_px,
            key.interpolation,
            key.key_type,
            true,
            1.0,
            style,
        );
    }
}

pub(super) fn controls(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    style: DopesheetStyle,
    gpu: DopesheetGpuConfig,
) {
    let state = &s.interaction;
    let hover = state.hovered_indices;
    for (i, h) in state.tangent_handles.iter().enumerate() {
        let is_hovered = h.hovered() || hover.tangent_handle == Some(i as u32);
        let is_selected = h.selected();
        let weighted = h.weighted();
        let arm_width = if weighted {
            style.border_width * 1.5
        } else {
            style.border_width
        };
        let arm_color = if is_hovered {
            style.selected_key
        } else if h.tangent_mode == TangentMode::Free {
            faded(style.tangent_arm, 0.85)
        } else {
            style.tangent_arm
        };
        gpu.line(out, h.knot_px, h.handle_px, arm_color, arm_width);
        let [x, y] = h.handle_px;
        let r = style.handle_radius * if is_hovered { 1.25 } else { 1.0 };
        let color = if is_hovered {
            style.selected_key
        } else {
            style.tangent_handle
        };
        let border = if is_selected && !is_hovered {
            style.selected_key
        } else {
            style.key_stroke
        };
        if weighted {
            // Distinct square knob for weighted Bézier handles.
            panel(
                out,
                Rect::new(x - r, y - r, r * 2.0, r * 2.0),
                color,
                border,
                style.border_width,
                1.0,
            );
        } else {
            panel(
                out,
                Rect::new(x - r, y - r, r * 2.0, r * 2.0),
                color,
                border,
                style.border_width,
                r,
            );
        }
        if h.tangent_mode == TangentMode::Free && r > 2.5 {
            let dot = (r * 0.35).max(1.0);
            quad(
                out,
                Rect::new(x - dot, y - dot, dot * 2.0, dot * 2.0),
                style.key_stroke,
            );
        }
    }
    if let Some(i) = hover.graph_key
        && !state.is_graph_key_selected(i as usize)
    {
        let key = &s.graph_keys[i as usize];
        sheet::key_typed(
            out,
            key.position_px,
            key.interpolation,
            key.key_type,
            true,
            1.0,
            style,
        );
    }
    if let Some(i) = hover.dense_graph_key
        && !state.is_dense_graph_key_selected(i as usize)
    {
        let key = &state.dense_graph_keys[i as usize];
        sheet::key_typed(
            out,
            key.position_px,
            key.interpolation,
            key.key_type,
            true,
            1.0,
            style,
        );
    }
}

fn slice(points: &[[f32; 2]], start: usize, len: usize) -> &[[f32; 2]] {
    points
        .get(start..start.saturating_add(len))
        .unwrap_or_default()
}

// Projected strips are chronological. Keep both extrema in each pixel column
// even if the minimum follows the maximum or several laps share a column.
fn column_extrema(points: &[[f32; 2]]) -> impl Iterator<Item = (f32, f32, f32)> + '_ {
    points
        .chunk_by(|a, b| a[0].floor() == b[0].floor())
        .map(|column| {
            let [x, y] = column[0];
            let (min, max) = column[1..]
                .iter()
                .fold((y, y), |(min, max), &[_, v]| (min.min(v), max.max(v)));
            (x.floor(), min, max)
        })
}

fn envelope(out: &mut DrawList, points: &[[f32; 2]], color: Color, padding: f32) {
    let mut columns = column_extrema(points).peekable();
    while let Some((start, min, max)) = columns.next() {
        let mut end = start + 1.0;
        while columns
            .next_if(|&(col, lo, hi)| col == end && lo == min && hi == max)
            .is_some()
        {
            end += 1.0;
        }
        quad(
            out,
            Rect::new(start, min - padding, end - start, max - min + 2.0 * padding),
            color,
        );
    }
}

pub(super) fn ghosts(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    frame: &PaintFrame,
    area: Rect,
    doc: &TimelineDoc,
    painter: &mut Painter2D,
    path: &mut PathBuilder,
) {
    let style = frame.style;
    let v = &frame.viewport;
    // 1. Ephemeral GhostCurveBank reference curves.
    if !s.ghost_curve_segments.is_empty()
        && let Some(clipped) = area.intersection(frame.visible)
    {
        let mut brush = CurveBrush {
            polylines: &s.ghost_polyline_points,
            frame,
            area: clipped,
            painter,
            path,
        };
        for &segment in &s.ghost_curve_segments {
            brush.draw(
                out,
                segment,
                (style.curve_width * 0.85).max(1.0),
                1.0,
                Some(style.ghost_curve),
            );
        }
    }

    // 2. Projected Begin-position ghost keys.
    for gk in &s.ghost_keys {
        if let Some(y) = gk.graph_y_px {
            let (interp, key_type) = doc
                .curve_track(gk.track_id)
                .ok()
                .and_then(|track| {
                    Some((
                        track.key(gk.key_id)?.tangent.interpolation,
                        track.key_type(gk.key_id),
                    ))
                })
                .unwrap_or((
                    dopesheet::curve::Interpolation::CubicBezier,
                    KeyframeType::Keyframe,
                ));
            sheet::key_typed(
                out,
                [gk.x_px, y],
                interp,
                key_type,
                true,
                1.0,
                DopesheetStyle {
                    selected_key: style.ghost,
                    ..style
                },
            );
        }
    }

    if !sheet::preview(s) {
        return;
    }
    let has_engine_ghosts = !s.ghost_keys.is_empty();
    let by_track = |a: &dopesheet::view::VisibleGraphKey, b: &dopesheet::view::VisibleGraphKey| {
        a.track_id == b.track_id
    };
    for keys in s
        .graph_keys
        .chunk_by(by_track)
        .chain(s.interaction.dense_graph_keys.chunk_by(by_track))
    {
        let track = keys[0].track_id;
        let (Ok(axis), Ok(curve)) = (s.track_value_axis(v, track), doc.curve_track(track)) else {
            continue;
        };
        for k in keys {
            let Some(old) = curve.key(k.key_id) else {
                continue;
            };
            let x = v.tick_to_x_f64(old.tick.into()) as f32;
            let y = axis.value_to_y(old.value) as f32;
            if (x - k.position_px[0]).abs() > TOLERANCE || (y - k.position_px[1]).abs() > TOLERANCE
            {
                if !has_engine_ghosts {
                    sheet::key_typed(
                        out,
                        [x, y],
                        old.tangent.interpolation,
                        curve.key_type(k.key_id),
                        true,
                        1.0,
                        DopesheetStyle {
                            selected_key: style.ghost,
                            ..style
                        },
                    );
                }
                sheet::halo(out, k.position_px, style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_topology_and_origin_reach_the_material_payload() {
        use dopesheet::{
            DocId, SegmentEndpointFlags as Flags,
            model::{CurveTrack, TrackKind},
            view::ViewMode,
        };
        let mut doc = TimelineDoc::new(DocId(2));
        let track_id = doc
            .add_track(None, TrackKind::Curve(CurveTrack::default()))
            .unwrap();
        let mut snapshot = TimelineViewSnapshot::default();
        let authored = Flags::AUTHORED_KNOT;
        let split = Flags::MONOTONIC_SPLIT | Flags::CONTINUES;
        let clipped = Flags::CLIPPED_X | authored;
        let mut renderer = DopesheetRenderer::default();
        renderer.gpu.materials = CanvasMaterials::default()
            .with_segment(MaterialId(1))
            .with_curve(MaterialId(2));
        for (i, (start, end, origin)) in [
            (authored, split, SegmentOriginFlags::default()),
            (split, clipped, SegmentOriginFlags::EXTRAPOLATED),
        ]
        .into_iter()
        .enumerate()
        {
            let x = 10. + i as f32 * 20.;
            snapshot.curve_segments.push(VisibleCurveSegment::Line {
                track_id,
                color_token: 0,
                p0: [x, 100.],
                p1: [x + 20., 100.],
                endpoints: SegmentEndpoints { start, end },
                origin,
            });
        }
        let v = Viewport2D {
            mode: ViewMode::GraphEditor {
                y_mode: Default::default(),
            },
            ..Default::default()
        };
        let mut list = DrawList::new();
        renderer.render_snapshot(
            &snapshot,
            &doc,
            &v,
            Rect::new(0., 0., 960., 480.),
            1.,
            &mut list,
        );
        let bytes: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                DrawCmd::CustomMaterial { payload, .. } => list.material_payload(*payload),
                _ => None,
            })
            .collect();
        assert_eq!(bytes.len(), 2);
        for (buf, (caps, alpha)) in bytes.iter().zip([([1f32, 10.], 1f32), ([10., 0.], 0.55)]) {
            assert_eq!(buf[24..32], caps.map(f32::to_le_bytes).as_flattened()[..]);
            assert_eq!(buf[44..48], alpha.to_le_bytes());
        }
        let points = [[0., 40.], [12., 45.], [33., 90.], [60., 100.]];
        for (start, end, mode, discs) in [
            (authored, authored, 0_u32, 0),
            (authored, split, 1, 1),
            (split, clipped, 1, 0),
        ] {
            list.clear();
            assert!(renderer.gpu.cubic(
                &mut list,
                points,
                Stroke::new(2., Color::WHITE),
                Rect::new(0., 0., 200., 200.),
                SegmentEndpoints { start, end }
            ));
            let DrawCmd::CustomMaterial { payload, .. } = list.commands()[0] else {
                panic!("missing cubic")
            };
            assert_eq!(
                list.material_payload(payload).unwrap()[36..40],
                mode.to_le_bytes()
            );
            assert_eq!(list.commands().len(), 1 + discs);
        }
    }

    #[test]
    fn coalesces_only_adjacent_matching_extrema_even_without_stroke_padding() {
        let mut out = DrawList::new();
        let points = [
            [0., 8.],
            [0.4, 2.],
            [1., 2.],
            [1.9, 8.],
            [2., 2.],
            [2.5, 9.],
            [4., 9.],
            [4.5, 2.],
        ];
        envelope(&mut out, &points, Color::WHITE, 0.);
        let bounds = |out: &DrawList| {
            out.commands()
                .iter()
                .map(|cmd| match cmd {
                    DrawCmd::SdfQuad { bounds, .. } => *bounds,
                    _ => panic!("expected stock envelope quad"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            bounds(&out),
            [
                Rect::new(0., 2., 2., 6.),
                Rect::new(2., 2., 1., 7.),
                Rect::new(4., 2., 1., 7.)
            ]
        );
        out.clear();
        envelope(&mut out, &[[1., 3.], [2., 3.], [3., 3.]], Color::WHITE, 1.);
        assert_eq!(bounds(&out), [Rect::new(1., 2., 3., 2.)]);
    }

    #[test]
    fn internal_caps_split_coverage_for_translucent_and_subpixel_chords() {
        let gpu = DopesheetGpuConfig::default()
            .with_materials(CanvasMaterials::default().with_segment(MaterialId(3)));
        for (width, alpha, seam) in [
            (2., 1., [1., 1.]),
            (2., 0.55, [11., 9.]),
            (0.5, 1., [11., 9.]),
        ] {
            let mut out = DrawList::new();
            gpu.polyline(
                &mut out,
                &[[1., 1.], [9., 1.], [9., 1.], [9., 8.]],
                Stroke::new(width, faded(Color::WHITE, alpha)),
            );
            assert_eq!(out.commands().len(), 2);
            for (cmd, expected) in out.commands().iter().zip([[0., seam[0]], [seam[1], 0.]]) {
                let DrawCmd::CustomMaterial { payload, .. } = cmd else {
                    panic!("expected material")
                };
                let bytes = out.material_payload(*payload).unwrap();
                assert_eq!(bytes.len(), SegmentInstance::BYTE_SIZE);
                assert_eq!(
                    bytes[24..32],
                    expected.map(f32::to_le_bytes).as_flattened()[..]
                );
            }
        }
    }

    #[test]
    fn cubic_clips_emitted_quad_and_routes_translucent_or_hairline_to_chords() {
        let gpu = DopesheetGpuConfig::default()
            .with_materials(
                CanvasMaterials::default()
                    .with_curve(MaterialId(1))
                    .with_segment(MaterialId(2)),
            )
            .with_scale_factor(2.0);
        let points = [[10., 40.], [80., 200.], [440., 60.], [500., 220.]];
        let pane = Rect::new(0., 0., 120., 300.);

        // Opaque non-hairline cubic emits one clipped curve quad bounded inside `pane`.
        let mut out = DrawList::new();
        assert!(gpu.cubic(
            &mut out,
            points,
            Stroke::new(2.0, Color::WHITE),
            pane,
            SegmentEndpoints::default(),
        ));
        assert_eq!(out.commands().len(), 1);
        let DrawCmd::CustomMaterial { bounds, .. } = out.commands()[0] else {
            panic!("expected clipped cubic material");
        };
        assert!(bounds.x >= pane.x && bounds.x + bounds.width <= pane.x + pane.width);
        assert!(bounds.y >= pane.y && bounds.y + bounds.height <= pane.y + pane.height);

        // Translucent or sub-pixel (< 1 physical px) cubics decline round-capped SDF emission.
        for stroke in [
            Stroke::new(2.0, faded(Color::WHITE, 0.5)),
            Stroke::new(0.25, Color::WHITE),
        ] {
            out.clear();
            assert!(!gpu.cubic(&mut out, points, stroke, pane, SegmentEndpoints::default()));
            assert!(out.commands().is_empty());
        }
    }
}
