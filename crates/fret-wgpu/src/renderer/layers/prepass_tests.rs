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
        .insert(target, super::super::PipelineSet::default());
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
    layer_rect(list, Rect::new(0.0, 0.0, side, side), None, children);
}

fn layer_rect(
    list: &mut DrawList,
    bounds: Rect,
    effect: Option<LayerEffect>,
    children: impl FnOnce(&mut DrawList),
) {
    let effect = effect.map(|effect| list.push_layer_effect(effect));
    list.push(DrawCmd::PushLayer {
        opacity: 0.75,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect,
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
            submission_index,
            timeout: None,
        })
        .unwrap();
}

#[test]
fn rejected_sandbox_destination_reads_preserve_the_admitted_pass() {
    let (mut renderer, queue, target) = renderer_for_layers();
    renderer.capabilities.backdrop = false;
    let mut state = renderer.create_sandbox_pass_state(Default::default());
    let mut admitted = DrawList::new();
    let bounds = Rect::new(8., 8., 24., 24.);
    admitted.push_quad(
        bounds,
        UiColor::WHITE,
        Default::default(),
        1.,
        Default::default(),
    );
    renderer
        .prepare(&mut state, &queue, &admitted, target, surface(128.))
        .unwrap();
    for (mode, effect) in [
        (
            BlendMode::SrcOver,
            Some(LayerEffect::default().with_blur(3.)),
        ),
        (BlendMode::Difference, None),
    ] {
        let mut rejected = DrawList::new();
        layer_rect(&mut rejected, bounds, effect, |_| {});
        if let DrawCmd::PushLayer { blend_mode, .. } = &mut rejected.commands_mut()[0] {
            *blend_mode = mode;
        }
        assert!(matches!(
            renderer.prepare(&mut state, &queue, &rejected, target, surface(128.)),
            Err(RenderError::UnsupportedBackdropTarget)
        ));
        assert_eq!(
            state.prepared.as_ref().unwrap().signature.draw_list,
            admitted.cache_key()
        );
        renderer
            .prepare(&mut state, &queue, &admitted, target, surface(128.))
            .unwrap();
        assert_eq!(
            state.prepare_reuse_outcome(),
            Some(crate::PrepareReuseOutcome::Hit)
        );
    }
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
    assert!(state.layers.as_ref().unwrap().pool.idle.is_empty());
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

#[test]
fn shifted_siblings_reuse_physical_layers_and_idle_frames_expire_them() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let mut first = None;
    for earlier in [true, false, true, false] {
        list.clear();
        if earlier {
            layer(&mut list, 64.0, |_| {});
        }
        layer(&mut list, 32.0, |_| {});
        renderer
            .prepare(&mut state, &queue, &list, target, surface(128.0))
            .unwrap();
        submit(&renderer, &mut state, &queue);
        let layers = state.layers.as_ref().unwrap();
        let sibling = layers.textures[usize::from(earlier)].as_ref().unwrap();
        assert_eq!(sibling.id, *first.get_or_insert(sibling.id));
        assert_eq!(layers.pool.last_id, 2);
    }
    list.clear();
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    assert_eq!(state.layers.as_ref().unwrap().pool.idle.len(), 2);
    layer(&mut list, 32.0, |_| {});
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);
    let layers = state.layers.as_ref().unwrap();
    assert_eq!(layers.textures[0].as_ref().unwrap().id, first.unwrap());
    assert_eq!(layers.pool.last_id, 2);
    list.clear();
    for _ in 0..IDLE_LAYER_FRAMES - 1 {
        renderer
            .prepare(&mut state, &queue, &list, target, surface(128.0))
            .unwrap();
    }
    assert_eq!(state.layers.as_ref().unwrap().pool.idle.len(), 1);
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    assert!(state.layers.as_ref().unwrap().pool.idle.is_empty());
    assert_eq!(state.offscreen_attachment_bytes()[0], 0);
}

#[test]
fn scene_mask_tracks_physical_parent_across_replacement_and_reuse() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let mut prior = None;
    for side in [32.0, 128.0, 32.0] {
        list.clear();
        layer(&mut list, side, |list| {
            let bounds = Rect::new(4.0, 4.0, 12.0, 12.0);
            list.push(DrawCmd::BackdropBlur {
                bounds,
                corners: Default::default(),
                radius: 1.0,
                opacity: 1.0,
                saturation: 1.0,
            });
            list.push(DrawCmd::PushLayer {
                bounds,
                opacity: 1.0,
                blend_mode: BlendMode::DstOut,
                effect: None,
            });
            list.push_quad(
                bounds,
                UiColor::WHITE,
                Default::default(),
                1.0,
                Default::default(),
            );
            list.push(DrawCmd::PopLayer);
        });
        renderer
            .prepare(&mut state, &queue, &list, target, surface(128.0))
            .unwrap();
        if let Some(child) = &state.layers.as_ref().unwrap().textures[1] {
            assert!(child.scene_mask_binding.is_none());
        }
        submit(&renderer, &mut state, &queue);
        let layers = state.layers.as_ref().unwrap();
        let parent = layers.textures[0].as_ref().unwrap();
        let child = layers.textures[1].as_ref().unwrap();
        assert_eq!(child.scene_mask_parent, Some((0, parent.id)));
        let binding = child.scene_mask_binding.as_ref().unwrap();
        if let Some((old_parent, old_child, old_binding)) = prior {
            assert_ne!(parent.id, old_parent);
            assert_eq!(child.id, old_child);
            assert_ne!(*binding, old_binding);
        }
        prior = Some((parent.id, child.id, binding.clone()));
    }
    assert_eq!(state.layers.as_ref().unwrap().pool.last_id, 3);
}

#[test]
fn equal_sized_siblings_keep_region_affinity_without_heap_growth() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let mut sibling = None;
    for earlier in [true, false, true, false] {
        list.clear();
        if earlier {
            layer(&mut list, 32.0, |_| {});
        }
        let bounds = Rect::new(64.0, 0.0, 32.0, 32.0);
        list.push(DrawCmd::PushLayer {
            bounds,
            opacity: 0.5,
            blend_mode: BlendMode::SrcOver,
            effect: None,
        });
        list.push_quad(
            bounds,
            UiColor::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push(DrawCmd::PopLayer);
        renderer
            .prepare(&mut state, &queue, &list, target, surface(128.0))
            .unwrap();
        submit(&renderer, &mut state, &queue);
        let layers = state.layers.as_ref().unwrap();
        let id = layers.textures.last().unwrap().as_ref().unwrap().id;
        assert_eq!(id, *sibling.get_or_insert(id));
        assert_eq!(layers.pool.last_id, 2);
    }
    let layers = state.layers.as_mut().unwrap();
    let pass = state.prepared.as_ref().unwrap();
    let target = renderer.isolated_layer_target();
    assert_eq!(
        allocation_counter::measure(|| {
            for _ in 0..16 {
                layers.retain_backings(&mut state.geometry, pass, target, None);
                layers.assign(&state.geometry, pass, target, true, None);
                let texture = layers.textures[0].take().unwrap();
                let key = texture.key;
                layers.pool.recycle(texture);
                layers.textures[0] = layers.pool.take(key, None);
                layers.age_idle_textures();
            }
        })
        .count_total,
        0
    );
}

#[test]
fn active_layers_reserve_slots_and_pixels_before_the_newest_idle_texture() {
    for (slots, megapixels) in [(2, 2), (3, 1)] {
        let (mut renderer, queue, target) = renderer_for_layers();
        renderer.set_gpu_admission_limits(GpuAdmissionLimits {
            max_isolated_layers: slots,
            max_offscreen_megapixels: megapixels,
            ..Default::default()
        });
        let mut state = renderer.create_pass_state();
        let mut list = DrawList::new();
        for count in [2, 1] {
            list.clear();
            for _ in 0..count {
                layer(&mut list, 512.0, |_| {});
            }
            renderer
                .prepare(&mut state, &queue, &list, target, surface(1024.0))
                .unwrap();
            submit(&renderer, &mut state, &queue);
        }
        let layers = state.layers.as_ref().unwrap();
        assert_eq!(layers.pool.idle.len(), 1);
        let recent = layers.textures[0].as_ref().unwrap().id;
        list.clear();
        layer_rect(&mut list, Rect::new(0.0, 0.0, 1024.0, 512.0), None, |_| {});
        renderer
            .prepare(&mut state, &queue, &list, target, surface(1024.0))
            .unwrap();
        let layers = state.layers.as_ref().unwrap();
        assert!(state.layer_count() + layers.pool.idle.len() <= slots as usize);
        // The new active texture has a reservation even before the prepass allocates it.
        assert!(layers.textures[0].is_none());
        assert_eq!(layers.pool.idle.len(), 1);
        assert_eq!(layers.pool.idle[0].0.id, recent);
        assert_eq!(layers.pool.idle[0].1, 1); // A successful prepare ages the pool once.
    }
}

#[test]
fn hidden_layers_reuse_idle_backings_after_resize_and_reserve_each_match_once() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    for side in [128.0, 256.0] {
        layer(&mut list, side, |_| {});
    }
    renderer
        .prepare(&mut state, &queue, &list, target, surface(256.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);
    let layers = state.layers.as_ref().unwrap();
    let ids = [0, 1].map(|i| layers.textures[i].as_ref().unwrap().id);
    list.clear();
    renderer
        .prepare(&mut state, &queue, &list, target, surface(256.0))
        .unwrap();
    assert!(state.layers.as_ref().unwrap().textures.is_empty());
    // The small draw must leave the exact 128px match for its sibling. Only one
    // such texture exists, so the other sibling needs the idle 256px backing.
    for side in [64.0, 128.0, 128.0] {
        layer(&mut list, side, |_| {});
    }
    renderer
        .prepare(&mut state, &queue, &list, target, surface(256.0))
        .unwrap();
    let layers = state.layers.as_ref().unwrap();
    assert!(layers.textures[0].is_none());
    assert_eq!([1, 2].map(|i| layers.textures[i].as_ref().unwrap().id), ids);
    assert!(layers.pool.idle.is_empty());
    submit(&renderer, &mut state, &queue);
    assert_eq!(state.layers.as_ref().unwrap().pool.last_id, 3);
}

#[test]
fn resized_layer_prefers_the_smallest_compatible_area_in_either_order() {
    let (mut renderer, queue, target) = renderer_for_layers();
    for heights in [[128.0, 256.0], [256.0, 128.0]] {
        let mut state = renderer.create_pass_state();
        let mut list = DrawList::new();
        for height in heights {
            layer_rect(&mut list, Rect::new(0.0, 0.0, 256.0, height), None, |_| {});
        }
        renderer
            .prepare(&mut state, &queue, &list, target, surface(256.0))
            .unwrap();
        submit(&renderer, &mut state, &queue);
        list.clear();
        layer(&mut list, 128.0, |_| {});
        renderer
            .prepare(&mut state, &queue, &list, target, surface(256.0))
            .unwrap();
        let texture = state.layers.as_ref().unwrap().textures[0].as_ref().unwrap();
        assert_eq!(texture.key.backing, attachment_extent([256, 128]));
    }
}

#[test]
fn oversized_idle_backing_triggers_preflight_and_falls_back_to_canonical_extent() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    for _ in 0..2 {
        layer(&mut list, 1024.0, |_| {});
    }
    renderer
        .prepare(&mut state, &queue, &list, target, surface(1024.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);
    list.clear();
    renderer.set_gpu_admission_limits(GpuAdmissionLimits {
        max_offscreen_megapixels: 3,
        ..Default::default()
    });
    renderer
        .prepare(&mut state, &queue, &list, target, surface(512.0))
        .unwrap();
    // Three canonical targets fit. Promoting two would cost over two megapixels.
    for _ in 0..3 {
        layer(&mut list, 512.0, |_| {});
    }
    assert!(super::super::admission::needs_compositing_preflight(
        &list,
        state.prepared.as_ref().unwrap(),
        state.layers.as_deref(),
        false
    ));
    renderer.set_gpu_admission_limits(GpuAdmissionLimits {
        max_offscreen_megapixels: 2,
        ..Default::default()
    });
    renderer
        .prepare(&mut state, &queue, &list, target, surface(512.0))
        .unwrap();
    for draw in &state.geometry.layers.draws {
        assert_eq!(draw.backing, Some(attachment_extent([512; 2])));
    }
    assert_eq!(state.layers.as_ref().unwrap().pool.idle.len(), 1);
    submit(&renderer, &mut state, &queue);
    assert_eq!(state.last_stats().layer_pass_count, 3);
}

#[test]
fn discarded_ring_prepass_reuploads_filters_on_the_reassigned_texture() {
    use crate::StagingRing;
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let filtered = |list: &mut DrawList, side| {
        layer_rect(
            list,
            Rect::new(32.0, 32.0, side, side),
            Some(LayerEffect::default().with_blur(3.0)),
            |_| {},
        );
    };
    filtered(&mut list, 24.0);
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);
    let original = state.layers.as_ref().unwrap().textures[0]
        .as_ref()
        .unwrap()
        .id;
    list.clear();
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    assert_eq!(state.layers.as_ref().unwrap().pool.idle.len(), 1);
    // Change the filter extent within the same bucket, forcing new parameters.
    filtered(&mut list, 28.0);
    let mut encoder = renderer.device.create_command_encoder(&Default::default());
    let mut ring = StagingRing::new(&renderer.device);
    ring.begin_frame().unwrap();
    let token = renderer
        .prepare_with_ring(
            &mut state,
            &list,
            target,
            surface(128.0),
            &fret_render::font_resolver(|_| None),
            FrameRingUpload::new(&mut encoder, &mut ring),
        )
        .unwrap();
    ring.finish(&mut encoder).unwrap();
    token.submitted(&crate::SubmissionReceipt::from_submit(
        queue.submit([encoder.finish()]),
    ));
    let mut passes = None;
    for attempt in 0..3 {
        // A fresh ring makes filter uploads observable independently of frame uploads.
        let mut ring = StagingRing::new(&renderer.device);
        let mut encoder = renderer.device.create_command_encoder(&Default::default());
        ring.begin_frame().unwrap();
        let prepass = renderer
            .prepare_layers_with_ring(
                &mut state,
                FrameRingUpload::new(&mut encoder, &mut ring),
                SIZE,
                BackdropSource::Clear(Color::TRANSPARENT),
            )
            .unwrap();
        let layers = prepass.state().layers.as_ref().unwrap();
        assert!(layers.ready);
        assert_eq!(layers.textures[0].as_ref().unwrap().id, original);
        let stats = prepass.state().last_stats();
        assert_eq!(stats.layer_pass_count, 1);
        assert!(stats.filter_pass_count > 0);
        assert_eq!(
            stats.filter_pass_count,
            *passes.get_or_insert(stats.filter_pass_count)
        );
        assert_eq!(ring.resident_chunks(), usize::from(attempt < 2));
        if attempt == 0 {
            prepass.abort();
            drop(encoder);
            ring.abort_frame();
            let layers = state.layers.as_ref().unwrap();
            assert!(!layers.ready);
            assert_eq!(layers.confirmed, None);
        } else {
            ring.finish(&mut encoder).unwrap();
            prepass.submitted(&crate::SubmissionReceipt::from_submit(
                queue.submit([encoder.finish()]),
            ));
        }
    }
}

#[test]
fn cached_prepass_redraws_shifted_siblings_and_retries_unconfirmed_reuse() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    let mut sibling = None;
    let mut inserted = None;
    for (earlier, discard, expected) in [
        (false, false, 1),
        (false, false, 0),
        (true, false, 2),
        (false, true, 1),
        (false, false, 1),
        (false, false, 0),
        (true, false, 2),
        (false, false, 1),
    ] {
        if list.commands().is_empty() || earlier != (state.layer_count() == 2) {
            list.clear();
            if earlier {
                layer(&mut list, 64.0, |_| {});
            }
            layer(&mut list, 32.0, |_| {});
        }
        renderer
            .prepare(&mut state, &queue, &list, target, surface(128.0))
            .unwrap();
        let mut encoder = renderer.device.create_command_encoder(&Default::default());
        let prepass = renderer
            .prepare_layers_cached(
                &mut state,
                &mut encoder,
                SIZE,
                BackdropSource::Clear(Color::TRANSPARENT),
            )
            .unwrap();
        assert_eq!(prepass.state().last_stats().layer_pass_count, expected);
        let layers = prepass.state().layers.as_ref().unwrap();
        let id = layers.textures[usize::from(earlier)].as_ref().unwrap().id;
        assert_eq!(id, *sibling.get_or_insert(id));
        if earlier {
            let id = layers.textures[0].as_ref().unwrap().id;
            assert_eq!(id, *inserted.get_or_insert(id));
        }
        if discard {
            drop(prepass);
            drop(encoder);
        } else {
            prepass.submitted(&crate::SubmissionReceipt::from_submit(
                queue.submit([encoder.finish()]),
            ));
        }
        let layers = state.layers.as_ref().unwrap();
        assert_eq!(layers.ready, !discard);
        assert_eq!(layers.confirmed, (!earlier && !discard).then_some(SIZE));
    }
    assert_eq!(state.layers.as_ref().unwrap().pool.last_id, 2);
}

#[test]
fn warmed_prepare_with_idle_textures_allocates_nothing() {
    let (mut renderer, queue, target) = renderer_for_layers();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    layer(&mut list, 64.0, |_| {});
    layer(&mut list, 32.0, |_| {});
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);
    list.clear();
    layer(&mut list, 32.0, |_| {});
    renderer
        .prepare(&mut state, &queue, &list, target, surface(128.0))
        .unwrap();
    submit(&renderer, &mut state, &queue);
    let allocations = allocation_counter::measure(|| {
        for _ in 0..16 {
            let stats = renderer
                .prepare(&mut state, &queue, &list, target, surface(128.0))
                .unwrap();
            assert_eq!(stats.instance_upload_bytes, 0);
            assert_eq!(state.layers.as_ref().unwrap().pool.idle.len(), 1);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}
