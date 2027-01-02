use super::gpu_harness::read_pixels;
use super::put;
use super::{
    BLUE, FORMAT, GREEN, IDENTITY, RED, SIDE, SURFACE, TARGET, assert_no_upload, at, external,
    headless_gpu, positioned_glyph, projection, quad, record_pixels, regular_font, render_pixels,
    static_panel, texture, texture_desc,
};
use fret_render::{
    Color, DrawList,
    ProfileEvent::{Enter, Exit},
    ProfileSpan::{Prepare, Record},
    RecordingProfiler, Rect, TextureId, UiSurface, font_resolver, next_font_namespace,
};
use fret_wgpu::renderer::InstanceUpload;
use fret_wgpu::{
    AlphaMode, ColorTransfer, FrameStats, GammaParams, PassTargetKey, RenderError, UiPassState,
    WgpuUiRenderer,
};

#[test]
fn pruning_pipeline_targets_keeps_live_passes_and_recreates_evicted_formats() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut live = renderer.create_pass_state();
    let mut old = renderer.create_pass_state();
    let list = static_panel(GREEN);
    let old_target = TARGET.with_color_format(wgpu::TextureFormat::Bgra8UnormSrgb);
    renderer
        .prepare(&mut live, &queue, &list, TARGET, SURFACE)
        .unwrap();
    renderer
        .prepare(&mut old, &queue, &list, old_target, SURFACE)
        .unwrap();
    assert_eq!(renderer.prune_unused_pipelines(), 0);
    drop(old);
    assert_eq!(renderer.prune_unused_pipelines(), 1);
    assert_eq!(renderer.prune_unused_pipelines(), 0);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &live,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 8, 8), [0, 255, 0, 255]);
    assert_no_upload(
        renderer
            .prepare(&mut live, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    let mut replacement = renderer.create_pass_state();
    renderer
        .prepare(&mut replacement, &queue, &list, old_target, SURFACE)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &replacement,
        [projection()],
        (old_target, None),
    );
    assert_eq!(at(&pixels, 8, 8), [0, 255, 0, 255]);
}

#[test]
fn prepare_reuses_pixels_on_view_replacement_and_uploads_after_list_changes() {
    use fret_wgpu::{PrepareFallbackReason, PrepareReuseOutcome};

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
    let green = texture(&device, 1, 1, FORMAT, usage);
    let blue = texture(&device, 1, 1, FORMAT, usage);
    put(&queue, &green, &[0, 255, 0, 255]);
    put(&queue, &blue, &[0, 0, 255, 255]);
    let id = TextureId(1);
    renderer
        .register_external_texture(id, texture_desc(&green))
        .unwrap();

    let font = font_test_data::AHEM;
    let namespace = next_font_namespace();
    let bounds = Rect::new(4.0, 4.0, 16.0, 16.0);
    let draw = |color| {
        let mut list = DrawList::new();
        list.set_font_scope(fret_render::FontScope::new(namespace, 0));
        list.push(quad(bounds, color));
        list.push(external(1, Rect::new(24.0, 4.0, 16.0, 16.0), Color::WHITE));
        list.push_glyph_run(&[positioned_glyph(font, 'A', 16, 44.0, 20.0)], Color::WHITE);
        list
    };
    let list = draw(RED);
    let mut unrelated = draw(BLUE);
    assert_eq!(list.revision(), unrelated.revision());
    let pixels = |renderer: &WgpuUiRenderer, state: &UiPassState| {
        render_pixels(
            &device,
            &queue,
            renderer,
            state,
            [projection()],
            (TARGET, None),
        )
    };
    let first = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font))),
        )
        .unwrap();
    assert!(first.instance_upload_bytes > 0);
    assert!(first.atlas_upload_bytes > 0);
    assert_eq!(first.atlas_rasterizations, 1);
    let initial = pixels(&renderer, &state);
    assert_eq!(at(&initial, 8, 8), [255, 0, 0, 255]);
    assert_eq!(at(&initial, 28, 8), [0, 255, 0, 255]);

    let depthless = TARGET.with_depth_compare(wgpu::CompareFunction::GreaterEqual);
    let hit = renderer
        .prepare(&mut state, &queue, &list, depthless, SURFACE)
        .unwrap();
    assert_eq!(
        hit,
        first.with(|stats| {
            stats.instance_upload_bytes = 0;
            stats.atlas_rasterizations = 0;
            stats.atlas_upload_bytes = 0;
            stats.atlas_uploads = 0;
        })
    );
    assert_eq!(state.last_stats(), hit);
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Hit)
    );
    assert_eq!(pixels(&renderer, &state), initial);

    let stats = renderer
        .prepare(&mut state, &queue, &unrelated, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.instance_upload_bytes, first.instance_upload_bytes);
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Miss(
            PrepareFallbackReason::DrawListChanged
        ))
    );
    assert_eq!(at(&pixels(&renderer, &state), 8, 8), [0, 0, 255, 255]);

    unrelated.commands_mut()[0] = quad(bounds, GREEN);
    let stats = renderer
        .prepare(&mut state, &queue, &unrelated, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.instance_upload_bytes, first.instance_upload_bytes);
    assert_eq!(at(&pixels(&renderer, &state), 8, 8), [0, 255, 0, 255]);

    assert!(
        renderer
            .update_external_texture(id, texture_desc(&blue))
            .unwrap()
    );
    let stats = renderer
        .prepare(&mut state, &queue, &unrelated, TARGET, SURFACE)
        .unwrap();
    assert_no_upload(stats);
    assert_eq!(at(&pixels(&renderer, &state), 28, 8), [0, 0, 255, 255]);

    assert!(renderer.unregister_external_texture(id));
    let mut log = RecordingProfiler::default();
    for _ in 0..2 {
        assert!(matches!(
            renderer.prepare_with(
                &mut state, &queue, &unrelated, TARGET, SURFACE,
                fret_wgpu::PrepareConfig::new().with_profiler(&mut log),
            ),
            Err(RenderError::MissingTexture(missing)) if missing == id
        ));
        assert_eq!(log.events(), [Enter(Prepare), Exit(Prepare)]);
        log.clear();
        assert_eq!(state.last_stats(), FrameStats::default());
        assert_eq!(state.batch_trace().count(), 0);
    }
}

#[test]
fn static_panel_ignores_other_surfaces_texture_updates_and_removal() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut panel = renderer.create_pass_state();
    let mut viewport = renderer.create_pass_state();
    let list = static_panel(RED);
    let id = TextureId(17);
    let usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING;
    let green = texture(&device, 1, 1, FORMAT, usage);
    let blue = texture(&device, 1, 1, FORMAT, usage);
    put(&queue, &green, &[0, 255, 0, 255]);
    put(&queue, &blue, &[0, 0, 255, 255]);
    renderer
        .register_external_texture(id, texture_desc(&green))
        .unwrap();
    let mut view = DrawList::new();
    view.push(external(
        id.0,
        Rect::new(4.0, 4.0, 16.0, 16.0),
        Color::WHITE,
    ));
    let first = renderer
        .prepare(&mut panel, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(first.quad_instances, 1_000);
    assert!(first.instance_upload_bytes > 0);
    assert!(
        renderer
            .prepare(&mut viewport, &queue, &view, TARGET, SURFACE)
            .unwrap()
            .instance_upload_bytes
            > 0
    );
    let pixels = |renderer: &WgpuUiRenderer, state: &UiPassState| {
        render_pixels(
            &device,
            &queue,
            renderer,
            state,
            [projection()],
            (TARGET, None),
        )
    };
    assert_eq!(at(&pixels(&renderer, &viewport), 8, 8), [0, 255, 0, 255]);
    let initial = pixels(&renderer, &panel);
    assert_eq!(at(&initial, 8, 8), [255, 0, 0, 255]);

    assert!(
        renderer
            .update_external_texture(id, texture_desc(&blue))
            .unwrap()
    );
    assert_no_upload(
        renderer
            .prepare(&mut panel, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    assert_no_upload(
        renderer
            .prepare(&mut viewport, &queue, &view, TARGET, SURFACE)
            .unwrap(),
    );
    assert_eq!(at(&pixels(&renderer, &viewport), 8, 8), [0, 0, 255, 255]);
    assert!(
        renderer
            .update_external_texture(
                id,
                texture_desc(&blue).with(|desc| desc.alpha = AlphaMode::Premultiplied)
            )
            .unwrap()
    );
    assert_no_upload(
        renderer
            .prepare(&mut panel, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    assert!(
        renderer
            .prepare(&mut viewport, &queue, &view, TARGET, SURFACE)
            .unwrap()
            .instance_upload_bytes
            > 0
    );
    assert!(renderer.unregister_external_texture(id));
    assert_no_upload(
        renderer
            .prepare(&mut panel, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    assert!(
        matches!(renderer.prepare(&mut viewport, &queue, &view, TARGET, SURFACE), Err(RenderError::MissingTexture(missing)) if missing == id)
    );
    assert_eq!(pixels(&renderer, &panel), initial);
}

#[test]
fn uniform_only_settings_reuse_geometry_and_change_rendered_pixels() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_gamma(GammaParams::default());
    let mut state = renderer.create_pass_state();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba16Float);
    let mut list = static_panel(Color::from_linear(0.25, 0.25, 0.25, 1.0));
    let font = ttf_noto_sans::REGULAR;
    list.push_glyph_run(&[positioned_glyph(font, 'S', 22, 90.0, 42.0)], Color::WHITE);
    let prepare = |renderer: &mut WgpuUiRenderer, state: &mut UiPassState, surface| {
        renderer
            .prepare_with_resolver(
                state,
                &queue,
                &list,
                target,
                surface,
                &font_resolver(|_| Some(regular_font(font))),
            )
            .unwrap()
    };
    let capture = |renderer: &WgpuUiRenderer, state: &UiPassState| -> Vec<[u16; 4]> {
        let mut encoder = device.create_command_encoder(&Default::default());
        let recorded = record_pixels(&device, &mut encoder, target, None, |pass| {
            renderer
                .render_with_projection(
                    state,
                    &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                    projection(),
                )
                .unwrap();
        });
        read_pixels(&device, queue.submit([encoder.finish()]), &recorded)
    };
    let first = prepare(&mut renderer, &mut state, SURFACE);
    assert_eq!((first.quad_instances, first.glyph_instances), (1_000, 1));
    assert!(first.instance_upload_bytes > 0 && first.atlas_upload_bytes > 0);
    let original = capture(&renderer, &state);
    let gamma = GammaParams::from_gamma_and_contrast(1.8, 0.1);
    renderer.set_gamma(gamma);
    let calibrated = capture(&renderer, &state);
    assert!(
        calibrated
            .iter()
            .zip(&original)
            .any(|(after, before)| after[3] > before[3])
    );
    assert_no_upload(prepare(&mut renderer, &mut state, SURFACE));
    renderer.set_gamma(GammaParams::default());
    assert_eq!(capture(&renderer, &state), original);
    renderer.set_gamma(gamma);
    assert_eq!(capture(&renderer, &state), calibrated);
    state.set_hdr_white_scale(2.0);
    assert_no_upload(prepare(&mut renderer, &mut state, SURFACE));
    let brighter = capture(&renderer, &state);
    assert_eq!(brighter[0], [0x3800, 0x3800, 0x3800, 0x3c00]);
    assert_eq!(original[0], [0x3400, 0x3400, 0x3400, 0x3c00]);
    state.set_target_encoding(ColorTransfer::Srgb);
    assert_no_upload(prepare(&mut renderer, &mut state, SURFACE));
    assert!(capture(&renderer, &state)[0][0] > brighter[0][0]);
    let resized = UiSurface::Offscreen {
        width: 96.0,
        height: 96.0,
        scale_factor: 1.0,
    };
    let rebuilt = prepare(&mut renderer, &mut state, resized);
    assert_eq!(rebuilt.quad_instances, first.quad_instances);
    assert!(rebuilt.instance_upload_bytes < first.instance_upload_bytes);
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(fret_wgpu::PrepareReuseOutcome::Miss(
            fret_wgpu::PrepareFallbackReason::SurfaceChanged
        ))
    );
    assert_no_upload(prepare(&mut renderer, &mut state, resized));
}

#[test]
fn only_submitted_staging_uploads_can_be_drawn_or_reused() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut belt = wgpu::util::StagingBelt::new(device.clone(), 1024);
    let bounds = Rect::new(4.0, 4.0, 16.0, 16.0);
    for unresolved_font in [false, true] {
        let mut state = renderer.create_pass_state();
        let mut list = DrawList::new();
        list.push(quad(bounds, GREEN));
        let initial = renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap();
        assert!(initial.instance_upload_bytes > 0);
        queue.submit([]);

        list.clear();
        list.push(quad(bounds, RED));
        if unresolved_font {
            list.push_glyph_run(
                &[positioned_glyph(font_test_data::AHEM, 'A', 16, 256.0, 24.0)],
                Color::WHITE,
            );
        }
        for submit in [false, true] {
            {
                let mut encoder = device.create_command_encoder(&Default::default());
                let frame = renderer
                    .prepare_staged(
                        &mut state,
                        &list,
                        TARGET,
                        SURFACE,
                        InstanceUpload::new(&queue, &mut encoder, &mut belt),
                        fret_wgpu::PrepareConfig::new(),
                    )
                    .unwrap();
                assert_eq!(
                    frame.stats().instance_upload_bytes,
                    initial.instance_upload_bytes
                );
                belt.finish();
                if submit {
                    frame.submitted(&fret_wgpu::SubmissionReceipt::from_submit(
                        queue.submit([encoder.finish()]),
                    ));
                    belt.recall();
                }
            }

            let mut encoder = device.create_command_encoder(&Default::default());
            let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
                let mut ui_pass = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]);
                if submit {
                    renderer
                        .render_with_projection(&state, &mut ui_pass, projection())
                        .unwrap();
                } else {
                    assert!(matches!(
                        renderer.render_screen(&state, &mut ui_pass),
                        Err(RenderError::StagingUploadNotSubmitted)
                    ));
                    assert!(matches!(
                        renderer.render_with_projection(&state, &mut ui_pass, projection()),
                        Err(RenderError::StagingUploadNotSubmitted)
                    ));
                }
            });
            let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
            let expected = if submit { [255, 0, 0, 255] } else { [0; 4] };
            assert_eq!(at(&pixels, 8, 8), expected);
        }
        let retry = renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(retry.instance_upload_bytes > 0, unresolved_font);
        if !unresolved_font {
            {
                let mut unused_encoder = device.create_command_encoder(&Default::default());
                let warm = renderer
                    .prepare_staged(
                        &mut state,
                        &list,
                        TARGET,
                        SURFACE,
                        InstanceUpload::new(&queue, &mut unused_encoder, &mut belt),
                        fret_wgpu::PrepareConfig::new(),
                    )
                    .unwrap();
                assert_no_upload(warm.stats());
            }
            let pixels = render_pixels(
                &device,
                &queue,
                &renderer,
                &state,
                [projection()],
                (TARGET, None),
            );
            assert_eq!(at(&pixels, 8, 8), [255, 0, 0, 255]);
        }
    }
}

#[test]
fn screen_render_uses_prepared_logical_extent_and_rejects_world_space() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut log = RecordingProfiler::default();
    let mut list = DrawList::new();
    let (width, height) = SURFACE.logical_size();
    list.push(quad(
        Rect::new(width * 0.25, height * 0.25, width * 0.25, height * 0.25),
        RED,
    ));
    renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            fret_wgpu::PrepareConfig::new().with_profiler(&mut log),
        )
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .record_profiled(
                &state,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                Some(&mut log),
            )
            .unwrap()
    });
    assert_eq!(
        log.events(),
        [Enter(Prepare), Exit(Prepare), Enter(Record), Exit(Record)]
    );
    log.clear();
    let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    assert_eq!(
        at(&pixels, (width * 0.375) as u32, (height * 0.375) as u32),
        [255, 0, 0, 255]
    );
    assert_eq!(at(&pixels, 0, 0), [0; 4]);

    let world = UiSurface::WorldSpace3D {
        width,
        height,
        pixels_per_unit: 1.0,
        raster_scale: 1.0,
        model_matrix: IDENTITY,
    };
    renderer
        .prepare(&mut state, &queue, &list, TARGET, world)
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let _ = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        assert!(matches!(
            renderer.record_profiled(
                &state,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                Some(&mut log)
            ),
            Err(RenderError::ProjectionRequired)
        ));
    });
    assert_eq!(log.events(), [Enter(Record), Exit(Record)]);
}

#[test]
fn shared_atlas_and_independent_state_render_srgb_msaa_and_hdr_in_one_submission() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut screen = renderer.create_pass_state();
    let mut msaa = renderer.create_pass_state();
    let mut hdr = renderer.create_pass_state();
    let screen_target = TARGET.with_color_format(wgpu::TextureFormat::Bgra8UnormSrgb);
    let msaa_target = PassTargetKey::new(FORMAT)
        .with_depth_format(wgpu::TextureFormat::Depth24Plus)
        .with_sample_count(4, &renderer)
        .unwrap();
    let hdr_target = TARGET.with_color_format(wgpu::TextureFormat::Rgba16Float);
    hdr.set_hdr_white_scale(2.0);
    let glyph = positioned_glyph(font_test_data::AHEM, 'A', 16, 8.0, 80.0);
    let mut list = DrawList::new();
    list.push(quad(
        Rect::new(8.0, 8.0, 24.0, 24.0),
        Color::from_linear(0.25, 0.0, 0.0, 1.0),
    ));
    list.push_glyph_run(&[glyph], BLUE);
    let first = renderer
        .prepare_with_resolver(
            &mut screen,
            &queue,
            &list,
            screen_target,
            SURFACE,
            &font_resolver(|_| Some(regular_font(font_test_data::AHEM))),
        )
        .unwrap();
    list.clear();
    list.push(quad(Rect::new(48.0, 8.0, 24.0, 24.0), GREEN));
    list.push_glyph_run_at(&[glyph], RED, (48.0, 0.0));
    let second = renderer
        .prepare(&mut msaa, &queue, &list, msaa_target, SURFACE)
        .unwrap();
    list.clear();
    list.push(quad(
        Rect::new(88.0, 8.0, 24.0, 24.0),
        Color::from_linear(0.75, 0.25, 0.5, 0.5),
    ));
    let third = renderer
        .prepare(&mut hdr, &queue, &list, hdr_target, SURFACE)
        .unwrap();
    assert_eq!(renderer.glyph_atlas_page_count(), 1);
    assert_eq!(
        (first.draw_calls, second.draw_calls, third.draw_calls),
        (2, 2, 1)
    );
    assert_eq!(first.instance_upload_bytes, 64 + 32 + 48);
    assert_eq!(second.instance_upload_bytes, first.instance_upload_bytes);
    assert!(first.atlas_upload_bytes > 0);
    assert_eq!(second.atlas_upload_bytes, 0);
    assert_eq!(screen.last_stats(), first);

    let mut encoder = device.create_command_encoder(&Default::default());
    let a = record_pixels(&device, &mut encoder, screen_target, None, |pass| {
        renderer
            .render_with_projection(
                &screen,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap()
    });
    let b = record_pixels(&device, &mut encoder, msaa_target, Some(1.0), |pass| {
        renderer
            .render_with_projection(
                &msaa,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap()
    });
    let c = record_pixels(&device, &mut encoder, hdr_target, None, |pass| {
        renderer
            .render_with_projection(
                &hdr,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap()
    });
    let submission = queue.submit([encoder.finish()]);
    let a = read_pixels(&device, submission.clone(), &a);
    let b = read_pixels(&device, submission.clone(), &b);
    let c: Vec<[u16; 4]> = read_pixels(&device, submission, &c);
    let [blue, green, red, alpha] = at(&a, 20, 20);
    assert_eq!((blue, green, alpha), (0, 0, 255));
    assert!(red.abs_diff(137) <= 1, "sRGB output: {red}");
    assert_eq!(at(&a, 60, 20), [0; 4]);
    assert_eq!(at(&a, 15, 74), [255, 0, 0, 255]);
    assert_eq!(at(&b, 20, 20), [0; 4]);
    assert_eq!(at(&b, 60, 20), [0, 255, 0, 255]);
    assert_eq!(at(&b, 63, 74), [255, 0, 0, 255]);
    assert_eq!(
        c[(100 + 20 * SIDE) as usize],
        [0x3a00, 0x3400, 0x3800, 0x3800]
    );
}
