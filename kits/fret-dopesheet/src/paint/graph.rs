use super::*;
use dopesheet::view::VisibleCurveSegment;

pub(super) fn curves(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    doc: &TimelineDoc,
    style: DopesheetStyle,
    painter: &mut Painter2D,
    path: &mut PathBuilder,
) {
    for strip in &s.m4_strips {
        let points = slice(&s.m4_points, strip.point_start, strip.point_len);
        envelope(out, points, style.modifier_fill, 0.0);
        let color = style.curves[strip.color_token as usize % 4];
        Painter2D::emit_segments(
            out,
            points.windows(2).map(|p| [p[0], p[1]]),
            Stroke {
                width: style.curve_width * 0.5,
                color: faded(color, 0.55),
            },
        );
    }
    for &segment in &s.curve_segments {
        path.clear();
        let (token, active) = match segment {
            VisibleCurveSegment::CubicBezier {
                p0,
                p1,
                p2,
                p3,
                color_token,
                selected,
                ..
            } => {
                path.move_to(p0).cubic_to(p1, p2, p3);
                (color_token, selected)
            }
            VisibleCurveSegment::Line {
                p0,
                p1,
                color_token,
                selected,
                ..
            } => {
                path.move_to(p0).line_to(p1);
                (color_token, selected)
            }
            VisibleCurveSegment::Step {
                p0,
                p1,
                p2,
                color_token,
                selected,
                ..
            } => {
                path.move_to(p0).line_to(p1).line_to(p2);
                (color_token, selected)
            }
            VisibleCurveSegment::Polyline {
                track_id,
                point_start,
                point_len,
                color_token,
                selected,
            } => {
                let points = slice(&s.polyline_points, point_start, point_len);
                let Some((&first, rest)) = points.split_first() else {
                    continue;
                };
                if doc
                    .curve_track(track_id)
                    .is_ok_and(|curve| !curve.modifiers().is_empty())
                {
                    envelope(out, points, style.modifier_fill, style.curve_width);
                }
                path.move_to(first);
                for &point in rest {
                    path.line_to(point);
                }
                (color_token, selected)
            }
        };
        let stroke = Stroke {
            color: style.curves[token as usize % 4],
            width: style.curve_width * if active { 1.35 } else { 1.0 },
        };
        painter.emit_dynamic_path(path.as_path(), stroke, TOLERANCE, out);
    }
}

pub(super) fn controls(out: &mut DrawList, s: &TimelineViewSnapshot, style: DopesheetStyle) {
    for h in &s.tangent_handles {
        line(
            out,
            h.knot_px,
            h.handle_px,
            style.tangent_arm,
            style.border_width,
        );
        let [x, y] = h.handle_px;
        let r = style.handle_radius;
        let color = if h.hovered {
            style.selected_key
        } else {
            style.tangent_handle
        };
        panel(
            out,
            Rect::new(x - r, y - r, r * 2.0, r * 2.0),
            color,
            style.key_stroke,
            style.border_width,
            r,
        );
    }
    for key in &s.graph_keys {
        sheet::key(
            out,
            key.position_px,
            key.interpolation,
            key.selected || key.hovered,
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
fn envelope(out: &mut DrawList, mut points: &[[f32; 2]], color: Color, padding: f32) {
    while let Some((&[x, y], rest)) = points.split_first() {
        let column = x.floor();
        let (mut min, mut max) = (y, y);
        points = rest;
        while let Some((&[next, value], rest)) = points.split_first() {
            if next.floor() != column {
                break;
            }
            min = min.min(value);
            max = max.max(value);
            points = rest;
        }
        quad(
            out,
            Rect::new(column, min - padding, 1.0, max - min + 2.0 * padding),
            color,
        );
    }
}

pub(super) fn ghosts(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    style: DopesheetStyle,
    doc: &TimelineDoc,
    v: &Viewport2D,
    area: Rect,
) {
    if !sheet::preview(s) {
        return;
    }
    let axis = &s.y_axis_info;
    for k in &s.graph_keys {
        let Some(old) = doc
            .curve_track(k.track_id)
            .ok()
            .and_then(|track| track.key(k.key_id))
        else {
            continue;
        };
        let (lo, hi) = axis
            .normalization_ranges
            .iter()
            .find(|range| range.track_id == k.track_id)
            .map_or((axis.min_label, axis.max_label), |range| {
                (range.min, range.max)
            });
        let fraction = if hi > lo {
            (hi - old.value) / (hi - lo)
        } else {
            0.5
        };
        let x = v.tick_to_x_f64(old.tick.into()) as f32;
        let y = (f64::from(area.y) + fraction * f64::from(area.height)) as f32;
        if (x - k.position_px[0]).abs() > 0.25 || (y - k.position_px[1]).abs() > 0.25 {
            sheet::key(
                out,
                [x, y],
                old.tangent.interpolation,
                true,
                DopesheetStyle {
                    selected_key: style.ghost,
                    ..style
                },
            );
            sheet::halo(out, k.position_px, style);
        }
    }
}
