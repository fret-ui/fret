use fret_wgpu::{ReadbackError, Rgba8Readback};

use crate::gpu_harness::{headless_gpu_or_noop, isolated_gpu};

const SIZE: [u32; 2] = [3, 2];
const PIXELS: [[u8; 4]; 6] = [
    [188, 137, 0, 128],
    [0, 137, 99, 64],
    [20, 30, 40, 0],
    [11, 22, 33, 255],
    [29, 30, 31, 200],
    [8, 7, 6, 5],
];

#[test]
fn rgba8_readback_submits_caller_commands_and_preserves_gpu_bytes() {
    let (_, device, queue) = headless_gpu_or_noop();
    let readback = Rgba8Readback::new(SIZE, &device.limits()).unwrap();
    let make_texture = || {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("RGBA8 readback test texture"),
            size: readback.extent(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let upload = make_texture();
    let target = make_texture();
    queue.write_texture(
        upload.as_image_copy(),
        PIXELS.as_flattened(),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(12),
            rows_per_image: None,
        },
        readback.extent(),
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_texture(
        upload.as_image_copy(),
        target.as_image_copy(),
        readback.extent(),
    );
    let bytes = readback.read(&device, &queue, encoder, &target).unwrap();
    assert_eq!(bytes.len(), PIXELS.as_flattened().len());
    if device.adapter_info().backend != wgpu::Backend::Noop {
        assert_eq!(bytes, PIXELS.as_flattened());
    }
}

#[test]
fn rgba8_readback_rejects_failed_submission_instead_of_returning_zeros() {
    let (_, device, queue) = isolated_gpu();
    let readback = Rgba8Readback::new(SIZE, &device.limits()).unwrap();
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("RGBA8 rejected readback test texture"),
        size: readback.extent(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let encoder = device.create_command_encoder(&Default::default());
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    target.destroy();
    let result = readback.read(&device, &queue, encoder, &target);
    let _ = pollster::block_on(validation.pop());
    assert!(
        matches!(result, Err(ReadbackError::SubmissionRejected)),
        "expected ReadbackError::SubmissionRejected, got {result:?}"
    );
}
