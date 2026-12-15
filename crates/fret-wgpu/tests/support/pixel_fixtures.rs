use bytemuck::Pod;
use fret_core::{NodeId, NodeKind, NodeStyle, UiTree};
use fret_render::{
    BoxShadow, Color, DrawCmd, DrawList, FontSource, GlyphKey, MaterialId, PositionedGlyph,
    QuadDecoration, Rect, TextureId, UiSurface, UvRect,
};
use fret_wgpu::{
    AlphaMode, BackdropSource, ColorTransfer, ExternalTextureDesc, FrameStats, MaterialDesc,
    PassTargetKey, UiPassState, WgpuUiRenderer, ortho_projection, renderer::QUAD_SHADER_PRELUDE,
};
use skrifa::MetadataProvider;

use super::gpu_harness::{
    OffscreenColor, OffscreenTarget, TextureReadback, headless_gpu, read_pixels, record_offscreen,
};

type Matrix = [[f32; 4]; 4];
pub(super) const IDENTITY: Matrix = glam::Mat4::IDENTITY.to_cols_array_2d();

pub(super) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub(super) const TARGET: PassTargetKey = PassTargetKey::new(FORMAT);
pub(super) const WORLD_TARGET: PassTargetKey =
    PassTargetKey::new(FORMAT).with_depth_format(wgpu::TextureFormat::Depth32Float);
pub(super) const SIDE: u32 = 128;
pub(super) const SURFACE: UiSurface = UiSurface::Offscreen {
    width: SIDE as f32,
    height: SIDE as f32,
    scale_factor: 1.0,
};
pub(super) const RED: Color = Color::from_linear(1.0, 0.0, 0.0, 1.0);
pub(super) const GREEN: Color = Color::from_linear(0.0, 1.0, 0.0, 1.0);
pub(super) const BLUE: Color = Color::from_linear(0.0, 0.0, 1.0, 1.0);

pub(super) fn render_pixels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
    projections: impl IntoIterator<Item = Matrix>,
    (target, depth): (PassTargetKey, Option<f32>),
) -> Vec<[u8; 4]> {
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(device, &mut encoder, target, depth, |pass| {
        let mut ui_pass = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]);
        for projection in projections {
            renderer
                .render_with_projection(state, &mut ui_pass, projection)
                .unwrap();
        }
    });
    let submission = queue.submit([encoder.finish()]);
    read_pixels(device, submission, &readback)
}

pub(super) fn record_pixels(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    key: PassTargetKey,
    depth: Option<f32>,
    record: impl FnOnce(&mut wgpu::RenderPass<'_>),
) -> TextureReadback {
    record_pixels_from_scene(device, encoder, key, depth, None, record)
}

pub(super) fn record_pixels_from_scene(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    key: PassTargetKey,
    depth: Option<f32>,
    scene: Option<&wgpu::Texture>,
    record: impl FnOnce(&mut wgpu::RenderPass<'_>),
) -> TextureReadback {
    let mut target = OffscreenTarget::new([SIDE; 2], key).with_depth(depth.unwrap_or(1.0));
    if let Some(scene) = scene {
        target = target.with_color(OffscreenColor::Scene(scene));
    }
    record_offscreen(device, encoder, target, |pass| {
        record(pass);
        Ok::<(), std::convert::Infallible>(())
    })
    .unwrap()
}

pub(super) fn read_layers<T: Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &WgpuUiRenderer,
    state: &mut UiPassState,
    target: PassTargetKey,
) -> Vec<T> {
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            state,
            &mut encoder,
            [SIDE; 2],
            BackdropSource::Clear(wgpu::Color::TRANSPARENT),
        )
        .unwrap();
    let readback = record_pixels(device, &mut encoder, target, None, |pass| {
        renderer
            .render_screen(state, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
            .unwrap();
    });
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

pub(super) fn at(pixels: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
    pixels[(x + y * SIDE) as usize]
}

pub(super) fn quad(bounds: Rect, fill: Color) -> DrawCmd {
    DrawCmd::SdfQuad {
        bounds,
        fill,
        border_width: Default::default(),
        paint: None,
        opacity: 1.0,
    }
}

pub(super) fn add_shadow(
    list: &mut DrawList,
    blur: f32,
    inset: bool,
) -> fret_render::QuadDecorationId {
    list.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.shadows = [BoxShadow {
            blur,
            inset,
            color: Color::BLACK.modulate_alpha(0.5),
            ..Default::default()
        }]
        .into_iter()
        .collect();
    }))
}

pub(super) fn static_panel(fill: Color) -> DrawList {
    let mut list = DrawList::with_capacity(1_000, 0);
    for i in 0..1_000 {
        let x = (i % 40) as f32 * 2.0;
        let y = (i / 40) as f32 * 2.0;
        list.push(quad(Rect::new(x, y, 2.0, 2.0), fill));
    }
    list
}

pub(super) fn assert_no_upload(stats: FrameStats) {
    assert_eq!(
        (stats.instance_upload_bytes, stats.atlas_upload_bytes),
        (0, 0)
    );
}

pub(super) fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    target: PassTargetKey,
    topology: wgpu::PrimitiveTopology,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology,
            ..Default::default()
        },
        depth_stencil: target.depth_stencil(),
        multisample: wgpu::MultisampleState {
            count: target.sample_count(),
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: target.color_format(),
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub(super) fn register_solid_material(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    name: &str,
    target: PassTargetKey,
    shader_clipped: bool,
    batchable: bool,
) -> MaterialId {
    let clip = if shader_clipped {
        "fret_clip_coverage(input, item.clip)"
    } else {
        "1.0"
    };
    let source = r"
            @vertex fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
                return fret_quad_vertex(vertex, instance, 0.0);
            }
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
                    let item = fret_instances[input.instance];
                    let clip = CLIP;
                    let color = fret_material_payload_vec4(item, 0u);
                    return fret_target_color(fret_premultiply(vec4<f32>(color.rgb, color.a * fret_material_opacity(item) * clip)));
                }".replace("CLIP", clip);
    register_quad_material(
        device,
        renderer,
        name,
        target,
        shader_clipped,
        batchable,
        &source,
    )
}

pub(super) fn register_quad_material(
    device: &wgpu::Device,
    renderer: &mut WgpuUiRenderer,
    name: &str,
    target: PassTargetKey,
    shader_clipped: bool,
    batchable: bool,
    source: &str,
) -> MaterialId {
    let layouts = [Some(renderer.material_layout())];
    let material_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(name),
        bind_group_layouts: &layouts,
        immediate_size: 0,
    });
    let material_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(name),
        source: wgpu::ShaderSource::Wgsl(format!("{QUAD_SHADER_PRELUDE}\n{source}").into()),
    });
    renderer.register_material(
        name,
        MaterialDesc::new(
            target,
            pipeline(
                device,
                &material_layout,
                &material_shader,
                target,
                wgpu::PrimitiveTopology::TriangleStrip,
                wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
            ),
        )
        .with_shader_clipping(shader_clipped)
        .with_batching(batchable),
    )
}

pub(super) fn solid_material(
    list: &mut DrawList,
    material: MaterialId,
    bounds: Rect,
    color: Color,
    opacity: f32,
) {
    list.push_material(bounds, material, bytemuck::bytes_of(&color), opacity, 4);
}

pub(super) fn texture_desc(texture: &wgpu::Texture) -> ExternalTextureDesc {
    ExternalTextureDesc::from_texture(
        texture.clone(),
        ColorTransfer::Linear,
        AlphaMode::Straight,
        fret_wgpu::TextureSamplerDesc::LINEAR,
    )
}

pub(super) fn external(id: u32, bounds: Rect, tint: Color) -> DrawCmd {
    DrawCmd::ExternalTexture {
        bounds,
        texture: TextureId(id),
        uv: UvRect::FULL,
        tint,
        paint: None,
    }
}

pub(super) fn sprite(id: u32, bounds: Rect, tint: Color) -> DrawCmd {
    DrawCmd::Sprite {
        bounds,
        texture: TextureId(id),
        uv: UvRect::FULL,
        tint,
        paint: None,
    }
}

pub(super) fn projection() -> Matrix {
    ortho_projection(SIDE as f32, SIDE as f32)
}

pub(super) fn regular_font(data: &[u8]) -> FontSource<'_> {
    FontSource {
        data,
        index: 0,
        normalized_coords: &[],
        embolden: false,
        skew_degrees: None,
    }
}

pub(super) fn positioned_glyph(
    data: &[u8],
    character: char,
    size: u16,
    x: f32,
    y: f32,
) -> PositionedGlyph {
    let face = skrifa::FontRef::from_index(data, 0).unwrap();
    PositionedGlyph {
        key: GlyphKey {
            font_id: 0,
            glyph_id: face.charmap().map(character).unwrap_or_default().to_u32() as u16,
            size_px_q4: size * 16,
        },
        x,
        y,
    }
}

pub(super) fn spawn_bounded_child(
    tree: &mut UiTree,
    parent: NodeId,
    kind: NodeKind,
    bounds: Rect,
    style: NodeStyle,
) -> NodeId {
    let id = tree.spawn_child(parent, kind, style).unwrap();
    tree.node_mut(id).unwrap().set_bounds(bounds).unwrap();
    id
}

#[test]
fn shared_context_keeps_parallel_odd_width_readbacks_independent() {
    let shared = headless_gpu();
    std::thread::scope(|scope| {
        for (width, clear, pixel) in [
            (3, wgpu::Color::RED, [255, 0, 0, 255]),
            (7, wgpu::Color::BLUE, [0, 0, 255, 255]),
        ] {
            let shared = &shared;
            scope.spawn(move || {
                let gpu = headless_gpu();
                assert_eq!(&gpu, shared);
                let (_, device, queue) = gpu;
                let mut encoder = device.create_command_encoder(&Default::default());
                let target = OffscreenTarget::new([width, 3], TARGET)
                    .with_color(OffscreenColor::Clear(clear));
                let readback = record_offscreen(&device, &mut encoder, target, |_| {
                    Ok::<(), std::convert::Infallible>(())
                })
                .unwrap();
                let pixels: Vec<[u8; 4]> =
                    read_pixels(&device, queue.submit([encoder.finish()]), &readback);
                assert_eq!(pixels, vec![pixel; (width * 3) as usize]);
            });
        }
    });
}
