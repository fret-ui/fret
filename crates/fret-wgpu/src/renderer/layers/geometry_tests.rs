use super::*;
use fret_render::ClipBox;

#[test]
fn w2a_isolated_mask_covers_parent_overflow_without_expanding_it() {
    let root = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 100.0, 100.0)));
    let hint = Rect::new(10.0, 10.0, 10.0, 10.0);
    let mask_hint = Rect::new(12.0, 12.0, 2.0, 2.0);
    let parent_pixels = PixelRegion {
        origin: [10, 10],
        size: [24, 24],
    };
    for is_empty in [false, true] {
        let mut geometry = Geometry::default();
        geometry.transforms.push(IDENTITY);
        geometry.push_layer(1.0, BlendMode::SrcOver, hint, (root, root), 0, None);
        geometry.emit_pending_layer_composites();
        geometry.layers.include(Bounds::from_rect(hint));
        geometry.push_layer(
            if is_empty { 0.0 } else { 1.0 },
            BlendMode::DstIn,
            mask_hint,
            (root, root),
            0,
            None,
        );
        if !is_empty {
            geometry.emit_pending_layer_composites();
            geometry.layers.include(root.rect);
        }
        geometry.pop_layer().unwrap();
        geometry
            .layers
            .include(Bounds::from_rect(Rect::new(30.0, 30.0, 4.0, 4.0)));
        geometry.pop_layer().unwrap();
        geometry.finalize_layers(1.0, [100; 2], 100).unwrap();
        let mask = &geometry.layers.draws[1];
        assert_eq!(geometry.layers.draws[0].pixels, Some(parent_pixels));
        assert_eq!(mask.pixels, Some(parent_pixels));
        assert_eq!(mask.end_instance, mask.instance + 1);
    }
}

#[test]
fn w2a_empty_root_mask_uses_its_declared_crop_and_keeps_the_ancestor_clip() {
    let mut geometry = Geometry::default();
    geometry.transforms.push(IDENTITY);
    let root = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 100.0, 100.0)));
    let clip = geometry
        .clip_shape(
            root,
            ClipBox::rect(Rect::new(20.0, 5.0, 40.0, 20.0)).resolve(None),
            IDENTITY,
            Some(0),
            Some(1.0),
            u32::MAX,
        )
        .unwrap();
    geometry.push_layer(
        0.0,
        BlendMode::DstIn,
        Rect::new(10.0, 10.0, 30.0, 15.0),
        (clip, root),
        0,
        None,
    );
    geometry.pop_layer().unwrap();
    geometry.finalize_layers(1.0, [100; 2], 100).unwrap();
    assert_eq!(
        geometry.layers.draws[0].pixels,
        Some(PixelRegion {
            origin: [20, 10],
            size: [20, 15],
        })
    );
    assert_eq!(geometry.gpu_clips.len(), 1);
}

#[test]
fn w2a_root_mask_fully_behind_the_near_plane_has_no_crop() {
    let mut geometry = Geometry::default();
    let mut perspective = IDENTITY;
    perspective[0][3] = -0.01;
    geometry.transforms.extend([IDENTITY, perspective]);
    let root = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 128.0, 128.0)));
    geometry.push_layer(
        0.0,
        BlendMode::DstIn,
        Rect::new(101.0, 5.0, 20.0, 16.0),
        (root, root),
        1,
        None,
    );
    geometry.pop_layer().unwrap();
    geometry.finalize_layers(1.0, [128; 2], 128).unwrap();
    assert_eq!(geometry.layers.active_count, 0);
    assert_eq!(geometry.layers.draws[0].pixels, None);
}

#[test]
fn w2a_nested_mask_does_not_create_a_destination_in_an_empty_layer() {
    let mut geometry = Geometry::default();
    geometry.transforms.push(IDENTITY);
    let bounds = Rect::new(10.0, 10.0, 20.0, 20.0);
    let clip = ClipState::new(Bounds::from_rect(bounds));
    geometry.push_layer(1.0, BlendMode::SrcOver, bounds, (clip, clip), 0, None);
    geometry.push_layer(1.0, BlendMode::DstIn, bounds, (clip, clip), 0, None);
    geometry.emit_pending_layer_composites();
    geometry.layers.include_backdrop(clip.rect);
    geometry.pop_layer().unwrap();
    geometry.pop_layer().unwrap();
    geometry.finalize_layers(1.0, [100; 2], 100).unwrap();
    assert_eq!(geometry.layers.active_count, 0);
    assert!(
        geometry
            .layers
            .draws
            .iter()
            .all(|draw| draw.pixels.is_none())
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn large_coordinate_world_target_matches_surface_world_clip_matrix() {
    use fret_render::UiSurface;

    let (adapter, device, queue) = super::super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    renderer
        .pipelines
        .insert(target, super::super::PipelineSet::default());
    let mut state = renderer.create_pass_state();
    let offset = 33_554_432.0_f32;
    let mut model = IDENTITY;
    model[3][0] = offset;
    let mut camera = IDENTITY;
    camera[3][0] = -offset;
    let surface = UiSurface::WorldSpace3D {
        width: 2.0,
        height: 2.0,
        pixels_per_unit: 1.0,
        raster_scale: 1.0,
        model_matrix: model,
    };
    let mut list = fret_render::DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 2.0, 2.0),
        UiColor::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    renderer
        .prepare(&mut state, &queue, &list, target, surface)
        .unwrap();
    let frame = state.prepared.as_ref().expect("prepared world frame");
    let expected = surface
        .world_clip_matrix(camera)
        .expect("world clip matrix");
    let record_target = RecordTarget::root(&state, frame, [64, 64], camera);
    assert_eq!(record_target.view_proj, expected);
    assert_eq!(record_target.view_proj[3][0], -1.0);
    assert_eq!(record_target.view_proj[3][1], 1.0);
}

#[test]
fn large_attachment_buckets_bound_phone_and_handheld_overhead() {
    for [w, h] in [[2622, 1206], [1920, 1080]] {
        let size = super::bucket_extent([w, h], None, 8192);
        assert!(size.width >= w && size.height >= h);
        assert!(size.width * size.height * 4 <= w * h * 5);
        assert_eq!(super::bucket_extent([w - 1, h - 1], Some(size), 8192), size);
    }
}
