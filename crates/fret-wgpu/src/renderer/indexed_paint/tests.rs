use fret_render::{
    BgImageRomTemplate, BlendMode, Color, Corners, DrawCmd, DrawList, GradientRomTemplate,
    PaintInkRef, PaintTemplateId, PaintThemeContextId, Rect, UvRect, font_resolver,
};

use super::*;
use crate::batch::{DrawPipeline, PreparedOp::Draw};
use crate::renderer::{
    BackdropSource, ExternalTextureDesc, InstanceUpload, PassTargetKey, UiPassState, UiRenderPass,
    noop_device_with_limits,
};

#[path = "fixture.rs"]
mod fixture;
use fixture::{ASSET, IMAGE, QUAD, SIZE, SURFACE, TARGET, extract, gradient, image};

fn setup(limits: wgpu::Limits) -> (WgpuUiRenderer, wgpu::Queue) {
    let (adapter, device, queue) = noop_device_with_limits(limits);
    (fixture::setup(&device, &adapter), queue)
}

fn binding_pair(state: &UiPassState) -> [wgpu::BindGroup; 2] {
    IndexedPaint::ALL.map(|kind| state.paint_buffers.as_ref().unwrap().binding(kind).clone())
}

#[test]
fn polar_upload_converts_only_used_stops_and_reuses_the_shadow() {
    let mut polar = gradient(0.5);
    polar.header_packed = (2 << 8) | (3 << 16);
    polar.stop_colors[1] = [f32::from_bits(0x3f7fc8d7), 1.0, 1.0, 1.0];
    let rows = [gradient(0.25), polar, gradient(0.125), polar, gradient(0.5)];
    let bytes = bytemuck::cast_slice(&rows);
    let mut scratch = Vec::with_capacity(bytes.len());
    let storage = scratch.as_ptr();
    let staged = PaintBuffer::stage_gradients(&mut scratch, bytes);
    assert_eq!(staged.as_ptr(), storage);
    assert_eq!(staged.len(), bytes.len());
    let [l, a, b] = oklch_gradient_stop([1.0, 0.0, 0.0]);
    polar.stop_colors[0] = [l * 0.5, a * 0.5, b * 0.5, 0.5];
    polar.stop_colors[1][0] = oklch_gradient_stop([f32::from_bits(0x3f7fc8d7), 1.0, 1.0])[0];
    polar.stop_colors[1][1..3].fill(0.0);
    let expected = [rows[0], polar, rows[2], polar, rows[4]];
    assert_eq!(staged, bytemuck::cast_slice::<_, u8>(&expected));
}

#[test]
fn wave3c_keeps_independent_uploads_through_geometry_edits_and_growth() {
    let (mut renderer, queue) = setup(wgpu::Limits::default());
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let mut prepare = |state: &mut UiPassState, list: &DrawList| {
        let stats = renderer
            .prepare(state, &queue, list, TARGET, SURFACE)
            .unwrap();
        queue.submit([]);
        stats.instance_upload_bytes
    };
    extract(&mut list, QUAD, [0.25, 0.25], 1);
    assert_eq!(prepare(&mut state, &list), 2 * 64 + 176 + 48);
    let bindings = binding_pair(&state);
    assert_eq!(prepare(&mut state, &list), 0);
    let moved = Rect::new(5.0, 4.0, 12.0, 12.0);
    extract(&mut list, moved, [0.25, 0.25], 1);
    assert_eq!(prepare(&mut state, &list), 16);
    extract(&mut list, moved, [0.5, 0.25], 1);
    assert_eq!(prepare(&mut state, &list), 176);
    extract(&mut list, moved, [0.5, 0.5], 1);
    assert_eq!(prepare(&mut state, &list), 48);
    assert_eq!(binding_pair(&state), bindings);
    extract(&mut list, moved, [0.5, 0.5], 2);
    assert_eq!(prepare(&mut state, &list), 2 * 176);
    let grown = binding_pair(&state);
    assert_ne!(grown[0], bindings[0]);
    assert_eq!(grown[1], bindings[1]);
    for count in [2, 1, 2] {
        extract(&mut list, moved, [0.5, 0.5], count);
        assert_eq!(prepare(&mut state, &list), 0);
        assert_eq!(binding_pair(&state), grown);
    }

    // The list may be prepared independently for a second surface and queue writes
    // for that pass must populate both tables even after the first pass cached them.
    let mut second = renderer.create_pass_state();
    assert_eq!(
        renderer
            .prepare(&mut second, &queue, &list, TARGET, SURFACE)
            .unwrap()
            .instance_upload_bytes,
        2 * 64 + 2 * 176 + 48
    );
}

#[test]
fn alternating_draw_lists_keep_distinct_static_paint_rows_resident() {
    let (mut renderer, queue) = setup(wgpu::Limits::default());
    let mut state = renderer.create_pass_state();
    let gradient = GradientRomTemplate::new(
        0,
        2,
        0,
        0.0,
        [0.5; 2],
        [PaintInkRef::new(0); 8],
        [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    );
    let image = BgImageRomTemplate::new(ASSET.0, PaintInkRef::new(0), 0, 0, 0, 0, [0.0; 4]);
    let extract = |list: &mut DrawList, order: [u32; 2]| {
        list.clear();
        for id in order {
            let ink = |_, _| [id as f32, 0.5, 0.0, 1.0];
            let table = list.paint_payloads_mut();
            let grad = table
                .resolve_gradient(PaintTemplateId(id), PaintThemeContextId(0), &gradient, ink)
                .unwrap();
            let bg = table
                .resolve_bg_image(PaintTemplateId(id), PaintThemeContextId(0), &image, ink)
                .unwrap();
            if id == 0 {
                list.push_gradient_quad(QUAD, grad, Default::default(), 1.0, Default::default());
                assert!(list.push_bg_image(IMAGE, bg, Corners::default(), 1.0, false));
            }
        }
    };
    let [mut front, mut back] = std::array::from_fn(|_| DrawList::new());
    extract(&mut front, [0, 1]);
    extract(&mut back, [1, 0]);
    let mut prepare = |state: &mut UiPassState, list: &DrawList| {
        let stats = renderer
            .prepare(state, &queue, list, TARGET, SURFACE)
            .unwrap();
        queue.submit([]);
        stats.instance_upload_bytes
    };
    // Switching tables changes both indices, but the first bounds word stays resident.
    let switched = 2 * 64 - 16;
    let first = [(&front, 2 * 64), (&back, switched)].map(|(list, instances)| {
        assert_eq!(prepare(&mut state, list), instances + 2 * (176 + 48));
        binding_pair(&state)
    });
    for _ in 0..8 {
        for (list, order, bindings) in [
            (&mut front, [0, 1], &first[0]),
            (&mut back, [1, 0], &first[1]),
        ] {
            extract(list, order);
            assert_eq!(prepare(&mut state, list), switched);
            assert_eq!(&binding_pair(&state), bindings);
        }
    }
    assert_ne!(first[0], first[1]);
}

#[test]
fn wave3c_retries_discarded_staging_without_reuploading_the_other_table() {
    let (mut renderer, queue) = setup(wgpu::Limits::default());
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let fonts = font_resolver(|_| None);
    extract(&mut list, QUAD, [0.25, 0.25], 1);
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    queue.submit([]);
    let bindings = binding_pair(&state);
    extract(&mut list, QUAD, [0.5, 0.25], 1);
    let device = renderer.device.clone();
    {
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut belt = wgpu::util::StagingBelt::new(device.clone(), 1024);
        let token = renderer
            .prepare_staged(
                &mut state,
                &list,
                TARGET,
                SURFACE,
                InstanceUpload::new(&queue, &mut encoder, &mut belt),
                crate::PrepareConfig::new().with_fonts(&fonts),
            )
            .unwrap();
        assert_eq!(token.stats().instance_upload_bytes, 176);
    }
    assert!(matches!(
        renderer.check_recording_state(&state),
        Err(RenderError::StagingUploadNotSubmitted)
    ));

    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.instance_upload_bytes, 2 * 64 + 176);
    assert_eq!(binding_pair(&state), bindings);
    renderer.check_recording_state(&state).unwrap();
    queue.submit([]);

    extract(&mut list, QUAD, [0.5, 0.5], 1);
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut belt = wgpu::util::StagingBelt::new(device, 1024);
    let token = renderer
        .prepare_staged(
            &mut state,
            &list,
            TARGET,
            SURFACE,
            InstanceUpload::new(&queue, &mut encoder, &mut belt),
            crate::PrepareConfig::new().with_fonts(&fonts),
        )
        .unwrap();
    assert_eq!(token.stats().instance_upload_bytes, 48);
    belt.finish();
    token.submitted(&crate::SubmissionReceipt::from_submit(
        queue.submit([encoder.finish()]),
    ));
    belt.recall();
    assert_eq!(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap()
            .instance_upload_bytes,
        0
    );
}

#[test]
fn wave3c_paint_admission_checks_both_tables_before_replacing_bindings() {
    let (renderer, _) = setup(wgpu::Limits::default());
    let limits = wgpu::Limits {
        max_storage_buffer_binding_size: 180,
        ..renderer.device.limits()
    };
    let mut buffers = None;
    let mut payloads = PaintPayloadBuffer::new();
    for _ in 0..4 {
        payloads.push_dynamic_bg_image(image(0.5)).unwrap();
    }
    payloads.push_dynamic_gradient(gradient(0.5)).unwrap();
    let mut writes = Vec::new();
    let mut upload = |buffer: &wgpu::Buffer, offset, bytes: &[u8]| {
        assert_eq!(offset, 0);
        writes.push((buffer.size(), bytes.len()));
        Ok(())
    };
    assert!(matches!(
        renderer.stage_paint(
            &mut buffers,
            [true; 2],
            Some(&payloads),
            &limits,
            &mut upload
        ),
        Err(RenderError::PaintBufferFull)
    ));
    assert!(buffers.is_none());
    renderer
        .stage_paint(
            &mut buffers,
            [true, false],
            Some(&payloads),
            &limits,
            &mut upload,
        )
        .unwrap();
    assert_eq!(writes, [(180, 176)]);
}

#[test]
fn wave3c_partial_upload_failure_retries_both_unpublished_tables() {
    let (renderer, _) = setup(wgpu::Limits::default());
    let mut buffers = None;
    let mut payloads = PaintPayloadBuffer::new();
    payloads.push_dynamic_gradient(gradient(0.25)).unwrap();
    payloads.push_dynamic_bg_image(image(0.5)).unwrap();
    let limits = renderer.device.limits();
    let first = renderer.stage_paint(
        &mut buffers,
        [true; 2],
        Some(&payloads),
        &limits,
        &mut |_, _, bytes| {
            if bytes.len() == 48 {
                Err(RenderError::InstanceUploadFailed)
            } else {
                Ok(())
            }
        },
    );
    assert!(matches!(first, Err(RenderError::InstanceUploadFailed)));
    let mut writes = Vec::new();
    let uploads = renderer
        .stage_paint(
            &mut buffers,
            [true; 2],
            Some(&payloads),
            &limits,
            &mut |_, _, bytes| {
                writes.push(bytes.len());
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(writes, [176, 48]);
    uploads.submitted(&mut buffers);
}

fn record(
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
    encoder: &mut wgpu::CommandEncoder,
    target: PassTargetKey,
) {
    let attachment = |format| {
        renderer
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: crate::renderer::layers::attachment_extent(SIZE),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default())
    };
    let color = attachment(target.color_format());
    let depth = target.depth_format().map(attachment);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &color,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: depth.as_ref().map(|view| {
            wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }
        }),
        ..Default::default()
    });
    renderer
        .render_screen(state, &mut UiRenderPass::new(&mut pass, SIZE))
        .unwrap();
}

#[test]
fn indexed_gradient_and_solid_shadows_share_one_pipeline() {
    use fret_render::{BoxShadow, QuadDecoration, QuadPaint};

    let (mut renderer, queue) = setup(wgpu::Limits::default());
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let shadow = list.push_decoration(&QuadDecoration::default().with(|d| {
        d.shadows
            .push(BoxShadow::default().with_blur(3.).with_color(Color::BLACK));
    }));
    list.push_quad(
        QUAD,
        Color::WHITE,
        Default::default(),
        1.,
        QuadPaint::default().with(|q| q.decoration = Some(shadow)),
    );
    let index = list
        .paint_payloads_mut()
        .push_dynamic_gradient(gradient(0.5))
        .unwrap();
    list.push_gradient_quad(IMAGE, index, Default::default(), 1., Default::default());
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let set = &renderer.pipelines[&TARGET];
    assert!(set.paint[IndexedPaint::Gradient as usize].get().is_some());
    assert!(set.quad.get().is_none());
    assert!(set.shadow_quad.get().is_none());
    assert!(set.rounded_quad.get().is_none());
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    record(&renderer, &state, &mut encoder, TARGET);
    queue.submit([encoder.finish()]);
}

#[test]
fn wave3c_two_storage_bindings_keep_legacy_draws_available() {
    let (mut renderer, queue) = setup(crate::RendererRequirements::baseline().required_limits());
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    list.push_quad(
        QUAD,
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push_sprite(IMAGE, ASSET, UvRect::FULL, Color::WHITE, Default::default());
    assert_eq!(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap()
            .draw_calls,
        2
    );
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    record(&renderer, &state, &mut encoder, TARGET);
    queue.submit([encoder.finish()]);
    assert!(state.paint_buffers.is_none());

    extract(&mut list, QUAD, [0.5, 0.5], 1);
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE),
        Err(RenderError::UnsupportedIndexedPaint)
    ));
    assert!(state.paint_buffers.is_none());
}

#[test]
fn wave3c_indexed_batches_record_in_root_backdrop_and_layer_passes() {
    let limits = crate::RendererRequirements::baseline()
        .with_indexed_bg_images(true)
        .required_limits();
    let (mut renderer, queue) = setup(limits);
    let mut state = renderer.create_pass_state();
    let target = TARGET.with_depth_format(wgpu::TextureFormat::Depth32Float);
    let mut list = DrawList::new();
    extract(&mut list, QUAD, [0.25, 0.25], 1);
    let payloads = list.paint_payloads_mut();
    let second_gradient = payloads.push_dynamic_gradient(gradient(0.5)).unwrap();
    let second_image = payloads.push_dynamic_bg_image(image(0.5)).unwrap();
    list.push_gradient_quad(
        Rect::new(4.0, 20.0, 12.0, 12.0),
        second_gradient,
        Default::default(),
        1.0,
        Default::default(),
    );
    assert!(list.push_bg_image(
        Rect::new(20.0, 20.0, 12.0, 12.0),
        second_image,
        Corners::default(),
        1.0,
        false
    ));
    list.push_sprite(
        Rect::new(36.0, 4.0, 12.0, 12.0),
        ASSET,
        UvRect::FULL,
        Color::WHITE,
        Default::default(),
    );
    let layer = Rect::new(4.0, 4.0, 36.0, 36.0);
    list.push(DrawCmd::BackdropBlur {
        bounds: layer,
        corners: Corners::default(),
        radius: 3.0,
        opacity: 1.0,
        saturation: 1.0,
    });
    list.push(DrawCmd::PushLayer {
        bounds: layer,
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        effect: None,
    });
    list.push_gradient_quad(
        QUAD,
        second_gradient,
        Default::default(),
        1.0,
        Default::default(),
    );
    assert!(list.push_bg_image(IMAGE, second_image, Corners::all(2.0), 0.5, true));
    list.push(DrawCmd::PopLayer);

    let stats = renderer
        .prepare(&mut state, &queue, &list, target, SURFACE)
        .unwrap();
    assert_eq!((stats.quad_instances, stats.sprite_instances), (3, 4));
    for (pipeline, word, channel) in [
        (Draw(DrawPipeline::GradientQuad), 1, 0),
        (Draw(DrawPipeline::BgImage(ASSET.0)), 3, 2),
    ] {
        let (index, batch) = state
            .geometry
            .batcher
            .batches
            .iter()
            .enumerate()
            .find(|(_, batch)| batch.key.scope == 0 && batch.key.op == pipeline)
            .unwrap();
        let range = state
            .geometry
            .instances
            .range(index, batch.end - batch.start);
        let words = &state.frame_buffers.uploads.instances.words;
        let indices: Vec<_> = range
            .map(|instance| words[instance as usize * 4 + word][channel])
            .collect();
        assert_eq!(indices, [0, 1]);
    }
    let bindings = binding_pair(&state);
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            &mut state,
            &mut encoder,
            SIZE,
            BackdropSource::Clear(wgpu::Color::TRANSPARENT),
        )
        .unwrap();
    assert_eq!(state.backdrop_count(), 1);
    assert_eq!(state.layer_count(), 1);
    record(&renderer, &state, &mut encoder, target);
    queue.submit([encoder.finish()]);
    assert_eq!(
        renderer
            .prepare(&mut state, &queue, &list, target, SURFACE)
            .unwrap()
            .instance_upload_bytes,
        0
    );
    assert_eq!(binding_pair(&state), bindings);
}

#[test]
fn requested_tiers_match_device_capabilities_and_staging() {
    use crate::RendererRequirements;

    let base = RendererRequirements::baseline();
    assert_eq!(wgpu::Limits::defaults(), WgpuUiRenderer::required_limits());
    assert_eq!(
        base.required_features(),
        WgpuUiRenderer::required_features()
    );
    assert!(
        base.clone()
            .with_anisotropic_filtering(true)
            .required_downlevel_flags()
            .contains(wgpu::DownlevelFlags::ANISOTROPIC_FILTERING)
    );
    let mut payloads = PaintPayloadBuffer::new();
    payloads.push_dynamic_gradient(gradient(0.5)).unwrap();
    payloads.push_dynamic_bg_image(image(0.5)).unwrap();
    let baseline = base.required_limits();
    let indexed = base.clone().with_indexed_gradients(true).required_limits();
    let images = base.with_indexed_bg_images(true).required_limits();
    for limits in [&baseline, &indexed, &images] {
        assert_eq!(
            limits.max_samplers_per_shader_stage,
            wgpu::Limits::downlevel_defaults().max_samplers_per_shader_stage
        );
    }
    let constrained = wgpu::Limits {
        max_samplers_per_shader_stage: 2,
        ..indexed.clone()
    };
    for (limits, storage, gradients, images) in [
        (baseline, 2, false, false),
        (constrained, 3, true, false),
        (indexed, 3, true, true),
        (images, 3, true, true),
    ] {
        assert_eq!(limits.max_storage_buffers_per_shader_stage, storage);
        let (renderer, _) = setup(limits.clone());
        let caps = renderer.capabilities();
        assert!(caps.storage_buffers);
        assert_eq!(
            (caps.indexed_gradients, caps.indexed_bg_images),
            (gradients, images)
        );
        for (used, supported) in [
            ([false, false], true),
            ([true, false], gradients),
            ([false, true], images),
            ([true, true], images),
        ] {
            let mut buffers = None;
            let result = renderer.stage_paint(
                &mut buffers,
                used,
                Some(&payloads),
                &limits,
                &mut |_, _, _| Ok(()),
            );
            if supported {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(RenderError::UnsupportedIndexedPaint)));
                assert!(buffers.is_none());
            }
        }
    }
}
