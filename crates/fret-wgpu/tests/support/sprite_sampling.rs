use super::gpu_harness::{capture_parity_artifacts, channel_deltas};
use fret_render::{
    AxisStretchMode, BorderColors, BorderWidths, Color, DamageRegion, DrawCmd, DrawList,
    NineSliceInsets, NineSliceStyle, QuadDecoration, QuadPaint, Rect, SpriteRadialFill, TextureFit,
    TextureId, TexturePaint, TextureSampling, UiSurface, UvRect, font_resolver,
    map_sprite_local_to_uv,
};
use fret_wgpu::{TextureSamplerDesc, UiPassState, WgpuUiRenderer, ortho_projection};

use super::{
    FORMAT, SIDE, SURFACE, TARGET, assert_no_upload, at, external, headless_gpu, projection, put,
    render_pixels, sprite, texture, texture_desc,
};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255; 4];

// Force the root draws (including layer composites) through fs_main during prepare.
// Clear calibration before recording so the output uniforms match the simple run.
fn force_full_root(state: &mut UiPassState) {
    state.set_surface_calibration(fret_render::SurfaceMapping::new(
        [SIDE as f32; 2],
        Rect::new(0., 0., SIDE as f32, SIDE as f32),
        1.,
        1.,
        [0.; 4],
    ));
}

#[test]
fn simple_images_match_full_shaders_and_pixel_aligned_cpu_output() {
    use super::{gpu_harness::capture_artifact, read_layers};
    use fret_cpu::{CpuTexture, CpuUiRenderer};
    use fret_render::{AlphaMode, BlendMode, ClipShape, ColorTransfer};
    use fret_wgpu::{
        ExternalTextureDesc, GpuStartupObserver, PipelineInfo, PrepareConfig, debug_labels,
    };

    #[derive(Debug, Default)]
    struct Trace(std::sync::Mutex<Vec<PipelineInfo>>);
    impl GpuStartupObserver for Trace {
        fn renderer_started(&self) {}
        fn submit_started(&self) {}
        fn submit_finished(&self) {}
        fn pipeline_started(&self, info: PipelineInfo) {
            self.0.lock().unwrap().push(info);
        }
    }

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut cpu = CpuUiRenderer::new();
    let id = TextureId(1);
    // Eligibility checks the backing mip count. Both shader views expose only mip 0.
    let atlases = [1, 2].map(|mip_level_count| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Image parity base mip"),
            size: wgpu::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    });
    let texels = [RED, GREEN, BLUE, WHITE];
    for atlas in &atlases {
        put(&queue, atlas, texels.as_flattened());
    }
    cpu.register_texture(
        id,
        CpuTexture::from_rgba8(2, 2, texels.as_flattened()).unwrap(),
    );
    let srgb = TARGET.with_color_format(FORMAT.add_srgb_suffix());
    let mut render_pair = |list: &DrawList, target, transfer, alpha, layer_pipeline| {
        [false, true].map(|full| {
            // Start cold so the observer sees the selected entry on each attachment.
            renderer.prune_unused_pipelines();
            let trace = Trace::default();
            let desc = ExternalTextureDesc::from_texture_view(
                &atlases[usize::from(full)],
                &wgpu::TextureViewDescriptor {
                    mip_level_count: Some(1),
                    ..Default::default()
                },
                ColorTransfer::Linear,
                alpha,
                TextureSamplerDesc::LINEAR,
            );
            renderer.register_external_texture(id, desc).unwrap();
            let mut state = renderer.create_pass_state();
            state.set_target_encoding(transfer);
            if full {
                force_full_root(&mut state);
            }
            renderer
                .prepare_with(
                    &mut state,
                    &queue,
                    list,
                    target,
                    SURFACE,
                    PrepareConfig::new().with_startup_observer(&trace),
                )
                .unwrap();
            let pipelines = trace.0.into_inner().unwrap();
            let entry = if full {
                "fs_main"
            } else {
                "fs_external_simple"
            };
            for (attachment, label) in [
                (target, debug_labels::PIPELINE_EXTERNAL),
                (target, debug_labels::PIPELINE_SPRITE),
                (renderer.isolated_layer_target().unwrap(), layer_pipeline),
            ] {
                let expected = if full {
                    label
                } else {
                    debug_labels::PIPELINE_SIMPLE_EXTERNAL
                };
                assert!(
                    pipelines
                        .iter()
                        .any(|p| p.target() == attachment && p.label() == expected),
                    "{attachment:?} {expected:?} {pipelines:?}"
                );
            }
            assert!(
                pipelines.iter().all(|p| p.fragment_entry() == entry),
                "{pipelines:?}"
            );
            state.clear_surface_calibration();
            read_layers::<[u8; 4]>(&device, &queue, &renderer, &mut state, target)
        })
    };
    let mut list = DrawList::new();
    let nearest = TexturePaint::default().with(|p| p.sampling = TextureSampling::Nearest);
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        9., 4., 103., 56.,
    ))));
    list.push_external_texture_paint(
        Rect::new(0., 0., 64., 64.),
        id,
        UvRect::FULL,
        Color::WHITE,
        nearest,
    );
    list.push_sprite(
        Rect::new(60., 0., 64., 64.),
        id,
        UvRect::FULL,
        Color::WHITE,
        nearest,
    );
    list.push(DrawCmd::PopClip);
    for (width, height) in [(100., 48.), (101., 49.)] {
        let mut list = list.clone();
        let bounds = Rect::new(12., 70., width, height);
        list.push(DrawCmd::PushLayer {
            bounds,
            opacity: 1.,
            blend_mode: BlendMode::SrcOver,
            effect: None,
        });
        list.push_sprite(bounds, id, UvRect::FULL, Color::WHITE, nearest);
        list.push(DrawCmd::PopLayer);
        let [actual, full] = render_pair(
            &list,
            srgb,
            ColorTransfer::Linear,
            AlphaMode::Straight,
            debug_labels::PIPELINE_SPRITE,
        );
        let reference = render_cpu(&mut cpu, &list, 1.);
        write_diff(&format!("simple-images-{width}"), &actual, &reference);
        for (i, (&gpu, &cpu)) in actual.iter().zip(&reference).enumerate() {
            let (x, y) = (i as u32 % SIDE, i as u32 / SIDE);
            assert_eq!(gpu, full[i], "full shader at {x},{y}");
            // With odd extents a pixel center can land exactly on the texel boundary.
            // GPU interpolation can round either way there, even in the full shader.
            let dx = x as f32 + 0.5 - bounds.x;
            let dy = y as f32 + 0.5 - bounds.y;
            let tie = (0.0..width).contains(&dx)
                && (0.0..height).contains(&dy)
                && (dx == width * 0.5 || dy == height * 0.5);
            if !tie {
                assert_eq!(gpu, cpu, "CPU at {x},{y}");
            }
        }
    }

    // Overlap, fractional alpha, non-black transparent borders, reversed atlas UVs,
    // and a cropped translucent layer exercise the paths that differ from a sprite.
    let bounds = Rect::new(12., 70., 101., 49.);
    let uv = UvRect {
        u0: 0.93,
        v0: 0.05,
        u1: 0.1,
        v1: 0.91,
    };
    let tint = Color::from_linear(0.85, 0.48, 0.66, 0.73);
    let mut list = DrawList::new();
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        7.25, 5.5, 110., 113.,
    ))));
    list.push_external_texture(
        Rect::new(0., 0., 80., 78.),
        id,
        UvRect::FULL,
        tint,
        Default::default(),
    );
    list.push_sprite(
        Rect::new(50., 0., 74., 91.),
        id,
        uv,
        tint,
        Default::default(),
    );
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PushLayer {
        bounds,
        opacity: 0.75,
        blend_mode: BlendMode::SrcOver,
        effect: None,
    });
    list.push_external_texture(bounds, id, uv, tint, Default::default());
    list.push(DrawCmd::PopLayer);
    for alpha in [AlphaMode::Straight, AlphaMode::Premultiplied] {
        let transparent = if alpha == AlphaMode::Straight {
            [128, 255, 23, 0]
        } else {
            [0; 4]
        };
        for atlas in &atlases {
            put(
                &queue,
                atlas,
                [RED, transparent, [44, 85, 94, 118], WHITE].as_flattened(),
            );
        }
        for (target, transfer) in [
            (TARGET, ColorTransfer::Linear),
            (TARGET, ColorTransfer::Srgb),
            (srgb, ColorTransfer::Linear),
        ] {
            let [simple, full] = render_pair(
                &list,
                target,
                transfer,
                alpha,
                debug_labels::PIPELINE_EXTERNAL,
            );
            let name = format!("{alpha:?}-{:?}-{transfer:?}", target.color_format());
            capture_artifact(&format!("{name}.png"), [SIDE; 2], &simple);
            assert_eq!(
                simple.iter().zip(&full).filter(|(a, b)| a != b).count(),
                0,
                "{name}"
            );
        }
    }
}

#[test]
fn simple_images_switch_around_a_rounded_batch_without_reordering() {
    use super::{
        gpu_harness::{capture_artifact, read_pixels},
        record_pixels,
    };
    use fret_render::Corners;
    use fret_wgpu::UiRenderPass;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let image = texture(
        &device,
        1,
        1,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    put(&queue, &image, &WHITE);
    let id = TextureId(7);
    renderer
        .register_external_texture(id, texture_desc(&image))
        .unwrap();
    let mut list = DrawList::new();
    // Axis-aligned scaling separates the batches without changing their texture or
    // DrawPipeline. The rounded middle draw must switch shaders in both directions.
    list.push_external_texture(
        Rect::new(8., 8., 96., 96.),
        id,
        UvRect::FULL,
        super::RED,
        Corners::default(),
    );
    let mut scale = super::IDENTITY;
    scale[0][0] = 2.;
    scale[1][1] = 2.;
    list.push_transform(scale);
    list.push_external_texture(
        Rect::new(12., 12., 40., 40.),
        id,
        UvRect::FULL,
        super::GREEN,
        Corners::all(12.),
    );
    list.push(DrawCmd::PopTransform);
    list.push_external_texture(
        Rect::new(56., 56., 64., 64.),
        id,
        UvRect::FULL,
        super::BLUE,
        Corners::default(),
    );

    let mut render = |full| {
        let mut state = renderer.create_pass_state();
        if full {
            force_full_root(&mut state);
        }
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap();
        state.clear_surface_calibration();
        let mut encoder = device.create_command_encoder(&Default::default());
        let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
            let mut ui = UiRenderPass::new(pass, [SIDE; 2]);
            renderer.render_screen(&state, &mut ui).unwrap();
            let stats = ui.stats();
            assert_eq!(stats.draw_calls, 3);
            assert_eq!(stats.bind_group_updates[1], 1);
            assert_eq!(stats.pipeline_updates, if full { 1 } else { 3 });
        });
        read_pixels::<[u8; 4]>(&device, queue.submit([encoder.finish()]), &readback)
    };
    let mixed = render(false);
    let full = render(true);
    capture_artifact("simple-images-overlap.png", [SIDE; 2], &mixed);
    assert_eq!(at(&mixed, 25, 25), RED);
    assert_eq!(at(&mixed, 48, 48), GREEN);
    assert_eq!(at(&mixed, 64, 64), BLUE);
    for (i, (actual, expected)) in mixed.iter().zip(full).enumerate() {
        assert_eq!(*actual, expected, "pixel {i}");
    }
}

#[test]
fn simple_images_follow_sampler_replacements_without_repreparing() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let atlas = texture(
        &device,
        2,
        1,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    put(&queue, &atlas, [RED, GREEN].as_flattened());
    let id = TextureId(7);
    renderer
        .register_external_texture(id, texture_desc(&atlas))
        .unwrap();
    let mut list = DrawList::new();
    let uv = UvRect {
        u0: 1.,
        u1: 2.,
        ..UvRect::FULL
    };
    for (i, push) in [DrawList::push_external_texture_paint, DrawList::push_sprite]
        .into_iter()
        .enumerate()
    {
        push(
            &mut list,
            Rect::new(0., i as f32 * 8., 2., 8.),
            id,
            uv,
            Color::WHITE,
            Default::default(),
        );
    }
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    for (mode, expected) in [
        (wgpu::AddressMode::Repeat, RED),
        (wgpu::AddressMode::ClampToEdge, GREEN),
    ] {
        let desc = texture_desc(&atlas).with(|desc| desc.sampler.address_mode_u = mode);
        assert!(renderer.update_external_texture(id, desc).unwrap());
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (TARGET, None),
        );
        for y in [4, 12] {
            assert_eq!(at(&pixels, 0, y), expected);
            assert_eq!(at(&pixels, 1, y), GREEN);
        }
    }
}

#[test]
fn registered_nearest_clamps_fractional_and_reversed_uvs_at_base_level() {
    use fret_cpu::{CpuSampler, CpuTexture, CpuTextureFilter, CpuUiRenderer};

    let (adapter, device, queue) = headless_gpu();
    let mut gpu = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut cpu = CpuUiRenderer::new();
    let id = TextureId(1);
    let base = [
        WHITE,
        RED,
        GREEN,
        BLUE,
        [255, 0, 255, 255],
        [0, 255, 255, 255],
        [255, 255, 0, 255],
        WHITE,
    ];
    let coarse = [WHITE; 4];
    let base_bytes = base.as_flattened();
    cpu.register_texture(
        id,
        CpuTexture::from_rgba8(8, 1, base_bytes)
            .unwrap()
            .with_sampler(CpuSampler::default().with_filter(CpuTextureFilter::Nearest)),
    );
    let mut list = DrawList::new();
    for (row, draw) in [DrawList::push_sprite, DrawList::push_external_texture_paint]
        .into_iter()
        .enumerate()
    {
        for (col, (u0, u1)) in [(0.2, 0.8), (0.8, 0.2)].into_iter().enumerate() {
            draw(
                &mut list,
                Rect::new(8.0 + 16.0 * col as f32, 8.0 + 16.0 * row as f32, 8.0, 4.0),
                id,
                UvRect {
                    u0,
                    u1,
                    ..UvRect::FULL
                },
                Color::WHITE,
                TexturePaint::default(),
            );
        }
    }
    let expected = render_cpu(&mut cpu, &list, 1.0);
    for y in [9, 25] {
        for (x, texel) in [1, 2, 3, 3, 4, 4, 5, 6].into_iter().enumerate() {
            assert_eq!(at(&expected, 8 + x as u32, y), base[texel]);
            assert_eq!(at(&expected, 31 - x as u32, y), base[texel]);
        }
    }
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    let mut state = gpu.create_pass_state();
    for levels in [&[base_bytes][..], &[base_bytes, coarse.as_flattened()]] {
        gpu.register_external_texture(
            id,
            fret_wgpu::upload_srgb_sprite(
                &device,
                &queue,
                None,
                [8, 1],
                levels,
                TextureSamplerDesc::default(),
            )
            .unwrap(),
        )
        .unwrap();
        gpu.prepare(&mut state, &queue, &list, target, SURFACE)
            .unwrap();
        let actual = render_pixels(
            &device,
            &queue,
            &gpu,
            &state,
            [projection()],
            (target, None),
        );
        write_diff(
            &format!("registered-nearest-{}-mip", levels.len()),
            &actual,
            &expected,
        );
        assert!(actual == expected, "{} mip level(s)", levels.len());
    }
}

#[test]
fn fitted_sprite_and_background_match_cpu_at_half_open_pixel_centers() {
    use fret_cpu::{CpuTexture, CpuUiRenderer};
    use fret_render::{BgImageRomTemplate, PaintInkRef, PaintTemplateId, PaintThemeContextId};

    let (adapter, device, queue) = headless_gpu();
    let mut gpu = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut cpu = CpuUiRenderer::new();
    for width in [1, 2] {
        let atlas = texture(
            &device,
            width,
            1,
            FORMAT,
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let texels = [255; 8];
        let texels = &texels[..width as usize * 4];
        put(&queue, &atlas, texels);
        let id = TextureId(width);
        gpu.register_external_texture(id, texture_desc(&atlas))
            .unwrap();
        cpu.register_texture(id, CpuTexture::from_rgba8(width, 1, texels).unwrap());
    }
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    let mut state = gpu.create_pass_state();
    for (dpi, cases) in [
        (
            1.0,
            &[
                (10, 1, 1, 4..5, 4..5),
                (11, 1, 2, 4..6, 4..6),
                (11, 1, 1, 5..6, 5..6),
                (10, 1, 2, 4..6, 4..6),
            ][..],
        ),
        (1.5, &[(16, 3, 1, 7..9, 6..9), (13, 3, 2, 5..8, 3..9)][..]),
    ] {
        let logical = SIDE as f32 / dpi;
        let surface = UiSurface::Offscreen {
            width: logical,
            height: logical,
            scale_factor: dpi,
        };
        let mut list = DrawList::new();
        let mut rows = Vec::new();
        for (row, (width, height, source, down, contain)) in cases.iter().enumerate() {
            for (column, (fit, expected)) in [
                (TextureFit::ScaleDown, down),
                (TextureFit::Contain, contain),
            ]
            .into_iter()
            .enumerate()
            {
                let x = 8 + column as u32 * 32;
                let y = 8 + row as u32 * 16;
                let bounds = |top| {
                    Rect::new(
                        x as f32 / dpi,
                        top as f32 / dpi,
                        *width as f32 / dpi,
                        *height as f32 / dpi,
                    )
                };
                list.push_fitted_sprite(
                    bounds(y),
                    TextureId(*source),
                    UvRect::FULL,
                    Color::WHITE,
                    Default::default(),
                    fit,
                );
                let bg = list
                    .paint_payloads_mut()
                    .resolve_bg_image(
                        PaintTemplateId((row * 2 + column) as u32),
                        PaintThemeContextId(0),
                        &BgImageRomTemplate::new(
                            *source,
                            PaintInkRef::new(0),
                            fit as u8,
                            0,
                            0,
                            0,
                            [0.0; 4],
                        ),
                        |_, _| [1.0; 4],
                    )
                    .unwrap();
                assert!(list.push_bg_image(bounds(y + 6), bg, Default::default(), 1.0, false));
                rows.push((x, y + *height / 2, *width, expected));
            }
        }
        gpu.prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        let pixels = render_pixels(
            &device,
            &queue,
            &gpu,
            &state,
            [ortho_projection(logical, logical)],
            (target, None),
        );
        let software = render_cpu(&mut cpu, &list, dpi);
        for (x, y, width, expected) in rows {
            for pixels in [pixels.as_slice(), software.as_slice()] {
                for y in [y, y + 6] {
                    for col in 0..width {
                        assert_eq!(
                            at(pixels, x + col, y),
                            if expected.contains(&col) {
                                WHITE
                            } else {
                                [0; 4]
                            },
                            "{dpi}× pixel ({}, {y})",
                            x + col
                        );
                    }
                }
            }
        }
        write_diff(&format!("fitted-images-{dpi}"), &pixels, &software);
    }
}

#[test]
fn nearest_repeat_and_mirror_repeat_match_cpu_for_both_image_draws() {
    use fret_cpu::{CpuSampler, CpuTexture, CpuTextureAddress, CpuUiRenderer};

    let (adapter, device, queue) = headless_gpu();
    let mut gpu = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut cpu = CpuUiRenderer::new();
    let id = TextureId(1);
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    let mut state = gpu.create_pass_state();
    let mut list = DrawList::new();
    let nearest = TexturePaint::default().with(|paint| paint.sampling = TextureSampling::Nearest);
    let axes = [
        (0.0, 2.0),
        (-1.0, 1.0),
        (2.0, 0.0),
        (0.75, 0.25),
        (-2.666_666_7, -2.666_666_7),
        (2.666_666_7, 2.666_666_7),
    ];
    for (row, draw) in [DrawList::push_sprite, DrawList::push_external_texture_paint]
        .into_iter()
        .enumerate()
    {
        for (column, (u0, u1)) in axes.into_iter().enumerate() {
            draw(
                &mut list,
                Rect::new(
                    4.0 + 20.0 * column as f32,
                    4.0 + 24.0 * row as f32,
                    16.0,
                    16.0,
                ),
                id,
                UvRect {
                    u0,
                    u1,
                    ..UvRect::FULL
                },
                Color::WHITE,
                nearest,
            );
        }
        // With a three-texel image, the midpoint falls on opposite sides of a repeat seam
        // for `a + t * (b - a)` and the weighted interpolation used by WGSL.
        draw(
            &mut list,
            Rect::new(8.0, 62.0 + 4.0 * row as f32, 1.0, 1.0),
            id,
            UvRect {
                u0: -5.0 / 3.0,
                ..UvRect::FULL
            },
            Color::WHITE,
            nearest,
        );
    }
    let colors = [
        RED,
        GREEN,
        BLUE,
        WHITE,
        [255, 255, 0, 255],
        [0, 255, 255, 255],
    ];
    for width in [3, 4, 5, 6] {
        let atlas = texture(
            &device,
            width,
            1,
            FORMAT,
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let texels = colors[..width as usize].as_flattened();
        put(&queue, &atlas, texels);
        for (address, cpu_address) in [
            (wgpu::AddressMode::Repeat, CpuTextureAddress::Repeat),
            (
                wgpu::AddressMode::MirrorRepeat,
                CpuTextureAddress::MirrorRepeat,
            ),
        ] {
            gpu.register_external_texture(
                id,
                texture_desc(&atlas).with(|desc| desc.sampler.address_mode_u = address),
            )
            .unwrap();
            cpu.register_texture(
                id,
                CpuTexture::from_rgba8(width, 1, texels)
                    .unwrap()
                    .with_sampler(
                        CpuSampler::default()
                            .with_address([cpu_address, CpuTextureAddress::ClampToEdge]),
                    ),
            );
            let stats = gpu
                .prepare(&mut state, &queue, &list, target, SURFACE)
                .unwrap();
            if width != 3 || cpu_address == CpuTextureAddress::MirrorRepeat {
                assert_no_upload(stats);
            }
            let pixels = render_pixels(
                &device,
                &queue,
                &gpu,
                &state,
                [projection()],
                (target, None),
            );
            let software = render_cpu(&mut cpu, &list, 1.0);
            if width == 3 {
                let expected = if address == wgpu::AddressMode::Repeat {
                    BLUE
                } else {
                    RED
                };
                for y in [62, 66] {
                    assert_eq!(at(&pixels, 8, y), expected, "{address:?} GPU y={y}");
                    assert_eq!(at(&software, 8, y), expected, "{address:?} CPU y={y}");
                }
            }
            for y in [12, 36] {
                if width == 3 {
                    assert_eq!(at(&pixels, 85, y), GREEN);
                    assert_eq!(at(&pixels, 105, y), BLUE);
                }
                if width == 4 {
                    assert_eq!(at(&pixels, 64, y), BLUE);
                    assert_eq!(at(&pixels, 79, y), GREEN);
                }
            }
            write_diff(&format!("nearest-{width}-{address:?}"), &pixels, &software);
            for (i, (gpu, cpu)) in pixels.iter().zip(&software).enumerate() {
                assert_eq!(
                    gpu,
                    cpu,
                    "width={width} {address:?}, ({}, {})",
                    i % SIDE as usize,
                    i / SIDE as usize
                );
            }
        }
    }
}

#[test]
fn partial_atlas_axes_clamp_each_mip_before_filtering() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let atlas = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Sub-atlas mip seam fixture"),
        size: wgpu::Extent3d {
            width: 8,
            height: 2,
            depth_or_array_layers: 1,
        },
        mip_level_count: 4,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for (level, red) in [255, 160, 64, 0].into_iter().enumerate() {
        let width = 8 >> level;
        let height = (2_u32 >> level).max(1);
        let pixels = (0..width * height)
            .map(|i| {
                if i % width < width / 2 {
                    [red, 0, 0, 255]
                } else {
                    GREEN
                }
            })
            .collect::<Vec<_>>();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level: level as u32,
                ..atlas.as_image_copy()
            },
            pixels.as_flattened(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    let id = TextureId(1);
    renderer
        .register_external_texture(
            id,
            texture_desc(&atlas).with(|desc| {
                desc.alpha = fret_render::AlphaMode::Premultiplied;
                desc.sampler.mipmap_filter = wgpu::MipmapFilterMode::Linear;
            }),
        )
        .unwrap();
    let mut list = DrawList::new();
    let mut reference = DrawList::new();
    let blend = 3.0_f32.log2().fract();
    // An 8x1 draw minifies vertically by 2x. Tiling V also exercises trilinear
    // sampling and a coarse mip whose only texel spans both tiles.
    for (row, draw) in [DrawList::push_sprite, DrawList::push_external_texture_paint]
        .into_iter()
        .enumerate()
    {
        for (column, (v1, red)) in [
            (1.0, 160.0),
            (1.5, 160.0 * (1.0 - blend) + 64.0 * blend),
            (4.0, 64.0),
        ]
        .into_iter()
        .enumerate()
        {
            let bounds = Rect::new(8.0 + column as f32 * 16.0, 8.0 + row as f32 * 8.0, 8.0, 1.0);
            draw(
                &mut list,
                bounds,
                id,
                UvRect {
                    u1: 0.5,
                    v1,
                    ..UvRect::FULL
                },
                Color::WHITE,
                TexturePaint::default(),
            );
            reference.push(super::quad(
                bounds,
                Color::from_linear(red / 255.0, 0.0, 0.0, 1.0),
            ));
        }
    }
    let mut state = renderer.create_pass_state();
    let target = TARGET.with_color_format(FORMAT.add_srgb_suffix());
    renderer
        .prepare(&mut state, &queue, &list, target, SURFACE)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (target, None),
    );
    let expected = render_cpu(&mut fret_cpu::CpuUiRenderer::new(), &reference, 1.0);
    write_diff("mip-atlas-clamp", &pixels, &expected);
    for (i, (&[r, g, b, a], &[red, _, _, alpha])) in pixels.iter().zip(&expected).enumerate() {
        assert!(
            r.abs_diff(red) <= 1 && [g, b, a] == [0, 0, alpha],
            "pixel {i}: {r}, {g}, {b}, {a}"
        );
    }
}

#[test]
fn straight_alpha_images_filter_premultiplied_texels_at_transparent_borders() {
    use fret_cpu::{CpuTexture, CpuUiRenderer};
    use fret_render::{BgImageRomTemplate, PaintInkRef, PaintTemplateId, PaintThemeContextId};

    let (adapter, device, queue) = headless_gpu();
    let mut gpu = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut cpu = CpuUiRenderer::new();
    let id = TextureId(1);
    let target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    let mut state = gpu.create_pass_state();
    let texels = [
        [255, 0, 0, 255],
        [0, 255, 0, 0],
        [0, 0, 255, 0],
        [255, 255, 0, 0],
    ];
    cpu.register_texture(
        id,
        CpuTexture::from_rgba8(2, 2, texels.as_flattened()).unwrap(),
    );
    let mut list = DrawList::new();
    list.push(super::quad(
        Rect::new(0.0, 0.0, SIDE as f32, SIDE as f32),
        Color::BLACK,
    ));
    let bounds = |y| Rect::new(4.0, y, 21.0, 21.0);
    list.push_sprite(
        bounds(4.0),
        id,
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    list.push_external_texture_paint(
        bounds(36.0),
        id,
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    let bg = list
        .paint_payloads_mut()
        .resolve_bg_image(
            PaintTemplateId(0),
            PaintThemeContextId(0),
            &BgImageRomTemplate::new(
                id.0,
                PaintInkRef::new(0),
                TextureFit::Fill as u8,
                0,
                0,
                0,
                [0.0; 4],
            ),
            |_, _| [1.0; 4],
        )
        .unwrap();
    assert!(list.push_bg_image(bounds(68.0), bg, Default::default(), 1.0, false));
    let software = render_cpu(&mut cpu, &list, 1.0);
    for (format, transfer) in [
        (FORMAT, fret_render::ColorTransfer::Srgb),
        (target.color_format(), fret_render::ColorTransfer::Linear),
    ] {
        let atlas = texture(
            &device,
            2,
            2,
            format,
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        put(&queue, &atlas, texels.as_flattened());
        gpu.register_external_texture(
            id,
            texture_desc(&atlas).with(|desc| desc.transfer = transfer),
        )
        .unwrap();
        gpu.prepare(&mut state, &queue, &list, target, SURFACE)
            .unwrap();
        let pixels = render_pixels(
            &device,
            &queue,
            &gpu,
            &state,
            [projection()],
            (target, None),
        );
        for y in [14, 46, 78] {
            let [r, g, b, a] = at(&pixels, 14, y);
            assert!(r.abs_diff(137) <= 1, "{format:?} at y={y}: {r}");
            assert_eq!([g, b, a], [0, 0, 255]);
        }
        write_diff(&format!("straight-alpha-{format:?}"), &pixels, &software);
        for (gpu, cpu) in pixels.iter().zip(&software) {
            assert!(gpu.iter().zip(cpu).all(|(a, b)| a.abs_diff(*b) <= 1));
        }
    }
}

fn render_cpu(
    cpu: &mut fret_cpu::CpuUiRenderer,
    list: &DrawList,
    scale_factor: f32,
) -> Vec<[u8; 4]> {
    use fret_cpu::{CpuPixelFormat, CpuTarget};

    let mut pixels = vec![[0_u8; 4]; (SIDE * SIDE) as usize];
    cpu.render(
        list,
        CpuTarget::new(
            pixels.as_flattened_mut(),
            SIDE,
            SIDE,
            SIDE as usize * 4,
            CpuPixelFormat::Rgba8Srgb,
            scale_factor,
        ),
        DamageRegion::FULL,
        &font_resolver(|_| None),
    )
    .unwrap();
    pixels
}

fn write_diff(name: &str, gpu: &[[u8; 4]], cpu: &[[u8; 4]]) {
    if std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR").is_some() {
        let diff: Vec<_> = gpu
            .iter()
            .zip(cpu)
            .map(|(a, b)| channel_deltas(*a, *b))
            .collect();
        capture_parity_artifacts([SIDE; 2], name, gpu, cpu, &diff);
    }
}

#[test]
fn rendering_hooks_match_cpu_and_gpu_at_atlas_edges_and_border_miters() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuTexture, CpuUiRenderer};
    use fret_wgpu::PassTargetKey;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
    let id = TextureId(1);
    let colors = [RED, GREEN, BLUE, WHITE];
    let texels: Vec<u8> = colors.into_iter().chain(colors).flatten().collect();
    let atlas = texture(
        &device,
        4,
        2,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    put(&queue, &atlas, &texels);
    renderer
        .register_external_texture(id, texture_desc(&atlas))
        .unwrap();

    let mut list = DrawList::new();
    let [left, right, top, bottom] = colors.map(|[r, g, b, a]| Color::from_srgb8(r, g, b, a));
    let decoration = list.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.border_colors = Some(BorderColors {
            left,
            right,
            top,
            bottom,
        });
    }));
    list.push_quad(
        Rect::new(12.0, 10.0, 104.0, 48.0),
        Color::from_srgb8(20, 24, 32, 255),
        BorderWidths([4.0, 8.0, 10.0, 6.0]),
        1.0,
        QuadPaint::default().with(|paint| paint.decoration = Some(decoration)),
    );
    // Reverse the fractional atlas range. The first and last texels overlap it only partly.
    let uv = UvRect {
        u0: 0.79,
        u1: 0.21,
        ..UvRect::FULL
    };
    let nearest = TexturePaint::default().with(|paint| paint.sampling = TextureSampling::Nearest);
    for (row, push) in [DrawList::push_sprite, DrawList::push_external_texture_paint]
        .into_iter()
        .enumerate()
    {
        let y = 66.0 + 22.0 * row as f32;
        push(
            &mut list,
            Rect::new(12.0, y, 32.0, 16.0),
            id,
            uv,
            Color::WHITE,
            TexturePaint::default(),
        );
        push(
            &mut list,
            Rect::new(48.0, y, 32.0, 16.0),
            id,
            uv,
            Color::WHITE,
            nearest,
        );
    }
    for bounds in [
        Rect::new(88.0, 66.0, 20.0, 16.0),
        Rect::new(110.0, 66.0, 2.0, 5.0),
    ] {
        list.push_fitted_sprite(
            bounds,
            id,
            UvRect::FULL,
            Color::WHITE,
            nearest,
            TextureFit::ScaleDown,
        );
    }
    let mut state = renderer.create_pass_state();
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

    let mut cpu = CpuUiRenderer::new();
    cpu.register_texture(id, CpuTexture::from_rgba8(4, 2, &texels).unwrap());
    let mut bytes = vec![0; gpu.len() * 4];
    cpu.render(
        &list,
        CpuTarget::new(
            &mut bytes,
            SIDE,
            SIDE,
            SIDE as usize * 4,
            CpuPixelFormat::Rgba8Srgb,
            1.0,
        ),
        DamageRegion::FULL,
        &font_resolver(|_| None),
    )
    .unwrap();
    let cpu = bytes.as_chunks::<4>().0;
    let diff: Vec<[u8; 4]> = gpu
        .iter()
        .zip(cpu)
        .map(|(a, b)| channel_deltas(*a, *b))
        .collect();
    capture_parity_artifacts([SIDE; 2], "render-hooks", &gpu, cpu, &diff);

    for ([x, y], color) in [
        ([13, 35], RED),
        ([112, 35], GREEN),
        ([64, 14], BLUE),
        ([64, 55], WHITE),
        ([13, 12], BLUE),
        ([48, 72], WHITE),
        ([79, 72], RED),
        ([48, 94], WHITE),
        ([79, 94], RED),
        ([88, 73], [0; 4]),
        ([96, 73], RED),
        ([110, 68], GREEN),
        ([111, 68], WHITE),
    ] {
        assert_eq!(at(&gpu, x, y), color, "({x}, {y})");
    }
    assert_ne!(at(&gpu, 12, 72), WHITE);
    assert_ne!(at(&gpu, 12, 94), WHITE);
    assert!(
        diff.iter().flatten().all(|&error| error <= 2),
        "largest channel delta {:?}",
        diff.iter().flatten().max()
    );
}

#[test]
fn straight_alpha_srgb_sprite_upload_filters_linear_premultiplied_texels() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let base = [200, 0, 0, 128, 0, 255, 0, 0];
    let mip = [0, 0, 255, 128];
    let texture = TextureId(1);
    let sampler = TextureSamplerDesc::LINEAR
        .with(|sampler| sampler.mipmap_filter = wgpu::MipmapFilterMode::Linear);
    renderer
        .register_external_texture(
            texture,
            fret_wgpu::upload_srgb_sprite(
                &device,
                &queue,
                Some("Straight-alpha fringe fixture"),
                [2, 1],
                &[&base, &mip],
                sampler,
            )
            .unwrap(),
        )
        .unwrap();
    let mut list = DrawList::new();
    list.push_sprite(
        Rect::new(0.0, 0.0, 9.0, 3.0),
        texture,
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    list.push_sprite(
        Rect::new(0.0, 8.0, 1.0, 1.0),
        texture,
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    list.push_sprite(
        Rect::new(0.0, 16.0, 2.0, 1.0),
        texture,
        UvRect {
            u1: 1.5,
            ..UvRect::FULL
        },
        Color::WHITE,
        Default::default(),
    );
    let mut state = renderer.create_pass_state();
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.sprite_instances, stats.draw_calls), (3, 1));
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    let [r, g, b, a] = at(&pixels, 4, 1);
    assert_eq!(
        (g, b, a),
        (0, 0, 64),
        "transparent green leaked: {r}/{g}/{b}/{a}"
    );
    let expected = (Color::from_srgb8(200, 0, 0, 128).r * 64.0).round() as u8;
    assert!(
        r.abs_diff(expected) <= 1,
        "linear-premultiplied midpoint was {r}, expected {expected}"
    );
    assert_eq!(at(&pixels, 8, 1), [0; 4]);
    let [r, g, b, a] = at(&pixels, 0, 8);
    assert_eq!((r, g, a), (0, 0, 128));
    assert!(b.abs_diff(128) <= 1, "linear premultiplied mip was {b}");
    let [r, g, b, a] = at(&pixels, 0, 16);
    assert_eq!(g, 0);
    assert!(
        (20..=26).contains(&r) && (71..=79).contains(&b) && (111..=118).contains(&a),
        "hardware trilinear blend was {r}/{g}/{b}/{a}"
    );
}

#[test]
fn sprite_fit_uses_atlas_region_extent_and_crops_cover_at_the_destination() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let atlas = texture(
        &device,
        12,
        8,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    let texels: [[u8; 4]; 96] = std::array::from_fn(|index| match (index % 12, index / 12) {
        (1, 2..=3) => RED,
        (2 | 3 | 5, 2..=3) => GREEN,
        (4, 2..=3) => BLUE,
        (6, 2..=3) => WHITE,
        _ => [255, 0, 255, 255],
    });
    put(&queue, &atlas, bytemuck::cast_slice(&texels));
    let id = TextureId(12);
    renderer
        .register_external_texture(
            id,
            texture_desc(&atlas).with(|desc| desc.sampler = TextureSamplerDesc::default()),
        )
        .unwrap();
    let uv = UvRect {
        u0: 1.0 / 12.0,
        v0: 0.25,
        u1: 7.0 / 12.0,
        v1: 0.5,
    };
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    for (x, fit) in [
        (10.0, TextureFit::Fill),
        (46.0, TextureFit::Contain),
        (82.0, TextureFit::Cover),
    ] {
        list.push_fitted_sprite(
            Rect::new(x, 14.0, 24.0, 24.0),
            id,
            uv,
            Color::WHITE,
            Default::default(),
            fit,
        );
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.sprite_instances, stats.draw_calls), (3, 1));
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 11, 15), RED);
    assert_eq!(at(&pixels, 32, 36), WHITE);
    assert_eq!(at(&pixels, 47, 21), [0; 4]);
    assert_eq!(at(&pixels, 47, 22), RED);
    assert_eq!(at(&pixels, 68, 29), WHITE);
    assert_eq!(at(&pixels, 68, 30), [0; 4]);
    assert_eq!(at(&pixels, 81, 14), [0; 4]);
    assert_eq!(at(&pixels, 82, 14), GREEN);
    assert_eq!(at(&pixels, 105, 37), BLUE);
    assert_eq!(at(&pixels, 106, 37), [0; 4]);
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );

    let replacement = texture(
        &device,
        8,
        8,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    put(&queue, &replacement, bytemuck::cast_slice(&[WHITE; 64]));
    assert!(
        renderer
            .update_external_texture(id, texture_desc(&replacement))
            .unwrap()
    );
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 47, 21), WHITE);
}

#[test]
fn hidpi_atlas_keeps_asymmetric_nine_slice_borders_the_same_logical_width() {
    let (adapter, device, queue) = headless_gpu();
    let atlas = texture(
        &device,
        16,
        16,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    let texels: [[u8; 4]; 256] = std::array::from_fn(|index| match (index % 16, index / 16) {
        (2..=5, 2..=13) => RED,
        (12..=13, 2..=13) => BLUE,
        (6..=11, 2..=3) => WHITE,
        (6..=11, 10..=13) => [255, 255, 0, 255],
        (6..=11, 4..=9) => GREEN,
        _ => [255, 0, 255, 255],
    });
    put(&queue, &atlas, bytemuck::cast_slice(&texels));
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let id = TextureId(1);
    renderer
        .register_external_texture(
            id,
            texture_desc(&atlas).with(|desc| desc.sampler = TextureSamplerDesc::default()),
        )
        .unwrap();
    let uv = UvRect {
        u0: 2.0 / 16.0,
        v0: 2.0 / 16.0,
        u1: 14.0 / 16.0,
        v1: 14.0 / 16.0,
    };
    let nine_slice = Some(NineSliceInsets {
        left: 4.0,
        right: 2.0,
        top: 2.0,
        bottom: 4.0,
        inset_scale: 2.0,
    });
    let mut list = DrawList::new();
    list.push_sprite(
        Rect::new(8.0, 8.0, 24.0, 16.0),
        id,
        uv,
        Color::WHITE,
        fret_render::TexturePaint::default().with(|paint| paint.nine_slice = nine_slice),
    );

    for scale in [1, 2] {
        let logical_size = (SIDE / scale) as f32;
        let surface = UiSurface::Offscreen {
            width: logical_size,
            height: logical_size,
            scale_factor: scale as f32,
        };
        let stats = renderer
            .prepare(&mut state, &queue, &list, TARGET, surface)
            .unwrap();
        assert_eq!((stats.sprite_instances, stats.draw_calls), (1, 1));
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [ortho_projection(logical_size, logical_size)],
            (TARGET, None),
        );
        let (x, y) = (20 * scale, 16 * scale);
        assert_eq!(at(&pixels, 10 * scale - 1, y), RED);
        assert_eq!(at(&pixels, 10 * scale, y), GREEN);
        assert_eq!(at(&pixels, 31 * scale - 1, y), GREEN);
        assert_eq!(at(&pixels, 31 * scale, y), BLUE);
        assert_eq!(at(&pixels, x, 9 * scale - 1), WHITE);
        assert_eq!(at(&pixels, x, 9 * scale), GREEN);
        assert_eq!(at(&pixels, x, 22 * scale - 1), GREEN);
        assert_eq!(at(&pixels, x, 22 * scale), [255, 255, 0, 255]);
    }
}

#[test]
fn contained_nine_slice_keeps_mip_gradients_at_zero_left_and_top_edges() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let id = TextureId(1);
    let atlas = tiled_texture(&device, &queue, [255, 255, 0, 255]);
    renderer
        .register_external_texture(id, texture_desc(&atlas))
        .unwrap();
    let paint = fret_render::TexturePaint::default().with(|paint| {
        paint.nine_slice = Some(NineSliceInsets {
            left: 0.0,
            right: 2.0,
            top: 0.0,
            bottom: 2.0,
            inset_scale: 2.0,
        })
    });
    let mut list = DrawList::new();
    for (bounds, u1, v1) in [
        (Rect::new(8.0, 8.0, 8.0, 10.0), 1.0, 0.5),
        (Rect::new(24.0, 8.0, 10.0, 8.0), 0.5, 1.0),
    ] {
        list.push_fitted_sprite(
            bounds,
            id,
            UvRect {
                u1,
                v1,
                ..UvRect::FULL
            },
            Color::WHITE,
            paint,
            TextureFit::Contain,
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
    // The odd fitted edges share derivative quads with fragments in the letterbox.
    for y in 8..18 {
        for x in 8..34 {
            let inside = ((8..16).contains(&x) && (11..15).contains(&y))
                || ((27..31).contains(&x) && (8..16).contains(&y));
            let expected = if inside { [255, 255, 0, 255] } else { [0; 4] };
            assert_eq!(at(&pixels, x, y), expected, "pixel ({x}, {y})");
        }
    }
}

#[test]
fn non_finite_nine_slice_fields_leave_valid_edges_sampling_the_atlas() {
    let (adapter, device, queue) = headless_gpu();
    let atlas = texture(
        &device,
        4,
        1,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    put(
        &queue,
        &atlas,
        bytemuck::cast_slice(&[RED, GREEN, GREEN, BLUE]),
    );
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let texture = TextureId(1);
    renderer
        .register_external_texture(
            texture,
            texture_desc(&atlas).with(|desc| desc.sampler = TextureSamplerDesc::default()),
        )
        .unwrap();
    let mut list = DrawList::new();
    for (y, nine_slice) in [
        (
            8.0,
            NineSliceInsets {
                left: 1.0,
                right: f32::INFINITY,
                top: f32::NAN,
                bottom: f32::NEG_INFINITY,
                inset_scale: f32::NAN,
            },
        ),
        (
            24.0,
            NineSliceInsets {
                left: 1.0,
                ..Default::default()
            },
        ),
        (
            40.0,
            NineSliceInsets {
                left: f32::MAX,
                right: f32::MAX,
                inset_scale: f32::MAX,
                ..Default::default()
            },
        ),
    ] {
        list.push_sprite(
            Rect::new(8.0, y, 16.0, 8.0),
            texture,
            UvRect::FULL,
            Color::WHITE,
            fret_render::TexturePaint::default().with(|paint| paint.nine_slice = Some(nine_slice)),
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
    assert_eq!(at(&pixels, 8, 12), RED);
    assert_eq!(at(&pixels, 15, 12), GREEN);
    for x in 8..24 {
        assert_eq!(at(&pixels, x, 12), at(&pixels, x, 28));
    }
    // The edges consume the source while leaving the destination center stretched.
    assert_eq!(at(&pixels, 11, 44), GREEN);
    assert_eq!(at(&pixels, 20, 44), GREEN);
}

#[test]
fn sprite_tiles_and_radial_sweeps_match_cpu_uv_mapping() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let atlas = texture(
        &device,
        8,
        8,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    let texels: [[u8; 4]; 64] =
        std::array::from_fn(|index| [(index % 8) as u8 * 32, (index / 8) as u8 * 32, 128, 255]);
    put(&queue, &atlas, bytemuck::cast_slice(&texels));
    let id = TextureId(1);
    renderer
        .register_external_texture(
            id,
            texture_desc(&atlas).with(|desc| desc.sampler = TextureSamplerDesc::default()),
        )
        .unwrap();
    let uv = UvRect {
        u0: 0.125,
        v0: 0.125,
        u1: 0.875,
        v1: 0.875,
    };
    let nine_slice = Some(NineSliceInsets {
        left: 1.0,
        right: 2.0,
        top: 2.0,
        bottom: 1.0,
        inset_scale: 1.0,
    });
    let mut cases = Vec::new();
    use AxisStretchMode::{Stretch, Tile, TileFit};
    for (index, (horizontal_stretch, vertical_stretch, omit_center, nine_slice)) in [
        (Tile, TileFit, false, nine_slice),
        (TileFit, Tile, false, nine_slice),
        (Tile, Stretch, true, nine_slice),
        (Tile, TileFit, false, None),
        (Stretch, Stretch, true, None),
    ]
    .into_iter()
    .enumerate()
    {
        let height = if nine_slice.is_some() { 19.0 } else { 20.0 };
        cases.push((
            Rect::new(4.0 + index as f32 * 24.0, 4.0, 17.0, height),
            uv,
            TextureFit::Fill,
            TexturePaint::default().with(|paint| {
                paint.nine_slice = nine_slice;
                paint.nine_slice_style =
                    NineSliceStyle::new(horizontal_stretch, vertical_stretch, omit_center);
            }),
        ));
    }
    let wide = UvRect {
        v0: 0.25,
        v1: 0.625,
        ..uv
    };
    for (index, (fit, amount, clockwise)) in [
        (TextureFit::Contain, 0.32, true),
        (TextureFit::Cover, 0.32, false),
        (TextureFit::Contain, 0.0, true),
        (TextureFit::Contain, 1.0, false),
    ]
    .into_iter()
    .enumerate()
    {
        cases.push((
            Rect::new(4.0 + index as f32 * 24.0, 32.0, 20.0, 20.0),
            wide,
            fit,
            TexturePaint::default().with(|paint| {
                paint.radial_fill = Some(SpriteRadialFill::new(amount, -0.63, clockwise))
            }),
        ));
    }
    let mut list = DrawList::new();
    for &(bounds, uv, fit, paint) in &cases {
        list.push_fitted_sprite(bounds, id, uv, Color::WHITE, paint, fit);
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(
        (stats.sprite_instances as usize, stats.draw_calls),
        (cases.len(), 1)
    );
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    for (bounds, uv, fit, paint) in cases {
        for row in bounds.y as u32..(bounds.y + bounds.height) as u32 {
            for column in bounds.x as u32..(bounds.x + bounds.width) as u32 {
                let point = [column as f32 + 0.5, row as f32 + 0.5];
                let expected = map_sprite_local_to_uv(
                    point, bounds, uv, fit, [8.0; 2], paint, false,
                )
                .map_or([0; 4], |sample| {
                    let [x, y] = sample.map(|coord| ((coord * 8.0) as usize).min(7));
                    texels[y * 8 + x]
                });
                assert_eq!(
                    at(&pixels, column, row),
                    expected,
                    "pixel ({column}, {row})"
                );
            }
        }
    }
}

#[test]
fn sprites_and_external_views_repeat_and_blend_mips_without_reuploading_geometry() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let id = TextureId(2);
    let sampler = TextureSamplerDesc::default().with(|sampler| {
        sampler.address_mode_u = wgpu::AddressMode::Repeat;
        sampler.address_mode_v = wgpu::AddressMode::Repeat;
        sampler.mipmap_filter = wgpu::MipmapFilterMode::Linear;
    });
    let original = tiled_texture(&device, &queue, BLUE);
    let descriptor = |texture| texture_desc(texture).with(|desc| desc.sampler = sampler);
    renderer
        .register_external_texture(id, descriptor(&original))
        .unwrap();

    let mut list = DrawList::new();
    for (top, use_sprite) in [(0.0, true), (64.0, false)] {
        for (left, size) in [(0.0, 64.0), (80.0, 24.0)] {
            let bounds = Rect::new(left, top, size, size);
            let mut draw = if use_sprite {
                sprite(id.0, bounds, Color::WHITE)
            } else {
                external(id.0, bounds, Color::WHITE)
            };
            match &mut draw {
                DrawCmd::Sprite { uv, .. } | DrawCmd::ExternalTexture { uv, .. } => {
                    *uv = UvRect {
                        u1: 2.0,
                        v1: 2.0,
                        ..UvRect::FULL
                    };
                }
                _ => unreachable!(),
            }
            list.push(draw);
        }
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert!(stats.instance_upload_bytes > 0);
    let capture = |renderer: &WgpuUiRenderer, state: &UiPassState| {
        render_pixels(
            &device,
            &queue,
            renderer,
            state,
            [projection()],
            (TARGET, None),
        )
    };
    let pixels = capture(&renderer, &state);
    for top in [0, 64] {
        for (x, y, expected) in [(4, 4, RED), (20, 4, GREEN), (4, 20, BLUE), (20, 20, WHITE)] {
            assert_eq!(at(&pixels, x, top + y), expected);
            assert_eq!(at(&pixels, x + 32, top + y), expected);
            assert_eq!(at(&pixels, x, top + y + 32), expected);
        }
        // A 16-texel image mapped twice over 24 pixels samples between mip levels 0 and 1.
        let [red, green, blue, alpha] = at(&pixels, 94, top + 2);
        assert_eq!((green, alpha), (0, 255));
        assert!((80..=135).contains(&blue) && red.abs_diff(255 - blue) <= 1);
    }

    let replacement = tiled_texture(&device, &queue, GREEN);
    assert!(
        renderer
            .update_external_texture(id, descriptor(&replacement))
            .unwrap()
    );
    let updated = capture(&renderer, &state);
    for top in [0, 64] {
        let [red, _, blue, alpha] = at(&pixels, 94, top + 2);
        assert_eq!(at(&updated, 94, top + 2), [red, blue, 0, alpha]);
    }

    assert!(
        renderer
            .update_external_texture(
                id,
                descriptor(&replacement).with(|desc| {
                    desc.sampler.address_mode_u = wgpu::AddressMode::ClampToEdge;
                    desc.sampler.mipmap_filter = wgpu::MipmapFilterMode::Nearest;
                })
            )
            .unwrap()
    );
    let clamped = capture(&renderer, &state);
    for top in [0, 64] {
        assert_eq!(at(&clamped, 36, top + 4), GREEN);
        assert_eq!(at(&clamped, 94, top + 2), GREEN);
    }
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
}

fn tiled_texture(device: &wgpu::Device, queue: &wgpu::Queue, mip: [u8; 4]) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Repeat and mip filter fixture"),
        size: wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 1,
        },
        mip_level_count: 2,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let texels: [[u8; 4]; 256] = std::array::from_fn(|index| match (index % 16, index / 16) {
        (0..=7, 0..=7) => RED,
        (_, 0..=7) => GREEN,
        (0..=7, _) => BLUE,
        _ => WHITE,
    });
    put(queue, &texture, bytemuck::cast_slice(&texels));
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            mip_level: 1,
            ..texture.as_image_copy()
        },
        bytemuck::cast_slice(&[mip; 64]),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(32),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: 8,
            height: 8,
            depth_or_array_layers: 1,
        },
    );
    texture
}

#[test]
fn nine_slice_tile_border_seam_keeps_mip0_without_dpdx_spike() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("NineSlice tile seam mip fixture"),
        size: wgpu::Extent3d {
            width: 32,
            height: 32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 4,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mip0: [[u8; 4]; 32 * 32] = std::array::from_fn(|index| {
        let (x, y) = (index % 32, index / 32);
        if x == 0 || x == 31 || y == 0 || y == 31 {
            GREEN
        } else {
            BLUE
        }
    });
    put(&queue, &texture, bytemuck::cast_slice(&mip0));
    for level in 1..4u32 {
        let side = 32 >> level;
        let fill = vec![RED; (side * side) as usize];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level: level,
                ..texture.as_image_copy()
            },
            bytemuck::cast_slice(&fill),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
    }

    let id = TextureId(3);
    let sampler = TextureSamplerDesc::default().with(|sampler| {
        sampler.min_filter = wgpu::FilterMode::Linear;
        sampler.mag_filter = wgpu::FilterMode::Linear;
        sampler.mipmap_filter = wgpu::MipmapFilterMode::Linear;
    });
    renderer
        .register_external_texture(id, texture_desc(&texture).with(|d| d.sampler = sampler))
        .unwrap();

    let mut list = DrawList::new();
    // 34x34 with 1px borders leaves a 32px center tiling a 30px center (2px truncated wrap right
    // next to the 1px right/bottom borders, straddling a 2x2 fragment quad).
    list.push_fitted_sprite(
        Rect::new(4.0, 4.0, 34.0, 34.0),
        id,
        UvRect::FULL,
        Color::WHITE,
        TexturePaint::default().with(|paint| {
            paint.nine_slice = Some(NineSliceInsets::all(1.0));
            paint.nine_slice_style =
                NineSliceStyle::new(AxisStretchMode::Tile, AxisStretchMode::Tile, false);
        }),
        TextureFit::Fill,
    );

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
    // All 1px borders must stay crisp mip-0 GREEN (zero red bleed from coarse mips).
    assert_eq!(at(&pixels, 4, 20), GREEN);
    assert_eq!(at(&pixels, 37, 20), GREEN);
    assert_eq!(at(&pixels, 20, 4), GREEN);
    assert_eq!(at(&pixels, 20, 37), GREEN);
    assert_eq!(at(&pixels, 20, 20), BLUE);
}

#[test]
fn linear_external_texture_respects_per_draw_nearest_sampling_across_paths() {
    use fret_render::{
        AlphaMode, BgImageRomTemplate, ColorTransfer, PaintInkRef, PaintTemplateId,
        PaintThemeContextId,
    };
    use fret_wgpu::{
        ExternalTextureDesc, GpuStartupObserver, PipelineInfo, PrepareConfig, debug_labels,
    };

    #[derive(Debug, Default)]
    struct Trace(std::sync::Mutex<Vec<PipelineInfo>>);
    impl GpuStartupObserver for Trace {
        fn renderer_started(&self) {}
        fn submit_started(&self) {}
        fn submit_finished(&self) {}
        fn pipeline_started(&self, info: PipelineInfo) {
            self.0.lock().unwrap().push(info);
        }
    }

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let id = TextureId(42);
    let checkerboard = [RED, BLUE, BLUE, RED];

    let upload_checker = |mip_level_count| {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("2x2 nearest-override checkerboard"),
            size: wgpu::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        put(&queue, &tex, checkerboard.as_flattened());
        if mip_level_count > 1 {
            // Poison mip 1 with GREEN so any accidental mip selection fails immediately.
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    mip_level: 1,
                    ..tex.as_image_copy()
                },
                &GREEN,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        tex
    };

    let single_mip = upload_checker(1);
    let multi_mip = upload_checker(2);

    let mut list = DrawList::new();
    let push_row = |list: &mut DrawList, y: f32, sampling: TextureSampling, template_base: u32| {
        let paint = TexturePaint::default().with(|p| p.sampling = sampling);
        // Col 0: ExternalTexture (simple fast-path for 1-mip linear, full fs_main otherwise).
        list.push_external_texture_paint(
            Rect::new(0.0, y, 32.0, 32.0),
            id,
            UvRect::FULL,
            Color::WHITE,
            paint,
        );
        // Col 1: Simple Sprite (TextureFit::Fill -> fs_external_simple / fs_main).
        list.push_sprite(
            Rect::new(32.0, y, 32.0, 32.0),
            id,
            UvRect::FULL,
            Color::WHITE,
            paint,
        );
        // Col 2: Fitted Sprite (TextureFit::Contain -> sprite.wgsl fs_main).
        list.push_fitted_sprite(
            Rect::new(64.0, y, 32.0, 32.0),
            id,
            UvRect::FULL,
            Color::WHITE,
            paint,
            TextureFit::Contain,
        );
        // Col 3: bg_image (sprite.wgsl fs_bg_image with dedicated nearest/linear samplers).
        let bg = list
            .paint_payloads_mut()
            .resolve_bg_image(
                PaintTemplateId(template_base),
                PaintThemeContextId(0),
                &BgImageRomTemplate::new(
                    id.0,
                    PaintInkRef::new(0),
                    TextureFit::Fill as u8,
                    0,
                    u8::from(sampling == TextureSampling::Nearest),
                    0,
                    [0.0; 4],
                ),
                |_, _| [1.0; 4],
            )
            .unwrap();
        assert!(list.push_bg_image(
            Rect::new(96.0, y, 32.0, 32.0),
            bg,
            Default::default(),
            1.0,
            false,
        ));
    };
    push_row(&mut list, 0.0, TextureSampling::Nearest, 0);
    push_row(&mut list, 32.0, TextureSampling::Linear, 1);

    // Row 2: Nine-slice Sprite (sprite.wgsl fs_main with slice_axis) for both sampling modes.
    let nine_slice = Some(NineSliceInsets {
        left: 1.0,
        right: 1.0,
        top: 1.0,
        bottom: 1.0,
        inset_scale: 1.0 / 16.0,
    });
    for (col, sampling) in [TextureSampling::Nearest, TextureSampling::Linear]
        .into_iter()
        .enumerate()
    {
        let paint = TexturePaint::default().with(|p| {
            p.sampling = sampling;
            p.nine_slice = nine_slice;
        });
        list.push_sprite(
            Rect::new(col as f32 * 32.0, 64.0, 32.0, 32.0),
            id,
            UvRect::FULL,
            Color::WHITE,
            paint,
        );
    }

    let cases = [
        (
            "premultiplied-linear-1mip",
            &single_mip,
            AlphaMode::Premultiplied,
            ColorTransfer::Linear,
            true,
        ),
        (
            "straight-linear-1mip",
            &single_mip,
            AlphaMode::Straight,
            ColorTransfer::Linear,
            true,
        ),
        (
            "straight-srgb-2mip",
            &multi_mip,
            AlphaMode::Straight,
            ColorTransfer::Srgb,
            false,
        ),
    ];
    for (case_name, tex, alpha, transfer, expect_simple_pipeline) in cases {
        renderer.prune_unused_pipelines();
        let trace = Trace::default();
        renderer
            .register_external_texture(
                id,
                ExternalTextureDesc::from_texture(
                    tex.clone(),
                    transfer,
                    alpha,
                    TextureSamplerDesc::LINEAR,
                ),
            )
            .unwrap();
        let mut state = renderer.create_pass_state();
        renderer
            .prepare_with(
                &mut state,
                &queue,
                &list,
                TARGET,
                SURFACE,
                PrepareConfig::new().with_startup_observer(&trace),
            )
            .unwrap();
        let pipelines = trace.0.into_inner().unwrap();
        assert_eq!(
            pipelines
                .iter()
                .any(|p| p.label() == debug_labels::PIPELINE_SIMPLE_EXTERNAL),
            expect_simple_pipeline,
            "{case_name}: unexpected simple-image pipeline selection: {pipelines:?}"
        );
        assert!(
            pipelines
                .iter()
                .any(|p| p.label() == debug_labels::PIPELINE_SPRITE),
            "{case_name}: expected full sprite pipeline: {pipelines:?}"
        );
        assert!(
            pipelines
                .iter()
                .any(|p| p.label() == debug_labels::PIPELINE_INDEXED_IMAGE),
            "{case_name}: expected bg_image pipeline: {pipelines:?}"
        );

        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [projection()],
            (TARGET, None),
        );

        let nearest_tiles = [
            ("external", 0, 0),
            ("sprite-simple", 32, 0),
            ("sprite-fitted", 64, 0),
            ("bg-image", 96, 0),
            ("sprite-nine-slice", 0, 64),
        ];
        for (path, ox, oy) in nearest_tiles {
            for dy in 0..32 {
                for dx in 0..32 {
                    let expected = if (dx < 16) == (dy < 16) { RED } else { BLUE };
                    let actual = at(&pixels, ox + dx, oy + dy);
                    assert_eq!(
                        actual, expected,
                        "{case_name}/{path} nearest pixel ({dx}, {dy}) blended or mismatched: {actual:?}"
                    );
                }
            }
        }

        let linear_tiles = [
            ("external", 0, 32),
            ("sprite-simple", 32, 32),
            ("sprite-fitted", 64, 32),
            ("bg-image", 96, 32),
            ("sprite-nine-slice", 32, 64),
        ];
        for (path, ox, oy) in linear_tiles {
            for (dx, dy) in [(15, 8), (16, 8), (8, 15), (8, 16), (15, 15), (16, 16)] {
                let [r, g, b, a] = at(&pixels, ox + dx, oy + dy);
                assert!(
                    r > 0 && b > 0 && g == 0 && a == 255,
                    "{case_name}/{path} linear seam pixel ({dx}, {dy}) did not interpolate: [{r}, {g}, {b}, {a}]"
                );
            }
        }
    }
}
