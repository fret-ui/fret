use fret_render::{DrawCmd, DrawList, GlyphKey, PositionedGlyph, UiSurface};

use super::*;
use crate::{GpuAdmissionLimits, GpuAdmissionResource};

const SIZE: [u32; 2] = [128; 2];

fn renderer_for_layers() -> (WgpuUiRenderer, wgpu::Queue, PassTargetKey) {
    let (adapter, device, queue) = super::super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let format = wgpu::TextureFormat::Rgba16Float;
    let target = PassTargetKey::new(format);
    // Noop exposes no adapter format capabilities. Seed the pipeline for a
    // WebGPU-guaranteed format so these tests exercise the renderer and its
    // attachment lifecycle independently of hardware capability discovery.
    renderer.capabilities.isolated_layer_format = Some(format);
    renderer
        .pipelines
        .insert(target, renderer.shaders.pipelines(&device, target));
    (renderer, queue, target)
}

fn surface(side: f32) -> UiSurface {
    UiSurface::Offscreen {
        width: side,
        height: side,
        scale_factor: 1.0,
    }
}

fn layer(list: &mut DrawList, side: f32, children: impl FnOnce(&mut DrawList)) {
    let bounds = Rect::new(0.0, 0.0, side, side);
    list.push(DrawCmd::PushLayer {
        opacity: 0.75,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: None,
    });
    list.push_quad(
        bounds,
        UiColor::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    children(list);
    list.push(DrawCmd::PopLayer);
}

fn submit(renderer: &WgpuUiRenderer, state: &mut UiPassState, queue: &wgpu::Queue) {
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            state,
            &mut encoder,
            SIZE,
            BackdropSource::Clear(Color::TRANSPARENT),
        )
        .unwrap();
    let submission_index = queue.submit([encoder.finish()]);
    renderer
        .device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission_index),
            timeout: None,
        })
        .unwrap();
}

#[test]
fn warmed_layer_preparation_and_submission_traversal_allocate_nothing() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    layer(&mut list, 96.0, |list| layer(list, 32.0, |_| {}));
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);

    // Measure Fret's preparation and dispatch. The native encoder and queue allocate
    // their own command and submission storage even on the no-op backend.
    let allocations = allocation_counter::measure(|| {
        for _ in 0..16 {
            let stats = renderer
                .prepare(&mut state, &queue, &list, target, surface(128.0))
                .unwrap();
            assert_eq!(stats.instance_upload_bytes, 0);
            let target = renderer.isolated_layer_target();
            renderer
                .prepare_layer_textures(
                    &state.geometry.layers.draws,
                    state.layers.as_mut().unwrap(),
                    target,
                    (target.unwrap(), 1.0),
                )
                .unwrap();
            let mut passes = 0;
            renderer
                .for_each_layer_pass(&mut state, |state, id, target, batches| {
                    let view = &state.layers.as_ref().unwrap().textures[id]
                        .as_ref()
                        .unwrap()
                        .view;
                    assert_eq!(
                        target.pixels.size,
                        if passes == 0 { [32; 2] } else { [96; 2] }
                    );
                    assert!(view.texture().width() >= target.pixels.size[0]);
                    assert!(!batches.is_empty());
                    passes += 1;
                    Ok(())
                })
                .unwrap();
            assert_eq!(passes, 2);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    submit(&renderer, &mut state, &queue);
}

#[test]
fn admission_rejects_candidates_before_replacing_the_live_pass() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    layer(&mut list, 32.0, |_| {});
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);
    let admitted = state.last_stats();
    let texture = state.layers.as_ref().unwrap().textures[0]
        .as_ref()
        .unwrap()
        .view
        .clone();

    list.clear();
    layer(&mut list, 2048.0, |list| {
        // Admission must run before the candidate can query or populate the atlas.
        list.push_glyph_run(
            &[PositionedGlyph {
                key: GlyphKey {
                    size_px_q4: 256,
                    ..Default::default()
                },
                x: 10.0,
                y: 30.0,
            }],
            UiColor::WHITE,
        );
        layer(list, 64.0, |_| {});
    });
    for (limits, expected) in [
        (
            GpuAdmissionLimits {
                max_attachment_dimension: 1024,
                ..Default::default()
            },
            (GpuAdmissionResource::AttachmentDimension, 2048, 1024),
        ),
        (
            GpuAdmissionLimits {
                max_attachment_megapixels: 1,
                ..Default::default()
            },
            (
                GpuAdmissionResource::AttachmentSamples,
                4_194_304,
                1_000_000,
            ),
        ),
        (
            GpuAdmissionLimits {
                max_offscreen_megapixels: 1,
                ..Default::default()
            },
            (GpuAdmissionResource::OffscreenSamples, 4_194_304, 1_000_000),
        ),
        (
            GpuAdmissionLimits {
                max_isolated_layers: 1,
                ..Default::default()
            },
            (GpuAdmissionResource::IsolatedLayers, 2, 1),
        ),
        (
            GpuAdmissionLimits {
                max_nesting_depth: 1,
                ..Default::default()
            },
            (GpuAdmissionResource::NestingDepth, 2, 1),
        ),
    ] {
        renderer.set_gpu_admission_limits(limits);
        let error = renderer
            .prepare(&mut state, &queue, &list, target, surface(2048.0))
            .unwrap_err();
        assert!(
            matches!(error, RenderError::GpuAdmissionExceeded { resource, requested, limit }
            if (resource, requested, limit) == expected),
            "{error:?}"
        );
        assert_eq!(state.last_stats(), admitted);
        assert_eq!(state.layer_count(), 1);
        assert_eq!(renderer.glyph_atlas_page_count(), 0);
        let layers = state.layers.as_ref().unwrap();
        assert!(layers.ready);
        assert_eq!(layers.textures[0].as_ref().unwrap().view, texture);
    }
    submit(&renderer, &mut state, &queue);
}

#[test]
fn admitted_layer_replacement_retires_old_backing_before_allocating() {
    let (mut renderer, queue, target) = renderer_for_layers();
    renderer.set_gpu_admission_limits(GpuAdmissionLimits {
        max_offscreen_megapixels: 5,
        ..Default::default()
    });
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    layer(&mut list, 1024.0, |_| {});
    layer(&mut list, 32.0, |_| {});
    renderer
        .prepare(&mut state, &queue, &list, target, surface(2048.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);
    let slots = &state.layers.as_ref().unwrap().textures;
    assert_eq!(slots[0].as_ref().unwrap().view.texture().width(), 1024);
    let unchanged = slots[1].as_ref().unwrap().view.clone();

    list.clear();
    layer(&mut list, 2048.0, |_| {});
    layer(&mut list, 32.0, |_| {});
    renderer
        .prepare(&mut state, &queue, &list, target, surface(2048.0))
        .unwrap();
    let slots = &state.layers.as_ref().unwrap().textures;
    assert!(slots[0].is_none());
    assert_eq!(slots[1].as_ref().unwrap().view, unchanged);
    submit(&renderer, &mut state, &queue);
    assert_eq!(
        state.layers.as_ref().unwrap().textures[0]
            .as_ref()
            .unwrap()
            .view
            .texture()
            .width(),
        2048
    );
}

#[test]
fn spatial_layer_scratch_and_draw_list_reuse_warmed_storage() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let effect =
        LayerEffect::default()
            .with_blur(5.0)
            .with_drop_shadow(fret_render::DropShadow::new(
                [6.0, 0.0],
                3.0,
                UiColor::BLACK,
            ));
    let mut list = DrawList::new();
    let redraw = |list: &mut DrawList| {
        let bounds = Rect::new(30.0, 0.0, 32.0, 2.0);
        list.clear();
        let id = list.push_layer_effect(effect);
        list.push(DrawCmd::PushLayer {
            opacity: 0.5,
            blend_mode: BlendMode::SrcOver,
            bounds,
            effect: Some(id),
        });
        list.push_quad(
            bounds,
            UiColor::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push(DrawCmd::PopLayer);
    };
    redraw(&mut list);
    assert_eq!(
        allocation_counter::measure(|| {
            for _ in 0..16 {
                redraw(&mut list);
            }
        })
        .count_total,
        0
    );
    let surface = UiSurface::Offscreen {
        width: SIZE[0] as f32,
        height: SIZE[1] as f32,
        scale_factor: 1.0,
    };
    renderer
        .prepare(&mut state, &queue, &list, target, surface)
        .unwrap();
    submit(&renderer, &mut state, &queue);
    let layers = state.layers.as_mut().unwrap();
    let backing = layers.textures[0].as_ref().unwrap().view.clone();
    let output = layers.textures[0]
        .as_ref()
        .unwrap()
        .filters
        .as_ref()
        .unwrap()
        .view()
        .clone();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..16 {
            renderer
                .prepare_layer_textures(
                    &state.geometry.layers.draws,
                    layers,
                    Some(target),
                    (target, 1.0),
                )
                .unwrap();
            let current = layers.textures[0].as_ref().unwrap();
            assert_eq!(current.view, backing);
            assert_eq!(current.filters.as_ref().unwrap().view(), &output);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    submit(&renderer, &mut state, &queue);
    assert_eq!(state.last_stats().filter_pass_count, 8);
}
