#![cfg(not(target_arch = "wasm32"))]

use crate::gpu_harness::{
    GpuContext, OffscreenTarget, capture_artifact, headless_gpu, read_pixels, record_offscreen,
};
use fret_render::{BlendMode, ClipShape, Color, DrawCmd, DrawList, Rect, UiSurface};
use fret_wgpu::{
    BackdropSource, FrameStats, PassTargetKey, PrepareFallbackReason, PrepareReuseOutcome,
    RecordStats, UiPassState, UiRenderPass, WgpuUiRenderer,
    debug_labels::{self, EncoderDebugGroup, RenderPassDebugGroup},
    submit_checked,
};

const SIZE: [u32; 2] = [96, 64];
const KEY: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
const SURFACE: UiSurface = UiSurface::Offscreen {
    width: 48.0,
    height: 32.0,
    scale_factor: 2.0,
};

#[test]
fn canonical_gpu_labels_have_unique_valid_names() {
    let mut unique = std::collections::BTreeSet::new();
    for &label in debug_labels::all_gpu_labels() {
        assert!(debug_labels::is_valid_gpu_label(label), "{label}");
        assert!(unique.insert(label), "duplicate GPU label {label}");
    }
    assert!(debug_labels::is_valid_gpu_label("fret.wgpu2.atlas.page_1"));
    for label in [
        "",
        "Fret WGPU quad",
        "fret.WGPU.quad",
        "fret.wgpu.é",
        "fret.wgpu",
        "fret..quad",
        "fret.wgpu..quad",
        ".fret.wgpu.quad",
        "fret.wgpu.quad.",
        "wgpu.quad.pass",
        "fret.wgpu.bad label",
        "fret.wgpu.bad-label",
    ] {
        assert!(!debug_labels::is_valid_gpu_label(label), "{label:?}");
    }
}

fn record_frame(
    gpu: &GpuContext,
    renderer: &WgpuUiRenderer,
    state: &mut UiPassState,
) -> (FrameStats, RecordStats, Vec<[u8; 4]>) {
    let (_, device, queue) = gpu;
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut encoder = device.create_command_encoder(&debug_labels::encoder_descriptor(
        debug_labels::ENCODER_HOST_FRAME,
    ));
    let mut recorded = RecordStats::default();
    let readback = {
        let mut group = EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
        group.insert_debug_marker(debug_labels::MARKER_DRAW_QUADS);
        renderer
            .prepare_layers(
                state,
                &mut group,
                SIZE,
                BackdropSource::Clear(wgpu::Color::TRANSPARENT),
            )
            .unwrap();
        record_offscreen(device, &mut group, OffscreenTarget::new(SIZE, KEY), |raw| {
            let mut group = RenderPassDebugGroup::new(raw, debug_labels::GROUP_BEVY_UI_PASS);
            group.insert_debug_marker(debug_labels::MARKER_DRAW_QUADS);
            let mut pass = UiRenderPass::new(&mut group, SIZE);
            renderer.render_screen(state, &mut pass)?;
            recorded = pass.stats();
            Ok::<(), fret_wgpu::RenderError>(())
        })
        .unwrap()
    };
    let submission = pollster::block_on(submit_checked(device, queue, encoder)).unwrap();
    let error = pollster::block_on(validation.pop());
    assert!(error.is_none(), "{error:?}");
    let pixels = read_pixels(device, submission, &readback);
    (state.last_stats(), recorded, pixels)
}

#[test]
fn clipped_draws_and_compositing_report_repeatable_frame_costs() {
    let gpu = headless_gpu();
    let (adapter, device, queue) = &gpu;
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let viewport = Rect::new(0.0, 0.0, 48.0, 32.0);
    for color in [
        Color::BLACK,
        Color::WHITE,
        Color::from_linear(0.1, 0.2, 0.4, 1.0),
    ] {
        list.push_quad(viewport, color, Default::default(), 1.0, Default::default());
    }
    let layer = Rect::new(6.0, 4.0, 12.0, 8.0);
    list.push(DrawCmd::PushLayer {
        bounds: layer,
        opacity: 0.75,
        blend_mode: BlendMode::SrcOver,
        effect: None,
    });
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        6.0, 4.0, 6.0, 4.0,
    ))));
    list.push_quad(
        layer,
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PopLayer);
    list.push(DrawCmd::BackdropBlur {
        bounds: Rect::new(10.0, 8.0, 24.0, 16.0),
        corners: Default::default(),
        radius: 4.0,
        opacity: 0.75,
        saturation: 1.0,
    });

    let prepared = renderer
        .prepare(&mut state, queue, &list, KEY, SURFACE)
        .unwrap();
    let viewport_pixels = u64::from(SIZE[0]) * u64::from(SIZE[1]);
    assert_eq!(prepared.viewport_pixels, viewport_pixels);
    assert_eq!(
        prepared.estimated_shaded_pixels,
        3 * viewport_pixels + 12 * 8
    );
    assert_eq!(prepared.estimated_overdraw_thousandths, 3015);
    assert_eq!(prepared.estimated_overdraw(), 3.015);
    assert_eq!(prepared.pass_pixel_traffic, viewport_pixels);

    let (first, record, pixels) = record_frame(&gpu, &renderer, &mut state);
    assert!(record.draw_calls > 0 && record.draw_calls <= u64::from(first.draw_calls));
    assert!(first.pass_pixel_traffic > viewport_pixels);
    assert!(first.layer_pass_count > 0 && first.filter_pass_count >= 2);
    assert!(first.layer_attachment_bytes > 0 && first.backdrop_attachment_bytes > 0);
    assert_eq!(
        first.peak_offscreen_attachment_bytes,
        first.layer_attachment_bytes + first.backdrop_attachment_bytes
    );
    assert_eq!(
        first.peak_vram_estimate_bytes,
        first.atlas_bytes + first.peak_offscreen_attachment_bytes + first.instance_upload_bytes
    );
    assert!(first.peak_vram_estimate_bytes > 0 && first.backdrop_copy_bytes > 0);
    assert_eq!(pixels.len(), (SIZE[0] * SIZE[1]) as usize);
    assert!(pixels.iter().all(|pixel| pixel[3] == 255));
    assert_ne!(pixels[0], pixels[(SIZE[0] * 10 + 14) as usize]);
    capture_artifact("plan39-renderer-stats.png", SIZE, &pixels);

    let allocations = allocation_counter::measure(|| {
        for _ in 0..4 {
            let hit = renderer
                .prepare(&mut state, queue, &list, KEY, SURFACE)
                .unwrap();
            assert_eq!(hit, state.last_stats());
            assert_eq!(
                state.prepare_reuse_outcome(),
                Some(PrepareReuseOutcome::Hit)
            );
            assert_eq!(hit, prepared.with(|stats| stats.instance_upload_bytes = 0));
        }
    });
    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
    let (replayed, replay_record, replay_pixels) = record_frame(&gpu, &renderer, &mut state);
    assert_eq!(
        replayed,
        first.with(|stats| {
            stats.peak_vram_estimate_bytes -= stats.instance_upload_bytes;
            stats.instance_upload_bytes = 0;
        })
    );
    assert_eq!(replay_record, record);
    assert_eq!(replay_pixels, pixels);
    for enabled in [true, false] {
        list.set_debug_labels_enabled(enabled);
        for i in 0..list.commands().len() {
            match list.commands()[i] {
                DrawCmd::PushLayer { .. } => list.record_debug_label(i as u32, "WaterCard::&tank"),
                DrawCmd::BackdropBlur { .. } => {
                    list.record_debug_label(i as u32, "WaterCard::&glass")
                }
                _ => (),
            }
        }
        renderer
            .prepare(&mut state, queue, &list, KEY, SURFACE)
            .unwrap();
        let (stats, draws, captured) = record_frame(&gpu, &renderer, &mut state);
        assert_eq!(stats.draw_calls, first.draw_calls);
        assert_eq!(draws, record);
        if enabled {
            capture_artifact("plan39-capture-enabled.png", SIZE, &captured);
        }
        assert_eq!(captured, pixels);
    }
}

#[test]
fn scroll_fast_path_and_offset_reuse_report_exact_clipped_coverage() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let mut list = DrawList::new();
    // Stationary quad: 8x4 logical at scale 2.0 => 16x8 = 128 physical pixels.
    list.push_quad(
        Rect::new(0.0, 0.0, 8.0, 4.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    // Clipped scroll viewport: y in [8, 28] (48x20 logical = 96x40 physical).
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        0.0, 8.0, 48.0, 20.0,
    ))));
    list.push_transform(identity);
    // Moving quad: 20x10 logical at (4, 10). Projected AA adds 0.75 logical px per side
    // at scale 2.0 => [3.25, 9.25]..[24.75, 20.75] => 44x24 = 1056 physical pixels.
    list.push_quad(
        Rect::new(4.0, 10.0, 20.0, 10.0),
        Color::from_linear(1.0, 0.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PopTransform);
    list.push(DrawCmd::PopClip);

    let viewport_pixels = u64::from(SIZE[0]) * u64::from(SIZE[1]);
    let initial = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            KEY,
            SURFACE,
            fret_wgpu::PrepareConfig::new().with_scroll_offsets(&[(2, [0.0, 0.0])]),
        )
        .unwrap();
    assert_eq!(initial.viewport_pixels, viewport_pixels);
    assert_eq!(initial.estimated_shaded_pixels, 128 + 1056);
    assert_eq!(initial.estimated_overdraw_thousandths, 192);
    assert_eq!(initial.estimated_overdraw(), 0.192);

    // Offset-only reuse: shift down 12 logical px so the moving quad is partially clipped
    // against y = 28 ([21.25..28.0] => [42..56] => 44x14 = 616 physical pixels).
    let shifted = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            KEY,
            SURFACE,
            fret_wgpu::PrepareConfig::new().with_scroll_offsets(&[(2, [0.0, 12.0])]),
        )
        .unwrap();
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Miss(
            PrepareFallbackReason::ScrollOffsets
        ))
    );
    assert_eq!(shifted.instance_upload_bytes, 16);
    assert_eq!(shifted.estimated_shaded_pixels, 128 + 616);
    assert_eq!(shifted.estimated_overdraw_thousandths, 121);
    assert_eq!(shifted.estimated_overdraw(), 0.121);
    assert_eq!(state.last_stats(), shifted);

    let allocations = allocation_counter::measure(|| {
        let steady = renderer
            .prepare_with(
                &mut state,
                &queue,
                &list,
                KEY,
                SURFACE,
                fret_wgpu::PrepareConfig::new().with_scroll_offsets(&[(2, [0.0, 12.0])]),
            )
            .unwrap();
        assert_eq!(steady.instance_upload_bytes, 0);
        assert_eq!(steady.estimated_shaded_pixels, 128 + 616);
    });
    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));

    // Scroll the moving quad completely past the clip bottom while staying inside overscan.
    let offscreen = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            KEY,
            SURFACE,
            fret_wgpu::PrepareConfig::new().with_scroll_offsets(&[(2, [0.0, 30.0])]),
        )
        .unwrap();
    assert_eq!(offscreen.instance_upload_bytes, 16);
    assert_eq!(offscreen.estimated_shaded_pixels, 128);
    assert_eq!(offscreen.estimated_overdraw_thousandths, 20);
    assert_eq!(offscreen.estimated_overdraw(), 0.02);
}

#[test]
fn sdr_intermediate_presentation_accounts_for_fullscreen_blit_traffic() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut sdr_blit = renderer
        .create_sdr_surface_pass_state(wgpu::TextureFormat::Rgba8Unorm, SIZE, false)
        .unwrap();
    let mut sdr_direct = renderer
        .create_sdr_surface_pass_state(wgpu::TextureFormat::Rgba8Unorm, SIZE, true)
        .unwrap();
    let viewport_pixels = u64::from(SIZE[0]) * u64::from(SIZE[1]);

    let mut plain = DrawList::new();
    plain.push_quad(
        Rect::new(0.0, 0.0, 48.0, 32.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );

    let direct_stats = renderer
        .prepare(&mut sdr_direct, &queue, &plain, KEY, SURFACE)
        .unwrap();
    assert_eq!(direct_stats.pass_pixel_traffic, viewport_pixels);

    let blit_fresh = renderer
        .prepare(&mut sdr_blit, &queue, &plain, KEY, SURFACE)
        .unwrap();
    assert_eq!(blit_fresh.pass_pixel_traffic, 2 * viewport_pixels);

    let blit_hit = renderer
        .prepare(&mut sdr_blit, &queue, &plain, KEY, SURFACE)
        .unwrap();
    assert_eq!(
        sdr_blit.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Hit)
    );
    assert_eq!(blit_hit.pass_pixel_traffic, 2 * viewport_pixels);
    assert_eq!(
        blit_hit,
        blit_fresh.with(|stats| stats.instance_upload_bytes = 0)
    );

    // Prepass without layers still preserves the fullscreen presentation blit pass traffic.
    let mut encoder = device.create_command_encoder(&debug_labels::encoder_descriptor(
        debug_labels::ENCODER_HOST_FRAME,
    ));
    renderer
        .prepare_layers(
            &mut sdr_blit,
            &mut encoder,
            SIZE,
            BackdropSource::Clear(wgpu::Color::TRANSPARENT),
        )
        .unwrap();
    assert_eq!(
        sdr_blit.last_stats().pass_pixel_traffic,
        2 * viewport_pixels
    );
    assert!(sdr_blit.last_stats().peak_offscreen_attachment_bytes > 0);
    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("fret.wgpu.stats_test.sdr_output"),
        size: wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    renderer
        .render_screen_to_texture_with_slots(
            &sdr_blit,
            &mut encoder,
            &output,
            wgpu::Color::TRANSPARENT,
            |_, _| {},
        )
        .unwrap();
    let _ = pollster::block_on(submit_checked(&device, &queue, encoder)).unwrap();

    // Cached layer reuse also preserves the fullscreen presentation blit pass traffic.
    let mut layered = DrawList::new();
    layered.push(DrawCmd::PushLayer {
        bounds: Rect::new(4.0, 4.0, 12.0, 8.0),
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        effect: None,
    });
    layered.push_quad(
        Rect::new(4.0, 4.0, 12.0, 8.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    layered.push(DrawCmd::PopLayer);

    let layer_pixels = 24_u64 * 16;
    renderer
        .prepare(&mut sdr_blit, &queue, &layered, KEY, SURFACE)
        .unwrap();
    let mut encoder = device.create_command_encoder(&debug_labels::encoder_descriptor(
        debug_labels::ENCODER_HOST_FRAME,
    ));
    let prepass = renderer
        .prepare_layers_cached(
            &mut sdr_blit,
            &mut encoder,
            SIZE,
            BackdropSource::Clear(wgpu::Color::TRANSPARENT),
        )
        .unwrap();
    assert_eq!(prepass.state().last_stats().layer_pass_count, 1);
    assert_eq!(
        prepass.state().last_stats().pass_pixel_traffic,
        2 * viewport_pixels + layer_pixels
    );
    let _ = pollster::block_on(submit_checked(&device, &queue, encoder)).unwrap();
    prepass.confirm_submitted();

    renderer
        .prepare(&mut sdr_blit, &queue, &layered, KEY, SURFACE)
        .unwrap();
    assert_eq!(
        sdr_blit.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Hit)
    );
    let mut encoder = device.create_command_encoder(&debug_labels::encoder_descriptor(
        debug_labels::ENCODER_HOST_FRAME,
    ));
    let cached = renderer
        .prepare_layers_cached(
            &mut sdr_blit,
            &mut encoder,
            SIZE,
            BackdropSource::Clear(wgpu::Color::TRANSPARENT),
        )
        .unwrap();
    assert_eq!(cached.state().last_stats().layer_pass_count, 0);
    assert_eq!(
        cached.state().last_stats().pass_pixel_traffic,
        2 * viewport_pixels
    );
    cached.confirm_submitted();
}
