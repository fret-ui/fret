#![cfg(not(target_arch = "wasm32"))]

#[path = "support/gpu_harness.rs"]
pub mod gpu_harness;

use fret_render::{BlendMode, ClipShape, Color, DrawCmd, DrawList, Rect, UiSurface};
use fret_wgpu::{
    BackdropSource, FrameStats, PassTargetKey, PrepareReuseOutcome, RecordStats, UiPassState,
    UiRenderPass, WgpuUiRenderer,
    debug_labels::{self, EncoderDebugGroup, RenderPassDebugGroup},
    submit_checked,
};
use gpu_harness::{
    GpuContext, OffscreenTarget, capture_artifact, headless_gpu, read_pixels, record_offscreen,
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
        color_matrix: None,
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
}
