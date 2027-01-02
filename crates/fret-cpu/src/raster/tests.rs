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
                                    false,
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
        let opaque_at = |rect| frame.opaque_background(rect, frame.scene.roots(rect).next());
        assert_eq!(opaque_at(frame.extent), opaque);
        assert_eq!(
            opaque_at(PixelRect::from_edges([[1, 0], [160, 144]])),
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
        let peak = peak_canvas_bytes(&mut r.scratch, &frame.scene, &[frame.extent]).unwrap();
        assert_eq!(
            peak,
            ((frame.extent.area() + 16 * 16) * size_of::<Pixel>()) as u64
        );
        assert_eq!(r.scratch.canvases.len(), 2);
    }
}

#[test]
fn shadow_plateaus_and_short_cards_match_every_scalar_pixel() {
    use fret_render::BoxShadow;
    let mut r = CpuUiRenderer::new();
    for (radius, smoothing, offset, blur, spread, multiple, alpha) in [
        (0.0, 0.0, [0.0, 2.0], 3.0, 0.0, false, 1.0),
        (3.25, 0.8, [-4.0, -1.0], 6.0, 1.0, true, 1.0),
        (5.0, 0.3, [7.5, 4.0], 2.0, -2.0, true, 1.0),
        (7.0, 0.0, [1.0, 1.0], 0.0, 1.5, false, 1.0),
        (6.0, 0.0, [0.0, 0.0], 20.0, -0.5, false, 1.0),
        (3.25, 0.0, [-4.0, -1.0], 6.0, 1.0, true, 0.14),
        (4.0, 0.0, [1.0, 2.0], 3.0, 0.0, false, 0.5),
    ] {
        for scale in [1.0, 1.25, 2.0] {
            let mut list = DrawList::new();
            let mut decoration = QuadDecoration::default();
            decoration.shadows.push(BoxShadow::new(
                offset,
                blur,
                spread,
                Color::from_srgb8(53, 15, 123, 80),
                false,
            ));
            if multiple {
                decoration.shadows.push(BoxShadow::new(
                    [2.5, -1.0],
                    2.5,
                    0.25,
                    Color::from_srgb8(20, 42, 19, 123),
                    false,
                ));
            }
            let id = list.push_decoration(&decoration);
            let paint = QuadPaint::default().with(|p| {
                p.decoration = Some(id);
                p.corners = Corners::all(radius);
                if blur == 0.0 {
                    p.corners.top_left = 1.0;
                }
                p.corner_smoothing = smoothing;
                p.border_color = Color::BLACK;
            });
            list.push_quad(
                Rect::new(9.5, 23.0, 61.0, 13.5),
                Color::from_linear(1.0, 1.0, 1.0, alpha),
                BorderWidths::all(1.0),
                1.0,
                paint,
            );
            prepare(&mut r, &list, scale);
            let frame = &r.frame;
            let Op::Draw(draw) = &frame.scene.ops[0] else {
                unreachable!()
            };
            let Some(Spans::RoundedSolidCard { flat, .. }) = frame.scene.quad_spans(0) else {
                panic!("missing card spans")
            };
            if blur > 0.0 {
                assert!(flat[0] < flat[1]);
            }
            let quad = &frame.scene.quads[0];
            let mut scratch = Scratch::default();
            frame.replay(&mut scratch, frame.extent).unwrap();
            for y in draw.bounds.y0..draw.bounds.y1 {
                for x in draw.bounds.x0..draw.bounds.x1 {
                    let src = quad.paint_clipped(
                        quad.style(&frame.scene.quad_styles),
                        frame.point(x, y),
                        1.0,
                        1.0,
                        false,
                    );
                    let expected = dither_srgb(src, x as usize, y as usize);
                    assert_eq!(
                        crate::pixel::rgba8(scratch.canvases[0].sample(x, y)),
                        crate::pixel::rgba8(expected),
                        "@ {x} {y}, blur {blur} scale {scale}"
                    );
                }
            }
        }
    }
}

#[test]
fn fixed_point_strips_match_unbinned_float_replay_and_partial_bands() {
    use fret_render::{
        BoxShadow, FontSource, GlyphKey, Gradient, GradientColorSpace, GradientStop,
        PositionedGlyph,
    };
    use skrifa::{FontRef, MetadataProvider};
    let font = font_test_data::AHEM;
    let fonts = font_resolver(|_| Some(FontSource::new(font, 0, &[], false, None)));
    let glyph_id = FontRef::new(font)
        .unwrap()
        .charmap()
        .map('A')
        .unwrap()
        .to_u32() as u16;
    let mut renderer = CpuUiRenderer::new();
    for saturation in [None, Some(1.0), Some(0.4)] {
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, 521.0, 512.0),
            Color::from_srgb8(239, 248, 255, 255),
            Default::default(),
            1.0,
            Default::default(),
        );
        let mut decoration = QuadDecoration::default();
        decoration.shadows.push(BoxShadow::new(
            [2.5, -1.5],
            7.0,
            1.0,
            Color::from_srgb8(4, 3, 19, 123),
            false,
        ));
        let shadow = list.push_decoration(&decoration);
        let gradient = list.push_decoration(&QuadDecoration::default().with(|d| {
            d.gradient = Some(Gradient::Linear {
                angle: 0.75,
                color_space: GradientColorSpace::Linear,
                stops: [
                    (0.0, Color::from_srgb8(0, 80, 180, 170)),
                    (1.0, Color::from_srgb8(255, 0, 0, 15)),
                ]
                .into_iter()
                .map(|(offset, color)| GradientStop { offset, color })
                .collect(),
            });
        }));
        for i in 0..7 {
            let y = 17.0 + 68.0 * i as f32;
            list.push_quad(
                Rect::new(21.0, y, 463.0, 56.0),
                Color::from_srgb8(38, 44, 58, 255),
                BorderWidths::all(1.0),
                1.0,
                QuadPaint::default().with(|p| {
                    p.corners = Corners::all(6.0);
                    p.border_color = Color::BLACK;
                    p.decoration = Some(shadow);
                }),
            );
            list.push_quad(
                Rect::new(25.0, y + 3.0, 400.0, 43.0),
                Color::WHITE,
                Default::default(),
                0.7,
                QuadPaint::default().with(|p| p.decoration = Some(gradient)),
            );
            list.push_glyph_run(
                &[PositionedGlyph {
                    key: GlyphKey {
                        glyph_id,
                        size_px_q4: 32 * 16,
                        ..Default::default()
                    },
                    x: 58.0,
                    y: y + 45.0,
                }],
                Color::from_srgb8(255, 244, 222, 240),
            );
        }
        if let Some(saturation) = saturation {
            for y in [49.0, 213.0] {
                list.push(DrawCmd::BackdropBlur {
                    bounds: Rect::new(32.0, y, 450.0, 173.0),
                    corners: Corners::all(9.0),
                    radius: 9.0,
                    opacity: 0.81,
                    saturation,
                });
            }
        }
        let render = |r: &mut CpuUiRenderer, p: &mut [u8], damage| {
            r.render(
                &list,
                crate::CpuTarget::new(p, 521, 512, 521 * 4, Default::default(), 1.0),
                damage,
                &fonts,
            )
            .unwrap()
        };
        let mut full = vec![0; 521 * 512 * 4];
        renderer.set_threads(1);
        assert_eq!(
            render(&mut renderer, &mut full, DamageRegion::FULL).missing_glyphs,
            0
        );
        let frame = &renderer.frame;
        assert!(frame.scene.sdr(frame.extent));
        assert!(renderer.scratch.sdr.pixels.capacity() <= 521 * (64 + 4 * 9));
        // Rendering releases the frame's mask pins. Prepare a separate full
        // frame and keep its pins live through the untiled float oracle.
        let mut frame = Frame {
            extent: frame.extent,
            scale: 1.0,
            glyph_presentation: frame.glyph_presentation,
            ..Frame::default()
        };
        frame
            .scene
            .prepare(
                &crate::scene::Setup {
                    list: &list,
                    fonts: &fonts,
                    world: false,
                    clear: Color::TRANSPARENT,
                    textures: &frame.textures,
                    material: None,
                    replay: &[frame.extent],
                    extent: frame.extent,
                    scale: 1.0,
                    backdrop: BackdropPolicy::Blur,
                },
                &mut frame.replay[..1],
                (&mut renderer.glyphs, &mut renderer.private_glyphs),
            )
            .unwrap();
        assert_eq!(frame.scene.masks.len(), 7);
        let mut reference = Scratch::default();
        frame.replay(&mut reference, frame.extent).unwrap();
        for (i, (&p, actual)) in reference.canvases[0]
            .pixels
            .iter()
            .zip(full.as_chunks::<4>().0)
            .enumerate()
        {
            let expected = crate::pixel::rgba8(p);
            assert!(
                actual
                    .iter()
                    .zip(expected)
                    .all(|(&a, b)| a.abs_diff(b) <= 1),
                "{i}: {actual:?} vs {expected:?}"
            );
        }
        renderer.set_threads(4);
        let mut output = vec![0; full.len()];
        render(&mut renderer, &mut output, DamageRegion::FULL);
        assert!(output == full);
        let damage = DamageRegion::from(Rect::new(18.0, 38.0, 470.0, 442.0));
        for row in output
            .as_chunks_mut::<{ 521 * 4 }>()
            .0
            .iter_mut()
            .skip(38)
            .take(442)
        {
            row[18 * 4..488 * 4].fill(17);
        }
        render(&mut renderer, &mut output, damage);
        assert!(output == full);
    }
}

#[test]
fn uniform_bypass_and_precision_are_independent_of_damage() {
    let mut r = CpuUiRenderer::new();
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 160.0, 144.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    prepare(&mut r, &list, 1.0);
    assert!(r.frame.scene.sdr(r.frame.extent));
    assert_eq!(r.scratch.sdr.pixels.capacity(), 0);
    for value in [1.1, -0.01, f32::NAN, f32::INFINITY] {
        let mut list = list.clone();
        list.push_quad(
            Rect::new(140.0, 130.0, 8.0, 8.0),
            Color::from_linear(value, 0.1, 0.1, 0.7),
            Default::default(),
            1.0,
            Default::default(),
        );
        let mut pixels = vec![0; 160 * 144 * 4];
        r.render(
            &list,
            crate::CpuTarget::new(&mut pixels, 160, 144, 640, Default::default(), 1.0),
            DamageRegion::from(Rect::new(0.0, 0.0, 10.0, 10.0)),
            &font_resolver(|_| None),
        )
        .unwrap();
        assert!(!r.frame.scene.sdr(r.frame.extent));
    }
}

#[test]
fn opaque_occlusion_matches_full_background_and_deep_stacks_keep_float_precision() {
    let mut list = DrawList::new();
    let mut renderer = CpuUiRenderer::new();
    renderer.set_clear_color(Color::from_srgb8(238, 244, 252, 255));
    for x in 0..20 {
        list.push_quad(
            Rect::new(7.0 * x as f32, 6.0, 17.0, 130.0),
            Color::from_srgb8(32, 68, 54, 255),
            Default::default(),
            1.0,
            QuadPaint::default().with(|p| p.corners = Corners::all(3.0)),
        );
    }
    let mut output = vec![0; 160 * 144 * 4];
    renderer
        .render(
            &list,
            crate::CpuTarget::new(&mut output, 160, 144, 640, Default::default(), 1.0),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
    let f = &renderer.frame;
    assert!(f.scene.sdr(f.extent));
    let mut canvas = Canvas::<Pixel16> {
        rect: f.extent,
        pixels: vec![crate::pixel::pixel16(f.clear); f.extent.area()],
        ..Default::default()
    };
    let mut blur = Blur::default();
    let mut lut = span::GlyphLut16::default();
    for draw in f.scene.draws(f.extent) {
        f.draw(draw, &mut canvas, &mut blur, &mut lut, true);
    }
    for (&actual, p) in output.as_chunks::<4>().0.iter().zip(canvas.pixels) {
        assert_eq!(actual, p.encoded(Default::default()));
    }
    for _ in 0..100 {
        list.push_quad(
            Rect::new(8.0, 5.0, 16.0, 126.0),
            Color::WHITE,
            Default::default(),
            0.000006,
            Default::default(),
        );
    }
    prepare(&mut renderer, &list, 1.0);
    assert!(!renderer.frame.scene.sdr(renderer.frame.extent));
}

#[test]
fn bottom_edits_do_not_change_precision_in_retained_top_strip() {
    let mut renderer = CpuUiRenderer::new();
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 160.0, 144.0),
        Color::BLACK,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_quad(
        Rect::new(0.0, 0.0, 160.0, 48.0),
        Color::WHITE,
        Default::default(),
        0.00015,
        Default::default(),
    );
    let mut draw = |list: &DrawList, p: &mut [u8], damage| {
        renderer
            .render(
                list,
                crate::CpuTarget::new(p, 160, 144, 640, Default::default(), 1.0),
                damage,
                &font_resolver(|_| None),
            )
            .unwrap();
    };
    let bottom = Rect::new(0.0, 130.0, 160.0, 14.0);
    for blur in [false, true] {
        if blur {
            list.push(DrawCmd::BackdropBlur {
                bounds: Rect::new(80.0, 12.0, 48.0, 32.0),
                corners: Corners::all(4.0),
                radius: 3.0,
                opacity: 1.0,
                saturation: 1.2,
            });
        }
        for layer in [false, true] {
            let mut partial = vec![99; 640 * 144];
            draw(&list, &mut partial, DamageRegion::FULL);
            assert_eq!(partial[0], 1);
            let mut edited = list.clone();
            if layer {
                edited.push(DrawCmd::PushLayer {
                    bounds: bottom,
                    opacity: 0.5,
                    blend_mode: BlendMode::SrcOver,
                    effect: None,
                });
            }
            edited.push_quad(
                bottom,
                if layer {
                    Color::WHITE
                } else {
                    Color::from_linear(2.0, 0.0, 0.0, 1.0)
                },
                Default::default(),
                1.0,
                Default::default(),
            );
            if layer {
                edited.push(DrawCmd::PopLayer);
            }
            draw(&edited, &mut partial, DamageRegion::from(bottom));
            let mut full = vec![0; partial.len()];
            draw(&edited, &mut full, DamageRegion::FULL);
            assert_eq!(partial[..4], full[..4]);
            assert!(partial == full);
        }
    }
}

#[test]
fn large_backdrop_reconstructs_once_and_matches_untiled_replay() {
    let mut list = DrawList::new();
    let mut renderer = CpuUiRenderer::new();
    let mut output = vec![0; 32 * 512 * 4];
    list.push_quad(
        Rect::new(0.0, 90.0, 32.0, 240.0),
        Color::WHITE,
        Default::default(),
        0.65,
        Default::default(),
    );
    list.push(DrawCmd::BackdropBlur {
        bounds: Rect::new(0.0, 0.0, 32.0, 512.0),
        corners: Default::default(),
        radius: 512.0,
        opacity: 1.0,
        saturation: 1.0,
    });
    renderer
        .render(
            &list,
            crate::CpuTarget::new(&mut output, 32, 512, 128, Default::default(), 1.0),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
    assert_eq!(renderer.scratch.blur.passes, 1);
    let frame = &renderer.frame;
    let mut reference = Scratch::default();
    frame.replay(&mut reference, frame.extent).unwrap();
    for (&actual, &expected) in output
        .as_chunks::<4>()
        .0
        .iter()
        .zip(&reference.canvases[0].pixels)
    {
        assert_eq!(actual, crate::pixel::rgba8(expected));
    }
}

#[test]
fn precision_includes_the_entire_strip_halo_even_for_one_dirty_pixel() {
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 160.0, 48.0),
        Color::WHITE,
        Default::default(),
        0.00015,
        Default::default(),
    );
    list.push_quad(
        Rect::new(90.0, 66.0, 32.0, 8.0),
        Color::from_linear(2.0, 0.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::BackdropBlur {
        bounds: Rect::new(80.0, 50.0, 60.0, 14.0),
        corners: Default::default(),
        radius: 12.0,
        opacity: 1.0,
        saturation: 1.0,
    });
    let mut renderer = CpuUiRenderer::new();
    renderer.set_clear_color(Color::BLACK);
    let mut draw = |damage| {
        let mut out = vec![99; 640 * 144];
        renderer
            .render(
                &list,
                crate::CpuTarget::new(&mut out, 160, 144, 640, Default::default(), 1.0),
                damage,
                &font_resolver(|_| None),
            )
            .unwrap();
        out[0]
    };
    assert_eq!(
        draw(DamageRegion::FULL),
        draw(Rect::new(0.0, 0.0, 1.0, 1.0).into())
    );
}

#[test]
fn opaque_background_uses_binned_roots_and_skips_disjoint_subtrees() {
    let mut list = DrawList::new();
    let mut r = CpuUiRenderer::new();
    for y in [0.0, 64.0] {
        let bounds = Rect::new(0.0, y, 40.0, 32.0);
        list.push(DrawCmd::PushLayer {
            bounds,
            opacity: 0.8,
            blend_mode: BlendMode::SrcOver,
            effect: None,
        });
        list.push_quad(
            bounds,
            Color::BLACK,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push(DrawCmd::PopLayer);
    }
    list.push_quad(
        Rect::new(0.0, 64.0, 160.0, 80.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    prepare(&mut r, &list, 1.0);
    let f = &r.frame;
    for end in [128, 144] {
        let left = PixelRect::from_edges([[0, 64], [160, end]]);
        let right = PixelRect { x0: 64, ..left };
        assert!(f.scene.roots(left).eq([3, 6]));
        assert!(f.scene.roots(right).eq([6]));
        assert!(!f.opaque_background(left, f.scene.roots(left).next()));
        assert!(f.opaque_background(right, f.scene.roots(right).next()));
    }
}
