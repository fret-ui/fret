#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use fret_render::{
    BorderWidths, BoxShadow, Color, Corners, DrawCmd, DrawList, FontSource, GlyphKey,
    GradientColorSpace, GradientStop, GradientView, PositionedGlyph, QuadDecorationView, QuadPaint,
    Rect, UiSurface, font_resolver,
    liquid_glass::{
        LIQUID_GLASS_MATERIAL, LIQUID_GLASS_MORPH_MATERIAL, LiquidGlassCapsule,
        LiquidGlassMorphGroup, LiquidGlassParams,
    },
};
use fret_wgpu::{
    BackdropSource, PassTargetKey, PrepareConfig, UiPassState, UiRenderPass, WgpuUiRenderer,
    register_liquid_glass_material_for_frame, register_liquid_glass_morph_material_for_frame,
    test_support::{
        OffscreenColor, OffscreenTarget, headless_gpu, read_pixels, record_offscreen,
        write_rgba_png,
    },
};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
};

const SRGB_TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);

fn pixel(pixels: &[[u8; 4]], width: u32, x: u32, y: u32) -> [u8; 4] {
    pixels[(y * width + x) as usize]
}

fn push_rounded_quad(list: &mut DrawList, rect: Rect, color: Color, radius: f32, opacity: f32) {
    let paint = QuadPaint::default().with(|p| {
        p.corners = Corners::all(radius);
    });
    list.push_quad(rect, color, BorderWidths::default(), opacity, paint);
}

fn push_gradient_quad(list: &mut DrawList, rect: Rect, gradient: GradientView<'_>) {
    let mut dec = QuadDecorationView::default();
    dec.gradient = Some(gradient);
    let dec_id = list.push_decoration_view(dec);
    list.push_quad(
        rect,
        Color::WHITE,
        BorderWidths::default(),
        1.0,
        QuadPaint::default().with(|p| p.decoration = Some(dec_id)),
    );
}

fn push_text(
    list: &mut DrawList,
    face: &FontRef<'_>,
    text: &str,
    size_dp: f32,
    scale_factor: f32,
    origin: [f32; 2],
    color: Color,
) {
    let charmap = face.charmap();
    let metrics = face.glyph_metrics(Size::new(size_dp), LocationRef::default());
    let mut pen_x = origin[0];
    let mut glyphs = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let Some(gid) = charmap.map(ch) else {
            continue;
        };
        let advance = metrics.advance_width(gid).unwrap_or(size_dp * 0.5);
        if !ch.is_whitespace() {
            glyphs.push(PositionedGlyph {
                key: GlyphKey {
                    glyph_id: gid.to_u32() as u16,
                    size_px_q4: (size_dp * scale_factor * 16.0).round() as u16,
                    ..GlyphKey::default()
                },
                x: pen_x,
                y: origin[1],
            });
        }
        pen_x += advance;
    }
    if !glyphs.is_empty() {
        list.push_glyph_run(&glyphs, color);
    }
}

fn push_floating_shadow(list: &mut DrawList, rect: Rect, radius: f32, alpha: u8) {
    let shadows = [BoxShadow::new(
        [0.0, 10.0],
        26.0,
        -2.0,
        Color::from_srgb8(8, 12, 24, alpha),
        false,
    )];
    let mut dec = QuadDecorationView::default();
    dec.shadows = &shadows;
    let dec_id = list.push_decoration_view(dec);
    let paint = QuadPaint::default().with(|p| {
        p.corners = Corners::all(radius);
        p.corner_smoothing = 0.6;
        p.decoration = Some(dec_id);
    });
    list.push_quad(
        rect,
        Color::TRANSPARENT,
        BorderWidths::default(),
        1.0,
        paint,
    );
}

fn render_scene(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &WgpuUiRenderer,
    state: &mut UiPassState,
    phys_size: [u32; 2],
    target: PassTargetKey,
    clear: wgpu::Color,
) -> Vec<[u8; 4]> {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("fret.wgpu.liquid_glass.test"),
    });
    renderer
        .prepare_layers(state, &mut encoder, phys_size, BackdropSource::Clear(clear))
        .unwrap();
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(phys_size, target).with_color(OffscreenColor::Clear(clear)),
        |pass| renderer.render_screen(state, &mut UiRenderPass::new(pass, phys_size)),
    )
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

#[test]
fn liquid_glass_optical_invariants_refraction_dispersion_and_accessibility() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    if !renderer.capabilities().backdrop {
        return;
    }

    let logical_w = 320.0_f32;
    let logical_h = 200.0_f32;
    let scale = 2.0_f32;
    let phys_size = [(logical_w * scale) as u32, (logical_h * scale) as u32];
    let surface = UiSurface::Offscreen {
        width: logical_w,
        height: logical_h,
        scale_factor: scale,
    };

    let material_id = register_liquid_glass_material_for_frame(
        &device,
        &mut renderer,
        SRGB_TARGET,
        14.0,
        1.0,
        32.0,
    );
    assert_ne!(material_id, fret_render::MaterialId(0));
    assert!(renderer.has_material_for_target(LIQUID_GLASS_MATERIAL, SRGB_TARGET));
    assert!(renderer.has_material_for_target(LIQUID_GLASS_MATERIAL, SRGB_TARGET.backdrop_prefix()));

    let render_probe = |renderer: &mut WgpuUiRenderer,
                        params: LiquidGlassParams,
                        edge_x: f32,
                        bounds: Rect|
     -> Vec<[u8; 4]> {
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, edge_x, logical_h),
            Color::BLACK,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        list.push_quad(
            Rect::new(edge_x, 0.0, logical_w - edge_x, logical_h),
            Color::WHITE,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        let payload = params.to_payload_bytes();
        list.push_material(bounds, material_id, &payload, 1.0, 4);

        let mut state = renderer.create_pass_state();
        renderer
            .prepare(&mut state, &queue, &list, SRGB_TARGET, surface)
            .unwrap();
        render_scene(
            &device,
            &queue,
            renderer,
            &mut state,
            phys_size,
            SRGB_TARGET,
            wgpu::Color::BLACK,
        )
    };

    let box_rect = Rect::new(40.0, 30.0, 240.0, 140.0);

    // 1. Flat interior center invariant: zero geometric shift when t == 1.0.
    let flat_params = LiquidGlassParams::crystal_lens()
        .with_frost(0.0)
        .with_tint(Color::TRANSPARENT)
        .with_specular(0.0);
    let center_pixels = render_probe(&mut renderer, flat_params, 160.0, box_rect);
    let left_of_edge = pixel(&center_pixels, phys_size[0], 314, 200);
    let right_of_edge = pixel(&center_pixels, phys_size[0], 326, 200);
    assert!(
        left_of_edge[0] <= 12 && left_of_edge[1] <= 12 && left_of_edge[2] <= 12,
        "flat interior left of edge must stay unshifted black, got {left_of_edge:?}"
    );
    assert!(
        right_of_edge[0] >= 242 && right_of_edge[1] >= 242 && right_of_edge[2] >= 242,
        "flat interior right of edge must stay unshifted white, got {right_of_edge:?}"
    );

    // 2. Curved bevel rim refraction & RGB chromatic dispersion invariant.
    let lens_params = LiquidGlassParams::crystal_lens()
        .with_frost(0.0)
        .with_tint(Color::TRANSPARENT)
        .with_specular(0.0);
    let rim_pixels = render_probe(&mut renderer, lens_params, 66.0, box_rect);

    let mut refracted_bright_over_black = false;
    let mut max_rb_split: u8 = 0;
    for phys_x in 83..132 {
        let p = pixel(&rim_pixels, phys_size[0], phys_x, 200);
        if p[0] > 80 || p[1] > 80 || p[2] > 80 {
            refracted_bright_over_black = true;
        }
        max_rb_split = max_rb_split.max(p[0].abs_diff(p[2]));
    }
    assert!(
        refracted_bright_over_black,
        "curved left bezel must visibly refract white backdrop into the black side"
    );
    assert!(
        max_rb_split >= 24,
        "crystal_lens bezel must exhibit measurable R vs B chromatic dispersion split, got max |R-B|={max_rb_split}"
    );

    // 3. Increase Contrast invariant: zero dispersion + crisp contrast rim stroke.
    let ic_params = lens_params.with_increased_contrast(true);
    let ic_pixels = render_probe(&mut renderer, ic_params, 66.0, box_rect);
    let mut ic_max_rb_split: u8 = 0;
    for phys_x in 83..132 {
        let p = pixel(&ic_pixels, phys_size[0], phys_x, 200);
        ic_max_rb_split = ic_max_rb_split.max(p[0].abs_diff(p[2]));
    }
    assert!(
        ic_max_rb_split <= 2,
        "Increase Contrast must zero RGB chromatic dispersion on monochrome scene, got max |R-B|={ic_max_rb_split}"
    );
    let ic_right_edge = pixel(&ic_pixels, phys_size[0], 558, 200);
    let clear_right_edge = pixel(&rim_pixels, phys_size[0], 558, 200);
    assert!(
        ic_right_edge[0] + 20 < clear_right_edge[0],
        "Increase Contrast must draw a high-contrast dark stroke over bright white backdrop: ic={ic_right_edge:?} vs clear={clear_right_edge:?}"
    );

    // 4. Reduce Transparency invariant: solid opaque squircle ignoring underlying backdrop.
    let rt_params = LiquidGlassParams::frosted_panel().with_reduced_transparency(true);
    let rt_pixels = render_probe(&mut renderer, rt_params, 160.0, box_rect);
    let rt_over_black = pixel(&rt_pixels, phys_size[0], 200, 200);
    let rt_over_white = pixel(&rt_pixels, phys_size[0], 440, 200);
    assert_eq!(rt_over_black[3], 255);
    assert_eq!(rt_over_white[3], 255);
    for c in 0..3 {
        assert!(
            rt_over_black[c].abs_diff(rt_over_white[c]) <= 2,
            "Reduce Transparency must not leak underlying backdrop: black_side={rt_over_black:?} vs white_side={rt_over_white:?}"
        );
    }
}

#[test]
fn liquid_glass_showcase_scene_renders_on_metal_gpu() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    if !renderer.capabilities().backdrop {
        return;
    }

    let logical_w = 960.0_f32;
    let logical_h = 600.0_f32;
    let scale = 2.0_f32;
    let phys_size = [(logical_w * scale) as u32, (logical_h * scale) as u32];
    let surface = UiSurface::Offscreen {
        width: logical_w,
        height: logical_h,
        scale_factor: scale,
    };

    let material_id = register_liquid_glass_material_for_frame(
        &device,
        &mut renderer,
        SRGB_TARGET,
        14.0,
        1.0,
        32.0,
    );
    assert_ne!(material_id, fret_render::MaterialId(0));

    let font_data = ttf_noto_sans::REGULAR;
    let face = FontRef::from_index(font_data, 0).expect("Noto Sans font");
    let fonts = font_resolver(|_| Some(FontSource::new(font_data, 0, &[], false, None)));

    let mut list = DrawList::new();

    // 1. Vibrant layered wallpaper gradient.
    let wallpaper_stops = [
        GradientStop {
            color: Color::from_srgb8(18, 28, 78, 255),
            offset: 0.0,
        },
        GradientStop {
            color: Color::from_srgb8(42, 118, 232, 255),
            offset: 0.32,
        },
        GradientStop {
            color: Color::from_srgb8(232, 86, 146, 255),
            offset: 0.64,
        },
        GradientStop {
            color: Color::from_srgb8(255, 184, 78, 255),
            offset: 1.0,
        },
    ];
    push_gradient_quad(
        &mut list,
        Rect::new(0.0, 0.0, logical_w, logical_h),
        GradientView::Linear {
            angle: 132.0_f32.to_radians(),
            stops: &wallpaper_stops,
            color_space: GradientColorSpace::Oklab,
        },
    );

    // Soft glowing organic wallpaper orbs for rich refraction depth.
    let orb1_stops = [
        GradientStop {
            color: Color::from_srgb8(76, 240, 224, 210),
            offset: 0.0,
        },
        GradientStop {
            color: Color::from_srgb8(76, 240, 224, 0),
            offset: 1.0,
        },
    ];
    push_gradient_quad(
        &mut list,
        Rect::new(-60.0, -40.0, 460.0, 460.0),
        GradientView::Radial {
            center: [0.5, 0.5],
            radius: [0.5, 0.5],
            stops: &orb1_stops,
            color_space: GradientColorSpace::Srgb,
        },
    );

    let orb2_stops = [
        GradientStop {
            color: Color::from_srgb8(255, 220, 108, 220),
            offset: 0.0,
        },
        GradientStop {
            color: Color::from_srgb8(255, 120, 180, 0),
            offset: 1.0,
        },
    ];
    push_gradient_quad(
        &mut list,
        Rect::new(480.0, -80.0, 520.0, 520.0),
        GradientView::Radial {
            center: [0.5, 0.5],
            radius: [0.5, 0.5],
            stops: &orb2_stops,
            color_space: GradientColorSpace::Srgb,
        },
    );

    // 2. Crisp diagonal color bands across the upper half so curved edges bend lines visibly.
    let band_colors = [
        Color::from_srgb8(255, 68, 92, 235),
        Color::from_srgb8(255, 206, 54, 235),
        Color::from_srgb8(48, 218, 152, 235),
        Color::from_srgb8(54, 152, 255, 235),
        Color::from_srgb8(184, 88, 255, 235),
        Color::from_srgb8(255, 255, 255, 240),
    ];
    list.push_transform(glam::Mat4::from_rotation_z(-0.34).to_cols_array_2d());
    for i in 0..16 {
        let x = -140.0 + i as f32 * 76.0;
        push_rounded_quad(
            &mut list,
            Rect::new(x, -120.0, 26.0, 520.0),
            band_colors[i % band_colors.len()],
            8.0,
            0.90,
        );
    }
    list.push(DrawCmd::PopTransform);

    // 3. Colorful rounded app icon tiles behind Specimen 1 & Specimen 2.
    let app_tiles = [
        (76.0, 74.0, Color::from_srgb8(48, 209, 88, 255), "M"),
        (174.0, 74.0, Color::from_srgb8(10, 132, 255, 255), "S"),
        (272.0, 74.0, Color::from_srgb8(255, 159, 10, 255), "N"),
        (370.0, 74.0, Color::from_srgb8(255, 55, 95, 255), "P"),
        (526.0, 74.0, Color::from_srgb8(191, 90, 242, 255), "A"),
        (624.0, 74.0, Color::from_srgb8(90, 200, 250, 255), "W"),
        (722.0, 74.0, Color::from_srgb8(255, 214, 10, 255), "C"),
        (820.0, 74.0, Color::from_srgb8(255, 69, 58, 255), "T"),
    ];
    for (tx, ty, color, glyph_ch) in app_tiles {
        push_rounded_quad(&mut list, Rect::new(tx, ty, 78.0, 78.0), color, 19.0, 1.0);
        push_text(
            &mut list,
            &face,
            glyph_ch,
            34.0,
            scale,
            [tx + 24.0, ty + 52.0],
            Color::WHITE,
        );
    }
    push_text(
        &mut list,
        &face,
        "LIQUID OPTICS 26   REFRACTION & DEPTH",
        20.0,
        scale,
        [56.0, 214.0],
        Color::WHITE,
    );
    push_text(
        &mut list,
        &face,
        "FROSTED VIBRANCY   CONTROL CENTER",
        20.0,
        scale,
        [514.0, 214.0],
        Color::from_srgb8(16, 20, 32, 255),
    );

    // 4. High-contrast optical stripe chart + crisp text behind Specimen 3 (Crystal Optical Lens).
    push_rounded_quad(
        &mut list,
        Rect::new(36.0, 286.0, 438.0, 276.0),
        Color::from_srgb8(250, 251, 254, 255),
        18.0,
        1.0,
    );
    for i in 0..14 {
        let sx = 50.0 + i as f32 * 30.0;
        let col = if i % 2 == 0 {
            Color::from_srgb8(14, 16, 24, 255)
        } else {
            band_colors[(i / 2) % band_colors.len()]
        };
        push_rounded_quad(&mut list, Rect::new(sx, 298.0, 14.0, 252.0), col, 3.0, 1.0);
    }
    push_rounded_quad(
        &mut list,
        Rect::new(48.0, 392.0, 414.0, 52.0),
        Color::from_srgb8(18, 22, 34, 245),
        10.0,
        1.0,
    );
    push_text(
        &mut list,
        &face,
        "SNELL IOR 1.56  DISPERSION",
        23.0,
        scale,
        [78.0, 427.0],
        Color::WHITE,
    );

    // 5. Split high-contrast white & obsidian backdrop behind Specimen 4.
    push_rounded_quad(
        &mut list,
        Rect::new(494.0, 286.0, 214.0, 276.0),
        Color::from_srgb8(248, 250, 255, 255),
        18.0,
        1.0,
    );
    push_rounded_quad(
        &mut list,
        Rect::new(714.0, 286.0, 214.0, 276.0),
        Color::from_srgb8(12, 14, 22, 255),
        18.0,
        1.0,
    );
    push_rounded_quad(
        &mut list,
        Rect::new(506.0, 326.0, 410.0, 18.0),
        Color::from_srgb8(0, 178, 255, 255),
        6.0,
        1.0,
    );
    push_rounded_quad(
        &mut list,
        Rect::new(506.0, 366.0, 410.0, 18.0),
        Color::from_srgb8(255, 86, 134, 255),
        6.0,
        1.0,
    );
    push_text(
        &mut list,
        &face,
        "LIGHT",
        24.0,
        scale,
        [556.0, 554.0],
        Color::from_srgb8(16, 18, 26, 255),
    );
    push_text(
        &mut list,
        &face,
        "DARK",
        24.0,
        scale,
        [784.0, 554.0],
        Color::from_srgb8(242, 245, 255, 255),
    );

    // === 4 Floating Liquid Glass Specimens ===

    // Specimen 1: Clear Apple Glass dock pill.
    let s1_rect = Rect::new(56.0, 108.0, 398.0, 128.0);
    let s1_params = LiquidGlassParams::clear_apple();
    push_floating_shadow(&mut list, s1_rect, s1_params.corner_radius, 95);
    let s1_payload = s1_params.to_payload_bytes();
    list.push_material(s1_rect, material_id, &s1_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Clear Apple Glass",
        21.0,
        scale,
        [88.0, 150.0],
        Color::WHITE,
    );
    push_text(
        &mut list,
        &face,
        "Dock Pill  •  frost 0.06  •  IOR 1.52",
        13.5,
        scale,
        [88.0, 174.0],
        Color::from_srgb8(245, 248, 255, 235),
    );

    // Specimen 2: Frosted Control Center card.
    let s2_rect = Rect::new(512.0, 96.0, 396.0, 148.0);
    let s2_params = LiquidGlassParams::frosted_panel();
    push_floating_shadow(&mut list, s2_rect, s2_params.corner_radius, 90);
    let s2_payload = s2_params.to_payload_bytes();
    list.push_material(s2_rect, material_id, &s2_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Frosted Control Center",
        21.0,
        scale,
        [544.0, 142.0],
        Color::from_srgb8(18, 22, 34, 245),
    );
    push_text(
        &mut list,
        &face,
        "Desktop Panel  •  frost 0.42  •  vibrancy 1.42",
        13.5,
        scale,
        [544.0, 166.0],
        Color::from_srgb8(32, 38, 52, 225),
    );

    // Specimen 3: Crystal Optical Lens over sharp high-contrast stripes & text.
    let s3_rect = Rect::new(66.0, 316.0, 378.0, 218.0);
    let s3_params = LiquidGlassParams::crystal_lens();
    push_floating_shadow(&mut list, s3_rect, s3_params.corner_radius, 110);
    let s3_payload = s3_params.to_payload_bytes();
    list.push_material(s3_rect, material_id, &s3_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Crystal Optical Lens",
        21.0,
        scale,
        [106.0, 358.0],
        Color::from_srgb8(16, 20, 32, 245),
    );
    push_text(
        &mut list,
        &face,
        "bezel 30dp  •  refract 2.00  •  dispersion 0.26",
        13.0,
        scale,
        [106.0, 380.0],
        Color::from_srgb8(24, 28, 42, 230),
    );

    // Specimen 4a: Dark Obsidian Glass pill spanning white & black backdrop.
    let s4a_rect = Rect::new(512.0, 306.0, 396.0, 110.0);
    let s4a_params = LiquidGlassParams::dark_glass();
    push_floating_shadow(&mut list, s4a_rect, s4a_params.corner_radius, 115);
    let s4a_payload = s4a_params.to_payload_bytes();
    list.push_material(s4a_rect, material_id, &s4a_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Dark Obsidian Glass",
        20.0,
        scale,
        [542.0, 348.0],
        Color::from_srgb8(246, 248, 255, 250),
    );
    push_text(
        &mut list,
        &face,
        "Adaptive rim across bright & obsidian backgrounds",
        13.0,
        scale,
        [542.0, 372.0],
        Color::from_srgb8(216, 224, 240, 235),
    );

    // Specimen 4b: Accessibility Strip — Reduce Transparency & Increase Contrast.
    let s4b_rect = Rect::new(512.0, 434.0, 190.0, 96.0);
    let s4b_params = LiquidGlassParams::frosted_panel()
        .with_corner_radius(28.0)
        .with_reduced_transparency(true);
    push_floating_shadow(&mut list, s4b_rect, s4b_params.corner_radius, 80);
    let s4b_payload = s4b_params.to_payload_bytes();
    list.push_material(s4b_rect, material_id, &s4b_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Reduce",
        16.0,
        scale,
        [536.0, 474.0],
        Color::from_srgb8(20, 24, 34, 245),
    );
    push_text(
        &mut list,
        &face,
        "Transparency",
        16.0,
        scale,
        [536.0, 496.0],
        Color::from_srgb8(20, 24, 34, 245),
    );

    let s4c_rect = Rect::new(718.0, 434.0, 190.0, 96.0);
    let s4c_params = LiquidGlassParams::clear_apple()
        .with_corner_radius(28.0)
        .with_increased_contrast(true);
    push_floating_shadow(&mut list, s4c_rect, s4c_params.corner_radius, 85);
    let s4c_payload = s4c_params.to_payload_bytes();
    list.push_material(s4c_rect, material_id, &s4c_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Increase",
        16.0,
        scale,
        [742.0, 474.0],
        Color::WHITE,
    );
    push_text(
        &mut list,
        &face,
        "Contrast",
        16.0,
        scale,
        [742.0, 496.0],
        Color::WHITE,
    );

    let mut state = renderer.create_pass_state();
    let stats = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            SRGB_TARGET,
            surface,
            PrepareConfig::new().with_fonts(&fonts),
        )
        .unwrap();
    assert_eq!(stats.custom_materials, 6);
    assert_eq!(state.backdrop_count(), 6);

    let pixels = render_scene(
        &device,
        &queue,
        &renderer,
        &mut state,
        phys_size,
        SRGB_TARGET,
        wgpu::Color::BLACK,
    );
    assert_eq!(pixels.len(), (phys_size[0] * phys_size[1]) as usize);
    assert_eq!(pixel(&pixels, phys_size[0], 400, 340)[3], 255);
    assert_eq!(pixel(&pixels, phys_size[0], 1400, 340)[3], 255);
    assert_eq!(pixel(&pixels, phys_size[0], 400, 840)[3], 255);
    assert_eq!(pixel(&pixels, phys_size[0], 1400, 720)[3], 255);

    if let Ok(path) = std::env::var("FRET_DUMP_LIQUID_GLASS_PNG") {
        let out_path = std::path::Path::new(&path);
        if out_path.extension().is_some() {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).expect("create liquid glass output dir");
            }
            let file = std::fs::File::create(out_path).expect("create GPU liquid glass PNG");
            write_rgba_png(file, phys_size, &pixels, true).expect("encode GPU liquid glass PNG");
        }
    }
}

#[test]
fn liquid_glass_morph_smin_fuses_adjacent_capsules_and_splits_when_separated() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    if !renderer.capabilities().backdrop {
        return;
    }

    let logical_w = 360.0_f32;
    let logical_h = 220.0_f32;
    let scale = 2.0_f32;
    let phys_size = [(logical_w * scale) as u32, (logical_h * scale) as u32];
    let surface = UiSurface::Offscreen {
        width: logical_w,
        height: logical_h,
        scale_factor: scale,
    };

    let (morph_id, morph_binding) = register_liquid_glass_morph_material_for_frame(
        &device,
        &mut renderer,
        SRGB_TARGET,
        14.0,
        1.0,
        32.0,
    )
    .expect("morph material must register on supported target");
    assert_ne!(morph_id, fret_render::MaterialId(0));
    assert!(renderer.has_material_for_target(LIQUID_GLASS_MORPH_MATERIAL, SRGB_TARGET));
    assert!(
        renderer
            .has_material_for_target(LIQUID_GLASS_MORPH_MATERIAL, SRGB_TARGET.backdrop_prefix())
    );

    let render_morph = |renderer: &mut WgpuUiRenderer,
                        group: &LiquidGlassMorphGroup,
                        params: LiquidGlassParams,
                        bg_fn: &dyn Fn(&mut DrawList)|
     -> Vec<[u8; 4]> {
        morph_binding.update(&queue, group);
        let mut list = DrawList::new();
        bg_fn(&mut list);
        let payload = params.to_payload_bytes();
        let bounds = group.bounding_rect().expect("non-empty morph group");
        list.push_material(bounds, morph_id, &payload, 1.0, 4);

        let mut state = renderer.create_pass_state();
        renderer
            .prepare(&mut state, &queue, &list, SRGB_TARGET, surface)
            .unwrap();
        render_scene(
            &device,
            &queue,
            renderer,
            &mut state,
            phys_size,
            SRGB_TARGET,
            wgpu::Color::BLACK,
        )
    };

    // 1. Adjacent capsules (gap = 12dp < smooth_k * 0.5 for smooth_k = 36dp) fuse into a continuous
    //    refractive glass bridge at their midpoint (x = 146, y = 100 -> phys 292, 200).
    let left_cap = LiquidGlassCapsule::new(Rect::new(40.0, 60.0, 100.0, 80.0), 34.0, 4.5);
    let right_near = LiquidGlassCapsule::new(Rect::new(152.0, 60.0, 100.0, 80.0), 34.0, 4.5);
    let fused_group = LiquidGlassMorphGroup::new(36.0)
        .with_capsule(left_cap)
        .with_capsule(right_near);

    let bridge_params = LiquidGlassParams::crystal_lens()
        .with_frost(0.10)
        .with_tint(Color::from_srgb8(80, 170, 255, 110))
        .with_caustic_shadow(true);

    let fused_pixels = render_morph(&mut renderer, &fused_group, bridge_params, &|list| {
        list.push_quad(
            Rect::new(0.0, 0.0, 150.0, logical_h),
            Color::BLACK,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        list.push_quad(
            Rect::new(150.0, 0.0, logical_w - 150.0, logical_h),
            Color::WHITE,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
    });
    // Midpoint (x = 146, y = 100) sits over pure black, so any strong blue/white signal proves
    // the fused smin bridge is actively shading & refracting at the midpoint.
    let fused_mid = pixel(&fused_pixels, phys_size[0], 292, 200);
    assert!(
        fused_mid[2] >= 60,
        "adjacent capsules must fuse and shade/refract their midpoint bridge, got {fused_mid:?}"
    );

    // 2. Separating capsules beyond smooth_k (gap = 72dp, midpoint x = 176, y = 100 -> phys 352, 200)
    //    splits the bridge and leaves the midpoint pure un-refracted black background.
    let right_far = LiquidGlassCapsule::new(Rect::new(212.0, 60.0, 100.0, 80.0), 34.0, 4.5);
    let split_group = LiquidGlassMorphGroup::new(36.0)
        .with_capsule(left_cap)
        .with_capsule(right_far);
    let split_pixels = render_morph(&mut renderer, &split_group, bridge_params, &|list| {
        list.push_quad(
            Rect::new(0.0, 0.0, 180.0, logical_h),
            Color::BLACK,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        list.push_quad(
            Rect::new(180.0, 0.0, logical_w - 180.0, logical_h),
            Color::WHITE,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
    });
    let split_mid = pixel(&split_pixels, phys_size[0], 352, 200);
    assert!(
        split_mid[0] <= 4 && split_mid[1] <= 4 && split_mid[2] <= 4,
        "separated capsules must restore pure un-refracted background at midpoint, got {split_mid:?}"
    );

    // 3. Caustic shadow apron invariant: pixels 6dp below the capsule contour (inside 22dp apron)
    //    darken & tint when LIQUID_GLASS_FLAG_CAUSTIC_SHADOW is enabled and stay untouched when off.
    let white_bg = |list: &mut DrawList| {
        list.push_quad(
            Rect::new(0.0, 0.0, logical_w, logical_h),
            Color::WHITE,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
    };
    let shadow_on = render_morph(
        &mut renderer,
        &fused_group,
        LiquidGlassParams::clear_apple().with_caustic_shadow(true),
        &white_bg,
    );
    let shadow_off = render_morph(
        &mut renderer,
        &fused_group,
        LiquidGlassParams::clear_apple().with_caustic_shadow(false),
        &white_bg,
    );
    // Point (x = 90, y = 146) -> 6dp below left_cap's bottom edge (y = 140), phys (180, 292).
    let px_shadow_on = pixel(&shadow_on, phys_size[0], 180, 292);
    let px_shadow_off = pixel(&shadow_off, phys_size[0], 180, 292);
    assert!(
        px_shadow_off[0] >= 252 && px_shadow_off[1] >= 252 && px_shadow_off[2] >= 252,
        "disabled caustic shadow must leave apron pixels untouched white, got {px_shadow_off:?}"
    );
    assert!(
        px_shadow_on[0] + 12 < px_shadow_off[0],
        "enabled caustic shadow must darken pixels inside 22dp shadow apron: on={px_shadow_on:?} vs off={px_shadow_off:?}"
    );

    // Verify colored backdrop produces a chroma-tinted caustic shadow (red channel dominates blue).
    let coral_bg = |list: &mut DrawList| {
        list.push_quad(
            Rect::new(0.0, 0.0, logical_w, logical_h),
            Color::from_srgb8(255, 92, 64, 255),
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
    };
    let coral_shadow = render_morph(
        &mut renderer,
        &fused_group,
        LiquidGlassParams::clear_apple().with_caustic_shadow(true),
        &coral_bg,
    );
    let px_coral_shadow = pixel(&coral_shadow, phys_size[0], 180, 292);
    assert!(
        px_coral_shadow[0] < 250 && px_coral_shadow[0] > px_coral_shadow[2].saturating_add(120),
        "caustic shadow over vivid coral must darken while retaining warm red caustic chroma, got {px_coral_shadow:?}"
    );
}

#[test]
fn liquid_glass_morph_showcase_renders_on_metal_gpu() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    if !renderer.capabilities().backdrop {
        return;
    }

    let logical_w = 960.0_f32;
    let logical_h = 480.0_f32;
    let scale = 2.0_f32;
    let phys_size = [(logical_w * scale) as u32, (logical_h * scale) as u32];
    let surface = UiSurface::Offscreen {
        width: logical_w,
        height: logical_h,
        scale_factor: scale,
    };

    let (morph_id, morph_binding) = register_liquid_glass_morph_material_for_frame(
        &device,
        &mut renderer,
        SRGB_TARGET,
        14.0,
        1.0,
        32.0,
    )
    .expect("morph material must register on supported target");

    let font_data = ttf_noto_sans::REGULAR;
    let face = FontRef::from_index(font_data, 0).expect("Noto Sans font");
    let fonts = font_resolver(|_| Some(FontSource::new(font_data, 0, &[], false, None)));

    let mut list = DrawList::new();

    // 1. Vibrant layered wallpaper gradient + glowing organic orbs.
    let wallpaper_stops = [
        GradientStop {
            color: Color::from_srgb8(16, 26, 74, 255),
            offset: 0.0,
        },
        GradientStop {
            color: Color::from_srgb8(38, 122, 238, 255),
            offset: 0.34,
        },
        GradientStop {
            color: Color::from_srgb8(236, 84, 152, 255),
            offset: 0.68,
        },
        GradientStop {
            color: Color::from_srgb8(255, 190, 76, 255),
            offset: 1.0,
        },
    ];
    push_gradient_quad(
        &mut list,
        Rect::new(0.0, 0.0, logical_w, logical_h),
        GradientView::Linear {
            angle: 132.0_f32.to_radians(),
            stops: &wallpaper_stops,
            color_space: GradientColorSpace::Oklab,
        },
    );

    let orb1_stops = [
        GradientStop {
            color: Color::from_srgb8(72, 242, 224, 215),
            offset: 0.0,
        },
        GradientStop {
            color: Color::from_srgb8(72, 242, 224, 0),
            offset: 1.0,
        },
    ];
    push_gradient_quad(
        &mut list,
        Rect::new(-70.0, -50.0, 460.0, 460.0),
        GradientView::Radial {
            center: [0.5, 0.5],
            radius: [0.5, 0.5],
            stops: &orb1_stops,
            color_space: GradientColorSpace::Srgb,
        },
    );

    let orb2_stops = [
        GradientStop {
            color: Color::from_srgb8(255, 222, 108, 220),
            offset: 0.0,
        },
        GradientStop {
            color: Color::from_srgb8(255, 118, 176, 0),
            offset: 1.0,
        },
    ];
    push_gradient_quad(
        &mut list,
        Rect::new(500.0, 40.0, 500.0, 500.0),
        GradientView::Radial {
            center: [0.5, 0.5],
            radius: [0.5, 0.5],
            stops: &orb2_stops,
            color_space: GradientColorSpace::Srgb,
        },
    );

    // 2. Crisp angled color stripes so liquid bridge curvature bends lines vividly.
    let band_colors = [
        Color::from_srgb8(255, 68, 92, 235),
        Color::from_srgb8(255, 206, 54, 235),
        Color::from_srgb8(48, 218, 152, 235),
        Color::from_srgb8(54, 152, 255, 235),
        Color::from_srgb8(184, 88, 255, 235),
        Color::from_srgb8(255, 255, 255, 240),
    ];
    list.push_transform(glam::Mat4::from_rotation_z(-0.30).to_cols_array_2d());
    for i in 0..17 {
        let x = -130.0 + i as f32 * 72.0;
        push_rounded_quad(
            &mut list,
            Rect::new(x, -110.0, 24.0, 700.0),
            band_colors[i % band_colors.len()],
            8.0,
            0.90,
        );
    }
    list.push(DrawCmd::PopTransform);

    // 3. Light studio card in top-right with crisp colored stripes to highlight colored caustic shadows.
    push_rounded_quad(
        &mut list,
        Rect::new(514.0, 34.0, 412.0, 174.0),
        Color::from_srgb8(248, 250, 255, 248),
        22.0,
        1.0,
    );
    for i in 0..7 {
        push_rounded_quad(
            &mut list,
            Rect::new(536.0 + i as f32 * 56.0, 48.0, 26.0, 146.0),
            band_colors[i % band_colors.len()],
            8.0,
            0.92,
        );
    }

    // 4. Colorful app icon tiles peeking above and behind the bottom 3-pill Liquid Glass Dock
    //    (clean geometric icons without colliding white letters so foreground dock labels stay crisp).
    let dock_icons = [
        (114.0, 266.0, Color::from_srgb8(48, 209, 88, 255)),
        (216.0, 274.0, Color::from_srgb8(10, 132, 255, 255)),
        (320.0, 264.0, Color::from_srgb8(255, 159, 10, 255)),
        (424.0, 272.0, Color::from_srgb8(255, 55, 95, 255)),
        (528.0, 264.0, Color::from_srgb8(191, 90, 242, 255)),
        (632.0, 274.0, Color::from_srgb8(90, 200, 250, 255)),
        (736.0, 266.0, Color::from_srgb8(255, 214, 10, 255)),
    ];
    for (tx, ty, col) in dock_icons {
        push_rounded_quad(&mut list, Rect::new(tx, ty, 78.0, 78.0), col, 20.0, 1.0);
        push_rounded_quad(
            &mut list,
            Rect::new(tx + 22.0, ty + 22.0, 34.0, 34.0),
            Color::from_srgb8(255, 255, 255, 92),
            10.0,
            1.0,
        );
    }

    // === Multi-Body Liquid Glass Morph Groups ===
    // True circular capsule endcaps (exponent = 2.0) + generous smooth_k (46dp) over 16-18dp gaps
    // produce unmistakable Apple-grade concave hourglass molten glass bridges.
    let smooth_k = 46.0;

    // Cluster A (top-left): Dynamic Island pill + emerging circular satellite droplet (gap = 18dp).
    let island_main = LiquidGlassCapsule::new(Rect::new(56.0, 76.0, 286.0, 80.0), 40.0, 2.0);
    let island_drop = LiquidGlassCapsule::new(Rect::new(360.0, 80.0, 72.0, 72.0), 36.0, 2.0);

    // Cluster B (top-right): Crystal clear pill + circular droplet over crisp bright stripes (caustic shadow showcase).
    let crystal_main = LiquidGlassCapsule::new(Rect::new(548.0, 78.0, 236.0, 78.0), 39.0, 2.0);
    let crystal_drop = LiquidGlassCapsule::new(Rect::new(802.0, 81.0, 72.0, 72.0), 36.0, 2.0);

    // Cluster C (bottom): 3-pill morphing Liquid Glass Dock / Tab Bar (gaps = 16dp).
    let dock_left = LiquidGlassCapsule::new(Rect::new(92.0, 294.0, 230.0, 86.0), 43.0, 2.0);
    let dock_mid = LiquidGlassCapsule::new(Rect::new(338.0, 284.0, 284.0, 106.0), 53.0, 2.0);
    let dock_right = LiquidGlassCapsule::new(Rect::new(638.0, 294.0, 230.0, 86.0), 43.0, 2.0);

    // All 7 capsules fit inside one 8-capsule Group 2 uniform; vertical & horizontal separation
    // between clusters is >> smooth_k so each cluster morphs independently.
    let full_group = LiquidGlassMorphGroup::new(smooth_k)
        .with_capsule(island_main)
        .with_capsule(island_drop)
        .with_capsule(crystal_main)
        .with_capsule(crystal_drop)
        .with_capsule(dock_left)
        .with_capsule(dock_mid)
        .with_capsule(dock_right);
    morph_binding.update(&queue, &full_group);

    let island_bounds = LiquidGlassMorphGroup::new(smooth_k)
        .with_capsule(island_main)
        .with_capsule(island_drop)
        .bounding_rect()
        .unwrap();
    let crystal_bounds = LiquidGlassMorphGroup::new(smooth_k)
        .with_capsule(crystal_main)
        .with_capsule(crystal_drop)
        .bounding_rect()
        .unwrap();
    let dock_bounds = LiquidGlassMorphGroup::new(smooth_k)
        .with_capsule(dock_left)
        .with_capsule(dock_mid)
        .with_capsule(dock_right)
        .bounding_rect()
        .unwrap();

    // Cluster A: Dark Obsidian Dynamic Island + Satellite Droplet.
    let island_payload = LiquidGlassParams::dark_glass()
        .with_bezel(22.0, 12.0)
        .with_refract_strength(1.15)
        .with_dispersion(0.20)
        .with_frost(0.30)
        .with_specular(1.05)
        .to_payload_bytes();
    list.push_material(island_bounds, morph_id, &island_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Dynamic Island",
        20.0,
        scale,
        [94.0, 112.0],
        Color::from_srgb8(248, 250, 255, 252),
    );
    push_text(
        &mut list,
        &face,
        "smin bridge  •  satellite droplet",
        12.5,
        scale,
        [94.0, 135.0],
        Color::from_srgb8(206, 218, 240, 235),
    );
    push_text(
        &mut list,
        &face,
        "12",
        21.0,
        scale,
        [384.0, 124.0],
        Color::from_srgb8(248, 250, 255, 252),
    );

    // Cluster B: Crystal Clear Morph + Colored Caustic Contact Shadow.
    let crystal_payload = LiquidGlassParams::crystal_lens()
        .with_bezel(24.0, 13.0)
        .with_frost(0.14)
        .with_dispersion(0.26)
        .with_specular(1.0)
        .to_payload_bytes();
    list.push_material(crystal_bounds, morph_id, &crystal_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Caustic Shadow",
        19.0,
        scale,
        [584.0, 114.0],
        Color::from_srgb8(18, 22, 34, 245),
    );
    push_text(
        &mut list,
        &face,
        "22dp apron  •  RGB prism",
        12.5,
        scale,
        [584.0, 136.0],
        Color::from_srgb8(30, 36, 50, 230),
    );

    // Cluster C: 3-Pill Morphing Liquid Glass Dock / Tab Bar.
    let dock_payload = LiquidGlassParams::clear_apple()
        .with_bezel(22.0, 12.5)
        .with_refract_strength(1.25)
        .with_dispersion(0.22)
        .with_frost(0.20)
        .with_specular(0.98)
        .to_payload_bytes();
    list.push_material(dock_bounds, morph_id, &dock_payload, 1.0, 4);
    push_text(
        &mut list,
        &face,
        "Library",
        19.5,
        scale,
        [174.0, 344.0],
        Color::WHITE,
    );
    push_text(
        &mut list,
        &face,
        "Liquid Glass Dock",
        21.0,
        scale,
        [394.0, 336.0],
        Color::WHITE,
    );
    push_text(
        &mut list,
        &face,
        "3-pill smin morph  •  analytic SDF",
        12.5,
        scale,
        [384.0, 358.0],
        Color::from_srgb8(244, 248, 255, 240),
    );
    push_text(
        &mut list,
        &face,
        "Search",
        19.5,
        scale,
        [720.0, 344.0],
        Color::WHITE,
    );

    let mut state = renderer.create_pass_state();
    let stats = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            SRGB_TARGET,
            surface,
            PrepareConfig::new().with_fonts(&fonts),
        )
        .unwrap();
    assert_eq!(stats.custom_materials, 3);
    assert_eq!(state.backdrop_count(), 3);

    let pixels = render_scene(
        &device,
        &queue,
        &renderer,
        &mut state,
        phys_size,
        SRGB_TARGET,
        wgpu::Color::BLACK,
    );
    assert_eq!(pixels.len(), (phys_size[0] * phys_size[1]) as usize);
    // Verify opaque rendered coverage across all 3 clusters including their molten bridges.
    assert_eq!(pixel(&pixels, phys_size[0], 702, 232)[3], 255); // Island-droplet bridge
    assert_eq!(pixel(&pixels, phys_size[0], 1586, 234)[3], 255); // Crystal-droplet bridge
    assert_eq!(pixel(&pixels, phys_size[0], 660, 674)[3], 255); // Dock left-mid bridge
    assert_eq!(pixel(&pixels, phys_size[0], 1260, 674)[3], 255); // Dock mid-right bridge

    if let Some(raw) = std::env::var_os("FRET_DUMP_LIQUID_GLASS_MORPH_PNG") {
        let out_path = std::path::PathBuf::from(raw);
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).expect("create liquid glass morph output dir");
        }
        let file = std::fs::File::create(&out_path).expect("create GPU morph PNG");
        write_rgba_png(file, phys_size, &pixels, true).expect("encode GPU morph PNG");
    }
}

#[test]
fn declarative_fret_liquid_glass_material_renders_refracting_pixels() {
    use fret_core::{
        UiTree,
        layout::{LayoutPass, ViewportMetrics},
        paint::{PaintCache, extract_draw_list},
        text::TextLayoutCache,
    };
    use fret_data::{
        DataStore,
        patch::MountOptions,
        runtime::BundleMaterialBinding,
        schema::{UniformDescriptor, UniformSemantic, UniformType},
    };
    use fret_render::liquid_glass::LIQUID_GLASS_HOST_PATH;
    use fret_wgpu::liquid_glass::register_default_liquid_glass_material;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    if !renderer.capabilities().backdrop {
        return;
    }

    let logical_w = 320.0_f32;
    let logical_h = 200.0_f32;
    let scale = 2.0_f32;
    let phys_size = [(logical_w * scale) as u32, (logical_h * scale) as u32];
    let surface = UiSurface::Offscreen {
        width: logical_w,
        height: logical_h,
        scale_factor: scale,
    };

    let material_id = register_default_liquid_glass_material(&device, &mut renderer, SRGB_TARGET);
    assert_ne!(material_id, fret_render::MaterialId(0));

    let render_fret_source = |renderer: &mut WgpuUiRenderer,
                              source: &str,
                              uniforms: &[UniformDescriptor]|
     -> (DrawList, Vec<[u8; 4]>) {
        let program = fret_data::parse_blueprint(source)
            .expect("valid @fret(1) liquid glass module")
            .compile(&[])
            .expect("compile liquid glass module");
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let path = store.path(LIQUID_GLASS_HOST_PATH);
        assert!(store.set(path, 0.into()));
        let binding = BundleMaterialBinding::new(LIQUID_GLASS_MATERIAL, path, uniforms)
            .expect("valid material binding");
        let generation = store
            .material_registry_mut()
            .register(material_id, binding.layout().clone())
            .expect("register material");
        assert!(
            store
                .set_registered_material(path, material_id, generation)
                .expect("publish registered material")
        );
        let mount = program
            .mount_with_admission(
                &mut tree,
                &mut store,
                "Demo",
                MountOptions::default().with_materials(vec![binding]),
            )
            .expect("mount declarative liquid glass module");

        tree.layout(LayoutPass::new(ViewportMetrics::new([
            logical_w, logical_h,
        ])));
        let mut text = TextLayoutCache::new();
        let mut paint = PaintCache::new();
        let mut list = DrawList::new();
        extract_draw_list(&tree, mount.root(), &mut text, &mut paint, scale, &mut list);

        let mut state = renderer.create_pass_state();
        let stats = renderer
            .prepare(&mut state, &queue, &list, SRGB_TARGET, surface)
            .unwrap();
        assert_eq!(stats.custom_materials, 1);
        assert_eq!(state.backdrop_count(), 1);
        let pixels = render_scene(
            &device,
            &queue,
            renderer,
            &mut state,
            phys_size,
            SRGB_TARGET,
            wgpu::Color::BLACK,
        );
        (list, pixels)
    };

    // 1. Parameterless `@material("@fret/liquid-glass")` -> 0-byte payload, `clear_apple()` defaults.
    // Place the black/white edge at x = 54dp (14dp inside the 24dp clear_apple() curved left bezel).
    let parameterless_src = r#"@fret(1)
export component Demo() {
    stack(w: 320dp, h: 200dp) {
        row(w: 320dp, h: 200dp) {
            frame(w: 54dp, h: 200dp, bg: #000000)
            frame(w: 266dp, h: 200dp, bg: #ffffff)
        }
        frame(
            anchor: .top_start,
            margin_start: 40dp,
            margin_top: 30dp,
            w: 240dp,
            h: 140dp,
        ) @material("@fret/liquid-glass")
    }
}
"#;
    let (list0, pixels0) = render_fret_source(&mut renderer, parameterless_src, &[]);
    let (bounds0, payload0) = list0
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            DrawCmd::CustomMaterial {
                bounds,
                material,
                payload,
                ..
            } if *material == material_id => {
                Some((*bounds, list0.material_payload(*payload).unwrap_or(&[])))
            }
            _ => None,
        })
        .expect("parameterless @material(\"@fret/liquid-glass\") must emit CustomMaterial");
    assert_eq!(bounds0, Rect::new(40.0, 30.0, 240.0, 140.0));
    assert!(
        payload0.is_empty(),
        "parameterless @material must emit 0-byte payload"
    );

    let mut refracted_bright = false;
    let mut max_rb_split: u8 = 0;
    for phys_x in 82..106 {
        let p = pixel(&pixels0, phys_size[0], phys_x, 200);
        if p[0] > 64 || p[1] > 64 || p[2] > 64 {
            refracted_bright = true;
        }
        max_rb_split = max_rb_split.max(p[0].abs_diff(p[2]));
    }
    assert!(
        refracted_bright,
        "parameterless declarative @material(\"@fret/liquid-glass\") must refract white backdrop into black left rim"
    );
    assert!(
        max_rb_split >= 12,
        "parameterless clear_apple() default must exhibit measurable chromatic dispersion, got max |R-B|={max_rb_split}"
    );

    // 2. Compact 32-byte parameterized `@material("@fret/liquid-glass", params: { ... })`.
    let compact_src = r#"@fret(1)
export component Demo() {
    stack(w: 320dp, h: 200dp) {
        row(w: 320dp, h: 200dp) {
            frame(w: 54dp, h: 200dp, bg: #000000)
            frame(w: 266dp, h: 200dp, bg: #ffffff)
        }
        frame(
            anchor: .top_start,
            margin_start: 40dp,
            margin_top: 30dp,
            w: 240dp,
            h: 140dp,
        ) @material("@fret/liquid-glass", params: {
            bezel_width: 28.0,
            ior: 1.56,
            dispersion: 0.45,
            frost: 0.05,
            tint: #1060ff99,
        })
    }
}
"#;
    let compact_uniforms = [
        UniformDescriptor::new("bezel_width".into(), UniformType::Float, 0).with_required(true),
        UniformDescriptor::new("ior".into(), UniformType::Float, 4).with_required(true),
        UniformDescriptor::new("dispersion".into(), UniformType::Float, 8).with_required(true),
        UniformDescriptor::new("frost".into(), UniformType::Float, 12).with_required(true),
        UniformDescriptor::new("tint".into(), UniformType::Vec4, 16)
            .with_semantic(Some(UniformSemantic::LinearRgba))
            .with_required(true),
    ];
    let (list32, pixels32) = render_fret_source(&mut renderer, compact_src, &compact_uniforms);
    let payload32 = list32
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            DrawCmd::CustomMaterial {
                material, payload, ..
            } if *material == material_id => list32.material_payload(*payload),
            _ => None,
        })
        .expect("compact parameterized @material must emit CustomMaterial");
    assert_eq!(payload32.len(), 32);

    // Center of glass over white backdrop (x = 180 -> phys 360, y = 100 -> phys 200) must carry
    // the blue tint from `params.tint`, strongly shifting B > R compared to clear_apple() default.
    let center_clear = pixel(&pixels0, phys_size[0], 360, 200);
    let center_tinted = pixel(&pixels32, phys_size[0], 360, 200);
    assert!(
        center_tinted[2] > center_tinted[0].saturating_add(40),
        "compact blue tint must shift glass center toward blue: tinted={center_tinted:?}, clear={center_clear:?}"
    );
}
