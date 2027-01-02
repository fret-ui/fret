use std::cell::Cell;

use font_test_data::{AHEM, CBDT, NOTO_SERIF_DISPLAY_TRIMMED};
use fret_render::{
    Affine2d, BlendMode, ClipShape, DrawCmd, FontSource, GlyphKey, GlyphRunSource, PositionedGlyph,
    SnapMode, font_resolver,
};
use skrifa::{FontRef, MetadataProvider};

use super::*;

const WIDTH: usize = 128;
const HEIGHT: usize = 64;

fn font_source(data: &[u8]) -> FontSource<'_> {
    FontSource::new(data, 0, &[], false, None)
}

fn glyph(data: &[u8], ch: char, size: f32, [x, y]: [f32; 2]) -> PositionedGlyph {
    let face = FontRef::new(data).unwrap();
    PositionedGlyph {
        key: GlyphKey {
            glyph_id: face.charmap().map(ch).unwrap().to_u32() as u16,
            size_px_q4: (size * 16.0) as u16,
            ..GlyphKey::default()
        },
        x,
        y,
    }
}

fn render_text(
    renderer: &mut CpuUiRenderer,
    list: &DrawList,
    fonts: &dyn FontResolver,
    pixels: &mut [u8],
    scale_factor: f32,
    damage: DamageRegion,
) -> CpuFrameStats {
    renderer
        .render(
            list,
            CpuTarget {
                pixels: crate::Pixels::Bytes(pixels),
                width: WIDTH as u32,
                height: HEIGHT as u32,
                stride: WIDTH * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor,
            },
            damage,
            fonts,
        )
        .unwrap()
}

fn check_dirty_pixel(
    list: &DrawList,
    fonts: &dyn FontResolver,
    scale: f32,
    [x, y]: [usize; 2],
    clear: Color,
) -> u8 {
    let render = |damage| {
        let mut pixels = vec![17; WIDTH * HEIGHT * 4];
        let mut renderer = CpuUiRenderer::new();
        renderer.set_clear_color(clear);
        render_text(&mut renderer, list, fonts, &mut pixels, scale, damage);
        let start = (y * WIDTH + x) * 4;
        <[u8; 4]>::try_from(&pixels[start..start + 4]).unwrap()
    };
    let dirty = Rect::new(x as f32 / scale, y as f32 / scale, 1.0 / scale, 1.0 / scale);
    let expected = render(DamageRegion::FULL);
    assert_eq!(render(DamageRegion::from(dirty)), expected);
    expected[3]
}

#[test]
fn full_damage_culls_offscreen_ink_and_reuses_its_bounds_before_font_lookup() {
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph(AHEM, 'A', 24.0, [1000.0, 36.0])], Color::WHITE);
    let lookups = std::cell::Cell::new(0);
    let fonts = font_resolver(|_| {
        lookups.set(lookups.get() + 1);
        Some(font_source(AHEM))
    });
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    let mut renderer = CpuUiRenderer::new();
    for _ in 0..2 {
        let stats = render_text(
            &mut renderer,
            &list,
            &fonts,
            &mut pixels,
            1.0,
            DamageRegion::FULL,
        );
        assert_eq!(stats.missing_glyphs, 0);
        assert_eq!(lookups.get(), 1);
        assert_eq!(renderer.glyphs.rasterizations, 0);
        assert_eq!(
            renderer.glyphs.resident_bytes(),
            glyph::CLIPPED_INK_ENTRY_BYTES
        );
    }
}

#[test]
fn small_disjoint_damage_does_not_rasterize_offscreen_text() {
    let glyphs = [
        glyph(AHEM, 'A', 24.0, [43.0, 36.0]),
        glyph(AHEM, 'B', 24.0, [72.0, 36.0]),
    ];
    let mut list = DrawList::new();
    list.push_glyph_run(&glyphs, Color::WHITE);
    let fonts = font_resolver(|_| Some(font_source(AHEM)));
    let mut damage = DamageRegion::from(Rect::new(6.0, 24.0, 1.0, 1.0));
    damage.add(Rect::new(115.0, 24.0, 1.0, 1.0));
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    let mut renderer = CpuUiRenderer::new();
    let clipped_bytes = 2 * glyph::CLIPPED_INK_ENTRY_BYTES;

    for _ in 0..2 {
        let stats = render_text(&mut renderer, &list, &fonts, &mut pixels, 1.0, damage);
        assert_eq!(stats.pixels_touched, 2);
        assert_eq!(renderer.glyphs.rasterizations, 0);
        assert_eq!(renderer.glyphs.resident_bytes(), clipped_bytes);
    }

    let mut stroked = DrawList::new();
    let run = stroked.append_glyphs_at(&glyphs, [0.0; 2]);
    stroked.push_glyph_pass(run, Color::WHITE, [0.0; 2], 6.0);
    render_text(&mut renderer, &stroked, &fonts, &mut pixels, 1.0, damage);
    assert_eq!(renderer.glyphs.rasterizations, 0);
    let clipped_before_masks = renderer.glyphs.resident_bytes();

    render_text(
        &mut renderer,
        &list,
        &fonts,
        &mut pixels,
        1.0,
        DamageRegion::FULL,
    );
    assert_eq!(renderer.glyphs.rasterizations, 2);
    assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));

    list.clear();
    list.push_glyph_run(&glyphs[..1], Color::WHITE);
    render_text(&mut renderer, &list, &fonts, &mut pixels, 1.0, damage);
    // The masks have the same size. The offscreen hit must leave A as the oldest.
    let one_mask = (renderer.glyphs.resident_bytes() - clipped_before_masks) / 2;
    renderer.glyphs.set_max_bytes(one_mask);
    list.clear();
    list.push_glyph_run(&glyphs[1..], Color::WHITE);
    render_text(
        &mut renderer,
        &list,
        &fonts,
        &mut pixels,
        1.0,
        DamageRegion::FULL,
    );
    assert_eq!(renderer.glyphs.rasterizations, 2);
}

#[test]
fn private_text_under_an_empty_or_disjoint_clip_skips_font_resolution() {
    let lookups = Cell::new(0);
    let fonts = font_resolver(|_| {
        lookups.set(lookups.get() + 1);
        Some(font_source(AHEM))
    });
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    let mut renderer = CpuUiRenderer::new();
    for clip in [Rect::default(), Rect::new(41.0, 0.0, 44.0, 64.0)] {
        let mut list = DrawList::new();
        list.push(DrawCmd::PushClip(ClipShape::rect(clip)));
        list.append_glyphs_at(&[glyph(AHEM, 'A', 14.0, [52.0, 36.0])], [0.0; 2]);
        list.push_glyph_pass(
            GlyphRunSource::PrivateText { start: 0, count: 1 },
            Color::WHITE,
            [0.0; 2],
            0.0,
        );
        list.push(DrawCmd::PopClip);
        let damage = DamageRegion::from(Rect::new(6.0, 24.0, 1.0, 1.0));
        render_text(&mut renderer, &list, &fonts, &mut pixels, 1.0, damage);
        assert_eq!(lookups.get(), 0);
        assert!(renderer.private_glyphs.is_none());
    }
}

#[test]
fn dirty_text_uses_ink_bearing_instead_of_its_pen() {
    let font = NOTO_SERIF_DISPLAY_TRIMMED;
    let fonts = font_resolver(|_| Some(font_source(font)));
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph(font, 'j', 80.0, [40.0, 44.0])], Color::WHITE);
    assert!(check_dirty_pixel(&list, &fonts, 1.0, [39, 62], Color::TRANSPARENT) > 0);
}

#[test]
fn dirty_text_keeps_transformed_fill_and_stroke_ink() {
    let fonts = font_resolver(|_| Some(font_source(AHEM)));
    let transform = Affine2d::from_cols([1.0, 0.5], [-0.5, 1.0], [14.25, 1.5]);
    for (stroke, pixel) in [(0.0, [29, 32]), (6.0, [25, 30])] {
        let mut list = DrawList::new();
        list.push_transform_with_snap(transform.matrix(), SnapMode::Preserve);
        let run = list.append_glyphs_at(&[glyph(AHEM, 'A', 24.0, [14.0, 24.0])], [0.0; 2]);
        list.push_glyph_pass(run, Color::WHITE, [2.0, 1.0], stroke);
        list.push(DrawCmd::PopTransform);
        assert!(check_dirty_pixel(&list, &fonts, 1.25, pixel, Color::TRANSPARENT) > 0);
    }
}

#[test]
fn dirty_backdrop_replays_text_in_its_halo() {
    let fonts = font_resolver(|_| Some(font_source(AHEM)));
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph(AHEM, 'A', 24.0, [48.0, 36.0])], Color::WHITE);
    list.push(DrawCmd::BackdropBlur {
        bounds: Rect::new(45.0, 24.0, 1.0, 1.0),
        corners: Default::default(),
        radius: 4.0,
        opacity: 1.0,
        saturation: 1.0,
    });
    assert!(check_dirty_pixel(&list, &fonts, 1.0, [45, 24], Color::TRANSPARENT) > 0);
}

#[test]
fn dirty_text_without_outline_bounds_replays_bitmap_ink() {
    let fonts = font_resolver(|_| Some(font_source(CBDT)));
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph(CBDT, '😀', 32.0, [32.0, 42.0])], Color::WHITE);
    assert!(check_dirty_pixel(&list, &fonts, 1.0, [45, 29], Color::TRANSPARENT) > 0);
}

#[test]
fn dirty_destination_mask_keeps_its_bounds_from_offscreen_text() {
    let fonts = font_resolver(|_| Some(font_source(AHEM)));
    let mut list = DrawList::new();
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::DstIn,
        bounds: Rect::new(8.0, 0.0, 2.0, 64.0),
        effect: None,
    });
    list.push_glyph_run(&[glyph(AHEM, 'A', 24.0, [80.0, 40.0])], Color::WHITE);
    list.push(DrawCmd::PopLayer);
    assert_eq!(
        check_dirty_pixel(&list, &fonts, 1.0, [40, 24], Color::WHITE),
        0
    );
}

#[test]
fn world_material_unwind_restores_screen_rendering_and_frame_pins() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    struct Panicking;
    impl CpuMaterialHook for Panicking {
        fn supports(&self, _: MaterialId) -> bool {
            true
        }
        fn sample(&self, _: CpuMaterialSample<'_>) -> Color {
            panic!("material failed")
        }
    }
    let mut renderer = CpuUiRenderer::new();
    let clear = Color::from_srgb8(255, 0, 0, 255);
    renderer.set_clear_color(clear);
    renderer.set_material_hook(Some(Box::new(Panicking)));
    let mut list = DrawList::new();
    let g = glyph(AHEM, 'A', 24.0, [10.25, 32.0]);
    list.push_glyph_run(&[g], Color::WHITE);
    list.push_glyph_pass(
        GlyphRunSource::PrivateText { start: 0, count: 1 },
        Color::WHITE,
        [0.0; 2],
        0.0,
    );
    let fonts = font_resolver(|_| Some(font_source(AHEM)));
    let surface = fret_render::UiSurface::WorldSpace3D {
        width: 64.0,
        height: 64.0,
        pixels_per_unit: 64.0,
        raster_scale: 1.0,
        model_matrix: Affine2d::IDENTITY.matrix(),
    };
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    let world = |r: &mut CpuUiRenderer, list: &DrawList, pixels: &mut [u8]| {
        r.render_world(
            list,
            CpuTarget::new(
                pixels,
                WIDTH as u32,
                HEIGHT as u32,
                WIDTH * 4,
                Default::default(),
                1.0,
            ),
            surface,
            Affine2d::IDENTITY.matrix(),
            &fonts,
        )
        .unwrap()
    };
    world(&mut renderer, &list, &mut pixels);
    let raster = std::ptr::from_ref(renderer.world.as_deref().unwrap());
    list.push_material(Rect::new(0.0, 0.0, 12.0, 12.0), MaterialId(1), &[], 1.0, 4);
    assert!(
        catch_unwind(AssertUnwindSafe(|| world(
            &mut renderer,
            &list,
            &mut pixels
        )))
        .is_err()
    );
    assert_eq!(renderer.clear, clear);
    assert!(!renderer.glyphs.world_space);
    assert!(!renderer.private_glyphs.as_ref().unwrap().world_space);
    assert!(renderer.frame.scene.masks.is_empty());
    assert_eq!(
        raster,
        std::ptr::from_ref(renderer.world.as_deref().unwrap())
    );
    renderer.set_material_hook(None);
    render_text(
        &mut renderer,
        &list,
        &fonts,
        &mut pixels,
        1.0,
        DamageRegion::FULL,
    );
    let mut reference = CpuUiRenderer::new();
    reference.set_clear_color(clear);
    let mut expected = vec![0; pixels.len()];
    render_text(
        &mut reference,
        &list,
        &fonts,
        &mut expected,
        1.0,
        DamageRegion::FULL,
    );
    assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
    assert!(pixels == expected);
}

#[test]
fn chained_spatial_damage_falls_back_before_reaching_the_end() {
    use fret_render::LayerEffect;
    const N: usize = 2048;
    let mut list = DrawList::new();
    let effect = list.push_layer_effect(LayerEffect::default().with_blur(0.25));
    for x in (0..N).rev() {
        let bounds = Rect::new((2 * x) as f32, 0.0, 2.0, 1.0);
        list.push(DrawCmd::PushLayer {
            opacity: 1.0,
            blend_mode: BlendMode::SrcOver,
            bounds,
            effect: Some(effect),
        });
        list.push_quad(
            bounds,
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push(DrawCmd::PopLayer);
    }
    // Leave a gap beyond the chain. Only the work cap can reach the last column.
    let width = (N * 2 + 32) as u32;
    let mut renderer = CpuUiRenderer::new();
    let draw = |renderer: &mut CpuUiRenderer, pixels: &mut [u8], damage| {
        renderer
            .render(
                &list,
                CpuTarget::new(
                    pixels,
                    width,
                    1,
                    width as usize * 4,
                    Default::default(),
                    1.0,
                ),
                damage,
                &font_resolver(|_| None),
            )
            .unwrap()
    };
    let mut expected = vec![0; width as usize * 4];
    draw(&mut renderer, &mut expected, DamageRegion::FULL);
    let mut partial = expected.clone();
    partial[..4].fill(0);
    let stats = draw(
        &mut renderer,
        &mut partial,
        Rect::new(0.0, 0.0, 1.0, 1.0).into(),
    );
    assert_eq!(stats.commands_drawn, N);
    assert_eq!(stats.pixels_touched, 1);
    assert_eq!(renderer.frame.replay[0], renderer.frame.extent);
    assert_eq!(partial, expected);
}

#[test]
fn cursor_damage_skips_distant_layer_resources_and_counts_offscreen_casters() {
    use fret_render::{DropShadow, LayerEffect, UvRect};
    let lookups = Cell::new(0);
    let fonts = font_resolver(|id| {
        lookups.set(lookups.get() + 1);
        (id == 0).then(|| font_source(AHEM))
    });
    let distant = Rect::new(80.0, 8.0, 42.0, 40.0);
    let cursor = Rect::new(4.0, 30.0, 2.0, 18.0);
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    for opacity in [0.0, 1.0] {
        let mut list = DrawList::new();
        let shadow = list.push_layer_effect(
            LayerEffect::default().with_drop_shadow(DropShadow::new([3.0, 1.0], 1.0, Color::BLACK)),
        );
        for (effect, inside) in [(None, false), (Some(shadow), false), (Some(shadow), true)] {
            if !inside {
                list.push(DrawCmd::PushClip(ClipShape::rect(distant)));
            }
            list.push(DrawCmd::PushLayer {
                opacity: if effect.is_some() { opacity } else { 1.0 },
                blend_mode: BlendMode::SrcOver,
                bounds: distant,
                effect,
            });
            if inside {
                list.push(DrawCmd::PushClip(ClipShape::rect(distant)));
            }
            let a = glyph(AHEM, 'A', 16.0, [88.0, 33.0]);
            let mut missing = a;
            missing.key.font_id = 1;
            list.push_glyph_run(&[a, missing], Color::WHITE);
            list.push_sprite(
                distant,
                TextureId(1),
                UvRect::FULL,
                Color::WHITE,
                Default::default(),
            );
            list.push_material(distant, MaterialId(1), &[], 1.0, 4);
            list.push(DrawCmd::RenderSlot {
                bounds: distant,
                id: 4,
            });
            list.push_quad(
                distant,
                Color::BLACK,
                Default::default(),
                1.0,
                Default::default(),
            );
            if inside {
                list.extend_commands([DrawCmd::PopClip, DrawCmd::PopLayer]);
            } else {
                list.extend_commands([DrawCmd::PopLayer, DrawCmd::PopClip]);
            }
        }
        for (radius, opacity) in [(0.0, 1.0), (3.0, 0.0)] {
            list.push(DrawCmd::BackdropBlur {
                bounds: distant,
                radius,
                opacity,
                corners: Default::default(),
                saturation: 1.0,
            });
        }
        list.push_quad(
            cursor,
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        let mut renderer = CpuUiRenderer::new();
        for _ in 0..2 {
            let stats = render_text(
                &mut renderer,
                &list,
                &fonts,
                &mut pixels,
                1.0,
                cursor.into(),
            );
            assert_eq!(
                stats,
                CpuFrameStats {
                    pixels_touched: 36,
                    commands_drawn: 1,
                    ..Default::default()
                }
            );
            assert_eq!(renderer.glyphs.rasterizations, 0);
            assert_eq!(lookups.get(), 0);
        }
    }
    let mut list = DrawList::new();
    let caster = Rect::new(-8.0, 30.0, 2.0, 18.0);
    let shadow = list.push_layer_effect(LayerEffect::default().with_drop_shadow(DropShadow::new(
        [12.0, 0.0],
        0.0,
        Color::BLACK,
    )));
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds: caster,
        effect: Some(shadow),
    });
    list.push_quad(
        caster,
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PopLayer);
    let stats = render_text(
        &mut CpuUiRenderer::new(),
        &list,
        &fonts,
        &mut pixels,
        1.0,
        cursor.into(),
    );
    assert_eq!(
        stats,
        CpuFrameStats {
            pixels_touched: 36,
            commands_drawn: 1,
            ..Default::default()
        }
    );
    let offset = (30 * WIDTH + 4) * 4;
    assert_eq!(&pixels[offset..offset + 4], &[0, 0, 0, 255]);
}

#[test]
fn distance_tile_padding_expands_clearing_layers_on_cold_and_warm_damage() {
    use fret_render::TextRenderMode;
    let fonts = font_resolver(|_| Some(font_source(AHEM)));
    for mode in [TextRenderMode::Sdf, TextRenderMode::Mtsdf] {
        for blend_mode in [BlendMode::DstIn, BlendMode::SrcIn] {
            let mut list = DrawList::new();
            list.push(DrawCmd::PushLayer {
                opacity: 1.0,
                blend_mode,
                bounds: Rect::new(35.0, 0.0, 58.0, 64.0),
                effect: None,
            });
            list.push_glyph_run(&[glyph(AHEM, 'A', 48.0, [40.0, 44.0])], Color::WHITE);
            list.push(DrawCmd::PopLayer);
            let renderer = || {
                let mut r = CpuUiRenderer::new();
                r.set_clear_color(Color::WHITE);
                r.glyphs.set_text_render_mode(mode);
                r
            };
            let mut expected = vec![0; WIDTH * HEIGHT * 4];
            render_text(
                &mut renderer(),
                &list,
                &fonts,
                &mut expected,
                1.0,
                DamageRegion::FULL,
            );
            let x = 34;
            let at = (30 * WIDTH + x) * 4;
            assert_eq!(expected[at + 3], 0, "{mode:?} {blend_mode:?}");
            let mut r = renderer();
            for phase in ["cold", "warm", "disabled"] {
                if phase == "warm" {
                    render_text(
                        &mut r,
                        &list,
                        &fonts,
                        &mut expected,
                        1.0,
                        DamageRegion::FULL,
                    );
                }
                if phase == "disabled" {
                    r.glyphs.set_max_bytes(0);
                }
                let mut partial = expected.clone();
                partial[at..at + 4].fill(255);
                render_text(
                    &mut r,
                    &list,
                    &fonts,
                    &mut partial,
                    1.0,
                    Rect::new(x as f32, 30.0, 1.0, 1.0).into(),
                );
                assert!(partial == expected, "{mode:?} {blend_mode:?} {phase}");
            }
        }
    }
}

#[test]
fn unrepresentable_shadow_canvas_is_an_allocation_error() {
    use fret_render::{DropShadow, LayerEffect};
    let mut renderer = CpuUiRenderer::new();
    for offset in [[4294967296.0, 0.0], [0.0, -4294967296.0], [1e22, 0.0]] {
        let mut list = DrawList::new();
        let bounds = Rect::new(0.0, 0.0, 2.0, 2.0);
        let effect = list.push_layer_effect(
            LayerEffect::default().with_drop_shadow(DropShadow::new(offset, 0.0, Color::BLACK)),
        );
        list.push(DrawCmd::PushLayer {
            opacity: 1.0,
            blend_mode: BlendMode::SrcOver,
            bounds,
            effect: Some(effect),
        });
        list.push_quad(
            bounds,
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push(DrawCmd::PopLayer);
        let mut pixels = [71; 16];
        let result = renderer.render(
            &list,
            CpuTarget::new(&mut pixels, 2, 2, 8, Default::default(), 1.0),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        );
        assert_eq!(result, Err(CpuRenderError::AllocationLimit));
        assert_eq!(pixels, [71; 16]);
    }
}

#[test]
fn spatial_text_overflow_expands_replay_before_root_draws_are_culled() {
    use fret_render::{DropShadow, LayerEffect, UvRect};
    let mut list = DrawList::new();
    let bounds = Rect::new(104.0, 0.0, 2.0, 4.0);
    let effect = list.push_layer_effect(LayerEffect::default().with_drop_shadow(DropShadow::new(
        [24.0, 0.0],
        1.0,
        Color::BLACK,
    )));
    let caster = Rect::new(4.0, 4.0, 22.0, 40.0);
    list.push_sprite(
        caster,
        TextureId(1),
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: Some(effect),
    });
    list.push(DrawCmd::PushClip(ClipShape::rect(caster)));
    list.push_glyph_run(&[glyph(AHEM, 'A', 16.0, [8.0, 32.0])], Color::WHITE);
    list.extend_commands([DrawCmd::PopClip, DrawCmd::PopLayer]);
    let fonts = font_resolver(|_| Some(font_source(AHEM)));
    let damage = Rect::new(36.0, 25.0, 1.0, 1.0).into();
    let mut expected = vec![0; WIDTH * HEIGHT * 4];
    let mut partial = expected.clone();
    render_text(
        &mut CpuUiRenderer::new(),
        &list,
        &fonts,
        &mut expected,
        1.0,
        DamageRegion::FULL,
    );
    let mut renderer = CpuUiRenderer::new();
    for _ in 0..2 {
        partial.fill(0);
        let stats = render_text(&mut renderer, &list, &fonts, &mut partial, 1.0, damage);
        assert_eq!(
            stats,
            CpuFrameStats {
                commands_drawn: 1,
                pixels_touched: 1,
                missing_textures: 1,
                ..Default::default()
            }
        );
        let i = (25 * WIDTH + 36) * 4;
        assert!(expected[i + 3] > 0);
        assert_eq!(&partial[i..i + 4], &expected[i..i + 4]);
    }
}

#[test]
fn empty_word_targets_reject_overflowing_byte_stride() {
    for (width, height) in [(0, 1), (1, 0)] {
        let target = CpuTarget::from_xrgb32(&mut [], width, height, usize::MAX / 2, 1.0);
        assert!(matches!(
            validate_target(&target),
            Err(CpuRenderError::InvalidTarget)
        ));
    }
}

#[test]
fn faint_stacked_glyphs_accumulate_within_one_code_of_float() {
    let fonts = font_resolver(|_| Some(font_source(AHEM)));
    let glyphs = [glyph(AHEM, 'A', 24.0, [8.0, 32.0]); 100];
    let ink = Color::from_linear(1.0, 1.0, 1.0, 0.000006);
    let alpha = (0..100).fold(0.0, |a, _| ink.a + a * (1.0 - ink.a));
    let expected = pixel::rgba8([alpha, alpha, alpha, 1.0])[0];
    assert_eq!(expected, 2);
    for run in [1, 100] {
        let mut list = DrawList::new();
        for group in glyphs.chunks(run) {
            list.push_glyph_run(group, ink);
        }
        let mut r = CpuUiRenderer::new();
        r.set_clear_color(Color::BLACK);
        for damage in [
            DamageRegion::FULL,
            DamageRegion::from(Rect::new(15.0, 24.0, 1.0, 1.0)),
        ] {
            let mut output = vec![99; WIDTH * HEIGHT * 4];
            render_text(&mut r, &list, &fonts, &mut output, 1.0, damage);
            let p = &output.as_chunks::<4>().0[24 * WIDTH + 15];
            assert!(
                p[..3].iter().all(|v| v.abs_diff(expected) <= 1),
                "{p:?}, run {run}"
            );
        }
    }
}

#[test]
fn subtract_cancels_the_same_dithered_gray() {
    let bounds = Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32);
    let gray = Color::from_srgb8(128, 128, 128, 255);
    let mut list = DrawList::new();
    list.push_quad(bounds, gray, Default::default(), 1.0, Default::default());
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::Subtract,
        bounds,
        effect: None,
    });
    list.push_quad(bounds, gray, Default::default(), 1.0, Default::default());
    list.push(DrawCmd::PopLayer);
    let mut output = vec![99; WIDTH * HEIGHT * 4];
    render_text(
        &mut CpuUiRenderer::new(),
        &list,
        &font_resolver(|_| None),
        &mut output,
        1.0,
        DamageRegion::FULL,
    );
    for &pixel in output.as_chunks::<4>().0 {
        assert_eq!(pixel, [0, 0, 0, 255]);
    }
}

#[test]
fn custom_material_reads_raw_backdrop_including_under_later_opaque_quads_and_src_over_layers() {
    struct InvertBackdrop;
    impl CpuMaterialHook for InvertBackdrop {
        fn supports(&self, material: MaterialId) -> bool {
            material == MaterialId(41)
        }
        fn sample(&self, s: CpuMaterialSample<'_>) -> Color {
            if s.backdrop.a == 0.0 {
                Color::from_linear(0.0, 1.0, 0.0, 1.0)
            } else {
                Color::from_linear(
                    1.0 - s.backdrop.r,
                    1.0 - s.backdrop.g,
                    1.0 - s.backdrop.b,
                    s.backdrop.a,
                )
            }
        }
    }

    let fonts = font_resolver(|_| None);
    let mut renderer = CpuUiRenderer::new();
    renderer.set_material_hook(Some(Box::new(InvertBackdrop)));

    // 1) Transparent backdrop -> Color::TRANSPARENT, translucent backdrop -> unpremultiplied straight linear,
    //    and a later opaque quad must not cause flat_strip::background to skip painting the base.
    let mut list = DrawList::new();
    let full = Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32);
    list.push_quad(
        Rect::new(0.0, 0.0, 64.0, HEIGHT as f32),
        Color::from_linear(1.0, 0.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_quad(
        Rect::new(64.0, 0.0, 32.0, HEIGHT as f32),
        Color::from_linear(0.25, 0.5, 1.0, 0.5),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_material(full, MaterialId(41), &[], 1.0, 4);
    // Later opaque quad on a sub-region must not suppress background filling beneath the material.
    list.push_quad(
        Rect::new(0.0, 32.0, 32.0, 32.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );

    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    render_text(
        &mut renderer,
        &list,
        &fonts,
        &mut pixels,
        1.0,
        DamageRegion::FULL,
    );
    let at = |buf: &[u8], x: usize, y: usize| {
        let i = (y * WIDTH + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };
    // Over opaque red -> inverted cyan (0, 1, 1, 1).
    assert_eq!(at(&pixels, 10, 10), [0, 255, 255, 255]);
    // Over later white quad -> white.
    assert_eq!(at(&pixels, 10, 40), [255, 255, 255, 255]);
    // Over transparent area (x=110) -> hook saw backdrop.a == 0.0 -> solid green.
    assert_eq!(at(&pixels, 110, 10), [0, 255, 0, 255]);
    // Over translucent (0.25, 0.5, 1.0, 0.5): root SdfQuad applies IGN dithering before
    // writing to the canvas, and the material hook receives the exact unpremultiplied pixel.
    let dst = pixel::dither_srgb(
        pixel::premultiply(Color::from_linear(0.25, 0.5, 1.0, 0.5)),
        80,
        10,
    );
    let backdrop = pixel::unpremultiply(dst);
    let src = pixel::premultiply(Color::from_linear(
        1.0 - backdrop.r,
        1.0 - backdrop.g,
        1.0 - backdrop.b,
        backdrop.a,
    ));
    assert_eq!(at(&pixels, 80, 10), pixel::rgba8(pixel::src_over(src, dst)));
    assert_eq!(renderer.scratch.blur_passes(), 0);

    // 2) Inside a SrcOver layer, sample.backdrop still sees the painted root canvas.
    let mut layered = DrawList::new();
    layered.push_quad(
        full,
        Color::from_linear(1.0, 0.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    layered.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(16.0, 16.0, 32.0, 32.0),
        effect: None,
    });
    layered.push_material(
        Rect::new(16.0, 16.0, 32.0, 32.0),
        MaterialId(41),
        &[],
        1.0,
        4,
    );
    layered.push(DrawCmd::PopLayer);
    pixels.fill(0);
    render_text(
        &mut renderer,
        &layered,
        &fonts,
        &mut pixels,
        1.0,
        DamageRegion::FULL,
    );
    assert_eq!(at(&pixels, 24, 24), [0, 255, 255, 255]);
    assert_eq!(at(&pixels, 4, 4), [255, 0, 0, 255]);
}

#[test]
fn custom_material_blurred_backdrop_respects_policy_and_partial_damage_halo() {
    struct GlassMaterial {
        radius: f32,
        center_only: bool,
    }
    impl CpuMaterialHook for GlassMaterial {
        fn supports(&self, material: MaterialId) -> bool {
            material == MaterialId(42)
        }
        fn backdrop_blur_radius(&self, _: MaterialId) -> f32 {
            self.radius
        }
        fn sample(&self, s: CpuMaterialSample<'_>) -> Color {
            if self.center_only {
                // Leave a transparent border inside bounds to ensure fallback tint never leaks.
                let cx = s.bounds.x + s.bounds.width * 0.5;
                let cy = s.bounds.y + s.bounds.height * 0.5;
                if (s.point[0] - cx).abs() > 8.0 || (s.point[1] - cy).abs() > 8.0 {
                    return Color::TRANSPARENT;
                }
            }
            Color::from_linear(s.backdrop.r, s.backdrop.g, s.backdrop.b, 1.0)
        }
    }

    let fonts = font_resolver(|_| None);
    let mut list = DrawList::new();
    // Sharp vertical step at x = 64: left red, right blue.
    list.push_quad(
        Rect::new(0.0, 0.0, 64.0, HEIGHT as f32),
        Color::from_linear(1.0, 0.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_quad(
        Rect::new(64.0, 0.0, 64.0, HEIGHT as f32),
        Color::from_linear(0.0, 0.0, 1.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    let glass = Rect::new(40.0, 12.0, 48.0, 40.0);
    list.push_material(glass, MaterialId(42), &[], 1.0, 4);

    let at = |buf: &[u8], x: usize, y: usize| {
        let i = (y * WIDTH + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };

    // 1) Blur policy: smoothly blends red and blue across the seam at x = 64.
    let mut renderer = CpuUiRenderer::new();
    renderer.set_material_hook(Some(Box::new(GlassMaterial {
        radius: 6.0,
        center_only: false,
    })));
    let mut blurred = vec![0; WIDTH * HEIGHT * 4];
    render_text(
        &mut renderer,
        &list,
        &fonts,
        &mut blurred,
        1.0,
        DamageRegion::FULL,
    );
    assert!(renderer.scratch.blur_passes() > 0);
    let seam_left = at(&blurred, 63, 32);
    let seam_right = at(&blurred, 64, 32);
    // Both sides of the seam must receive blended red and blue channels.
    assert!(seam_left[0] > 100 && seam_left[2] > 100, "{seam_left:?}");
    assert!(seam_right[0] > 100 && seam_right[2] > 100, "{seam_right:?}");
    // Monotonic gradient moving away from the seam.
    assert!(at(&blurred, 60, 32)[0] > seam_left[0]);
    assert!(at(&blurred, 67, 32)[2] > seam_right[2]);

    // Partial damage right on the seam must expand replay into the blur halo and match full frame.
    let mut partial = blurred.clone();
    let dirty = Rect::new(62.0, 30.0, 4.0, 4.0);
    for y in 30..34 {
        for x in 62..66 {
            let i = (y * WIDTH + x) * 4;
            partial[i..i + 4].fill(0);
        }
    }
    render_text(
        &mut renderer,
        &list,
        &fonts,
        &mut partial,
        1.0,
        dirty.into(),
    );
    assert_eq!(partial, blurred);

    // 2) TintedFallback policy: zero blur passes, tint composited over unblurred destination,
    //    and transparent material output leaves the canvas untouched.
    let tint = Color::from_linear(0.0, 1.0, 0.0, 0.5);
    let mut fallback = CpuUiRenderer::new();
    fallback.set_backdrop_policy(BackdropPolicy::TintedFallback { tint });
    fallback.set_material_hook(Some(Box::new(GlassMaterial {
        radius: 6.0,
        center_only: true,
    })));
    let mut out = vec![0; WIDTH * HEIGHT * 4];
    render_text(
        &mut fallback,
        &list,
        &fonts,
        &mut out,
        1.0,
        DamageRegion::FULL,
    );
    assert_eq!(fallback.scratch.blur_passes(), 0);
    let red_over = pixel::rgba8(pixel::src_over(
        pixel::premultiply(tint),
        pixel::premultiply(Color::from_linear(1.0, 0.0, 0.0, 1.0)),
    ));
    let blue_over = pixel::rgba8(pixel::src_over(
        pixel::premultiply(tint),
        pixel::premultiply(Color::from_linear(0.0, 0.0, 1.0, 1.0)),
    ));
    // Inside center_only square on left/right of seam: exact unblurred destination tinted by green.
    assert_eq!(at(&out, 63, 32), red_over);
    assert_eq!(at(&out, 64, 32), blue_over);
    // Inside `glass` bounds but outside center_only square: untouched sharp red/blue background.
    assert_eq!(at(&out, 42, 32), [255, 0, 0, 255]);
    assert_eq!(at(&out, 84, 32), [0, 0, 255, 255]);

    // 3) Negative / non-finite blur radii sanitize to 0.0 and skip blur passes.
    for bad_radius in [-4.0, 0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut r = CpuUiRenderer::new();
        r.set_material_hook(Some(Box::new(GlassMaterial {
            radius: bad_radius,
            center_only: false,
        })));
        let mut raw = vec![0; WIDTH * HEIGHT * 4];
        render_text(&mut r, &list, &fonts, &mut raw, 1.0, DamageRegion::FULL);
        assert_eq!(r.scratch.blur_passes(), 0, "radius {bad_radius}");
        assert_eq!(at(&raw, 63, 32), [255, 0, 0, 255]);
        assert_eq!(at(&raw, 64, 32), [0, 0, 255, 255]);
    }
}

#[test]
fn custom_material_padding_expands_rendering_binning_and_partial_damage_without_clipping() {
    struct GlowMaterial(f32);
    impl CpuMaterialHook for GlowMaterial {
        fn supports(&self, material: MaterialId) -> bool {
            material == MaterialId(43)
        }
        fn padding(&self, _: MaterialId) -> f32 {
            self.0
        }
        fn sample(&self, s: CpuMaterialSample<'_>) -> Color {
            // Nominal bounds must stay unpadded while points extend into the padding halo.
            assert_eq!(s.bounds, Rect::new(40.0, 20.0, 24.0, 20.0));
            let inside_nominal = s.point[0] >= s.bounds.x
                && s.point[0] < s.bounds.x + s.bounds.width
                && s.point[1] >= s.bounds.y
                && s.point[1] < s.bounds.y + s.bounds.height;
            if inside_nominal {
                Color::from_linear(1.0, 1.0, 1.0, 1.0)
            } else {
                Color::from_linear(1.0, 0.0, 0.0, 1.0)
            }
        }
    }

    let fonts = font_resolver(|_| None);
    let bounds = Rect::new(40.0, 20.0, 24.0, 20.0);
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32),
        Color::BLACK,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_material(bounds, MaterialId(43), &[], 1.0, 4);

    let at = |buf: &[u8], x: usize, y: usize| {
        let i = (y * WIDTH + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };

    // Padding = 12 crosses strip_rows boundaries (strip_rows = 64 for width 128, also test taller).
    let mut renderer = CpuUiRenderer::new();
    renderer.set_material_hook(Some(Box::new(GlowMaterial(12.0))));
    let mut full = vec![0; WIDTH * HEIGHT * 4];
    render_text(
        &mut renderer,
        &list,
        &fonts,
        &mut full,
        1.0,
        DamageRegion::FULL,
    );
    // Inside nominal bounds -> white.
    assert_eq!(at(&full, 50, 30), [255, 255, 255, 255]);
    // Inside padding halo (28..40 and 64..76 in x, 8..20 and 40..52 in y) -> red.
    for [x, y] in [[28, 8], [75, 8], [28, 51], [75, 51], [35, 30], [70, 30]] {
        assert_eq!(at(&full, x, y), [255, 0, 0, 255], "halo ({x}, {y})");
    }
    // Just outside padding halo -> black background.
    for [x, y] in [[27, 30], [76, 30], [50, 7], [50, 52]] {
        assert_eq!(at(&full, x, y), [0, 0, 0, 255], "outside ({x}, {y})");
    }
    // SDR fast-path must be disabled on strips covering the padded material.
    #[cfg(not(target_arch = "wasm32"))]
    assert!(
        !renderer
            .frame
            .scene
            .sdr(PixelRect::from_edges([[28, 8], [76, 52]]))
    );

    // Partial damage touching ONLY the padding region (outside nominal bounds) must still render.
    let mut partial = vec![99; WIDTH * HEIGHT * 4];
    let halo_dirty = Rect::new(30.0, 10.0, 6.0, 6.0);
    render_text(
        &mut renderer,
        &list,
        &fonts,
        &mut partial,
        1.0,
        halo_dirty.into(),
    );
    for y in 10..16 {
        for x in 30..36 {
            assert_eq!(at(&partial, x, y), [255, 0, 0, 255], "dirty ({x}, {y})");
        }
    }

    // Negative / non-finite padding sanitizes to 0.0.
    for bad_pad in [-8.0, 0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut r = CpuUiRenderer::new();
        r.set_material_hook(Some(Box::new(GlowMaterial(bad_pad))));
        let mut out = vec![0; WIDTH * HEIGHT * 4];
        render_text(&mut r, &list, &fonts, &mut out, 1.0, DamageRegion::FULL);
        assert_eq!(at(&out, 50, 30), [255, 255, 255, 255]);
        assert_eq!(at(&out, 39, 30), [0, 0, 0, 255], "pad {bad_pad}");
        assert_eq!(at(&out, 64, 30), [0, 0, 0, 255], "pad {bad_pad}");
    }
}

#[test]
fn custom_material_forwards_time_scale_and_opacity_without_double_application() {
    use std::sync::Mutex;

    struct Recorder(Arc<Mutex<Vec<(f32, f32, f32)>>>);
    impl CpuMaterialHook for Recorder {
        fn supports(&self, material: MaterialId) -> bool {
            material == MaterialId(44)
        }
        fn sample(&self, s: CpuMaterialSample<'_>) -> Color {
            self.0
                .lock()
                .unwrap()
                .push((s.time_seconds, s.scale_factor, s.opacity));
            // Deliberately return full-alpha blue without multiplying by s.opacity.
            Color::from_linear(0.0, 0.0, 1.0, 1.0)
        }
    }

    let fonts = font_resolver(|_| None);
    let mut renderer = CpuUiRenderer::new();
    assert_eq!(renderer.time_seconds(), 0.0);

    // Non-finite and -0.0 sanitization on set_time_seconds.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        renderer.set_time_seconds(bad);
        assert_eq!(renderer.time_seconds(), 0.0);
    }
    renderer.set_time_seconds(-0.0);
    assert_eq!(renderer.time_seconds(), 0.0);
    assert!(renderer.time_seconds().is_sign_positive());
    renderer.set_time_seconds(12.25);
    assert_eq!(renderer.time_seconds(), 12.25);

    let recorded = Arc::new(Mutex::new(Vec::new()));
    renderer.set_material_hook(Some(Box::new(Recorder(recorded.clone()))));

    // 1) Root draw with opacity 0.5 and scale_factor 2.0.
    let mut list = DrawList::new();
    list.push_material(Rect::new(0.0, 0.0, 4.0, 4.0), MaterialId(44), &[], 0.5, 4);
    let mut pixels = vec![0; 8 * 8 * 4];
    renderer
        .render(
            &list,
            CpuTarget::new(&mut pixels, 8, 8, 32, CpuPixelFormat::Rgba8Srgb, 2.0),
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
    let samples = recorded.lock().unwrap().clone();
    assert_eq!(samples.len(), 64);
    assert!(samples.iter().all(|&v| v == (12.25, 2.0, 0.5)));
    // Alpha must be 0.5 (128), NOT double-applied (0.25 -> 64).
    assert_eq!(&pixels[..4], &[0, 0, 255, 128]);

    // 2) Nested inside a PushLayer with opacity 0.5 + command opacity 0.5 -> inherited 0.25.
    recorded.lock().unwrap().clear();
    let mut layered = DrawList::new();
    layered.push(DrawCmd::PushLayer {
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(0.0, 0.0, 4.0, 4.0),
        effect: None,
    });
    layered.push_material(Rect::new(0.0, 0.0, 4.0, 4.0), MaterialId(44), &[], 0.5, 4);
    layered.push(DrawCmd::PopLayer);
    pixels.fill(0);
    renderer
        .render(
            &layered,
            CpuTarget::new(&mut pixels, 8, 8, 32, CpuPixelFormat::Rgba8Srgb, 2.0),
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
    let samples = recorded.lock().unwrap().clone();
    assert_eq!(samples.len(), 64);
    assert!(samples.iter().all(|&v| v == (12.25, 2.0, 0.25)));
    // Effective alpha = 0.5 * 0.5 = 0.25 (64), NOT double-applied.
    assert_eq!(&pixels[..4], &[0, 0, 255, 64]);

    // 3) Clamped (> 1.0 / +inf -> 1.0) and skipped (<= 0.0 / NaN).
    recorded.lock().unwrap().clear();
    let mut clamped = DrawList::new();
    clamped.push_material(Rect::new(0.0, 0.0, 2.0, 2.0), MaterialId(44), &[], 2.5, 4);
    clamped.push_material(
        Rect::new(2.0, 0.0, 2.0, 2.0),
        MaterialId(44),
        &[],
        f32::NAN,
        4,
    );
    clamped.push_material(Rect::new(2.0, 2.0, 2.0, 2.0), MaterialId(44), &[], -0.5, 4);
    pixels.fill(0);
    renderer
        .render(
            &clamped,
            CpuTarget::new(&mut pixels, 4, 4, 16, CpuPixelFormat::Rgba8Srgb, 1.0),
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
    let samples = recorded.lock().unwrap().clone();
    assert_eq!(samples.len(), 4);
    assert!(samples.iter().all(|&v| v == (12.25, 1.0, 1.0)));
    assert_eq!(&pixels[..4], &[0, 0, 255, 255]);
}
