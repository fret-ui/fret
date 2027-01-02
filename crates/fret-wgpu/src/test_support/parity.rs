//! GPU texture upload, rendering, and comparisons for the shared DrawList cases.

use fret_render::{
    UiSurface,
    test_support::{
        Case, SIZE, Scene, TEXTURE_ID, Texture, hdr_reference_pixels, linear_to_rgba8,
        premultiplied_srgb,
    },
};
use wgpu::{AddressMode, TextureFormat};

use crate::{
    AlphaMode, ColorTransfer, ExternalTextureDesc, PassTargetKey, TextureSamplerDesc, UiRenderPass,
    WgpuUiRenderer,
};

use super::{GpuContext, OffscreenTarget, read_pixels, record_offscreen, write_texture};

/// Attachment formats exercised by this case.
pub fn formats(case: Case) -> &'static [TextureFormat] {
    use TextureFormat::{Rgb10a2Unorm, Rgba8UnormSrgb, Rgba16Float};
    if case == Case::HdrTones {
        &[Rgba8UnormSrgb, Rgba16Float, Rgb10a2Unorm]
    } else {
        &[Rgba8UnormSrgb]
    }
}

/// Uploads an external texture with the scene's mip chain or a dummy white texture.
pub fn upload_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: Option<&Texture>,
) -> (wgpu::Texture, AddressMode) {
    let [width, height] = image.map_or([1, 1], Texture::extent);
    let mip_colors = image.map_or(&[][..], Texture::higher_mips);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("DrawList parity fixture"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1 + mip_colors.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    write_texture(
        queue,
        &texture,
        image.map_or(&[255; 4][..], Texture::texels),
    );
    for (index, &color) in mip_colors.iter().enumerate() {
        let mip_level = index as u32 + 1;
        let size = texture
            .size()
            .mip_level_size(mip_level, texture.dimension());
        let pixels = vec![color; (size.width * size.height) as usize];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level,
                ..texture.as_image_copy()
            },
            pixels.as_flattened(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: None,
            },
            size,
        );
    }
    let address = if image.is_some_and(Texture::repeats) {
        AddressMode::Repeat
    } else {
        AddressMode::ClampToEdge
    };
    (texture, address)
}

/// Renders a scene using the native renderer and reads back the raw attachment bytes.
pub fn render_scene(
    context: &GpuContext,
    renderer: &mut WgpuUiRenderer,
    scene: &Scene,
    format: TextureFormat,
) -> Vec<u8> {
    let (_, device, queue) = context;
    if scene.texture().is_some() {
        let (texture, address) = upload_texture(device, queue, scene.texture());
        renderer
            .register_external_texture(
                TEXTURE_ID,
                ExternalTextureDesc::from_texture(
                    texture,
                    ColorTransfer::Linear,
                    AlphaMode::Straight,
                    TextureSamplerDesc::LINEAR.with(|sampler| {
                        sampler.address_mode_u = address;
                        sampler.address_mode_v = address;
                    }),
                ),
            )
            .unwrap();
    }
    let key = PassTargetKey::new(format);
    let [width, height] = SIZE.map(|edge| edge as f32);
    let mut state = renderer.create_pass_state();
    renderer
        .prepare(
            &mut state,
            queue,
            scene.draw_list(),
            key,
            UiSurface::Offscreen {
                width,
                height,
                scale_factor: 1.0,
            },
        )
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(SIZE, key),
        |pass| renderer.render_screen(&state, &mut UiRenderPass::new(pass, SIZE)),
    )
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

/// Compares every attachment pixel and supplies sRGB previews of the result, reference, and diff.
/// SDR comparison allows two RGB code points and one alpha code point for dithering and quantization.
#[track_caller]
pub fn assert_pixels(
    backend: &str,
    case: Case,
    format: TextureFormat,
    pixels: &[u8],
    cpu: &[[u8; 4]],
    capture: impl FnOnce(&str, &[[u8; 4]], &[[u8; 4]], &[[u8; 4]]),
) {
    let name = format!("{}-{format:?}-{backend}", case.name());
    let mut errors = 0;
    let mut compare = |i: usize, actual: [f32; 4], expected: [f32; 4], tolerance: [f32; 4]| {
        if !actual
            .into_iter()
            .zip(expected)
            .zip(tolerance)
            .all(|((a, b), limit)| (a - b).abs() <= limit)
        {
            if errors < 12 {
                eprintln!(
                    "{name} @ ({}, {}): {actual:?} vs {expected:?}",
                    i % SIZE[0] as usize,
                    i / SIZE[0] as usize
                );
            }
            errors += 1;
        }
    };
    let [actual_image, expected_image] = if format == TextureFormat::Rgba8UnormSrgb {
        let (actual, tail) = pixels.as_chunks::<4>();
        assert!(tail.is_empty());
        assert_eq!(actual.len(), cpu.len(), "{name}");
        let expected: Vec<_> = cpu.iter().copied().map(premultiplied_srgb).collect();
        for (i, (&actual, &expected)) in actual.iter().zip(&expected).enumerate() {
            compare(
                i,
                actual.map(f32::from),
                expected.map(f32::from),
                if case.is_oklch() {
                    [1.0; 4]
                } else {
                    [2.0, 2.0, 2.0, 1.0]
                },
            );
        }
        [actual.to_vec(), expected]
    } else {
        assert_eq!(case, Case::HdrTones);
        let stride = format.block_copy_size(None).unwrap() as usize;
        assert_eq!(pixels.len(), cpu.len() * stride, "{name}");
        let mut actual_image = Vec::with_capacity(cpu.len());
        let mut expected_image = Vec::with_capacity(cpu.len());
        for (i, (pixel, linear)) in pixels
            .chunks_exact(stride)
            .zip(hdr_reference_pixels())
            .enumerate()
        {
            let (actual, expected, tolerance) = match format {
                TextureFormat::Rgba16Float => {
                    let [r, g, b, a] = *pixel.as_chunks::<2>().0.first_chunk::<4>().unwrap();
                    (
                        [r, g, b, a]
                            .map(|channel| positive_half_to_f32(u16::from_le_bytes(channel))),
                        linear,
                        [0.001; 4],
                    )
                }
                TextureFormat::Rgb10a2Unorm => {
                    let word = u32::from_le_bytes(pixel.try_into().unwrap());
                    let code = [
                        word & 1023,
                        word >> 10 & 1023,
                        word >> 20 & 1023,
                        word >> 30,
                    ];
                    let range = [1023.0, 1023.0, 1023.0, 3.0];
                    let actual = std::array::from_fn(|ch| code[ch] as f32 / range[ch]);
                    let expected = std::array::from_fn(|ch| {
                        (linear[ch].min(1.0) * range[ch]).round() / range[ch]
                    });
                    (
                        actual,
                        expected,
                        [
                            1.0 / 1023.0 + f32::EPSILON,
                            1.0 / 1023.0 + f32::EPSILON,
                            1.0 / 1023.0 + f32::EPSILON,
                            0.0,
                        ],
                    )
                }
                _ => panic!("unexpected parity attachment {format:?}"),
            };
            compare(i, actual, expected, tolerance);
            // Normalize highlights for the float preview so the above-white swatch stays visible.
            let preview = |mut pixel: [f32; 4]| {
                if format == TextureFormat::Rgba16Float {
                    for channel in &mut pixel[..3] {
                        *channel *= 0.5;
                    }
                }
                linear_to_rgba8(pixel)
            };
            actual_image.push(preview(actual));
            expected_image.push(preview(expected));
        }
        [actual_image, expected_image]
    };
    let diff = actual_image
        .iter()
        .zip(&expected_image)
        .map(|(&a, &b)| {
            let [r, g, b, alpha] = super::channel_deltas(a, b);
            [r.max(alpha), g.max(alpha), b.max(alpha), 255]
        })
        .collect::<Vec<_>>();
    capture(&name, &actual_image, &expected_image, &diff);
    assert_eq!(errors, 0, "{name}");
}

/// Decodes a nonnegative finite half-float read back from an RGBA16Float attachment.
pub fn positive_half_to_f32(bits: u16) -> f32 {
    assert!(
        bits < 0x7c00,
        "expected a nonnegative finite half, got {bits:#06x}"
    );
    let exponent = i32::from(bits >> 10);
    let significand = (bits & 0x03ff) + if exponent == 0 { 0 } else { 0x0400 };
    f32::from(significand) * 2.0_f32.powi(exponent.max(1) - 25)
}
