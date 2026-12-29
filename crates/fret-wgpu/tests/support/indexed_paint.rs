use fret_render::DrawList;
use fret_wgpu::{ExternalTextureDesc, PassTargetKey, TextureSamplerDesc, WgpuUiRenderer};

use crate::gpu_harness::noop_gpu;

#[path = "../../src/renderer/indexed_paint/fixture.rs"]
mod fixture;
use fixture::{QUAD, SURFACE, TARGET, extract};

#[test]
fn wave3c_double_buffered_draw_lists_reuse_byte_identical_paint() {
    let (adapter, device, queue) = noop_gpu();
    let mut renderer = fixture::setup(&device, &adapter);
    let mut state = renderer.create_pass_state();
    let mut front = DrawList::new();
    let mut back = DrawList::new();
    extract(&mut front, QUAD, [0.25, 0.5], 1);
    extract(&mut back, QUAD, [0.25, 0.5], 1);
    for (list, paint_bytes) in [
        (&front, 176 + 48),
        (&back, 0),
        (&front, 0),
        (&back, 0),
        (&front, 0),
    ] {
        let stats = renderer
            .prepare(&mut state, &queue, list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(stats.instance_upload_bytes, 2 * 64 + paint_bytes);
        queue.submit([]);
    }
    extract(&mut back, QUAD, [0.5, 0.5], 1);
    for (list, paint_bytes) in [(&back, 176), (&front, 0)] {
        let stats = renderer
            .prepare(&mut state, &queue, list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(stats.instance_upload_bytes, 2 * 64 + paint_bytes);
        queue.submit([]);
    }
}

#[test]
fn adapter_request_uses_supported_limits_and_records_indexed_paint() {
    use fret_wgpu::{RendererRequirements, UiRenderPass};
    let (adapter, _, _) = crate::gpu_harness::headless_gpu();
    let request = RendererRequirements::for_adapter(&adapter);
    let limits = adapter.limits();
    assert!(request.required_limits().check_limits(&limits));
    assert!(adapter.features().contains(request.required_features()));
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: request.required_limits(),
        required_features: request.required_features(),
        ..Default::default()
    }))
    .unwrap();
    let mut renderer = fixture::setup(&device, &adapter);
    let caps = renderer.capabilities();
    assert!(caps.storage_buffers);
    assert_eq!(
        caps.indexed_gradients,
        limits.max_storage_buffers_per_shader_stage >= 3
    );
    assert_eq!(
        caps.indexed_bg_images,
        caps.indexed_gradients && limits.max_samplers_per_shader_stage >= 3
    );
    assert_eq!(
        caps.anisotropic_filtering,
        request
            .required_downlevel_flags()
            .contains(wgpu::DownlevelFlags::ANISOTROPIC_FILTERING)
    );
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    extract(&mut list, QUAD, [0.25, 0.5], 1);
    let prepared = renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE);
    if !caps.indexed_bg_images {
        assert!(matches!(
            prepared,
            Err(fret_wgpu::RenderError::UnsupportedIndexedPaint)
        ));
        return;
    }
    prepared.unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback =
        crate::pixel_fixtures::record_pixels(&device, &mut encoder, TARGET, None, |pass| {
            renderer
                .render_screen(
                    &state,
                    &mut UiRenderPass::new(pass, [crate::pixel_fixtures::SIDE; 2]),
                )
                .unwrap();
        });
    let pixels: Vec<[u8; 4]> =
        crate::gpu_harness::read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    assert!(crate::pixel_fixtures::at(&pixels, 16, 16)[3] > 0);
}
