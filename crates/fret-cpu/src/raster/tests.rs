use super::*;
use crate::CpuUiRenderer;
use fret_render::{
    Affine2d, BorderColors, BorderWidths, Color, Corners, DrawCmd, DrawList, QuadDecoration,
    QuadPaint, SnapMode, font_resolver,
};

fn prepare(renderer: &mut CpuUiRenderer, list: &DrawList, scale: f32) {
    let mut output = vec![0; 160 * 144 * 4];
    renderer
        .render(
            list,
            crate::CpuTarget::new(&mut output, 160, 144, 640, CpuPixelFormat::Rgba8Srgb, scale),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
}

#[test]
fn card_spans_match_scalar_paint_including_shifted_padding_and_clipped_rows() {
    let mut renderer = CpuUiRenderer::new();
    for world in [
        Affine2d::IDENTITY,
        Affine2d::from_cols([-0.9, 0.0], [0.0, 1.1], [97.2, 0.25]),
        Affine2d::from_cols([0.0, -1.0], [1.0, 0.0], [4.0, 97.5]),
    ] {
        for scale in [1.0, 1.25, 2.0] {
            for style in 0..4 {
                let mut list = DrawList::new();
                list.push_transform_with_snap(world.matrix(), SnapMode::Preserve);
                let mut paint = QuadPaint::default();
                let mut widths = BorderWidths::default();
                if style > 0 {
                    paint.corners = Corners::all(7.75);
                    paint.border_color = Color::from_srgb8(235, 80, 12, 190);
                    widths = BorderWidths::all(1.25);
                }
                if style > 1 {
                    widths = BorderWidths([0.25, 4.5, 1.75, 2.0]);
                    paint.corner_smoothing = 0.63;
                }
                if style == 3 {
                    paint.corners.bottom_left = 11.0;
                    paint.decoration =
                        Some(list.push_decoration(&QuadDecoration::default().with(|d| {
                            d.border_colors = Some(BorderColors {
                                left: Color::WHITE,
                                right: Color::BLACK,
                                top: paint.border_color,
                                bottom: Color::TRANSPARENT,
                            })
                        })));
                }
                list.push_quad(
                    Rect::new(2.75, 3.5, 85.4, 58.75),
                    Color::from_srgb8(38, 84, 135, 202),
                    widths,
                    0.81,
                    paint,
                );
                list.push(DrawCmd::PopTransform);
                prepare(&mut renderer, &list, scale);
                let frame = &renderer.frame;
                let Op::Draw(draw) = &frame.scene.ops[0] else {
                    unreachable!()
                };
                let quad = &frame.scene.quads[0];
                assert!(quad.spans.is_some());
                for rect in [frame.extent, PixelRect::from_edges([[13, 5], [75, 61]])] {
                    let mut scratch = Scratch::default();
                    frame.replay(&mut scratch, rect).unwrap();
                    for y in rect.y0..rect.y1 {
                        for x in rect.x0..rect.x1 {
                            let src = if draw.bounds.contains(x, y) {
                                quad.paint_clipped(
                                    quad.style(&frame.scene.quad_styles),
                                    draw.space.inverse.point(frame.point(x, y)),
                                    1.0,
                                    1.0,
                                )
                            } else {
                                [0.0; 4]
                            };
                            let expected = dither_srgb(src, x as usize, y as usize);
                            assert_eq!(
                                scratch.canvases[0].sample(x, y),
                                expected,
                                "{world:?} {scale} {style} @ {x},{y}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn opaque_clear_elision_requires_every_replayed_center() {
    let mut renderer = CpuUiRenderer::new();
    renderer.set_clear_color(Color::WHITE);
    for (left, alpha, opaque) in [(0.5, 1.0, true), (0.501, 1.0, false), (0.0, 0.99, false)] {
        let mut list = DrawList::new();
        list.push_transform_with_snap(Affine2d::IDENTITY.matrix(), SnapMode::Preserve);
        list.push_quad(
            Rect::new(left, 0.0, 160.0, 144.0),
            Color::BLACK,
            Default::default(),
            alpha,
            Default::default(),
        );
        list.push(DrawCmd::PopTransform);
        prepare(&mut renderer, &list, 1.0);
        let frame = &renderer.frame;
        assert_eq!(frame.opaque_background(frame.extent), opaque);
        assert_eq!(
            frame.opaque_background(PixelRect::from_edges([[1, 0], [160, 144]])),
            alpha == 1.0
        );
        let mut scratch = Scratch::default();
        frame.replay(&mut scratch, frame.extent).unwrap();
        assert_eq!(
            scratch.canvases[0].pixels[0][0],
            if left > 0.5 { 1.0 } else { 1.0 - alpha }
        );
    }
}

#[test]
fn disjoint_nested_spatial_masks_need_no_canvas_or_filter_storage() {
    use fret_render::{ClipShape, LayerEffect};
    for blend_mode in [BlendMode::DstIn, BlendMode::SrcIn] {
        let mut r = CpuUiRenderer::new();
        let mut list = DrawList::new();
        let parent = Rect::new(0.0, 0.0, 16.0, 16.0);
        let clip = Rect::new(120.0, 100.0, 30.0, 30.0);
        let effect = list.push_layer_effect(LayerEffect::default().with_blur(4.0));
        list.push(DrawCmd::PushLayer {
            opacity: 1.0,
            blend_mode: BlendMode::SrcOver,
            bounds: parent,
            effect: None,
        });
        list.push_quad(
            parent,
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push(DrawCmd::PushClip(ClipShape::rect(clip)));
        list.push(DrawCmd::PushLayer {
            opacity: 1.0,
            blend_mode,
            bounds: clip,
            effect: Some(effect),
        });
        list.push_quad(
            clip,
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.extend_commands([DrawCmd::PopLayer, DrawCmd::PopClip, DrawCmd::PopLayer]);
        prepare(&mut r, &list, 1.0);
        let frame = crate::unique(&mut r.frame);
        let peak = peak_canvas_bytes(&mut frame.scene, &[frame.extent]).unwrap();
        assert_eq!(
            peak,
            ((frame.extent.area() + 16 * 16) * size_of::<Pixel>()) as u64
        );
        assert_eq!(r.scratch.canvases.len(), 2);
    }
}
