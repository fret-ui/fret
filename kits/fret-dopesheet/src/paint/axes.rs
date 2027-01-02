use super::*;
use dopesheet::{
    format::{StackLabel, format_axis_value_with_step, format_grid_label},
    time::ruler::TickTier,
    view::{ValueTick, ValueTickSolver},
};

pub(super) fn ruler(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    v: &Viewport2D,
    doc: &TimelineDoc,
    style: DopesheetStyle,
    text: &mut TextBrush<'_>,
) {
    let (w, h) = v.canvas_px;
    let primary_h = v.layout.ruler_height_px;
    let eff_h = v.effective_ruler_height_px();
    quad(out, Rect::new(0.0, 0.0, w, primary_h), style.ruler);
    let mut label = StackLabel::<64>::new();
    let mut next = 0.0;
    for tick in &s.ruler_ticks {
        let (color, length) = match tick.tier {
            TickTier::Small => (style.minor_tick, 0.15),
            TickTier::Medium => (style.medium_tick, 0.29),
            TickTier::Big => (style.major_tick, 0.45),
        };
        let x = tick.x_px.round();
        quad(
            out,
            Rect::new(x, eff_h, 1.0, (h - eff_h).max(0.0)),
            faded(color, tick.line_strength * 0.23),
        );
        quad(
            out,
            Rect::new(x, primary_h * (1.0 - length), 1.0, primary_h * length),
            faded(color, tick.line_strength),
        );
        if primary_h >= 19.0 && x >= next && tick.label_alpha >= 0.5 {
            format_grid_label(doc.timebase(), tick.label, &mut label);
            let s_label = label.as_str();
            let est_width = text.estimate_width(s_label, style.font_size);
            if x + 5.0 + est_width <= w {
                let drawn = text.draw(
                    out,
                    s_label,
                    [x + 5.0, 4.0],
                    style.ruler_label(tick.label_alpha),
                    style.font_size,
                    Some((w - (x + 5.0)).max(0.0)),
                );
                next = x + 5.0 + drawn + 8.0;
            }
        }
    }
    ruler_markers(out, s, v, style, text);

    let sec_h = (eff_h - primary_h).max(0.0);
    if sec_h > 0.0 {
        quad(out, Rect::new(0.0, primary_h, w, sec_h), style.ruler);
        quad(
            out,
            Rect::new(0.0, primary_h, w, 1.0),
            faded(style.divider, 0.65),
        );
        let mut next_sec = 0.0;
        let sec_font = (style.font_size - 1.5).max(8.5);
        for tick in &s.secondary_ruler_ticks {
            let (color, length) = match tick.tier {
                TickTier::Small => (style.minor_tick, 0.18),
                TickTier::Medium => (style.medium_tick, 0.34),
                TickTier::Big => (style.major_tick, 0.52),
            };
            let x = tick.x_px.round();
            let tick_h = sec_h * length;
            quad(
                out,
                Rect::new(x, eff_h - tick_h, 1.0, tick_h),
                faded(color, tick.line_strength),
            );
            if sec_h >= 12.0 && x >= next_sec && tick.label_alpha >= 0.5 {
                format_grid_label(doc.timebase(), tick.label, &mut label);
                let s_label = label.as_str();
                let est_width = text.estimate_width(s_label, sec_font);
                if x + 5.0 + est_width <= w {
                    let drawn = text.draw(
                        out,
                        s_label,
                        [x + 5.0, primary_h + 2.0],
                        style.ruler_label(tick.label_alpha),
                        sec_font,
                        Some((w - (x + 5.0)).max(0.0)),
                    );
                    next_sec = x + 5.0 + drawn + 8.0;
                }
            }
        }
        quad(
            out,
            Rect::new(0.0, (eff_h - 1.0).max(primary_h), w, 1.0),
            style.divider,
        );
    }
}

pub(super) fn ruler_grid_in(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    area: Rect,
    style: DopesheetStyle,
) {
    for tick in &s.ruler_ticks {
        let color = match tick.tier {
            TickTier::Small => style.minor_tick,
            TickTier::Medium => style.medium_tick,
            TickTier::Big => style.major_tick,
        };
        let x = tick.x_px.round();
        quad(
            out,
            Rect::new(x, area.y, 1.0, area.height),
            faded(color, tick.line_strength * 0.23),
        );
    }
}

fn ruler_markers(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    v: &Viewport2D,
    style: DopesheetStyle,
    text: &mut TextBrush<'_>,
) {
    if s.ruler_markers.is_empty() {
        return;
    }
    let top = v.layout.ruler_height_px;
    let lane_h = (top * 0.44).clamp(11.0, 14.0);
    for m in &s.ruler_markers {
        let color = style.curves[m.color_token as usize % 4];
        let y = (top - lane_h - f32::from(m.lane) * (lane_h + 1.0)).max(0.0);
        let width = (m.x1 - m.x0).max(2.0);
        let rect = Rect::new(m.x0, y, width, lane_h);
        panel(out, rect, faded(color, 0.30), color, 1.0, 2.0);
        quad(out, Rect::new(m.x0, y, 2.0, lane_h), color);
        if width >= 18.0
            && let Some(label) = s.text_pool.slice(m.label_range)
            && !label.is_empty()
        {
            let font_size = (lane_h - 3.5).clamp(8.0, 9.5);
            let text_y = y + ((lane_h - font_size * 1.15) * 0.5).max(0.0);
            clip(out, rect);
            text.draw(
                out,
                label,
                [m.x0 + 4.0, text_y],
                style.label,
                font_size,
                Some((width - 6.0).max(0.0)),
            );
            out.push(DrawCmd::PopClip);
        }
    }
}

// Use the resolved paint mode for heterogeneous grouped units. Explicit modes
// must work before the first paint and immediately after a viewport change.
pub(crate) fn value_bounds(session: &crate::DopesheetSession) -> [f64; 2] {
    use dopesheet::view::{ViewMode, YAxisMode};
    let view = session.viewport();
    let mode = match view.mode {
        ViewMode::GraphEditor { y_mode } | ViewMode::Split { y_mode, .. } => y_mode,
        _ => YAxisMode::Raw,
    };
    let axis = &session.snapshot().y_axis_info;
    if mode == YAxisMode::Normalized {
        [-1., 1.]
    } else if mode == YAxisMode::GroupedByUnit && axis.effective_mode == YAxisMode::Normalized {
        [axis.min_label, axis.max_label]
    } else {
        [view.value_min, view.value_max]
    }
}

pub(super) fn value_ticks(
    s: &TimelineViewSnapshot,
    viewport: &Viewport2D,
) -> impl Iterator<Item = ValueTick> + Clone {
    s.value_axis(viewport)
        .ok()
        .into_iter()
        .flat_map(|axis| ValueTickSolver.ticks_iter(axis, 48.0))
}

pub(super) fn value_grid(
    out: &mut DrawList,
    ticks: impl Iterator<Item = ValueTick>,
    area: Rect,
    style: DopesheetStyle,
) {
    for tick in ticks {
        let color = if tick.is_zero {
            style.divider
        } else {
            faded(style.medium_tick, 0.24)
        };
        quad(
            out,
            Rect::new(0.0, tick.y_px.round(), area.width, 1.0),
            color,
        );
    }
}

// Keep the text legible over crossing curves, below interactive keys and handles.
pub(super) fn value_labels(
    out: &mut DrawList,
    ticks: impl Iterator<Item = ValueTick> + Clone,
    unit: Option<UnitTag>,
    area: Rect,
    style: DopesheetStyle,
    text: &mut TextBrush<'_>,
) {
    if area.height < 34.0 {
        return;
    }
    let mut first = ticks.clone();
    let step = first
        .next()
        .zip(first.next())
        .map_or(0.0, |(a, b)| b.value - a.value);
    let mut label = StackLabel::<64>::new();
    for tick in ticks {
        let y = tick.y_px.round();
        if y - 15.0 < area.y || y >= area.y + area.height {
            continue;
        }
        format_axis_value_with_step(tick.value, step, unit, &mut label);
        let s_label = label.as_str();
        let width = text.measure_or_estimate(s_label, style.font_size);
        if width + 8.0 > area.width {
            continue;
        }
        quad(
            out,
            Rect::new(4.0, y - 15.0, width + 4.0, 14.0),
            faded(style.background, 0.92),
        );
        text.draw(
            out,
            s_label,
            [6.0, y - 14.0],
            style.label,
            style.font_size,
            None,
        );
    }
}

// Fallback rasterizer when no font database is attached or shaping emits 0 glyphs.
pub(super) fn digits(out: &mut DrawList, text: &str, mut x: f32, y: f32, color: Color) -> f32 {
    let start_x = x;
    for byte in text.bytes() {
        let rows: [u8; 7] = match byte {
            b'0' => [14, 17, 17, 17, 17, 17, 14],
            b'1' => [4, 12, 4, 4, 4, 4, 14],
            b'2' => [14, 17, 1, 2, 4, 8, 31],
            b'3' => [30, 1, 1, 14, 1, 1, 30],
            b'4' => [2, 6, 10, 18, 31, 2, 2],
            b'5' => [31, 16, 16, 30, 1, 1, 30],
            b'6' => [14, 16, 16, 30, 17, 17, 14],
            b'7' => [31, 1, 2, 4, 8, 8, 8],
            b'8' => [14, 17, 17, 14, 17, 17, 14],
            b'9' => [14, 17, 17, 15, 1, 1, 14],
            b's' => [0, 0, 15, 16, 14, 1, 30],
            b'e' => [0, 0, 14, 17, 31, 16, 15],
            b'm' => [0, 0, 26, 21, 21, 21, 21],
            b'd' => [1, 1, 15, 17, 17, 17, 15],
            b'g' => [0, 0, 15, 17, 15, 1, 14],
            b'r' => [0, 0, 22, 25, 16, 16, 16],
            b'a' => [0, 0, 14, 1, 15, 17, 15],
            b'p' => [0, 0, 30, 17, 30, 16, 16],
            b'x' => [0, 0, 17, 10, 4, 10, 17],
            b'q' => [0, 0, 15, 17, 15, 1, 1],
            b'#' => [10, 10, 31, 10, 31, 10, 10],
            b'.' => [0, 0, 0, 0, 0, 0, 4],
            b':' => [0, 4, 0, 0, 0, 4, 0],
            b';' => [0, 4, 0, 0, 0, 4, 8],
            b'-' => [0, 0, 0, 31, 0, 0, 0],
            b'+' => [0, 4, 4, 31, 4, 4, 0],
            _ => [0; 7],
        };
        for (index, mut bits) in rows.into_iter().enumerate() {
            while bits != 0 {
                let start = bits.trailing_zeros();
                let end = start + (bits >> start).trailing_ones();
                let left = ((5 - end) as f32 * 1.4).round();
                let right = ((5 - start) as f32 * 1.4).round();
                let top = (index as f32 * 1.4).round();
                let bottom = ((index + 1) as f32 * 1.4).round();
                quad(
                    out,
                    Rect::new(x + left, y + top, right - left, bottom - top),
                    color,
                );
                bits &= u8::MAX << end;
            }
        }
        x += 8.0;
    }
    x - start_x
}
