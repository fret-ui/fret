use fret_cpu::{
    BackdropPolicy, CpuFrameStats, CpuMaterialHook, CpuMaterialSample, CpuPixelFormat,
    CpuRenderError, CpuSampler, CpuTarget, CpuTexture, CpuTextureAddress, CpuTextureFilter,
    CpuUiRenderer,
};
use fret_render::{
    Affine2d, AxisStretchMode, BgImagePayloadIndex, BgImageRomTemplate, BlendMode, BorderColors,
    BorderWidths, ClipPolygon, ClipShape, Color, ColorMatrix, Corners, DamageRegion, DrawCmd,
    DrawList, GpuBgImagePayload, GpuGradientPayload, Gradient, GradientColorSpace,
    GradientPayloadIndex, GradientRomTemplate, GradientStop, MAX_GRADIENT_STOPS, MaterialId,
    NineSliceInsets, NineSliceStyle, PaintInkRef, PaintTemplateId, PaintThemeContextId,
    QuadDecoration, QuadPaint, Rect, SpriteRadialFill, TextureFit, TextureId, TexturePaint,
    TextureSampling, UvRect, font_resolver, premultiply_linear_rgba,
};

const RED: Color = Color::from_linear(1.0, 0.0, 0.0, 1.0);
const GREEN: Color = Color::from_linear(0.0, 1.0, 0.0, 1.0);
const BLUE: Color = Color::from_linear(0.0, 0.0, 1.0, 1.0);

fn quad(list: &mut DrawList, bounds: Rect, color: Color) {
    list.push_quad(
        bounds,
        color,
        BorderWidths::default(),
        1.0,
        Default::default(),
    );
}

fn blank(size: [u32; 2]) -> Vec<u8> {
    vec![0; (size[0] * size[1] * 4) as usize]
}

fn render(
    renderer: &mut CpuUiRenderer,
    list: &DrawList,
    pixels: &mut [u8],
    [width, height]: [u32; 2],
    damage: DamageRegion,
) -> CpuFrameStats {
    renderer
        .render(
            list,
            CpuTarget::new(
                pixels,
                width,
                height,
                (width * 4) as usize,
                CpuPixelFormat::Rgba8Srgb,
                1.0,
            ),
            damage,
            &font_resolver(|_| None),
        )
        .unwrap()
}

fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    pixels.as_chunks::<4>().0[(y * width + x) as usize]
}

#[test]
fn focus_ring_escapes_the_clip_only_if_its_quad_is_visible() {
    let mut list = DrawList::new();
    let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.ring_width = 2.25;
        decoration.ring_offset = 1.0;
        decoration.ring_color = BLUE;
    }));
    let focus = |list: &mut DrawList, rect| {
        list.push_quad(
            rect,
            GREEN,
            BorderWidths::default(),
            1.0,
            QuadPaint::default().with(|paint| paint.decoration = Some(decoration)),
        );
    };

    let panel = Rect::new(20.0, 8.0, 10.0, 14.0);
    list.push(DrawCmd::PushClip(ClipShape::rect(panel)));
    list.push(DrawCmd::PushClip(ClipShape::new(panel, Corners::all(2.0))));
    focus(&mut list, Rect::new(16.0, 10.0, 12.0, 10.0));
    // The outer rectangular clip ends where this quad begins, inside the rounded clip's AA bounds.
    focus(&mut list, Rect::new(30.0, 10.0, 8.0, 10.0));
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PopClip);

    list.push(DrawCmd::PushClip(ClipShape::new(
        Rect::new(8.0, 27.0, 10.0, 10.0),
        Corners::all(2.0),
    )));
    // The caster touches the rounded clip's one-pixel AA bounds without overlapping.
    focus(&mut list, Rect::new(19.0, 27.0, 10.0, 10.0));
    list.push(DrawCmd::PopClip);

    let size = [48, 44];
    let mut pixels = blank(size);
    render(
        &mut CpuUiRenderer::new(),
        &list,
        &mut pixels,
        size,
        DamageRegion::FULL,
    );
    assert_eq!(pixel(&pixels, size[0], 13, 15), [0, 0, 255, 255]);
    assert_eq!(pixel(&pixels, size[0], 12, 15), [0; 4]);
    assert_eq!(pixel(&pixels, size[0], 19, 15), [0; 4]);
    assert_eq!(pixel(&pixels, size[0], 20, 15), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, size[0], 39, 15), [0; 4]);
    assert_eq!(pixel(&pixels, size[0], 17, 32), [0; 4]);
    assert_eq!(pixel(&pixels, size[0], 31, 32), [0; 4]);
}

#[test]
fn fractional_damage_writes_each_pixel_once_and_preserves_bgra_padding() {
    let mut list = DrawList::new();
    quad(&mut list, Rect::new(0.0, 0.0, 5.0, 5.0), RED);
    let mut renderer = CpuUiRenderer::new();
    let mut damage = DamageRegion::from(Rect::new(1.2, 1.2, 2.0, 1.2));
    damage.add(Rect::new(3.3, 2.1, 1.5, 2.3));
    let mut pixels = [49; 120];
    let stats = renderer
        .render(
            &list,
            CpuTarget::new(&mut pixels, 5, 5, 24, CpuPixelFormat::Bgra8Srgb, 1.0),
            damage,
            &font_resolver(|_| None),
        )
        .unwrap();
    assert_eq!(stats.pixels_touched, 11);
    for (y, row) in pixels.as_chunks::<24>().0.iter().enumerate() {
        for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            let expected = if ((1..4).contains(&x) && (1..3).contains(&y))
                || ((3..5).contains(&x) && (2..5).contains(&y))
            {
                [0, 0, 255, 255]
            } else {
                [49; 4]
            };
            assert_eq!(*pixel, expected, "({x}, {y})");
        }
    }
}

#[test]
fn nine_slice_stretch_tile_tile_fit_and_omit_center_sample_the_atlas() {
    let mut renderer = CpuUiRenderer::new();
    let colors = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255; 4],
        [255, 0, 0, 255],
    ];
    let texels: Vec<_> = colors
        .into_iter()
        .flatten()
        .cycle()
        .take(5 * 5 * 4)
        .collect();
    let texture = CpuTexture::from_rgba8(5, 5, &texels)
        .unwrap()
        .with_sampler(CpuSampler::default().with_filter(CpuTextureFilter::Nearest));
    renderer.register_texture(TextureId(1), texture);
    let size = [48, 10];
    let mut list = DrawList::new();
    for (i, mode) in [
        AxisStretchMode::Stretch,
        AxisStretchMode::Tile,
        AxisStretchMode::TileFit,
        AxisStretchMode::Tile,
    ]
    .into_iter()
    .enumerate()
    {
        list.push_sprite(
            Rect::new(i as f32 * 12.0, 0.0, 12.0, 10.0),
            TextureId(1),
            UvRect::FULL,
            Color::WHITE,
            TexturePaint::default().with(|paint| {
                paint.nine_slice = Some(NineSliceInsets::all(1.0));
                paint.nine_slice_style = NineSliceStyle::new(mode, mode, i == 3);
            }),
        );
    }
    let mut pixels = blank(size);
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    for (sprite, expected) in [
        [colors[1], colors[2]],
        [colors[3]; 2],
        [colors[3], colors[2]],
        [[0; 4]; 2],
    ]
    .into_iter()
    .enumerate()
    {
        let x = sprite as u32 * 12;
        assert_eq!(pixel(&pixels, size[0], x + 3, 4), expected[0]);
        assert_eq!(pixel(&pixels, size[0], x + 6, 4), expected[1]);
        assert_eq!(pixel(&pixels, size[0], x, 4), colors[0]);
    }
}

#[test]
fn texture_fit_and_radial_fill_restrict_the_sampled_area() {
    let mut renderer = CpuUiRenderer::new();
    let colors = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255; 4],
    ];
    let texels: Vec<_> = colors.into_iter().flatten().collect();
    renderer.register_texture(
        TextureId(1),
        CpuTexture::from_rgba8(4, 1, &texels)
            .unwrap()
            .with_sampler(CpuSampler::default().with_filter(CpuTextureFilter::Nearest)),
    );
    let mut list = DrawList::new();
    for (i, fit) in [TextureFit::Fill, TextureFit::Contain, TextureFit::Cover]
        .into_iter()
        .enumerate()
    {
        list.push_fitted_sprite(
            Rect::new(4.0 * i as f32, 0.0, 4.0, 4.0),
            TextureId(1),
            UvRect::FULL,
            Color::WHITE,
            TexturePaint::default(),
            fit,
        );
    }
    list.push_sprite(
        Rect::new(0.0, 4.0, 8.0, 8.0),
        TextureId(1),
        UvRect::FULL,
        Color::WHITE,
        TexturePaint::default()
            .with(|paint| paint.radial_fill = Some(SpriteRadialFill::new(0.25, 0.0, true))),
    );
    let size = [12, 12];
    let mut pixels = blank(size);
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    assert_eq!(pixel(&pixels, size[0], 0, 0), colors[0]);
    assert_eq!(pixel(&pixels, size[0], 4, 0), [0; 4]);
    assert_eq!(pixel(&pixels, size[0], 4, 1), colors[0]);
    assert_eq!(pixel(&pixels, size[0], 8, 0), colors[1]);
    assert_eq!(pixel(&pixels, size[0], 11, 0), colors[2]);
    assert_eq!(pixel(&pixels, size[0], 6, 5), colors[3]);
    assert_eq!(pixel(&pixels, size[0], 1, 5), [0; 4]);
    assert_eq!(pixel(&pixels, size[0], 6, 10), [0; 4]);
}

#[test]
fn per_side_border_uses_width_weighted_miters() {
    let mut list = DrawList::new();
    let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.border_colors = Some(BorderColors {
            left: RED,
            right: GREEN,
            top: BLUE,
            bottom: Color::WHITE,
        });
    }));
    list.push_quad(
        Rect::new(0.0, 0.0, 24.0, 20.0),
        Color::TRANSPARENT,
        BorderWidths([2.0, 4.0, 6.0, 3.0]),
        1.0,
        QuadPaint::default().with(|paint| paint.decoration = Some(decoration)),
    );
    let size = [24, 20];
    let mut pixels = blank(size);
    render(
        &mut CpuUiRenderer::new(),
        &list,
        &mut pixels,
        size,
        DamageRegion::FULL,
    );
    for ([x, y], color) in [
        ([0, 10], [255, 0, 0, 255]),
        ([22, 10], [0, 255, 0, 255]),
        ([12, 3], [0, 0, 255, 255]),
        ([12, 18], [255; 4]),
        ([1, 2], [0, 0, 255, 255]), // 2.5 / 6 is smaller than 1.5 / 2.
        ([0, 1], [255, 0, 0, 255]), // Both sides score 0.25, so left wins.
        ([12, 10], [0; 4]),
    ] {
        assert_eq!(pixel(&pixels, size[0], x, y), color, "({x}, {y})");
    }
}

#[test]
fn scale_down_centers_natural_texels_and_shrinks_oversized_sprites() {
    let mut renderer = CpuUiRenderer::new();
    let colors = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255; 4],
    ];
    let texels: Vec<_> = colors.into_iter().chain(colors).flatten().collect();
    let id = TextureId(1);
    renderer.register_texture(id, CpuTexture::from_rgba8(4, 2, &texels).unwrap());
    let mut list = DrawList::new();
    for rect in [Rect::new(0.0, 0.0, 8.0, 6.0), Rect::new(8.0, 0.0, 2.0, 5.0)] {
        list.push_fitted_sprite(
            rect,
            id,
            UvRect::FULL,
            Color::WHITE,
            TexturePaint::default().with(|paint| paint.sampling = TextureSampling::Nearest),
            TextureFit::ScaleDown,
        );
    }
    let size = [10, 6];
    let mut pixels = blank(size);
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let expected = match (x, y) {
                (2..=5, 2..=3) => colors[(x - 2) as usize],
                (8..=9, 2) => colors[(2 * (x - 8) + 1) as usize],
                _ => [0; 4],
            };
            assert_eq!(pixel(&pixels, size[0], x, y), expected, "({x}, {y})");
        }
    }
}

#[test]
fn nearest_filter_overrides_linear_per_draw_and_preserves_repeat_addressing() {
    let id = TextureId(1);
    let mut renderer = CpuUiRenderer::new();
    let source = CpuTexture::from_rgba8(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
    renderer.register_texture(
        id,
        source.with_sampler(
            CpuSampler::default()
                .with_address([CpuTextureAddress::Repeat, CpuTextureAddress::ClampToEdge]),
        ),
    );
    let mut list = DrawList::new();
    for (y, push) in [DrawList::push_sprite, DrawList::push_external_texture_paint]
        .into_iter()
        .enumerate()
    {
        for (column, (sampling, uv)) in [
            (TextureSampling::Linear, UvRect::FULL),
            (TextureSampling::Nearest, UvRect::FULL),
            (
                TextureSampling::Nearest,
                UvRect {
                    u0: 1.0,
                    u1: 2.0,
                    ..UvRect::FULL
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            push(
                &mut list,
                Rect::new((column * 5) as f32, y as f32, 5.0, 1.0),
                id,
                uv,
                Color::WHITE,
                TexturePaint::default().with(|paint| paint.sampling = sampling),
            );
        }
    }
    let size = [15, 2];
    let mut pixels = blank(size);
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    for y in 0..2 {
        let [red, green, blue, alpha] = pixel(&pixels, size[0], 2, y);
        assert_eq!((green, alpha), (0, 255));
        assert!(red.abs_diff(188) <= 1 && blue.abs_diff(188) <= 1);
        assert_eq!(pixel(&pixels, size[0], 7, y), [0, 0, 255, 255]);
        assert_eq!(pixel(&pixels, size[0], 10, y), [255, 0, 0, 255]);
        assert_eq!(pixel(&pixels, size[0], 14, y), [0, 0, 255, 255]);
    }
}

#[test]
fn indexed_gradients_match_legacy_geometry_and_eight_stop_interpolation() {
    let size = [17, 11];
    let bounds = Rect::new(0.0, 0.0, 17.0, 11.0);
    let center = [0.31, 0.67];
    let angle = -std::f32::consts::FRAC_PI_4;
    let offsets = [0.0, 0.1, 0.25, 0.25, 0.6, 0.8, 0.9, 1.0];
    let colors = [
        BLUE,
        GREEN.modulate_alpha(0.25),
        Color::WHITE,
        Color::BLACK,
        RED.modulate_alpha(0.5),
        BLUE,
        Color::TRANSPARENT,
        GREEN,
    ];
    let stops = || {
        colors
            .into_iter()
            .zip(offsets)
            .map(|(color, offset)| GradientStop { color, offset })
            .collect()
    };
    let color_space = GradientColorSpace::Linear;
    let gradients = [
        Gradient::Linear {
            angle,
            stops: stops(),
            color_space,
        },
        Gradient::Radial {
            center,
            radius: [0.5; 2],
            stops: stops(),
            color_space,
        },
        Gradient::Conic {
            center,
            start_angle: angle,
            stops: stops(),
            color_space,
        },
    ];
    let paint = QuadPaint::default().with(|paint| {
        paint.border_color = Color::WHITE;
        paint.corners = Corners::all(2.0);
    });
    let border = BorderWidths::all(1.0);
    let opacity = 0.75;
    let mut renderer = CpuUiRenderer::new();
    let mut expected = blank(size);
    let mut actual = blank(size);
    for (kind, gradient) in gradients.into_iter().enumerate() {
        let mut legacy = DrawList::new();
        let decoration = legacy.push_decoration(
            &QuadDecoration::default().with(|decoration| decoration.gradient = Some(gradient)),
        );
        legacy.push_quad(
            bounds,
            Color::TRANSPARENT,
            border,
            opacity,
            paint.with(|options| options.decoration = Some(decoration)),
        );
        let mut indexed = DrawList::new();
        let gradient = indexed
            .paint_payloads_mut()
            .push_dynamic_gradient(GpuGradientPayload {
                header_packed: (8 << 8) | kind as u32,
                angle_or_from_rad: angle,
                center_x: center[0],
                center_y: center[1],
                stop_colors: colors.map(|color| premultiply_linear_rgba(color.to_array())),
                stop_positions: offsets,
            })
            .unwrap();
        indexed.push_gradient_quad(bounds, gradient, border, opacity, paint);
        render(
            &mut renderer,
            &legacy,
            &mut expected,
            size,
            DamageRegion::FULL,
        );
        render(
            &mut renderer,
            &indexed,
            &mut actual,
            size,
            DamageRegion::FULL,
        );
        assert_eq!(actual, expected, "gradient kind {kind}");
    }
}

#[test]
fn indexed_gradient_oklab_weights_straight_stop_colors_by_alpha() {
    let size = [9, 2];
    let mut list = DrawList::new();
    let mut payload = GpuGradientPayload::default();
    payload.stop_positions[1] = 1.0;
    payload.stop_colors[0] = RED.to_array();
    payload.stop_colors[1] = [0.0, 0.0, 0.25, 0.25];
    for row in 0..2 {
        payload.header_packed = (2 << 8) | (row << 16);
        let index = list
            .paint_payloads_mut()
            .push_dynamic_gradient(payload)
            .unwrap();
        list.push_gradient_quad(
            Rect::new(0.0, row as f32, 9.0, 1.0),
            index,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
    }
    let mut pixels = blank(size);
    render(
        &mut CpuUiRenderer::new(),
        &list,
        &mut pixels,
        size,
        DamageRegion::FULL,
    );
    // At the midpoint, the opaque red contributes 80% of the straight color.
    for (row, rgb) in [[231_u8, 0, 124], [209, 68, 96]].into_iter().enumerate() {
        let actual = pixel(&pixels, size[0], 4, row as u32);
        assert_eq!(actual[3], 159);
        for (channel, expected) in actual.into_iter().zip(rgb) {
            assert!(
                channel.abs_diff(expected) <= 1,
                "midpoint {actual:?}, expected RGB {rgb:?}"
            );
        }
    }
}

#[test]
fn indexed_oklab_gradient_clamps_negative_rgb_before_compositing() {
    let size = [9, 1];
    let bounds = Rect::new(0.0, 0.0, 9.0, 1.0);
    let mut list = DrawList::new();
    quad(&mut list, bounds, RED);
    let mut payload = GpuGradientPayload {
        header_packed: (2 << 8) | (1 << 16),
        ..Default::default()
    };
    payload.stop_colors[0] = GREEN.to_array();
    payload.stop_colors[1] = BLUE.to_array();
    payload.stop_positions[1] = 1.0;
    let index = list
        .paint_payloads_mut()
        .push_dynamic_gradient(payload)
        .unwrap();
    list.push_gradient_quad(
        bounds,
        index,
        BorderWidths::default(),
        0.5,
        QuadPaint::default(),
    );
    let mut pixels = blank(size);
    render(
        &mut CpuUiRenderer::new(),
        &list,
        &mut pixels,
        size,
        DamageRegion::FULL,
    );
    // The Oklab midpoint has negative red before clipping to linear sRGB.
    assert_eq!(pixel(&pixels, size[0], 4, 0)[0], 188);
}

fn bg_image_template() -> BgImageRomTemplate {
    BgImageRomTemplate::new(1, PaintInkRef::new(0), 0, 0, 1, 0, [0.0; 4])
}

#[test]
fn indexed_paint_isolated_between_themes_after_one_theme_changes() {
    let gradient = GradientRomTemplate::new(
        0,
        2,
        0,
        0.0,
        [0.5; 2],
        [PaintInkRef::new(0); MAX_GRADIENT_STOPS],
        [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    );
    let (light, dark) = (PaintThemeContextId(1), PaintThemeContextId(2));
    let template_id = PaintTemplateId(0);
    let mut list = DrawList::new();
    let mut renderer = CpuUiRenderer::new();
    renderer.register_texture(
        TextureId(1),
        CpuTexture::from_rgba8(1, 1, &[255; 4]).unwrap(),
    );
    let size = [8, 8];
    let mut pixels = blank(size);
    for (color, expected) in [(RED, [255, 0, 0, 255]), (GREEN, [0, 255, 0, 255])] {
        list.clear();
        list.paint_payloads_mut().invalidate_theme(light);
        for (x, theme, color) in [(0.0, light, color), (4.0, dark, BLUE)] {
            let buffer = list.paint_payloads_mut();
            let gradient = buffer
                .resolve_gradient(template_id, theme, &gradient, |_, _| color.to_array())
                .unwrap();
            let image = buffer
                .resolve_bg_image(template_id, theme, &bg_image_template(), |_, _| {
                    color.to_array()
                })
                .unwrap();
            list.push_gradient_quad(
                Rect::new(x, 0.0, 4.0, 4.0),
                gradient,
                BorderWidths::default(),
                1.0,
                QuadPaint::default(),
            );
            assert!(list.push_bg_image(
                Rect::new(x, 4.0, 4.0, 4.0),
                image,
                Corners::default(),
                1.0,
                false
            ));
        }
        render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
        for y in [1, 5] {
            assert_eq!(pixel(&pixels, size[0], 1, y), expected);
            assert_eq!(pixel(&pixels, size[0], 5, y), [0, 0, 255, 255]);
        }
    }
}

fn grid_texel(x: u8, y: u8) -> [u8; 4] {
    [x * 20, y * 20, 0, 255]
}

fn grid_texture(width: u8, height: u8) -> CpuTexture {
    let texels: Vec<_> = (0..height)
        .flat_map(|y| (0..width).flat_map(move |x| grid_texel(x, y)))
        .collect();
    CpuTexture::from_rgba8(width.into(), height.into(), &texels).unwrap()
}

fn resolve_white_bg_image(
    list: &mut DrawList,
    id: u32,
    template: BgImageRomTemplate,
) -> BgImagePayloadIndex {
    list.paint_payloads_mut()
        .resolve_bg_image(
            PaintTemplateId(id),
            PaintThemeContextId(0),
            &template,
            |_, _| Color::WHITE.to_array(),
        )
        .unwrap()
}

#[test]
fn indexed_background_image_uses_each_fit_mode() {
    let mut renderer = CpuUiRenderer::new();
    renderer.register_texture(TextureId(1), grid_texture(4, 2));
    let mut list = DrawList::new();
    for fit in 0..4 {
        let index =
            resolve_white_bg_image(&mut list, fit.into(), bg_image_template().with_fit(fit));
        let bounds = Rect::new(f32::from(fit) * 8.0, 0.0, 8.0, 8.0);
        assert!(list.push_bg_image(bounds, index, Corners::default(), 1.0, false));
    }
    let size = [32, 8];
    let mut pixels = blank(size);
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    for (fit, expected) in [
        [
            grid_texel(0, 0),
            grid_texel(0, 0),
            grid_texel(1, 0),
            grid_texel(2, 1),
            grid_texel(3, 1),
        ],
        [
            [0; 4],
            grid_texel(0, 0),
            grid_texel(1, 0),
            grid_texel(2, 1),
            [0; 4],
        ],
        [
            grid_texel(1, 0),
            grid_texel(1, 0),
            grid_texel(1, 0),
            grid_texel(2, 1),
            grid_texel(2, 1),
        ],
        [[0; 4], [0; 4], grid_texel(0, 0), grid_texel(3, 1), [0; 4]],
    ]
    .into_iter()
    .enumerate()
    {
        for ((x, y), expected) in [(0, 0), (0, 2), (2, 3), (5, 4), (7, 7)]
            .into_iter()
            .zip(expected)
        {
            assert_eq!(
                pixel(&pixels, size[0], fit as u32 * 8 + x, y),
                expected,
                "fit {fit} at ({x}, {y})"
            );
        }
    }
}

#[test]
fn indexed_background_image_clamps_nine_slice_insets_proportionally_in_both_directions() {
    let mut renderer = CpuUiRenderer::new();
    renderer.register_texture(TextureId(1), grid_texture(12, 12));
    let mut list = DrawList::new();
    let index = resolve_white_bg_image(
        &mut list,
        0,
        bg_image_template().with_slice_insets([6.0, 3.0, 3.0, 6.0]),
    );
    for (x, rtl) in [(0.0, false), (3.0, true)] {
        assert!(list.push_bg_image(
            Rect::new(x, 0.0, 3.0, 3.0),
            index,
            Corners::default(),
            1.0,
            rtl
        ));
    }
    let size = [6, 3];
    let mut pixels = blank(size);
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    for (y, row) in [1, 4, 10].into_iter().enumerate() {
        for (x, column) in [1, 7, 10, 1, 4, 10].into_iter().enumerate() {
            assert_eq!(
                pixel(&pixels, size[0], x as u32, y as u32),
                grid_texel(column, row),
                "({x}, {y})"
            );
        }
    }
}

#[test]
fn indexed_background_image_repeats_only_the_middle_of_each_requested_axis() {
    let mut renderer = CpuUiRenderer::new();
    renderer.register_texture(TextureId(1), grid_texture(4, 4));
    let mut list = DrawList::new();
    for repeat in 0..4 {
        let index = resolve_white_bg_image(
            &mut list,
            repeat.into(),
            bg_image_template()
                .with_repeat(repeat)
                .with_slice_insets([1.0; 4]),
        );
        let bounds = Rect::new(f32::from(repeat) * 7.0, 0.0, 7.0, 7.0);
        assert!(list.push_bg_image(bounds, index, Corners::default(), 1.0, false));
    }
    let size = [28, 7];
    let mut pixels = blank(size);
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    let stretch = [0, 1, 1, 2, 2, 2, 3];
    let tile = [0, 1, 2, 1, 2, 1, 3];
    for (repeat, (columns, rows)) in [
        (stretch, stretch),
        (tile, stretch),
        (stretch, tile),
        (tile, tile),
    ]
    .into_iter()
    .enumerate()
    {
        for (y, row) in rows.into_iter().enumerate() {
            for (x, column) in columns.into_iter().enumerate() {
                assert_eq!(
                    pixel(&pixels, size[0], (repeat * 7 + x) as u32, y as u32),
                    grid_texel(column, row),
                    "repeat {repeat} at ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn indexed_background_image_uses_payload_sampler_and_premultiplied_tint() {
    let mut renderer = CpuUiRenderer::new();
    renderer.register_texture(
        TextureId(1),
        CpuTexture::from_rgba8(2, 1, &[255, 255, 255, 255, 0, 255, 0, 0])
            .unwrap()
            .with_sampler(
                CpuSampler::default()
                    .with_filter(CpuTextureFilter::Nearest)
                    .with_address([CpuTextureAddress::Repeat; 2]),
            ),
    );
    let mut list = DrawList::new();
    let image = list
        .paint_payloads_mut()
        .resolve_bg_image(
            PaintTemplateId(0),
            PaintThemeContextId(0),
            &bg_image_template().with_sampling(0),
            |_, _| [1.0, 0.25, 0.0, 0.5],
        )
        .unwrap();
    let size = [5, 1];
    let bounds = Rect::new(0.0, 0.0, 5.0, 1.0);
    assert!(list.push_bg_image(bounds, image, Corners::default(), 0.5, false));
    let mut pixels = blank(size);
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    assert_eq!(pixel(&pixels, size[0], 0, 0), [255, 137, 0, 64]);
    assert_eq!(pixel(&pixels, size[0], 2, 0), [255, 137, 0, 32]);
    assert_eq!(pixel(&pixels, size[0], 4, 0), [0; 4]);
}

#[test]
fn transformed_polygon_uses_its_push_space_and_antialiases_the_edge() {
    let mut list = DrawList::new();
    list.push_transform(Affine2d::translation([3.25, 2.0]).matrix());
    let triangle = ClipPolygon::new(&[[0.0, 0.0], [6.0, 0.0], [0.0, 6.0]]).unwrap();
    list.push_clip_polygon(triangle);
    list.push_transform(Affine2d::translation([1.0, 0.0]).matrix());
    quad(&mut list, Rect::new(-10.0, -10.0, 24.0, 24.0), Color::WHITE);
    list.extend_commands([
        DrawCmd::PopTransform,
        DrawCmd::PopClip,
        DrawCmd::PopTransform,
    ]);
    let size = [12, 12];
    let mut pixels = blank(size);
    render(
        &mut CpuUiRenderer::new(),
        &list,
        &mut pixels,
        size,
        DamageRegion::FULL,
    );
    assert_eq!(pixel(&pixels, size[0], 4, 3), [255; 4]);
    assert_eq!(pixel(&pixels, size[0], 8, 6), [0; 4]);
    assert_eq!(pixel(&pixels, size[0], 5, 5), [255, 255, 255, 173]);
}

#[test]
fn isolation_filters_and_fades_overlapping_draws_once_and_masks_the_destination() {
    let mut list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, 16.0, 12.0);
    quad(&mut list, bounds, Color::BLACK);
    let matrix = list.push_layer_effect(
        fret_render::LayerEffect::default().with_color_matrix(ColorMatrix::brightness(0.5)),
    );
    list.push(DrawCmd::PushLayer {
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: Some(matrix),
    });
    quad(&mut list, Rect::new(0.0, 0.0, 8.0, 12.0), Color::WHITE);
    quad(&mut list, Rect::new(4.0, 0.0, 6.0, 12.0), Color::WHITE);
    list.push(DrawCmd::PopLayer);
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::DstIn,
        bounds: Rect::new(7.0, 0.0, 8.0, 12.0),
        effect: None,
    });
    quad(
        &mut list,
        Rect::new(7.0, 0.0, 2.0, 12.0),
        RED.modulate_alpha(0.5),
    );
    list.push(DrawCmd::PopLayer);
    let size = [16, 12];
    let mut pixels = blank(size);
    render(
        &mut CpuUiRenderer::new(),
        &list,
        &mut pixels,
        size,
        DamageRegion::FULL,
    );
    assert_eq!(pixel(&pixels, size[0], 2, 5), [137, 137, 137, 255]);
    assert_eq!(pixel(&pixels, size[0], 5, 5), [137, 137, 137, 255]);
    assert_eq!(pixel(&pixels, size[0], 8, 5), [137, 137, 137, 128]);
    assert_eq!(pixel(&pixels, size[0], 10, 5), [0; 4]);
    assert_eq!(pixel(&pixels, size[0], 15, 5), [0, 0, 0, 255]);
}

#[test]
fn nested_destination_mask_clears_its_parent_outside_the_mask_bounds() {
    let size = [16, 12];
    let bounds = Rect::new(0.0, 0.0, 16.0, 12.0);
    let mask = Rect::new(7.0, 0.0, 2.0, 12.0);
    let mut list = DrawList::new();
    quad(&mut list, bounds, Color::BLACK);
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: None,
    });
    quad(&mut list, bounds, Color::WHITE);
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::DstIn,
        bounds: mask,
        effect: None,
    });
    quad(&mut list, mask, Color::WHITE);
    list.extend_commands([DrawCmd::PopLayer, DrawCmd::PopLayer]);

    let mut pixels = blank(size);
    render(
        &mut CpuUiRenderer::new(),
        &list,
        &mut pixels,
        size,
        DamageRegion::FULL,
    );
    assert_eq!(pixel(&pixels, size[0], 5, 5), [0, 0, 0, 255]);
    assert_eq!(pixel(&pixels, size[0], 8, 5), [255; 4]);
    assert_eq!(pixel(&pixels, size[0], 15, 5), [0, 0, 0, 255]);
}

fn glass(list: &mut DrawList, bounds: Rect, radius: f32) {
    list.push(DrawCmd::BackdropBlur {
        bounds,
        corners: Default::default(),
        radius,
        opacity: 1.0,
        saturation: 1.0,
    });
}

#[test]
fn backdrop_reads_earlier_draws_and_fallback_composites_only_its_tint() {
    let size = [32, 16];
    let mut list = DrawList::new();
    quad(&mut list, Rect::new(0.0, 0.0, 16.0, 16.0), Color::BLACK);
    quad(&mut list, Rect::new(16.0, 0.0, 16.0, 16.0), Color::WHITE);
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        0.0, 4.0, 32.0, 8.0,
    ))));
    glass(&mut list, Rect::new(0.0, 0.0, 32.0, 16.0), 2.0);
    list.push(DrawCmd::PopClip);
    let mut pixels = blank(size);
    let mut renderer = CpuUiRenderer::new();
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    assert_eq!(pixel(&pixels, size[0], 15, 8), [170, 170, 170, 255]);
    assert_eq!(pixel(&pixels, size[0], 16, 8), [203, 203, 203, 255]);
    assert_eq!(pixel(&pixels, size[0], 15, 2), [0, 0, 0, 255]);
    renderer.set_backdrop_policy(BackdropPolicy::TintedFallback { tint: GREEN });
    render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    assert_eq!(pixel(&pixels, size[0], 15, 8), [0, 255, 0, 255]);
    assert_eq!(pixel(&pixels, size[0], 15, 2), [0, 0, 0, 255]);
}

#[test]
fn backdrop_and_layer_replay_are_identical_in_dirty_tiles_and_native_bands() {
    let size = [720, 384];
    let bounds = Rect::new(0.0, 0.0, 720.0, 384.0);
    let mut list = DrawList::new();
    quad(&mut list, bounds, Color::WHITE);
    quad(&mut list, Rect::new(0.0, 0.0, 306.0, 192.0), BLUE);
    list.push(DrawCmd::PushLayer {
        opacity: 0.75,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: None,
    });
    glass(&mut list, Rect::new(250.0, 20.0, 180.0, 320.0), 7.0);
    glass(&mut list, Rect::new(300.0, 30.0, 90.0, 250.0), 5.0);
    list.push(DrawCmd::PopLayer);
    let mut serial = CpuUiRenderer::new();
    let mut initial = blank(size);
    render(&mut serial, &list, &mut initial, size, DamageRegion::FULL);
    let mut banded = CpuUiRenderer::new();
    banded.set_threads(4);
    let mut bands = blank(size);
    let stats = render(&mut banded, &list, &mut bands, size, DamageRegion::FULL);
    assert_eq!(stats.pixels_touched, (size[0] * size[1]) as usize);
    assert_eq!(bands, initial);

    let tile = Rect::new(295.0, 185.0, 40.0, 17.0);
    let mut incremental = vec![13; initial.len()];
    let stats = render(
        &mut serial,
        &list,
        &mut incremental,
        size,
        DamageRegion::from(tile),
    );
    assert_eq!(stats.pixels_touched, 40 * 17);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let expected = if (295..335).contains(&x) && (185..202).contains(&y) {
                pixel(&initial, size[0], x, y)
            } else {
                [13; 4]
            };
            assert_eq!(pixel(&incremental, size[0], x, y), expected, "({x}, {y})");
        }
    }
}

struct BlueMaterial;

impl CpuMaterialHook for BlueMaterial {
    fn supports(&self, material: MaterialId) -> bool {
        material == MaterialId(7)
    }

    fn sample(&self, sample: CpuMaterialSample<'_>) -> Color {
        assert_eq!(sample.payload, [20]);
        BLUE
    }
}

#[test]
fn unsupported_resources_are_counted_and_a_material_can_supply_cpu_samples() {
    let size = [8, 8];
    let bounds = Rect::new(0.0, 0.0, 8.0, 8.0);
    let mut list = DrawList::new();
    list.push(DrawCmd::RenderSlot { id: 1, bounds });
    list.push_material(bounds, MaterialId(8), &[], 1.0, 4);
    list.push_material(bounds, MaterialId(7), &[20], 0.5, 4);
    list.push_sprite(
        bounds,
        TextureId(7),
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    list.push_material(bounds, MaterialId(8), &[], 1.0, 0);
    list.push_material(bounds, MaterialId(7), &[], 1.0, 0);
    let mut projective = Affine2d::IDENTITY.matrix();
    projective[0][3] = 0.01;
    list.push_transform(projective);
    quad(&mut list, bounds, Color::WHITE);
    list.push(DrawCmd::PopTransform);
    let mut pixels = blank(size);
    let mut renderer = CpuUiRenderer::new();
    renderer.set_material_hook(Some(Box::new(BlueMaterial)));
    let stats = render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
    assert_eq!(stats.commands_drawn, 1);
    assert_eq!(stats.unsupported_slots, 1);
    assert_eq!(stats.unsupported_materials, 1);
    assert_eq!(stats.unsupported_transforms, 1);
    assert_eq!(stats.missing_textures, 1);
    assert_eq!(pixel(&pixels, size[0], 5, 5), [0, 0, 255, 128]);
}

#[test]
fn malformed_scope_does_not_modify_the_target() {
    let mut list = DrawList::new();
    quad(&mut list, Rect::new(0.0, 0.0, 2.0, 2.0), Color::WHITE);
    list.push(DrawCmd::PopLayer);
    let mut pixels = [93; 16];
    let error = CpuUiRenderer::new().render(
        &list,
        CpuTarget::new(&mut pixels, 2, 2, 8, CpuPixelFormat::Rgba8Srgb, 1.0),
        DamageRegion::FULL,
        &font_resolver(|_| None),
    );
    assert_eq!(error, Err(CpuRenderError::InvalidDrawList));
    assert_eq!(pixels, [93; 16]);
}

#[test]
fn missing_paint_rows_are_rejected_even_outside_the_target() {
    let bounds = Rect::new(20.0, 20.0, 2.0, 2.0);
    let mut foreign = DrawList::new();
    let decoration = foreign.push_decoration(&QuadDecoration::default());
    let paint = QuadPaint::default().with(|paint| paint.decoration = Some(decoration));
    foreign.push_quad(bounds, BLUE, BorderWidths::default(), 1.0, paint);
    foreign.push_sprite(
        bounds,
        TextureId(1),
        UvRect::FULL,
        Color::WHITE,
        TexturePaint::default().with(|paint| paint.corners = Corners::all(1.0)),
    );

    let mut renderer = CpuUiRenderer::new();
    for (case, list) in [
        "quad paint",
        "texture paint",
        "decoration",
        "gradient",
        "background image",
    ]
    .into_iter()
    .zip([
        {
            let mut list = DrawList::new();
            list.push(foreign.commands()[0].clone());
            list
        },
        {
            let mut list = DrawList::new();
            list.push(foreign.commands()[1].clone());
            list
        },
        {
            let mut list = DrawList::new();
            list.push_quad(bounds, BLUE, BorderWidths::default(), 1.0, paint);
            list
        },
        {
            let mut list = DrawList::new();
            list.push_gradient_quad(
                bounds,
                GradientPayloadIndex::new(0),
                Default::default(),
                1.0,
                Default::default(),
            );
            list
        },
        {
            let mut list = DrawList::new();
            let image = list
                .paint_payloads_mut()
                .push_dynamic_bg_image(GpuBgImagePayload::default())
                .unwrap();
            assert!(list.push_bg_image(bounds, image, Corners::default(), 1.0, false));
            list.paint_payloads_mut().begin_frame();
            list
        },
    ]) {
        let mut pixels = [93; 16];
        assert_eq!(
            renderer.render(
                &list,
                CpuTarget::new(&mut pixels, 2, 2, 8, CpuPixelFormat::Rgba8Srgb, 1.0),
                DamageRegion::FULL,
                &font_resolver(|_| None),
            ),
            Err(CpuRenderError::InvalidDrawList),
            "{case}"
        );
        assert_eq!(pixels, [93; 16], "{case}");
    }
}

#[test]
fn porter_duff_layers_distinguish_zero_opacity_and_clipped_clear() {
    let size = [16, 12];
    let full = Rect::new(0.0, 0.0, 16.0, 12.0);
    let clip = Rect::new(4.0, 4.0, 8.0, 4.0);
    let mut renderer = CpuUiRenderer::new();
    let mut pixels = blank(size);
    for (mode, opacity, expected) in [
        (BlendMode::DstOut, 0.0, 255),
        (BlendMode::DstOut, 0.5, 128),
        (BlendMode::DstIn, 0.0, 0),
        (BlendMode::SrcIn, 0.0, 0),
        (BlendMode::SrcIn, 0.5, 128),
    ] {
        let mut list = DrawList::new();
        quad(&mut list, full, Color::WHITE);
        list.push(DrawCmd::PushClip(ClipShape::rect(clip)));
        list.push(DrawCmd::PushLayer {
            opacity,
            blend_mode: mode,
            bounds: full,
            effect: None,
        });
        quad(&mut list, full, Color::WHITE);
        list.extend_commands([DrawCmd::PopLayer, DrawCmd::PopClip]);
        render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
        assert_eq!(
            pixel(&pixels, size[0], 6, 6)[3],
            expected,
            "{mode:?}, {opacity}"
        );
        assert_eq!(pixel(&pixels, size[0], 3, 6), [255; 4]);
    }
}

#[test]
fn spatial_filter_partial_replay_matches_a_full_repaint_without_allocating() {
    use fret_render::{DropShadow, LayerEffect};

    let size = [36, 36];
    let bounds = Rect::new(12.0, 10.0, 12.0, 12.0);
    let mut list = DrawList::new();
    let scene = |list: &mut DrawList, fill| {
        list.clear();
        let id = list.push_layer_effect(
            LayerEffect::default()
                .with_blur(5.5)
                .with_drop_shadow(DropShadow::new([3.5, -1.5], 2.0, Color::BLACK)),
        );
        list.push(DrawCmd::PushLayer {
            opacity: 0.75,
            blend_mode: BlendMode::SrcOver,
            bounds,
            effect: Some(id),
        });
        list.push(DrawCmd::PushClip(ClipShape::new(bounds, Corners::all(6.0))));
        quad(list, bounds, fill);
        list.extend_commands([DrawCmd::PopClip, DrawCmd::PopLayer]);
    };
    let mut renderer = CpuUiRenderer::new();
    let mut pixels = blank(size);
    let mut full = blank(size);
    let mut dirty = DamageRegion::EMPTY;
    dirty.add(Rect::new(15.0, 3.0, 6.0, 30.0));
    for policy in [
        BackdropPolicy::Blur,
        BackdropPolicy::TintedFallback { tint: BLUE },
    ] {
        renderer.set_backdrop_policy(policy);
        scene(&mut list, RED);
        render(&mut renderer, &list, &mut pixels, size, DamageRegion::FULL);
        scene(&mut list, GREEN);
        render(&mut renderer, &list, &mut full, size, DamageRegion::FULL);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let allocations = allocation_counter::measure(|| {
                render(&mut renderer, &list, &mut pixels, size, dirty);
            });
            assert_eq!(allocations.count_total, 0, "{allocations:?}");
        }
        #[cfg(target_arch = "wasm32")]
        render(&mut renderer, &list, &mut pixels, size, dirty);
        for y in 3..33 {
            for x in 15..21 {
                assert_eq!(pixel(&pixels, size[0], x, y), pixel(&full, size[0], x, y));
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn warmed_bands_preserve_disjoint_bgra_damage_and_padding_without_allocating() {
    let mut list = DrawList::new();
    quad(
        &mut list,
        Rect::new(0.0, 0.0, 700.0, 500.0),
        Color::from_srgb8(38, 44, 58, 255),
    );
    list.push_transform_with_snap(
        Affine2d::from_cols([1.0, 0.09], [-0.06, 1.0], [24.3, -11.2]).matrix(),
        fret_render::SnapMode::Preserve,
    );
    list.push_quad(
        Rect::new(1.0, 7.25, 490.0, 275.5),
        Color::from_srgb8(140, 65, 233, 160),
        BorderWidths::all(1.25),
        1.0,
        QuadPaint::default().with(|p| {
            p.corners = Corners::all(18.0);
            p.border_color = RED;
        }),
    );
    list.push(DrawCmd::PopTransform);
    let stride = 800 * 4 + 17;
    let mut pixels = vec![67; stride * 523 - 17];
    let mut full = pixels.clone();
    let mut renderer = CpuUiRenderer::new();
    let paint = |renderer: &mut CpuUiRenderer, buf: &mut [u8], damage| {
        renderer
            .render(
                &list,
                CpuTarget::new(buf, 800, 523, stride, CpuPixelFormat::Bgra8Srgb, 1.25),
                damage,
                &font_resolver(|_| None),
            )
            .unwrap()
    };
    paint(&mut renderer, &mut full, DamageRegion::FULL);
    renderer.set_threads(4);
    let mut damage = DamageRegion::from(Rect::new(8.0, 8.0, 288.0, 400.0));
    damage.add(Rect::new(340.0, 8.0, 288.0, 400.0));
    for dirty in [DamageRegion::FULL, damage] {
        let stats = paint(&mut renderer, &mut pixels, dirty);
        pixels.fill(67);
        let allocations = allocation_counter::measure(|| {
            assert_eq!(paint(&mut renderer, &mut pixels, dirty), stats)
        });
        assert_eq!(allocations.count_total, 0, "{allocations:?}");
        for (i, &v) in pixels.iter().enumerate() {
            let (x, y) = ((i % stride) / 4, i / stride);
            let inside =
                (10..510).contains(&y) && ((10..370).contains(&x) || (425..785).contains(&x));
            assert_eq!(
                v,
                if dirty.is_full() || inside {
                    full[i]
                } else {
                    67
                },
                "{x} {y}"
            );
        }
    }
}
