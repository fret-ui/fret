//! Viewport-clipped, zero-steady-state-allocation painting for [`TextDecorationOverlay`].
//!
//! Built directly over `CachedTextLayout`'s retained `entry.glyphs` via a lazily cached
//! [`OverlayGlyphMap`] so `max_lines`, `TextOverflow::Ellipsis` / `MiddleEllipsis`, rich text
//! (`entry.runs`), `TextDecoration`, `AfterShaping` reveal, `TextEffect` / `TextModifierRange`
//! global glyph indices, and indivisible ligature/combining `VisualGroup`s all share one source
//! of truth with `0 B` steady-state allocations.

#[cfg(test)]
use std::cell::Cell;
use std::ops::Range;

use fret_render::{
    BorderWidths, ClipBox, ClipShape, Color, Corners, DrawCmd, DrawList, GlyphRunFlags, QuadPaint,
    Rect,
};
use parley::{
    Affinity, Cursor,
    layout::{Line, PositionedLayoutItem},
};
use smallvec::SmallVec;

use super::{CachedTextLayout, TextShaper, WidthKey, run_paint::GlyphPaint};
use crate::{
    NodeId, UiTree,
    spatial::ProjectedBox,
    text::{
        Brush, MarkDecoration, TextDecorationOverlay, TextDecorationStyle, TextLayout,
        geometry::DisplayMap,
        paint_mark, positive_or,
        typography::{VisualGroup, display_lines, visual_groups},
    },
};

#[cfg(test)]
thread_local! {
    static LAST_VISITED_LINES: Cell<usize> = const { Cell::new(0) };
    static LAST_MARK_CHECKS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_overlay_paint_counters() {
    LAST_VISITED_LINES.set(0);
    LAST_MARK_CHECKS.set(0);
}

#[cfg(test)]
pub(crate) fn last_overlay_paint_counters() -> (usize, usize) {
    (LAST_VISITED_LINES.get(), LAST_MARK_CHECKS.get())
}

#[inline]
fn record_visited_lines(count: usize) {
    #[cfg(test)]
    LAST_VISITED_LINES.set(LAST_VISITED_LINES.get() + count);
    #[cfg(not(test))]
    let _ = count;
}

#[inline]
fn record_mark_check() {
    #[cfg(test)]
    LAST_MARK_CHECKS.set(LAST_MARK_CHECKS.get() + 1);
}

/// Cached mapping from retained display lines & indivisible `VisualGroup`s into `entry.glyphs`.
///
/// Allocated lazily ONLY on text nodes that actually carry a [`TextDecorationOverlay`] (`0 B/node`
/// for undecorated text nodes) and reused across overlay updates and scrolls (`0 B` steady-state).
#[derive(Debug, Default)]
pub(super) struct OverlayGlyphMap {
    pub(super) lines: Vec<OverlayLineSpan>,
    pub(super) groups: Vec<OverlayGroup>,
}

impl OverlayGlyphMap {
    pub(super) fn estimated_bytes(&self) -> usize {
        size_of::<Self>()
            + self.lines.capacity() * size_of::<OverlayLineSpan>()
            + self.groups.capacity() * size_of::<OverlayGroup>()
    }
}

#[derive(Debug)]
pub(super) struct OverlayLineSpan {
    pub(super) line_index: usize,
    pub(super) source: Range<usize>,
    /// Logical `[top, bottom]` of the line box relative to `origin[1]`.
    pub(super) block_y: [f32; 2],
    /// Logical `[top, bottom]` of the content box relative to `origin[1]`.
    pub(super) content_y: [f32; 2],
    /// Logical underline top coordinate relative to `origin[1]`.
    pub(super) underline_y: f32,
    pub(super) default_underline_thick: f32,
    /// Slice in [`OverlayGlyphMap::groups`].
    pub(super) groups: Range<usize>,
    /// Global glyph index range in `CachedTextLayout::glyphs`.
    pub(super) glyphs: Range<usize>,
    /// When the line was elided, the physical inline X ranges and `dx` shifts of its two retained parts.
    pub(super) elided_parts: Option<[(Range<f32>, f32); 2]>,
    /// True when `groups` have monotonically non-decreasing `source.start` and `source.end`.
    pub(super) source_monotonic: bool,
}

#[derive(Debug)]
pub(super) struct OverlayGroup {
    /// Global glyph index range in `CachedTextLayout::glyphs`.
    pub(super) glyphs: Range<usize>,
    /// Half-open UTF-8 source byte range of this indivisible cluster/ligature group.
    pub(super) source: Range<usize>,
    /// Logical X extent relative to `origin[0]` (already includes elision `part.dx`).
    pub(super) x: Range<f32>,
}

#[inline]
fn map_to_source(range: Range<usize>, map: Option<&DisplayMap>) -> Range<usize> {
    map.map_or(range.clone(), |map| {
        map.source_byte(range.start)..map.source_end(range.end)
    })
}

/// Rebuilds `entry.overlay_map` in place from the exact same `display_lines` pass used by `shape`.
///
/// Preserves backing `Vec` capacities and never triggers Parley reshaping.
pub(super) fn rebuild_overlay_map(
    entry: &mut CachedTextLayout,
    width: WidthKey,
    preserve_text: bool,
) {
    let scale = entry.scale();
    let display_map = entry.map.as_deref();
    let editor_line = entry.editor_line(&entry.layout);
    let (limit, ellipsis) = if preserve_text {
        (None, None)
    } else {
        (entry.style.max_lines, entry.ellipsis.as_deref())
    };

    let overlay_map = entry.overlay_map.get_or_insert_with(Default::default);
    overlay_map.lines.clear();
    overlay_map.groups.clear();

    let mut glyph_cursor = 0usize;
    let mut raw_groups = SmallVec::<[VisualGroup; 32]>::new();

    for (line_index, (line, cut)) in display_lines(
        &entry.layout,
        (&entry.text, display_map),
        limit,
        width.map(f32::from_bits),
        ellipsis.map(TextLayout::width),
        entry.style.text_overflow,
    )
    .enumerate()
    {
        let line_glyph_start = glyph_cursor;
        let group_start = overlay_map.groups.len();
        let metrics = line.metrics();
        let baseline = editor_line.map_or(metrics.baseline, |l| l.baseline);
        let block = editor_line.map_or(
            [
                metrics.content_block_min_coord,
                metrics.content_block_max_coord,
            ],
            |l| l.content_vertical,
        );
        let first_metrics = line.items().find_map(|item| match item {
            PositionedLayoutItem::GlyphRun(run) => Some(run.run().font_metrics()),
            PositionedLayoutItem::InlineBox(_) => None,
        });
        let (default_offset_px, default_thick_px) = first_metrics
            .map_or((2.0 * scale, scale), |m| {
                (-m.underline_offset, positive_or(m.underline_size, scale))
            });

        let elided_parts = if let Some(cut) = cut {
            raw_groups.clear();
            raw_groups.extend(visual_groups(line));
            let marker_count = cut.marker_x.and_then(|_| {
                let marker_line = ellipsis?.get(0)?;
                marker_line.items().find_map(|item| match item {
                    PositionedLayoutItem::GlyphRun(run) => Some(run.glyphs().count()),
                    PositionedLayoutItem::InlineBox(_) => None,
                })
            });
            for (part_idx, part) in cut.parts.iter().enumerate() {
                if part_idx == 1
                    && let Some(mc) = marker_count
                {
                    glyph_cursor += mc;
                }
                if part.glyphs.is_empty() {
                    continue;
                }
                let part_global_start = glyph_cursor;
                let mut prior = 0usize;
                let mut part_emitted = 0usize;
                for item in line.items() {
                    let PositionedLayoutItem::GlyphRun(run) = item else {
                        continue;
                    };
                    let count = run.glyphs().count();
                    part_emitted += part.glyph_range(prior, count).len();
                    prior += count;
                }
                for g in &raw_groups {
                    if !g.glyphs.is_empty()
                        && g.glyphs.end > part.glyphs.start
                        && g.glyphs.start < part.glyphs.end
                    {
                        let lo = g.glyphs.start.max(part.glyphs.start);
                        let hi = g.glyphs.end.min(part.glyphs.end);
                        let g_lo = part_global_start + (lo - part.glyphs.start).min(part_emitted);
                        let g_hi = part_global_start + (hi - part.glyphs.start).min(part_emitted);
                        overlay_map.groups.push(OverlayGroup {
                            glyphs: g_lo..g_hi,
                            source: map_to_source(g.text.clone(), display_map),
                            x: (g.x.start + part.dx) / scale..(g.x.end + part.dx) / scale,
                        });
                    }
                }
                glyph_cursor += part_emitted;
            }
            Some([
                (cut.parts[0].inline.clone(), cut.parts[0].dx),
                (cut.parts[1].inline.clone(), cut.parts[1].dx),
            ])
        } else {
            let mut line_glyphs = 0usize;
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(run) = item {
                    line_glyphs += run.glyphs().count();
                }
            }
            for g in visual_groups(line) {
                let g_lo = line_glyph_start + g.glyphs.start.min(line_glyphs);
                let g_hi = line_glyph_start + g.glyphs.end.min(line_glyphs);
                overlay_map.groups.push(OverlayGroup {
                    glyphs: g_lo..g_hi,
                    source: map_to_source(g.text, display_map),
                    x: g.x.start / scale..g.x.end / scale,
                });
            }
            glyph_cursor += line_glyphs;
            None
        };

        let group_end = overlay_map.groups.len();
        let line_groups = &overlay_map.groups[group_start..group_end];
        let source_monotonic = line_groups
            .windows(2)
            .all(|w| w[0].source.start <= w[1].source.start && w[0].source.end <= w[1].source.end);

        overlay_map.lines.push(OverlayLineSpan {
            line_index,
            source: map_to_source(line.text_range(), display_map),
            block_y: [
                metrics.block_min_coord / scale,
                metrics.block_max_coord / scale,
            ],
            content_y: [block[0] / scale, block[1] / scale],
            underline_y: (baseline + default_offset_px) / scale,
            default_underline_thick: (default_thick_px / scale).max(1.0),
            groups: group_start..group_end,
            glyphs: line_glyph_start..glyph_cursor,
            elided_parts,
            source_monotonic,
        });
    }
    debug_assert_eq!(
        glyph_cursor,
        entry.glyphs.len(),
        "OverlayGlyphMap glyph cursor drifted from CachedTextLayout::glyphs"
    );
    entry.overlay_map_valid = true;
}

/// Intersects `visible` (in text-local paint coordinates) with ancestor clips (such as scroll
/// viewports) converted into the text node's plane (`0 B` allocation).
pub(super) fn ancestor_clip_in_text_plane(
    tree: &UiTree,
    root: NodeId,
    id: NodeId,
    visible: Rect,
    sample: Option<ProjectedBox>,
) -> Option<Rect> {
    let Some(sample) = sample else {
        return Some(visible);
    };
    if tree.parent(root).is_some()
        && tree.ancestors(root).skip(1).any(|ancestor| {
            tree.styles.box_clip_path(ancestor).is_some()
                || tree.styles.clip_axes(ancestor) != [false; 2]
        })
    {
        // When extracting a sub-root whose own parent clips in the full tree, stay conservative
        // rather than applying clips from outside `root`.
        return Some(visible);
    }
    tree.clip_in_plane(id, visible, Some(sample.space.world.homography()))
}

/// Binary-searches [`OverlayGlyphMap::lines`] for the visible line range intersecting `visible`
/// (`O(log L)`, `0 B` allocation).
pub(super) fn visible_overlay_lines(
    map: &OverlayGlyphMap,
    visible: Option<Rect>,
    origin: [f32; 2],
) -> Range<usize> {
    let Some(visible) = visible else {
        return 0..0;
    };
    if map.lines.is_empty() || visible.width <= 0.0 || visible.height <= 0.0 {
        return 0..0;
    }
    let clip_top = visible.y - origin[1];
    let clip_bottom = visible.y + visible.height - origin[1];
    let first = map.lines.partition_point(|line| line.block_y[1] < clip_top);
    let end = first + map.lines[first..].partition_point(|line| line.block_y[0] <= clip_bottom);
    record_visited_lines(end - first);
    first..end
}

#[inline]
fn logical_line_start(text: &str, byte_offset: usize) -> usize {
    let pos = byte_offset.min(text.len());
    text.as_bytes()[..pos]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |idx| idx + 1)
}

#[inline]
fn resolve_logical_line(text: &str, byte_offset: usize, byte_end: Option<usize>) -> Range<usize> {
    let len = text.len();
    let start = byte_offset.min(len);
    if let Some(end) = byte_end {
        return start..end.clamp(start, len);
    }
    if start == len && text.ends_with('\n') {
        return len..len;
    }
    let line_start = logical_line_start(text, start);
    let line_end = text.as_bytes()[start..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(len, |rel| start + rel + 1);
    line_start..line_end
}

#[inline]
fn visual_line_matches_logical(v_src: &Range<usize>, logical: &Range<usize>) -> bool {
    if v_src.start < v_src.end {
        logical.start < logical.end && v_src.start < logical.end && v_src.end > logical.start
    } else {
        // Empty visual line at `v_src.start`: matches ONLY the logical line starting here
        // (covers `\n` / `\r\n` empty middle lines and trailing EOF empty lines cleanly).
        v_src.start == logical.start
    }
}

/// Paints full-width logical line backgrounds and unbroken left-edge gutter accents across all
/// visible soft-wrapped visual continuations of each decorated logical line.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_overlay_lines(
    entry: &CachedTextLayout,
    map: &OverlayGlyphMap,
    vis_lines: Range<usize>,
    overlay: &TextDecorationOverlay,
    band_x: [f32; 2],
    origin: [f32; 2],
    opacity: f32,
    out: &mut DrawList,
) {
    let dec_lines = overlay.lines();
    if dec_lines.is_empty() || vis_lines.is_empty() || opacity <= 0.0 {
        return;
    }
    let visible = &map.lines[vis_lines];
    let vis_logical_start = logical_line_start(&entry.text, visible[0].source.start);
    let vis_last_src = visible[visible.len() - 1].source.end;
    let [band_left, band_width] = band_x;

    let mut cursor = dec_lines
        .partition_point(|dec| dec.byte_end.unwrap_or(dec.byte_offset) < vis_logical_start);
    while let Some(dec) = dec_lines.get(cursor) {
        if dec.byte_offset > vis_last_src {
            break;
        }
        let logical = resolve_logical_line(&entry.text, dec.byte_offset, dec.byte_end);
        // Binary-search the first visible visual line that could belong to `logical`.
        let first_v = visible.partition_point(|v| {
            if v.source.start < v.source.end {
                v.source.end <= logical.start
            } else {
                v.source.start < logical.start
            }
        });
        let mut band_y: Option<(f32, f32)> = None;
        for v in &visible[first_v..] {
            if v.source.start > logical.end
                || (v.source.start == logical.end && logical.start < logical.end)
            {
                break;
            }
            if visual_line_matches_logical(&v.source, &logical) {
                band_y = Some(match band_y {
                    Some((top, bot)) => (top.min(v.block_y[0]), bot.max(v.block_y[1])),
                    None => (v.block_y[0], v.block_y[1]),
                });
            }
        }
        if let Some((top_rel, bot_rel)) = band_y {
            let top = origin[1] + top_rel;
            let height = bot_rel - top_rel;
            if height > 0.0 {
                if let Some(bg) = dec.background.filter(|c| c.a > 0.0) {
                    paint_mark(
                        out,
                        Rect::new(band_left, top, band_width, height),
                        bg.modulate_alpha(opacity),
                    );
                }
                if let Some(accent) = dec.gutter_accent.filter(|c| c.a > 0.0) {
                    let accent_w = dec.resolved_accent_width().min(band_width.max(0.0));
                    if accent_w > 0.0 {
                        paint_mark(
                            out,
                            Rect::new(band_left, top, accent_w, height),
                            accent.modulate_alpha(opacity),
                        );
                    }
                }
            }
        }
        cursor += 1;
    }
}

/// Paints overlay mark backgrounds behind selection and glyphs using indivisible `OverlayGroup`s
/// with a monotonic `O(G + M)` sweep-line on LTR lines (`0 B` steady-state).
pub(super) fn paint_overlay_mark_backgrounds(
    map: &OverlayGlyphMap,
    vis_lines: Range<usize>,
    overlay: &TextDecorationOverlay,
    origin: [f32; 2],
    opacity: f32,
    active_marks: &mut Vec<usize>,
    out: &mut DrawList,
) {
    if !overlay.has_background_marks() || vis_lines.is_empty() || opacity <= 0.0 {
        return;
    }
    let marks = overlay.marks();
    for line in &map.lines[vis_lines] {
        let h = line.content_y[1] - line.content_y[0];
        if h <= 0.0 || line.groups.is_empty() {
            continue;
        }
        let y = origin[1] + line.content_y[0];
        let first_mark = overlay.first_overlapping_mark(line.source.start);
        if first_mark >= marks.len() || marks[first_mark].range.start >= line.source.end {
            continue;
        }
        let line_groups = &map.groups[line.groups.clone()];
        let mut active_rect: Option<(f32, f32, Color)> = None;

        if line.source_monotonic {
            active_marks.clear();
            let mut mark_idx = first_mark;
            for group in line_groups {
                active_marks.retain(|&idx| marks[idx].range.end > group.source.start);
                while let Some(mark) = marks.get(mark_idx) {
                    if mark.range.start >= group.source.end {
                        break;
                    }
                    record_mark_check();
                    if mark.range.end > group.source.start
                        && mark.background.is_some_and(|c| c.a > 0.0)
                    {
                        active_marks.push(mark_idx);
                    }
                    mark_idx += 1;
                }
                let bg = active_marks
                    .last()
                    .and_then(|&idx| marks[idx].background.filter(|c| c.a > 0.0));
                emit_or_merge_bg(
                    &mut active_rect,
                    group.x.start,
                    group.x.end,
                    bg,
                    origin[0],
                    y,
                    h,
                    opacity,
                    out,
                );
            }
        } else {
            let line_marks = &marks[first_mark..];
            for group in line_groups {
                let bg = resolve_background_scan(line_marks, &group.source, line.source.end);
                emit_or_merge_bg(
                    &mut active_rect,
                    group.x.start,
                    group.x.end,
                    bg,
                    origin[0],
                    y,
                    h,
                    opacity,
                    out,
                );
            }
        }
        if let Some((a0, a1, col)) = active_rect
            && a1 > a0
        {
            paint_mark(
                out,
                Rect::new(a0, y, a1 - a0, h),
                col.modulate_alpha(opacity),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn emit_or_merge_bg(
    active: &mut Option<(f32, f32, Color)>,
    gx0: f32,
    gx1: f32,
    bg: Option<Color>,
    origin_x: f32,
    y: f32,
    h: f32,
    opacity: f32,
    out: &mut DrawList,
) {
    let x0 = origin_x + gx0;
    let x1 = origin_x + gx1;
    match (*active, bg) {
        (Some((a0, a1, col)), Some(next)) if col == next && (x0 - a1).abs() <= 0.5 => {
            *active = Some((a0.min(x0), a1.max(x1), col));
        }
        (prev, next) => {
            if let Some((a0, a1, col)) = prev
                && a1 > a0
            {
                paint_mark(
                    out,
                    Rect::new(a0, y, a1 - a0, h),
                    col.modulate_alpha(opacity),
                );
            }
            *active = next.map(|col| (x0, x1, col));
        }
    }
}

/// Paints retained glyphs in `sub_range` (global indices into `entry.glyphs`), splitting contiguous
/// color runs by overlay `MarkDecoration::foreground` over indivisible `OverlayGroup`s while
/// preserving global glyph indices for `TextEffect` / `TextModifierRange`, `Ellipsis` /
/// `MiddleEllipsis` markers, rich text precedence (`overlay > rich > base`), and `AfterShaping`.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_glyph_range_with_overlay_fg(
    entry: &CachedTextLayout,
    map: &OverlayGlyphMap,
    vis_lines: Range<usize>,
    sub_range: Range<usize>,
    base_color: Color,
    overlay: &TextDecorationOverlay,
    active_marks: &mut Vec<usize>,
    glyph_paint: &GlyphPaint<'_>,
    out: &mut DrawList,
) {
    if sub_range.is_empty() || vis_lines.is_empty() {
        return;
    }
    let visible = &map.lines[vis_lines];
    let first_line = visible.partition_point(|line| line.glyphs.end <= sub_range.start);
    let marks = overlay.marks();
    let mut pending: Option<(usize, usize, Color)> = None;
    let mut flush_segment = |start: usize, end: usize, color: Color| {
        if start >= end {
            return;
        }
        match pending {
            Some((ps, pe, pc)) if pc == color && pe == start => {
                pending = Some((ps, end, pc));
            }
            Some((ps, pe, pc)) => {
                glyph_paint.paint(out, &entry.glyphs, ps..pe, pc);
                pending = Some((start, end, color));
            }
            None => {
                pending = Some((start, end, color));
            }
        }
    };

    let mut cursor = sub_range.start;
    for line in &visible[first_line..] {
        if line.glyphs.start >= sub_range.end {
            break;
        }
        let line_end = line.glyphs.end.min(sub_range.end);
        let first_mark = overlay.first_overlapping_mark(line.source.start);
        let line_has_marks =
            first_mark < marks.len() && marks[first_mark].range.start < line.source.end;
        if !line_has_marks || line.groups.is_empty() {
            if cursor < line_end {
                flush_segment(cursor, line_end, base_color);
                cursor = line_end;
            }
            continue;
        }
        let line_groups = &map.groups[line.groups.clone()];
        let first_group = line_groups.partition_point(|g| g.glyphs.end <= cursor);

        if line.source_monotonic {
            active_marks.clear();
            let mut mark_idx = line_groups.get(first_group).map_or(first_mark, |g| {
                overlay.first_overlapping_mark(g.source.start)
            });
            for group in &line_groups[first_group..] {
                if group.glyphs.start >= line_end {
                    break;
                }
                let g_lo = group.glyphs.start.max(cursor);
                let g_hi = group.glyphs.end.min(line_end);
                if g_lo > cursor {
                    // Unmapped glyphs (e.g. ellipsis marker) inherit `base_color`.
                    flush_segment(cursor, g_lo, base_color);
                    cursor = g_lo;
                }
                active_marks.retain(|&idx| marks[idx].range.end > group.source.start);
                while let Some(mark) = marks.get(mark_idx) {
                    if mark.range.start >= group.source.end {
                        break;
                    }
                    record_mark_check();
                    if mark.range.end > group.source.start && mark.foreground.is_some() {
                        active_marks.push(mark_idx);
                    }
                    mark_idx += 1;
                }
                let color = active_marks
                    .last()
                    .and_then(|&idx| marks[idx].foreground)
                    .unwrap_or(base_color);
                if g_hi > cursor {
                    flush_segment(cursor, g_hi, color);
                    cursor = g_hi;
                }
            }
        } else {
            let line_marks = &marks[first_mark..];
            for group in &line_groups[first_group..] {
                if group.glyphs.start >= line_end {
                    break;
                }
                let g_lo = group.glyphs.start.max(cursor);
                let g_hi = group.glyphs.end.min(line_end);
                if g_lo > cursor {
                    flush_segment(cursor, g_lo, base_color);
                    cursor = g_lo;
                }
                let color = resolve_foreground_scan(line_marks, &group.source, base_color);
                if g_hi > cursor {
                    flush_segment(cursor, g_hi, color);
                    cursor = g_hi;
                }
            }
        }
        if cursor < line_end {
            flush_segment(cursor, line_end, base_color);
            cursor = line_end;
        }
    }
    if cursor < sub_range.end {
        flush_segment(cursor, sub_range.end, base_color);
    }
    if let Some((ps, pe, pc)) = pending {
        glyph_paint.paint(out, &entry.glyphs, ps..pe, pc);
    }
}

/// Paints procedural underlines (solid, wavy, dotted, dashed) on visible lines using retained
/// `OverlayGroup`s (respecting `max_lines`, ellipsis, ligatures, and `O(M log G + covered)` search).
pub(super) fn paint_overlay_underlines(
    map: &OverlayGlyphMap,
    vis_lines: Range<usize>,
    overlay: &TextDecorationOverlay,
    origin: [f32; 2],
    fill: Color,
    opacity: f32,
    out: &mut DrawList,
) {
    if !overlay.has_underline_marks() || vis_lines.is_empty() || opacity <= 0.0 {
        return;
    }
    let marks = overlay.marks();
    for line in &map.lines[vis_lines] {
        if line.groups.is_empty() {
            continue;
        }
        let first_mark = overlay.first_overlapping_mark(line.source.start);
        if first_mark >= marks.len() || marks[first_mark].range.start >= line.source.end {
            continue;
        }
        let line_groups = &map.groups[line.groups.clone()];
        let underline_y = origin[1] + line.underline_y;

        for mark in &marks[first_mark..] {
            if mark.range.start >= line.source.end {
                break;
            }
            if mark.range.end <= line.source.start {
                continue;
            }
            record_mark_check();
            let Some(style) = mark.underline else {
                continue;
            };
            let color = mark.underline_color.or(mark.foreground).unwrap_or(fill);
            if color.a <= 0.0 {
                continue;
            }
            let thickness = mark
                .underline_thickness
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(line.default_underline_thick);
            let pattern = style.to_quad_pattern(mark.underline_wavelength, Some(thickness));
            let band_height = match style {
                TextDecorationStyle::Solid => thickness,
                TextDecorationStyle::Wavy => (thickness * 3.0).max(3.5),
                TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => {
                    (thickness * 1.5).max(2.0)
                }
            };

            let mut seg: Option<(f32, f32)> = None;
            let flush = |seg: &mut Option<(f32, f32)>, out: &mut DrawList| {
                if let Some((s0, s1)) = seg.take()
                    && s1 > s0
                {
                    out.push_underline_quad(
                        Rect::new(s0, underline_y, s1 - s0, band_height),
                        color,
                        opacity,
                        pattern,
                    );
                }
            };

            if line.source_monotonic {
                let start_g = line_groups.partition_point(|g| g.source.end <= mark.range.start);
                for group in &line_groups[start_g..] {
                    if group.source.start >= mark.range.end {
                        break;
                    }
                    let x0 = origin[0] + group.x.start;
                    let x1 = origin[0] + group.x.end;
                    match seg {
                        Some((s0, s1)) if (x0 - s1).abs() <= 0.5 => {
                            seg = Some((s0.min(x0), s1.max(x1)));
                        }
                        _ => {
                            flush(&mut seg, out);
                            seg = Some((x0, x1));
                        }
                    }
                }
            } else {
                for group in line_groups {
                    if group.source.end > mark.range.start && group.source.start < mark.range.end {
                        let x0 = origin[0] + group.x.start;
                        let x1 = origin[0] + group.x.end;
                        match seg {
                            Some((s0, s1)) if (x0 - s1).abs() <= 0.5 => {
                                seg = Some((s0.min(x0), s1.max(x1)));
                            }
                            _ => {
                                flush(&mut seg, out);
                                seg = Some((x0, x1));
                            }
                        }
                    } else {
                        flush(&mut seg, out);
                    }
                }
            }
            flush(&mut seg, out);
        }
    }
}

/// Paints ghost/inlay chips anchored on visible lines using `TextShaper`'s frame-pinned LRU label
/// cache (`0 B` steady-state), resolving BiDi caret/affinity anchor X and honoring `side` stacking.
pub(super) fn paint_overlay_inlays(
    shaper: &mut TextShaper,
    entry: &CachedTextLayout,
    map: &OverlayGlyphMap,
    vis_lines: Range<usize>,
    overlay: &TextDecorationOverlay,
    paint: &GlyphPaint<'_>,
    out: &mut DrawList,
) {
    let origin = paint.origin;
    let opacity = paint.opacity;
    let flags = GlyphRunFlags::new(paint.style.render_mode, false);
    let inlays = overlay.inlays();
    if inlays.is_empty() || vis_lines.is_empty() || opacity <= 0.0 {
        return;
    }
    shaper.begin_keycap_frame();
    let scale = entry.scale();
    let display_map = entry.map.as_deref();
    let font_size = (entry.style().font_size * 0.82).max(8.0);
    let total_lines = map.lines.len();

    for line_slot in vis_lines {
        let line_span = &map.lines[line_slot];
        let Some(layout_line) = entry.layout.get(line_span.line_index) else {
            continue;
        };
        let is_last_line = line_slot + 1 == total_lines;
        let first = inlays.partition_point(|inlay| inlay.byte_offset < line_span.source.start);
        if first >= inlays.len() {
            break;
        }
        let line_top = origin[1] + line_span.block_y[0];
        let line_h = line_span.block_y[1] - line_span.block_y[0];

        // Walk inlays belonging to this line grouped by `byte_offset` so `side < 0` and `side >= 0`
        // stack outward cleanly from their BiDi anchor without overlapping.
        let mut idx = first;
        while idx < inlays.len() {
            let anchor_byte = inlays[idx].byte_offset;
            let on_line = anchor_byte < line_span.source.end
                || (is_last_line && anchor_byte == line_span.source.end)
                || (line_span.source.is_empty() && anchor_byte == line_span.source.start);
            if !on_line {
                if anchor_byte > line_span.source.end {
                    break;
                }
                idx += 1;
                continue;
            }
            let group_start = idx;
            while idx < inlays.len() && inlays[idx].byte_offset == anchor_byte {
                idx += 1;
            }
            let anchor_group = &inlays[group_start..idx];
            // `inlays` is sorted by `(byte_offset, side)`, so negative sides precede non-negative.
            let split_neg = anchor_group.partition_point(|inlay| inlay.side < 0);
            let neg_group = &anchor_group[..split_neg];
            let pos_group = &anchor_group[split_neg..];

            if !neg_group.is_empty()
                && let Some((anchor_x, is_rtl)) = resolve_inlay_anchor(
                    entry,
                    layout_line,
                    line_span,
                    display_map,
                    anchor_byte,
                    true,
                    origin[0],
                    scale,
                )
            {
                let mut stack_offset = 0.0_f32;
                // Iterate from closest-to-anchor (`-1`) outward (`-2`, ...) so lower `side` sits
                // further on the "before" edge in reading order.
                for inlay in neg_group.iter().rev() {
                    if inlay.label.is_empty() {
                        continue;
                    }
                    let label = shaper.keycap_label(&inlay.label, font_size, scale);
                    let pad_x = 4.0;
                    let pad_y = 1.0;
                    let pill_w = label.width + 2.0 * pad_x;
                    let pill_h = (label.height + 2.0 * pad_y).min(line_h.max(label.height));
                    // Before anchor: left in LTR (`-x`), right in RTL (`+x`).
                    let pill_x = if is_rtl {
                        anchor_x + 3.0 + stack_offset
                    } else {
                        anchor_x - 3.0 - pill_w - stack_offset
                    };
                    let pill_y = line_top + (line_h - pill_h) * 0.5;
                    paint_inlay_chip(
                        Rect::new(pill_x, pill_y, pill_w, pill_h),
                        pad_x,
                        inlay,
                        label,
                        opacity,
                        flags,
                        out,
                    );
                    stack_offset += pill_w + 3.0;
                }
            }

            if !pos_group.is_empty()
                && let Some((anchor_x, is_rtl)) = resolve_inlay_anchor(
                    entry,
                    layout_line,
                    line_span,
                    display_map,
                    anchor_byte,
                    false,
                    origin[0],
                    scale,
                )
            {
                let mut stack_offset = 0.0_f32;
                for inlay in pos_group {
                    if inlay.label.is_empty() {
                        continue;
                    }
                    let label = shaper.keycap_label(&inlay.label, font_size, scale);
                    let pad_x = 4.0;
                    let pad_y = 1.0;
                    let pill_w = label.width + 2.0 * pad_x;
                    let pill_h = (label.height + 2.0 * pad_y).min(line_h.max(label.height));
                    // After anchor: right in LTR (`+x`), left in RTL (`-x`).
                    let pill_x = if is_rtl {
                        anchor_x - 3.0 - pill_w - stack_offset
                    } else {
                        anchor_x + 3.0 + stack_offset
                    };
                    let pill_y = line_top + (line_h - pill_h) * 0.5;
                    paint_inlay_chip(
                        Rect::new(pill_x, pill_y, pill_w, pill_h),
                        pad_x,
                        inlay,
                        label,
                        opacity,
                        flags,
                        out,
                    );
                    stack_offset += pill_w + 3.0;
                }
            }
        }
    }
}

fn paint_inlay_chip(
    bounds: Rect,
    pad_x: f32,
    inlay: &crate::text::InlayDecoration,
    label: &super::prompts::KeycapLabel,
    opacity: f32,
    flags: GlyphRunFlags,
    out: &mut DrawList,
) {
    let corners = Corners::all(inlay.radius.max(0.0).min(bounds.height * 0.5));
    let border_widths = if inlay.border.a > 0.0 {
        BorderWidths::all(1.0)
    } else {
        BorderWidths::default()
    };
    if inlay.fill.a > 0.0 || inlay.border.a > 0.0 {
        out.push_quad(
            bounds,
            inlay.fill,
            border_widths,
            opacity,
            QuadPaint::default().with(|p| {
                p.corners = corners;
                p.border_color = inlay.border;
            }),
        );
    }
    if !label.glyphs.is_empty() && inlay.ink.a > 0.0 {
        out.push(DrawCmd::PushClip(ClipShape::Box(ClipBox::new(
            bounds, corners,
        ))));
        let source = out.append_glyphs_at(
            &label.glyphs,
            [
                bounds.x + pad_x,
                bounds.y + (bounds.height - label.height) * 0.5,
            ],
        );
        out.push_glyph_pass_with_flags(
            source,
            inlay.ink.modulate_alpha(opacity),
            [0.0; 2],
            0.0,
            flags,
        );
        out.push(DrawCmd::PopClip);
    }
}

/// Resolves the visual `(anchor_x, is_rtl)` for an inlay at `byte_offset` using Parley's BiDi
/// caret/affinity cluster mapping (matching `EditGeometry::caret_rect` semantics).
#[allow(clippy::too_many_arguments)]
fn resolve_inlay_anchor(
    entry: &CachedTextLayout,
    layout_line: Line<'_, Brush>,
    line_span: &OverlayLineSpan,
    display_map: Option<&DisplayMap>,
    byte_offset: usize,
    place_before: bool,
    origin_x: f32,
    scale: f32,
) -> Option<(f32, bool)> {
    // At a boundary between two directional runs, `place_before` (side < 0) attaches to the
    // upstream/preceding side while `place_after` (side >= 0) attaches to the downstream side;
    // at line start (`before` absent) or line end (`after` absent) it falls back to the present side.
    let affinity = if place_before {
        Affinity::Upstream
    } else {
        Affinity::Downstream
    };
    let display_byte = display_map
        .map_or(byte_offset, |map| map.display_byte(byte_offset, affinity))
        .min(entry.layout.text_len());
    let cursor = Cursor::from_byte_index(&entry.layout, display_byte, affinity);
    let [raw_before, raw_after] = cursor.logical_clusters(&entry.layout);
    let target_line = line_span.line_index;
    let on_target = |c: parley::layout::Cluster<'_, Brush>| {
        !c.is_hard_line_break() && c.path().line_index() == target_line
    };
    let before = raw_before.filter(|c| on_target(*c));
    let after = raw_after.filter(|c| on_target(*c));
    let upstream = before.is_some() && (after.is_none() || affinity == Affinity::Upstream);

    let (mut x_px, is_rtl) = if let Some(cluster) = if upstream { before } else { after } {
        let mut x = cluster.visual_offset().unwrap_or_default();
        if upstream != cluster.is_rtl() {
            x += cluster.advance();
        }
        (x, cluster.is_rtl())
    } else {
        let m = layout_line.metrics();
        let rtl = entry.layout.is_rtl();
        let x = if rtl {
            if byte_offset <= line_span.source.start {
                m.inline_min_coord + m.offset + m.advance
            } else {
                m.inline_min_coord + m.offset
            }
        } else if byte_offset <= line_span.source.start {
            m.inline_min_coord + m.offset
        } else {
            m.inline_min_coord + m.offset + m.advance
        };
        (x, rtl)
    };

    if let Some(parts) = &line_span.elided_parts {
        // Keep only anchors inside a retained elided segment and apply its `dx` shift.
        let mut mapped = None;
        for (inline, dx) in parts {
            if !inline.is_empty() && x_px >= inline.start - 0.5 && x_px <= inline.end + 0.5 {
                mapped = Some(x_px + *dx);
                break;
            }
        }
        x_px = mapped?;
    }

    Some((origin_x + x_px / scale, is_rtl))
}

#[inline]
fn resolve_foreground_scan(
    marks: &[MarkDecoration],
    cluster: &Range<usize>,
    default_color: Color,
) -> Color {
    let mut chosen = default_color;
    for mark in marks {
        if mark.range.start >= cluster.end {
            break;
        }
        record_mark_check();
        if mark.range.end > cluster.start
            && let Some(fg) = mark.foreground
        {
            chosen = fg;
        }
    }
    chosen
}

#[inline]
fn resolve_background_scan(
    marks: &[MarkDecoration],
    cluster: &Range<usize>,
    line_end: usize,
) -> Option<Color> {
    let mut chosen = None;
    for mark in marks {
        if mark.range.start >= cluster.end || mark.range.start >= line_end {
            break;
        }
        record_mark_check();
        if mark.range.end > cluster.start
            && let Some(bg) = mark.background.filter(|c| c.a > 0.0)
        {
            chosen = Some(bg);
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;
    use std::sync::Arc;

    use fret_render::{Color, DrawCmd, DrawList, QuadPattern, Rect};

    use super::*;
    use crate::{
        NodeKind, NodeStyle, UiTree,
        layout::{LayoutPass, Length, Overflow, ViewportMetrics},
        paint::{PaintCache, extract_draw_list},
        text::{
            InlayDecoration, LineDecoration, LineHeight, MarkDecoration, RichText, TextDecoration,
            TextDecorationStyle, TextDirection, TextEditConfig, TextEffect, TextLayoutCache,
            TextOverflow, TextSpan, TextStyle, VisibleCharsMode,
        },
    };

    fn test_cache_ahem() -> TextLayoutCache {
        let mut cache = TextLayoutCache::new();
        assert!(cache.register_font_bytes(font_test_data::AHEM) > 0);
        cache
    }

    fn glyph_run_colors(list: &DrawList) -> Vec<(Color, usize)> {
        list.commands()
            .iter()
            .filter_map(|cmd| match *cmd {
                DrawCmd::GlyphRun { source, color, .. } => {
                    let count = match source {
                        fret_render::GlyphRunSource::Text { count, .. }
                        | fret_render::GlyphRunSource::PrivateText { count, .. } => count as usize,
                        fret_render::GlyphRunSource::Icon { .. } => 0,
                    };
                    Some((color, count))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn overlay_preserves_max_lines_tail_ellipsis_middle_ellipsis_and_rtl() {
        let red = Color::from_srgb8(239, 68, 68, 255);
        let bg = Color::from_srgb8(50, 80, 120, 255);
        let blue = Color::from_srgb8(56, 189, 248, 255);

        // 1. Tail ellipsis + max_lines = 1 on multi-line text with overlay marks.
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("abcdefghijkl\nsecond line hidden".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(60.0);
                s.text_color = Color::WHITE;
            }),
        );
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.font_size = Length::Px(10.0);
                ts.max_lines = NonZeroU32::new(1);
                ts.text_overflow = TextOverflow::Ellipsis;
                ts.wrap = false;
            })))
            .unwrap();
        let mut cache = test_cache_ahem();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(&mut cache, 1.0),
        );
        let mut baseline = DrawList::new();
        let mut paint_cache = PaintCache::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut paint_cache,
            1.0,
            &mut baseline,
        );
        let baseline_glyphs = baseline.glyphs().to_vec();

        tree.update_text_decorations(node, |o| {
            o.push_mark(MarkDecoration::new(0..3).with(|m| {
                m.foreground = Some(red);
                m.background = Some(bg);
                m.underline = Some(TextDecorationStyle::Wavy);
                m.underline_color = Some(blue);
            }));
            // Mark on hidden line 2 must NOT emit any quad!
            o.push_mark(MarkDecoration::new(13..24).with(|m| {
                m.background = Some(Color::from_srgb8(0, 255, 0, 255));
                m.underline = Some(TextDecorationStyle::Dotted);
            }));
        });
        let mut decorated = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut paint_cache,
            1.0,
            &mut decorated,
        );
        // Retained glyph positions (including ellipsis marker) must be identical to baseline!
        assert_eq!(decorated.glyphs().len(), baseline_glyphs.len());
        assert_eq!(decorated.glyphs(), baseline_glyphs.as_slice());
        // Hidden second line green mark must NOT appear.
        assert!(!decorated.commands().iter().any(|cmd| {
            matches!(*cmd, DrawCmd::SdfQuad { fill, .. } if fill == Color::from_srgb8(0, 255, 0, 255))
        }));
        // Foreground override applied to first 3 glyphs; remaining glyphs (including ellipsis) keep white.
        let colors = glyph_run_colors(&decorated);
        assert!(colors.iter().any(|&(c, _)| c == red));
        assert!(colors.iter().any(|&(c, _)| c == Color::WHITE));

        // 2. MiddleEllipsis: retained prefix + suffix glyphs keep shifted `dx` positions.
        let mut tree2 = UiTree::new();
        let node2 = tree2.spawn(
            NodeKind::Text("prefix_middle_hidden_suffix".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(110.0);
                s.height = Length::Px(24.0);
                s.text_color = Color::WHITE;
            }),
        );
        tree2
            .node_mut(node2)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.font_size = Length::Px(10.0);
                ts.max_lines = NonZeroU32::new(1);
                ts.text_overflow = TextOverflow::MiddleEllipsis;
                ts.wrap = false;
            })))
            .unwrap();
        tree2.layout(
            LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(&mut cache, 1.0),
        );
        let mut mid_base = DrawList::new();
        let mut pc2 = PaintCache::new();
        extract_draw_list(&tree2, node2, &mut cache, &mut pc2, 1.0, &mut mid_base);
        let mid_base_glyphs = mid_base.glyphs().to_vec();

        let text2 = "prefix_middle_hidden_suffix";
        tree2.update_text_decorations(node2, |o| {
            // Color prefix & suffix, plus hidden middle (which must be elided away).
            o.push_mark(MarkDecoration::new(0..3).with(|m| m.foreground = Some(red)));
            o.push_mark(MarkDecoration::new(text2.len() - 3..text2.len()).with(|m| {
                m.foreground = Some(blue);
                m.underline = Some(TextDecorationStyle::Dashed);
            }));
            o.push_mark(MarkDecoration::new(10..18).with(|m| {
                m.background = Some(Color::from_srgb8(0, 255, 0, 255));
            }));
        });
        let mut mid_dec = DrawList::new();
        extract_draw_list(&tree2, node2, &mut cache, &mut pc2, 1.0, &mut mid_dec);
        assert_eq!(mid_dec.glyphs(), mid_base_glyphs.as_slice());
        assert!(!mid_dec.commands().iter().any(|cmd| {
            matches!(*cmd, DrawCmd::SdfQuad { fill, .. } if fill == Color::from_srgb8(0, 255, 0, 255))
        }));
        let mid_colors = glyph_run_colors(&mid_dec);
        assert!(mid_colors.iter().any(|&(c, _)| c == red));
        assert!(mid_colors.iter().any(|&(c, _)| c == blue));

        // 3. RTL ellipsis preserves exact baseline glyph layout with marks:
        //    In RTL tail ellipsis over a Hebrew paragraph, logical start sits on the right (retained)
        //    and logical end sits on the left (elided).
        let mut noto_cache = TextLayoutCache::new();
        noto_cache.register_font_blob(crate::text::Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
        let rtl_text = "שלום עולם רחב מאוד וטקסט ארוך מאוד";
        let mut tree3 = UiTree::new();
        let node3 = tree3.spawn(
            NodeKind::Text(rtl_text.into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(24.0);
                s.text_color = Color::WHITE;
            }),
        );
        tree3
            .node_mut(node3)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.font_size = Length::Px(12.0);
                ts.direction = TextDirection::Rtl;
                ts.max_lines = NonZeroU32::new(1);
                ts.text_overflow = TextOverflow::Ellipsis;
                ts.wrap = false;
            })))
            .unwrap();
        tree3.layout(
            LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(&mut noto_cache, 1.0),
        );
        let mut rtl_base = DrawList::new();
        let mut pc3 = PaintCache::new();
        extract_draw_list(&tree3, node3, &mut noto_cache, &mut pc3, 1.0, &mut rtl_base);
        let rtl_base_glyphs = rtl_base.glyphs().to_vec();
        let first_word_len = "שלום".len();
        tree3.update_text_decorations(node3, |o| {
            o.push_mark(MarkDecoration::new(0..first_word_len).with(|m| m.foreground = Some(red)));
        });
        let mut rtl_dec = DrawList::new();
        extract_draw_list(&tree3, node3, &mut noto_cache, &mut pc3, 1.0, &mut rtl_dec);
        assert_eq!(rtl_dec.glyphs(), rtl_base_glyphs.as_slice());
        assert!(glyph_run_colors(&rtl_dec).iter().any(|&(c, _)| c == red));
    }

    #[test]
    fn overlay_foreground_applies_across_decorated_rich_and_after_shaping_with_precedence() {
        let base_white = Color::WHITE;
        let rich_green = Color::from_srgb8(34, 197, 94, 255);
        let overlay_red = Color::from_srgb8(239, 68, 68, 255);
        let mut cache = test_cache_ahem();

        // 1. Plain text + TextDecorationLine::UNDERLINE (using ergonomic TextDecoration builder!) + overlay foreground.
        let mut tree1 = UiTree::new();
        let n1 = tree1.spawn(
            NodeKind::Text("hello world".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(24.0);
                s.text_color = base_white;
            }),
        );
        tree1
            .node_mut(n1)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.decoration = TextDecoration::underline(TextDecorationStyle::Solid)
                    .with_color(rich_green)
                    .with_thickness(1.5);
            })))
            .unwrap();
        tree1.update_text_decorations(n1, |o| {
            o.push_mark(MarkDecoration::new(0..5).with(|m| m.foreground = Some(overlay_red)));
        });
        tree1.layout(
            LayoutPass::new(ViewportMetrics::new([200.0, 40.0])).with_text(&mut cache, 1.0),
        );
        let mut list1 = DrawList::new();
        extract_draw_list(
            &tree1,
            n1,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list1,
        );
        let c1 = glyph_run_colors(&list1);
        assert!(c1.iter().any(|&(c, n)| c == overlay_red && n == 5));
        assert!(c1.iter().any(|&(c, _)| c == base_white));

        // 2. RichText with RichSpan foreground + overlapping overlay foreground -> overlay > rich > base!
        let mut tree2 = UiTree::new();
        let rich = RichText {
            text: "hello world".into(),
            spans: vec![TextSpan {
                range: 0..5,
                color: Some(rich_green),
                ..TextSpan::default()
            }],
            ..RichText::default()
        };
        let n2 = tree2.spawn(
            NodeKind::RichText(Arc::new(rich)),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(24.0);
                s.text_color = base_white;
            }),
        );
        tree2.update_text_decorations(n2, |o| {
            // Overrides bytes 0..2 inside rich span 0..5 -> bytes 0..2 = overlay_red, 2..5 = rich_green, 5..11 = base_white.
            o.push_mark(MarkDecoration::new(0..2).with(|m| m.foreground = Some(overlay_red)));
        });
        tree2.layout(
            LayoutPass::new(ViewportMetrics::new([200.0, 40.0])).with_text(&mut cache, 1.0),
        );
        let mut list2 = DrawList::new();
        extract_draw_list(
            &tree2,
            n2,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list2,
        );
        let c2 = glyph_run_colors(&list2);
        assert!(
            c2.iter().any(|&(c, n)| c == overlay_red && n == 2),
            "got {c2:?}"
        );
        assert!(
            c2.iter().any(|&(c, n)| c == rich_green && n == 3),
            "got {c2:?}"
        );
        assert!(c2.iter().any(|&(c, _)| c == base_white), "got {c2:?}");

        // 3. Partial AfterShaping reveal + overlay foreground -> only revealed glyphs painted with overlay fg!
        let mut tree3 = UiTree::new();
        let n3 = tree3.spawn(
            NodeKind::Text("hello world".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(24.0);
                s.text_color = base_white;
            }),
        );
        tree3
            .node_mut(n3)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.reveal = crate::text::RevealLimit::Chars(4);
                ts.visible_chars_mode = VisibleCharsMode::AfterShaping;
            })))
            .unwrap();
        tree3.update_text_decorations(n3, |o| {
            o.push_mark(MarkDecoration::new(0..2).with(|m| m.foreground = Some(overlay_red)));
        });
        tree3.layout(
            LayoutPass::new(ViewportMetrics::new([200.0, 40.0])).with_text(&mut cache, 1.0),
        );
        let mut list3 = DrawList::new();
        extract_draw_list(
            &tree3,
            n3,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list3,
        );
        let c3 = glyph_run_colors(&list3);
        let total_painted: usize = c3.iter().map(|&(_, n)| n).sum();
        assert_eq!(
            total_painted, 4,
            "AfterShaping visible_chars=4 must paint 4 glyphs"
        );
        assert!(
            c3.iter().any(|&(c, n)| c == overlay_red && n == 2),
            "got {c3:?}"
        );
        assert!(
            c3.iter().any(|&(c, n)| c == base_white && n == 2),
            "got {c3:?}"
        );
    }

    #[test]
    fn draw_order_places_selection_above_opaque_mark_bg_and_caret_ime_on_top() {
        let line_bg = Color::from_srgb8(20, 40, 60, 255);
        let mark_bg = Color::from_srgb8(255, 220, 0, 255); // fully opaque!
        let sel_color = Color::from_srgb8(56, 189, 248, 255);
        let caret_color = Color::from_srgb8(244, 63, 94, 255);

        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("editable text".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(220.0);
                s.height = Length::Px(32.0);
                s.text_color = Color::WHITE;
                s.focus_mode = crate::FocusMode::All;
            }),
        );
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.selection_color = Some(sel_color);
                ts.caret_color = Some(caret_color);
            })))
            .unwrap();
        tree.set_text_input(node, Some(TextEditConfig::default()));
        let _ = tree.dispatch(
            node,
            crate::InputEvent::WindowFocus(true),
            Default::default(),
        );
        assert!(tree.set_focus_in(node, node));
        tree.update_text_decorations(node, |o| {
            o.push_line(LineDecoration::new(0).with(|l| l.background = Some(line_bg)));
            o.push_mark(MarkDecoration::new(0..8).with(|m| m.background = Some(mark_bg)));
        });

        let mut cache = test_cache_ahem();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([240.0, 60.0])).with_text(&mut cache, 1.0),
        );
        // Select bytes 0..5 so selection overlaps opaque mark_bg, and also test collapsed caret + IME.
        tree.set_text_selection(node, [0, 5]);

        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        let pos_of = |pred: &dyn Fn(&DrawCmd) -> bool| list.commands().iter().position(pred);
        let idx_line = pos_of(&|c| matches!(*c, DrawCmd::SdfQuad { fill, .. } if fill == line_bg))
            .expect("line bg");
        let idx_mark = pos_of(&|c| matches!(*c, DrawCmd::SdfQuad { fill, .. } if fill == mark_bg))
            .expect("mark bg");
        let idx_sel = pos_of(&|c| matches!(*c, DrawCmd::SdfQuad { fill, .. } if fill == sel_color))
            .expect("selection highlight");
        let idx_glyph = pos_of(&|c| matches!(*c, DrawCmd::GlyphRun { .. })).expect("glyphs");
        assert!(
            idx_line < idx_mark && idx_mark < idx_sel && idx_sel < idx_glyph,
            "expected line({idx_line}) < mark({idx_mark}) < sel({idx_sel}) < glyph({idx_glyph})"
        );

        // Collapsed caret + IME marked text must paint AFTER glyphs.
        tree.set_text_selection(node, [3, 3]);
        let mut list2 = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list2,
        );
        let idx_glyph2 = list2
            .commands()
            .iter()
            .position(|c| matches!(*c, DrawCmd::GlyphRun { .. }))
            .expect("glyphs");
        let idx_caret = list2
            .commands()
            .iter()
            .rposition(|c| matches!(*c, DrawCmd::SdfQuad { fill, .. } if fill == caret_color))
            .expect("caret");
        assert!(
            idx_glyph2 < idx_caret,
            "expected caret({idx_caret}) painted AFTER glyphs({idx_glyph2})"
        );
    }

    #[test]
    fn line_decoration_resolves_soft_wraps_crlf_and_empty_lines_by_source_bytes() {
        let bg0 = Color::from_srgb8(30, 80, 140, 255);
        let bg_empty = Color::from_srgb8(140, 80, 30, 255);
        let bg_last = Color::from_srgb8(40, 140, 60, 255);
        let gutter = Color::from_srgb8(239, 68, 68, 255);

        // Logical line 0 wraps across multiple visual lines at width=80 with Ahem 10px (~8 chars/line).
        // Logical line 1 is an empty CRLF line. Logical line 2 is `"tail"`.
        let doc = "aaaaaaaa bbbbbbbb cccccccc\r\n\r\ntail";
        let empty_line_byte = doc.find("\r\n").unwrap() + 2;
        let last_line_byte = doc.find("tail").unwrap();

        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text(doc.into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(160.0);
                s.text_color = Color::WHITE;
            }),
        );
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.font_size = Length::Px(10.0);
                ts.line_height = LineHeight::Absolute(14.0);
                ts.wrap = true;
            })))
            .unwrap();
        tree.update_text_decorations(node, |o| {
            o.push_line(LineDecoration::new(0).with(|l| {
                l.background = Some(bg0);
                l.gutter_accent = Some(gutter);
                l.gutter_accent_width = 3.0;
            }));
            o.push_line(LineDecoration::new(empty_line_byte).with(|l| {
                l.background = Some(bg_empty);
            }));
            o.push_line(LineDecoration::new(last_line_byte).with(|l| {
                l.background = Some(bg_last);
            }));
        });

        let mut cache = test_cache_ahem();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([120.0, 200.0])).with_text(&mut cache, 1.0),
        );
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );

        let rect_of = |color: Color| {
            list.commands().iter().find_map(|cmd| match *cmd {
                DrawCmd::SdfQuad { bounds, fill, .. } if fill == color => Some(bounds),
                _ => None,
            })
        };
        let r0 = rect_of(bg0).expect("wrapped logical line 0 bg");
        let rg = rect_of(gutter).expect("wrapped logical line 0 gutter");
        let r_empty = rect_of(bg_empty).expect("empty CRLF line 1 bg");
        let r_last = rect_of(bg_last).expect("logical line 2 bg");

        // Logical line 0 wraps into 3 visual lines (height = 3 * 14 = 42), and gutter spans full 42px band!
        assert!(
            r0.height >= 40.0,
            "expected wrapped line 0 band >= 40px, got {r0:?}"
        );
        assert_eq!(rg.y, r0.y);
        assert_eq!(rg.height, r0.height);
        // Empty CRLF line sits directly below wrapped line 0, and `tail` sits directly below empty line!
        assert!(
            r_empty.y >= r0.y + r0.height - 0.5,
            "empty line misaligned: r0={r0:?} empty={r_empty:?}"
        );
        assert!(
            r_last.y >= r_empty.y + r_empty.height - 0.5,
            "last line misaligned: empty={r_empty:?} last={r_last:?}"
        );
    }

    #[test]
    fn numeric_fast_path_is_bypassed_when_decorations_are_attached_and_toggled() {
        let wavy_red = Color::from_srgb8(239, 68, 68, 255);
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("42".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(24.0);
                s.text_color = Color::WHITE;
            }),
        );
        let mut cache = test_cache_ahem();
        let mut paint_cache = PaintCache::new();
        // First layout & paint without decorations (eligible for NumericLine fast path!).
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([100.0, 40.0])).with_text(&mut cache, 1.0),
        );
        let mut list = DrawList::new();
        extract_draw_list(&tree, node, &mut cache, &mut paint_cache, 1.0, &mut list);

        // Now attach wavy underline + foreground override on numeric `"42"`.
        tree.update_text_decorations(node, |o| {
            o.push_mark(MarkDecoration::new(0..2).with(|m| {
                m.foreground = Some(wavy_red);
                m.underline = Some(TextDecorationStyle::Wavy);
            }));
        });
        list.clear();
        extract_draw_list(&tree, node, &mut cache, &mut paint_cache, 1.0, &mut list);
        assert!(glyph_run_colors(&list).iter().any(|&(c, _)| c == wavy_red));
        assert!(list.commands().iter().any(|cmd| matches!(
            *cmd,
            DrawCmd::SdfQuad { paint: Some(id), .. }
                if matches!(list.quad_pattern(id), Some(QuadPattern::WavyUnderline { .. }))
        )));

        // Toggle numeric `"+50%"` <-> non-numeric `"ok"` <-> `"42"` with decorations active.
        for text in ["ok", "+50%", "42"] {
            tree.node_mut(node)
                .unwrap()
                .set_kind(NodeKind::Text(text.into()))
                .unwrap();
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([100.0, 40.0])).with_text(&mut cache, 1.0),
            );
            list.clear();
            extract_draw_list(&tree, node, &mut cache, &mut paint_cache, 1.0, &mut list);
            assert!(
                glyph_run_colors(&list).iter().any(|&(c, _)| c == wavy_red),
                "expected overlay foreground on `{text}`"
            );
        }
    }

    #[test]
    fn text_effect_preserves_global_glyph_indices_across_syntax_color_spans() {
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("abcdef".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.0);
                s.height = Length::Px(32.0);
                s.text_color = Color::WHITE;
            }),
        );
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.font_size = Length::Px(10.0);
                ts.text_effect = Some(TextEffect::Wave {
                    amplitude: 4.0,
                    frequency: 0.25,
                    speed: 1.0,
                });
            })))
            .unwrap();
        let mut cache = test_cache_ahem();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([120.0, 40.0])).with_text(&mut cache, 1.0),
        );
        let mut plain = DrawList::new();
        let mut pc = PaintCache::new();
        extract_draw_list(&tree, node, &mut cache, &mut pc, 1.0, &mut plain);
        let plain_ys: Vec<f32> = plain.glyphs().iter().map(|g| g.y).collect();
        assert_eq!(plain_ys.len(), 6);

        // Split `"abcdef"` into 3 syntax color spans: wave y-offsets must remain identical!
        tree.update_text_decorations(node, |o| {
            o.push_mark(
                MarkDecoration::new(0..2)
                    .with(|m| m.foreground = Some(Color::from_srgb8(255, 0, 0, 255))),
            );
            o.push_mark(
                MarkDecoration::new(2..4)
                    .with(|m| m.foreground = Some(Color::from_srgb8(0, 255, 0, 255))),
            );
            o.push_mark(
                MarkDecoration::new(4..6)
                    .with(|m| m.foreground = Some(Color::from_srgb8(0, 0, 255, 255))),
            );
        });
        let mut colored = DrawList::new();
        extract_draw_list(&tree, node, &mut cache, &mut pc, 1.0, &mut colored);
        let colored_ys: Vec<f32> = colored.glyphs().iter().map(|g| g.y).collect();
        assert_eq!(
            colored_ys, plain_ys,
            "splitting syntax foreground spans must not restart per-glyph TextEffect phase"
        );
    }

    #[test]
    fn inlay_honors_side_stacking_without_overlap_and_bidi_rtl_anchoring() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_blob(crate::text::Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
        let pill_a = Color::from_srgb8(50, 60, 70, 255);
        let pill_b = Color::from_srgb8(70, 80, 90, 255);
        let pill_c = Color::from_srgb8(90, 100, 110, 255);

        // 1. LTR: negative side (`-2`, `-1`) before anchor vs positive side (`1`) after anchor.
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("let value = 42;".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(320.0);
                s.height = Length::Px(32.0);
                s.text_color = Color::WHITE;
            }),
        );
        tree.update_text_decorations(node, |o| {
            o.push_inlay(InlayDecoration::new(4, "p0:").with(|i| {
                i.side = -2;
                i.fill = pill_a;
            }));
            o.push_inlay(InlayDecoration::new(4, "p1:").with(|i| {
                i.side = -1;
                i.fill = pill_b;
            }));
            o.push_inlay(InlayDecoration::new(4, ": i32").with(|i| {
                i.side = 1;
                i.fill = pill_c;
            }));
        });
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([340.0, 50.0])).with_text(&mut cache, 1.0),
        );
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        let rect_of = |c: Color| {
            list.commands().iter().find_map(|cmd| match *cmd {
                DrawCmd::SdfQuad { bounds, fill, .. } if fill == c => Some(bounds),
                _ => None,
            })
        };
        let ra = rect_of(pill_a).expect("side -2 inlay");
        let rb = rect_of(pill_b).expect("side -1 inlay");
        let rc = rect_of(pill_c).expect("side +1 inlay");
        // Strictly ordered left-to-right with positive separation: [p0:] [p1:] |anchor| [: i32].
        assert!(
            ra.x + ra.width < rb.x,
            "side -2 overlapped side -1: {ra:?} vs {rb:?}"
        );
        assert!(
            rb.x + rb.width < rc.x,
            "side -1 overlapped side +1: {rb:?} vs {rc:?}"
        );

        // 2. RTL paragraph (Hebrew + Arabic mixed BiDi): byte 0 anchors on the RIGHT (start of RTL),
        //    byte end anchors on the LEFT (end of RTL), and `side < 0` sits right of `side > 0`.
        let mut tree_rtl = UiTree::new();
        let rtl_text = "שלום עולם";
        let rtl_node = tree_rtl.spawn(
            NodeKind::Text(rtl_text.into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(240.0);
                s.height = Length::Px(32.0);
                s.text_color = Color::WHITE;
            }),
        );
        tree_rtl
            .node_mut(rtl_node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.direction = TextDirection::Rtl;
            })))
            .unwrap();
        tree_rtl.update_text_decorations(rtl_node, |o| {
            o.push_inlay(InlayDecoration::new(0, "start").with(|i| {
                i.side = -1;
                i.fill = pill_a;
            }));
            o.push_inlay(InlayDecoration::new(rtl_text.len(), "end").with(|i| {
                i.side = 1;
                i.fill = pill_c;
            }));
        });
        tree_rtl.layout(
            LayoutPass::new(ViewportMetrics::new([260.0, 50.0])).with_text(&mut cache, 1.0),
        );
        let mut list_rtl = DrawList::new();
        extract_draw_list(
            &tree_rtl,
            rtl_node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list_rtl,
        );
        let r_start = list_rtl
            .commands()
            .iter()
            .find_map(|cmd| match *cmd {
                DrawCmd::SdfQuad { bounds, fill, .. } if fill == pill_a => Some(bounds),
                _ => None,
            })
            .expect("RTL start inlay");
        let r_end = list_rtl
            .commands()
            .iter()
            .find_map(|cmd| match *cmd {
                DrawCmd::SdfQuad { bounds, fill, .. } if fill == pill_c => Some(bounds),
                _ => None,
            })
            .expect("RTL end inlay");
        // In RTL, logical byte 0 (`start`) sits strictly to the RIGHT of logical end (`end`)!
        assert!(
            r_start.x > r_end.x + r_end.width,
            "expected RTL start inlay right of end inlay: start={r_start:?} end={r_end:?}"
        );
    }

    #[test]
    fn ligature_and_combining_clusters_color_consistently_across_fg_bg_and_underline() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_blob(crate::text::Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
        let red = Color::from_srgb8(239, 68, 68, 255);
        let bg = Color::from_srgb8(60, 70, 90, 255);

        // Combining cluster `e\u{0301}` + ligature candidate `ffi`
        let text = "e\u{0301} ffi";
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text(text.into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(180.0);
                s.height = Length::Px(32.0);
                s.text_color = Color::WHITE;
            }),
        );
        // Mark only the first byte of `e\u{0301}` (0..1) and first byte of `ffi` (4..5):
        // because foreground, background, and underline all resolve over indivisible `VisualGroup`s,
        // all three decorate the exact same cluster extents!
        tree.update_text_decorations(node, |o| {
            o.push_mark(MarkDecoration::new(0..1).with(|m| {
                m.foreground = Some(red);
                m.background = Some(bg);
                m.underline = Some(TextDecorationStyle::Wavy);
            }));
            o.push_mark(MarkDecoration::new(4..5).with(|m| {
                m.foreground = Some(red);
                m.background = Some(bg);
                m.underline = Some(TextDecorationStyle::Wavy);
            }));
        });
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([200.0, 50.0])).with_text(&mut cache, 1.0),
        );
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );

        let bg_rects: Vec<Rect> = list
            .commands()
            .iter()
            .filter_map(|cmd| match *cmd {
                DrawCmd::SdfQuad {
                    bounds,
                    fill,
                    paint: None,
                    ..
                } if fill == bg => Some(bounds),
                _ => None,
            })
            .collect();
        let ul_rects: Vec<Rect> = list
            .commands()
            .iter()
            .filter_map(|cmd| match *cmd {
                DrawCmd::SdfQuad {
                    bounds,
                    paint: Some(id),
                    ..
                } if matches!(
                    list.quad_pattern(id),
                    Some(QuadPattern::WavyUnderline { .. })
                ) =>
                {
                    Some(bounds)
                }
                _ => None,
            })
            .collect();
        assert_eq!(bg_rects.len(), 2);
        assert_eq!(ul_rects.len(), 2);
        for (b, u) in bg_rects.iter().zip(&ul_rects) {
            assert!((b.x - u.x).abs() < 0.01 && (b.width - u.width).abs() < 0.01);
        }
        assert!(glyph_run_colors(&list).iter().any(|&(c, _)| c == red));
    }

    #[test]
    fn ancestor_clip_limits_visited_lines_and_dense_marks_scan_linearly() {
        let mut cache = test_cache_ahem();
        // 1. Tall 200-line document inside a 100px scroll container scrolled to y = 1200.
        let mut doc = String::new();
        for i in 0..200 {
            doc.push_str(&format!("line_{i:03} content\n"));
        }
        let mut tree = UiTree::new();
        let scroll_box = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(240.0);
                s.height = Length::Px(100.0);
                s.flex_direction = crate::layout::FlexDirection::Column;
                s.overflow_y = Overflow::Scroll;
                s.clip_children = true;
            }),
        );
        let text_node = tree
            .spawn_child(
                scroll_box,
                NodeKind::Text(doc.as_str().into()),
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(240.0);
                    s.height = Length::Px(2800.0);
                    s.flex_shrink = 0.0;
                    s.text_color = Color::WHITE;
                }),
            )
            .unwrap();
        tree.node_mut(text_node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.font_size = Length::Px(10.0);
                ts.line_height = LineHeight::Absolute(14.0);
            })))
            .unwrap();
        tree.update_text_decorations(text_node, |o| {
            let mut off = 0usize;
            for line in doc.split_inclusive('\n') {
                o.push_mark(MarkDecoration::new(off..off + 4).with(|m| {
                    m.foreground = Some(Color::from_srgb8(100, 180, 255, 255));
                }));
                off += line.len();
            }
        });
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([260.0, 120.0])).with_text(&mut cache, 1.0),
        );
        let _ = tree.set_scroll_offset(scroll_box, [0.0, 1200.0]);

        reset_overlay_paint_counters();
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            scroll_box,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        let (visited_lines, _) = last_overlay_paint_counters();
        assert!(
            visited_lines > 0 && visited_lines <= 12,
            "ancestor scroll clip must restrict visited lines to viewport (~8), visited {visited_lines}"
        );

        // 2. Single line with 300 dense non-overlapping marks + 1 spanning mark -> O(G + M), NOT O(G * M)!
        let dense_text = "x".repeat(600);
        let mut tree2 = UiTree::new();
        let dense_node = tree2.spawn(
            NodeKind::Text(dense_text.as_str().into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(8000.0);
                s.height = Length::Px(24.0);
                s.text_color = Color::WHITE;
            }),
        );
        tree2
            .node_mut(dense_node)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.font_size = Length::Px(10.0);
                ts.wrap = false;
            })))
            .unwrap();
        tree2.update_text_decorations(dense_node, |o| {
            // One full-line spanning background + 300 dense 2-byte foreground/underline marks.
            o.push_mark(MarkDecoration::new(0..600).with(|m| {
                m.background = Some(Color::from_srgb8(30, 30, 40, 255));
            }));
            for i in 0..300 {
                o.push_mark(MarkDecoration::new(i * 2..i * 2 + 2).with(|m| {
                    m.foreground = Some(Color::from_srgb8(200, 120, 255, 255));
                    m.underline = Some(TextDecorationStyle::Wavy);
                }));
            }
        });
        tree2.layout(
            LayoutPass::new(ViewportMetrics::new([8000.0, 40.0])).with_text(&mut cache, 1.0),
        );
        reset_overlay_paint_counters();
        list.clear();
        extract_draw_list(
            &tree2,
            dense_node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        let (_, mark_checks) = last_overlay_paint_counters();
        // O(G + M) checks across bg + fg + underlines is ~900, orders of magnitude below O(G * M) = 180,000!
        assert!(
            mark_checks < 2_500,
            "expected monotonic O(G + M) mark checks (< 2500), got {mark_checks}"
        );
    }

    #[test]
    fn text_decoration_style_property_drives_procedural_underline_quads() {
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("property wavy underline".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(220.0);
                s.height = Length::Px(28.0);
                s.text_color = Color::WHITE;
            }),
        );
        assert!(
            tree.node_mut(node)
                .unwrap()
                .apply_property("text-decoration", &crate::UiValue::from("underline"))
        );
        assert!(
            tree.node_mut(node)
                .unwrap()
                .apply_property("text-decoration-style", &crate::UiValue::from("wavy"))
        );
        let mut cache = test_cache_ahem();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([240.0, 40.0])).with_text(&mut cache, 1.0),
        );
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut list,
        );
        assert!(list.commands().iter().any(|cmd| matches!(
            *cmd,
            DrawCmd::SdfQuad { paint: Some(id), .. }
                if matches!(list.quad_pattern(id), Some(QuadPattern::WavyUnderline { .. }))
        )));
    }
}
