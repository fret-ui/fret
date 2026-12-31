use super::*;
use dopesheet::{curve::Interpolation, model::preview::ReadView, view::VisibleTrackKind};

pub(super) fn rows(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    v: &Viewport2D,
    style: DopesheetStyle,
) {
    for row in &s.visible_rows {
        let r = Rect::new(0.0, row.row_y_px, v.canvas_px.0, row.height_px);
        if row.selected {
            quad(out, r, style.selected_row);
        } else if row.kind == VisibleTrackKind::Group {
            quad(out, r, style.header);
        } else if row.row_index % 2 == 1 {
            quad(out, r, style.alternate_row);
        }
        quad(
            out,
            Rect::new(0.0, r.y + r.height - 1.0, r.width, 1.0),
            faded(style.divider, 0.45),
        );
        if row.selected {
            // Keep the selection edge independent of alternating fills and curve hues.
            quad(out, Rect::new(0.0, r.y, r.width, 2.0), style.selected_key);
        }
        if row.kind == VisibleTrackKind::Curve {
            quad(
                out,
                Rect::new(0.0, r.y + 2.0, 3.0, r.height - 4.0),
                style.curves[row.color_token as usize % 4],
            );
        }
    }
}

pub(super) fn content(out: &mut DrawList, s: &TimelineViewSnapshot, style: DopesheetStyle) {
    for span in &s.density_spans {
        let r = style.key_radius * span.normalized_density.sqrt();
        quad(
            out,
            Rect::new(
                span.min_x_px,
                span.row_y_px - r,
                (span.max_x_px - span.min_x_px).max(1.0),
                r * 2.0,
            ),
            style.linear_key,
        );
    }
    for k in &s.summary_keys {
        let color = if k.any_selected {
            style.selected_key
        } else {
            style.summary_key
        };
        let r = style.key_radius;
        let (x, y) = (k.x_px, k.row_y_px);
        polygon(
            out,
            &[
                [x - r, y - r],
                [x + r, y - r],
                [x + r, y],
                [x, y + r],
                [x - r, y],
            ],
            color,
        );
    }
    for k in &s.dopesheet_keys {
        key(
            out,
            [k.x_px, k.row_y_px],
            k.interpolation,
            k.selected || k.hovered,
            style,
        );
    }
    for (i, row) in s.visible_rows.iter().enumerate() {
        for m in s.row_markers(i) {
            let color = if m.selected {
                style.selected_key
            } else {
                style.marker
            };
            marker(
                out,
                marker_body(m.x0, m.x1, row.row_y_px, row.height_px),
                color,
            );
            if m.selected && !m.range.is_empty() {
                let rect = marker_body(m.x0, m.x1, row.row_y_px, row.height_px);
                quad(out, Rect::new(m.x1 - 2.0, rect.y, 2.0, rect.height), color);
            }
        }
    }
    for c in &s.clips {
        let fill = if c.selected {
            style.clip_selected
        } else {
            style.clip_body
        };
        panel(
            out,
            body(c, style),
            fill,
            Color::TRANSPARENT,
            0.0,
            style.clip_radius,
        );
    }
}

fn marker_body(x0: f32, x1: f32, row_y: f32, height: f32) -> Rect {
    let inset = 5.0_f32.min(height * 0.2);
    Rect::new(x0, row_y + inset, x1 - x0, height - 2.0 * inset)
}

fn marker(out: &mut DrawList, body: Rect, color: Color) {
    let (x, y, h) = (body.x, body.y, body.height);
    panel(out, body, faded(color, 0.22), color, 1.0, 2.0);
    quad(out, Rect::new(x, y, 2.0, h), color);
    let flag = h.min(10.0);
    polygon(
        out,
        &[[x, y], [x + 11.0, y + flag * 0.5], [x, y + flag]],
        color,
    );
}

pub(super) fn key(
    out: &mut DrawList,
    [x, y]: [f32; 2],
    kind: Interpolation,
    active: bool,
    style: DopesheetStyle,
) {
    let (mut fill, round) = match kind {
        Interpolation::Linear => (style.linear_key, false),
        Interpolation::Constant => (style.stepped_key, false),
        Interpolation::CubicBezier | Interpolation::Easing(_) => (style.bezier_key, true),
    };
    let r = style.key_radius * if active { 1.3 } else { 1.0 };
    if active {
        fill = style.selected_key;
    }
    if kind == Interpolation::Linear {
        let diamond = |d: f32| [[x - d, y], [x, y - d], [x + d, y], [x, y + d]];
        polygon(out, &diamond(r * 1.3), style.key_stroke);
        polygon(out, &diamond((r - style.border_width).max(0.0) * 1.3), fill);
    } else {
        panel(
            out,
            Rect::new(x - r, y - r, 2.0 * r, 2.0 * r),
            fill,
            style.key_stroke,
            style.border_width,
            if round { r } else { 0.0 },
        );
    }
}

fn body(c: &VisibleClip, style: DopesheetStyle) -> Rect {
    Rect::new(
        c.x0,
        c.row_y + style.clip_inset,
        c.x1 - c.x0,
        c.height - 2.0 * style.clip_inset,
    )
}

pub(super) fn media(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    area: Rect,
    style: DopesheetStyle,
    painter: &mut Painter2D,
    host: &mut dyn DopesheetClipPainter,
) {
    for c in &s.clips {
        let bounds = body(c, style);
        if let Some(rect) = area.intersection(bounds) {
            painter.clear();
            host.paint_clip(painter, c, s.clip_media_segments(c), rect);
            out.push(DrawCmd::PushClip(ClipShape::new(
                bounds,
                Corners::all(style.clip_radius),
            )));
            clip(out, rect);
            painter.emit_draw_list(out, TOLERANCE);
            out.push(DrawCmd::PopClip);
            out.push(DrawCmd::PopClip);
        }
    }
}

pub(super) fn details(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    style: DopesheetStyle,
    gpu: DopesheetGpuConfig,
) {
    for c in &s.clips {
        let r = body(c, style);
        if !valid(r) {
            continue;
        }
        let edge = if c.selected || c.hovered {
            style.selected_key
        } else {
            style.clip_border
        };
        clip(out, r);
        let mut lap = None;
        for seg in s.clip_media_segments(c) {
            if lap.is_some_and(|last| last != seg.lap) {
                quad(
                    out,
                    Rect::new(seg.x0, r.y, 1.5, r.height * 0.38),
                    style.loop_tick,
                );
            }
            lap = Some(seg.lap);
            if seg.reversed || c.has_warp {
                let y = r.y + r.height - 3.0;
                let dx = if seg.reversed { -4.0 } else { 4.0 };
                for i in 0..3 {
                    let x = seg.x0 + 9.0 + i as f32 * 5.0;
                    if x + 5.0 <= seg.x1 {
                        gpu.line(out, [x, y], [x + dx, y - 6.0], style.warp_badge, 2.0);
                    }
                }
            }
        }
        out.push(DrawCmd::PopClip);
        panel(
            out,
            r,
            Color::TRANSPARENT,
            edge,
            style.border_width,
            style.clip_radius,
        );
    }
    for f in &s.crossfades {
        let (a, b) = (f.x0, f.x1);
        let top = f.row_y + style.clip_inset;
        let bottom = f.row_y + f.height - style.clip_inset;
        if bottom <= top {
            continue;
        }
        quad(
            out,
            Rect::new(a, top, b - a, bottom - top),
            faded(style.crossfade, 0.18),
        );
        gpu.line(out, [a, top], [b, bottom], style.crossfade, 1.5);
        gpu.line(out, [a, bottom], [b, top], style.crossfade, 1.5);
    }
}

pub(super) fn preview(s: &TimelineViewSnapshot) -> bool {
    s.identity
        .is_some_and(|id| matches!(id.read_view, ReadView::Preview(_)))
}

pub(super) fn halo(out: &mut DrawList, [x, y]: [f32; 2], style: DopesheetStyle) {
    let r = style.key_radius * 2.0;
    panel(
        out,
        Rect::new(x - r, y - r, 2.0 * r, 2.0 * r),
        faded(style.ghost, 0.35),
        style.ghost,
        style.border_width,
        r,
    );
}

pub(super) fn ghosts(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    style: DopesheetStyle,
    doc: &TimelineDoc,
    v: &Viewport2D,
) {
    for g in &s.ripple_ghosts_px {
        let r = Rect::new(
            g.x0,
            g.row_y + style.clip_inset,
            g.x1 - g.x0,
            g.height - 2.0 * style.clip_inset,
        );
        panel(
            out,
            r,
            style.ghost,
            style.clip_border,
            style.border_width,
            style.clip_radius,
        );
    }
    if preview(s) {
        // The leased projection already contains the destination. Retain a
        // translucent reference at the committed position during the gesture.
        for k in &s.dopesheet_keys {
            if let Some(old) = doc
                .curve_track(k.track_id)
                .ok()
                .and_then(|track| track.key(k.key_id))
                && old.tick != k.tick
            {
                let x = v.tick_to_x_f64(old.tick.into()) as f32;
                key(
                    out,
                    [x, k.row_y_px],
                    old.tangent.interpolation,
                    true,
                    DopesheetStyle {
                        selected_key: style.ghost,
                        ..style
                    },
                );
                halo(out, [k.x_px, k.row_y_px], style);
            }
        }
        for (i, row) in s.visible_rows.iter().enumerate() {
            for m in s.row_markers(i) {
                let Some(old) = doc.marker(m.marker_id).filter(|old| old.range != m.range) else {
                    continue;
                };
                let x = |tick| v.tick_to_x_f64(tick) as f32;
                let a = x(old.range.start().into());
                let b = x(old.range.end().into());
                if b >= 0.0 && a <= v.canvas_px.0 {
                    marker(
                        out,
                        marker_body(
                            a.max(0.0),
                            b.min(v.canvas_px.0),
                            row.row_y_px,
                            row.height_px,
                        ),
                        style.ghost,
                    );
                }
            }
        }
    }
}
