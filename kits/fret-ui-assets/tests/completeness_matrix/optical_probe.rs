//! Glyph-metric optical centering and square icon-button geometry probes.

use fret_core::NodeId;
use fret_render::{Color, DrawCmd, GlyphRunSource, PixelSnap, Rect};
use fret_test::FretTester;
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
};

use crate::craft_harness::{paint_commands, required_bounds, required_text};

/// Measures real glyph baseline & cap-height metrics and verifies unclipped optical centering.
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
                    let bounds = face
                        .glyph_metrics(Size::new(size), LocationRef::new(&coords))
                        .bounds(glyph_id)
                        .expect("caption glyph bounds");
                    let baseline = world.point([glyph.x, glyph.y])[1];
                    let cap = font.cap_height_ratio * size / scale;
                    metrics.get_or_insert((baseline, cap));
                    let pad = if font.synthesis.embolden() {
                        size / 32.0
                    } else {
                        0.0
                    };
                    let skew = font.synthesis.skew().unwrap_or_default().to_radians().tan();
                    for x in [bounds.x_min - pad, bounds.x_max + pad] {
                        for y in [bounds.y_min - pad, bounds.y_max + pad] {
                            let point = world
                                .point([glyph.x + (x + skew * y) / scale, glyph.y - y / scale]);
                            for &(clip, inverse) in &clips {
                                assert!(
                                    clip.contains(inverse.point(point)),
                                    "{context}: {caption:?} ink clipped at {point:?} by {clip:?}"
                                );
                            }
                        }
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
        metrics.unwrap_or_else(|| panic!("{context}: missing painted glyphs for {caption:?}"));
    let container = ui
        .tree
        .content_bounds(owner)
        .unwrap_or_else(|| required_bounds(ui, owner));
    let top = baseline - cap - container.y;
    let bottom = container.y + container.height - baseline;
    assert!(
        cap > 0.0 && (top - bottom).abs() <= tolerance,
        "{context}: {caption:?} vertical imbalance top={top:.2} bottom={bottom:.2} in {container:?}"
    );
    if check_horizontal {
        let text_rect = required_bounds(ui, label);
        let left = text_rect.x - container.x;
        let right = container.x + container.width - text_rect.x - text_rect.width;
        assert!(
            (left - right).abs() <= tolerance,
            "{context}: {caption:?} horizontal imbalance left={left:.2} right={right:.2} in {container:?}"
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
