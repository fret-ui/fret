use std::panic::{AssertUnwindSafe, catch_unwind};

use allocation_counter::measure;
use fret_core::behaviors::{
    FloatingSpec, Layer, LayerKind, MeasurementPolicy, OpenPresentation, OpeningId,
    PlacementPipeline, PlacementSize, PlacementStatus, PlacementStep, PlacementTarget,
    PresentationUpdate,
};
use fret_core::layout::{
    AnchorPlacement, AxisSizing, ContainerTopology, Display, Length, Overflow, Position, Size,
};
use fret_core::text::TextLayoutCache;
use fret_core::{NodeId, NodeKind, NodeStyle, UiTree};
use fret_render::Rect;

use super::fixtures::{
    anchor_spec, anchored_popup, child, fixed, floating, floating_layer, full_pass, host,
    move_node, overlay, pass, positioned_layer, surface,
};

fn match_width(target: PlacementTarget) -> FloatingSpec {
    let mut spec = FloatingSpec::new(target, AnchorPlacement::BottomStart);
    spec.policy.pipeline = PlacementPipeline::try_from_steps(&[PlacementStep::Size(
        PlacementSize::MATCH_ANCHOR_WIDTH,
    )])
    .unwrap();
    spec
}

fn matched_popup(tree: &mut UiTree, surface: NodeId) -> (NodeId, OpeningId) {
    let popup = child(tree, surface, [0.0, 0.0, 17.0, 12.0]);
    let opening = tree
        .open_presentation(floating_layer(
            surface,
            Layer::new(popup, LayerKind::Persistent),
            match_width(PlacementTarget::Rect(Rect::new(20.0, 20.0, 30.0, 10.0))),
        ))
        .unwrap();
    (popup, opening)
}

fn set_matched_reference(tree: &mut UiTree, opening: OpeningId, rect: Rect) {
    tree.update_presentation(
        opening,
        PresentationUpdate {
            floating: Some(Some(match_width(PlacementTarget::Rect(rect)))),
            ..Default::default()
        },
    )
    .unwrap();
}

#[test]
fn warmed_overlay_remeasures_on_a_fresh_thread() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let (popup, opening) = matched_popup(&mut tree, root);
    tree.layout(full_pass());
    assert_eq!(tree.local_bounds(popup).unwrap().width, 30.0);

    std::thread::spawn(move || {
        set_matched_reference(&mut tree, opening, Rect::new(20.0, 20.0, 60.0, 10.0));
        tree.layout(full_pass());
        assert_eq!(tree.local_bounds(popup).unwrap().width, 60.0);
    })
    .join()
    .unwrap();
}

#[test]
fn unscoped_layout_requests_remeasurement_but_translation_reuses_measurement() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let (popup, opening) = matched_popup(&mut tree, root);
    tree.layout(full_pass());
    assert!(!tree.needs_layout(&full_pass()));
    assert!(tree.has_settled_surface_layout(root));
    assert_eq!(tree.local_bounds(popup).unwrap().width, 30.0);

    tree.track_layout_solves(true);
    set_matched_reference(&mut tree, opening, Rect::new(20.0, 20.0, 60.0, 10.0));
    assert!(tree.needs_layout(&full_pass()));
    assert!(!tree.has_settled_surface_layout(root));
    tree.reconcile_pointer_hover(root);
    assert!(tree.needs_layout(&full_pass()));
    assert!(!tree.has_settled_surface_layout(root));
    assert_eq!(tree.layout_solve_count(), 0);
    tree.layout(full_pass());
    assert!(tree.layout_root_solve_count(popup) > 0);
    assert_eq!(tree.local_bounds(popup).unwrap().width, 60.0);
    assert!(tree.has_settled_surface_layout(root));

    tree.track_layout_solves(true);
    set_matched_reference(&mut tree, opening, Rect::new(26.0, 24.0, 60.0, 10.0));
    tree.reconcile_pointer_hover(root);
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(26.0, 34.0, 60.0, 12.0))
    );
    tree.layout(full_pass());
    assert_eq!(tree.layout_solve_count(), 0);
    assert!(!tree.needs_layout(&full_pass()));
}

#[test]
fn an_unscoped_pass_detects_an_anchor_width_edit_before_hover_reconciliation() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [20.0, 20.0, 30.0, 10.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
    tree.open_presentation(floating_layer(
        root,
        Layer::new(popup, LayerKind::Persistent),
        match_width(PlacementTarget::Anchor(anchor)),
    ))
    .unwrap();
    tree.layout(full_pass());
    assert_eq!(tree.layer_placement(popup).unwrap().bounds.width, 30.0);

    let update_anchor = |tree: &mut UiTree, x| {
        tree.node_mut(anchor)
            .unwrap()
            .set_bounds(Rect::new(x, 20.0, 60.0, 10.0))
            .unwrap();
    };
    update_anchor(&mut tree, 20.0);
    assert!(tree.needs_layout(&full_pass()));
    assert!(!tree.has_settled_surface_layout(root));
    tree.layout(full_pass());
    assert_eq!(tree.layer_placement(popup).unwrap().bounds.width, 60.0);
    assert!(tree.has_settled_surface_layout(root));

    tree.track_layout_solves(true);
    update_anchor(&mut tree, 42.0);
    tree.layout(full_pass());
    assert_eq!(tree.layout_solve_count(), 0);
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(42.0, 30.0, 60.0, 12.0))
    );
}

#[test]
fn width_only_remeasure_advances_settlement_without_publishing_new_metrics() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let (popup, opening) = matched_popup(&mut tree, root);
    tree.layout(full_pass());
    let before = tree.layer_placement(popup).unwrap();
    assert_eq!(before.bounds.width, 30.0);
    assert_eq!(before.available_size, [220.0, 150.0]);
    let settled = tree.settled_layout_revision();
    let metrics = tree.placement_metrics_revision();

    set_matched_reference(&mut tree, opening, Rect::new(20.0, 20.0, 60.0, 10.0));
    tree.layout(full_pass());
    let after = tree.layer_placement(popup).unwrap();
    assert_eq!(after.bounds.width, 60.0);
    assert_eq!(after.available_size, before.available_size);
    assert!(tree.settled_layout_revision() > settled);
    assert_eq!(tree.placement_metrics_revision(), metrics);
}

#[test]
fn placement_metrics_from_layout_feedback_do_not_rearm_feedback() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let (anchor, popup) = anchored_popup(&mut tree, root);
    tree.layout(full_pass());
    let before = tree.layer_placement(popup).unwrap().available_size;
    let settled = tree.settled_layout_revision();
    let metrics = tree.placement_metrics_revision();
    let feedback = tree.layout_feedback_revision();

    tree.with_layout_feedback(|tree| move_node(tree, anchor, [0.0, 12.0]));
    tree.layout(full_pass());
    let updated = tree.layer_placement(popup).unwrap().available_size;
    assert_eq!(updated, [before[0], before[1] - 12.0]);
    assert!(tree.settled_layout_revision() > settled);
    assert_eq!(tree.placement_metrics_revision(), metrics + 1);
    assert_eq!(tree.layout_feedback_revision(), feedback);

    move_node(&mut tree, anchor, [0.0, 20.0]);
    tree.layout(full_pass());
    assert_eq!(
        tree.layer_placement(popup).unwrap().available_size,
        [before[0], before[1] - 20.0]
    );
    assert!(tree.layout_feedback_revision() > feedback);
}

#[test]
fn feedback_triggered_detachment_hides_the_popup_without_rearming_feedback() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [20.0, 20.0, 30.0, 10.0]);
    let popup = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
    tree.open_presentation(floating_layer(
        root,
        Layer::new(popup, LayerKind::Persistent).with(|layer| {
            layer.hide_when_detached = true;
            layer.hide_on_close = true;
        }),
        floating(anchor),
    ))
    .unwrap();
    tree.layout(full_pass());
    assert!(tree.layer_placement(popup).is_some());
    let revision = tree.layout_feedback_revision();
    let metrics = tree.placement_metrics_revision();

    tree.with_layout_feedback(|tree| move_node(tree, anchor, [300.0, 0.0]));
    tree.layout(full_pass());
    assert!(tree.opening_id(popup).is_none());
    assert_eq!(tree.effective_layout_display(popup), Some(Display::None));
    assert_eq!(tree.layout_display(popup), Some(Display::Flex));
    assert_eq!(tree.placement_metrics_revision(), metrics + 1);
    assert_eq!(tree.layout_feedback_revision(), revision);
    tree.layout(full_pass());
    assert_eq!(tree.layout_feedback_revision(), revision);
}

#[test]
fn layout_publication_and_feedback_provenance_recover_after_unwinding() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [20.0, 20.0, 30.0, 10.0]);
    let popup = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(floating_layer(
        root,
        Layer::new(popup, LayerKind::Persistent),
        floating(anchor),
    ))
    .unwrap();
    let revisions = |tree: &UiTree| {
        [
            tree.settled_layout_revision(),
            tree.placement_metrics_revision(),
            tree.layout_feedback_revision(),
        ]
    };
    let before = revisions(&tree);
    let failed = catch_unwind(AssertUnwindSafe(|| {
        tree.layout(pass(root).with_measure(&mut |id, _, _, _, _| {
            assert_ne!(id, popup, "host leaf measure failed");
            Size::new(17.0, 12.0)
        }));
    }));
    assert!(failed.is_err());
    assert!(!tree.has_settled_surface_layout(root));
    tree.layout(pass(root).with_measure(&mut |_, _, _, _, _| Size::new(17.0, 12.0)));
    assert!(tree.has_settled_surface_layout(root));
    assert_eq!(
        tree.layer_placement(popup).unwrap().bounds,
        Rect::new(20.0, 30.0, 17.0, 12.0)
    );
    let after = revisions(&tree);
    assert!(
        after
            .into_iter()
            .zip(before)
            .all(|(after, before)| after > before)
    );

    let failed = catch_unwind(AssertUnwindSafe(|| {
        tree.with_layout_feedback(|tree| {
            move_node(tree, anchor, [0.0, 10.0]);
            panic!("host layout feedback failed");
        });
    }));
    assert!(failed.is_err());
    move_node(&mut tree, anchor, [0.0, 20.0]);
    tree.layout(pass(root));
    assert_eq!(tree.layer_placement(popup).unwrap().bounds.y, 50.0);
    assert!(
        revisions(&tree)
            .into_iter()
            .zip(after)
            .all(|(after, before)| after > before)
    );
}

#[test]
fn legacy_pending_updates_publish_only_final_placement_metrics() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let popup = child(&mut tree, root, [0.0, 0.0, 17.0, 12.0]);
    let layer = |x, y| {
        positioned_layer(
            popup,
            LayerKind::Persistent,
            PlacementTarget::Rect(Rect::new(x, y, 30.0, 10.0)),
        )
    };
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        layer(20.0, 20.0),
    ))
    .unwrap();
    tree.layout(full_pass());
    let before = tree.layer_placement(popup).unwrap();
    let revision = tree.placement_metrics_revision();

    assert!(tree.update_open_layer(root, layer(45.0, 20.0)).unwrap());
    assert_eq!(tree.placement_status(popup), Some(PlacementStatus::Pending));
    assert_eq!(tree.placement_metrics_revision(), revision);
    tree.layout(full_pass());
    let translated = tree.layer_placement(popup).unwrap();
    assert_eq!(translated.bounds, Rect::new(45.0, 30.0, 17.0, 12.0));
    assert_eq!(translated.available_size, before.available_size);
    assert_eq!(tree.placement_metrics_revision(), revision);

    assert!(tree.update_open_layer(root, layer(45.0, 40.0)).unwrap());
    assert_eq!(tree.placement_status(popup), Some(PlacementStatus::Pending));
    tree.layout(full_pass());
    let translated = tree.layer_placement(popup).unwrap();
    assert_eq!(translated.bounds, Rect::new(45.0, 50.0, 17.0, 12.0));
    assert_ne!(translated.available_size, before.available_size);
    assert_eq!(tree.placement_metrics_revision(), revision + 1);
}

#[test]
fn scoped_layout_leaves_other_surfaces_placement_pending_during_hover_refresh() {
    let mut tree = UiTree::new();
    let first = surface(&mut tree);
    let second = surface(&mut tree);
    let (anchor_a, popup_a) = anchored_popup(&mut tree, first);
    let (anchor_b, popup_b) = anchored_popup(&mut tree, second);
    tree.layout(pass(first));
    tree.layout(pass(second));
    let before_b = tree.layer_placement(popup_b).unwrap();
    let revision = tree.placement_metrics_revision();

    move_node(&mut tree, anchor_a, [0.0, 12.0]);
    move_node(&mut tree, anchor_b, [0.0, 20.0]);
    assert!(tree.has_pending_pointer_hover());
    tree.layout(pass(first));
    assert_eq!(
        tree.visual_bounds(popup_a),
        Some(Rect::new(20.0, 42.0, 16.0, 12.0))
    );
    assert_eq!(tree.layer_placement(popup_b), Some(before_b));
    assert_eq!(tree.placement_metrics_revision(), revision + 1);
    assert!(tree.needs_layout(&pass(second)));

    tree.layout(pass(second));
    assert_eq!(
        tree.visual_bounds(popup_b),
        Some(Rect::new(20.0, 50.0, 16.0, 12.0))
    );
    assert_eq!(tree.placement_metrics_revision(), revision + 2);
}

#[test]
fn clean_pass_with_a_hundred_positioned_surface_layers_allocates_and_solves_nothing() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let popups = std::array::from_fn::<_, 100, _>(|index| {
        let popup = child(&mut tree, root, [0.0, 0.0, 10.0, 6.0]);
        let point = [
            10.0 + (index % 10) as f32 * 16.0,
            10.0 + (index / 10) as f32 * 14.0,
        ];
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            positioned_layer(popup, LayerKind::Persistent, PlacementTarget::Point(point)),
        ))
        .unwrap();
        (popup, Rect::new(point[0], point[1], 10.0, 6.0))
    });
    tree.layout(full_pass());
    tree.layout(full_pass());
    for (popup, expected) in popups {
        assert_eq!(tree.visual_bounds(popup), Some(expected));
    }
    tree.track_layout_solves(true);
    let revisions = (
        tree.settled_layout_revision(),
        tree.placement_metrics_revision(),
    );
    let allocations = measure(|| {
        for _ in 0..16 {
            assert!(!tree.needs_layout(&full_pass()));
            tree.layout(full_pass());
        }
    });
    assert_eq!(tree.layout_solve_count(), 0);
    assert_eq!(tree.settled_layout_revision(), revisions.0);
    assert_eq!(tree.placement_metrics_revision(), revisions.1);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
}

#[test]
fn warmed_overlay_remeasurement_with_ten_active_sticky_nodes_is_allocation_free() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let scroller = tree
        .spawn_child(
            root,
            NodeKind::Box,
            fixed([0.0, 0.0, 100.0, 60.0]).with(|style| style.overflow_y = Overflow::Scroll),
        )
        .unwrap();
    let section = child(&mut tree, scroller, [0.0, 0.0, 90.0, 140.0]);
    let sticky = std::array::from_fn::<_, 10, _>(|index| {
        tree.spawn_child(
            section,
            NodeKind::Box,
            fixed([index as f32 * 8.0, 20.0, 8.0, 10.0]).with(|style| {
                style.position = Position::Sticky;
                style.inset.top = Length::Px(3.0);
            }),
        )
        .unwrap()
    });
    let (popup, opening) = matched_popup(&mut tree, root);
    tree.layout(full_pass());
    assert!(tree.set_scroll_offset(scroller, [0.0, 40.0]));
    for node in sticky {
        assert_eq!(tree.local_bounds(node).unwrap().y, 20.0);
        assert_eq!(tree.visual_bounds(node).unwrap().y, 3.0);
    }
    tree.track_layout_solves(true);
    let remeasure = |tree: &mut UiTree, width| {
        set_matched_reference(tree, opening, Rect::new(20.0, 20.0, width, 10.0));
        tree.layout(full_pass());
        assert_eq!(tree.local_bounds(popup).unwrap().width, width);
        tree.clear_dirty();
    };
    for width in [60.0, 30.0, 60.0, 30.0] {
        remeasure(&mut tree, width);
    }
    tree.track_layout_solves(true);
    let allocations = measure(|| {
        for _ in 0..8 {
            remeasure(&mut tree, 60.0);
            remeasure(&mut tree, 30.0);
        }
    });
    assert!(tree.layout_root_solve_count(popup) > 0);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
}

#[test]
fn declarative_portal_solves_once_and_transform_frames_publish_metrics_once() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = child(&mut tree, root, [20.0, 10.0, 160.0, 145.0]);
    let anchor = child(&mut tree, panel, [20.0, 50.0, 30.0, 20.0]);
    let tall = child(&mut tree, panel, [0.0, 0.0, 45.0, 130.0]);
    let short = child(&mut tree, panel, [0.0, 0.0, 20.0, 12.0]);
    let unrelated = surface(&mut tree);
    tree.layout(pass(unrelated));
    tree.layout(pass(root));
    assert!(!tree.needs_layout(&pass(unrelated)));
    tree.track_layout_solves(true);
    let host = host(&tree, root, panel);
    let mut request = overlay(&tree, host, Layer::new(tall, LayerKind::Persistent));
    let mut spec = floating(anchor);
    spec.policy.pipeline = PlacementPipeline::try_from_steps(&[PlacementStep::Size(
        PlacementSize::MATCH_ANCHOR_WIDTH | PlacementSize::FIT_AVAILABLE_MAIN,
    )])
    .unwrap();
    request.floating = Some(spec);
    tree.open_presentation(request).unwrap();
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::portal_overlay(
            host,
            Layer::new(short, LayerKind::Persistent),
            tree.capture_presentation_seat(fret_core::SeatId::PRIMARY),
        )
        .with_floating(fret_core::behaviors::FloatingSpec::from_anchor(
            anchor_spec(anchor, AnchorPlacement::BottomStart),
        )),
    )
    .unwrap();
    assert_eq!(tree.placement_status(tall), Some(PlacementStatus::Pending));
    assert!(tree.needs_layout(&pass(root)));
    tree.layout(pass(root));
    assert_eq!(tree.layout_root_solve_count(tall), 1);
    assert_eq!(tree.layout_root_solve_count(short), 1);
    assert_eq!(tree.layout_root_solve_count(unrelated), 0);
    let placed = tree.layer_placement(tall).unwrap();
    assert_eq!(placed.bounds, Rect::new(40.0, 80.0, 30.0, 130.0));
    assert_eq!(placed.available_size[1], 100.0);
    assert!(placed.overflowed_viewport());
    assert_eq!(
        tree.visual_bounds(short),
        Some(Rect::new(40.0, 80.0, 20.0, 12.0))
    );

    for (node, move_by, expected) in [
        (anchor, [5.0, 7.0], [45.0, 87.0]),
        (panel, [2.0, 6.0], [47.0, 93.0]),
    ] {
        let revision = tree.placement_metrics_revision();
        let available = tree.layer_placement(tall).unwrap().available_size;
        tree.track_layout_solves(true);
        move_node(&mut tree, node, move_by);
        assert!(tree.needs_layout(&pass(root)));
        assert!(!tree.needs_layout(&pass(unrelated)));
        tree.layout(pass(root));
        assert_eq!(tree.layout_solve_count(), 0);
        assert_eq!(
            tree.visual_bounds(tall),
            Some(Rect::new(expected[0], expected[1], 30.0, 130.0))
        );
        assert_eq!(
            tree.visual_bounds(short),
            Some(Rect::new(expected[0], expected[1], 20.0, 12.0))
        );
        assert_ne!(
            tree.layer_placement(tall).unwrap().available_size,
            available
        );
        assert_eq!(tree.placement_metrics_revision(), revision + 1);
        assert!(!tree.needs_layout(&pass(root)));
    }
}

#[test]
fn explicitly_fitted_text_wraps_and_reflows_only_its_root() {
    for portal_plane in [false, true] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let other = surface(&mut tree);
        let anchor = child(&mut tree, root, [20.0, 20.0, 60.0, 20.0]);
        let popup = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.topology = Some(ContainerTopology::Col);
                    style.w = Some(AxisSizing::Fit);
                    style.h = Some(AxisSizing::Fit);
                }),
            )
            .unwrap();
        let label = tree
            .spawn_child(
                popup,
                NodeKind::Text("one two three four five six".into()),
                NodeStyle::default(),
            )
            .unwrap();
        let mut text = TextLayoutCache::new();
        assert_eq!(text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        let host = host(&tree, root, root);
        let make_request = |tree: &UiTree| {
            let layer = Layer::new(popup, LayerKind::Popover);
            if portal_plane {
                overlay(tree, host, layer)
            } else {
                OpenPresentation::surface(root, layer)
            }
        };
        let mut request = make_request(&tree);
        request.floating = Some(floating(anchor));
        tree.park_layer(popup).unwrap();
        tree.layout(pass(other).with_text(&mut text, 1.0));
        tree.layout(pass(root).with_text(&mut text, 1.0));
        let opening = tree.open_presentation(request).unwrap();
        tree.layout(pass(root).with_text(&mut text, 1.0));
        let natural = tree.layer_placement(popup).unwrap().bounds;
        let line_height = tree.local_bounds(label).unwrap().height;
        assert!(natural.width > 60.0 && line_height > 0.0);
        assert!(tree.close_layer(popup));
        tree.layout(pass(root).with_text(&mut text, 1.0));
        tree.track_layout_solves(true);
        let mut spec = floating(anchor);
        spec.measurement = MeasurementPolicy::FitAvailable;
        spec.policy.pipeline = PlacementPipeline::try_from_steps(&[PlacementStep::Size(
            PlacementSize::MATCH_ANCHOR_WIDTH | PlacementSize::FIT_AVAILABLE_MAIN,
        )])
        .unwrap();
        let mut request = make_request(&tree);
        request.floating = Some(spec);
        let fitted = tree.open_presentation(request).unwrap();
        assert_ne!(fitted, opening);
        tree.layout(pass(root).with_text(&mut text, 1.0));
        assert_eq!(tree.layout_root_solve_count(popup), 2);
        assert_eq!(tree.layout_root_solve_count(other), 0);
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(placed.bounds.width, 60.0);
        assert!(tree.local_bounds(label).unwrap().height > line_height);
        assert!(
            placed.bounds.height > natural.height
                && placed.bounds.height <= placed.available_size[1]
        );
    }
}

#[test]
fn warmed_scoped_placement_is_allocation_free_with_many_roots_and_deep_transforms() {
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let mut branch = surface;
    for _ in 0..20 {
        branch = child(&mut tree, branch, [0.0, 0.0, 210.0, 170.0]);
        move_node(&mut tree, branch, [1.0, 1.0]);
    }
    let anchor = child(&mut tree, branch, [10.0, 20.0, 24.0, 10.0]);
    let portal = child(&mut tree, surface, [0.0, 0.0, 10.0, 6.0]);
    let host = host(&tree, surface, surface);
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::portal_overlay(
            host,
            Layer::new(portal, LayerKind::Persistent),
            tree.capture_presentation_seat(fret_core::SeatId::PRIMARY),
        )
        .with_floating(fret_core::behaviors::FloatingSpec::from_anchor(
            anchor_spec(anchor, AnchorPlacement::BottomStart),
        )),
    )
    .unwrap();
    let virtual_root = child(&mut tree, surface, [0.0, 0.0, 9.0, 5.0]);
    let virtual_spec = |x| {
        FloatingSpec::new(
            PlacementTarget::Rect(Rect::new(x, 82.0, 0.0, 0.0)),
            AnchorPlacement::BottomStart,
        )
    };
    let mut request = overlay(&tree, host, Layer::new(virtual_root, LayerKind::Persistent));
    request.floating = Some(virtual_spec(30.0));
    let opening = tree.open_presentation(request).unwrap();
    let extra = std::array::from_fn::<_, 5, _>(|_| {
        let root = child(&mut tree, surface, [0.0, 0.0, 4.0, 3.0]);
        let mut request = overlay(&tree, host, Layer::new(root, LayerKind::Persistent));
        request.floating = Some(floating(portal));
        tree.open_presentation(request).unwrap();
        root
    });
    tree.layout(pass(surface));
    tree.track_layout_solves(true);
    let mut changed = |index| {
        let delta = if index % 2 == 0 { 3.0 } else { 6.0 };
        let old = tree.visual_bounds(portal);
        move_node(&mut tree, anchor, [delta, delta]);
        assert!(tree.needs_layout(&pass(surface)));
        tree.layout(pass(surface));
        assert_ne!(tree.visual_bounds(portal), old);
        assert_eq!(
            tree.world_homography(anchor).unwrap().point([0.0; 2]),
            Some([30.0 + delta, 40.0 + delta])
        );
        let portal_bounds = tree.visual_bounds(portal).unwrap();
        for root in extra {
            assert_eq!(
                tree.visual_bounds(root).unwrap().y,
                portal_bounds.y + portal_bounds.height
            );
        }

        let old = tree.visual_bounds(portal);
        let side = if index % 2 == 0 {
            AnchorPlacement::TopStart
        } else {
            AnchorPlacement::BottomStart
        };
        let spec = anchor_spec(anchor, side);
        tree.set_anchor_placement(portal, Some(spec)).unwrap();
        tree.layout(pass(surface));
        let bounds = tree.visual_bounds(portal);
        assert_ne!(bounds, old);

        let old = tree.visual_bounds(virtual_root);
        let x = 30.0 + delta;
        let update = PresentationUpdate {
            floating: Some(Some(virtual_spec(x))),
            ..Default::default()
        };
        tree.update_presentation(opening, update).unwrap();
        tree.layout(pass(surface));
        assert_ne!(tree.visual_bounds(virtual_root), old);
        assert_eq!(
            tree.visual_bounds(virtual_root),
            Some(Rect::new(x, 82.0, 9.0, 5.0))
        );

        let metrics = tree.placement_metrics_revision();
        tree.set_anchor_placement(portal, Some(spec)).unwrap();
        tree.update_presentation(opening, update).unwrap();
        assert!(!tree.needs_layout(&pass(surface)));
        assert_eq!(tree.visual_bounds(portal), bounds);
        assert_eq!(tree.placement_metrics_revision(), metrics);
        tree.clear_dirty();
    };
    for i in 0..4 {
        changed(i);
    }
    let allocations = measure(|| {
        for i in 0..16 {
            changed(i);
        }
    });
    assert_eq!(tree.layout_solve_count(), 0);
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
}
