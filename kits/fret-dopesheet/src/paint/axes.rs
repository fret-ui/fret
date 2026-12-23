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
    work: Option<TickRange>,
    style: DopesheetStyle,
) {
    let (w, h) = v.canvas_px;
    let top = v.layout.ruler_height_px;
    quad(out, Rect::new(0.0, 0.0, w, top), style.ruler);
    if let Some(range) = work {
        let x0 = v.tick_to_x_f64(range.start().into()).clamp(0.0, w as f64) as f32;
        let x1 = v.tick_to_x_f64(range.end().into()).clamp(0.0, w as f64) as f32;
        quad(out, Rect::new(x0, top, x1 - x0, h - top), style.work_fill);
        quad(out, Rect::new(x0, 0.0, x1 - x0, 2.0), style.work_edge);
    }
    if let Some((a, b)) = s.loop_range_x_px {
        quad(out, Rect::new(a, top, b - a, h - top), style.loop_fill);
        quad(out, Rect::new(a, top - 3.0, b - a, 3.0), style.loop_edge);
        for x in [a, b] {
            quad(
                out,
                Rect::new(x - 1.0, top - 8.0, 2.0, 8.0),
                style.loop_edge,
            );
        }
    }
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
            Rect::new(x, top, 1.0, h - top),
            faded(color, tick.line_strength * 0.23),
        );
        quad(
            out,
            Rect::new(x, top * (1.0 - length), 1.0, top * length),
            faded(color, tick.line_strength),
        );
        if top >= 19.0 && x >= next && tick.label_alpha >= 0.5 {
            format_grid_label(doc.timebase(), tick.label, &mut label);
            let end = x + 5.0 + label.as_str().len() as f32 * 8.0;
            if end <= w {
                digits(
                    out,
                    label.as_str(),
                    x + 5.0,
                    5.0,
                    style.ruler_label(tick.label_alpha),
                );
                next = end + 8.0;
            }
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
        let width = label.as_str().len() as f32 * 8.0;
        if width + 8.0 > area.width {
            continue;
        }
        quad(
            out,
            Rect::new(4.0, y - 15.0, width + 4.0, 14.0),
            faded(style.background, 0.92),
        );
        digits(out, label.as_str(), 6.0, y - 13.0, style.label);
    }
}

// Overlay extraction has no font scope for shaping. Rasterize the numeric
// alphabet as short horizontal runs in logical pixels on both backends.
fn digits(out: &mut DrawList, text: &str, mut x: f32, y: f32, color: Color) {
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
}
