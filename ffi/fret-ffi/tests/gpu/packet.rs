#![forbid(unsafe_code)]

use std::{io::BufWriter, path::PathBuf};

use fret_ffi::{
    FRET_CMD_DRAW, FRET_INSTANCE_STRIDE, FRET_LOAD, FRET_PASS_GRAPHICS,
    FRET_RESOURCE_EXTERNAL_TEXTURE, FRET_RESOURCE_NONE, FRET_RESOURCE_TARGET,
    FRET_TEXTURE_ALPHA_STRAIGHT, PacketBuilder,
};
use fret_render::{
    font_resolver,
    test_support::{CASES, SIZE, Scene, TEXTURE_ID},
};
use fret_wgpu::{
    PassTargetKey, WgpuUiRenderer,
    test_support::{self as gpu, parity},
};
use wgpu::{util::DeviceExt, *};

#[test]
fn draw_list_parity_matrix_matches_cpu_on_both_gpu_paths() {
    let context = gpu::headless_gpu();
    let (adapter, device, queue) = &context;
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("Fret packet shader"),
        source: ShaderSource::Wgsl(include_str!("../../shaders/packet.wgsl").into()),
    });
    let mut renderer = WgpuUiRenderer::new(device, adapter).unwrap();
    let mut packet = PacketBuilder::default();
    let mut pipelines = std::collections::HashMap::new();
    let artifacts = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR").map(PathBuf::from);
    for &case in CASES {
        let scene = case.build();
        let cpu = fret_cpu::test_support::render_scene(&scene);
        for &format in parity::formats(case) {
            let native = parity::render_scene(&context, &mut renderer, &scene, format);
            let pipe = pipelines
                .entry(format)
                .or_insert_with(|| pipeline(device, &module, format));
            let emitted = render_packet(device, queue, pipe, &scene, &mut packet, format);
            if case.is_oklch() {
                assert_eq!(emitted.len(), native.len());
                for (byte, (&ffi, &wgpu)) in emitted.iter().zip(&native).enumerate() {
                    assert!(
                        ffi.abs_diff(wgpu) <= 1,
                        "{} at byte {byte}: packet {ffi}, native {wgpu}",
                        case.name()
                    );
                }
            }
            for (backend, pixels) in [("ffi-packet", emitted), ("native-wgpu", native)] {
                parity::assert_pixels(
                    backend,
                    case,
                    format,
                    &pixels,
                    &cpu,
                    |name, gpu, cpu, diff| {
                        if let Some(directory) = &artifacts {
                            std::fs::create_dir_all(directory).unwrap();
                            for (label, pixels) in [("gpu", gpu), ("cpu", cpu), ("diff", diff)] {
                                let file = std::fs::File::create(
                                    directory.join(format!("{name}-{label}.png")),
                                )
                                .unwrap();
                                gpu::write_rgba_png(BufWriter::new(file), SIZE, pixels, true)
                                    .unwrap();
                            }
                        }
                    },
                );
            }
        }
    }
}

fn pipeline(device: &Device, module: &ShaderModule, format: TextureFormat) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("Fret packet parity pipeline"),
        layout: None,
        vertex: VertexState {
            module,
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
            module,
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
    })
}

fn render_packet(
    device: &Device,
    queue: &Queue,
    pipeline: &RenderPipeline,
    scene: &Scene,
    packet: &mut PacketBuilder,
    format: TextureFormat,
) -> Vec<u8> {
    let frame = packet
        .prepare(
            scene.draw_list(),
            &font_resolver(|_| None),
            SIZE.map(|edge| edge as f32),
            1.0,
        )
        .unwrap();
    assert_eq!(
        frame.auxiliary.start,
        scene.instance_count() * FRET_INSTANCE_STRIDE
    );
    let [pass] = packet.passes() else {
        panic!("{} needs one root graphics pass", scene.case().name())
    };
    assert_eq!(
        (pass.kind, pass.load, pass.target.kind),
        (FRET_PASS_GRAPHICS, FRET_LOAD, FRET_RESOURCE_TARGET),
        "{}",
        scene.case().name()
    );
    assert_eq!(frame.atlas_op_count + frame.transient_count, 0);
    let (src, address) = parity::upload_texture(device, queue, scene.texture());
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
    let start = pass.commands.start as usize;
    let commands = &packet.commands()[start..start + pass.commands.count as usize];
    let groups = commands
        .iter()
        .map(|cmd| {
            assert_eq!(cmd.kind, FRET_CMD_DRAW);
            assert_eq!(cmd.secondary_source.kind, FRET_RESOURCE_NONE);
            if cmd.source.kind == FRET_RESOURCE_EXTERNAL_TEXTURE {
                assert_eq!(cmd.source.id, TEXTURE_ID.0);
                assert!(scene.texture().is_some());
            } else {
                assert_eq!(cmd.source.kind, FRET_RESOURCE_NONE);
            }
            let globals = buffer(
                BufferUsages::UNIFORM,
                bytemuck::cast_slice(&[
                    0,
                    0,
                    (1.0 / frame.target_extent[0] as f32).to_bits(),
                    (1.0 / frame.target_extent[1] as f32).to_bits(),
                    frame.scale.to_bits(),
                    cmd.instances.start,
                    frame.auxiliary.start / 16,
                    FRET_TEXTURE_ALPHA_STRAIGHT,
                ]),
            );
            device.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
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
            })
        })
        .collect::<Vec<_>>();
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = gpu::record_offscreen(
        device,
        &mut encoder,
        gpu::OffscreenTarget::new(frame.target_extent, PassTargetKey::new(format)),
        |pass| {
            pass.set_pipeline(pipeline);
            for (cmd, group) in commands.iter().zip(&groups) {
                let [x, y, width, height] = cmd.scissor;
                pass.set_scissor_rect(x, y, width, height);
                pass.set_bind_group(0, group, &[]);
                pass.draw(0..cmd.vertex_count, 0..cmd.instances.count);
            }
            Ok::<(), std::convert::Infallible>(())
        },
    )
    .unwrap();
    gpu::read_pixels(device, queue.submit([encoder.finish()]), &readback)
}
