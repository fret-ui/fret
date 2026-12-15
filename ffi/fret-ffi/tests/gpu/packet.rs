#![forbid(unsafe_code)]
#[path = "../../../../crates/fret-wgpu/tests/support/gpu_harness.rs"]
pub mod gpu;
use wgpu::{util::DeviceExt, *};
#[path = "../support/packet_scene.rs"]
mod fixture;

#[test]
fn indexed_paints_match_cpu_on_both_gpu_paths() {
    assert_matches_cpu("indexed-paints", &fixture::scene(), TestTexture::BASE, 6);
}

#[test]
fn background_images_filter_the_base_mip_with_clamp_addressing() {
    let base = fixture::mip_base_texels();
    let texture = TestTexture {
        extent: fixture::MIP_BASE_SIZE,
        base: base.as_flattened(),
        mip_colors: &[
            [0, 0, 255, 255],
            [255, 255, 0, 255],
            [255, 0, 255, 255],
            [0, 255, 255, 255],
        ],
        address: AddressMode::Repeat,
    };
    let cpu = assert_matches_cpu(
        "minified-bg-image",
        &fixture::minified_background(),
        texture,
        1,
    );
    assert_eq!(cpu[48 * 10 + 8], [255, 0, 0, 255]);
    assert_eq!(cpu[48 * 10 + 39], [0, 255, 0, 255]);
}

#[test]
fn oklab_gradients_clamp_before_blending_translucent_color() {
    let cpu = assert_matches_cpu(
        "oklab-over-color",
        &fixture::oklab_over_color(),
        TestTexture::BASE,
        3,
    );
    let indexed = cpu[48 * 9 + 24];
    let decoration = cpu[48 * 27 + 24];
    assert_eq!(indexed[3], 255);
    assert_eq!(decoration[3], 255);
    // Out-of-gamut Oklab midpoints clamp to >= 0 before alpha blending on both paths,
    // leaving the translucent red backdrop contribution intact (0.5 * 0.25 -> sRGB ~85, +/-1 LSB IGN).
    assert!(
        indexed
            .into_iter()
            .zip(decoration)
            .all(|(a, b)| a.abs_diff(b) <= 1),
        "{indexed:?} vs {decoration:?}"
    );
    assert!(
        indexed[0] >= 84 && decoration[0] >= 84,
        "{indexed:?} vs {decoration:?}"
    );
}

struct TestTexture<'a> {
    extent: [u32; 2],
    base: &'a [u8],
    mip_colors: &'a [[u8; 4]],
    address: AddressMode,
}

impl TestTexture<'_> {
    const BASE: Self = Self {
        extent: [4, 2],
        base: &fixture::TEXELS,
        mip_colors: &[],
        address: AddressMode::ClampToEdge,
    };

    fn upload(&self, device: &Device, queue: &Queue, format: TextureFormat) -> Texture {
        let [width, height] = self.extent;
        let texture = device.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: (self.mip_colors.len() + 1) as u32,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        gpu::write_texture(queue, &texture, self.base);
        for (index, &color) in self.mip_colors.iter().enumerate() {
            let mip_level = index as u32 + 1;
            let size = texture
                .size()
                .mip_level_size(mip_level, TextureDimension::D2);
            let pixels = vec![color; (size.width * size.height) as usize];
            queue.write_texture(
                TexelCopyTextureInfo {
                    mip_level,
                    ..texture.as_image_copy()
                },
                bytemuck::cast_slice(&pixels),
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: None,
                },
                size,
            );
        }
        texture
    }
}

fn assert_matches_cpu(
    name: &str,
    list: &fret_render::DrawList,
    texture: TestTexture<'_>,
    instances: u32,
) -> Vec<[u8; 4]> {
    use fret_wgpu::{
        AlphaMode, ColorTransfer, ExternalTextureDesc, PassTargetKey, TextureSamplerDesc,
        UiRenderPass, WgpuUiRenderer,
    };
    let cpu = fixture::cpu_pixels(list, texture.extent, texture.base);
    let mut packet = fret_ffi::PacketBuilder::default();
    let frame = packet
        .prepare(list, &fret_render::font_resolver(|_| None), [48., 36.], 1.)
        .unwrap();
    assert_eq!(frame.auxiliary.start, instances * 8 * 16);
    let (adapter, device, queue) = gpu::headless_gpu();
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(include_str!("../../shaders/packet.wgsl").into()),
    });
    let format = TextureFormat::Rgba8UnormSrgb;
    let pipe = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: Some("packet_vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("packet_fs"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let target = gpu::texture(
        &device,
        48,
        36,
        format,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    );
    let src = texture.upload(&device, &queue, format);
    let address = texture.address;
    let key = PassTargetKey::new(format);
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    renderer
        .register_external_texture(
            fret_render::TextureId(1),
            ExternalTextureDesc::from_texture(
                src.clone(),
                ColorTransfer::Linear,
                AlphaMode::Straight,
                TextureSamplerDesc::LINEAR.with(|sampler| {
                    sampler.address_mode_u = address;
                    sampler.address_mode_v = address;
                }),
            ),
        )
        .unwrap();
    renderer
        .prepare(
            &mut state,
            &queue,
            list,
            key,
            fret_render::UiSurface::Offscreen {
                width: 48.,
                height: 36.,
                scale_factor: 1.,
            },
        )
        .unwrap();
    let mut encoder = device.create_command_encoder(&Default::default());
    let native = gpu::record_offscreen(
        &device,
        &mut encoder,
        gpu::OffscreenTarget::new([48, 36], key),
        |pass| renderer.render_screen(&state, &mut UiRenderPass::new(pass, [48, 36])),
    )
    .unwrap();
    let native: Vec<[u8; 4]> = gpu::read_pixels(&device, queue.submit([encoder.finish()]), &native);
    let view = src.create_view(&Default::default());
    let sampler = device.create_sampler(&SamplerDescriptor {
        address_mode_u: address,
        address_mode_v: address,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..Default::default()
    });
    let buffer = |usage, contents: &[u8]| {
        device.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents,
            usage,
        })
    };
    let words = buffer(
        BufferUsages::STORAGE,
        bytemuck::cast_slice(packet.instance_words()),
    );
    let globals = buffer(
        BufferUsages::UNIFORM,
        bytemuck::cast_slice(&[
            0,
            0,
            (1f32 / 48.).to_bits(),
            (1f32 / 36.).to_bits(),
            1f32.to_bits(),
            0,
            frame.auxiliary.start / 16,
            0,
        ]),
    );
    let group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: words.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(&view),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::TextureView(&view),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::Sampler(&sampler),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &target.create_view(&Default::default()),
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..4, 0..instances);
    }
    let rb = gpu::copy_pixels(&device, &mut encoder, &target);
    let pixels: Vec<[u8; 4]> = gpu::read_pixels(&device, queue.submit([encoder.finish()]), &rb);
    // Convert straight CPU pixels to the premultiplied sRGB attachment representation.
    let mut reference = cpu.as_chunks::<4>().0.to_vec();
    for rgba in &mut reference {
        let a = rgba[3] as f32 / 255.;
        for c in &mut rgba[..3] {
            let v = (*c as f32) / 255.;
            let v = if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            } * a;
            let v = if v <= 0.0031308 {
                v * 12.92
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            };
            *c = (v * 255.).round() as u8;
        }
    }
    let cpu = &reference[..];
    for (backend, pixels) in [("ffi-packet", pixels), ("native-wgpu", native)] {
        assert_eq!(pixels.len(), cpu.len());
        let mut errors = 0;
        let diff: Vec<_> = pixels
            .iter()
            .zip(cpu)
            .enumerate()
            .map(|(i, (&a, &b))| {
                let mut v = gpu::channel_deltas(a, b);
                if v[3] > 1 || v.iter().any(|&c| c > 2) {
                    if errors < 12 {
                        println!("{},{}: {:?} {:?}", i % 48, i / 48, a, b);
                    }
                    errors += 1;
                }
                v[3] = 255;
                v
            })
            .collect();
        gpu::capture_parity_artifacts([48, 36], &format!("{name}-{backend}"), &pixels, cpu, &diff);
        assert_eq!(errors, 0, "{name} ({backend})");
    }
    reference
}
