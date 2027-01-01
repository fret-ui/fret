#![forbid(unsafe_code)]

use fret_core::{
    NodeKind, NodeStyle, UiTree,
    paint::{PaintCache, extract_draw_list},
    text::{
        HoldAction, MirrorPolicy, RichInlineBinding, RichInlineCatalog, RichInlinePart,
        RichTokenVisual, TextDirection, TextLayoutCache, TextStyle,
    },
};
use fret_cpu::{
    BackdropPolicy, CpuFrameStats, CpuPixelFormat, CpuRenderError, CpuTarget, CpuTexture,
    CpuUiRenderer,
};
use fret_render::{
    Affine2d, BlendMode, Color, Corners, DrawCmd, DrawList, FontResolver, FontSource, GlyphKey,
    Homography2d, PositionedGlyph, Rect, TextureId, UiSurface, UvRect, font_resolver,
};
use skrifa::{FontRef, MetadataProvider};

type Matrix = [[f32; 4]; 4];
const SIZE: [u32; 2] = [448, 320];
const PANEL: [f32; 2] = [96.0, 64.0];
const PPU: f32 = 32.0;
const FONT: &[u8] = include_bytes!("../../fret-core/tests/fixtures/InterVariable-subset.ttf");
const SPRITE: TextureId = TextureId(1);
const HOLD: TextureId = TextureId(2);

fn surface(raster_scale: f32, tilt: f32) -> UiSurface {
    let mut model_matrix = Affine2d::IDENTITY.matrix();
    model_matrix[0][2] = tilt;
    UiSurface::WorldSpace3D {
        width: PANEL[0],
        height: PANEL[1],
        pixels_per_unit: PPU,
        raster_scale,
        model_matrix,
    }
}

fn camera(density: f32) -> Matrix {
    let [x, y] = SIZE.map(|extent| 2.0 * PPU * density / extent as f32);
    [
        [x, 0.0, 0.0, 0.0],
        [0.0, y, 0.0, 0.0],
        [0.0, 0.0, 0.25, 1.0],
        [0.0, 0.0, 0.5, 1.0],
    ]
}

fn font(data: &[u8]) -> FontSource<'_> {
    FontSource::new(data, 0, &[], false, None)
}

fn text_list(raster: f32, bitmap: bool) -> DrawList {
    let face = FontRef::from_index(FONT, 0).unwrap();
    let glyphs = [('3', 14.375), ('8', 40.125), ('0', 66.625)].map(|(ch, x)| PositionedGlyph {
        key: GlyphKey {
            font_id: 0,
            glyph_id: face.charmap().map(ch).unwrap().to_u32() as u16,
            size_px_q4: (28.0 * raster * 16.0).round() as u16,
        },
        x,
        y: 43.625,
    });
    let mut list = DrawList::new();
    list.push_glyph_run(&glyphs, Color::WHITE);
    if bitmap {
        let face = FontRef::from_index(font_test_data::CBDT, 0).unwrap();
        list.push_glyph_run(
            &[PositionedGlyph {
                key: GlyphKey {
                    font_id: 1,
                    glyph_id: face.charmap().map('😀').unwrap().to_u32() as u16,
                    size_px_q4: (16.0 * raster * 16.0).round() as u16,
                },
                x: 77.0,
                y: 22.0,
            }],
            Color::WHITE,
        );
    }
    list
}

fn render(
    renderer: &mut CpuUiRenderer,
    list: &DrawList,
    surface: UiSurface,
    projection: Matrix,
    fonts: &dyn FontResolver,
) -> Result<(Vec<[u8; 4]>, CpuFrameStats), CpuRenderError> {
    let [width, height] = SIZE;
    let mut pixels = vec![[7; 4]; (width * height) as usize];
    let stats = renderer.render_world(
        list,
        CpuTarget::new(
            pixels.as_flattened_mut(),
            width,
            height,
            (width * 4) as usize,
            CpuPixelFormat::Rgba8Srgb,
            1.0,
        ),
        surface,
        projection,
        fonts,
    )?;
    Ok((pixels, stats))
}

fn clip(surface: UiSurface, projection: Matrix) -> Homography2d {
    Homography2d::from_mat4_z0(surface.world_clip_matrix(projection).unwrap())
}

fn pixel_point(clip: Homography2d, point: [f32; 2]) -> [usize; 2] {
    let [x, y] = clip.point(point).unwrap();
    [
        ((x + 1.0) * SIZE[0] as f32 * 0.5) as usize,
        ((1.0 - y) * SIZE[1] as f32 * 0.5) as usize,
    ]
}

#[test]
fn world_coverage_is_deterministic_and_tracks_the_projected_panel() {
    let mut renderer = CpuUiRenderer::new();
    let fonts = font_resolver(|id| Some(font(if id == 0 { FONT } else { font_test_data::CBDT })));
    let mut previous_ink = 0;
    for (density, tilt, scale) in [
        (0.5, 0.0, 1.0),
        (1.0, 0.0, 1.0),
        (2.5, 0.0, 2.5),
        (4.0, 0.0, 4.0),
        (1.5, 0.35, 1.5),
        (0.5, 0.0, 0.5),
    ] {
        let list = text_list(scale, false);
        let surface = surface(scale, tilt);
        let projection = camera(density);
        let (first, stats) = render(&mut renderer, &list, surface, projection, &fonts).unwrap();
        let (second, _) = render(&mut renderer, &list, surface, projection, &fonts).unwrap();
        assert_eq!(
            first, second,
            "density {density}, tilt {tilt}, raster {scale}"
        );
        assert_eq!(stats.missing_glyphs + stats.unsupported_transforms, 0);
        assert_eq!(stats.commands_drawn, 1);
        assert!(first.iter().any(|pixel| (24..232).contains(&pixel[3])));
        let ink = first.iter().map(|pixel| u64::from(pixel[3])).sum::<u64>();
        if tilt == 0.0 && scale >= 1.0 {
            assert!(ink > previous_ink, "{density}: {ink} <= {previous_ink}");
            previous_ink = ink;
        }
        let clip = clip(surface, projection);
        let corners = [[0.0, 0.0], [PANEL[0], 0.0], [0.0, PANEL[1]], PANEL]
            .map(|point| pixel_point(clip, point));
        let (min, max) = (0..2).fold(([usize::MAX; 2], [0; 2]), |(mut min, mut max), axis| {
            for corner in corners {
                min[axis] = min[axis].min(corner[axis]);
                max[axis] = max[axis].max(corner[axis]);
            }
            (min, max)
        });
        let width = SIZE[0] as usize;
        assert!(first.iter().enumerate().all(|(index, pixel)| {
            pixel[3] == 0
                || (min[0]..=max[0]).contains(&(index % width))
                    && (min[1]..=max[1]).contains(&(index / width))
        }));
        for [left, right] in [[11.0, 34.0], [37.0, 60.0], [63.0, 86.0]] {
            let [x0, y0] = pixel_point(clip, [left, 19.0]);
            let [x1, y1] = pixel_point(clip, [right, 48.0]);
            assert!(
                (y0..=y1).any(|y| (x0..=x1).any(|x| first[y * width + x][3] >= 160)),
                "no glyph at {left} for density {density}, tilt {tilt}, raster {scale}"
            );
        }
    }
    let (bitmaps, stats) = render(
        &mut renderer,
        &text_list(1.0, true),
        surface(1.0, 0.2),
        camera(1.0),
        &fonts,
    )
    .unwrap();
    assert_eq!(stats.missing_glyphs, 0);
    assert!(
        bitmaps
            .iter()
            .any(|&[r, g, b, a]| a > 200 && r.max(g).max(b) - r.min(g).min(b) > 40)
    );
}

#[test]
fn world_projection_handles_degenerate_and_extreme_inputs() {
    let mut renderer = CpuUiRenderer::new();
    let list = text_list(1.0, false);
    let fonts = font_resolver(|_| Some(font(FONT)));
    let projection = camera(1.0);
    let world = surface(1.0, 0.35);
    let (reference, _) = render(&mut renderer, &list, world, projection, &fonts).unwrap();
    assert!(reference.iter().any(|pixel| pixel[3] > 0));
    let mut flat = projection;
    flat[0] = [0.0; 4];
    let mut behind = projection;
    behind[3][2] = -1.0;
    let mut beyond_far = projection;
    beyond_far[3][2] = 2.0;
    for invalid in [
        flat,
        behind,
        beyond_far,
        [[0.0; 4]; 4],
        [[f32::NAN; 4]; 4],
        [[f32::MAX; 4]; 4],
    ] {
        let (pixels, stats) = render(&mut renderer, &list, world, invalid, &fonts).unwrap();
        assert_eq!(stats.commands_drawn, 0);
        assert!(pixels.iter().all(|&pixel| pixel == [0; 4]));
    }
    for factor in [2.0_f32.powi(-40), 2.0_f32.powi(40)] {
        let scaled = projection.map(|column| column.map(|value| value * factor));
        let (pixels, _) = render(&mut renderer, &list, world, scaled, &fonts).unwrap();
        assert_eq!(pixels, reference, "homogeneous scale {factor}");
    }
    for scale in [
        0.0,
        f32::NAN,
        f32::INFINITY,
        f32::from_bits(1),
        1.0e6,
        f32::MAX,
    ] {
        assert!(matches!(
            render(
                &mut renderer,
                &list,
                surface(scale, 0.35),
                projection,
                &fonts
            ),
            Err(CpuRenderError::InvalidTarget)
        ));
    }
}

#[test]
fn world_inline_sprite_and_hold_follow_rtl_geometry_through_projection() {
    let mut renderer = CpuUiRenderer::new();
    renderer.register_texture(
        SPRITE,
        CpuTexture::from_rgba8(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]).unwrap(),
    );
    renderer.register_texture(
        HOLD,
        CpuTexture::from_rgba8(1, 1, &[0, 255, 0, 255]).unwrap(),
    );
    let mut catalog = RichInlineCatalog::default();
    catalog.register(
        "map",
        RichInlineBinding::new(
            [22.0; 2],
            "Map",
            RichTokenVisual::Sprite {
                texture: SPRITE,
                uv: UvRect::FULL,
                tint: Color::WHITE,
                mirror: MirrorPolicy::Directional,
                hold: Some(HoldAction::new(HOLD, UvRect::FULL, Color::WHITE, 0.25)),
            },
        )
        .unwrap(),
    );
    for (direction, rtl) in [(TextDirection::Ltr, false), (TextDirection::Rtl, true)] {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
        tree.node_mut(node)
            .unwrap()
            .set_bounds(Rect::new(16.0, 12.0, 64.0, 32.0))
            .unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_text_style(Some(
                TextStyle::default().with(|style| style.direction = direction),
            ))
            .unwrap();
        let (rich, alt, paints) = catalog.assemble([RichInlinePart::Inline("map")]).unwrap();
        tree.set_rich_inline_text(node, rich, alt, paints).unwrap();
        let mut text = TextLayoutCache::new();
        assert!(text.register_font_bytes(FONT) > 0);
        let mut list = DrawList::new();
        extract_draw_list(
            &tree,
            node,
            &mut text,
            &mut PaintCache::new(),
            1.5,
            &mut list,
        );
        let bounds = list
            .commands()
            .iter()
            .find_map(|cmd| match *cmd {
                DrawCmd::Sprite {
                    texture: SPRITE,
                    bounds,
                    ..
                } => Some(bounds),
                _ => None,
            })
            .unwrap();
        let surface = surface(1.5, 0.35);
        let projection = camera(1.5);
        let (pixels, stats) = render(&mut renderer, &list, surface, projection, &text).unwrap();
        assert_eq!(stats.missing_textures, 0);
        assert_eq!(stats.commands_drawn, 2);
        let clip = clip(surface, projection);
        let sample = |x, y| {
            let point = [bounds.x + x * bounds.width, bounds.y + y * bounds.height];
            let [x, y] = pixel_point(clip, point);
            pixels[y * SIZE[0] as usize + x]
        };
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        assert_eq!(sample(0.15, 0.8), if rtl { blue } else { red });
        assert_eq!(sample(0.85, 0.8), if rtl { red } else { blue });
        assert_eq!(sample(0.8, 0.2), [0, 255, 0, 255]);
    }
}

#[test]
fn world_nested_layers_respect_intermediate_byte_budget() {
    let mut renderer = CpuUiRenderer::new();
    let fonts = font_resolver(|_| Some(font(FONT)));
    let large_surface = UiSurface::WorldSpace3D {
        width: 2048.0,
        height: 2048.0,
        pixels_per_unit: PPU,
        raster_scale: 1.0,
        model_matrix: Affine2d::IDENTITY.matrix(),
    };
    let projection = camera(1.0);
    let full = Rect::new(0.0, 0.0, 2048.0, 2048.0);
    for declared in [full, Rect::new(0.0, 0.0, 1.0, 1.0)] {
        let mut list = DrawList::new();
        for _ in 0..6 {
            list.push(DrawCmd::PushLayer {
                opacity: 0.9,
                blend_mode: BlendMode::SrcOver,
                bounds: declared,
                effect: None,
            });
        }
        list.push_quad(
            full,
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        for _ in 0..6 {
            list.push(DrawCmd::PopLayer);
        }
        assert_eq!(
            render(&mut renderer, &list, large_surface, projection, &fonts),
            Err(CpuRenderError::AllocationLimit)
        );
    }
    let (pixels, stats) = render(
        &mut renderer,
        &text_list(1.0, false),
        surface(1.0, 0.0),
        projection,
        &fonts,
    )
    .unwrap();
    assert_eq!(stats.commands_drawn, 1);
    assert!(pixels.iter().any(|pixel| pixel[3] > 0));
}

#[test]
fn world_near_camera_small_positive_w_remains_visible() {
    let mut renderer = CpuUiRenderer::new();
    let fonts = font_resolver(|_| Some(font(FONT)));
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, PANEL[0], PANEL[1]),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    let w_near = 2.0e-5_f32;
    let w_far = 1.0_f32;
    let c = (w_far - w_near) / 3.0;
    let d = (w_far + w_near) * 0.5;
    let x_near = -0.5 * w_near;
    let x_far = 0.5 * w_far;
    let a = (x_far - x_near) / 3.0;
    let b = (x_far + x_near) * 0.5;
    let projection: Matrix = [
        [a, 0.0, 0.5 * c, c],
        [0.0, 0.5 * w_near, 0.0, 0.0],
        [0.0, 0.0, 0.25, 0.0],
        [b, 0.0, 0.5 * d, d],
    ];
    let world = surface(1.0, 0.0);
    let (pixels, stats) = render(&mut renderer, &list, world, projection, &fonts).unwrap();
    assert_eq!(stats.commands_drawn, 1);
    let width = SIZE[0] as usize;
    // Pixel (168, 160) lies inside the panel with normalized clip w ~= 2.7e-5 (0 < w < 1e-4).
    assert_eq!(pixels[160 * width + 168], [255, 255, 255, 255]);
    assert_eq!(pixels[160 * width + 100], [0, 0, 0, 0]);

    let behind = projection.map(|column| column.map(|value| -value));
    let (behind_pixels, behind_stats) =
        render(&mut renderer, &list, world, behind, &fonts).unwrap();
    assert_eq!(behind_stats.commands_drawn, 0);
    assert!(behind_pixels.iter().all(|&pixel| pixel == [0; 4]));
}

#[test]
fn world_skips_backdrop_blur_to_match_gpu_world_contract() {
    let fonts = font_resolver(|_| Some(font(FONT)));
    let build = |with_blur: bool| {
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, PANEL[0] * 0.5, PANEL[1]),
            Color::from_linear(1.0, 0.0, 0.0, 1.0),
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push_quad(
            Rect::new(PANEL[0] * 0.5, 0.0, PANEL[0] * 0.5, PANEL[1]),
            Color::from_linear(0.0, 0.0, 1.0, 1.0),
            Default::default(),
            1.0,
            Default::default(),
        );
        if with_blur {
            list.push(DrawCmd::BackdropBlur {
                bounds: Rect::new(0.0, 0.0, PANEL[0], PANEL[1]),
                corners: Corners::default(),
                radius: 8.0,
                opacity: 1.0,
                saturation: 1.0,
            });
        }
        list
    };
    let reference_list = build(false);
    let blur_list = build(true);
    let world = surface(1.0, 0.2);
    let projection = camera(1.0);
    for policy in [
        BackdropPolicy::Blur,
        BackdropPolicy::TintedFallback {
            tint: Color::from_linear(0.0, 1.0, 0.0, 0.75),
        },
    ] {
        let mut renderer = CpuUiRenderer::new();
        renderer.set_backdrop_policy(policy);
        let (expected, expected_stats) =
            render(&mut renderer, &reference_list, world, projection, &fonts).unwrap();
        let (actual, actual_stats) =
            render(&mut renderer, &blur_list, world, projection, &fonts).unwrap();
        assert_eq!(actual_stats.commands_drawn, expected_stats.commands_drawn);
        assert_eq!(actual_stats.commands_drawn, 2);
        assert_eq!(actual, expected);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn warmed_world_panel_reuses_nested_canvas_budget_stacks() {
    let mut list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, PANEL[0], PANEL[1]);
    for _ in 0..2 {
        list.push(DrawCmd::PushLayer {
            bounds,
            opacity: 0.8,
            blend_mode: BlendMode::SrcOver,
            effect: None,
        });
    }
    list.push_quad(
        bounds,
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.extend_commands([DrawCmd::PopLayer, DrawCmd::PopLayer]);
    let mut renderer = CpuUiRenderer::new();
    let [width, height] = SIZE;
    let mut pixels = vec![0; (width * height * 4) as usize];
    let fonts = font_resolver(|_| None);
    let mut paint = || {
        renderer
            .render_world(
                &list,
                CpuTarget::new(
                    &mut pixels,
                    width,
                    height,
                    width as usize * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    1.0,
                ),
                surface(1.0, 0.2),
                camera(1.0),
                &fonts,
            )
            .unwrap();
    };
    paint();
    let allocations = allocation_counter::measure(paint);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}
