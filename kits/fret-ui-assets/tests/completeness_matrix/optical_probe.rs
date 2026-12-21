//! Glyph-metric optical centering, per-line ink span, and square icon-button geometry probes.

use fret_core::NodeId;
use fret_render::{Color, DrawCmd, GlyphRunSource, PixelSnap, Rect};
use fret_test::FretTester;
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
};

use crate::craft_harness::{paint_commands, required_bounds, required_text};

/// Rendered ink metrics for a painted text node across all non-space glyphs.
#[derive(Debug, Clone)]
pub(crate) struct GlyphInkMetrics {
    pub baseline: f32,
    pub cap: f32,
    pub ink_rect: Rect,
    /// Per-line `(baseline_y, min_x, max_x)` sorted top-to-bottom.
    pub lines: Vec<(f32, f32, f32)>,
}

/// Measures actual rendered glyph ink bounds, cap height, and per-line horizontal ink extents,
/// optionally verifying that zero glyph ink is clipped by any active DrawList clip contour.
#[track_caller]
pub(crate) fn measure_text_node_ink(
    ui: &mut FretTester,
    label: NodeId,
    check_unclipped: bool,
    context: &str,
) -> GlyphInkMetrics {
    let original = ui.tree.node_foreground(label);
    let marker = Color::from_srgb8(17, 83, 197, 255);
    ui.tree
        .node_mut(label)
        .unwrap()
        .set_text_color(marker)
        .unwrap();
    ui.pump_until_settled().unwrap();

    let list = ui.draw_list();
    let scale = ui.scale_factor();
    let mut clips = Vec::new();
    let mut metrics = None;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut lines: Vec<(f32, f32, f32)> = Vec::new();

    for (cmd, world) in paint_commands(ui) {
        match cmd {
            DrawCmd::PushClip(shape) => {
                let contour = list
                    .resolve_clip(*shape, PixelSnap::new(scale, world))
                    .unwrap();
                clips.push((contour, world.inverse(0.0).unwrap()));
            }
            DrawCmd::PopClip => {
                clips.pop().unwrap();
            }
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start, count },
                color,
                ..
            } if *color == marker => {
                for glyph in &list.glyphs()[*start as usize..(*start + *count) as usize] {
                    let font = ui.glyph_font(glyph.key.font_id).unwrap();
                    let face =
                        FontRef::from_index(font.face.data.as_ref(), font.face.index).unwrap();
                    let glyph_id = GlyphId::from(glyph.key.glyph_id);
                    if face.charmap().map(' ') == Some(glyph_id) {
                        continue;
                    }
                    let size = f32::from(glyph.key.size_px_q4) / 16.0;
                    let coords: Vec<_> = font
                        .normalized_coords
                        .iter()
                        .copied()
                        .map(NormalizedCoord::from_bits)
                        .collect();
                    let Some(bounds) = face
                        .glyph_metrics(Size::new(size), LocationRef::new(&coords))
                        .bounds(glyph_id)
                    else {
                        continue;
                    };
                    let baseline = world.point([glyph.x, glyph.y])[1];
                    let cap = font.cap_height_ratio * size / scale;
                    metrics.get_or_insert((baseline, cap));
                    let pad = if font.synthesis.embolden() {
                        size / 32.0
                    } else {
                        0.0
                    };
                    let skew = font.synthesis.skew().unwrap_or_default().to_radians().tan();
                    let mut g_min_x = f32::INFINITY;
                    let mut g_max_x = f32::NEG_INFINITY;
                    for x in [bounds.x_min - pad, bounds.x_max + pad] {
                        for y in [bounds.y_min - pad, bounds.y_max + pad] {
                            let point = world
                                .point([glyph.x + (x + skew * y) / scale, glyph.y - y / scale]);
                            min_x = min_x.min(point[0]);
                            max_x = max_x.max(point[0]);
                            min_y = min_y.min(point[1]);
                            max_y = max_y.max(point[1]);
                            g_min_x = g_min_x.min(point[0]);
                            g_max_x = g_max_x.max(point[0]);
                            if check_unclipped {
                                for &(clip, inverse) in &clips {
                                    assert!(
                                        clip.contains(inverse.point(point)),
                                        "{context}: glyph ink clipped at {point:?} by {clip:?}"
                                    );
                                }
                            }
                        }
                    }
                    if let Some(line) = lines
                        .iter_mut()
                        .find(|(y, _, _)| (*y - baseline).abs() <= 2.0)
                    {
                        line.1 = line.1.min(g_min_x);
                        line.2 = line.2.max(g_max_x);
                    } else {
                        lines.push((baseline, g_min_x, g_max_x));
                    }
                }
            }
            _ => {}
        }
    }

    ui.tree
        .node_mut(label)
        .unwrap()
        .set_text_color(original)
        .unwrap();
    ui.pump_until_settled().unwrap();

    let (baseline, cap) =
        metrics.unwrap_or_else(|| panic!("{context}: missing painted glyphs on {label:?}"));
    assert!(
        min_x.is_finite() && max_x.is_finite() && min_y.is_finite() && max_y.is_finite(),
        "{context}: missing finite ink bounds on {label:?}"
    );
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    GlyphInkMetrics {
        baseline,
        cap,
        ink_rect: Rect::new(
            min_x,
            min_y,
            (max_x - min_x).max(0.0),
            (max_y - min_y).max(0.0),
        ),
        lines,
    }
}

/// Measures real glyph baseline, cap-height, and actual glyph ink left/right bounds,
/// verifying unclipped vertical and horizontal optical centering.
#[track_caller]
pub(crate) fn assert_optical_centered(
    ui: &mut FretTester,
    owner: NodeId,
    caption: &str,
    check_horizontal: bool,
    tolerance: f32,
    context: &str,
) -> Rect {
    let label = required_text(ui, caption);
    let ink = measure_text_node_ink(ui, label, true, &format!("{context}: {caption:?}"));
    let container = ui
        .tree
        .content_bounds(owner)
        .unwrap_or_else(|| required_bounds(ui, owner));
    let top = ink.baseline - ink.cap - container.y;
    let bottom = container.y + container.height - ink.baseline;
    assert!(
        ink.cap > 0.0 && (top - bottom).abs() <= tolerance,
        "{context}: {caption:?} vertical imbalance top={top:.2} bottom={bottom:.2} in {container:?}"
    );
    if check_horizontal {
        let left = ink.ink_rect.x - container.x;
        let right = container.x + container.width - (ink.ink_rect.x + ink.ink_rect.width);
        assert!(
            (left - right).abs() <= tolerance,
            "{context}: {caption:?} horizontal ink imbalance left={left:.2} right={right:.2} (ink={:?}, container={container:?})",
            ink.ink_rect
        );
    }
    container
}

#[track_caller]
pub(crate) fn assert_square_icon_button(ui: &FretTester, node: NodeId, context: &str) -> Rect {
    let rect = required_bounds(ui, node);
    assert!(
        (rect.width - rect.height).abs() <= 1.0,
        "{context}: icon button {node:?} is not square: {rect:?}"
    );
    rect
}
