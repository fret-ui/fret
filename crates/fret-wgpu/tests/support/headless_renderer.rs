use fret_render::raster::{
    GlyphRasterizer, GlyphVariant, MAX_MASK_EXTENT, RasterContent, RasterImage,
};
use fret_render::{DrawList, FontScope, FontSource, GlyphKey, UiSurface};
use fret_wgpu::{
    AsyncReadbackQueue, FrameRingUpload, PassTargetKey, ReadbackError, RenderError, Rgba8Readback,
    SandboxRenderQuota, StagingRing, WgpuUiRenderer,
};
use skrifa::{FontRef, MetadataProvider};

use crate::gpu_harness::noop_gpu;

const SIZE: [u32; 2] = [3, 2];
const PIXELS: [[u8; 4]; 6] = [
    [188, 137, 0, 128],
    [0, 137, 99, 64],
    [20, 30, 40, 0],
    [11, 22, 33, 255],
    [29, 30, 31, 200],
    [8, 7, 6, 5],
];

fn rgba8_texture(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("readback test texture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

#[test]
fn async_queue_rejects_bad_extents_and_caps_outstanding_tickets() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let texture = rgba8_texture(&device, SIZE);
    let mut copies = AsyncReadbackQueue::new(1);
    let mut encoder = device.create_command_encoder(&Default::default());
    assert!(matches!(
        copies.enqueue_copy(&device, &mut encoder, &texture, [0, 2]),
        Err(ReadbackError::Size(_))
    ));
    assert!(matches!(
        copies.enqueue_copy(&device, &mut encoder, &texture, [1, 2]),
        Err(ReadbackError::SourceTexture(_))
    ));
    let ticket = copies
        .enqueue_copy(&device, &mut encoder, &texture, SIZE)
        .unwrap();
    assert!(copies.try_take().is_none());
    assert_eq!(copies.poll_ready(&device).unwrap(), 0);
    let mut second = device.create_command_encoder(&Default::default());
    assert!(matches!(
        copies.enqueue_copy(&device, &mut second, &texture, SIZE),
        Err(ReadbackError::QueueFull)
    ));
    drop(encoder);
    assert!(
        matches!(copies.try_take(), Some((found, Err(ReadbackError::MapFailed))) if found == ticket)
    );
    let ticket = copies
        .enqueue_copy(&device, &mut second, &texture, SIZE)
        .unwrap();
    queue.submit([second.finish()]);
    assert_eq!(copies.poll_ready(&device).unwrap(), 0);
    assert!(copies.confirm_submitted(ticket));
    assert_eq!(copies.poll_ready(&device).unwrap(), 1);
    let (found, pixels) = copies.try_take().unwrap();
    assert_eq!(found, ticket);
    assert_eq!(pixels.unwrap().len(), PIXELS.as_flattened().len());
}

#[test]
fn reuse_of_an_early_slot_cannot_starve_an_older_ready_ticket() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let texture = rgba8_texture(&device, SIZE);
    let mut copies = AsyncReadbackQueue::new(2);
    let mut waiting = device.create_command_encoder(&Default::default());
    let oldest = copies
        .enqueue_copy(&device, &mut waiting, &texture, SIZE)
        .unwrap();
    let submit = |copies: &mut AsyncReadbackQueue| {
        let mut encoder = device.create_command_encoder(&Default::default());
        let ticket = copies
            .enqueue_copy(&device, &mut encoder, &texture, SIZE)
            .unwrap();
        queue.submit([encoder.finish()]);
        assert!(copies.confirm_submitted(ticket));
        copies.poll_ready(&device).unwrap();
        ticket
    };
    let next = submit(&mut copies);
    assert_eq!(copies.try_take().unwrap().0, next);
    let older_ready = submit(&mut copies);
    queue.submit([waiting.finish()]);
    assert!(copies.confirm_submitted(oldest));
    assert_eq!(copies.poll_ready(&device).unwrap(), 2);
    assert_eq!(copies.try_take().unwrap().0, oldest);
    let newest = submit(&mut copies);
    assert_eq!(copies.try_take().unwrap().0, older_ready);
    assert_eq!(copies.try_take().unwrap().0, newest);
}

#[test]
fn async_queue_can_be_dropped_before_submission_or_while_mapping() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let texture = rgba8_texture(&device, SIZE);
    for submit_first in [false, true] {
        let mut copies = AsyncReadbackQueue::new(1);
        let mut encoder = device.create_command_encoder(&Default::default());
        copies
            .enqueue_copy(&device, &mut encoder, &texture, SIZE)
            .unwrap();
        let buffer = encoder.finish();
        if submit_first {
            queue.submit([buffer]);
            drop(copies);
        } else {
            drop(copies);
            queue.submit([buffer]);
        }
        device.poll(wgpu::PollType::Poll).unwrap();
    }
}

#[test]
fn rgba8_readback_checks_padded_size_and_row_overflow() {
    let limits = wgpu::Limits {
        max_texture_dimension_2d: u32::MAX,
        max_buffer_size: 511,
        ..Default::default()
    };
    for size in [[0, 1], SIZE, [u32::MAX / 4 + 2, 1], [u32::MAX / 4, 1]] {
        assert!(matches!(
            Rgba8Readback::new(size, &limits),
            Err(ReadbackError::Size(rejected)) if rejected == size
        ));
    }
    assert!(Rgba8Readback::new([3, 1], &limits).is_ok());
}

#[test]
fn explicit_attachment_rejects_sandboxed_world_space() {
    use fret_render::{Color, Rect};

    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut quota = SandboxRenderQuota::default();
    quota.max_pixel_flux = 4;
    let mut state = renderer.create_sandbox_pass_state(quota);
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm)
        .with_depth_format(wgpu::TextureFormat::Depth32Float);
    let surface = UiSurface::WorldSpace3D {
        width: 2.0,
        height: 2.0,
        pixels_per_unit: 1.0,
        raster_scale: 1.0,
        model_matrix: glam::Mat4::IDENTITY.to_cols_array_2d(),
    };
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 2.0, 2.0),
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    let config = || fret_wgpu::PrepareConfig::new().with_attachment_extent([4096; 2]);
    assert!(matches!(
        renderer.prepare_with(&mut state, &queue, &list, target, surface, config()),
        Err(RenderError::UnsupportedDrawCommand)
    ));
    let mut belt = wgpu::util::StagingBelt::new(device.clone(), 1024);
    assert!(matches!(
        renderer.prepare_staged(
            &mut state,
            &list,
            target,
            surface,
            fret_wgpu::InstanceUpload {
                queue: &queue,
                encoder: &mut encoder,
                belt: &mut belt
            },
            config(),
        ),
        Err(RenderError::UnsupportedDrawCommand)
    ));
    let mut ring = StagingRing::new(&device);
    ring.begin_frame().unwrap();
    assert!(matches!(
        renderer.prepare_ring(
            &mut state,
            &list,
            target,
            surface,
            FrameRingUpload {
                encoder: &mut encoder,
                ring: &mut ring
            },
            config(),
        ),
        Err(RenderError::UnsupportedDrawCommand)
    ));
}

#[test]
fn stroked_glyph_uses_a_wider_monochrome_mask_with_a_hollow_center() {
    let font = FontRef::from_index(font_test_data::AHEM, 0).unwrap();
    let glyph = font.charmap().map('A').unwrap().to_u32() as u16;
    let mut context = GlyphRasterizer::default();
    let mut render = |stroke_q4| {
        let mut image = RasterImage::new();
        let source = FontSource {
            data: font_test_data::AHEM,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        };
        let variant = GlyphVariant {
            glyph: GlyphKey {
                font_id: 0,
                glyph_id: glyph,
                size_px_q4: 28 * 16,
            },
            stroke_q4,
            subpixel_x: 0,
            hint_mode: false,
        };
        let mut scaler = context
            .scale(FontScope::new(0, 0), source, variant, MAX_MASK_EXTENT)
            .unwrap();
        let bitmap = scaler.render_into(&mut image).unwrap();
        (image, bitmap)
    };
    let (fill, _) = render(0);
    let (stroke, bitmap) = render(6 * 16);
    let center = |image: &RasterImage| {
        let width = image.placement.width as usize;
        image.data[image.placement.height as usize / 2 * width + width / 2]
    };
    assert!(matches!(stroke.content, RasterContent::Mask));
    assert!(bitmap.outline);
    assert!((6..=7).contains(&(stroke.placement.width - fill.placement.width)));
    assert!((3..=4).contains(&(fill.placement.left - stroke.placement.left)));
    assert_eq!(center(&fill), 255);
    assert_eq!(center(&stroke), 0);
    assert!(stroke.data.contains(&255));
}

#[test]
fn scroll_uploads_only_changed_groups_inside_overscan() {
    use fret_render::{DrawCmd, Rect};

    let (adapter, device, queue) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let mut state = renderer.create_pass_state();
    let surface = UiSurface::Offscreen {
        width: 128.0,
        height: 128.0,
        scale_factor: 1.0,
    };
    let mut list = DrawList::new();
    for left in [8.0, 64.0] {
        list.push_transform(glam::Mat4::IDENTITY.to_cols_array_2d());
        list.push_quad(
            Rect::new(left, 191.5, 30.0, 18.0),
            fret_render::Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push(DrawCmd::PopTransform);
    }
    for (first, second, expected_bytes) in [
        (0.0, 0.0, 192),
        (-16.125, 0.0, 16),
        (-256.0, -22.5, 32),
        (-256.0, -22.5, 0),
    ] {
        let offsets = [(0, [0.0, first]), (3, [0.0, second])];
        let stats = renderer
            .prepare_with(
                &mut state,
                &queue,
                &list,
                target,
                surface,
                fret_wgpu::PrepareConfig::new().with_scroll_offsets(&offsets),
            )
            .unwrap();
        assert_eq!(stats.quad_instances, 2);
        assert_eq!(stats.instance_upload_bytes, expected_bytes);
        assert_eq!(stats.atlas_rasterizations, 0);
        queue.submit([]);
    }
    let outside = [(0, [0.0, -256.5]), (3, [0.0, -22.5])];
    assert!(matches!(
        renderer.prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            surface,
            fret_wgpu::PrepareConfig::new().with_scroll_offsets(&outside)
        ),
        Err(RenderError::InvalidDrawPayload)
    ));
}

#[test]
fn backdrop_capabilities_report_viewport_render_slot_and_depth_constraints() {
    use fret_wgpu::RendererCapabilities;

    let (adapter, device, _) = noop_gpu();
    let mut capabilities = RendererCapabilities::for_device(&adapter, &device);
    let supported = capabilities.backdrop_capabilities();
    assert!(supported.supported);
    assert!(supported.requires_full_attachment_viewport);
    assert!(supported.captures_render_slots);
    assert!(!supported.supports_custom_projection);

    let full = [0.0, 0.0, 1280.0, 720.0, 0.0, 1.0];
    let sub_viewport = [16.0, 24.0, 640.0, 360.0, 0.0, 1.0];
    let plain = PassTargetKey::new(wgpu::TextureFormat::Bgra8UnormSrgb);
    let compatible_depth = plain.with_depth_format(wgpu::TextureFormat::Depth32Float);
    let strict_depth = compatible_depth.with_depth_compare(wgpu::CompareFunction::Less);
    assert!(supported.supports_viewport([1280, 720], full));
    assert!(!supported.supports_viewport([1280, 720], sub_viewport));
    for size in [
        [0, 720],
        [device.limits().max_texture_dimension_2d + 1, 720],
    ] {
        let [width, height] = size;
        let viewport = [0.0, 0.0, width as f32, height as f32, 0.0, 1.0];
        assert!(!supported.supports_viewport(size, viewport));
    }
    assert!(supported.supports_target(compatible_depth));
    assert!(!supported.supports_target(strict_depth));

    capabilities.backdrop = false;
    let unsupported = capabilities.backdrop_capabilities();
    assert!(!unsupported.supports_viewport([1280, 720], full));
    assert!(!unsupported.supports_target(plain));
    assert!(!unsupported.supports_pass(plain, [1280, 720], full));
}
