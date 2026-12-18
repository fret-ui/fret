use std::sync::Arc;

use fret_core::behaviors::{
    FloatingSpec, Layer, LayerKind, OpenPresentation, Placement, PlacementStatus, PlacementTarget,
    PresentationSource, PresentationUpdate,
};
use fret_core::layout::AnchorPlacement;
use fret_core::{ScopeKind, TreeError, UiTree};
use fret_render::Rect;

use super::fixtures::{
    child, floating, floating_layer, full_pass, host, managed, move_node, overlay, pass,
    positioned_layer, snapshot, surface,
};

#[test]
fn mount_clipped_popover_follows_its_persistent_layer_in_the_same_pass() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [20.0, 20.0, 20.0, 10.0]);
    let persistent = child(&mut tree, root, [0.0, 0.0, 100.0, 80.0]);
    let mount = child(&mut tree, persistent, [10.0, 8.0, 60.0, 40.0]);
    let popup = child(&mut tree, mount, [0.0, 0.0, 20.0, 12.0]);
    let lifetime = Arc::new(());
    tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 2, 0)
        .unwrap();
    tree.open_presentation(floating_layer(
        root,
        Layer::new(persistent, LayerKind::Persistent),
        floating(anchor),
    ))
    .unwrap();
    tree.layout(full_pass());
    tree.open_presentation(floating_layer(
        root,
        Layer::new(popup, LayerKind::Popover),
        FloatingSpec::new(PlacementTarget::ViewportCenter, AnchorPlacement::Bottom),
    ))
    .unwrap();
    tree.layout(full_pass());
    let paint: Vec<_> = tree
        .layers()
        .paint_order()
        .map(|layer| layer.root)
        .collect();
    assert_eq!(paint, [popup, persistent]);
    assert_eq!(tree.layer_logical_opener(popup), None);
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(50.0, 52.0, 20.0, 12.0))
    );

    move_node(&mut tree, anchor, [80.0, 30.0]);
    tree.layout(full_pass());
    assert_eq!(
        tree.visual_bounds(mount),
        Some(Rect::new(110.0, 68.0, 60.0, 40.0))
    );
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(130.0, 82.0, 20.0, 12.0))
    );
}

#[test]
fn opening_rejects_a_cycle_through_a_mount_clip() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let persistent = child(&mut tree, root, [10.0, 10.0, 100.0, 80.0]);
    let mount = child(&mut tree, persistent, [10.0, 8.0, 60.0, 40.0]);
    let popup = child(&mut tree, mount, [0.0, 0.0, 20.0, 12.0]);
    let bridge = child(&mut tree, root, [0.0, 0.0, 12.0, 8.0]);
    let lifetime = Arc::new(());
    tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 2, 0)
        .unwrap();
    tree.layout(full_pass());
    tree.open_presentation(floating_layer(
        root,
        Layer::new(popup, LayerKind::Popover),
        FloatingSpec::new(PlacementTarget::ViewportCenter, AnchorPlacement::Bottom),
    ))
    .unwrap();
    tree.open_presentation(floating_layer(
        root,
        Layer::new(bridge, LayerKind::Persistent),
        floating(popup),
    ))
    .unwrap();
    tree.layout(full_pass());
    assert!(tree.layer_placement(popup).is_some());
    assert!(tree.layer_placement(bridge).is_some());

    let before = snapshot(&tree);
    assert_eq!(
        tree.open_presentation(floating_layer(
            root,
            Layer::new(persistent, LayerKind::Persistent),
            floating(bridge),
        )),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
}

#[test]
fn a_late_mount_repositions_an_open_viewport_centered_layer() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let mount = child(&mut tree, root, [0.0, 0.0, 60.0, 40.0]);
    let popup = child(&mut tree, mount, [0.0, 0.0, 20.0, 12.0]);
    let opening = tree
        .open_presentation(floating_layer(
            root,
            Layer::new(popup, LayerKind::Popover),
            FloatingSpec::new(PlacementTarget::ViewportCenter, AnchorPlacement::Bottom),
        ))
        .unwrap();
    tree.layout(pass(root));
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(110.0, 84.0, 20.0, 12.0))
    );

    let lifetime = Arc::new(());
    tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 1, 0)
        .unwrap();
    tree.layout(pass(root));
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(
        tree.layer_placement(popup).unwrap().bounds,
        Rect::new(20.0, 14.0, 20.0, 12.0)
    );
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(20.0, 14.0, 20.0, 12.0))
    );
}

#[test]
fn moving_only_an_anchor_or_opener_to_a_sibling_mount_releases_the_overlay_slot() {
    for move_anchor in [true, false] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let left = child(&mut tree, root, [0.0, 0.0, 100.0, 120.0]);
        let right = child(&mut tree, root, [110.0, 0.0, 100.0, 120.0]);
        let opener = child(&mut tree, left, [10.0, 10.0, 20.0, 10.0]);
        let anchor = child(&mut tree, left, [40.0, 10.0, 20.0, 10.0]);
        let popup = child(&mut tree, left, [0.0, 0.0, 17.0, 12.0]);
        let lifetime = Arc::new(());
        for mount in [left, right] {
            tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 1, 0)
                .unwrap();
        }
        let mut request = floating_layer(
            root,
            Layer::new(popup, LayerKind::Popover),
            floating(anchor),
        );
        request.source = PresentationSource::Anchor(opener);
        let opening = tree.open_presentation(request).unwrap();
        tree.layout(pass(root));
        assert_eq!(tree.opening_id(popup), Some(opening));
        assert_eq!(tree.layer_logical_opener(popup), tree.occupant_id(opener));
        assert_eq!(
            tree.layer_placement(popup).unwrap().target,
            PlacementTarget::Anchor(anchor)
        );
        assert_eq!(
            tree.check_mount_interaction_limits(left, 0, 0),
            Err(TreeError::MountOverlayLimit(0))
        );

        let moved = if move_anchor { anchor } else { opener };
        tree.append_child(right, moved).unwrap();
        assert_eq!(tree.parent(moved), Some(right));
        assert_eq!(tree.parent(popup), Some(left));
        assert_eq!(tree.opening_id(popup), None, "moved {moved:?}");
        assert!(!tree.layers().contains(popup));
        assert_eq!(tree.check_mount_interaction_limits(left, 0, 0), Ok(()));
    }
}

#[test]
fn reparenting_an_anchor_between_tooltips_inheriting_different_mounts_retires_the_popup() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let left = child(&mut tree, root, [0.0, 0.0, 100.0, 120.0]);
    let right = child(&mut tree, root, [110.0, 0.0, 100.0, 120.0]);
    let left_host = child(&mut tree, left, [5.0, 5.0, 20.0, 10.0]);
    let right_host = child(&mut tree, right, [5.0, 5.0, 20.0, 10.0]);
    let opener = child(&mut tree, left, [10.0, 20.0, 20.0, 10.0]);
    let popup = child(&mut tree, left, [0.0, 0.0, 17.0, 12.0]);
    // Both tooltips sit outside lexical mounts and inherit mount A / B via their anchors.
    let tip_a = child(&mut tree, root, [0.0, 0.0, 40.0, 20.0]);
    let tip_b = child(&mut tree, root, [0.0, 0.0, 40.0, 20.0]);
    let anchor = child(&mut tree, tip_a, [4.0, 4.0, 12.0, 8.0]);
    let lifetime = Arc::new(());
    for mount in [left, right] {
        tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 2, 0)
            .unwrap();
    }
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(tip_a, LayerKind::Tooltip).with(|layer| layer.anchor = Some(left_host)),
    ))
    .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(tip_b, LayerKind::Tooltip).with(|layer| layer.anchor = Some(right_host)),
    ))
    .unwrap();
    let mut request = floating_layer(
        root,
        Layer::new(popup, LayerKind::Popover),
        floating(anchor),
    );
    request.source = PresentationSource::Anchor(opener);
    let opening = tree.open_presentation(request).unwrap();
    tree.layout(pass(root));
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(
        tree.check_mount_interaction_limits(left, 1, 0),
        Err(TreeError::MountOverlayLimit(1))
    );

    tree.append_child(tip_b, anchor).unwrap();
    assert_eq!(tree.parent(anchor), Some(tip_b));
    assert_eq!(tree.opening_id(popup), None);
    assert!(!tree.layers().contains(popup));
    assert_eq!(tree.check_mount_interaction_limits(left, 1, 0), Ok(()));
}

#[test]
fn reparenting_a_nested_tooltip_into_its_parent_tooltips_effective_mount_closes_it() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let mount_a = child(&mut tree, root, [0.0, 0.0, 100.0, 120.0]);
    let mount_b = child(&mut tree, root, [110.0, 0.0, 100.0, 120.0]);
    let anchor_a = child(&mut tree, mount_a, [10.0, 10.0, 20.0, 10.0]);
    let anchor_b = child(&mut tree, mount_b, [10.0, 10.0, 20.0, 10.0]);
    let outer = child(&mut tree, root, [0.0, 0.0, 40.0, 20.0]);
    let inner = child(&mut tree, outer, [0.0, 0.0, 20.0, 12.0]);
    let lifetime = Arc::new(());
    for mount in [mount_a, mount_b] {
        tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 1, 0)
            .unwrap();
    }
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(inner, LayerKind::Tooltip).with(|layer| layer.anchor = Some(anchor_b)),
    ))
    .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(outer, LayerKind::Tooltip).with(|layer| layer.anchor = Some(anchor_a)),
    ))
    .unwrap();
    assert_eq!(
        tree.check_mount_interaction_limits(mount_b, 0, 0),
        Err(TreeError::MountOverlayLimit(0))
    );

    tree.append_child(mount_a, inner).unwrap();
    assert_eq!(tree.opening_id(inner), None);
    assert!(!tree.layers().contains(inner));
    assert_eq!(tree.check_mount_interaction_limits(mount_b, 0, 0), Ok(()));
    assert!(tree.opening_id(outer).is_some());
}

#[test]
fn installing_a_mount_that_closes_a_placement_cycle_is_atomic() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let persistent = child(&mut tree, root, [10.0, 10.0, 100.0, 80.0]);
    let mount = child(&mut tree, persistent, [10.0, 8.0, 60.0, 40.0]);
    let popup = child(&mut tree, mount, [0.0, 0.0, 20.0, 12.0]);
    let bridge = child(&mut tree, root, [0.0, 0.0, 12.0, 8.0]);
    for (node, kind, spec) in [
        (
            popup,
            LayerKind::Popover,
            FloatingSpec::new(PlacementTarget::ViewportCenter, AnchorPlacement::Bottom),
        ),
        (bridge, LayerKind::Persistent, floating(popup)),
        (persistent, LayerKind::Persistent, floating(bridge)),
    ] {
        tree.open_presentation(floating_layer(root, Layer::new(node, kind), spec))
            .unwrap();
    }
    tree.layout(pass(root));
    assert!(
        [popup, bridge, persistent]
            .into_iter()
            .all(|node| tree.layer_placement(node).is_some())
    );
    let before = snapshot(&tree);
    let lifetime = Arc::new(());
    assert_eq!(
        tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 2, 0),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(tree.scope_tree().scope_for(mount, ScopeKind::Mount), None);
    assert!(tree.reserve_mount_timer(mount).unwrap().is_none());
    assert_eq!(snapshot(&tree), before);
}

#[test]
fn placement_cycles_isolate_their_dependents_without_blocking_another_surface() {
    let mut tree = UiTree::new();
    let first = surface(&mut tree);
    let second = surface(&mut tree);
    let anchor = child(&mut tree, first, [10.0, 10.0, 20.0, 10.0]);
    let left = child(&mut tree, first, [0.0, 0.0, 40.0, 30.0]);
    let left_child = child(&mut tree, left, [4.0, 5.0, 12.0, 8.0]);
    let right = child(&mut tree, first, [0.0, 0.0, 40.0, 30.0]);
    let dependent = child(&mut tree, first, [0.0, 0.0, 12.0, 8.0]);
    let independent = child(&mut tree, second, [0.0, 0.0, 20.0, 10.0]);
    for (popup, reference) in [(left, anchor), (right, left_child)] {
        tree.open_presentation(floating_layer(
            first,
            Layer::new(popup, LayerKind::Persistent),
            floating(reference),
        ))
        .unwrap();
    }
    tree.layout(full_pass());
    for popup in [left, right] {
        assert!(tree.layer_placement(popup).is_some());
    }
    tree.append_child(right, anchor).unwrap();
    tree.layout(full_pass());
    for popup in [left, right] {
        assert_eq!(
            tree.placement_status(popup),
            Some(PlacementStatus::Unprojectable)
        );
    }

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        second,
        positioned_layer(
            independent,
            LayerKind::Persistent,
            PlacementTarget::ViewportCenter,
        ),
    ))
    .unwrap();
    tree.layout(full_pass());
    assert_eq!(
        tree.visual_bounds(independent),
        Some(Rect::new(110.0, 85.0, 20.0, 10.0))
    );
    for popup in [left, right] {
        assert_eq!(
            tree.placement_status(popup),
            Some(PlacementStatus::Unprojectable)
        );
    }
    assert_eq!(
        tree.open_presentation(floating_layer(
            first,
            Layer::new(dependent, LayerKind::Persistent),
            floating(left_child),
        )),
        Err(TreeError::InvalidLayer)
    );
    assert!(tree.opening_id(dependent).is_none());
}

#[test]
fn portal_host_and_anchor_edges_settle_in_one_frame_across_paint_ranks() {
    for nested_host in [false, true] {
        let mut tree = UiTree::new();
        let surface = surface(&mut tree);
        let trigger = child(&mut tree, surface, [25.0, 30.0, 20.0, 10.0]);
        let upstream = child(&mut tree, surface, [0.0, 0.0, 70.0, 60.0]);
        let reference = child(&mut tree, upstream, [5.0, 3.0, 15.0, 8.0]);
        let downstream = child(&mut tree, surface, [0.0, 0.0, 25.0, 10.0]);
        let native = child(&mut tree, surface, [0.0, 0.0, 12.0, 6.0]);
        let plane = host(&tree, surface, surface);
        let mut opener = overlay(&tree, plane, Layer::new(upstream, LayerKind::Persistent));
        opener.floating = Some(floating(trigger));
        let upstream_id = tree.open_presentation(opener).unwrap();
        let host = if nested_host {
            host(&tree, surface, reference)
        } else {
            plane
        };
        let mut request = overlay(&tree, host, Layer::new(downstream, LayerKind::Popover));
        request.floating = (!nested_host).then_some(floating(reference));
        tree.open_presentation(request).unwrap();
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(native, LayerKind::Popover).with(|layer| {
                layer.placement_target = Some(PlacementTarget::Anchor(downstream));
                layer.placement = Some(Placement::default());
            }),
        ))
        .unwrap();
        let paint: Vec<_> = tree
            .layers()
            .paint_order()
            .map(|layer| layer.root)
            .collect();
        assert_eq!(paint, [downstream, native, upstream]);

        tree.track_layout_solves(true);
        tree.layout(pass(surface));
        let y = if nested_host { 43.0 } else { 51.0 };
        assert_eq!(
            tree.visual_bounds(upstream),
            Some(Rect::new(25.0, 40.0, 70.0, 60.0))
        );
        assert_eq!(
            tree.visual_bounds(downstream),
            Some(Rect::new(30.0, y, 25.0, 10.0))
        );
        assert_eq!(
            tree.visual_bounds(native),
            Some(Rect::new(30.0, y + 10.0, 12.0, 6.0))
        );
        for root in [upstream, downstream, native] {
            assert_eq!(tree.layout_root_solve_count(root), 1);
        }
        let before = snapshot(&tree);
        assert_eq!(
            tree.update_presentation(
                upstream_id,
                PresentationUpdate {
                    floating: Some(Some(floating(native))),
                    ..Default::default()
                }
            ),
            Err(TreeError::InvalidLayer)
        );
        assert_eq!(snapshot(&tree), before);
    }
}

#[test]
fn frozen_lexical_parent_rejects_new_openings_before_replacement_or_quota_changes() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let mount = child(&mut tree, root, [0.0, 0.0, 180.0, 160.0]);
    let frozen = child(&mut tree, mount, [0.0, 0.0, 60.0, 60.0]);
    let candidate = child(&mut tree, frozen, [0.0, 0.0, 30.0, 20.0]);
    let old = child(&mut tree, mount, [65.0, 0.0, 30.0, 20.0]);
    let lifetime = Arc::new(());
    tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 2, 0)
        .unwrap();
    let opening = tree
        .open_presentation(OpenPresentation::surface(
            root,
            managed(old, LayerKind::Popover),
        ))
        .unwrap();
    tree.layout(pass(root));
    assert!(tree.reserve_exit_snapshots(1));
    let exit = tree.begin_exit_snapshot(frozen, 1).unwrap();
    let request = OpenPresentation::surface(root, Layer::new(candidate, LayerKind::Popover));
    let before = snapshot(&tree);
    assert_eq!(
        tree.open_presentation(request.clone()),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(
        tree.replace_presentation(opening, request),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
    assert_eq!(tree.opening_id(old), Some(opening));
    assert_eq!(tree.check_mount_interaction_limits(mount, 1, 0), Ok(()));
    assert!(tree.cancel_exit_snapshot(exit));
    assert_eq!(tree.opening_id(candidate), None);
    assert!(!tree.layers().is_layer_root(candidate));
    assert_eq!(tree.opening_id(old), Some(opening));
}
