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
        geometry.push_layer(1.0, BlendMode::SrcOver, hint, root, 0, None);
        geometry.emit_pending_layer_composites();
        geometry.layers.include(Bounds::from_rect(hint));
        geometry.push_layer(
            if is_empty { 0.0 } else { 1.0 },
            BlendMode::DstIn,
            mask_hint,
            root,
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
        geometry
            .finalize_layers(&DrawList::default(), 1.0, [100; 2], 100, None)
            .unwrap();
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
            0,
            Some(1.0),
            u32::MAX,
        )
        .unwrap();
    geometry.push_layer(
        0.0,
        BlendMode::DstIn,
        Rect::new(10.0, 10.0, 30.0, 15.0),
        clip,
        0,
        None,
    );
    geometry.pop_layer().unwrap();
    geometry
        .finalize_layers(&DrawList::default(), 1.0, [100; 2], 100, None)
        .unwrap();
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
        root,
        1,
        None,
    );
    geometry.pop_layer().unwrap();
    geometry
        .finalize_layers(&DrawList::default(), 1.0, [128; 2], 128, None)
        .unwrap();
    assert_eq!(geometry.layers.active_count, 0);
    assert_eq!(geometry.layers.draws[0].pixels, None);
}

#[test]
fn w2a_nested_mask_does_not_create_a_destination_in_an_empty_layer() {
    let mut geometry = Geometry::default();
    geometry.transforms.push(IDENTITY);
    let bounds = Rect::new(10.0, 10.0, 20.0, 20.0);
    let clip = ClipState::new(Bounds::from_rect(bounds));
    geometry.push_layer(1.0, BlendMode::SrcOver, bounds, clip, 0, None);
    geometry.push_layer(1.0, BlendMode::DstIn, bounds, clip, 0, None);
    geometry.emit_pending_layer_composites();
    geometry.layers.include_backdrop(clip.rect);
    geometry.pop_layer().unwrap();
    geometry.pop_layer().unwrap();
    geometry
        .finalize_layers(&DrawList::default(), 1.0, [100; 2], 100, None)
        .unwrap();
    assert_eq!(geometry.layers.active_count, 0);
    assert!(
        geometry
            .layers
            .draws
            .iter()
            .all(|draw| draw.pixels.is_none())
    );
}
