use super::*;
use dopesheet::{
    curve::Interpolation,
    model::{KeyframeType, preview::ReadView},
    view::{VisibleClipFade, VisibleTrackKind, VisibleTrackRow},
};

fn row_alpha(row: &VisibleTrackRow) -> f32 {
    if row.muted || row.inherited_muted || row.solo_dimmed {
        0.42
    } else if row.locked || row.effective_locked {
        0.72
    } else {
        1.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowBand {
    All,
    Scrollable,
    Pinned,
}

impl RowBand {
    #[inline]
    fn matches_row(self, row: &VisibleTrackRow) -> bool {
        match self {
            Self::All => true,
            Self::Scrollable => !row.row_pinned,
            Self::Pinned => row.row_pinned,
        }
    }

    #[inline]
    fn matches_index(self, s: &TimelineViewSnapshot, row_index: u32) -> bool {
        match self {
            Self::All => true,
            Self::Scrollable => row_for_index(s, row_index).is_none_or(|r| !r.row_pinned),
            Self::Pinned => row_for_index(s, row_index).is_some_and(|r| r.row_pinned),
        }
    }
}

fn row_for_index(s: &TimelineViewSnapshot, row_index: u32) -> Option<&VisibleTrackRow> {
    let pinned_len = s
        .sticky_layout()
        .visible_pinned_count()
        .min(s.visible_rows.len());
    let (pinned, scrollable) = s.visible_rows.split_at(pinned_len);
    if let Some(row) = pinned.iter().find(|r| r.row_index == row_index) {
        return Some(row);
    }
    scrollable
        .binary_search_by_key(&row_index, |r| r.row_index)
        .ok()
        .map(|i| &scrollable[i])
}

pub(super) fn rows(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    v: &Viewport2D,
    style: DopesheetStyle,
    band: RowBand,
) {
    for row in &s.visible_rows {
        if !band.matches_row(row) {
            continue;
        }
        let r = Rect::new(0.0, row.row_y_px, v.canvas_px.0, row.height_px);
        if row.kind == VisibleTrackKind::Group {
            quad(out, r, style.header);
        } else if row.row_index % 2 == 1 {
            quad(out, r, style.alternate_row);
        }
        if row.muted || row.inherited_muted || row.solo_dimmed {
            quad(out, r, faded(style.background, 0.35));
        }
        quad(
            out,
            Rect::new(0.0, r.y + r.height - 1.0, r.width, 1.0),
            faded(style.divider, 0.45),
        );
        if row.kind == VisibleTrackKind::Curve || row.kind == VisibleTrackKind::Quat {
            let alpha = row_alpha(row);
            quad(
                out,
                Rect::new(0.0, r.y + 2.0, 3.0, (r.height - 4.0).max(0.0)),
                faded(style.curves[row.color_token as usize % 4], alpha),
            );
        }
        if row.locked || row.effective_locked {
            quad(
                out,
                Rect::new(3.0, r.y + 2.0, 1.5, (r.height - 4.0).max(0.0)),
                faded(style.divider, 0.75),
            );
        }
    }
}

pub(super) fn content(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    style: DopesheetStyle,
    text: &mut TextBrush<'_>,
    band: RowBand,
) {
    // 1. ColorRgba HDR gradient strips.
    for strip in &s.color_ramp_strips {
        if !band.matches_index(s, strip.row_index) {
            continue;
        }
        let alpha = row_for_index(s, strip.row_index).map_or(1.0, row_alpha);
        color_ramp(out, s, strip, style, alpha);
    }

    // 2. DiscreteTrack latched state bands.
    for span in &s.discrete_spans {
        if !band.matches_index(s, span.row_index) {
            continue;
        }
        let alpha = row_for_index(s, span.row_index).map_or(1.0, row_alpha);
        discrete_span(out, s, span, style, alpha, text);
    }

    // 3. Constant hold spans.
    for hold in &s.hold_spans {
        if !band.matches_index(s, hold.row_index) {
            continue;
        }
        let alpha = row_for_index(s, hold.row_index).map_or(1.0, row_alpha);
        let h = (style.key_radius * 0.75).max(2.5);
        quad(
            out,
            Rect::new(
                hold.x0,
                hold.row_y_px - h * 0.5,
                (hold.x1 - hold.x0).max(1.0),
                h,
            ),
            faded(style.hold_span, alpha),
        );
    }

    // 4. Density spans & summaries.
    for span in &s.density_spans {
        if !band.matches_index(s, span.row_index) {
            continue;
        }
        let alpha = row_for_index(s, span.row_index).map_or(1.0, row_alpha);
        let r = style.key_radius * span.normalized_density.sqrt();
        quad(
            out,
            Rect::new(
                span.min_x_px,
                span.row_y_px - r,
                (span.max_x_px - span.min_x_px).max(1.0),
                r * 2.0,
            ),
            faded(style.linear_key, alpha),
        );
    }
    for k in &s.summary_keys {
        if !band.matches_index(s, k.row_index) {
            continue;
        }
        summary(out, k, style.key_radius, style.summary_key);
    }
    for k in &s.dopesheet_keys {
        if !band.matches_index(s, k.row_index) {
            continue;
        }
        let alpha = row_for_index(s, k.row_index).map_or(1.0, row_alpha);
        key_typed(
            out,
            [k.x_px, k.row_y_px],
            k.interpolation,
            k.key_type(),
            false,
            alpha,
            style,
        );
    }
    for (i, row) in s.visible_rows.iter().enumerate() {
        if !band.matches_row(row) {
            continue;
        }
        let alpha = row_alpha(row);
        for m in s.row_markers(i) {
            marker(
                out,
                marker_body(m.x0, m.x1, row.row_y_px, row.height_px),
                faded(style.marker, alpha),
            );
        }
    }
    for c in &s.clips {
        if !band.matches_index(s, c.row_index) {
            continue;
        }
        let alpha = row_for_index(s, c.row_index).map_or(1.0, row_alpha);
        panel(
            out,
            body(c, style),
            faded(style.clip_body, alpha),
            Color::TRANSPARENT,
            0.,
            style.clip_radius,
        );
    }
}

fn color_ramp(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    strip: &dopesheet::view::VisibleColorRampStrip,
    style: DopesheetStyle,
    alpha: f32,
) {
    let start = strip.stop_start as usize;
    let end = start.saturating_add(strip.stop_len as usize);
    let Some(stops) = s.color_ramp_stops.get(start..end) else {
        return;
    };
    if stops.is_empty() {
        return;
    }
    let inset = style.clip_inset.min(strip.height_px * 0.25);
    let top = strip.row_y_px + inset;
    let height = (strip.height_px - 2.0 * inset).max(2.0);
    let span = (strip.x1 - strip.x0).max(0.0);
    if span <= 0.0 {
        return;
    }
    if stops.len() == 1 {
        let [r, g, b, a] = stops[0].rgba;
        let fill = faded(Color::from_srgb8(r, g, b, a), alpha);
        quad(out, Rect::new(strip.x0, top, span, height), fill);
        if stops[0].hdr {
            quad(
                out,
                Rect::new(strip.x0, top, span, 2.0),
                faded(style.selected_key, alpha),
            );
        }
        return;
    }
    for pair in stops.windows(2) {
        let (left, right) = (pair[0], pair[1]);
        let x0 = strip.x0 + left.u_frac.clamp(0.0, 1.0) * span;
        let x1 = strip.x0 + right.u_frac.clamp(0.0, 1.0) * span;
        let w = x1 - x0;
        if w <= 0.0 {
            continue;
        }
        let rgba = [
            ((u16::from(left.rgba[0]) + u16::from(right.rgba[0])) / 2) as u8,
            ((u16::from(left.rgba[1]) + u16::from(right.rgba[1])) / 2) as u8,
            ((u16::from(left.rgba[2]) + u16::from(right.rgba[2])) / 2) as u8,
            ((u16::from(left.rgba[3]) + u16::from(right.rgba[3])) / 2) as u8,
        ];
        quad(
            out,
            Rect::new(x0, top, w, height),
            faded(Color::from_srgb8(rgba[0], rgba[1], rgba[2], rgba[3]), alpha),
        );
        if left.hdr || right.hdr {
            quad(
                out,
                Rect::new(x0, top, w, 2.0),
                faded(style.selected_key, alpha),
            );
        }
    }
    panel(
        out,
        Rect::new(strip.x0, top, span, height),
        Color::TRANSPARENT,
        faded(style.divider, 0.7 * alpha),
        style.border_width,
        2.0,
    );
}

fn discrete_span(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    span: &dopesheet::view::VisibleDiscreteSpan,
    style: DopesheetStyle,
    alpha: f32,
    text: &mut TextBrush<'_>,
) {
    let inset = style.clip_inset.min(span.height_px * 0.22);
    let rect = Rect::new(
        span.x0,
        span.row_y_px + inset,
        (span.x1 - span.x0).max(2.0),
        (span.height_px - 2.0 * inset).max(2.0),
    );
    let accent = style.curves[span.color_token as usize % 4];
    panel(
        out,
        rect,
        faded(style.discrete_band, alpha),
        faded(accent, 0.85 * alpha),
        style.border_width,
        3.0,
    );
    quad(
        out,
        Rect::new(rect.x, rect.y, 2.5, rect.height),
        faded(accent, alpha),
    );
    if rect.width >= 20.0
        && let Some(range) = span.label_range
        && let Some(label) = s.text_pool.slice(range)
        && !label.is_empty()
    {
        clip(out, rect);
        let text_y = rect.y + (rect.height - style.font_size).max(0.0) * 0.5;
        text.draw(
            out,
            label,
            [rect.x + 6.0, text_y],
            faded(style.label, alpha),
            (style.font_size - 0.5).max(9.0),
            Some((rect.width - 8.0).max(0.0)),
        );
        out.push(DrawCmd::PopClip);
    }
}

fn summary(out: &mut DrawList, k: &dopesheet::view::SummaryKeyMarker, r: f32, color: Color) {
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

// Rows sit behind the ruler grid. Clip fills sit below media, outlines above it.
pub(super) fn selection(
    rows: &mut DrawList,
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    frame: &PaintFrame,
    band: RowBand,
) {
    let style = frame.style;
    let width = frame.viewport.canvas_px.0;
    let state = &s.interaction;
    for &i in &state.selected_rows {
        let row = &s.visible_rows[i as usize];
        if !band.matches_row(row) {
            continue;
        }
        quad(
            rows,
            Rect::new(3., row.row_y_px, width - 3., row.height_px - 1.),
            style.selected_row,
        );
        quad(
            rows,
            Rect::new(0., row.row_y_px, width, 2.),
            style.selected_key,
        );
    }
    for coverage in &state.summary_selections {
        if coverage.any_selected {
            let k = &s.summary_keys[coverage.summary_index as usize];
            if !band.matches_index(s, k.row_index) {
                continue;
            }
            let r = style.key_radius * if coverage.all_selected { 1. } else { 0.65 };
            summary(out, k, r, style.selected_key);
        }
    }
    for &i in &state.selected_dopesheet_keys {
        if !band.matches_index(s, s.dopesheet_keys[i as usize].row_index) {
            continue;
        }
        highlight_key(out, s, i, style);
    }
    for &i in &state.selected_markers {
        if !band.matches_index(s, s.markers[i as usize].row_index) {
            continue;
        }
        highlight_marker(out, s, i, style);
    }
    for &i in &state.selected_clips {
        let c = &s.clips[i as usize];
        if !band.matches_index(s, c.row_index) {
            continue;
        }
        panel(
            out,
            body(c, style),
            style.clip_selected,
            Color::TRANSPARENT,
            0.,
            style.clip_radius,
        );
    }
}

pub(super) fn selected_clip_outlines(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    style: DopesheetStyle,
    band: RowBand,
) {
    for &i in &s.interaction.selected_clips {
        let c = &s.clips[i as usize];
        if !band.matches_index(s, c.row_index) {
            continue;
        }
        clip_outline(out, c, style);
    }
}

fn highlight_marker(out: &mut DrawList, s: &TimelineViewSnapshot, i: u32, style: DopesheetStyle) {
    let m = &s.markers[i as usize];
    let Some(row) = row_for_index(s, m.row_index) else {
        return;
    };
    let rect = marker_body(m.x0, m.x1, m.row_y, row.height_px);
    marker(out, rect, style.selected_key);
    if !m.range.is_empty() {
        quad(
            out,
            Rect::new(m.x1 - 2., rect.y, 2., rect.height),
            style.selected_key,
        );
    }
}

fn highlight_key(out: &mut DrawList, s: &TimelineViewSnapshot, i: u32, style: DopesheetStyle) {
    let k = &s.dopesheet_keys[i as usize];
    key_typed(
        out,
        [k.x_px, k.row_y_px],
        k.interpolation,
        k.key_type(),
        true,
        1.0,
        style,
    );
}

pub(super) fn controls(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    style: DopesheetStyle,
    band: RowBand,
) {
    let state = &s.interaction;
    let hover = state.hovered_indices;
    if let Some(i) = hover.dopesheet_key
        && !state.is_dopesheet_key_selected(i as usize)
        && band.matches_index(s, s.dopesheet_keys[i as usize].row_index)
    {
        highlight_key(out, s, i, style);
    }
    if let Some(i) = hover.marker
        && !state.is_marker_selected(i as usize)
        && band.matches_index(s, s.markers[i as usize].row_index)
    {
        highlight_marker(out, s, i, style);
    }
    if let Some(dopesheet::HoverTarget::MarkerEdge { is_end, .. }) = state.hovered
        && let Some(i) = hover.marker
    {
        let m = &s.markers[i as usize];
        if band.matches_index(s, m.row_index)
            && let Some(row) = row_for_index(s, m.row_index)
        {
            let rect = marker_body(m.x0, m.x1, m.row_y, row.height_px);
            let edge_x = if is_end { m.x1 - 2.0 } else { m.x0 };
            quad(
                out,
                Rect::new(edge_x, rect.y, 3.0, rect.height),
                style.selected_key,
            );
        }
    }
    if let Some(i) = hover.clip.filter(|&i| !state.is_clip_selected(i as usize)) {
        let c = &s.clips[i as usize];
        if band.matches_index(s, c.row_index) {
            clip_outline(out, c, style);
        }
    }
    if let Some(dopesheet::HoverTarget::ClipFadeHandle { side, .. }) = state.hovered
        && let Some(i) = hover.clip
    {
        let c = &s.clips[i as usize];
        if band.matches_index(s, c.row_index) {
            let fade = match side {
                dopesheet::nle::FadeSide::Incoming => c.fade_in,
                dopesheet::nle::FadeSide::Outgoing => c.fade_out,
            };
            if let Some(fade) = fade.filter(|f| f.handle_visible) {
                let r_clip = body(c, style);
                let hr = style.handle_radius * 1.25;
                panel(
                    out,
                    Rect::new(fade.handle_x - hr, r_clip.y - hr * 0.5, hr * 2.0, hr * 2.0),
                    style.selected_key,
                    style.key_stroke,
                    style.border_width,
                    hr,
                );
            }
        }
    }
    if let Some(dopesheet::HoverTarget::ClipWarpKey {
        clip_id, key_id, ..
    }) = state.hovered
        && let Some(c) = s.clips.iter().find(|c| c.clip_id == clip_id)
        && band.matches_index(s, c.row_index)
        && let Some(pt) = s
            .clip_warp_points
            .iter()
            .find(|p| p.clip_id == clip_id && p.key_id == key_id)
    {
        let r_clip = body(c, style);
        if valid(r_clip) {
            let y = r_clip.y + (1.0 - pt.y_norm.clamp(0.0, 1.0)) * r_clip.height;
            let hr = (style.handle_radius * 1.2).max(3.0);
            panel(
                out,
                Rect::new(pt.x_px - hr, y - hr, hr * 2.0, hr * 2.0),
                style.selected_key,
                style.key_stroke,
                style.border_width,
                hr,
            );
        }
    }
    if let Some(dopesheet::HoverTarget::Row { .. }) = state.hovered
        && let Some(i) = hover.row
    {
        let row = &s.visible_rows[i as usize];
        if band.matches_row(row) {
            quad(
                out,
                Rect::new(0., row.row_y_px, 3., row.height_px),
                style.selected_key,
            );
        }
    }
}

pub(super) fn clip_outline(out: &mut DrawList, clip: &VisibleClip, style: DopesheetStyle) {
    panel(
        out,
        body(clip, style),
        Color::TRANSPARENT,
        style.selected_key,
        style.border_width,
        style.clip_radius,
    );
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

pub(super) fn key_typed(
    out: &mut DrawList,
    [x, y]: [f32; 2],
    kind: Interpolation,
    key_type: KeyframeType,
    active: bool,
    alpha: f32,
    style: DopesheetStyle,
) {
    let (base_fill, scale, diamond_shape, round, hollow) = match key_type {
        KeyframeType::Keyframe => {
            let (fill, round) = match kind {
                Interpolation::Linear => (style.linear_key, false),
                Interpolation::Constant => (style.stepped_key, false),
                Interpolation::CubicBezier | Interpolation::Easing(_) => (style.bezier_key, true),
            };
            (fill, 1.0, kind == Interpolation::Linear, round, false)
        }
        KeyframeType::Breakdown => (style.breakdown_key, 0.82, false, true, false),
        KeyframeType::Extreme => (style.extreme_key, 1.18, true, false, false),
        KeyframeType::Jitter => (style.jitter_key, 0.76, true, false, false),
        KeyframeType::MovingHold => (style.moving_hold_key, 0.96, false, false, true),
    };
    let r = style.key_radius * scale * if active { 1.3 } else { 1.0 };
    let fill = faded(
        if active {
            style.selected_key
        } else {
            base_fill
        },
        alpha,
    );
    let stroke = faded(style.key_stroke, alpha);
    if diamond_shape {
        let diamond = |d: f32| [[x - d, y], [x, y - d], [x + d, y], [x, y + d]];
        polygon(out, &diamond(r * 1.3), stroke);
        polygon(out, &diamond((r - style.border_width).max(0.0) * 1.3), fill);
    } else {
        panel(
            out,
            Rect::new(x - r, y - r, 2.0 * r, 2.0 * r),
            fill,
            stroke,
            style.border_width,
            if round { r } else { 0.0 },
        );
        if hollow && r > 2.5 {
            let inner = (r * 0.42).max(1.0);
            quad(
                out,
                Rect::new(x - inner, y - inner, inner * 2.0, inner * 2.0),
                stroke,
            );
        }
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
    band: RowBand,
) {
    for c in &s.clips {
        if !band.matches_index(s, c.row_index) {
            continue;
        }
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

fn clip_fade(
    out: &mut DrawList,
    clip_rect: Rect,
    fade: VisibleClipFade,
    incoming: bool,
    style: DopesheetStyle,
    gpu: DopesheetGpuConfig,
) {
    let w = fade.x1 - fade.x0;
    if w <= 0.5 || clip_rect.height <= 2.0 {
        return;
    }
    const STEPS: usize = 8;
    let mut pts = [[0.0f32; 2]; STEPS + 1];
    let dur = fade.envelope.duration.0 as f64;
    let start = fade.envelope.start.0 as f64;
    for (idx, pt) in pts.iter_mut().enumerate() {
        let frac = idx as f32 / STEPS as f32;
        let x = fade.x0 + frac * w;
        let local_frac = if incoming { frac } else { 1.0 - frac };
        let local_tick = dopesheet::TickReal::try_from_f64(start + f64::from(local_frac) * dur)
            .unwrap_or_default();
        let gain = fade.envelope.evaluate_progress(local_tick) as f32;
        let y = clip_rect.y + (1.0 - gain.clamp(0.0, 1.0)) * clip_rect.height;
        *pt = [x, y];
    }
    // Shade the attenuated wedge above the fade curve.
    let corner_x = if incoming { fade.x0 } else { fade.x1 };
    let mut poly = [[0.0f32; 2]; STEPS + 2];
    poly[..=STEPS].copy_from_slice(&pts);
    poly[STEPS + 1] = [corner_x, clip_rect.y];
    polygon(out, &poly, style.clip_fade_fill);
    let stroke = Stroke::new(1.5, style.clip_fade_edge);
    if !gpu.polyline(out, &pts, stroke) {
        Painter2D::emit_segments(out, pts.windows(2).map(|p| [p[0], p[1]]), stroke);
    }
    if fade.handle_visible {
        let hr = (style.handle_radius * 0.9).max(2.5);
        panel(
            out,
            Rect::new(fade.handle_x - hr, clip_rect.y + 1.0, hr * 2.0, hr * 2.0),
            style.clip_fade_edge,
            style.key_stroke,
            style.border_width,
            hr,
        );
    }
}

pub(super) fn details(
    out: &mut DrawList,
    s: &TimelineViewSnapshot,
    style: DopesheetStyle,
    gpu: DopesheetGpuConfig,
    band: RowBand,
) {
    for c in &s.clips {
        if !band.matches_index(s, c.row_index) {
            continue;
        }
        let r = body(c, style);
        if !valid(r) {
            continue;
        }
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
        if let Some(fade_in) = c.fade_in {
            clip_fade(out, r, fade_in, true, style, gpu);
        }
        if let Some(fade_out) = c.fade_out {
            clip_fade(out, r, fade_out, false, style, gpu);
        }
        out.push(DrawCmd::PopClip);
        panel(
            out,
            r,
            Color::TRANSPARENT,
            style.clip_border,
            style.border_width,
            style.clip_radius,
        );
    }
    // On-clip TimeWarp speed-ramp overlay knots.
    if !s.clip_warp_points.is_empty() {
        for group in s.clip_warp_points.chunk_by(|a, b| a.clip_id == b.clip_id) {
            let Some(clip_item) = s.clips.iter().find(|c| c.clip_id == group[0].clip_id) else {
                continue;
            };
            if !band.matches_index(s, clip_item.row_index) {
                continue;
            }
            let r = body(clip_item, style);
            if !valid(r) {
                continue;
            }
            clip(out, r);
            let mut prev: Option<[f32; 2]> = None;
            for pt in group {
                let y = r.y + (1.0 - pt.y_norm.clamp(0.0, 1.0)) * r.height;
                let cur = [pt.x_px, y];
                if let Some(p) = prev {
                    gpu.line(out, p, cur, style.warp_badge, 1.5);
                }
                let kr = (style.handle_radius * 0.85).max(2.5);
                panel(
                    out,
                    Rect::new(cur[0] - kr, cur[1] - kr, kr * 2.0, kr * 2.0),
                    style.warp_badge,
                    style.key_stroke,
                    style.border_width,
                    kr,
                );
                prev = Some(cur);
            }
            out.push(DrawCmd::PopClip);
        }
    }
    for f in &s.crossfades {
        if !band.matches_index(s, f.row_index) {
            continue;
        }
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
    band: RowBand,
) {
    for g in &s.ripple_ghosts_px {
        if !band.matches_index(s, g.row_index) {
            continue;
        }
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
    for gk in &s.ghost_keys {
        if let Some(row_idx) = gk.row_index
            && !band.matches_index(s, row_idx)
        {
            continue;
        }
        if let Some(y) = gk.sheet_y_px {
            let (interp, key_type) = doc
                .curve_track(gk.track_id)
                .ok()
                .and_then(|track| {
                    Some((
                        track.key(gk.key_id)?.tangent.interpolation,
                        track.key_type(gk.key_id),
                    ))
                })
                .unwrap_or((Interpolation::Linear, KeyframeType::Keyframe));
            key_typed(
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
    if preview(s) {
        // The leased projection already contains the destination. Retain a
        // translucent reference at the committed position during the gesture
        // and highlight the destination with a live halo.
        let has_engine_ghosts = !s.ghost_keys.is_empty();
        for k in &s.dopesheet_keys {
            if !band.matches_index(s, k.row_index) {
                continue;
            }
            if let Some((old, key_type)) = doc.curve_track(k.track_id).ok().and_then(|track| {
                let old = track.key(k.key_id)?;
                Some((old, track.key_type(k.key_id)))
            }) && old.tick != k.tick
            {
                if !has_engine_ghosts {
                    let x = v.tick_to_x_f64(old.tick.into()) as f32;
                    key_typed(
                        out,
                        [x, k.row_y_px],
                        old.tangent.interpolation,
                        key_type,
                        true,
                        1.0,
                        DopesheetStyle {
                            selected_key: style.ghost,
                            ..style
                        },
                    );
                }
                halo(out, [k.x_px, k.row_y_px], style);
            }
        }
        for (i, row) in s.visible_rows.iter().enumerate() {
            if !band.matches_row(row) {
                continue;
            }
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
