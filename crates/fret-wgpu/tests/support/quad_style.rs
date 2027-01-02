use super::gpu_harness::{capture_parity_artifacts, channel_deltas};
use fret_render::{
    Affine2d, BackgroundClip, BorderColors, BorderStyle, BorderWidths, BoxShadow, ClipShape, Color,
    Corners, DrawCmd, DrawList, Gradient, GradientColorSpace, GradientStop, QuadDecoration,
    QuadPaint, Rect, TextureId, UiSurface,
};
use fret_wgpu::{WgpuUiRenderer, ortho_projection};

use super::{
    BLUE, FORMAT, GREEN, RED, SIDE, SURFACE, TARGET, add_shadow, assert_no_upload, at,
    headless_gpu, projection, put, quad, render_pixels, sprite, texture, texture_desc,
};

#[derive(Debug, Default)]
struct PipelineRecorder(std::sync::Mutex<Vec<fret_wgpu::PipelineInfo>>);

impl fret_wgpu::GpuStartupObserver for PipelineRecorder {
    fn renderer_started(&self) {}
    fn submit_started(&self) {}
    fn submit_finished(&self) {}
    fn pipeline_started(&self, info: fret_wgpu::PipelineInfo) {
        self.0.lock().unwrap().push(info);
    }
}

#[test]
fn decorated_quad_tiers_match_cpu_pixels() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{ClipPolygon, DamageRegion, font_resolver};
    use fret_wgpu::{PrepareConfig, debug_labels};

    let (adapter, device, queue) = headless_gpu();
    let mut cpu = CpuUiRenderer::new();
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    let cases = [
        ("outer", debug_labels::PIPELINE_SHADOW_QUAD, "fs_shadow"),
        ("stacked", debug_labels::PIPELINE_QUAD, "fs_main"),
        (
            "padding",
            debug_labels::PIPELINE_DECORATED_FLAT,
            "fs_decorated_flat",
        ),
        (
            "oklab",
            debug_labels::PIPELINE_DECORATED_FLAT,
            "fs_decorated_flat",
        ),
        (
            "linear8",
            debug_labels::PIPELINE_DECORATED_FLAT,
            "fs_decorated_flat",
        ),
        (
            "combined",
            debug_labels::PIPELINE_DECORATED_QUAD,
            "fs_decorated_basic",
        ),
        (
            "outline",
            debug_labels::PIPELINE_DECORATED_FLAT,
            "fs_decorated_flat",
        ),
        (
            "outline_rounded_host",
            debug_labels::PIPELINE_DECORATED_QUAD,
            "fs_decorated_basic",
        ),
        (
            "rounded_clip",
            debug_labels::PIPELINE_DECORATED_FLAT,
            "fs_decorated_flat",
        ),
        (
            "elliptical_border",
            debug_labels::PIPELINE_DECORATED_QUAD,
            "fs_decorated_basic",
        ),
        (
            "shadow_flat_join",
            debug_labels::PIPELINE_DECORATED_QUAD,
            "fs_decorated_basic",
        ),
        (
            "polygon_clip",
            debug_labels::PIPELINE_DECORATED_QUAD,
            "fs_decorated_basic",
        ),
    ];
    for (case, expected_label, expected_entry) in cases {
        // Use a fresh renderer per case so compiled pipelines reflect only this case's tier.
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        let recorder = PipelineRecorder::default();
        let mut list = DrawList::new();
        list.push(quad(Rect::new(0., 0., 128., 128.), Color::BLACK));
        match case {
            "outline" => {
                list.push(DrawCmd::PushClip(ClipShape::host_rect(Rect::new(
                    46., 46., 32., 32.,
                ))));
                list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
                    52., 52., 24., 24.,
                ))));
            }
            "outline_rounded_host" => {
                list.push(DrawCmd::PushClip(ClipShape::host_padding_box(
                    Rect::new(46., 46., 32., 32.),
                    Corners::all(6.),
                    BorderWidths::default(),
                )));
                list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
                    52., 52., 24., 24.,
                ))));
            }
            "rounded_clip" => {
                // Two nested rounded clips slicing distinct regions of the [50, 78]x[50, 78] ink.
                list.push(DrawCmd::PushClip(ClipShape::new(
                    Rect::new(48., 48., 28., 28.),
                    Corners::all(12.),
                )));
                list.push(DrawCmd::PushClip(ClipShape::new(
                    Rect::new(54., 52., 26., 26.),
                    Corners::all(10.),
                )));
            }
            "polygon_clip" => {
                // Diagonal convex polygon slicing through all four sides of the [50, 78]x[50, 78] ink.
                let poly =
                    ClipPolygon::new(&[[52., 50.], [78., 56.], [72., 78.], [50., 70.]]).unwrap();
                list.push_clip_polygon(poly);
            }
            _ => {}
        }
        let id = list.push_decoration(&QuadDecoration::default().with(|d| {
            if matches!(case, "outline" | "outline_rounded_host") {
                d.ring_width = 2.;
                d.ring_offset = -2.;
                d.ring_color = BLUE;
            }
            if matches!(case, "outer" | "stacked" | "combined") {
                d.shadows
                    .push(BoxShadow::default().with_offset([8., 8.]).with_color(BLUE));
            }
            if case == "stacked" {
                d.shadows.push(
                    BoxShadow::default()
                        .with_offset([-8., 4.])
                        .with_color(GREEN),
                );
            }
            if matches!(
                case,
                "padding"
                    | "combined"
                    | "rounded_clip"
                    | "elliptical_border"
                    | "shadow_flat_join"
                    | "polygon_clip"
            ) {
                d.background_clip = BackgroundClip::PaddingBox;
            }
            if matches!(
                case,
                "oklab" | "combined" | "rounded_clip" | "elliptical_border"
            ) {
                d.gradient = Some(Gradient::Linear {
                    angle: 0.,
                    color_space: GradientColorSpace::Oklab,
                    stops: [
                        GradientStop {
                            offset: 0.,
                            color: RED,
                        },
                        GradientStop {
                            offset: 1.,
                            color: GREEN,
                        },
                    ]
                    .into_iter()
                    .collect(),
                });
            }
            if case == "linear8" {
                let stops = [
                    (0.0, RED),
                    (0.125, Color::from_linear(1., 0.5, 0., 1.)),
                    (0.25, Color::from_linear(1., 1., 0., 1.)),
                    (0.375, GREEN),
                    (0.5, Color::from_linear(0., 1., 1., 1.)),
                    (0.625, BLUE),
                    (0.75, Color::from_linear(0.5, 0., 1., 1.)),
                    (1.0, Color::WHITE),
                ];
                d.gradient = Some(Gradient::Linear {
                    angle: 0.,
                    color_space: GradientColorSpace::Linear,
                    stops: stops
                        .into_iter()
                        .map(|(offset, color)| GradientStop { offset, color })
                        .collect(),
                });
            }
        }));
        let (widths, corners) = if case == "elliptical_border" {
            (BorderWidths([2., 6., 3., 5.]), Corners::all(10.))
        } else {
            (BorderWidths::all(2.), Corners::default())
        };
        list.push_quad(
            Rect::new(48., 48., 32., 32.),
            RED,
            widths,
            1.,
            QuadPaint::default().with(|q| {
                q.border_color = if case == "elliptical_border" {
                    BLUE
                } else {
                    Color::TRANSPARENT
                };
                q.corners = corners;
                q.decoration = Some(id);
            }),
        );
        if case == "shadow_flat_join" {
            let shadow_id = list.push_decoration(&QuadDecoration::default().with(|d| {
                d.shadows
                    .push(BoxShadow::default().with_offset([4., 4.]).with_color(BLUE));
            }));
            list.push_quad(
                Rect::new(12., 12., 24., 24.),
                GREEN,
                BorderWidths::default(),
                1.,
                QuadPaint::default().with(|q| {
                    q.decoration = Some(shadow_id);
                }),
            );
        }
        match case {
            "outline" | "outline_rounded_host" | "rounded_clip" => {
                list.push(DrawCmd::PopClip);
                list.push(DrawCmd::PopClip);
            }
            "polygon_clip" => {
                list.push(DrawCmd::PopClip);
            }
            _ => {}
        }
        renderer
            .prepare_with(
                &mut state,
                &queue,
                &list,
                target,
                SURFACE,
                PrepareConfig::new().with_startup_observer(&recorder),
            )
            .unwrap();
        let compiled = recorder.0.lock().unwrap();
        assert!(
            compiled
                .iter()
                .any(|info| info.label() == expected_label
                    && info.fragment_entry() == expected_entry),
            "{case}: expected ({expected_label}, {expected_entry}), got {compiled:?}"
        );
        drop(compiled);

        let gpu = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (target, None),
        );
        let mut software = vec![[0_u8; 4]; gpu.len()];
        cpu.render(
            &list,
            CpuTarget::new(
                software.as_flattened_mut(),
                SIDE,
                SIDE,
                SIDE as usize * 4,
                CpuPixelFormat::Rgba8Srgb,
                1.,
            ),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
        let diff: Vec<_> = gpu
            .iter()
            .zip(&software)
            .map(|(a, b)| channel_deltas(*a, *b))
            .collect();
        capture_parity_artifacts([SIDE; 2], &format!("quad-{case}"), &gpu, &software, &diff);
        // A second, transparent inset forces full shading without changing the painted result.
        let complex = list.push_decoration(&QuadDecoration::default().with(|d| {
            d.shadows.push(
                BoxShadow::default()
                    .with_inset(true)
                    .with_color(Color::TRANSPARENT),
            );
        }));
        list.push_quad(
            Rect::new(0., 0., 4., 4.),
            Color::BLACK,
            Default::default(),
            1.,
            QuadPaint::default().with(|q| q.decoration = Some(complex)),
        );
        renderer
            .prepare(&mut state, &queue, &list, target, SURFACE)
            .unwrap();
        let full = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (target, None),
        );
        assert_eq!(
            gpu.iter().zip(&full).filter(|(a, b)| a != b).count(),
            0,
            "{case} vs full"
        );
        if matches!(case, "rounded_clip" | "polygon_clip") {
            let mut unclipped_list = DrawList::new();
            unclipped_list.push(quad(Rect::new(0., 0., 128., 128.), Color::BLACK));
            let unclipped_id =
                unclipped_list.push_decoration(&QuadDecoration::default().with(|d| {
                    d.background_clip = BackgroundClip::PaddingBox;
                    if case == "rounded_clip" {
                        d.gradient = Some(Gradient::Linear {
                            angle: 0.,
                            color_space: GradientColorSpace::Oklab,
                            stops: [
                                GradientStop {
                                    offset: 0.,
                                    color: RED,
                                },
                                GradientStop {
                                    offset: 1.,
                                    color: GREEN,
                                },
                            ]
                            .into_iter()
                            .collect(),
                        });
                    }
                }));
            unclipped_list.push_quad(
                Rect::new(48., 48., 32., 32.),
                RED,
                BorderWidths::all(2.),
                1.,
                QuadPaint::default().with(|q| {
                    q.border_color = Color::TRANSPARENT;
                    q.decoration = Some(unclipped_id);
                }),
            );
            let mut unclipped = vec![[0_u8; 4]; gpu.len()];
            cpu.render(
                &unclipped_list,
                CpuTarget::new(
                    unclipped.as_flattened_mut(),
                    SIDE,
                    SIDE,
                    SIDE as usize * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    1.,
                ),
                DamageRegion::FULL,
                &font_resolver(|_| None),
            )
            .unwrap();
            let black = [0_u8, 0, 0, 255];
            let (mut clipped_out, mut inside, mut partial) = (0usize, 0usize, 0usize);
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let base = at(&unclipped, x, y);
                    let px = at(&gpu, x, y);
                    let cpu_px = at(&software, x, y);
                    let delta = channel_deltas(px, cpu_px);
                    let is_partial = base != black && cpu_px != black && cpu_px != base;
                    // Hardware sRGB encoders may differ by 1 LSB on partial-coverage blended
                    // clip edges; fully covered and clipped-out pixels must match CPU exactly.
                    let limit = u8::from(is_partial);
                    assert!(
                        delta.into_iter().all(|c| c <= limit),
                        "{case} at ({x}, {y}): GPU {px:?}, CPU {cpu_px:?}, base {base:?} on {:?}",
                        adapter.get_info()
                    );
                    if (50..78).contains(&x) && (50..78).contains(&y) {
                        assert_ne!(base, black, "{case}: expected opaque ink at ({x}, {y})");
                        if px == black {
                            clipped_out += 1;
                        } else if px == base {
                            inside += 1;
                        } else {
                            partial += 1;
                        }
                    }
                }
            }
            assert!(
                clipped_out > 0 && inside > 0 && partial > 0,
                "{case}: clip must slice opaque ink (clipped_out={clipped_out}, inside={inside}, partial={partial})"
            );
            if case == "rounded_clip" {
                // Verify outer clip slices the right edge while inner clip slices the left edge.
                assert_eq!(
                    at(&gpu, 77, 64),
                    black,
                    "outer rounded clip should cut right"
                );
                assert_eq!(
                    at(&gpu, 51, 64),
                    black,
                    "inner rounded clip should cut left"
                );
            }
        } else {
            assert_eq!(
                diff.iter().filter(|d| **d != [0; 4]).count(),
                0,
                "{case} on {:?}",
                adapter.get_info()
            );
        }
    }
}

#[test]
fn simple_quad_and_glyph_clip_routing_matches_cpu_pixels() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{ClipPolygon, DamageRegion, Icon, IconPath, IconStyle, font_resolver};
    use fret_wgpu::{PrepareConfig, debug_labels};

    let (adapter, device, queue) = headless_gpu();
    let mut cpu = CpuUiRenderer::new();
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    let icon = Icon::new([IconPath::new("M2 2H22V22H2Z", IconStyle::Fill)]);

    for (case, expected_quad, expected_glyph, expected_entry) in [
        (
            "simple_rounded_chain",
            debug_labels::PIPELINE_SIMPLE_QUAD,
            debug_labels::PIPELINE_SIMPLE_GLYPH,
            "fs_simple",
        ),
        (
            "complex_polygon",
            debug_labels::PIPELINE_SIMPLE_QUAD_CLIPPED,
            debug_labels::PIPELINE_SIMPLE_GLYPH_CLIPPED,
            "fs_simple_clipped",
        ),
    ] {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        let recorder = PipelineRecorder::default();
        let mut list = DrawList::new();
        list.push(quad(Rect::new(0., 0., 128., 128.), Color::BLACK));
        if case == "simple_rounded_chain" {
            // Nested rounded clips slicing distinct regions of both the red quad and green icon.
            list.push(DrawCmd::PushClip(ClipShape::new(
                Rect::new(12., 24., 84., 76.),
                Corners::all(20.),
            )));
            list.push(DrawCmd::PushClip(ClipShape::new(
                Rect::new(24., 36., 84., 72.),
                Corners::all(16.),
            )));
        } else {
            // Tilted convex polygon slicing diagonally across both the red quad and green icon.
            let poly = ClipPolygon::new(&[[26., 24.], [98., 38.], [90., 96.], [20., 84.]]).unwrap();
            list.push_clip_polygon(poly);
        }
        list.push(quad(Rect::new(16., 16., 48., 96.), RED));
        list.push_icon(&icon, Rect::new(68., 28., 36., 36.), GREEN);
        list.push(DrawCmd::PopClip);
        if case == "simple_rounded_chain" {
            list.push(DrawCmd::PopClip);
        }

        renderer
            .prepare_with(
                &mut state,
                &queue,
                &list,
                target,
                SURFACE,
                PrepareConfig::new().with_startup_observer(&recorder),
            )
            .unwrap();
        let compiled = recorder.0.lock().unwrap();
        assert!(
            compiled.iter().any(|info| info.label() == expected_quad
                && info.vertex_entry() == "vs_main"
                && info.fragment_entry() == expected_entry),
            "{case}: expected quad ({expected_quad}, {expected_entry}), got {compiled:?}"
        );
        assert!(
            compiled.iter().any(|info| info.label() == expected_glyph
                && info.vertex_entry() == "vs_main"
                && info.fragment_entry() == expected_entry),
            "{case}: expected glyph ({expected_glyph}, {expected_entry}), got {compiled:?}"
        );
        drop(compiled);

        let gpu = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (target, None),
        );
        let mut software = vec![[0_u8; 4]; gpu.len()];
        cpu.render(
            &list,
            CpuTarget::new(
                software.as_flattened_mut(),
                SIDE,
                SIDE,
                SIDE as usize * 4,
                CpuPixelFormat::Rgba8Srgb,
                1.,
            ),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
        let diff: Vec<_> = gpu
            .iter()
            .zip(&software)
            .map(|(a, b)| channel_deltas(*a, *b))
            .collect();
        capture_parity_artifacts(
            [SIDE; 2],
            &format!("simple-clip-{case}"),
            &gpu,
            &software,
            &diff,
        );
        let black = [0_u8, 0, 0, 255];
        for y in 0..SIDE {
            for x in 0..SIDE {
                let px = at(&gpu, x, y);
                let cpu_px = at(&software, x, y);
                let delta = channel_deltas(px, cpu_px);
                let is_partial =
                    cpu_px != black && cpu_px != [255, 0, 0, 255] && cpu_px != [0, 255, 0, 255];
                // Hardware sRGB encoders may differ by 1 LSB on partial-coverage blended
                // clip edges; fully covered and clipped-out pixels must match CPU exactly.
                let limit = u8::from(is_partial);
                assert!(
                    delta.into_iter().all(|c| c <= limit),
                    "{case} at ({x}, {y}): GPU {px:?}, CPU {cpu_px:?} on {:?}",
                    adapter.get_info()
                );
            }
        }
        let assert_region_sliced = |name: &str,
                                    xs: std::ops::Range<u32>,
                                    ys: std::ops::Range<u32>,
                                    channel: usize| {
            let (mut clipped_out, mut inside, mut partial) = (0usize, 0usize, 0usize);
            let mut full = black;
            full[channel] = 255;
            for y in ys {
                for x in xs.clone() {
                    let px = at(&gpu, x, y);
                    if px == black {
                        clipped_out += 1;
                    } else if px == full {
                        inside += 1;
                    } else if px[channel] > 0 && px[channel] < 255 {
                        partial += 1;
                    }
                }
            }
            assert!(
                clipped_out > 0 && inside > 0 && partial > 0,
                "{case}/{name}: clip must slice opaque ink (clipped_out={clipped_out}, inside={inside}, partial={partial})"
            );
        };
        // Red quad spans [16, 64) x [16, 112); green icon fill spans [71, 101) x [31, 61).
        assert_region_sliced("quad", 16..64, 16..112, 0);
        assert_region_sliced("icon", 71..101, 31..61, 1);
        if case == "simple_rounded_chain" {
            // Confirm both nested rounded clips contribute distinct cuts to both primitives.
            assert_eq!(at(&gpu, 20, 64), black, "inner clip should slice quad left");
            assert_eq!(
                at(&gpu, 48, 104),
                black,
                "outer clip should slice quad bottom"
            );
            assert_eq!(at(&gpu, 80, 33), black, "inner clip should slice icon top");
            assert_eq!(
                at(&gpu, 99, 50),
                black,
                "outer clip should slice icon right"
            );
        }
    }
}

#[test]
fn zero_width_border_colors_preserve_quarter_pixel_viewport_coverage() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let id = list.push_decoration(&QuadDecoration::default().with(|d| {
        d.border_colors = Some(BorderColors::uniform(RED));
    }));
    list.push_quad(
        Rect::new(16., 16., 32., 32.),
        Color::WHITE,
        BorderWidths::default(),
        1.,
        QuadPaint::default().with(|p| p.decoration = Some(id)),
    );
    let surface = UiSurface::Offscreen {
        width: 64.,
        height: 64.,
        scale_factor: 1.,
    };
    renderer
        .prepare(&mut state, &queue, &list, TARGET, surface)
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = super::record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        let viewport = [0.25, 0., 64., 64., 0., 1.];
        pass.set_viewport(viewport[0], viewport[1], viewport[2], viewport[3], 0., 1.);
        let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]).with_viewport(viewport);
        renderer.render_screen(&state, &mut ui).unwrap();
    });
    let pixels = super::read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    super::gpu_harness::capture_artifact("quarter-pixel-viewport.png", [SIDE; 2], &pixels);
    assert_eq!(at(&pixels, 15, 32)[3], 0);
    assert_eq!(at(&pixels, 16, 32)[3], 191);
    assert_eq!(at(&pixels, 17, 32)[3], 255);
}

#[test]
fn single_side_border_composites_sanitized_colors_over_fill() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let cases = [
        (Color::from_linear(0., 0., 0., -1.), [64, 0, 0, 255]),
        (Color::from_linear(0., 0.25, 0., 2.), [0, 64, 0, 255]),
        (Color::from_linear(f32::NAN, 1., 0., 0.5), [32, 128, 0, 255]),
        (Color::from_linear(f32::NAN, 1., 0., 0.), [64, 0, 0, 255]),
    ];
    for (row, (left, _)) in cases.into_iter().enumerate() {
        let id = list.push_decoration(&QuadDecoration::default().with(|d| {
            d.border_colors = Some(BorderColors {
                left,
                ..BorderColors::uniform(BLUE)
            });
        }));
        list.push_quad(
            Rect::new(16., 8. + row as f32 * 28., 80., 20.),
            Color::from_linear(0.25, 0., 0., 1.),
            BorderWidths([8., 0., 0., 0.]),
            1.,
            QuadPaint::default().with(|p| p.decoration = Some(id)),
        );
    }
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    super::gpu_harness::capture_artifact("single-side-border.png", [SIDE; 2], &pixels);
    for (row, (color, expected)) in cases.into_iter().enumerate() {
        let pixel = at(&pixels, 20, 18 + row as u32 * 28);
        assert!(
            channel_deltas(pixel, expected).into_iter().all(|d| d <= 1),
            "{color:?}: {pixel:?}"
        );
    }
}

#[test]
fn preserved_styled_quad_edges_match_cpu_at_quarter_pixel_offsets() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{DamageRegion, SnapMode, font_resolver};

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut cpu = CpuUiRenderer::new();
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    for dpi in [1.0_f32, 1.5] {
        let logical = SIDE as f32 / dpi;
        let surface = UiSurface::Offscreen {
            width: logical,
            height: logical,
            scale_factor: dpi,
        };
        let mut list = DrawList::new();
        // Composite onto black so the readbacks have the same alpha representation.
        list.push_quad(
            Rect::new(0.0, 0.0, logical, logical),
            Color::BLACK,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        list.push_transform_with_snap(super::IDENTITY, SnapMode::Preserve);
        for (row, offset) in [0.25, 0.5, 0.75].into_iter().enumerate() {
            list.push_quad(
                Rect::new(
                    (16.0 + offset) / dpi,
                    (16.0 + row as f32 * 32.0 + offset) / dpi,
                    24.0 / dpi,
                    24.0 / dpi,
                ),
                GREEN,
                BorderWidths::all(2.0 / dpi),
                1.0,
                QuadPaint::default().with(|paint| {
                    paint.border_color = RED;
                    paint.corners = Corners::all(4.0 / dpi);
                }),
            );
        }
        list.push(DrawCmd::PopTransform);
        renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        let gpu = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [ortho_projection(logical, logical)],
            (target, None),
        );
        let mut software = vec![[0_u8; 4]; gpu.len()];
        cpu.render(
            &list,
            CpuTarget::new(
                software.as_flattened_mut(),
                SIDE,
                SIDE,
                SIDE as usize * 4,
                CpuPixelFormat::Rgba8Srgb,
                dpi,
            ),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
        for (row, left, right) in [(0, 225, 137), (1, 188, 188), (2, 137, 225)] {
            let y = 28 + row * 32;
            assert!(
                at(&gpu, 16, y)[0].abs_diff(left) <= 1,
                "{dpi}× row {row} left edge"
            );
            assert!(
                at(&gpu, 40, y)[0].abs_diff(right) <= 1,
                "{dpi}× row {row} right edge"
            );
        }
        let diff: Vec<_> = gpu
            .iter()
            .zip(&software)
            .map(|(a, b)| channel_deltas(*a, *b))
            .collect();
        capture_parity_artifacts(
            [SIDE; 2],
            &format!("preserved-quad-{dpi}"),
            &gpu,
            &software,
            &diff,
        );
        assert!(
            diff.iter().flatten().all(|&channel| channel <= 2),
            "{dpi}× maximum pixel delta {:?}",
            diff.iter().flatten().max()
        );
    }
}

#[test]
fn preserved_pure_translation_plain_quads_keep_smooth_subpixel_aa_and_batch() {
    use fret_render::{BatchBreakReason, SnapMode};

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    for dpi in [1.0_f32, 1.5] {
        let logical = SIDE as f32 / dpi;
        let surface = UiSurface::Offscreen {
            width: logical,
            height: logical,
            scale_factor: dpi,
        };
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, logical, logical),
            Color::BLACK,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        for (row, offset) in [0.25_f32, 0.5, 0.75].into_iter().enumerate() {
            let mut tx = super::IDENTITY;
            tx[3][0] = offset / dpi;
            tx[3][1] = (row as f32 * 32.0 + offset) / dpi;
            list.push_transform_with_snap(tx, SnapMode::Preserve);
            list.push_quad(
                Rect::new(16.0 / dpi, 16.0 / dpi, 24.0 / dpi, 24.0 / dpi),
                RED,
                BorderWidths::default(),
                1.0,
                QuadPaint::default(),
            );
            list.push(DrawCmd::PopTransform);
        }
        let stats = renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        assert_eq!(stats.quad_instances, 4);
        assert_eq!(
            stats.batch_breaks.count(BatchBreakReason::TransformChange),
            0,
            "pure translations must fold without TransformChange at {dpi}×"
        );
        assert_eq!(
            stats.draw_calls, 2,
            "expected 1 SimpleQuad background + 1 batched analytic Quad at {dpi}×"
        );

        let gpu = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [ortho_projection(logical, logical)],
            (target, None),
        );
        // Smooth subpixel AA on all four edges: 0.75/0.50/0.25 linear coverage -> ~225/188/137 sRGB.
        for (row, start, end) in [(0, 225, 137), (1, 188, 188), (2, 137, 225)] {
            let y_mid = 28 + row * 32;
            let y_top = 16 + row * 32;
            let y_bottom = 40 + row * 32;
            assert!(
                at(&gpu, 16, y_mid)[0].abs_diff(start) <= 2,
                "{dpi}× row {row} left edge got {}, expected ~{start}",
                at(&gpu, 16, y_mid)[0]
            );
            assert!(
                at(&gpu, 40, y_mid)[0].abs_diff(end) <= 2,
                "{dpi}× row {row} right edge got {}, expected ~{end}",
                at(&gpu, 40, y_mid)[0]
            );
            assert!(
                at(&gpu, 28, y_top)[0].abs_diff(start) <= 2,
                "{dpi}× row {row} top edge got {}, expected ~{start}",
                at(&gpu, 28, y_top)[0]
            );
            assert!(
                at(&gpu, 28, y_bottom)[0].abs_diff(end) <= 2,
                "{dpi}× row {row} bottom edge got {}, expected ~{end}",
                at(&gpu, 28, y_bottom)[0]
            );
            assert_eq!(at(&gpu, 28, y_mid), [255, 0, 0, 255]);
            assert_eq!(at(&gpu, 15, y_mid), [0, 0, 0, 255]);
            assert_eq!(at(&gpu, 41, y_mid), [0, 0, 0, 255]);
        }

        // Integer-aligned physical edges under SnapMode::Preserve still stay on SimpleQuad.
        let mut aligned = DrawList::new();
        let mut tx = super::IDENTITY;
        tx[3][0] = 8.0 / dpi;
        tx[3][1] = 8.0 / dpi;
        aligned.push_transform_with_snap(tx, SnapMode::Preserve);
        aligned.push_quad(
            Rect::new(8.0 / dpi, 8.0 / dpi, 24.0 / dpi, 24.0 / dpi),
            RED,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        aligned.push(DrawCmd::PopTransform);
        aligned.push_quad(
            Rect::new(48.0 / dpi, 8.0 / dpi, 24.0 / dpi, 24.0 / dpi),
            GREEN,
            BorderWidths::default(),
            1.0,
            QuadPaint::default(),
        );
        let aligned_stats = renderer
            .prepare(&mut state, &queue, &aligned, target, surface)
            .unwrap();
        assert_eq!(
            aligned_stats.draw_calls, 1,
            "integer aligned stays SimpleQuad at {dpi}×"
        );
    }
}

#[test]
fn opaque_gradient_half_codes_match_cpu_across_dither_phases() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{
        DamageRegion, GradientRomTemplate, PaintInkRef, PaintTemplateId, PaintThemeContextId,
        font_resolver,
    };

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut cpu = CpuUiRenderer::new();
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    let bounds = Rect::new(0., 0., SIDE as f32, SIDE as f32);
    // At (0, 0) IGN subtracts half a code in the linear toe. Sample both
    // sides of the sRGB knee and the nonlinear range at other phases too.
    for code in [1, 3, 10, 11, 127] {
        let color = Color::from_srgb8(code, code, code, 255);
        for indexed in [false, true] {
            let mut list = DrawList::new();
            if indexed {
                let row = list
                    .paint_payloads_mut()
                    .resolve_gradient(
                        PaintTemplateId(0),
                        PaintThemeContextId(0),
                        &GradientRomTemplate::new(
                            0,
                            2,
                            0,
                            0.,
                            [0.5; 2],
                            std::array::from_fn(|i| PaintInkRef::new(i as u32)),
                            [0., 1., 0., 0., 0., 0., 0., 0.],
                        ),
                        |_, _| color.to_array(),
                    )
                    .unwrap();
                list.push_gradient_quad(bounds, row, Default::default(), 1., Default::default());
            } else {
                let decoration = list.push_decoration(&QuadDecoration::default().with(|d| {
                    d.gradient = Some(Gradient::Linear {
                        angle: 0.,
                        color_space: GradientColorSpace::Linear,
                        stops: [0., 1.]
                            .map(|offset| GradientStop { offset, color })
                            .into_iter()
                            .collect(),
                    });
                }));
                list.push_quad(
                    bounds,
                    Color::TRANSPARENT,
                    Default::default(),
                    1.,
                    QuadPaint::default().with(|p| p.decoration = Some(decoration)),
                );
            }
            renderer
                .prepare(&mut state, &queue, &list, target, SURFACE)
                .unwrap();
            let gpu = render_pixels(
                &device,
                &queue,
                &renderer,
                &state,
                [projection()],
                (target, None),
            );
            let mut software = vec![[0_u8; 4]; gpu.len()];
            cpu.render(
                &list,
                CpuTarget::new(
                    software.as_flattened_mut(),
                    SIDE,
                    SIDE,
                    SIDE as usize * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    1.,
                ),
                DamageRegion::FULL,
                &font_resolver(|_| None),
            )
            .unwrap();
            for (x, y) in [(0, 0), (1, 0), (0, 1), (11, 17), (73, 51)] {
                assert_eq!(
                    at(&gpu, x, y),
                    at(&software, x, y),
                    "code {code}, indexed {indexed}, ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn subpixel_gradient_and_inner_shadow_outsets_match_cpu() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{
        DamageRegion, GradientRomTemplate, PaintInkRef, PaintTemplateId, PaintThemeContextId,
        SnapMode, font_resolver,
    };

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut cpu = CpuUiRenderer::new();
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    for dpi in [1.0_f32, 1.5] {
        let logical = SIDE as f32 / dpi;
        let surface = UiSurface::Offscreen {
            width: logical,
            height: logical,
            scale_factor: dpi,
        };
        let mut list = DrawList::new();
        list.push(super::quad(
            Rect::new(0.0, 0.0, logical, logical),
            Color::BLACK,
        ));
        list.push_transform_with_snap(super::IDENTITY, SnapMode::Preserve);
        let rect = |y| Rect::new(16.25 / dpi, y / dpi, 24.0 / dpi, 24.0 / dpi);
        let gradient = Gradient::Linear {
            angle: std::f32::consts::FRAC_PI_2,
            stops: [
                GradientStop {
                    offset: 0.0,
                    color: RED,
                },
                GradientStop {
                    offset: 1.0,
                    color: GREEN.modulate_alpha(0.5),
                },
            ]
            .into_iter()
            .collect(),
            color_space: GradientColorSpace::Linear,
        };
        let decorated = list.push_decoration(
            &QuadDecoration::default().with(|decoration| decoration.gradient = Some(gradient)),
        );
        list.push_quad(
            rect(8.0),
            Color::TRANSPARENT,
            Default::default(),
            1.0,
            QuadPaint::default().with(|paint| paint.decoration = Some(decorated)),
        );
        let row = list
            .paint_payloads_mut()
            .resolve_gradient(
                PaintTemplateId(0),
                PaintThemeContextId(0),
                &GradientRomTemplate::new(
                    0,
                    2,
                    1,
                    std::f32::consts::FRAC_PI_2,
                    [0.5; 2],
                    std::array::from_fn(|i| PaintInkRef::new(i as u32)),
                    [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ),
                |_, ink| {
                    if ink.bits() == 0 {
                        [1.0, 0.0, 0.0, 1.0]
                    } else {
                        [0.0, 1.0, 0.0, 0.5]
                    }
                },
            )
            .unwrap();
        list.push_gradient_quad(rect(44.0), row, Default::default(), 1.0, Default::default());
        let inset = list.push_decoration(&QuadDecoration::default().with(|decoration| {
            decoration.shadows = [BoxShadow::default()
                .with_offset([-3.0 / dpi, 0.0])
                .with_color(GREEN)
                .with_inset(true)]
            .into_iter()
            .collect();
        }));
        list.push_quad(
            rect(80.0),
            RED,
            Default::default(),
            1.0,
            QuadPaint::default().with(|paint| paint.decoration = Some(inset)),
        );
        list.push(DrawCmd::PopTransform);
        renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        let gpu = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [ortho_projection(logical, logical)],
            (target, None),
        );
        let mut software = vec![[0_u8; 4]; gpu.len()];
        cpu.render(
            &list,
            CpuTarget::new(
                software.as_flattened_mut(),
                SIDE,
                SIDE,
                SIDE as usize * 4,
                CpuPixelFormat::Rgba8Srgb,
                dpi,
            ),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
        let diff: Vec<_> = gpu
            .iter()
            .zip(&software)
            .map(|(a, b)| channel_deltas(*a, *b))
            .collect();
        capture_parity_artifacts(
            [SIDE; 2],
            &format!("subpixel-paint-{dpi}"),
            &gpu,
            &software,
            &diff,
        );
        for y in [20, 56, 92] {
            let pixel = at(&gpu, 40, y);
            assert!(pixel[0] > 16 || pixel[1] > 16, "{dpi}× row {y}: {pixel:?}");
        }
        assert!(
            diff.iter().flatten().all(|&channel| channel <= 2),
            "{dpi}× maximum pixel delta {:?}",
            diff.iter().flatten().max()
        );
    }
}

#[test]
fn stacked_outer_shadows_and_one_logical_pixel_inset_bevels_are_sharp_at_each_dpi() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    for scale_factor in [1.0, 1.25, 1.5, 2.0] {
        let pixel = 1.0 / scale_factor;
        let logical = SIDE as f32 * pixel;
        let surface = UiSurface::Offscreen {
            width: logical,
            height: logical,
            scale_factor,
        };
        list.clear();
        let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
            decoration.background_clip = BackgroundClip::PaddingBox;
            decoration.shadows = [
                BoxShadow::default()
                    .with_offset([0.0, 3.0])
                    .with_color(Color::BLACK.modulate_alpha(0.5)),
                BoxShadow::default()
                    .with_offset([0.0, 1.0])
                    .with_color(BLUE)
                    .with_inset(true),
                BoxShadow::default()
                    .with_offset([0.0, 2.0])
                    .with_color(RED.modulate_alpha(0.5)),
                BoxShadow::default()
                    .with_offset([0.0, -1.0])
                    .with_color(RED)
                    .with_inset(true),
            ]
            .into_iter()
            .collect();
        }));
        list.push_quad(
            Rect::new(16.0 * pixel, 16.0 * pixel, 48.0 * pixel, 24.0 * pixel),
            GREEN,
            BorderWidths::all(pixel),
            0.5,
            QuadPaint::default().with(|paint| {
                paint.border_color = Color::WHITE.modulate_alpha(0.10);
                paint.corners = Corners::all(4.0 * pixel);
                paint.decoration = Some(decoration);
            }),
        );
        let stats = renderer
            .prepare(&mut state, &queue, &list, TARGET, surface)
            .unwrap();
        assert_eq!((stats.quad_instances, stats.draw_calls), (1, 1));
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [ortho_projection(logical, logical)],
            (TARGET, None),
        );
        assert_pixel_near(&pixels, 32, 15, [0; 4]);
        assert_pixel_near(&pixels, 32, 16, [13; 4]);
        assert_pixel_near(&pixels, 32, 17, [0, 0, 128, 128]);
        // Hard inset bevels share PixelSnap::border's snap_stroke rule:
        // 1 crisp physical pixel at 1.0x/1.25x/1.5x (< 1.65) and 2 at 2.0x.
        let snapped_two_px = scale_factor >= 1.65;
        let bevel = if snapped_two_px { 128 } else { 0 };
        let fill = if snapped_two_px { 0 } else { 128 };
        assert_pixel_near(&pixels, 32, 18, [0, fill, bevel, 128]);
        assert_pixel_near(&pixels, 32, 19, [0, 128, 0, 128]);
        assert_pixel_near(&pixels, 32, 37, [bevel, fill, 0, 128]);
        assert_pixel_near(&pixels, 32, 38, [128, 0, 0, 128]);
        assert_pixel_near(&pixels, 32, 40, [64, 0, 0, 96]);
        assert_pixel_near(&pixels, 15, 32, [0; 4]);
        assert_pixel_near(&pixels, 64, 32, [0; 4]);
        assert_pixel_near(&pixels, 16, 16, [0; 4]);
    }
}

#[test]
fn background_clip_keeps_dashes_on_the_fill_and_solids_can_use_either_box() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    for (x, background_clip, border_style) in [
        (4.0, BackgroundClip::BorderBox, BorderStyle::Solid),
        (46.0, BackgroundClip::PaddingBox, BorderStyle::Solid),
        (88.0, BackgroundClip::PaddingBox, BorderStyle::Dashed),
    ] {
        let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
            decoration.background_clip = background_clip;
            decoration.border_style = border_style;
        }));
        list.push_quad(
            Rect::new(x, 8.0, 36.0, 28.0),
            GREEN,
            BorderWidths::all(2.0),
            1.0,
            QuadPaint::default().with(|paint| {
                paint.border_color = RED.modulate_alpha(0.5);
                paint.decoration = Some(decoration);
            }),
        );
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.quad_instances, stats.draw_calls), (3, 1));
    assert_eq!(stats.instance_upload_bytes, 3 * (64 + 48) + 2 * 32);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_pixel_near(&pixels, 16, 8, [128, 128, 0, 255]);
    assert_pixel_near(&pixels, 58, 8, [128, 0, 0, 128]);
    for x in [16, 58, 100] {
        assert_eq!(at(&pixels, x, 16), [0, 255, 0, 255]);
    }
    let dash_band = (91..120).map(|x| at(&pixels, x, 8)).collect::<Vec<_>>();
    assert!(dash_band.iter().all(|pixel| pixel[3] == 255));
    assert!(dash_band.iter().any(|pixel| pixel[0].abs_diff(128) <= 1));
    assert!(dash_band.contains(&[0, 255, 0, 255]));
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
}

#[test]
fn gradient_kinds_and_color_spaces_use_all_stop_words_and_premultiply_alpha() {
    // An odd snapped size puts the center of each gradient at a pixel center.
    const SIZE: f32 = 33.0;
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let stops = || {
        [
            (1.0, BLUE.modulate_alpha(0.0)),
            (0.8, Color::WHITE),
            (0.2, GREEN),
            (0.25, Color::BLACK),
            (0.75, Color::WHITE),
            (0.9, RED.modulate_alpha(0.0)),
            (0.125, RED),
            (0.95, BLUE.modulate_alpha(0.0)),
        ]
        .map(|(offset, color)| GradientStop { offset, color })
        .into_iter()
        .collect()
    };
    for (x, color_space) in [
        (4, GradientColorSpace::Linear),
        (46, GradientColorSpace::Srgb),
        (88, GradientColorSpace::Oklab),
    ] {
        for (y, gradient) in [
            (
                4,
                Gradient::Linear {
                    angle: 0.0,
                    stops: stops(),
                    color_space,
                },
            ),
            (
                46,
                Gradient::Radial {
                    center: [0.5; 2],
                    radius: [16.0 / SIZE, 12.0 / SIZE],
                    stops: stops(),
                    color_space,
                },
            ),
            (
                88,
                Gradient::Conic {
                    center: [0.5; 2],
                    start_angle: std::f32::consts::FRAC_PI_2,
                    stops: stops(),
                    color_space,
                },
            ),
        ] {
            let decoration = list.push_decoration(
                &QuadDecoration::default().with(|decoration| decoration.gradient = Some(gradient)),
            );
            list.push_quad(
                Rect::new(x as f32, y as f32, SIZE, SIZE),
                BLUE,
                BorderWidths::default(),
                1.0,
                QuadPaint::default().with(|paint| paint.decoration = Some(decoration)),
            );
        }
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.quad_instances, stats.draw_calls), (9, 1));
    assert_eq!(stats.instance_upload_bytes, 9 * (64 + 13 * 16));
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    for (x, midpoint) in [(4, 128), (46, 55), (88, 32)] {
        for (mx, my) in [(x + 16, 20), (x + 24, 62), (x + 16, 56), (x + 16, 95)] {
            assert_pixel_near(&pixels, mx, my, [midpoint, midpoint, midpoint, 255]);
        }
        // The linear sample is at 28.5 / 33, between the 0.8 and 0.9 stops.
        assert_pixel_near(&pixels, x + 28, 20, [93; 4]);
        for (tx, ty) in [(x + 30, 62), (x + 22, 110)] {
            assert_pixel_near(&pixels, tx, ty, [64; 4]);
        }
        assert_pixel_near(&pixels, x + 1, 20, [255, 0, 0, 255]);
        assert_pixel_near(&pixels, x + 16, 76, [0; 4]);
    }
}

#[test]
fn focus_ring_clears_the_parent_clip_and_respects_surface_bounds_and_paint_order() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let backing = texture(
        &device,
        1,
        1,
        FORMAT,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    put(&queue, &backing, &[255, 255, 0, 255]);
    renderer
        .register_external_texture(TextureId(1), texture_desc(&backing))
        .unwrap();
    // This sprite only overlaps the out-of-clip portion of the ring.
    list.push(sprite(1, Rect::new(77.0, 34.0, 1.0, 4.0), Color::WHITE));
    let panel = Rect::new(84.0, 27.0, 10.0, 22.0);
    list.push(DrawCmd::PushClip(ClipShape::rect(panel)));
    list.push(DrawCmd::PushClip(ClipShape::new(panel, Corners::all(2.0))));
    let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.ring_width = 2.25;
        decoration.ring_offset = 1.0;
        decoration.ring_color = BLUE;
    }));
    let focus = |list: &mut DrawList, bounds| {
        list.push_quad(
            bounds,
            GREEN,
            fret_render::BorderWidths::all(1.0),
            1.0,
            fret_render::QuadPaint::default().with(|paint| {
                paint.border_color = RED;
                paint.corners = Corners::default();
                paint.decoration = Some(decoration);
            }),
        )
    };
    focus(&mut list, Rect::new(80.0, 28.0, 15.0, 20.0));
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PopClip);
    // This quad is fully clipped even though its ring would intersect the clip.
    list.push(DrawCmd::PushClip(ClipShape::new(
        Rect::new(8.0, 8.0, 10.0, 10.0),
        Corners::all(2.0),
    )));
    focus(&mut list, Rect::new(19.0, 8.0, 10.0, 10.0));
    list.push(DrawCmd::PopClip);
    let surface = UiSurface::Offscreen {
        width: 96.0,
        height: SIDE as f32,
        scale_factor: 1.0,
    };
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, surface)
        .unwrap();
    // The projection leaves pixels on the target beyond the prepared surface's right edge.
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 89, 28), [255, 0, 0, 255]);
    assert_eq!(at(&pixels, 86, 36), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 82, 36), [0; 4]);
    assert_eq!(at(&pixels, 89, 27), [0; 4]);
    assert_eq!(at(&pixels, 89, 26), [0, 0, 255, 255]);
    // The snapped outer distance is 3 px (1 px offset plus a 2 px stroke).
    assert_eq!(at(&pixels, 77, 36), [0, 0, 255, 255]);
    assert_eq!(at(&pixels, 76, 36), [0; 4]);
    assert_eq!(at(&pixels, 75, 36), [0; 4]);
    assert_eq!(at(&pixels, 96, 36), [0; 4]);
    assert_eq!(at(&pixels, 17, 13), [0; 4]);
    assert_eq!(at(&pixels, 31, 13), [0; 4]);
    assert_eq!(
        (
            stats.quad_instances,
            stats.sprite_instances,
            stats.draw_calls
        ),
        (1, 1, 2)
    );
}

#[test]
fn abutting_ring_keeps_edge_coverage_without_a_shadow_contact_band() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    // A vertical shear keeps the left edges at half-pixel X coordinates.
    list.push_transform(Affine2d::from_cols([1.0, 1.0 / 32.0], [0.0, 1.0], [0.0; 2]).matrix());
    for (x, decoration) in [
        (
            16.5,
            QuadDecoration::default().with(|decoration| {
                decoration.ring_color = BLUE;
                decoration.ring_width = 2.0;
            }),
        ),
        (
            48.5,
            QuadDecoration::default().with(|decoration| {
                decoration.shadows = [BoxShadow::default()
                    .with_color(BLUE)
                    .with_offset([12.0, 0.0])]
                .into_iter()
                .collect();
            }),
        ),
        (
            80.5,
            QuadDecoration::default().with(|decoration| {
                decoration.shadows = [BoxShadow::default()
                    .with_color(BLUE)
                    .with_offset([12.0, 0.0])]
                .into_iter()
                .collect();
                decoration.ring_color = BLUE;
                decoration.ring_width = 1.0;
            }),
        ),
    ] {
        let decoration = list.push_decoration(&decoration);
        list.push_quad(
            Rect::new(x, 16.0, 16.0, 16.0),
            GREEN,
            fret_render::BorderWidths::default(),
            1.0,
            fret_render::QuadPaint::default().with(|paint| {
                paint.border_color = Color::TRANSPARENT;
                paint.corners = Corners::default();
                paint.decoration = Some(decoration);
            }),
        );
    }
    list.push(DrawCmd::PopTransform);
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_pixel_near(&pixels, 16, 24, [0, 128, 128, 255]);
    assert_pixel_near(&pixels, 48, 24, [0, 128, 0, 128]);
    assert_pixel_near(&pixels, 47, 24, [0; 4]);
    assert_pixel_near(&pixels, 80, 24, [0, 128, 128, 255]);
    assert_pixel_near(&pixels, 79, 24, [0, 0, 128, 128]);
}

#[test]
fn blurred_outer_shadows_scale_with_alpha_and_vanish_for_a_collapsed_caster() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    for (x, alpha, spread) in [
        (16.0, 0.5, 0.0),
        (48.0, 0.25, 0.0),
        (80.0, 0.5, -7.99),
        (112.0, 0.5, -8.01),
    ] {
        let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
            decoration.shadows = [BoxShadow::default()
                .with_blur(2.0)
                .with_spread(spread)
                .with_color(Color::BLACK.modulate_alpha(alpha))]
            .into_iter()
            .collect();
        }));
        list.push_quad(
            Rect::new(x, 16.0, 16.0, 16.0),
            GREEN,
            fret_render::BorderWidths::default(),
            1.0,
            fret_render::QuadPaint::default().with(|paint| {
                paint.border_color = Color::TRANSPARENT;
                paint.corners = Corners::default();
                paint.decoration = Some(decoration);
            }),
        );
    }
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    let default = at(&pixels, 15, 24)[3];
    let authored = at(&pixels, 47, 24)[3];
    assert!(default > 0 && default.abs_diff(authored * 2) <= 1);
    assert_pixel_near(&pixels, 79, 24, [0; 4]);
    assert_pixel_near(&pixels, 111, 24, [0; 4]);
    assert_eq!(at(&pixels, 110, 24), [0; 4]);
}

#[test]
fn inactive_rings_add_neither_upload_bytes_nor_pixels() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    for (x, ring_width, ring_color) in [(16.0, 0.0, BLUE), (48.0, 4.0, BLUE.modulate_alpha(0.0))] {
        let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
            decoration.ring_width = ring_width;
            decoration.ring_offset = 2.0;
            decoration.ring_color = ring_color;
        }));
        list.push_quad(
            Rect::new(x, 16.0, 16.0, 16.0),
            GREEN,
            fret_render::BorderWidths::default(),
            1.0,
            fret_render::QuadPaint::default().with(|paint| {
                paint.border_color = Color::TRANSPARENT;
                paint.corners = Corners::default();
                paint.decoration = Some(decoration);
            }),
        );
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.quad_instances, stats.draw_calls), (2, 1));
    assert_eq!(stats.instance_upload_bytes, 2 * 64);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    for x in [16, 48] {
        assert_eq!(at(&pixels, x, 24), [0, 255, 0, 255]);
        for gap in 1..=7 {
            assert_eq!(at(&pixels, x - gap, 24), [0; 4]);
        }
    }
}

#[test]
fn offset_shadow_preserves_its_tint_and_the_last_clipped_pixel_without_contact() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let shadow = |list: &mut DrawList, bounds, offset, blur, spread, inset| {
        let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
            decoration.shadows = [BoxShadow::new(
                offset,
                blur,
                spread,
                BLUE.modulate_alpha(0.5),
                inset,
            )]
            .into_iter()
            .collect();
        }));
        list.push_quad(
            bounds,
            Color::WHITE,
            fret_render::BorderWidths::default(),
            1.0,
            fret_render::QuadPaint::default().with(|paint| {
                paint.border_color = Color::TRANSPARENT;
                paint.corners = Corners::default();
                paint.decoration = Some(decoration);
            }),
        );
    };
    shadow(
        &mut list,
        Rect::new(16.0, 32.0, 16.0, 16.0),
        [10.0, 6.0],
        2.0,
        2.0,
        false,
    );
    shadow(
        &mut list,
        Rect::new(64.0, 16.0, 24.0, 24.0),
        [2.0, 1.0],
        2.0,
        3.0,
        true,
    );
    // The entire clip lies beyond the shifted caster's left edge at x = 73.75.
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        73.0, 90.0, 0.625, 12.0,
    ))));
    shadow(
        &mut list,
        Rect::new(96.0, 88.0, 16.0, 16.0),
        [-22.0, 0.0],
        0.0,
        0.25,
        false,
    );
    list.push(DrawCmd::PopClip);
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.quad_instances, stats.draw_calls), (3, 1));
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 14, 39), [0; 4]);
    assert_pixel_near(&pixels, 15, 39, [0; 4]);
    assert_eq!(at(&pixels, 23, 39), [255; 4]);
    let [red, green, blue, alpha] = at(&pixels, 40, 49);
    assert_eq!((red, green), (0, 0));
    assert!(blue == alpha && blue > 100);
    assert!((1..alpha).contains(&at(&pixels, 46, 49)[3]));
    let [red, green, blue, alpha] = at(&pixels, 64, 28);
    assert!(red < 155 && red == green && blue == 255 && alpha == 255);
    assert_eq!(at(&pixels, 63, 28), [0; 4]);
    assert_pixel_near(&pixels, 73, 96, [0, 0, 32, 32]);
    assert_eq!(at(&pixels, 74, 96), [0; 4]);
}

#[test]
fn inset_shadow_only_tints_the_covered_interior_of_a_translucent_border() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    // Keep the vertical edges fractional to exercise both partial-coverage bands.
    list.push_transform(Affine2d::from_cols([1.0, 1.0 / 32.0], [0.0, 1.0], [0.0; 2]).matrix());
    let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.background_clip = BackgroundClip::PaddingBox;
        decoration.shadows = [BoxShadow::default()
            .with_offset([16.0, 0.0])
            .with_blur(1.0)
            .with_color(BLUE.modulate_alpha(0.5))
            .with_inset(true)]
        .into_iter()
        .collect();
    }));
    list.push_quad(
        Rect::new(16.25, 16.0, 40.0, 32.0),
        GREEN,
        fret_render::BorderWidths([4.25, 4.0, 4.0, 4.0]),
        1.0,
        fret_render::QuadPaint::default().with(|paint| {
            paint.border_color = RED.modulate_alpha(0.5);
            paint.corners = Corners::all(6.0);
            paint.decoration = Some(decoration);
        }),
    );
    list.push(DrawCmd::PopTransform);
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 15, 32), [0; 4]);
    assert_pixel_near(&pixels, 16, 32, [96, 0, 0, 96]);
    assert_pixel_near(&pixels, 19, 32, [128, 0, 0, 128]);
    // The inner edge splits this pixel equally between border and shadowed fill.
    assert_pixel_near(&pixels, 20, 32, [64, 64, 64, 191]);
    assert_pixel_near(&pixels, 21, 32, [0, 128, 128, 255]);
    assert_pixel_near(&pixels, 40, 32, [0, 255, 0, 255]);
}

fn assert_pixel_near(pixels: &[[u8; 4]], x: u32, y: u32, expected: [u8; 4]) {
    let actual = at(pixels, x, y);
    assert!(
        actual
            .into_iter()
            .zip(expected)
            .all(|(actual, target)| actual.abs_diff(target) <= 1),
        "pixel ({x}, {y}) was {actual:?}, expected {expected:?}"
    );
}

#[test]
fn invalid_quad_bounds_and_shadow_parameters_do_not_corrupt_the_frame() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    for bounds in [
        Rect::new(f32::NAN, 0.0, 127.0, 127.0),
        Rect::new(0.0, f32::NAN, 127.0, 127.0),
        Rect::new(0.0, 0.0, f32::NAN, 127.0),
        Rect::new(0.0, 0.0, 127.0, f32::NAN),
    ] {
        list.push(quad(bounds, RED));
    }
    let shadow = |list: &mut DrawList, x, y, blur, opacity, fill| {
        let decoration = add_shadow(list, blur, false);
        list.push_quad(
            Rect::new(x, y, 20.0, 20.0),
            fill,
            fret_render::BorderWidths::default(),
            opacity,
            fret_render::QuadPaint::default().with(|paint| {
                paint.border_color = Color::TRANSPARENT;
                paint.corners = Corners::all(2.0);
                paint.decoration = Some(decoration);
            }),
        )
    };
    for (x, blur) in [
        (12.0, f32::NAN),
        (44.0, f32::INFINITY),
        (76.0, f32::NEG_INFINITY),
    ] {
        shadow(&mut list, x, 12.0, blur, 1.0, BLUE);
    }
    for (x, opacity) in [(12.0, 1.0), (44.0, 4.0), (76.0, -1.0), (104.0, f32::NAN)] {
        shadow(&mut list, x, 68.0, 3.0, opacity, Color::TRANSPARENT);
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.quad_instances, 7);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    for x in [12, 44, 76] {
        assert_eq!(at(&pixels, x + 10, 22), [0, 0, 255, 255]);
        assert_eq!(at(&pixels, x - 2, 22), [0; 4]);
    }
    assert!((110..=128).contains(&at(&pixels, 22, 78)[3]));
    assert_eq!(at(&pixels, 54, 78), at(&pixels, 22, 78));
    assert_eq!(at(&pixels, 86, 78), [0; 4]);
    assert_eq!(at(&pixels, 114, 78), [0; 4]);
}

#[test]
fn crisp_edges_disables_sdf_and_clip_aa_fringes_matching_cpu() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{ClipBox, DamageRegion, font_resolver};
    use fret_wgpu::PrepareConfig;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);

    let mut list = DrawList::new();
    // Rounded card with border and a rounded clip child.
    let mut paint = QuadPaint::default();
    paint.corners = Corners::all(12.0);
    paint.border_color = BLUE;
    list.push_quad(
        Rect::new(8.0, 8.0, 48.0, 48.0),
        RED,
        BorderWidths::all(4.0),
        1.0,
        paint,
    );
    list.push(DrawCmd::PushClip(fret_render::ClipShape::Box(
        ClipBox::new(Rect::new(68.0, 8.0, 48.0, 48.0), Corners::all(14.0)),
    )));
    list.push_quad(
        Rect::new(68.0, 8.0, 48.0, 48.0),
        GREEN,
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );
    list.push(DrawCmd::PopClip);

    // Smooth mode produces fractional AA fringes along rounded corners.
    renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            SURFACE,
            PrepareConfig::new().with_crisp_edges(false),
        )
        .unwrap();
    let smooth_gpu = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (target, None),
    );
    let smooth_fringes = smooth_gpu
        .iter()
        .filter(|px| px[3] > 0 && px[3] < 255)
        .count();
    assert!(
        smooth_fringes > 16,
        "smooth mode should produce AA fringe pixels, got {smooth_fringes}"
    );

    // Crisp mode snaps all SDF & clip coverages to binary 0/255 with zero intermediate fringes.
    renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            SURFACE,
            PrepareConfig::new().with_crisp_edges(true),
        )
        .unwrap();
    let crisp_gpu = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (target, None),
    );
    let crisp_fringes = crisp_gpu
        .iter()
        .filter(|px| px[3] > 0 && px[3] < 255)
        .count();
    assert_eq!(
        crisp_fringes, 0,
        "crisp_edges GPU render must have zero semi-transparent AA fringe pixels"
    );

    // CPU renderer with set_crisp_edges(true) matches GPU crisp pixels exactly.
    let mut cpu_renderer = CpuUiRenderer::new();
    cpu_renderer.set_crisp_edges(true);
    let side = SIDE as usize;
    let mut cpu_pixels = vec![0u8; side * side * 4];
    cpu_renderer
        .render(
            &list,
            CpuTarget::new(
                &mut cpu_pixels,
                SIDE,
                SIDE,
                side * 4,
                CpuPixelFormat::Rgba8Srgb,
                1.0,
            ),
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
    let cpu_fringes = cpu_pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] > 0 && px[3] < 255)
        .count();
    assert_eq!(
        cpu_fringes, 0,
        "crisp_edges CPU render must have zero semi-transparent AA fringe pixels"
    );
    let mismatches = crisp_gpu
        .iter()
        .zip(cpu_pixels.as_chunks::<4>().0.iter())
        .filter(|(g, c)| g != c)
        .count();
    assert_eq!(
        mismatches, 0,
        "crisp_edges GPU and CPU renders must match pixel-for-pixel (mismatches={mismatches})"
    );
}

#[test]
fn pixel_crisp_bitmap_gpu_replay_without_resolver_and_coverage_isolation() {
    use fret_render::{
        BitmapAtlasPage, FontResolver, FontScope, FontSource, GlyphKey, GridBitmapFontDesc,
        PositionedGlyph, TextRenderMode, compile_grid_bitmap_font_sfnt, font_resolver,
    };
    use fret_wgpu::PrepareConfig;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);

    let mut pixels = vec![0u8; 8 * 8 * 4];
    for y in 0..8usize {
        for x in 0..8usize {
            let i = (y * 8 + x) * 4;
            let on = (x + y) % 2 == 0;
            pixels[i..i + 4].copy_from_slice(if on {
                &[255, 255, 255, 255]
            } else {
                &[0, 0, 0, 0]
            });
        }
    }
    let page = BitmapAtlasPage::new(8, 8, &pixels);
    let font_bytes =
        compile_grid_bitmap_font_sfnt(&GridBitmapFontDesc::new("GpuChecker", page, [8, 8], "A", 7))
            .expect("grid bitmap font should compile");

    struct GridFont(Vec<u8>);
    impl FontResolver for GridFont {
        fn resolve_font(&self, _: u32) -> Option<FontSource<'_>> {
            Some(FontSource::new(&self.0, 0, &[], false, None))
        }
        fn resolve_font_key(&self, _: u32) -> Option<fret_render::FontInstanceKey> {
            Some(fret_render::FontInstanceKey::from_font_source(
                &FontSource::new(&self.0, 0, &[], false, None),
            ))
        }
    }
    let fonts = GridFont(font_bytes);
    let no_fonts = font_resolver(|_| None);
    let crisp_mode = TextRenderMode::PixelCrisp {
        base_ppem: 0,
        world_aa: false,
    };

    let mut list = DrawList::new();
    list.set_font_scope(FontScope::new(91, 1));
    list.push_glyph_run(
        &[PositionedGlyph {
            key: GlyphKey {
                font_id: 1,
                glyph_id: 1,
                size_px_q4: 16 * 16,
            },
            x: 12.0,
            y: 28.0,
        }],
        Color::WHITE,
    );

    // 1. Warm GPU atlas in PixelCrisp mode with resolver.
    let warm = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            SURFACE,
            PrepareConfig::new()
                .with_fonts(&fonts)
                .with_text_render_mode(crisp_mode),
        )
        .unwrap();
    assert!(
        warm.atlas_uploads > 0,
        "cold PixelCrisp prepare must upload"
    );
    let _ = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (target, None),
    );

    // 2. Cached-only replay WITHOUT a font resolver (both omitted and empty resolver)
    // must hit memoized strike + atlas.
    let replay_cached_only = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            SURFACE,
            PrepareConfig::new().with_text_render_mode(crisp_mode),
        )
        .unwrap();
    assert_eq!(
        replay_cached_only.atlas_uploads, 0,
        "cached-only PixelCrisp replay should hit warm atlas"
    );
    let replay = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            SURFACE,
            PrepareConfig::new()
                .with_fonts(&no_fonts)
                .with_text_render_mode(crisp_mode),
        )
        .unwrap();
    assert_eq!(
        replay.atlas_uploads, 0,
        "resolver-free PixelCrisp replay should hit warm atlas"
    );

    // 3. Switching the exact same glyph to Coverage must isolate its cache slot (separate upload).
    let cov = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            SURFACE,
            PrepareConfig::new()
                .with_fonts(&fonts)
                .with_text_render_mode(TextRenderMode::Coverage),
        )
        .unwrap();
    assert!(
        cov.atlas_uploads > 0,
        "Coverage must not reuse PixelCrisp atlas entry for the same bitmap glyph"
    );

    // 4. Switching back to PixelCrisp without resolver still hits cleanly.
    let back = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            SURFACE,
            PrepareConfig::new()
                .with_fonts(&no_fonts)
                .with_text_render_mode(crisp_mode),
        )
        .unwrap();
    assert_eq!(back.atlas_uploads, 0);
}
