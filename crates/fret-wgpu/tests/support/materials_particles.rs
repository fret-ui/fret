use super::put;
use super::{
    BLUE, FORMAT, GREEN, IDENTITY, RED, SIDE, SURFACE, TARGET, WORLD_TARGET, assert_no_upload, at,
    external, headless_gpu, pipeline, projection, quad, read_pixels, record_pixels,
    register_quad_material, register_solid_material, render_pixels, solid_material, sprite,
    static_panel, texture, texture_desc,
};
use fret_render::{ClipShape, Color, DrawCmd, DrawList, Rect, TextureId, UiSurface, font_resolver};
use fret_wgpu::renderer::QUAD_SHADER_PRELUDE;
use fret_wgpu::{
    BatchBreakReason, ColorTransfer, MaterialDesc, RenderError, UiPassState, WgpuUiRenderer,
};

#[test]
fn culled_materials_are_revalidated_when_unregistered_or_incompatible_with_the_pass() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let surface = UiSurface::WorldSpace3D {
        width: 128.0,
        height: 128.0,
        pixels_per_unit: 40.0,
        raster_scale: 1.0,
        model_matrix: IDENTITY,
    };
    let name = "@test/culled";
    let material = register_solid_material(&device, &mut renderer, name, WORLD_TARGET, true, true);
    let mut list = DrawList::new();
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::default())));
    solid_material(
        &mut list,
        material,
        Rect::new(4.0, 4.0, 8.0, 8.0),
        GREEN,
        1.0,
    );
    list.push(DrawCmd::PopClip);
    let stats = renderer
        .prepare(&mut state, &queue, &list, WORLD_TARGET, surface)
        .unwrap();
    assert_eq!((stats.draw_calls, stats.custom_materials), (0, 0));
    assert!(renderer.unregister_material(material));
    assert!(
        matches!(renderer.prepare(&mut state, &queue, &list, WORLD_TARGET, surface), Err(RenderError::MissingMaterial(id)) if id == material)
    );

    assert_eq!(renderer.material_id(name), None);
    let replacement =
        register_solid_material(&device, &mut renderer, name, WORLD_TARGET, true, true);
    assert_ne!(replacement, material);
    assert!(
        matches!(renderer.prepare(&mut state, &queue, &list, WORLD_TARGET, surface), Err(RenderError::MissingMaterial(id)) if id == material)
    );
    if let DrawCmd::CustomMaterial { material, .. } = &mut list.commands_mut()[1] {
        *material = replacement;
    }
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, WORLD_TARGET, surface)
            .unwrap(),
    );
    let material = replacement;
    assert_eq!(
        register_solid_material(&device, &mut renderer, name, WORLD_TARGET, false, true),
        material
    );
    assert!(
        matches!(renderer.prepare(&mut state, &queue, &list, WORLD_TARGET, surface), Err(RenderError::WorldMaterialRequiresShaderClip(id)) if id == material)
    );

    list.clear();
    list.push_material(Rect::new(4.0, 4.0, 8.0, 8.0), material, &[], 1.0, 0);
    assert!(
        matches!(renderer.prepare(&mut state, &queue, &list, WORLD_TARGET, surface), Err(RenderError::WorldMaterialRequiresShaderClip(id)) if id == material)
    );
}

#[test]
fn hud_glow_encodes_color_and_keeps_the_dark_tick_regions_transparent() {
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    // Showcase shaders are distributed with the repository checkout.
    if !examples.is_dir() {
        return;
    }
    let shader = std::fs::read_to_string(examples.join("hud_glow.wgsl")).unwrap();
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let material = register_quad_material(
        &device,
        &mut renderer,
        "@test/hud-glow",
        TARGET,
        true,
        true,
        &shader,
    );
    let mut list = DrawList::new();
    solid_material(
        &mut list,
        material,
        Rect::new(16.0, 16.0, 64.0, 64.0),
        Color::TRANSPARENT,
        1.0,
    );
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let linear = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    state.set_target_encoding(ColorTransfer::Srgb);
    let encoded = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&linear, 48, 48), [5, 17, 24, 242]);
    let [r, g, b, a] = at(&encoded, 48, 48);
    assert_eq!(a, 242);
    assert!(r.abs_diff(37) <= 1 && g.abs_diff(71) <= 1 && b.abs_diff(85) <= 1);
    assert!(at(&encoded, 74, 47)[3] > 40);
    assert_eq!(at(&encoded, 73, 54), [0; 4]);
}

#[test]
fn a_hundred_shader_clipped_material_quads_share_one_draw_and_apply_opacity() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let material =
        register_solid_material(&device, &mut renderer, "@test/batch", TARGET, true, true);
    let world = register_solid_material(
        &device,
        &mut renderer,
        "@test/batch",
        WORLD_TARGET,
        true,
        true,
    );
    assert_eq!(material, world);
    let mut list = DrawList::new();
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        0.0, 0.0, 100.0, 12.0,
    ))));
    for i in 0..100 {
        if i == 10 {
            list.push(DrawCmd::PopClip);
        }
        let bounds = Rect::new(
            4.0 + (i % 10) as f32 * 10.0,
            8.0 + (i / 10) as f32 * 10.0,
            6.0,
            6.0,
        );
        solid_material(
            &mut list,
            material,
            bounds,
            if i < 10 { RED } else { BLUE },
            0.5,
        );
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.custom_materials, 100);
    assert_eq!(stats.draw_calls, 1);
    assert_eq!(stats.batch_breaks, Default::default());
    assert_eq!(stats.clip_changes, 2);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 96, 13), [0; 4]);
    // A half-intensity UNORM channel can round to 127 or 128 across backends.
    for (x, y, channel) in [(6, 10, 0), (6, 20, 2), (96, 100, 2)] {
        let mut pixel = at(&pixels, x, y);
        assert!(pixel[channel].abs_diff(128) <= 1);
        assert!(pixel[3].abs_diff(128) <= 1);
        pixel[channel] = 0;
        pixel[3] = 0;
        assert_eq!(pixel, [0; 4]);
    }

    let depthless = TARGET.with_depth_compare(wgpu::CompareFunction::GreaterEqual);
    assert_eq!(
        register_solid_material(
            &device,
            &mut renderer,
            "@test/batch",
            depthless,
            true,
            false
        ),
        material,
    );
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.draw_calls, 100);

    renderer
        .prepare(&mut state, &queue, &list, WORLD_TARGET, SURFACE)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (WORLD_TARGET, Some(1.0)),
    );
    let [r, g, b, a] = at(&pixels, 6, 10);
    assert_eq!([g, b], [0; 2]);
    assert!(r.abs_diff(128) <= 1 && a.abs_diff(128) <= 1);
}

#[test]
fn vertex_pulled_particles_use_three_material_groups_and_keep_paint_order() {
    use wgpu::util::DeviceExt;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let extra = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let gain_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let frame = renderer.material_layout();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(frame), Some(&extra), Some(&extra), Some(&gain_layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(format!("{QUAD_SHADER_PRELUDE}{}", r"
            @group(1) @binding(0) var<storage, read> positions: array<vec2<f32>>;
            @group(2) @binding(0) var<storage, read> offsets: array<vec2<f32>>;
            @group(3) @binding(0) var<uniform> gain: f32;
            @vertex fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
                let point = fret_instances[instance].bounds.xy + positions[vertex] + offsets[0];
                return fret_vertex(point, vec2<f32>(0.0), instance);
            }
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
                let item = fret_instances[input.instance];
                let clip = fret_clip_coverage(input, item.clip);
                if fret_material_payload_len(item) != 16u { return vec4<f32>(0.0); }
                let alpha = gain * fret_material_opacity(item) * clip;
                return vec4<f32>(fret_material_payload_vec4(item, 0u).rgb * alpha, alpha);
            }
        ").into()),
    });
    let register = |renderer: &mut WgpuUiRenderer, target| {
        renderer.register_material(
            "@test/particles",
            MaterialDesc::new(
                target,
                pipeline(
                    &device,
                    &layout,
                    &module,
                    target,
                    wgpu::PrimitiveTopology::TriangleList,
                    wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent::OVER,
                    },
                ),
            )
            .with_shader_clipping(true)
            .with_batching(true)
            .with_extra_layouts([Some(&extra), Some(&extra), Some(&gain_layout)]),
        )
    };
    let mut panel = renderer.create_pass_state();
    let panel_list = static_panel(RED);
    let panel_stats = |renderer: &mut WgpuUiRenderer, panel: &mut UiPassState| {
        renderer
            .prepare(panel, &queue, &panel_list, TARGET, SURFACE)
            .unwrap()
    };
    let first = panel_stats(&mut renderer, &mut panel);
    assert_eq!(first.quad_instances, 1_000);
    assert!(first.instance_upload_bytes > 0);
    let material = register(&mut renderer, TARGET);
    assert_no_upload(panel_stats(&mut renderer, &mut panel));
    let points: [[f32; 2]; 6] = [
        [0.0, 0.0],
        [24.0, 0.0],
        [0.0, 24.0],
        [0.0, 24.0],
        [24.0, 0.0],
        [24.0, 24.0],
    ];
    let group = |points: [[f32; 2]; 6]| {
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&points),
            usage: wgpu::BufferUsages::STORAGE,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &extra,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: vertices.as_entire_binding(),
            }],
        })
    };
    let bounds = Rect::new(8.0, 8.0, 24.0, 24.0);
    let particles = |list: &mut DrawList| {
        list.push_material(bounds, material, bytemuck::bytes_of(&GREEN), 0.5, 6)
    };
    let mut list = DrawList::new();
    particles(&mut list);
    assert!(
        matches!(renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE), Err(RenderError::MissingMaterialBindGroup(id, 1)) if id == material)
    );
    assert!(renderer.set_material_bind_group(material, TARGET, 1, group(points)));
    for missing in [2, 3] {
        assert!(matches!(
            renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE),
            Err(RenderError::MissingMaterialBindGroup(id, index)) if id == material && index == missing
        ));
        if missing == 2 {
            // Translate the authored vertex positions back onto the tested pixel bounds.
            assert!(renderer.set_material_bind_group(material, TARGET, 2, group([[0.0, 0.0]; 6])));
        }
    }
    let gain = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&1.0_f32),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });
    let gain_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &gain_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: gain.as_entire_binding(),
        }],
    });
    assert!(renderer.set_material_bind_group(material, TARGET, 3, gain_group));
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.custom_materials, stats.draw_calls), (1, 1));

    list.clear();
    list.push(quad(bounds, Color::from_linear(0.25, 0.0, 0.0, 1.0)));
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        8.0, 8.0, 24.0, 20.0,
    ))));
    particles(&mut list);
    list.push(DrawCmd::PopClip);
    list.push(quad(Rect::new(8.0, 8.0, 8.0, 8.0), BLUE));
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!((stats.custom_materials, stats.draw_calls), (1, 3));
    assert_eq!(stats.batch_breaks.count(BatchBreakReason::Barrier), 2);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 12, 12), [0, 0, 255, 255]);
    let [r, g, b, a] = at(&pixels, 26, 24);
    assert_eq!([r, b, a], [64, 0, 255]);
    assert!(g.abs_diff(128) <= 1);
    assert_eq!(at(&pixels, 26, 29), [64, 0, 0, 255]);
    assert_eq!(at(&pixels, 34, 24), [0; 4]);

    assert_eq!(register(&mut renderer, WORLD_TARGET), material);
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    assert!(renderer.set_material_bind_group(
        material,
        TARGET,
        1,
        group(points.map(|[x, y]| [x * 0.5, y]))
    ));
    queue.write_buffer(&gain, 0, bytemuck::bytes_of(&0.5_f32));
    assert_no_upload(panel_stats(&mut renderer, &mut panel));
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    let narrowed = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&narrowed, 26, 24), [64, 0, 0, 255]);
    assert_eq!(at(&narrowed, 16, 24), [64, 64, 0, 255]);
    assert_eq!(register(&mut renderer, TARGET), material);
    assert_no_upload(panel_stats(&mut renderer, &mut panel));
    assert!(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap()
            .instance_upload_bytes
            > 0
    );
    assert!(renderer.unregister_material(material));
    assert_no_upload(panel_stats(&mut renderer, &mut panel));
    assert!(
        matches!(renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE), Err(RenderError::MissingMaterial(id)) if id == material)
    );
    assert_eq!(
        at(
            &render_pixels(
                &device,
                &queue,
                &renderer,
                &panel,
                [projection()],
                (TARGET, None)
            ),
            8,
            8
        ),
        [255, 0, 0, 255]
    );
}

#[test]
fn trace_attributes_each_emitted_draw_boundary_and_preserves_overlap_order() {
    use fret_wgpu::BatchBreakReason::*;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let image = texture(
        &device,
        1,
        1,
        FORMAT,
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    put(&queue, &image, &[255, 255, 255, 255]);
    for id in [1, 2] {
        renderer
            .register_external_texture(TextureId(id), texture_desc(&image))
            .unwrap();
    }
    assert_eq!(renderer.material_id("@test/breaks"), None);
    let material =
        register_solid_material(&device, &mut renderer, "@test/breaks", TARGET, false, true);
    assert_eq!(renderer.material_id("@test/breaks"), Some(material));
    let at_x = |x| Rect::new(x, 4.0, 8.0, 8.0);
    let mut list = DrawList::new();
    list.push(quad(at_x(4.0), BLUE));
    list.push(sprite(1, at_x(24.0), RED));
    list.push(quad(at_x(24.0), GREEN));
    list.push(sprite(2, at_x(48.0), RED));
    let mut transform = IDENTITY;
    transform[0][0] = -1.0;
    transform[1][1] = -1.0;
    transform[3][0] = 133.0;
    transform[3][1] = 16.0;
    list.push_transform(transform);
    list.push(quad(at_x(60.0), BLUE));
    list.push(DrawCmd::PopTransform);
    list.push(external(1, at_x(76.0), RED));
    list.push(quad(at_x(88.0), GREEN));
    list.push(DrawCmd::PushClip(ClipShape::rect(at_x(100.0))));
    solid_material(
        &mut list,
        material,
        Rect::new(100.0, 4.0, 16.0, 8.0),
        BLUE,
        1.0,
    );
    list.push(DrawCmd::PopClip);

    let (stats, trace) = renderer
        .prepare_with_trace(
            &mut state,
            &queue,
            &list,
            TARGET,
            SURFACE,
            &font_resolver(|_| None),
        )
        .unwrap();
    let trace: Vec<_> = trace.collect();
    assert_eq!(stats.draw_calls, 7);
    assert_eq!(
        [
            PipelineKind,
            TextureOrAtlasPage,
            OverlapOrder,
            TransformChange,
            Barrier,
            HardwareScissor
        ]
        .map(|reason| stats.batch_breaks.count(reason)),
        [2, 1, 1, 1, 0, 1],
    );
    assert!(stats.instance_upload_bytes > 0);
    let expected = [
        (2, PipelineKind),
        (3, TextureOrAtlasPage),
        (4, PipelineKind),
        (5, HardwareScissor),
        (6, TransformChange),
        (7, OverlapOrder),
    ];
    assert_eq!(
        trace
            .iter()
            .map(|entry| (entry.instance_start, entry.reason))
            .collect::<Vec<_>>(),
        expected
    );
    assert!(
        trace
            .iter()
            .any(|entry| entry.reason == HardwareScissor && entry.bounds == at_x(100.0))
    );
    assert!(
        trace.iter().any(|entry| entry.reason == TransformChange
            && entry.bounds == Rect::new(63.5, 2.5, 11.0, 11.0))
    );
    let reused = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(
        reused,
        stats.with(|stats| {
            stats.instance_upload_bytes = 0;
            stats.atlas_upload_bytes = 0;
            stats.atlas_uploads = 0;
        })
    );
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 28, 8), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 69, 8), [0, 0, 255, 255]);
    assert_eq!(at(&pixels, 104, 8), [0, 0, 255, 255]);
    assert_eq!(at(&pixels, 112, 8), [0; 4]);
}

#[test]
fn custom_material_hardware_scissor_tracks_sub_viewport_origin_and_clamps() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let material = register_solid_material(
        &device,
        &mut renderer,
        "@test/sub-viewport-scissor",
        TARGET,
        false,
        true,
    );
    let surface = UiSurface::Offscreen {
        width: 64.0,
        height: 64.0,
        scale_factor: 1.0,
    };
    let mut list = DrawList::new();
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        8.0, 12.0, 24.0, 20.0,
    ))));
    solid_material(
        &mut list,
        material,
        Rect::new(0.0, 0.0, 64.0, 64.0),
        GREEN,
        1.0,
    );
    list.push(DrawCmd::RenderSlot {
        id: 1,
        bounds: Rect::new(0.0, 0.0, 64.0, 64.0),
    });
    list.push(DrawCmd::PopClip);
    renderer
        .prepare(&mut state, &queue, &list, TARGET, surface)
        .unwrap();

    // Render the 64x64 UI into a sub-viewport anchored at (32, 48) on a 128x128 attachment.
    let viewport = [32.0, 48.0, 64.0, 64.0, 0.0, 1.0];
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        pass.set_viewport(viewport[0], viewport[1], viewport[2], viewport[3], 0.0, 1.0);
        let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]).with_viewport(viewport);
        let mut slot_clip = None;
        renderer
            .render_screen_with_slots(&state, &mut ui, |slot, _| slot_clip = Some(slot.scissor_px))
            .unwrap();
        assert_eq!(slot_clip, Some([40, 60, 24, 20]));
    });
    let submission = queue.submit([encoder.finish()]);
    let pixels = read_pixels(&device, submission, &readback);
    // Clipped rect [8..32, 12..32] shifted by viewport origin (32, 48) -> [40..64, 60..80].
    assert_eq!(at(&pixels, 40, 60), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 63, 79), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 39, 60), [0; 4]);
    assert_eq!(at(&pixels, 64, 79), [0; 4]);
    assert_eq!(at(&pixels, 50, 59), [0; 4]);
    assert_eq!(at(&pixels, 50, 80), [0; 4]);
    // Unshifted attachment position must remain untouched.
    assert_eq!(at(&pixels, 16, 20), [0; 4]);

    // Sub-viewport near the attachment edge scales and maps scissor accurately:
    // [8, 32) x [12, 32) in 64x64 mapped to [104, 108, 24, 20] -> [107, 116) x [112, 118).
    let edge_viewport = [104.0, 108.0, 24.0, 20.0, 0.0, 1.0];
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        pass.set_viewport(
            edge_viewport[0],
            edge_viewport[1],
            edge_viewport[2],
            edge_viewport[3],
            0.0,
            1.0,
        );
        let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]).with_viewport(edge_viewport);
        renderer.render_screen(&state, &mut ui).unwrap();
    });
    let submission = queue.submit([encoder.finish()]);
    let clamped = read_pixels(&device, submission, &readback);
    assert_eq!(at(&clamped, 107, 112), [0, 255, 0, 255]);
    assert_eq!(at(&clamped, 115, 117), [0, 255, 0, 255]);
    assert_eq!(at(&clamped, 106, 112), [0; 4]);
    assert_eq!(at(&clamped, 116, 112), [0; 4]);
    assert_eq!(at(&clamped, 110, 111), [0; 4]);
    assert_eq!(at(&clamped, 110, 118), [0; 4]);
    assert_eq!(at(&clamped, 120, 124), [0; 4]);

    // 2x upscale viewport: [8, 32) x [12, 32) in 64x64 -> [16, 64) x [24, 64).
    let upscale_viewport = [0.0, 0.0, 128.0, 128.0, 0.0, 1.0];
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        pass.set_viewport(0.0, 0.0, 128.0, 128.0, 0.0, 1.0);
        let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]).with_viewport(upscale_viewport);
        renderer.render_screen(&state, &mut ui).unwrap();
    });
    let upscaled = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    assert_eq!(at(&upscaled, 16, 24), [0, 255, 0, 255]);
    assert_eq!(at(&upscaled, 63, 63), [0, 255, 0, 255]);
    assert_eq!(at(&upscaled, 15, 24), [0; 4]);
    assert_eq!(at(&upscaled, 64, 63), [0; 4]);
    assert_eq!(at(&upscaled, 32, 23), [0; 4]);
    assert_eq!(at(&upscaled, 32, 64), [0; 4]);

    // Non-uniform scale viewport (1.5x X, 0.5x Y) anchored at (16, 8) -> [28, 64) x [14, 24).
    let non_uniform = [16.0, 8.0, 96.0, 32.0, 0.0, 1.0];
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        pass.set_viewport(
            non_uniform[0],
            non_uniform[1],
            non_uniform[2],
            non_uniform[3],
            0.0,
            1.0,
        );
        let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]).with_viewport(non_uniform);
        renderer.render_screen(&state, &mut ui).unwrap();
    });
    let stretched = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    assert_eq!(at(&stretched, 28, 14), [0, 255, 0, 255]);
    assert_eq!(at(&stretched, 63, 23), [0, 255, 0, 255]);
    assert_eq!(at(&stretched, 27, 14), [0; 4]);
    assert_eq!(at(&stretched, 64, 23), [0; 4]);
    assert_eq!(at(&stretched, 40, 13), [0; 4]);
    assert_eq!(at(&stretched, 40, 24), [0; 4]);

    // Fractional viewport origin: [10.4, 20.6, 64, 64] -> [18, 42) x [33, 53).
    let fractional = [10.4, 20.6, 64.0, 64.0, 0.0, 1.0];
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        pass.set_viewport(
            fractional[0],
            fractional[1],
            fractional[2],
            fractional[3],
            0.0,
            1.0,
        );
        let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]).with_viewport(fractional);
        renderer.render_screen(&state, &mut ui).unwrap();
    });
    let frac_pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    assert_eq!(at(&frac_pixels, 18, 33), [0, 255, 0, 255]);
    assert_eq!(at(&frac_pixels, 41, 52), [0, 255, 0, 255]);
    assert_eq!(at(&frac_pixels, 17, 33), [0; 4]);
    assert_eq!(at(&frac_pixels, 42, 52), [0; 4]);
    assert_eq!(at(&frac_pixels, 25, 32), [0; 4]);
    assert_eq!(at(&frac_pixels, 25, 53), [0; 4]);

    // Negative projected bounds clamp safely to 0 on left/top without validation errors.
    let shifted_proj = glam::Mat4::from_cols_array_2d(&fret_wgpu::ortho_projection(64.0, 64.0))
        * glam::Mat4::from_translation(glam::vec3(-16.0, -20.0, 0.0));
    let mut encoder = device.create_command_encoder(&Default::default());
    let readback = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        pass.set_viewport(0.0, 0.0, 64.0, 64.0, 0.0, 1.0);
        let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2])
            .with_viewport([0.0, 0.0, 64.0, 64.0, 0.0, 1.0]);
        renderer
            .render_with_projection(&state, &mut ui, shifted_proj.to_cols_array_2d())
            .unwrap();
    });
    let neg_pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
    assert_eq!(at(&neg_pixels, 0, 0), [0, 255, 0, 255]);
    assert_eq!(at(&neg_pixels, 15, 11), [0, 255, 0, 255]);
    assert_eq!(at(&neg_pixels, 16, 0), [0; 4]);
    assert_eq!(at(&neg_pixels, 0, 12), [0; 4]);

    // Zero-area clip is culled cleanly with 0 draw calls.
    let mut empty_list = DrawList::new();
    empty_list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        8.0, 12.0, 0.0, 20.0,
    ))));
    solid_material(
        &mut empty_list,
        material,
        Rect::new(0.0, 0.0, 64.0, 64.0),
        GREEN,
        1.0,
    );
    empty_list.push(DrawCmd::PopClip);
    let empty_stats = renderer
        .prepare(&mut state, &queue, &empty_list, TARGET, surface)
        .unwrap();
    assert_eq!(empty_stats.custom_materials, 0);
    assert_eq!(empty_stats.draw_calls, 0);
}

#[test]
fn large_coordinate_world_space_matches_shared_f64_world_clip_matrix() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let offset = 33_554_432.0_f32;
    let model = glam::Mat4::from_translation(glam::vec3(offset, 0.0, 0.0)).to_cols_array_2d();
    let camera = glam::Mat4::from_translation(glam::vec3(-offset, 0.0, 0.0)).to_cols_array_2d();
    let surface = UiSurface::WorldSpace3D {
        width: 2.0,
        height: 2.0,
        pixels_per_unit: 1.0,
        raster_scale: 1.0,
        model_matrix: model,
    };
    let clip = surface.world_clip_matrix(camera).unwrap();
    assert_eq!(clip[3][0], -1.0);
    assert_eq!(clip[3][1], 1.0);

    let mut list = DrawList::new();
    // Fill only the left half [0..1, 0..2] of the panel -> NDC x in [-1..0] -> pixels x in [0..64).
    list.push_quad(
        Rect::new(0.0, 0.0, 1.0, 2.0),
        GREEN,
        Default::default(),
        1.0,
        Default::default(),
    );
    renderer
        .prepare(&mut state, &queue, &list, TARGET, surface)
        .unwrap();
    let pixels = render_pixels(&device, &queue, &renderer, &state, [camera], (TARGET, None));
    assert_eq!(at(&pixels, 32, 64), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 96, 64), [0; 4]);
}
