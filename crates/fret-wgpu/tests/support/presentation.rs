use super::gpu_harness::{
    channel_deltas, copy_pixels, headless_gpu, isolated_gpu, read_pixels, try_headless_gpu,
};
use super::put;
use super::{
    FORMAT, SIDE, SURFACE, TARGET, at, external, positioned_glyph, projection, quad, record_pixels,
    regular_font, sprite, texture, texture_desc,
};
use fret_render::{
    BoxShadow, Color, Corners, DrawCmd, DrawList, FontSource, GlyphKey, PositionedGlyph,
    QuadDecoration, Rect, TextureId, font_resolver,
};
use fret_wgpu::{ColorTransfer, PassTargetKey, RenderError, WgpuUiRenderer};
use skrifa::MetadataProvider;

#[test]
fn unorm_surface_composites_in_linear_light_with_or_without_an_srgb_view() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::DamageRegion;
    use fret_wgpu::{BackdropSource, FrameRingUpload, StagingRing, submit_checked};

    let (adapter, device, queue) = isolated_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut list = DrawList::new();
    list.push(quad(
        Rect::new(16.0, 16.0, 64.0, 96.0),
        Color::from_linear(1.0, 1.0, 1.0, 0.5),
    ));
    list.push(quad(
        Rect::new(64.0, 40.0, 48.0, 48.0),
        Color::from_linear(1.0, 0.0, 0.0, 0.5),
    ));
    let fonts = font_resolver(|_| None);
    let mut cpu = CpuUiRenderer::new();
    cpu.set_clear_color(Color::BLACK);
    let mut expected = vec![[0; 4]; (SIDE * SIDE) as usize];
    cpu.render(
        &list,
        CpuTarget {
            pixels: expected.as_flattened_mut(),
            width: SIDE,
            height: SIDE,
            stride: SIDE as usize * 4,
            scale_factor: 1.0,
            format: CpuPixelFormat::Rgba8Srgb,
        },
        DamageRegion::FULL,
        &fonts,
    )
    .unwrap();
    assert_eq!(at(&expected, 32, 32), [188, 188, 188, 255]);

    for format in [FORMAT, wgpu::TextureFormat::Bgra8Unorm] {
        for use_srgb_view in [false, true] {
            let view = use_srgb_view.then(|| format.add_srgb_suffix());
            let output = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("SDR UNORM surface fixture"),
                size: wgpu::Extent3d {
                    width: SIDE,
                    height: SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: view.as_slice(),
            });
            let mut state = renderer
                .create_sdr_surface_pass_state(format, [SIDE; 2], use_srgb_view)
                .unwrap();
            assert_eq!(
                state.sdr_surface_format(),
                Some(view.unwrap_or(wgpu::TextureFormat::Rgba16Float))
            );
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut ring = StagingRing::new(&device);
            ring.begin_frame().unwrap();
            let staged = renderer
                .prepare_with_ring_for_attachment(
                    &mut state,
                    &list,
                    (PassTargetKey::new(format), SURFACE, [SIDE; 2]),
                    &fonts,
                    FrameRingUpload {
                        encoder: &mut encoder,
                        ring: &mut ring,
                    },
                )
                .unwrap();
            let mut buffer = None;
            let index = staged
                .submit_with_recording::<RenderError>(|renderer, recording| {
                    let layers = recording.prepare_layers_with_ring_and_slots(
                        renderer,
                        FrameRingUpload {
                            encoder: &mut encoder,
                            ring: &mut ring,
                        },
                        [SIDE; 2],
                        (
                            [0.0, 0.0, SIDE as f32, SIDE as f32, 0.0, 1.0],
                            [0, 0, SIDE, SIDE],
                        ),
                        BackdropSource::Clear(wgpu::Color::BLACK),
                        |_, _| {},
                    )?;
                    ring.finish(&mut encoder)?;
                    renderer.render_screen_to_texture_with_slots(
                        layers.state(),
                        &mut encoder,
                        &output,
                        wgpu::Color::BLACK,
                        |_, _| {},
                    )?;
                    buffer = Some(copy_pixels(&device, &mut encoder, &output));
                    let index =
                        pollster::block_on(submit_checked(&device, &queue, encoder)).unwrap();
                    layers.submitted(&index);
                    Ok(Some(index))
                })
                .unwrap()
                .unwrap();
            assert_eq!(
                state.last_stats().peak_offscreen_attachment_bytes,
                if use_srgb_view {
                    0
                } else {
                    u64::from(SIDE * SIDE * 8)
                }
            );
            let mut actual: Vec<[u8; 4]> = read_pixels(&device, index, &buffer.unwrap());
            if format == wgpu::TextureFormat::Bgra8Unorm {
                for pixel in &mut actual {
                    pixel.swap(0, 2);
                }
            }
            let diff = actual
                .iter()
                .zip(&expected)
                .map(|(gpu, cpu)| channel_deltas(*gpu, *cpu))
                .collect::<Vec<_>>();
            super::gpu_harness::capture_parity_artifacts(
                [SIDE; 2],
                &format!("sdr-surface-{format:?}-view-{use_srgb_view}"),
                &actual,
                &expected,
                &diff,
            );
            assert!(
                diff.iter().flatten().all(|&delta| delta <= 1),
                "{format:?} sRGB view: {use_srgb_view}"
            );
        }
    }
    let mut fallback = renderer
        .create_sdr_surface_pass_state(FORMAT, [SIDE; 2], false)
        .unwrap();
    for limit in [0, 1] {
        let mut limits = fret_wgpu::GpuAdmissionLimits::default();
        limits.max_offscreen_megapixels = limit;
        renderer.set_gpu_admission_limits(limits);
        let admitted = renderer.prepare(&mut fallback, &queue, &list, TARGET, SURFACE);
        if limit == 0 {
            assert!(matches!(
                admitted,
                Err(RenderError::GpuAdmissionExceeded {
                    resource: fret_wgpu::GpuAdmissionResource::OffscreenSamples,
                    requested: 16384,
                    limit: 0,
                })
            ));
        } else {
            admitted.unwrap();
        }
    }
}

#[test]
fn transparent_unorm_presentation_matches_cpu_and_targets_only_the_base_mip() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::DamageRegion;
    use fret_wgpu::{SdrPresentationAlpha, submit_checked};

    let (adapter, device, queue) = isolated_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut cpu = CpuUiRenderer::new();
    let mut list = DrawList::new();
    list.push(quad(
        Rect::new(16.0, 16.0, 64.0, 96.0),
        Color::from_linear(1.0, 1.0, 1.0, 0.5),
    ));
    list.push(quad(
        Rect::new(64.0, 40.0, 48.0, 48.0),
        Color::from_linear(1.0, 0.0, 0.0, 0.5),
    ));
    let fonts = font_resolver(|_| None);
    for (name, authored_clear) in [
        ("transparent", Color::TRANSPARENT),
        (
            "translucent-clear",
            Color::from_linear(0.25, 0.5, 0.75, 0.5),
        ),
    ] {
        cpu.set_clear_color(authored_clear);
        let mut expected = vec![[0; 4]; (SIDE * SIDE) as usize];
        cpu.render(
            &list,
            CpuTarget {
                pixels: expected.as_flattened_mut(),
                width: SIDE,
                height: SIDE,
                stride: SIDE as usize * 4,
                scale_factor: 1.0,
                format: CpuPixelFormat::Rgba8Srgb,
            },
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
        for [r, g, b, a] in &mut expected {
            for channel in [r, g, b] {
                *channel = ((u16::from(*channel) * u16::from(*a) + 127) / 255) as u8;
            }
        }
        let alpha = f64::from(authored_clear.a);
        let clear = wgpu::Color {
            r: f64::from(authored_clear.r) * alpha,
            g: f64::from(authored_clear.g) * alpha,
            b: f64::from(authored_clear.b) * alpha,
            a: alpha,
        };
        for format in [FORMAT, wgpu::TextureFormat::Bgra8Unorm] {
            let output = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Transparent multi-mip UNORM presentation fixture"),
                size: wgpu::Extent3d {
                    width: SIDE,
                    height: SIDE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 2,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[format.add_srgb_suffix()],
            });
            let mut state = renderer
                .create_sdr_surface_pass_state_with_alpha(
                    format,
                    [SIDE; 2],
                    true,
                    SdrPresentationAlpha::Premultiplied,
                )
                .unwrap();
            assert_eq!(
                state.sdr_surface_format(),
                Some(wgpu::TextureFormat::Rgba16Float)
            );
            renderer
                .prepare(
                    &mut state,
                    &queue,
                    &list,
                    PassTargetKey::new(format),
                    SURFACE,
                )
                .unwrap();
            let mut encoder = device.create_command_encoder(&Default::default());
            renderer
                .render_screen_to_texture_with_slots(
                    &state,
                    &mut encoder,
                    &output,
                    clear,
                    |_, _| {},
                )
                .unwrap();
            let readback = copy_pixels(&device, &mut encoder, &output);
            let submission = pollster::block_on(submit_checked(&device, &queue, encoder)).unwrap();
            let mut actual: Vec<[u8; 4]> = read_pixels(&device, submission, &readback);
            if format == wgpu::TextureFormat::Bgra8Unorm {
                for pixel in &mut actual {
                    pixel.swap(0, 2);
                }
            }
            if authored_clear == Color::TRANSPARENT {
                assert_eq!(at(&actual, 0, 0), [0; 4]);
                assert!(
                    at(&actual, 32, 32)
                        .into_iter()
                        .all(|v| v.abs_diff(128) <= 1)
                );
            }
            let diff = actual
                .iter()
                .zip(&expected)
                .map(|(gpu, cpu)| channel_deltas(*gpu, *cpu))
                .collect::<Vec<_>>();
            super::gpu_harness::capture_parity_artifacts(
                [SIDE; 2],
                &format!("sdr-{name}-{format:?}"),
                &actual,
                &expected,
                &diff,
            );
            assert!(
                diff.iter().flatten().all(|&delta| delta <= 1),
                "{name}, {format:?}"
            );
        }
    }
}

#[test]
fn cpu_matches_hardware_srgb_on_decorated_cards_and_text() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{BorderWidths, ClipPolygon, DamageRegion, QuadPaint};

    let Ok((adapter, device, queue)) = try_headless_gpu() else {
        eprintln!("Skipping software-renderer parity: no hardware GPU adapter");
        return;
    };
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu
        || matches!(info.backend, wgpu::Backend::Gl | wgpu::Backend::Noop)
    {
        eprintln!("Skipping software-renderer parity: no hardware GPU adapter");
        return;
    }
    let key = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
    let mut gpu = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = gpu.create_pass_state();
    let mut list = DrawList::new();
    list.push(quad(
        Rect::new(0.0, 0.0, SIDE as f32, SIDE as f32),
        Color::from_srgb8(33, 43, 55, 255),
    ));
    let shadow = list.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.shadows = [
            BoxShadow {
                offset: [1.0, 3.0],
                blur: 2.0,
                spread: 1.0,
                color: Color::BLACK.modulate_alpha(0.5),
                inset: false,
            },
            BoxShadow {
                offset: [0.0, 2.0],
                color: Color::BLACK.modulate_alpha(0.22),
                inset: true,
                ..Default::default()
            },
        ]
        .into_iter()
        .collect();
    }));
    list.push_quad(
        Rect::new(10.0, 12.0, 107.0, 88.0),
        Color::from_srgb8(218, 226, 233, 255),
        BorderWidths::all(2.0),
        1.0,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::from_srgb8(145, 174, 196, 255);
            paint.corners = Corners::all(9.0);
            paint.decoration = Some(shadow);
        }),
    );
    list.push_clip_polygon(
        ClipPolygon::new(&[[16.0, 61.0], [109.0, 61.0], [109.0, 91.0], [28.0, 91.0]]).unwrap(),
    );
    list.push_quad(
        Rect::new(16.0, 62.0, 92.0, 30.0),
        Color::from_srgb8(92, 152, 200, 255),
        BorderWidths::all(1.0),
        0.85,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::from_srgb8(66, 103, 150, 255);
            paint.corners = Corners::all(5.0);
            paint.decoration = None;
        }),
    );
    list.push(DrawCmd::PopClip);
    let font = ttf_noto_sans::REGULAR;
    let face = skrifa::FontRef::from_index(font, 0).unwrap();
    let chars = face.charmap();
    let glyphs = std::array::from_fn::<_, 4, _>(|i| PositionedGlyph {
        key: GlyphKey {
            font_id: 1,
            glyph_id: chars
                .map(['F', 'r', 'e', 't'][i])
                .unwrap_or_default()
                .to_u32() as u16,
            size_px_q4: 19 * 16,
        },
        x: [23.25, 35.25, 43.5, 55.0][i],
        y: 49.0,
    });
    let fonts = font_resolver(|_| {
        Some(FontSource {
            data: font,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        })
    });
    list.push_glyph_run(&glyphs, Color::from_srgb8(38, 68, 99, 255));
    gpu.prepare_with_resolver(&mut state, &queue, &list, key, SURFACE, &fonts)
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    gpu.prepare_layers(
        &mut state,
        &mut encoder,
        [SIDE; 2],
        fret_wgpu::BackdropSource::Clear(wgpu::Color::TRANSPARENT),
    )
    .unwrap();
    let readback = record_pixels(&device, &mut encoder, key, None, |pass| {
        gpu.render_screen(&state, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
            .unwrap();
    });
    let gpu_pixels: Vec<u8> = read_pixels(&device, queue.submit([encoder.finish()]), &readback);

    let mut cpus = vec![0; gpu_pixels.len()];
    let cpu = CpuUiRenderer::new()
        .render(
            &list,
            CpuTarget {
                pixels: &mut cpus,
                width: SIDE,
                height: SIDE,
                stride: (SIDE * 4) as usize,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &fonts,
        )
        .unwrap();
    assert_eq!(cpu.pixels_touched, (SIDE * SIDE) as usize);
    let mut max = 0;
    let mut outside = 0;
    for (a, b) in cpus
        .as_chunks::<4>()
        .0
        .iter()
        .zip(gpu_pixels.as_chunks::<4>().0)
    {
        let delta = channel_deltas(*a, *b).into_iter().max().unwrap();
        max = max.max(delta);
        outside += usize::from(delta > 3);
    }
    assert!(
        max <= 8 && outside <= (SIDE * SIDE / 200) as usize,
        "largest sRGB error {max}, pixels with error above 3: {outside}"
    );
}

#[test]
fn target_encoding_is_per_state_and_preserves_premultiplied_alpha() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut linear = renderer.create_pass_state();
    let mut software = renderer.create_pass_state();
    let mut hardware = renderer.create_pass_state();
    software.set_target_encoding(ColorTransfer::Srgb);
    hardware.set_target_encoding(ColorTransfer::Srgb);
    let target = TARGET.with_color_format(wgpu::TextureFormat::Bgra8Unorm);
    let srgb_target = target.with_color_format(target.color_format().add_srgb_suffix());

    let color = Color::from_linear(0.25, 0.25, 0.25, 0.5);
    let white = texture(
        &device,
        1,
        1,
        FORMAT,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    put(&queue, &white, &[255; 4]);
    renderer
        .register_external_texture(TextureId(1), texture_desc(&white))
        .unwrap();
    let font = font_test_data::AHEM;
    let mut list = DrawList::new();
    list.push(quad(Rect::new(0.0, 0.0, 16.0, 16.0), color));
    list.push(external(1, Rect::new(20.0, 0.0, 16.0, 16.0), color));
    list.push(sprite(1, Rect::new(40.0, 0.0, 16.0, 16.0), color));
    list.push_glyph_run(&[positioned_glyph(font, 'A', 16, 60.0, 12.0)], color);
    list.push(quad(
        Rect::new(80.0, 0.0, 16.0, 16.0),
        Color::from_linear(0.25, 0.001, 0.0, 1.0),
    ));
    renderer
        .prepare_with_resolver(
            &mut linear,
            &queue,
            &list,
            target,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    renderer
        .prepare(&mut software, &queue, &list, target, SURFACE)
        .unwrap();
    renderer
        .prepare(&mut hardware, &queue, &list, srgb_target, SURFACE)
        .unwrap();

    let mut encoder = device.create_command_encoder(&Default::default());
    let recorded = [
        (&linear, target),
        (&software, target),
        (&hardware, srgb_target),
    ]
    .map(|(state, target)| {
        record_pixels(&device, &mut encoder, target, None, |pass| {
            renderer
                .render_with_projection(
                    state,
                    &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                    projection(),
                )
                .unwrap()
        })
    });
    let submission = queue.submit([encoder.finish()]);
    for (buffer, (gray, opaque)) in recorded.iter().zip([
        (32, [0, 0, 64, 255]),
        (68, [0, 3, 137, 255]),
        (99, [0, 3, 137, 255]),
    ]) {
        let pixels = read_pixels(&device, submission.clone(), buffer);
        for x in [8, 28, 48, 68] {
            let [b, g, r, a] = at(&pixels, x, 8);
            assert!(a.abs_diff(128) <= 1);
            assert!([b, g, r].into_iter().all(|c| c.abs_diff(gray) <= 1));
        }
        assert!(
            at(&pixels, 88, 8)
                .into_iter()
                .zip(opaque)
                .all(|(a, b)| a.abs_diff(b) <= 1)
        );
    }
}
