use fret_core::UiTree;
use fret_core::behaviors::{
    CollisionPolicy, Layer, LayerKind, MeasurementPolicy, PlacementSide, PlacementSize,
    PlacementStatus, PortalClip, PortalModal, ReferenceVisibilityPolicy,
};
use fret_core::layout::Overflow;
use fret_render::Rect;

use super::fixtures::{child, fixed, floating, overlay, pass, surface};

#[test]
fn panel_collision_flips_inside_the_presentation_clip() {
    for (clip, side, y) in [
        (PortalClip::Surface, PlacementSide::Below, 99.0),
        (PortalClip::Panel, PlacementSide::Above, 57.0),
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let panel = child(&mut tree, root, [40.0, 30.0, 130.0, 80.0]);
        let anchor = child(&mut tree, root, [65.0, 85.0, 30.0, 14.0]);
        let popup = child(&mut tree, root, [0.0, 0.0, 38.0, 28.0]);
        let host = tree
            .capture_portal_host(root, panel, clip, PortalModal::Local)
            .unwrap();
        let mut request = overlay(&tree, host, Layer::new(popup, LayerKind::Persistent));
        let mut spec = floating(anchor);
        spec = spec.with_policy(spec.policy().with_collision(CollisionPolicy::FlipShift));
        spec = spec.with_reference_visibility(Some(ReferenceVisibilityPolicy::Report));
        request = request.with_floating(spec);
        tree.open_presentation(request).unwrap();
        tree.layout(pass(root));

        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(placed.side, side);
        assert_eq!(placed.bounds, Rect::new(65.0, y, 38.0, 28.0));
        assert!(!placed.visibility().reference_hidden());
        assert_eq!(tree.hit_test(root, [66.0, y + 1.0]), Some(popup));
    }
}

#[test]
fn reference_visibility_tracks_scroll_clipping_independently_of_panel_collision() {
    use ReferenceVisibilityPolicy::{Keep, Report, Retire, Suspend};

    for policy in [Keep, Report, Suspend, Retire] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let scroll = tree
            .spawn_child(
                root,
                fret_core::NodeKind::Box,
                fixed([20.0, 36.0, 80.0, 60.0]).with(|style| style.overflow_y = Overflow::Scroll),
            )
            .unwrap();
        let content = child(&mut tree, scroll, [0.0, 0.0, 80.0, 180.0]);
        let anchor = child(&mut tree, content, [8.0, 26.0, 32.0, 18.0]);
        let panel = child(&mut tree, root, [90.0, 20.0, 120.0, 130.0]);
        let popup = child(&mut tree, root, [0.0, 0.0, 46.0, 24.0]);
        let host = tree
            .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        let mut layer = Layer::new(popup, LayerKind::Persistent);
        layer.placement_size = PlacementSize::MATCH_ANCHOR_WIDTH;
        let mut request = overlay(&tree, host, layer);
        let mut spec = floating(anchor);
        spec = spec.with_policy(spec.policy().with_collision(CollisionPolicy::Shift));
        spec = spec.with_measurement(MeasurementPolicy::FitAvailable);
        spec = spec.with_reference_visibility(Some(policy));
        request = request.with_floating(spec);
        let opening = tree.open_presentation(request).unwrap();
        tree.layout(pass(root));
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(placed.bounds, Rect::new(90.0, 80.0, 32.0, 24.0));
        assert!(!placed.visibility().reference_hidden());

        assert!(tree.set_scroll_offset(scroll, [0.0, 32.0]));
        tree.layout(pass(root));
        assert_eq!(
            tree.overlay_anchor_bounds(root, anchor),
            Some(Rect::new(28.0, 36.0, 32.0, 12.0))
        );
        let partial = tree.layer_placement(popup).unwrap();
        assert_eq!(partial.bounds, Rect::new(90.0, 48.0, 32.0, 24.0));
        assert!(!partial.visibility().reference_hidden());

        assert!(tree.set_scroll_offset(scroll, [0.0, 46.0]));
        tree.layout(pass(root));
        assert!(tree.visual_bounds(anchor).unwrap().y > 0.0);
        assert_eq!(tree.overlay_anchor_bounds(root, anchor), None);
        match policy {
            Keep | Report => assert_eq!(
                tree.layer_placement(popup)
                    .unwrap()
                    .visibility()
                    .reference_hidden(),
                policy == Report
            ),
            Suspend => {
                assert_eq!(tree.opening_id(popup), Some(opening));
                assert_eq!(tree.placement_status(popup), Some(PlacementStatus::Hidden));
                assert_ne!(tree.hit_test(root, [92.0, 38.0]), Some(popup));
            }
            Retire => assert_eq!(tree.opening_id(popup), None),
        }

        assert!(tree.set_scroll_offset(scroll, [0.0, 0.0]));
        tree.layout(pass(root));
        if policy == Retire {
            assert_eq!(tree.opening_id(popup), None);
        } else {
            assert_eq!(tree.opening_id(popup), Some(opening));
            assert_eq!(tree.layer_placement(popup).unwrap().bounds, placed.bounds);
        }
    }
}

#[test]
fn side_arrow_rotates_its_measured_box_and_clears_on_close() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [30.0, 40.0, 20.0, 30.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 80.0, 60.0]);
    let arrow = child(&mut tree, popup, [0.0, 0.0, 12.0, 6.0]);
    let mut layer = Layer::new(popup, LayerKind::Popover);
    layer.arrow = Some(arrow);
    let spec = floating(anchor).with_placement(Some(fret_core::layout::AnchorPlacement::EndStart));
    let request = fret_core::behaviors::OpenPresentation::surface(root, layer).with_floating(spec);
    tree.open_presentation(request).unwrap();
    tree.layout(pass(root));
    let bounds = tree.visual_bounds(arrow).unwrap();
    for (actual, expected) in [
        (bounds.x, 47.0),
        (bounds.y, 49.0),
        (bounds.width, 6.0),
        (bounds.height, 12.0),
    ] {
        assert!((actual - expected).abs() < 0.001, "{bounds:?}");
    }
    assert_eq!(tree.state_attr(arrow, "data-side"), Some("right"));
    assert!(tree.close_layer(popup));
    assert_eq!(tree.state_attr(arrow, "data-side"), None);
    assert!(tree.local_affine(arrow).is_none());
}

#[test]
fn clearing_anchor_removes_only_the_arrow_projection() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = child(&mut tree, root, [0.0, 0.0, 200.0, 160.0]);
    let anchor = child(&mut tree, root, [30.0, 40.0, 20.0, 30.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 80.0, 60.0]);
    let arrow = child(&mut tree, popup, [0.0, 0.0, 12.0, 6.0]);
    super::fixtures::move_node(&mut tree, arrow, [2.0, 3.0]);
    let authored = tree.local_affine(arrow).unwrap();
    let mut layer = Layer::new(popup, LayerKind::Persistent);
    layer.arrow = Some(arrow);
    let request = overlay(&tree, super::fixtures::host(&tree, root, panel), layer)
        .with_floating(floating(anchor));
    let opening = tree.open_presentation(request).unwrap();
    tree.layout(pass(root));
    assert!(tree.state_attr(arrow, "data-side").is_some());
    assert_ne!(tree.local_affine(arrow), Some(authored));
    tree.set_anchor_placement(popup, None).unwrap();
    tree.layout(pass(root));
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(tree.layer_placement(popup).unwrap().arrow, None);
    assert_eq!(tree.state_attr(arrow, "data-side"), None);
    assert_eq!(tree.local_affine(arrow), Some(authored));
}

#[test]
fn nested_arrow_tracks_wrapper_transform_and_scroll_without_moving_the_popup() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [30.0, 40.0, 20.0, 30.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 80.0, 60.0]);
    let wrapper = tree
        .spawn_child(
            popup,
            fret_core::NodeKind::Box,
            fixed([3.0, 4.0, 60.0, 30.0]).with(|s| s.overflow_y = Overflow::Scroll),
        )
        .unwrap();
    let inner = child(&mut tree, wrapper, [2.0, 3.0, 50.0, 120.0]);
    let arrow = child(&mut tree, inner, [1.0, 1.0, 12.0, 6.0]);
    let mut layer = Layer::new(popup, LayerKind::Popover);
    layer.arrow = Some(arrow);
    tree.open_presentation(super::fixtures::floating_layer(
        root,
        layer,
        floating(anchor),
    ))
    .unwrap();
    for step in 0..3 {
        match step {
            0 => super::fixtures::move_node(&mut tree, wrapper, [5.0, -6.0]),
            1 => super::fixtures::move_node(&mut tree, wrapper, [-8.0, -9.0]),
            _ => assert!(tree.set_scroll_offset(wrapper, [0.0, 20.0])),
        }
        tree.layout(pass(root));
        let bounds = tree.visual_bounds(arrow).unwrap();
        assert_eq!(
            [
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5
            ],
            [40.0, 70.0]
        );
    }
}
