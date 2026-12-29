use std::sync::Arc;

use fret_core::{
    NodeKind, NodeStyle, UiTree,
    layout::{EdgeInsets, LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::{
        Blob, InlayDecoration, LineDecoration, LineHeight, MarkDecoration, TextDecorationStyle,
        TextLayoutCache, TextStyle,
    },
};
use fret_render::{
    BorderWidths, Color, DamageRegion, DrawList, Gradient, GradientColorSpace, GradientStop,
    QuadDecoration, QuadPaint, QuadPattern, Rect, UiSurface, font_resolver,
};
use fret_wgpu::{PassTargetKey, RenderError, UiRenderPass, WgpuUiRenderer};

use super::gpu_harness::{
    OffscreenTarget, capture_artifact, headless_gpu, read_pixels, record_offscreen,
};

fn render_wgpu_rgba8_with_resolver(
    width: u32,
    height: u32,
    scale_factor: f32,
    list: &DrawList,
    resolver: &impl fret_render::FontResolver,
) -> Vec<[u8; 4]> {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let key = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
    let surface = UiSurface::Offscreen {
        width: width as f32 / scale_factor,
        height: height as f32 / scale_factor,
        scale_factor,
    };
    renderer
        .prepare_with_resolver(&mut state, &queue, list, key, surface, resolver)
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_offscreen(
        &device,
        &mut encoder,
        OffscreenTarget::new([width, height], key),
        |pass| renderer.render_screen(&state, &mut UiRenderPass::new(pass, [width, height])),
    )
    .unwrap();
    let raw = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    raw.as_chunks::<4>().0.to_vec()
}

fn render_wgpu_rgba8(width: u32, height: u32, scale_factor: f32, list: &DrawList) -> Vec<[u8; 4]> {
    let empty_fonts = font_resolver(|_| None);
    render_wgpu_rgba8_with_resolver(width, height, scale_factor, list, &empty_fonts)
}

fn render_cpu_premultiplied(
    width: u32,
    height: u32,
    scale_factor: f32,
    list: &DrawList,
    resolver: &dyn fret_render::FontResolver,
) -> Vec<[u8; 4]> {
    let mut renderer = fret_cpu::CpuUiRenderer::new();
    let mut pixels = vec![[0u8; 4]; (width * height) as usize];
    renderer
        .render(
            list,
            fret_cpu::CpuTarget {
                pixels: pixels.as_flattened_mut(),
                width,
                height,
                stride: width as usize * 4,
                format: Default::default(),
                scale_factor,
            },
            DamageRegion::FULL,
            resolver,
        )
        .unwrap();
    pixels
        .into_iter()
        .map(fret_render::test_support::premultiplied_srgb)
        .collect()
}

#[test]
fn plan85_inline_oklch_gradients_match_cpu_and_preserve_vivid_midtones() {
    const W: u32 = 256;
    const H: u32 = 160;
    let blue = Color::from_hex("#2563EB").unwrap();
    let yellow = Color::from_hex("#FACC15").unwrap();
    let red = Color::from_hex("#EF4444").unwrap();
    let cyan = Color::from_hex("#06B6D4").unwrap();

    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, W as f32, H as f32),
        Color::from_srgb8(18, 20, 26, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );

    let spaces = [
        GradientColorSpace::Linear,
        GradientColorSpace::Srgb,
        GradientColorSpace::Oklab,
        GradientColorSpace::Oklch,
    ];
    for (row, color_space) in spaces.into_iter().enumerate() {
        let y = 12.0 + row as f32 * 36.0;
        let d_left = list.push_decoration(&QuadDecoration::default().with(|d| {
            d.gradient = Some(Gradient::Linear {
                angle: 0.0,
                color_space,
                stops: [
                    GradientStop {
                        offset: 0.0,
                        color: blue,
                    },
                    GradientStop {
                        offset: 1.0,
                        color: yellow,
                    },
                ]
                .into_iter()
                .collect(),
            });
        }));
        list.push_quad(
            Rect::new(12.0, y, 108.0, 26.0),
            Color::TRANSPARENT,
            BorderWidths::default(),
            1.0,
            QuadPaint::default().with(|p| p.decoration = Some(d_left)),
        );

        let d_right = list.push_decoration(&QuadDecoration::default().with(|d| {
            d.gradient = Some(Gradient::Linear {
                angle: 0.0,
                color_space,
                stops: [
                    GradientStop {
                        offset: 0.0,
                        color: red,
                    },
                    GradientStop {
                        offset: 1.0,
                        color: cyan,
                    },
                ]
                .into_iter()
                .collect(),
            });
        }));
        list.push_quad(
            Rect::new(136.0, y, 108.0, 26.0),
            Color::TRANSPARENT,
            BorderWidths::default(),
            1.0,
            QuadPaint::default().with(|p| p.decoration = Some(d_right)),
        );
    }

    let empty_fonts = font_resolver(|_| None);
    let gpu = render_wgpu_rgba8(W, H, 1.0, &list);
    let cpu = render_cpu_premultiplied(W, H, 1.0, &list, &empty_fonts);
    capture_artifact("p85-oklch-gradients-gpu.png", [W, H], &gpu);
    capture_artifact("p85-oklch-gradients-cpu.png", [W, H], &cpu);

    let mut max_delta = 0u8;
    for (idx, (&g, &c)) in gpu.iter().zip(&cpu).enumerate() {
        for ch in 0..4 {
            let diff = g[ch].abs_diff(c[ch]);
            max_delta = max_delta.max(diff);
            assert!(
                diff <= 2,
                "OKLCH inline gradient GPU/CPU mismatch at ({}, {}) ch={ch}: gpu={g:?} vs cpu={c:?}",
                idx % W as usize,
                idx / W as usize
            );
        }
    }
    assert!(max_delta <= 2);

    // Midpoint of Blue -> Yellow (x = 66): OKLCH must keep vivid green/teal chroma rather than muddy gray.
    let at = |pixels: &[[u8; 4]], x: u32, y: u32| pixels[(y * W + x) as usize];
    let linear_mid = at(&gpu, 66, 25);
    let oklab_mid = at(&gpu, 66, 97);
    let oklch_mid = at(&gpu, 66, 133);
    let chroma = |px: [u8; 4]| {
        let max_c = px[0].max(px[1]).max(px[2]);
        let min_c = px[0].min(px[1]).min(px[2]);
        max_c - min_c
    };
    assert!(
        chroma(oklch_mid) > chroma(oklab_mid) + 30 && chroma(oklch_mid) > chroma(linear_mid) + 30,
        "expected vivid OKLCH midpoint chroma > OKLab/Linear: oklch={oklch_mid:?}, oklab={oklab_mid:?}, linear={linear_mid:?}"
    );
}

#[test]
fn plan85_procedural_underlines_match_cpu_at_fractional_dpi_and_reject_scroll_fast_path() {
    let red = Color::from_hex("#EF4444").unwrap();
    let amber = Color::from_hex("#F59E0B").unwrap();
    let cyan = Color::from_hex("#06B6D4").unwrap();
    let green = Color::from_hex("#22C55E").unwrap();
    let empty_fonts = font_resolver(|_| None);

    for (scale, tag) in [(1.0_f32, "1x"), (1.25, "125x"), (1.5, "15x"), (2.0, "2x")] {
        let log_w = 180.0_f32;
        let log_h = 84.0_f32;
        let w = (log_w * scale).round() as u32;
        let h = (log_h * scale).round() as u32;

        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, log_w, log_h),
            Color::from_srgb8(24, 26, 34, 255),
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        list.push_underline_quad(
            Rect::new(14.0, 14.0, 152.0, 5.0),
            red,
            1.0,
            QuadPattern::WavyUnderline {
                wavelength: 6.5,
                thickness: 1.3,
            },
        );
        list.push_underline_quad(
            Rect::new(14.0, 32.0, 152.0, 3.0),
            amber,
            1.0,
            QuadPattern::DottedUnderline {
                period: 4.5,
                thickness: 1.8,
            },
        );
        list.push_underline_quad(
            Rect::new(14.0, 50.0, 152.0, 3.0),
            cyan,
            1.0,
            QuadPattern::DashedUnderline {
                period: 7.0,
                thickness: 1.5,
            },
        );
        list.push_underline_quad(
            Rect::new(14.0, 66.0, 152.0, 1.5),
            green,
            1.0,
            QuadPattern::Solid,
        );

        let gpu = render_wgpu_rgba8(w, h, scale, &list);
        let cpu = render_cpu_premultiplied(w, h, scale, &list, &empty_fonts);
        capture_artifact(&format!("p85-underlines-{tag}-gpu.png"), [w, h], &gpu);
        capture_artifact(&format!("p85-underlines-{tag}-cpu.png"), [w, h], &cpu);

        let mut wavy_aa_pixels = 0usize;
        let mut wavy_solid_pixels = 0usize;
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) as usize;
                let g = gpu[idx];
                let c = cpu[idx];
                for ch in 0..4 {
                    assert!(
                        g[ch].abs_diff(c[ch]) <= 2,
                        "underline mismatch at scale={scale} ({x},{y}) ch={ch}: gpu={g:?} vs cpu={c:?}"
                    );
                }
                let ly = y as f32 / scale;
                if (12.0..=21.0).contains(&ly) {
                    if g[0] > 190 && g[1] < 100 {
                        wavy_solid_pixels += 1;
                    } else if g[0] > 40 && g[0] <= 190 {
                        wavy_aa_pixels += 1;
                    }
                }
            }
        }
        assert!(
            wavy_solid_pixels > 20 && wavy_aa_pixels > 20,
            "expected crisp AA wavy underline at scale={scale}, got solid={wavy_solid_pixels}, aa={wavy_aa_pixels}"
        );
    }

    // Verify scroll-quad fast path explicitly rejects patterned quads so `effects[0]` never collides.
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut belt = wgpu::util::StagingBelt::new(device.clone(), 4096);
    let mut list = DrawList::new();
    list.push_transform(fret_render::Affine2d::IDENTITY.matrix());
    list.push_underline_quad(
        Rect::new(4.0, 4.0, 64.0, 5.0),
        red,
        1.0,
        QuadPattern::WavyUnderline {
            wavelength: 6.0,
            thickness: 1.2,
        },
    );
    list.push(fret_render::DrawCmd::PopTransform);
    let mut encoder = device.create_command_encoder(&Default::default());
    let err = renderer
        .prepare_staged(
            &mut state,
            &list,
            PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb),
            UiSurface::Offscreen {
                width: 128.0,
                height: 64.0,
                scale_factor: 1.0,
            },
            fret_wgpu::renderer::InstanceUpload {
                queue: &queue,
                encoder: &mut encoder,
                belt: &mut belt,
            },
            fret_wgpu::PrepareConfig::new().with_scroll_offsets(&[(0, [0.0, 0.0])]),
        )
        .unwrap_err();
    assert!(matches!(err, RenderError::UnsupportedDrawCommand));
}

#[test]
fn plan85_editor_decorated_text_renders_lines_marks_squiggles_and_inlays() {
    const W: u32 = 460;
    const H: u32 = 108;
    let source = "let color = map_to_gamut(oklch, Gamut::DisplayP3);\nlet bad_token = unknown_ident + 42;\nlet warn_val = legacy_value;";

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(W as f32);
            s.height = Length::Px(H as f32);
            s.background = Color::from_srgb8(20, 22, 30, 255);
            s.padding = EdgeInsets::all(Length::Px(10.0));
        }),
    );

    let text_node = tree.spawn(
        NodeKind::Text(source.into()),
        NodeStyle::default().with(|s| {
            s.width = Length::Px((W - 20) as f32);
            s.height = Length::Px((H - 20) as f32);
            s.padding = EdgeInsets {
                left: Some(Length::Px(10.0)),
                right: Some(Length::Px(10.0)),
                ..EdgeInsets::default()
            };
            s.text_color = Color::from_srgb8(226, 232, 240, 255);
        }),
    );
    tree.node_mut(text_node)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|ts| {
            ts.font_size = Length::Px(14.0);
            ts.line_height = LineHeight::Absolute(26.0);
        })))
        .unwrap();
    tree.append_child(root, text_node).unwrap();

    let mut text_cache = TextLayoutCache::new();
    text_cache.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([W as f32, H as f32])).with_text(&mut text_cache, 1.0),
    );
    let shapes_before = text_cache.shape_count();

    let line0_end = source.find('\n').unwrap();
    let line1_start = line0_end + 1;
    let changed = tree.update_text_decorations(text_node, |overlay| {
        overlay.push_line(LineDecoration::new(line1_start).with(|l| {
            l.background = Some(Color::from_srgb8(239, 68, 68, 28));
            l.gutter_accent = Some(Color::from_srgb8(239, 68, 68, 255));
            l.gutter_accent_width = 3.0;
        }));
        for kw_pos in [0usize, 51, 87] {
            overlay.push_mark(MarkDecoration::new(kw_pos..kw_pos + 3).with(|m| {
                m.foreground = Some(Color::from_hex("#C084FC").unwrap());
            }));
        }
        let fn_start = source.find("map_to_gamut").unwrap();
        overlay.push_mark(MarkDecoration::new(fn_start..fn_start + 12).with(|m| {
            m.foreground = Some(Color::from_hex("#38BDF8").unwrap());
        }));
        let err_start = source.find("unknown_ident").unwrap();
        overlay.push_mark(MarkDecoration::new(err_start..err_start + 13).with(|m| {
            m.underline = Some(TextDecorationStyle::Wavy);
            m.underline_color = Some(Color::from_hex("#EF4444").unwrap());
            m.underline_thickness = Some(1.3);
            m.underline_wavelength = Some(6.0);
        }));
        let warn_start = source.find("legacy_value").unwrap();
        overlay.push_mark(MarkDecoration::new(warn_start..warn_start + 12).with(|m| {
            m.underline = Some(TextDecorationStyle::Dotted);
            m.underline_color = Some(Color::from_hex("#F59E0B").unwrap());
            m.underline_thickness = Some(1.6);
            m.underline_wavelength = Some(4.0);
        }));
        overlay.push_inlay(InlayDecoration::new(line0_end, ": Oklch").with(|inlay| {
            inlay.fill = Color::from_srgb8(45, 55, 72, 220);
            inlay.border = Color::from_srgb8(100, 116, 139, 180);
            inlay.ink = Color::from_srgb8(148, 163, 184, 255);
            inlay.radius = 4.0;
        }));
    });
    assert!(changed);

    let mut list = DrawList::new();
    let mut paint_cache = PaintCache::new();
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut paint_cache,
        1.0,
        &mut list,
    );
    let shapes_after_first = text_cache.shape_count();
    assert!(tree.update_text_decorations(text_node, |overlay| {
        overlay.push_line(LineDecoration::new(0).with(|l| {
            l.background = Some(Color::from_srgb8(56, 189, 248, 22));
            l.gutter_accent = Some(Color::from_srgb8(56, 189, 248, 255));
            l.gutter_accent_width = 3.0;
        }));
    }));
    list.clear();
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut paint_cache,
        1.0,
        &mut list,
    );
    assert_eq!(
        text_cache.shape_count(),
        shapes_after_first,
        "decoration overlay updates must never trigger Parley reshape (before={shapes_before})"
    );

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let key = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
    let surface = UiSurface::Offscreen {
        width: W as f32,
        height: H as f32,
        scale_factor: 1.0,
    };
    renderer
        .prepare_with_resolver(&mut state, &queue, &list, key, surface, &text_cache)
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_offscreen(
        &device,
        &mut encoder,
        OffscreenTarget::new([W, H], key),
        |pass| renderer.render_screen(&state, &mut UiRenderPass::new(pass, [W, H])),
    )
    .unwrap();
    let raw = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    let gpu = raw.as_chunks::<4>().0.to_vec();
    let cpu = render_cpu_premultiplied(W, H, 1.0, &list, &text_cache);

    capture_artifact("p85-editor-decorations-gpu.png", [W, H], &gpu);
    capture_artifact("p85-editor-decorations-cpu.png", [W, H], &cpu);

    // 1. CPU vs GPU pixel parity <= 2 LSB across the entire decorated editor frame.
    let mut max_delta = 0u8;
    for (idx, (&g, &c)) in gpu.iter().zip(&cpu).enumerate() {
        for ch in 0..4 {
            let diff = g[ch].abs_diff(c[ch]);
            max_delta = max_delta.max(diff);
            assert!(
                diff <= 2,
                "editor decorated text GPU/CPU mismatch at ({}, {}) ch={ch}: gpu={g:?} vs cpu={c:?}",
                idx % W as usize,
                idx / W as usize
            );
        }
    }
    assert!(max_delta <= 2);

    // 2. Region-specific pixel assertions (gutter, line-bg, wavy squiggle, dotted underline,
    //    syntax foreground, and `: Oklch` inlay chip).
    let region_any = |x0: u32, y0: u32, x1: u32, y1: u32, pred: fn([u8; 4]) -> bool| {
        (y0..y1).any(|y| (x0..x1).any(|x| pred(gpu[(y * W + x) as usize])))
    };
    let region_count = |x0: u32, y0: u32, x1: u32, y1: u32, pred: fn([u8; 4]) -> bool| {
        let mut count = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                if pred(gpu[(y * W + x) as usize]) {
                    count += 1;
                }
            }
        }
        count
    };

    // Gutter stripe region (x in 10..15): line 0 cyan stripe (y in 10..36) & line 1 red stripe (y in 36..62).
    assert!(
        region_count(10, 10, 15, 36, |p| p[0] < 90 && p[1] > 150 && p[2] > 200) >= 20,
        "expected cyan gutter stripe on line 0 left edge"
    );
    assert!(
        region_count(10, 36, 15, 62, |p| p[0] > 180 && p[1] < 90 && p[2] < 90) >= 20,
        "expected red gutter stripe on line 1 left edge"
    );

    // Line background region on line 1 right margin (x in 380..445, y in 36..62): red tint over (20,22,30).
    assert!(
        region_count(380, 36, 445, 62, |p| p[0] > 35 && p[0] > p[1] + 10) >= 100,
        "expected red-tinted full-width line 1 background in right margin"
    );

    // Syntax foreground region: purple `let` on line 0 (x in 18..48, y in 10..36) & sky-blue `map_to_gamut` (x in 75..195, y in 10..36).
    assert!(
        region_any(18, 10, 48, 36, |p| p[0] > 130 && p[2] > 170 && p[1] < p[2]),
        "expected purple syntax foreground for `let` keyword"
    );
    assert!(
        region_any(75, 10, 200, 36, |p| p[2] > 160 && p[1] > 120 && p[0] < 100),
        "expected sky-blue syntax foreground for `map_to_gamut`"
    );

    // Wavy red squiggle on line 1 under `unknown_ident` (x in 100..260, y in 52..66).
    assert!(
        region_count(100, 52, 260, 66, |p| p[0] > 150 && p[1] < 90 && p[2] < 90) >= 20,
        "expected red wavy error squiggle under `unknown_ident` on line 1"
    );

    // Dotted amber underline on line 2 under `legacy_value` (x in 100..250, y in 78..94).
    assert!(
        region_count(100, 78, 250, 94, |p| p[0] > 160 && p[1] > 100 && p[2] < 60) >= 10,
        "expected amber dotted warning underline under `legacy_value` on line 2"
    );

    // `: Oklch` inlay pill chip at the end of line 0 (x in 335..445, y in 10..36).
    assert!(
        region_count(335, 10, 445, 36, |p| p[0] > 35
            && p[1] > 45
            && p[2] > 60
            && p[2] > p[0] + 10)
            >= 80,
        "expected `: Oklch` inlay chip pill fill/border/ink at the end of line 0"
    );
}

#[test]
fn plan85_oklch_antipodal_and_cross_zero_hue_match_cpu_and_gpu() {
    const W: u32 = 256;
    const H: u32 = 160;
    use fret_render::color::{Gamut, Oklch};

    let c_at = |h_deg: f64| Oklch::new(0.68, 0.14, h_deg).to_color_in_gamut(Gamut::Srgb, 1.0);
    // Pairs testing: exact antipodal (Δh = 180°), just below π (179.999°), just above π (180.001°),
    // reversed stops, and cross-zero hue (350° -> 15°).
    let pairs = [
        (c_at(10.0), c_at(190.0)),
        (c_at(190.0), c_at(10.0)),
        (c_at(10.0), c_at(189.999)),
        (c_at(10.0), c_at(190.001)),
        (c_at(350.0), c_at(15.0)),
        (c_at(15.0), c_at(350.0)),
    ];

    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, W as f32, H as f32),
        Color::from_srgb8(16, 18, 24, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );
    for (idx, (left, right)) in pairs.into_iter().enumerate() {
        let y = 8.0 + idx as f32 * 24.0;
        let dec = list.push_decoration(&QuadDecoration::default().with(|d| {
            d.gradient = Some(Gradient::Linear {
                angle: 0.0,
                color_space: GradientColorSpace::Oklch,
                stops: [
                    GradientStop {
                        offset: 0.0,
                        color: left,
                    },
                    GradientStop {
                        offset: 1.0,
                        color: right,
                    },
                ]
                .into_iter()
                .collect(),
            });
        }));
        list.push_quad(
            Rect::new(8.0, y, 240.0, 18.0),
            Color::TRANSPARENT,
            BorderWidths::default(),
            1.0,
            QuadPaint::default().with(|p| p.decoration = Some(dec)),
        );
    }

    let empty_fonts = font_resolver(|_| None);
    let gpu = render_wgpu_rgba8(W, H, 1.0, &list);
    let cpu = render_cpu_premultiplied(W, H, 1.0, &list, &empty_fonts);
    for (idx, (&g, &c)) in gpu.iter().zip(&cpu).enumerate() {
        for ch in 0..4 {
            assert!(
                g[ch].abs_diff(c[ch]) <= 2,
                "antipodal/cross-zero OKLCH GPU/CPU mismatch at ({}, {}) ch={ch}: gpu={g:?} vs cpu={c:?}",
                idx % W as usize,
                idx / W as usize
            );
        }
    }
}

#[test]
fn plan85_procedural_underline_band_has_zero_outside_bleed_and_matches_under_rotation() {
    const W: u32 = 160;
    const H: u32 = 96;
    let bg = Color::from_srgb8(18, 20, 26, 255);
    let red = Color::from_hex("#EF4444").unwrap();
    let empty_fonts = font_resolver(|_| None);

    // 1. Steep high-curvature wavy underline + oversized thickness dotted underline:
    //    must have STRICT zero ink outside quad band [y=20..26] (into OUTSET_AA_FLAG padding!).
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, W as f32, H as f32),
        bg,
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );
    list.push_underline_quad(
        Rect::new(16.0, 20.0, 128.0, 6.0),
        red,
        1.0,
        QuadPattern::WavyUnderline {
            wavelength: 1.5, // extreme steep curvature!
            thickness: 2.0,
        },
    );
    list.push_underline_quad(
        Rect::new(16.0, 44.0, 128.0, 3.0),
        red,
        1.0,
        QuadPattern::DottedUnderline {
            period: 4.0,
            thickness: 6.0, // larger than band height 3.0!
        },
    );
    // 2. Rotated + scaled wavy underline.
    let (sin_r, cos_r) = 0.25_f32.sin_cos();
    let s = 1.25_f32;
    let rot_scale =
        fret_render::Affine2d::from_cols([cos_r * s, sin_r * s], [-sin_r * s, cos_r * s], [0.0; 2]);
    let rot = fret_render::Affine2d::translation([80.0, 74.0])
        .compose(rot_scale)
        .compose(fret_render::Affine2d::translation([-60.0, -3.0]));
    list.push_transform(rot.matrix());
    list.push_underline_quad(
        Rect::new(0.0, 0.0, 120.0, 6.0),
        red,
        1.0,
        QuadPattern::WavyUnderline {
            wavelength: 6.0,
            thickness: 1.4,
        },
    );
    list.push(fret_render::DrawCmd::PopTransform);

    let gpu = render_wgpu_rgba8(W, H, 1.0, &list);
    let cpu = render_cpu_premultiplied(W, H, 1.0, &list, &empty_fonts);
    for (idx, (&g, &c)) in gpu.iter().zip(&cpu).enumerate() {
        for ch in 0..4 {
            assert!(
                g[ch].abs_diff(c[ch]) <= 2,
                "steep/rotated underline GPU/CPU mismatch at ({}, {}) ch={ch}: gpu={g:?} vs cpu={c:?}",
                idx % W as usize,
                idx / W as usize
            );
        }
    }
    // Check rows strictly outside wavy [20..26] (y = 18, 28) and dotted [44..47] (y = 42, 49) have ZERO red ink!
    for y in [18u32, 28, 42, 49] {
        for x in 16..144 {
            let px = gpu[(y * W + x) as usize];
            assert!(
                px[0].abs_diff(18) <= 1 && px[1].abs_diff(20) <= 1 && px[2].abs_diff(26) <= 1,
                "unexpected bleed outside underline band at ({x},{y}): {px:?}"
            );
        }
    }
}

#[test]
fn plan85_focused_editable_text_keeps_selection_and_caret_visible_over_opaque_mark_bg() {
    const W: u32 = 240;
    const H: u32 = 64;
    let bg = Color::from_srgb8(18, 20, 26, 255);
    let opaque_mark = Color::from_srgb8(245, 200, 20, 255);
    let sel_cyan = Color::from_srgb8(14, 165, 233, 255);
    let caret_pink = Color::from_srgb8(244, 63, 94, 255);

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(W as f32);
            s.height = Length::Px(H as f32);
            s.background = bg;
            s.padding = EdgeInsets::all(Length::Px(12.0));
        }),
    );
    let input = tree
        .spawn_child(
            root,
            NodeKind::Text("editable text".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(36.0);
                s.text_color = Color::from_srgb8(20, 20, 20, 255);
                s.focus_mode = fret_core::FocusMode::All;
            }),
        )
        .unwrap();
    tree.node_mut(input)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|ts| {
            ts.font_size = Length::Px(16.0);
            ts.selection_color = Some(sel_cyan);
            ts.caret_color = Some(caret_pink);
        })))
        .unwrap();
    tree.set_text_input(input, Some(fret_core::text::TextEditConfig::default()));
    let _ = tree.dispatch(
        root,
        fret_core::InputEvent::WindowFocus(true),
        Default::default(),
    );
    assert!(tree.set_focus_in(root, input));
    tree.update_text_decorations(input, |o| {
        o.push_mark(MarkDecoration::new(0..13).with(|m| m.background = Some(opaque_mark)));
    });

    let mut text_cache = TextLayoutCache::new();
    text_cache.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([W as f32, H as f32])).with_text(&mut text_cache, 1.0),
    );

    // 1. Selected range 0..6 must render cyan selection ON TOP of opaque yellow mark background!
    assert!(tree.set_text_selection_utf16(input, [0, 6]));
    let mut list_sel = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut PaintCache::new(),
        1.0,
        &mut list_sel,
    );
    let gpu_sel = render_wgpu_rgba8_with_resolver(W, H, 1.0, &list_sel, &text_cache);
    let cpu_sel = render_cpu_premultiplied(W, H, 1.0, &list_sel, &text_cache);
    capture_artifact("p85-opaque-mark-selection-gpu.png", [W, H], &gpu_sel);
    assert!(
        gpu_sel
            .iter()
            .any(|&p| p[0] < 60 && p[1] > 140 && p[2] > 200),
        "selection highlight must remain visible over opaque mark background"
    );
    assert!(
        gpu_sel
            .iter()
            .any(|&p| p[0] > 210 && p[1] > 170 && p[2] < 60),
        "unselected portion must still show opaque yellow mark background"
    );
    for (&g, &c) in gpu_sel.iter().zip(&cpu_sel) {
        for ch in 0..4 {
            assert!(g[ch].abs_diff(c[ch]) <= 2);
        }
    }

    // 2. Collapsed caret inside opaque yellow mark must render pink caret ON TOP!
    assert!(tree.set_text_selection_utf16(input, [4, 4]));
    let mut list_caret = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut PaintCache::new(),
        1.0,
        &mut list_caret,
    );
    let gpu_caret = render_wgpu_rgba8_with_resolver(W, H, 1.0, &list_caret, &text_cache);
    assert!(
        gpu_caret
            .iter()
            .any(|&p| p[0] > 210 && p[1] < 90 && p[2] > 70),
        "caret must remain visible over opaque mark background"
    );

    // 3. IME composition preedit marker inside opaque yellow mark must render pink underline ON TOP!
    assert!(
        tree.dispatch(
            root,
            fret_core::InputEvent::ImePreedit {
                text: "preedit".into(),
                selection_utf16: None,
            },
            Default::default(),
        )
        .consumed
    );
    tree.update_text_decorations(input, |o| {
        o.clear();
        o.push_mark(MarkDecoration::new(0..20).with(|m| m.background = Some(opaque_mark)));
    });
    let mut list_ime = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut PaintCache::new(),
        1.0,
        &mut list_ime,
    );
    let gpu_ime = render_wgpu_rgba8_with_resolver(W, H, 1.0, &list_ime, &text_cache);
    let pink_ime_pixels = gpu_ime
        .iter()
        .filter(|&&p| p[0] > 210 && p[1] < 90 && p[2] > 70)
        .count();
    assert!(
        pink_ime_pixels >= 25,
        "IME composition underline + caret must remain visible over opaque mark background (got {pink_ime_pixels} px)"
    );
}

#[test]
fn plan85_cached_subtree_replay_matches_cold_frame_pixels_for_procedural_underlines() {
    const W: u32 = 240;
    const H: u32 = 96;
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(W as f32);
            s.height = Length::Px(H as f32);
            s.background = Color::from_srgb8(20, 22, 30, 255);
        }),
    );
    let text_node = tree
        .spawn_child(
            root,
            NodeKind::Text("cached wavy underline".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Px(210.0);
                s.height = Length::Px(28.0);
                s.text_color = Color::WHITE;
            }),
        )
        .unwrap();
    tree.node_mut(text_node)
        .unwrap()
        .set_text_style(Some(TextStyle::default().with(|ts| {
            ts.font_size = Length::Px(14.0);
            ts.decoration = fret_core::text::TextDecoration::underline(TextDecorationStyle::Wavy)
                .with_color(Color::from_hex("#EF4444").unwrap())
                .with_thickness(1.3);
        })))
        .unwrap();
    for _ in 0..7 {
        tree.spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(8.0);
                s.height = Length::Px(8.0);
            }),
        )
        .unwrap();
    }

    let mut text_cache = TextLayoutCache::new();
    text_cache.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([W as f32, H as f32])).with_text(&mut text_cache, 1.0),
    );

    let mut paint_cache = PaintCache::new();
    let mut cold = DrawList::new();
    let mut warm = DrawList::new();
    tree.clear_dirty();
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut paint_cache,
        1.0,
        &mut cold,
    );
    assert_eq!(paint_cache.last_stats().subtree_hits, 0);
    extract_draw_list(
        &tree,
        root,
        &mut text_cache,
        &mut paint_cache,
        1.0,
        &mut warm,
    );
    assert_eq!(paint_cache.last_stats().subtree_hits, 1);
    assert_eq!(cold.fingerprint(), warm.fingerprint());

    let gpu_cold = render_wgpu_rgba8_with_resolver(W, H, 1.0, &cold, &text_cache);
    let gpu_warm = render_wgpu_rgba8_with_resolver(W, H, 1.0, &warm, &text_cache);
    assert_eq!(
        gpu_cold, gpu_warm,
        "cached subtree replay pixels must match cold frame identically"
    );
}
