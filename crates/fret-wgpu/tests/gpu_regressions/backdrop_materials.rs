#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use fret_render::{
    BlendMode, Color, ColorTransfer, DrawCmd, DrawList, MaterialAdmissionPolicy, Rect,
    ShaderFeatureFlags, ShaderModuleSource, UiSurface,
};
use fret_wgpu::{
    BackdropSampling, BackdropSource, GpuAdmissionLimits, GpuAdmissionResource, MaterialDesc,
    PassTargetKey, PrepareConfig, PrepareReuseOutcome, QUAD_SHADER_PRELUDE, RenderBudgetPreset,
    RenderError, UiPassState, UiRenderPass, WgpuUiRenderer, register_quad_material_for_frame,
    studio_materials::{PickerUniforms, SV_MATERIAL, register_studio_materials_for_frame},
    test_support::{OffscreenTarget, headless_gpu, read_pixels, record_offscreen},
};
use wgpu::util::DeviceExt;

const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);

fn offscreen_surface(size: [u32; 2]) -> UiSurface {
    UiSurface::Offscreen {
        width: size[0] as f32,
        height: size[1] as f32,
        scale_factor: 1.0,
    }
}

fn render_with_prepass(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &WgpuUiRenderer,
    state: &mut UiPassState,
    size: [u32; 2],
    target: PassTargetKey,
    clear: wgpu::Color,
) -> Vec<[u8; 4]> {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("fret.wgpu.backdrop_materials.test"),
    });
    renderer
        .prepare_layers(state, &mut encoder, size, BackdropSource::Clear(clear))
        .unwrap();
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(size, target)
            .with_color(fret_wgpu::test_support::OffscreenColor::Clear(clear)),
        |pass| renderer.render_screen(state, &mut UiRenderPass::new(pass, size)),
    )
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

fn pixel(pixels: &[[u8; 4]], width: u32, x: u32, y: u32) -> [u8; 4] {
    pixels[(y * width + x) as usize]
}

#[test]
fn compact_sdr_layer_target_and_multi_target_registration() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let sdr_target = PassTargetKey::new(wgpu::TextureFormat::Bgra8UnormSrgb);
    let hdr_target = PassTargetKey::new(wgpu::TextureFormat::Rgba16Float);
    let depth_target = sdr_target.with_depth_format(wgpu::TextureFormat::Depth24Plus);

    let default_cfg = PrepareConfig::new();
    let compact_cfg = PrepareConfig::new().with_budget_preset(RenderBudgetPreset::Compact);
    let linear_compact_cfg = PrepareConfig::new()
        .with_prefer_sdr_layers(true)
        .with_glyph_display_transfer(ColorTransfer::Linear);

    assert_eq!(
        renderer.isolated_layer_target_for_config(sdr_target, &default_cfg, ColorTransfer::Srgb),
        renderer.isolated_layer_target()
    );
    assert_eq!(
        renderer.isolated_layer_target_for_config(sdr_target, &compact_cfg, ColorTransfer::Srgb),
        Some(PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb))
    );
    assert_eq!(
        renderer.isolated_layer_target_for_config(hdr_target, &compact_cfg, ColorTransfer::Srgb),
        renderer.isolated_layer_target()
    );
    assert_eq!(
        renderer.isolated_layer_target_for_config(
            sdr_target,
            &linear_compact_cfg,
            ColorTransfer::Srgb
        ),
        renderer.isolated_layer_target()
    );

    // try_register_material validates target before installation.
    let dummy_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("fret.wgpu.test.invalid_target"),
        source: wgpu::ShaderSource::Wgsl(
            format!(
                "{QUAD_SHADER_PRELUDE}\n@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {{ return fret_quad_vertex(v, i, 0.0); }}\n@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {{ return vec4f(1.0); }}"
            )
            .into(),
        ),
    });
    let dummy_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fret.wgpu.test.invalid_target_layout"),
        bind_group_layouts: &[Some(renderer.material_layout())],
        immediate_size: 0,
    });
    let dummy_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("fret.wgpu.test.invalid_target_pipeline"),
        layout: Some(&dummy_layout),
        vertex: wgpu::VertexState {
            module: &dummy_shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &dummy_shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let bad_target = PassTargetKey::new(wgpu::TextureFormat::Depth24Plus);
    assert!(matches!(
        renderer.try_register_material(
            "@test/bad-target",
            MaterialDesc::new(bad_target, dummy_pipeline)
        ),
        Err(RenderError::UnsupportedColorFormat(
            wgpu::TextureFormat::Depth24Plus
        ))
    ));
    assert_eq!(renderer.material_id("@test/bad-target"), None);

    // register_studio_materials_for_frame registers main, prefix, isolated layer, and Compact SDR layer.
    let studio_id = register_studio_materials_for_frame(&device, &mut renderer, depth_target);
    assert_ne!(studio_id, fret_render::MaterialId(0));
    assert!(renderer.has_material_for_target(SV_MATERIAL, depth_target));
    assert!(renderer.has_material_for_target(SV_MATERIAL, depth_target.backdrop_prefix()));
    assert!(renderer.has_material_for_target(
        SV_MATERIAL,
        PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb)
    ));
    if let Some(layer_target) = renderer.isolated_layer_target() {
        assert!(renderer.has_material_for_target(SV_MATERIAL, layer_target));
    }

    // Also test register_quad_material_for_frame directly.
    let custom_wgsl = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let c = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    return fret_target_color(vec4f(0.0, 1.0, 0.0, 1.0) * c);
}
";
    let custom_id = register_quad_material_for_frame(
        &device,
        &mut renderer,
        "@test/frame-quad",
        custom_wgsl,
        depth_target,
    )
    .unwrap();
    assert!(renderer.has_material_for_target("@test/frame-quad", depth_target));
    assert!(renderer.has_material_for_target("@test/frame-quad", depth_target.backdrop_prefix()));
    assert!(renderer.has_material_for_target(
        "@test/frame-quad",
        PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb)
    ));

    // Prepare under RenderBudgetPreset::Compact with an isolated layer AND a backdrop blur after root material.
    let mut list = DrawList::new();
    let payload = PickerUniforms::Hue { okhsl: false }.payload();
    list.push_material(
        Rect::new(0.0, 0.0, 32.0, 32.0),
        studio_id,
        bytemuck::bytes_of(&payload),
        1.0,
        4,
    );
    list.push(DrawCmd::BackdropBlur {
        bounds: Rect::new(4.0, 4.0, 24.0, 24.0),
        corners: Default::default(),
        radius: 4.0,
        opacity: 1.0,
        saturation: 1.0,
    });
    list.push(DrawCmd::PushLayer {
        opacity: 0.75,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(0.0, 0.0, 32.0, 32.0),
        effect: None,
    });
    list.push_material(Rect::new(4.0, 4.0, 20.0, 20.0), custom_id, &[], 1.0, 4);
    list.push(DrawCmd::PopLayer);

    let mut state = renderer.create_pass_state();
    renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            depth_target,
            offscreen_surface([32, 32]),
            PrepareConfig::new().with_budget_preset(RenderBudgetPreset::Compact),
        )
        .unwrap();
}

#[test]
fn material_bind_group_update_invalidates_cached_layers_and_backdrops_and_updates_all_targets() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let size = [32, 32];
    let policy = MaterialAdmissionPolicy::default();

    let tint_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fret.wgpu.test.tint_layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(16),
            },
            count: None,
        }],
    });
    let shader = r"
@group(1) @binding(0) var<uniform> tint: vec4<f32>;
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let coverage = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    return fret_target_color(tint * coverage);
}
";
    let layer_target = renderer.isolated_layer_target().unwrap();
    let (id, _) = renderer
        .admit_custom_material_wgsl("@test/tint", TARGET, shader, &[&tint_layout], &policy)
        .unwrap();
    let (id2, _) = renderer
        .admit_custom_material_wgsl("@test/tint", layer_target, shader, &[&tint_layout], &policy)
        .unwrap();
    assert_eq!(id, id2);

    let make_bg = |color: [f32; 4]| {
        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("fret.wgpu.test.tint_buf"),
            contents: bytemuck::bytes_of(&color),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fret.wgpu.test.tint_bg"),
            layout: &tint_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buf.as_entire_binding(),
            }],
        })
    };

    assert_eq!(
        renderer.set_material_bind_group_all_targets(id, 1, make_bg([1.0, 0.0, 0.0, 1.0])),
        2
    );

    let mut list = DrawList::new();
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(0.0, 0.0, 32.0, 32.0),
        effect: None,
    });
    list.push_material(Rect::new(0.0, 0.0, 32.0, 32.0), id, &[], 1.0, 4);
    list.push(DrawCmd::PopLayer);
    list.push(DrawCmd::BackdropBlur {
        bounds: Rect::new(8.0, 8.0, 16.0, 16.0),
        corners: Default::default(),
        radius: 2.0,
        opacity: 1.0,
        saturation: 1.0,
    });

    let mut state = renderer.create_pass_state();
    renderer
        .prepare(&mut state, &queue, &list, TARGET, offscreen_surface(size))
        .unwrap();
    let red_pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    assert_eq!(pixel(&red_pixels, size[0], 16, 16), [255, 0, 0, 255]);

    // Update bind group across all targets and re-prepare the identical DrawList.
    assert_eq!(
        renderer.set_material_bind_group_all_targets(id, 1, make_bg([0.0, 1.0, 0.0, 1.0])),
        2
    );
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, offscreen_surface(size))
        .unwrap();
    assert_eq!(
        state.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Hit)
    );
    assert_eq!(stats.instance_upload_bytes, 0);

    // Cached layer/backdrop MUST be invalidated so rendering without prepare_layers fails.
    let mut encoder = device.create_command_encoder(&Default::default());
    let err = record_offscreen(
        &device,
        &mut encoder,
        OffscreenTarget::new(size, TARGET),
        |pass| renderer.render_screen(&state, &mut UiRenderPass::new(pass, size)),
    )
    .unwrap_err();
    assert!(matches!(err, RenderError::LayersNotPrepared), "{err:?}");

    // Re-running prepare_layers renders the updated green bind group.
    let green_pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    assert_eq!(pixel(&green_pixels, size[0], 16, 16), [0, 255, 0, 255]);
}

#[test]
fn custom_material_in_scene_backed_isolated_layer_preserves_coverage() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let size = [48, 48];
    let layer_target = renderer.isolated_layer_target().unwrap();

    // Build a custom-blend (REPLACE, 6-vertex two-triangle quad) material for the layer target.
    let wgsl = format!(
        r"{QUAD_SHADER_PRELUDE}
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {{
    let lut = array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u);
    return fret_quad_vertex(lut[v], i, 0.0);
}}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {{
    let item = fret_instances[input.instance];
    let c = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    if c <= 0.0 {{ discard; }}
    return fret_target_color(vec4f(0.0, 1.0, 0.0, 1.0) * c);
}}
"
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("fret.wgpu.test.replace_material"),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fret.wgpu.test.replace_layout"),
        bind_group_layouts: &[Some(renderer.material_layout())],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("fret.wgpu.test.replace_pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: layer_target.color_format(),
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let material_id = renderer
        .try_register_material(
            "@test/replace-6v",
            MaterialDesc::new(layer_target, pipeline).with_shader_clipping(true),
        )
        .unwrap();

    // Red background, then a 50% opacity isolated layer containing a BackdropBlur (making it
    // scene-backed) AND the 6-vertex REPLACE green custom material.
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 48.0, 48.0),
        Color::from_linear(1.0, 0.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PushLayer {
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(4.0, 4.0, 40.0, 40.0),
        effect: None,
    });
    list.push(DrawCmd::BackdropBlur {
        bounds: Rect::new(4.0, 4.0, 16.0, 16.0),
        corners: Default::default(),
        radius: 2.0,
        opacity: 1.0,
        saturation: 1.0,
    });
    list.push_material(Rect::new(22.0, 10.0, 18.0, 18.0), material_id, &[], 1.0, 6);
    list.push(DrawCmd::PopLayer);

    let mut state = renderer.create_pass_state();
    renderer
        .prepare(&mut state, &queue, &list, TARGET, offscreen_surface(size))
        .unwrap();
    let pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    // Inside the REPLACE green custom material at 0.5 layer opacity over red -> ~(128, 128, 0, 255).
    let sample = pixel(&pixels, size[0], 30, 18);
    assert!(
        (122..=134).contains(&sample[0])
            && (122..=134).contains(&sample[1])
            && sample[2] <= 2
            && sample[3] == 255,
        "expected 50% green over red, got {sample:?}"
    );
    // Outside the layer remains solid red.
    assert_eq!(pixel(&pixels, size[0], 1, 1), [255, 0, 0, 255]);
}

#[test]
fn padded_custom_material_syncs_culling_layer_bounds_and_pixels() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let size = [64, 64];
    let pad = 10.0_f32;

    let wgsl = format!(
        r"{QUAD_SHADER_PRELUDE}
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {{
    return fret_quad_vertex(v, i, 10.0);
}}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {{
    let item = fret_instances[input.instance];
    let c = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    return fret_target_color(vec4f(0.0, 1.0, 1.0, 1.0) * c);
}}
"
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("fret.wgpu.test.padded_material"),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fret.wgpu.test.padded_layout"),
        bind_group_layouts: &[Some(renderer.material_layout())],
        immediate_size: 0,
    });
    let make_pipeline = |target: PassTargetKey| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fret.wgpu.test.padded_pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target.color_format(),
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };

    // Sanitization checks on MaterialDesc::with_padding.
    let desc_nan = MaterialDesc::new(TARGET, make_pipeline(TARGET)).with_padding(f32::NAN);
    assert_eq!(desc_nan.padding, 0.0);
    let desc_neg = desc_nan.with_padding(-5.0);
    assert_eq!(desc_neg.padding, 0.0);

    let layer_target = renderer.isolated_layer_target().unwrap();
    let id = renderer
        .try_register_material(
            "@test/padded",
            MaterialDesc::new(TARGET, make_pipeline(TARGET))
                .with_shader_clipping(true)
                .with_padding(pad),
        )
        .unwrap();
    renderer
        .try_register_material(
            "@test/padded",
            MaterialDesc::new(layer_target, make_pipeline(layer_target))
                .with_shader_clipping(true)
                .with_padding(pad),
        )
        .unwrap();

    // Case A: Unpadded rect [-8..-2, 4..12] is outside viewport x >= 0, but +10px pad reaches x = 8.
    // Case B: Rect [30..40, 30..40] inside an isolated layer; +10px pad reaches [20..50, 20..50].
    let mut list = DrawList::new();
    list.push_material(Rect::new(-8.0, 4.0, 6.0, 8.0), id, &[], 1.0, 4);
    list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
        effect: None,
    });
    list.push_material(Rect::new(30.0, 30.0, 10.0, 10.0), id, &[], 1.0, 4);
    list.push(DrawCmd::PopLayer);

    let mut state = renderer.create_pass_state();
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, offscreen_surface(size))
        .unwrap();
    assert_eq!(stats.custom_materials, 2);
    let pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    // Case A: halo visible at x = 4, y = 8 (unpadded rect ended at x = -2).
    assert_eq!(pixel(&pixels, size[0], 4, 8), [0, 255, 255, 255]);
    // Case B: halo inside isolated layer visible at (24, 35) (6px outside unpadded rect).
    assert_eq!(pixel(&pixels, size[0], 24, 35), [0, 255, 255, 255]);
    // Outside halo remains black.
    assert_eq!(pixel(&pixels, size[0], 18, 35), [0, 0, 0, 255]);
}

#[test]
fn globals_layer_origin_px_is_zero_on_root_and_tracks_cropped_isolated_layer() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let size = [64, 64];
    let policy = MaterialAdmissionPolicy::default();
    let layer_target = renderer.isolated_layer_target().unwrap();

    let shader = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let c = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    let encoded = clamp(fret_globals.layer_origin_px / 64.0, vec2f(0.0), vec2f(1.0));
    return fret_target_color(vec4f(encoded.x, encoded.y, 1.0, 1.0) * c);
}
";
    let (id, _) = renderer
        .admit_custom_material_wgsl("@test/origin", TARGET, shader, &[], &policy)
        .unwrap();
    renderer
        .admit_custom_material_wgsl("@test/origin", layer_target, shader, &[], &policy)
        .unwrap();

    // Root draw at (16, 24, 16, 16) -> layer_origin_px == [0.0, 0.0].
    let mut root_list = DrawList::new();
    root_list.push_material(Rect::new(16.0, 24.0, 16.0, 16.0), id, &[], 1.0, 4);
    let mut state = renderer.create_pass_state();
    renderer
        .prepare(
            &mut state,
            &queue,
            &root_list,
            TARGET,
            offscreen_surface(size),
        )
        .unwrap();
    let root_pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    assert_eq!(pixel(&root_pixels, size[0], 24, 32), [0, 0, 255, 255]);

    // Isolated layer cropped to (16, 24, 16, 16) -> layer_origin_px == [16.0, 24.0].
    let mut layer_list = DrawList::new();
    layer_list.push(DrawCmd::PushLayer {
        opacity: 1.0,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
        effect: None,
    });
    layer_list.push_material(Rect::new(16.0, 24.0, 16.0, 16.0), id, &[], 1.0, 4);
    layer_list.push(DrawCmd::PopLayer);

    renderer
        .prepare(
            &mut state,
            &queue,
            &layer_list,
            TARGET,
            offscreen_surface(size),
        )
        .unwrap();
    let layer_pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    let sample = pixel(&layer_pixels, size[0], 24, 32);
    // 16/64 = 0.25 -> 64, 24/64 = 0.375 -> 96.
    assert!(
        (62..=66).contains(&sample[0])
            && (94..=98).contains(&sample[1])
            && sample[2] == 255
            && sample[3] == 255,
        "expected layer_origin_px=(16,24) -> ~(64,96,255,255), got {sample:?}"
    );
}

#[test]
fn backdrop_sampling_raw_uses_zero_filter_passes_and_refracts_sharp_scene() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    if !renderer.capabilities().backdrop {
        return;
    }
    let size = [64, 64];
    let policy = MaterialAdmissionPolicy::default();

    let shift_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fret.wgpu.test.shift_layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(16),
            },
            count: None,
        }],
    });
    let shader = r"
@group(2) @binding(0) var<uniform> shift: vec4<f32>;
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let c = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    if c <= 0.0 { discard; }
    let sampled = fret_sample_backdrop_raw(input.position.xy + shift.xy);
    return fret_target_color(vec4f(sampled.rgb, 1.0) * c);
}
";
    let (id, receipt) = renderer
        .admit_custom_backdrop_material_wgsl(
            "@test/raw-refract",
            TARGET,
            shader,
            BackdropSampling::Raw { padding: 12.0 },
            &[&shift_layout],
            &policy,
        )
        .unwrap();
    assert!(receipt.admitted());

    let shift_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("fret.wgpu.test.shift_buf"),
        contents: bytemuck::bytes_of(&[8.0_f32, 0.0, 0.0, 0.0]),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let shift_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("fret.wgpu.test.shift_bg"),
        layout: &shift_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: shift_buf.as_entire_binding(),
        }],
    });
    // Group 0 and Group 1 are reserved by Fret; user groups start at Group 2.
    assert!(!renderer.set_material_bind_group(id, TARGET, 0, shift_bg.clone()));
    assert!(!renderer.set_material_bind_group(id, TARGET, 1, shift_bg.clone()));
    assert!(renderer.set_material_bind_group(id, TARGET, 2, shift_bg));

    let mut list = DrawList::new();
    // Left half red [0..32], right half green [32..64].
    list.push_quad(
        Rect::new(0.0, 0.0, 32.0, 64.0),
        Color::from_linear(1.0, 0.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_quad(
        Rect::new(32.0, 0.0, 32.0, 64.0),
        Color::from_linear(0.0, 1.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_material(Rect::new(16.0, 16.0, 32.0, 32.0), id, &[], 1.0, 4);

    let mut state = renderer.create_pass_state();
    renderer
        .prepare(&mut state, &queue, &list, TARGET, offscreen_surface(size))
        .unwrap();
    assert_eq!(state.backdrop_count(), 1);
    let pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    // Raw backdrop sampling MUST execute zero Gaussian/reduction filter passes.
    assert_eq!(state.last_stats().filter_pass_count, 0);
    // Pixel (28, 32) is on the red half, shifted +8px -> samples x=36 (green half!).
    assert_eq!(pixel(&pixels, size[0], 28, 32), [0, 255, 0, 255]);
    // Pixel (20, 32) shifted +8px -> samples x=28 (still red half).
    assert_eq!(pixel(&pixels, size[0], 20, 32), [255, 0, 0, 255]);
}

#[test]
fn backdrop_sampling_blurred_provides_both_sharp_and_blurred_samples_via_wesl() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    if !renderer.capabilities().backdrop {
        return;
    }
    let size = [64, 64];
    let policy = MaterialAdmissionPolicy::default();

    let wesl = r"
import fret::prelude::{
    FretVertex, fret_instances, fret_quad_vertex, fret_clip_coverage,
    fret_material_opacity, fret_sample_backdrop_raw, fret_sample_backdrop_blurred,
    fret_backdrop, fret_backdrop_vibrancy, fret_target_color,
};

@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}

@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let c = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    if c <= 0.0 { discard; }
    let sharp = fret_sample_backdrop_raw(input.position.xy);
    let blurred = fret_sample_backdrop_blurred(input.position.xy);
    let picked = select(blurred, sharp, input.unit.y < 0.5);
    let rgb = fret_backdrop_vibrancy(picked.rgb, fret_backdrop.saturation);
    return fret_target_color(vec4f(rgb, 1.0) * c);
}
";
    let (id, receipt) = renderer
        .admit_custom_backdrop_material_wesl(
            "@test/wesl-dual-backdrop",
            TARGET,
            &[ShaderModuleSource::new("app::frosted", wesl)],
            "app::frosted",
            ShaderFeatureFlags::default(),
            BackdropSampling::Blurred {
                radius: 8.0,
                saturation: 1.0,
                padding: 4.0,
            },
            &[],
            &policy,
        )
        .unwrap();
    assert!(receipt.admitted());

    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 32.0, 64.0),
        Color::from_linear(1.0, 0.0, 0.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_quad(
        Rect::new(32.0, 0.0, 32.0, 64.0),
        Color::from_linear(0.0, 0.0, 1.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_material(Rect::new(8.0, 8.0, 48.0, 48.0), id, &[], 1.0, 4);

    let mut state = renderer.create_pass_state();
    renderer
        .prepare(&mut state, &queue, &list, TARGET, offscreen_surface(size))
        .unwrap();
    let pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    assert!(
        state.last_stats().filter_pass_count >= 2,
        "expected Gaussian filter passes, got {}",
        state.last_stats().filter_pass_count
    );
    // Top half samples sharp backdrop across the x=32 split.
    assert_eq!(pixel(&pixels, size[0], 30, 16), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, size[0], 34, 16), [0, 0, 255, 255]);
    // Bottom half samples blurred backdrop across the x=32 split -> both red and blue mix.
    let blurred_edge = pixel(&pixels, size[0], 31, 44);
    assert!(
        blurred_edge[0] > 40 && blurred_edge[2] > 40 && blurred_edge[1] <= 2,
        "expected blurred red+blue mix near boundary, got {blurred_edge:?}"
    );
}

#[test]
fn overlapping_isolated_worldspace_and_admission_preflight_for_backdrop_materials() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    if !renderer.capabilities().backdrop {
        return;
    }
    let size = [64, 64];
    let policy = MaterialAdmissionPolicy::default();
    let layer_target = renderer.isolated_layer_target().unwrap();

    // Material A: reads raw backdrop, maps blue channel -> red channel.
    let b_to_r = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let c = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    if c <= 0.0 { discard; }
    let bg = fret_sample_backdrop_raw(input.position.xy);
    return fret_target_color(vec4f(bg.b, 0.0, 0.0, 1.0) * c);
}
";
    // Material B: reads raw backdrop, maps red channel -> green channel.
    let r_to_g = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let c = fret_clip_coverage(input, item.clip) * fret_material_opacity(item);
    if c <= 0.0 { discard; }
    let bg = fret_sample_backdrop_raw(input.position.xy);
    return fret_target_color(vec4f(0.0, bg.r, 0.0, 1.0) * c);
}
";
    let (mat_a, _) = renderer
        .admit_custom_backdrop_material_wgsl(
            "@test/b-to-r",
            TARGET,
            b_to_r,
            BackdropSampling::Raw { padding: 0.0 },
            &[],
            &policy,
        )
        .unwrap();
    renderer
        .admit_custom_backdrop_material_wgsl(
            "@test/b-to-r",
            layer_target,
            b_to_r,
            BackdropSampling::Raw { padding: 0.0 },
            &[],
            &policy,
        )
        .unwrap();
    let (mat_b, _) = renderer
        .admit_custom_backdrop_material_wgsl(
            "@test/r-to-g",
            TARGET,
            r_to_g,
            BackdropSampling::Raw { padding: 0.0 },
            &[],
            &policy,
        )
        .unwrap();

    // 1. Overlapping backdrop materials on root: blue bg -> mat_a (red) -> mat_b (green).
    let mut overlap_list = DrawList::new();
    overlap_list.push_quad(
        Rect::new(0.0, 0.0, 64.0, 64.0),
        Color::from_linear(0.0, 0.0, 1.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    overlap_list.push_material(Rect::new(8.0, 8.0, 48.0, 48.0), mat_a, &[], 1.0, 4);
    overlap_list.push_material(Rect::new(20.0, 20.0, 24.0, 24.0), mat_b, &[], 1.0, 4);

    let mut state = renderer.create_pass_state();
    renderer
        .prepare(
            &mut state,
            &queue,
            &overlap_list,
            TARGET,
            offscreen_surface(size),
        )
        .unwrap();
    assert_eq!(state.backdrop_count(), 2);
    let overlap_pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    assert_eq!(state.last_stats().filter_pass_count, 0);
    assert_eq!(pixel(&overlap_pixels, size[0], 4, 4), [0, 0, 255, 255]);
    assert_eq!(pixel(&overlap_pixels, size[0], 12, 12), [255, 0, 0, 255]);
    assert_eq!(pixel(&overlap_pixels, size[0], 32, 32), [0, 255, 0, 255]);

    // 2. Backdrop material inside a 0.5-opacity isolated layer over blue bg -> ~(128, 0, 128, 255).
    let mut isolated_list = DrawList::new();
    isolated_list.push_quad(
        Rect::new(0.0, 0.0, 64.0, 64.0),
        Color::from_linear(0.0, 0.0, 1.0, 1.0),
        Default::default(),
        1.0,
        Default::default(),
    );
    isolated_list.push(DrawCmd::PushLayer {
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(12.0, 12.0, 40.0, 40.0),
        effect: None,
    });
    isolated_list.push_material(Rect::new(16.0, 16.0, 32.0, 32.0), mat_a, &[], 1.0, 4);
    isolated_list.push(DrawCmd::PopLayer);

    renderer
        .prepare(
            &mut state,
            &queue,
            &isolated_list,
            TARGET,
            offscreen_surface(size),
        )
        .unwrap();
    let isolated_pixels = render_with_prepass(
        &device,
        &queue,
        &renderer,
        &mut state,
        size,
        TARGET,
        wgpu::Color::BLACK,
    );
    let inside = pixel(&isolated_pixels, size[0], 32, 32);
    assert!(
        (122..=134).contains(&inside[0])
            && inside[1] <= 2
            && (122..=134).contains(&inside[2])
            && inside[3] == 255,
        "expected 50% red over blue inside isolated layer, got {inside:?}"
    );
    assert_eq!(pixel(&isolated_pixels, size[0], 4, 4), [0, 0, 255, 255]);

    // 3. WorldSpace3D MUST reject backdrop-sampling custom materials with UnsupportedDrawCommand.
    let mut world_list = DrawList::new();
    world_list.push_material(Rect::new(0.0, 0.0, 32.0, 32.0), mat_a, &[], 1.0, 4);
    let world_surface = UiSurface::WorldSpace3D {
        width: 64.0,
        height: 64.0,
        pixels_per_unit: 1.0,
        raster_scale: 1.0,
        model_matrix: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };
    let err = renderer
        .prepare(&mut state, &queue, &world_list, TARGET, world_surface)
        .unwrap_err();
    assert!(
        matches!(err, RenderError::UnsupportedDrawCommand),
        "expected UnsupportedDrawCommand on WorldSpace3D, got {err:?}"
    );

    // 4. Compositing preflight MUST enforce max_backdrop_blurs even with no PushLayer/BackdropBlur.
    let mut limits = GpuAdmissionLimits::default();
    limits.max_backdrop_blurs = 0;
    renderer.set_gpu_admission_limits(limits);
    let err = renderer
        .prepare(
            &mut state,
            &queue,
            &world_list,
            TARGET,
            offscreen_surface(size),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            RenderError::GpuAdmissionExceeded {
                resource: GpuAdmissionResource::BackdropBlurs,
                requested: 1,
                limit: 0,
            }
        ),
        "expected BackdropBlurs admission rejection, got {err:?}"
    );
}
