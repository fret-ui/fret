use super::gpu_harness::{isolated_gpu, isolated_gpu_pair, read_pixels};
use super::put;
use super::{
    BLUE, FORMAT, GREEN, SIDE, SURFACE, TARGET, assert_no_upload, at, external, headless_gpu,
    projection, quad, record_pixels, render_pixels, sampled_texture, sprite, texture, texture_desc,
};
use fret_render::{Color, DrawList, Rect, TextureId};
use fret_wgpu::{
    AlphaMode, ColorTransfer, ExternalTextureDesc, RenderError, UiPassState, WgpuUiRenderer,
};
use std::sync::Arc;

#[test]
fn culled_sprites_and_external_textures_are_revalidated_after_registry_changes() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let image = texture(&device, 1, 1, FORMAT, wgpu::TextureUsages::TEXTURE_BINDING);
    let offscreen = Rect::new(256.0, 256.0, 8.0, 8.0);
    for draw in [sprite, external] {
        let id = TextureId(7);
        renderer
            .register_external_texture(id, texture_desc(&image))
            .unwrap();
        let mut state = renderer.create_pass_state();
        let mut list = DrawList::new();
        list.push(quad(Rect::new(4.0, 4.0, 8.0, 8.0), GREEN));
        list.push(draw(id.0, offscreen, Color::WHITE));
        let stats = renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(
            (
                stats.draw_calls,
                stats.sprite_instances,
                stats.external_textures
            ),
            (1, 0, 0)
        );
        assert_no_upload(
            renderer
                .prepare(&mut state, &queue, &list, TARGET, SURFACE)
                .unwrap(),
        );
        assert!(
            renderer
                .update_external_texture(
                    id,
                    texture_desc(&image).with(|desc| desc.alpha = AlphaMode::Premultiplied)
                )
                .unwrap()
        );
        let updated = renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(updated.instance_upload_bytes, stats.instance_upload_bytes);
        assert!(renderer.unregister_external_texture(id));
        assert!(
            matches!(renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE), Err(RenderError::MissingTexture(missing)) if missing == id)
        );
        queue.submit([]);
    }
}

#[test]
fn texture_descriptors_mix_alpha_transfer_and_filter_in_one_pass() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING;
    let mut list = DrawList::new();
    let tint = Color::from_linear(0.5, 1.0, 1.0, 0.5);
    let cases = [
        (
            FORMAT,
            ColorTransfer::Linear,
            AlphaMode::Straight,
            [128, 64, 0, 128],
            tint,
        ),
        (
            FORMAT,
            ColorTransfer::Linear,
            AlphaMode::Premultiplied,
            [64, 32, 0, 128],
            tint,
        ),
        (
            FORMAT,
            ColorTransfer::Srgb,
            AlphaMode::Straight,
            [128, 0, 0, 128],
            Color::WHITE,
        ),
        (
            FORMAT,
            ColorTransfer::Srgb,
            AlphaMode::Premultiplied,
            [64, 0, 0, 128],
            Color::WHITE,
        ),
        (
            wgpu::TextureFormat::Rgba8UnormSrgb,
            ColorTransfer::Linear,
            AlphaMode::Straight,
            [128, 0, 0, 128],
            Color::WHITE,
        ),
    ];
    for (i, (format, transfer, alpha, bytes, tint)) in cases.into_iter().enumerate() {
        let id = i as u32;
        let image = texture(&device, 1, 1, format, usage);
        put(&queue, &image, &bytes);
        renderer
            .register_external_texture(
                TextureId(id),
                texture_desc(&image).with(|desc| {
                    desc.transfer = transfer;
                    desc.alpha = alpha;
                }),
            )
            .unwrap();
        list.push(external(
            id,
            Rect::new(20.0 * i as f32, 0.0, 16.0, 16.0),
            tint,
        ));
    }
    list.push(sprite(1, Rect::new(100.0, 0.0, 16.0, 16.0), tint));
    let gradient = texture(&device, 2, 1, FORMAT, usage);
    put(&queue, &gradient, &[255, 0, 0, 255, 0, 255, 0, 255]);
    for (id, sampler, x) in [
        (5, fret_wgpu::TextureSamplerDesc::default(), 0.0),
        (6, fret_wgpu::TextureSamplerDesc::LINEAR, 40.0),
    ] {
        renderer
            .register_external_texture(
                TextureId(id),
                texture_desc(&gradient).with(|desc| desc.sampler = sampler),
            )
            .unwrap();
        list.push(external(id, Rect::new(x, 32.0, 32.0, 16.0), Color::WHITE));
    }
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(renderer.external_texture_count(), 7);
    assert_eq!(
        (
            stats.external_textures,
            stats.sprite_instances,
            stats.draw_calls
        ),
        (7, 1, 8)
    );
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    for x in [8, 28, 108] {
        assert_eq!(at(&pixels, x, 8), [16, 16, 0, 64]);
    }
    for x in [48, 68, 88] {
        let [red, green, blue, alpha] = at(&pixels, x, 8);
        assert!(red.abs_diff(28) <= 1);
        assert_eq!((green, blue, alpha), (0, 0, 128));
    }
    assert_eq!(at(&pixels, 15, 40), [255, 0, 0, 255]);
    let [red, green, blue, alpha] = at(&pixels, 55, 40);
    assert!((130..=140).contains(&red) && (115..=125).contains(&green));
    assert_eq!((blue, alpha), (0, 255));
}

#[test]
fn premultiplied_srgb_samples_clamp_overshoot_and_discard_zero_alpha_rgb() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING;
    let mut list = DrawList::new();
    for (id, x, bytes) in [(0, 0.0, [240, 32, 0, 64]), (1, 24.0, [255, 100, 20, 0])] {
        let image = texture(&device, 1, 1, FORMAT, usage);
        put(&queue, &image, &bytes);
        renderer
            .register_external_texture(
                TextureId(id),
                texture_desc(&image).with(|desc| {
                    desc.transfer = ColorTransfer::Srgb;
                    desc.alpha = AlphaMode::Premultiplied;
                }),
            )
            .unwrap();
        let bounds = Rect::new(x, 0.0, 16.0, 16.0);
        list.push(external(id, bounds, Color::WHITE));
        list.push(sprite(id, Rect::new(x, 24.0, 16.0, 16.0), Color::WHITE));
    }
    list.push(quad(Rect::new(48.0, 0.0, 16.0, 16.0), BLUE));
    list.push(external(1, Rect::new(48.0, 0.0, 16.0, 16.0), Color::WHITE));
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    for y in [8, 32] {
        assert_eq!(at(&pixels, 8, y), [64, 14, 0, 64]);
        assert_eq!(at(&pixels, 32, y), [0; 4]);
    }
    assert_eq!(at(&pixels, 56, 8), [0, 0, 255, 255]);
}

#[test]
fn texture_view_update_reuses_geometry_and_leases_follow_the_recorded_pass() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING;
    let red = texture(&device, 1, 1, FORMAT, usage);
    let green = texture(&device, 1, 1, FORMAT, usage);
    put(&queue, &red, &[255, 0, 0, 255]);
    put(&queue, &green, &[0, 255, 0, 255]);
    let owner = Arc::new(());
    let red_lease = Arc::downgrade(&owner);
    let id = TextureId(1);
    assert!(
        !renderer
            .update_external_texture(id, texture_desc(&red))
            .unwrap()
    );
    renderer
        .register_external_texture(id, texture_desc(&red).with_owner(owner))
        .unwrap();
    let mut list = DrawList::new();
    list.push(external(1, Rect::new(4.0, 4.0, 16.0, 16.0), Color::WHITE));
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();

    let mut encoder = device.create_command_encoder(&Default::default());
    let before = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_with_projection(
                &state,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap()
    });
    assert!(
        renderer
            .update_external_texture(id, texture_desc(&green))
            .unwrap()
    );
    assert_eq!(renderer.external_texture_count(), 1);
    assert!(red_lease.upgrade().is_some());
    let after = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_with_projection(
                &state,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap()
    });
    assert_eq!(state.last_stats(), stats);
    let submission = queue.submit([encoder.finish()]);
    let before = read_pixels(&device, submission.clone(), &before);
    let after = read_pixels(&device, submission, &after);
    assert_eq!(at(&before, 8, 8), [255, 0, 0, 255]);
    assert_eq!(at(&after, 8, 8), [0, 255, 0, 255]);
    assert!(red_lease.upgrade().is_none());

    let owner = Arc::new(());
    let discarded_lease = Arc::downgrade(&owner);
    assert!(
        renderer
            .update_external_texture(id, texture_desc(&red).with_owner(owner))
            .unwrap()
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_with_projection(
                &state,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap()
    });
    assert!(
        renderer
            .update_external_texture(id, texture_desc(&green))
            .unwrap()
    );
    assert!(discarded_lease.upgrade().is_some());
    drop(encoder.finish());
    assert!(discarded_lease.upgrade().is_none());
    assert!(renderer.unregister_external_texture(id));
    assert_eq!(renderer.external_texture_count(), 0);
    assert!(
        matches!(renderer.prepare(&mut state, &queue, &list, TARGET, SURFACE), Err(RenderError::MissingTexture(missing)) if missing == id)
    );
}

#[test]
fn texture_mode_changes_keep_previous_and_new_prepared_descriptors_coherent() {
    use fret_wgpu::{PrepareFallbackReason, PrepareReuseOutcome};

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut older = renderer.create_pass_state();
    let mut newer = renderer.create_pass_state();
    let usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING;
    let first = texture(&device, 1, 1, FORMAT, usage);
    let second = texture(&device, 1, 1, FORMAT, usage);
    put(&queue, &first, &[128, 0, 0, 128]);
    put(&queue, &second, &[0, 64, 0, 128]);
    let id = TextureId(1);
    renderer
        .register_external_texture(id, texture_desc(&first))
        .unwrap();
    let mut list = DrawList::new();
    list.push(external(1, Rect::new(4.0, 4.0, 16.0, 16.0), Color::WHITE));
    renderer
        .prepare(&mut older, &queue, &list, TARGET, SURFACE)
        .unwrap();
    renderer
        .prepare(&mut newer, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert!(
        renderer
            .update_external_texture(
                id,
                texture_desc(&second).with(|desc| {
                    desc.transfer = ColorTransfer::Srgb;
                    desc.alpha = AlphaMode::Premultiplied;
                })
            )
            .unwrap()
    );
    renderer
        .prepare(&mut newer, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(
        newer.prepare_reuse_outcome(),
        Some(PrepareReuseOutcome::Miss(
            PrepareFallbackReason::ResourcesChanged
        ))
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    let old = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_with_projection(
                &older,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap()
    });
    let new = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        renderer
            .render_with_projection(
                &newer,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]),
                projection(),
            )
            .unwrap()
    });
    let submission = queue.submit([encoder.finish()]);
    let old = read_pixels(&device, submission.clone(), &old);
    let new = read_pixels(&device, submission, &new);
    assert_eq!(at(&old, 8, 8), [64, 0, 0, 128]);
    let [red, green, blue, alpha] = at(&new, 8, 8);
    assert!(green.abs_diff(28) <= 1);
    assert_eq!((red, blue, alpha), (0, 0, 128));
}

#[test]
fn rejected_external_texture_replacements_preserve_pixels_sampler_and_lease() {
    use std::sync::Mutex;
    use wgpu::TextureUsages as Usage;

    let (adapter, device, queue) = isolated_gpu();
    let uncaptured = Arc::new(Mutex::new(Vec::new()));
    let errors = Arc::clone(&uncaptured);
    device.on_uncaptured_error(Arc::new(move |error| errors.lock().unwrap().push(error)));
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let id = TextureId(1);
    let original = texture(
        &device,
        2,
        1,
        FORMAT,
        Usage::COPY_DST | Usage::TEXTURE_BINDING,
    );
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    put(&queue, &original, &[red, blue].concat());
    let owner = Arc::new(());
    let lease = Arc::downgrade(&owner);
    renderer
        .register_external_texture(
            id,
            texture_desc(&original)
                .with(|desc| desc.sampler = fret_wgpu::TextureSamplerDesc::default())
                .with_owner(owner),
        )
        .unwrap();
    let mut list = DrawList::new();
    list.push(external(
        id.0,
        Rect::new(0.0, 0.0, 64.0, 16.0),
        Color::WHITE,
    ));
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();

    let array = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: Usage::TEXTURE_BINDING | Usage::RENDER_ATTACHMENT,
        view_formats: &[FORMAT.add_srgb_suffix()],
        texture_binding_view_dimension: None,
    });
    let view = |descriptor, transfer| {
        ExternalTextureDesc::from_texture_view(
            &array,
            &wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                array_layer_count: Some(1),
                ..descriptor
            },
            transfer,
            AlphaMode::Straight,
            fret_wgpu::TextureSamplerDesc::LINEAR,
        )
    };
    let render_only = view(
        wgpu::TextureViewDescriptor {
            usage: Some(Usage::RENDER_ATTACHMENT),
            ..Default::default()
        },
        ColorTransfer::Linear,
    );
    let srgb_view = view(
        wgpu::TextureViewDescriptor {
            format: Some(FORMAT.add_srgb_suffix()),
            ..Default::default()
        },
        ColorTransfer::Linear,
    );
    let invalid_mip = view(
        wgpu::TextureViewDescriptor {
            base_mip_level: 1,
            mip_level_count: Some(1),
            ..Default::default()
        },
        ColorTransfer::Linear,
    );
    let unpermitted_format = ExternalTextureDesc::from_texture_view(
        &original,
        &wgpu::TextureViewDescriptor {
            format: Some(FORMAT.add_srgb_suffix()),
            ..Default::default()
        },
        ColorTransfer::Linear,
        AlphaMode::Straight,
        fret_wgpu::TextureSamplerDesc::LINEAR,
    );
    assert!(uncaptured.lock().unwrap().is_empty());
    let missing_usage = texture(&device, 1, 1, FORMAT, Usage::RENDER_ATTACHMENT);
    let multisample = sampled_texture(&device, 1, 1, FORMAT, Usage::RENDER_ATTACHMENT, 4);
    let integer = texture(
        &device,
        1,
        1,
        wgpu::TextureFormat::Rgba8Uint,
        Usage::TEXTURE_BINDING,
    );
    let destroyed = texture(&device, 1, 1, FORMAT, Usage::TEXTURE_BINDING);
    let destroyed_view = ExternalTextureDesc::new(
        destroyed.create_view(&Default::default()),
        ColorTransfer::Linear,
        AlphaMode::Straight,
        fret_wgpu::TextureSamplerDesc::LINEAR,
    );
    destroyed.destroy();

    let attempted_owner = Arc::new(());
    let attempted_lease = Arc::downgrade(&attempted_owner);
    assert!(matches!(
        renderer.register_external_texture(id, texture_desc(&array).with_owner(attempted_owner)),
        Err(RenderError::ExternalTextureBinding { id: rejected, .. }) if rejected == id
    ));
    assert!(attempted_lease.upgrade().is_none());
    for desc in [
        render_only,
        texture_desc(&integer),
        destroyed_view,
        invalid_mip,
        unpermitted_format,
    ] {
        assert!(matches!(
            renderer.update_external_texture(id, desc),
            Err(RenderError::ExternalTextureBinding { id: rejected, .. }) if rejected == id
        ));
    }
    for desc in [
        texture_desc(&missing_usage),
        texture_desc(&multisample),
        srgb_view
            .clone()
            .with(|desc| desc.transfer = ColorTransfer::Srgb),
    ] {
        assert!(matches!(
            renderer.update_external_texture(id, desc),
            Err(RenderError::InvalidExternalTexture { id: rejected, .. }) if rejected == id
        ));
    }
    assert_eq!(renderer.external_texture_count(), 1);
    assert!(lease.upgrade().is_some());
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 31, 8), red);
    assert_eq!(at(&pixels, 32, 8), blue);
    assert!(lease.upgrade().is_some());
    assert!(renderer.update_external_texture(id, srgb_view).unwrap());
    assert!(lease.upgrade().is_none());
    assert!(uncaptured.lock().unwrap().is_empty(), "{uncaptured:?}");
}

#[test]
fn external_texture_registration_rejects_views_from_another_device() {
    let [(adapter, device, _), (_, foreign_device, _)] = isolated_gpu_pair();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let foreign = texture(
        &foreign_device,
        1,
        1,
        FORMAT,
        wgpu::TextureUsages::TEXTURE_BINDING,
    );
    let id = TextureId(1);
    assert!(matches!(
        renderer.register_external_texture(id, texture_desc(&foreign)),
        Err(RenderError::ExternalTextureBinding { id: rejected, .. }) if rejected == id
    ));
    assert_eq!(renderer.external_texture_count(), 0);
}

#[test]
fn viewport_handles_isolate_updates_and_preserve_prepared_frames() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let solid = |rgba: [u8; 4]| {
        let image = texture(
            &device,
            1,
            1,
            FORMAT,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        put(&queue, &image, &rgba);
        texture_desc(&image)
    };
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let mut list = DrawList::new();
    let [left, right, preview] = [(1, red), (2, green), (3, blue)].map(|(id, color)| {
        let handle = renderer
            .register_external_texture_handle(TextureId(id), solid(color))
            .unwrap();
        let current = handle.resolve(&renderer).unwrap();
        list.push(external(
            current.0,
            Rect::new((id - 1) as f32 * 16., 0., 16., 16.),
            Color::WHITE,
        ));
        handle
    });
    let mut state = renderer.create_pass_state();
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let pixels = |renderer: &WgpuUiRenderer| {
        render_pixels(
            &device,
            &queue,
            renderer,
            &state,
            [projection()],
            (TARGET, None),
        )
    };
    let check = |renderer: &WgpuUiRenderer, expected| {
        let frame = pixels(renderer);
        assert_eq!([8, 24, 40].map(|x| at(&frame, x, 8)), expected);
    };
    check(&renderer, [red, green, blue]);
    super::gpu_harness::capture_artifact("viewport-handles.png", [SIDE; 2], &pixels(&renderer));
    left.update(&mut renderer, solid(blue)).unwrap();
    assert!(preview.unregister(&mut renderer));
    assert!(!preview.unregister(&mut renderer));
    assert!(right.mark_updated(&renderer));
    check(&renderer, [blue, green, blue]);
    let replacement = renderer
        .register_external_texture_handle(TextureId(1), solid(green))
        .unwrap();
    assert!(left.update(&mut renderer, solid(red)).is_err());
    assert!(!left.unregister(&mut renderer));
    assert!(!left.mark_updated(&renderer));
    check(&renderer, [blue, green, blue]);
    assert_eq!(replacement.resolve(&renderer).unwrap(), TextureId(1));
    assert_eq!(right.resolve(&renderer).unwrap(), TextureId(2));
    assert_eq!(renderer.external_texture_count(), 2);
    {
        let mut transaction = renderer.texture_transaction();
        transaction.stage(TextureId(2), Some(solid(red))).unwrap();
    }
    assert_eq!(right.resolve(&renderer).unwrap(), TextureId(2));
    let mut transaction = renderer.texture_transaction();
    transaction.stage(TextureId(2), Some(solid(red))).unwrap();
    transaction.commit().unwrap();
    assert!(!right.unregister(&mut renderer));
    renderer
        .register_external_texture(TextureId(1), solid(red))
        .unwrap();
    assert!(!replacement.unregister(&mut renderer));
}

#[test]
fn device_rebuild_rejects_stale_viewport_and_queued_descriptors_before_binding() {
    let [(adapter, device, _), (next_adapter, next_device, _)] = isolated_gpu_pair();
    let mut first = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let id = TextureId(27);
    let image = |device| texture(device, 1, 1, FORMAT, wgpu::TextureUsages::TEXTURE_BINDING);
    let old_image = image(&device);
    let queued = texture_desc(&old_image).for_renderer(&first);
    let stale = first
        .register_external_texture_handle(id, queued.clone())
        .unwrap();
    drop(first);
    let mut next = WgpuUiRenderer::new(&next_device, &next_adapter).unwrap();
    let current_image = image(&next_device);
    let current = next
        .register_external_texture_handle(id, texture_desc(&current_image))
        .unwrap();
    assert!(
        matches!(stale.resolve(&next), Err(RenderError::StaleExternalTexture(found)) if found == id)
    );
    assert!(
        stale
            .update(&mut next, texture_desc(&current_image))
            .is_err()
    );
    assert!(!stale.unregister(&mut next));
    assert!(!stale.mark_updated(&next));
    assert!(matches!(
        next.register_external_texture(id, queued.clone()),
        Err(RenderError::StaleExternalTexture(_))
    ));
    assert!(matches!(
        next.update_external_texture(id, queued.clone()),
        Err(RenderError::StaleExternalTexture(_))
    ));
    assert!(next.texture_transaction().stage(id, Some(queued)).is_err());
    assert!(matches!(
        current.update(&mut next, texture_desc(&old_image)),
        Err(RenderError::ExternalTextureBinding { .. })
    ));
    assert_eq!(current.resolve(&next).unwrap(), id);
    assert!(current.unregister(&mut next));
    assert_eq!(next.external_texture_count(), 0);
}

#[test]
fn texture_transaction_reuses_instances_and_isolates_producer_views() {
    use wgpu::TextureUsages as Usage;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut committed = renderer.create_pass_state();
    let mut candidate = renderer.create_pass_state();
    let id = TextureId(1);
    let mut list = DrawList::new();
    list.push(external(
        id.0,
        Rect::new(0.0, 0.0, 16.0, 16.0),
        Color::WHITE,
    ));
    list.push(sprite(id.0, Rect::new(24.0, 0.0, 16.0, 16.0), Color::WHITE));

    let initial = texture(
        &device,
        1,
        1,
        FORMAT,
        Usage::COPY_DST | Usage::TEXTURE_BINDING,
    );
    let mut previous = [255, 0, 0, 255];
    put(&queue, &initial, &previous);
    renderer
        .register_external_texture(id, texture_desc(&initial))
        .unwrap();
    for state in [&mut committed, &mut candidate] {
        let stats = renderer
            .prepare(state, &queue, &list, TARGET, SURFACE)
            .unwrap();
        assert!(stats.instance_upload_bytes > 0);
    }

    let record =
        |encoder: &mut wgpu::CommandEncoder, renderer: &WgpuUiRenderer, state: &UiPassState| {
            record_pixels(&device, encoder, TARGET, None, |pass| {
                renderer
                    .render_screen(state, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
                    .unwrap();
            })
        };
    for (clear, expected) in [
        (wgpu::Color::GREEN, [0, 255, 0, 255]),
        (wgpu::Color::BLUE, [0, 0, 255, 255]),
    ] {
        let producer = texture(
            &device,
            1,
            1,
            FORMAT,
            Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING,
        );
        let view = producer.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        let mut transaction = renderer.texture_transaction();
        transaction
            .stage(id, Some(texture_desc(&producer)))
            .unwrap();
        assert_no_upload(
            transaction
                .prepare(&mut candidate, &queue, &list, TARGET, SURFACE)
                .unwrap(),
        );
        let old_pixels = record(&mut encoder, &transaction, &committed);
        let new_pixels = record(&mut encoder, &transaction, &candidate);
        let submission =
            fret_wgpu::SubmissionReceipt::from_submit(queue.submit([encoder.finish()]));
        transaction.submitted(&submission).unwrap();

        let old_pixels = read_pixels(&device, submission.clone(), &old_pixels);
        let new_pixels = read_pixels(&device, submission, &new_pixels);
        for x in [8, 32] {
            assert_eq!(at(&old_pixels, x, 8), previous);
            assert_eq!(at(&new_pixels, x, 8), expected);
        }
        assert_no_upload(
            renderer
                .prepare(&mut candidate, &queue, &list, TARGET, SURFACE)
                .unwrap(),
        );
        let published = render_pixels(
            &device,
            &queue,
            &renderer,
            &committed,
            [projection()],
            (TARGET, None),
        );
        for x in [8, 32] {
            assert_eq!(at(&published, x, 8), expected);
        }
        previous = expected;
    }

    let staged = texture(&device, 1, 1, FORMAT, Usage::TEXTURE_BINDING);
    {
        let mut transaction = renderer.texture_transaction();
        transaction.stage(id, Some(texture_desc(&staged))).unwrap();
        assert_no_upload(
            transaction
                .prepare(&mut candidate, &queue, &list, TARGET, SURFACE)
                .unwrap(),
        );
        transaction.stage(id, None).unwrap();
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    let _ = record_pixels(&device, &mut encoder, TARGET, None, |pass| {
        assert!(matches!(
            renderer.render_screen(
                &candidate,
                &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2])
            ),
            Err(RenderError::InvalidatedTextureCandidate)
        ));
    });
    let old_pixels = record(&mut encoder, &renderer, &committed);
    assert_no_upload(
        renderer
            .prepare(&mut candidate, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    let restored = record(&mut encoder, &renderer, &candidate);
    let submission = queue.submit([encoder.finish()]);
    let old_pixels = read_pixels(&device, submission.clone(), &old_pixels);
    let restored = read_pixels(&device, submission, &restored);
    for x in [8, 32] {
        assert_eq!(at(&old_pixels, x, 8), previous);
        assert_eq!(at(&restored, x, 8), previous);
    }
}

#[test]
fn texture_transaction_rolls_back_all_candidates_after_a_staging_error() {
    use wgpu::TextureUsages as Usage;

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut staged = renderer.create_pass_state();
    let mut list = DrawList::new();
    for (id, x, color) in [(1, 0.0, [255, 0, 0, 255]), (2, 24.0, [0, 0, 255, 255])] {
        let image = texture(
            &device,
            1,
            1,
            FORMAT,
            Usage::TEXTURE_BINDING | Usage::COPY_DST,
        );
        put(&queue, &image, &color);
        renderer
            .register_external_texture(TextureId(id), texture_desc(&image))
            .unwrap();
        list.push(external(id, Rect::new(x, 0.0, 16.0, 16.0), Color::WHITE));
    }
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();

    let candidate = texture(&device, 1, 1, FORMAT, Usage::TEXTURE_BINDING);
    let invalid = ExternalTextureDesc::from_texture_view(
        &candidate,
        &wgpu::TextureViewDescriptor {
            base_mip_level: 1,
            mip_level_count: Some(1),
            ..Default::default()
        },
        ColorTransfer::Linear,
        AlphaMode::Straight,
        fret_wgpu::TextureSamplerDesc::LINEAR,
    );
    let owner = Arc::new(());
    let lease = Arc::downgrade(&owner);
    let unrelated_submission = queue.submit([]);
    let mut transaction = renderer.texture_transaction();
    transaction
        .stage(
            TextureId(1),
            Some(texture_desc(&candidate).with_owner(owner)),
        )
        .unwrap();
    transaction
        .prepare(&mut staged, &queue, &list, TARGET, SURFACE)
        .unwrap();
    transaction.stage(TextureId(2), None).unwrap();
    transaction
        .stage(TextureId(3), Some(texture_desc(&candidate)))
        .unwrap();
    assert!(matches!(
        transaction.stage(TextureId(1), Some(invalid)),
        Err(RenderError::ExternalTextureBinding {
            id: TextureId(1),
            ..
        })
    ));
    assert!(lease.upgrade().is_none());
    assert_eq!(transaction.external_texture_count(), 2);
    let mut encoder = device.create_command_encoder(&Default::default());
    assert!(matches!(
        transaction.prepare_layers(
            &mut staged,
            &mut encoder,
            [SIDE; 2],
            fret_wgpu::BackdropSource::Clear(wgpu::Color::BLACK),
        ),
        Err(RenderError::InvalidatedTextureCandidate)
    ));
    assert!(matches!(
        transaction.stage(TextureId(3), None),
        Err(RenderError::TextureTransactionAborted)
    ));
    assert!(matches!(
        transaction.submitted(&fret_wgpu::SubmissionReceipt::from_submit(
            unrelated_submission
        )),
        Err(RenderError::TextureTransactionAborted)
    ));
    assert_no_upload(
        renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap(),
    );
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection()],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 8, 8), [255, 0, 0, 255]);
    assert_eq!(at(&pixels, 32, 8), [0, 0, 255, 255]);
}
