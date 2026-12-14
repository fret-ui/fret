use fret_core::behaviors::{
    Curve, Layer, LayerKind, OpenPresentation, PlacementTarget, PresentationSource,
    PresentationUpdate, TransitionSpec,
};
use fret_core::{SeatId, TreeError, UiTree};
use fret_render::Rect;

use super::fixtures::{
    anchored_popup, child, fixed, full_pass, host, pass, positioned_layer, surface,
};

#[test]
fn manual_anchor_bounds_refresh_placement_during_hover_reconciliation() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let (anchor, popup) = anchored_popup(&mut tree, root);
    tree.layout(full_pass());
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(20.0, 30.0, 16.0, 12.0))
    );
    tree.track_layout_solves(true);

    tree.node_mut(anchor)
        .unwrap()
        .set_bounds(Rect::new(48.0, 36.0, 30.0, 10.0))
        .unwrap();
    tree.reconcile_pointer_hover(root);
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(48.0, 46.0, 16.0, 12.0))
    );
    assert_eq!(tree.layout_solve_count(), 0);
}

#[test]
fn flip_samples_refresh_an_overlay_anchored_to_the_animated_node() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let (anchor, popup) = anchored_popup(&mut tree, root);
    tree.layout(full_pass());
    tree.set_layout_transition(
        anchor,
        Some(TransitionSpec {
            duration: 1.0,
            curve: Curve::Linear,
        }),
    );
    tree.node_mut(anchor)
        .unwrap()
        .set_style(fixed([60.0, 20.0, 30.0, 10.0]))
        .unwrap();
    tree.layout(full_pass());
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(20.0, 30.0, 16.0, 12.0))
    );
    tree.track_layout_solves(true);

    assert!(tree.tick_animations(0.5));
    assert_eq!(
        tree.visual_bounds(anchor),
        Some(Rect::new(40.0, 20.0, 30.0, 10.0))
    );
    assert_eq!(
        tree.visual_bounds(popup),
        Some(Rect::new(40.0, 30.0, 16.0, 12.0))
    );
    assert_eq!(tree.layout_solve_count(), 0);
}

#[test]
fn portal_panel_uses_explicit_geometry_with_a_live_domain_invocation() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = child(&mut tree, root, [40.0, 30.0, 140.0, 120.0]);
    let canvas = child(&mut tree, panel, [0.0, 0.0, 130.0, 110.0]);
    let rejected = child(&mut tree, panel, [0.0, 0.0, 18.0, 10.0]);
    tree.layout(pass(root));
    let host = host(&tree, root, panel);
    let registration = tree
        .register_domain_hit(
            host,
            canvas,
            42_i64.into(),
            1,
            Rect::new(12.0, 14.0, 8.0, 6.0),
        )
        .unwrap();
    let hit = registration.hit();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let request = |popup, target| {
        let mut request = OpenPresentation::portal_panel(
            host,
            positioned_layer(popup, LayerKind::Persistent, target),
            seat,
        );
        request.source = PresentationSource::DomainHit(&hit);
        request
    };
    for (target, bounds) in [
        (
            PlacementTarget::Point([58.0, 35.0]),
            Rect::new(58.0, 35.0, 18.0, 10.0),
        ),
        (
            PlacementTarget::Rect(Rect::new(72.0, 42.0, 9.0, 6.0)),
            Rect::new(72.0, 48.0, 18.0, 10.0),
        ),
    ] {
        let popup = child(&mut tree, panel, [0.0, 0.0, 18.0, 10.0]);
        tree.open_presentation(request(popup, target)).unwrap();
        tree.layout(pass(root));
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(placed.target, target);
        assert_eq!(placed.bounds, bounds);
        assert_eq!(
            tree.visual_bounds(popup),
            Some(bounds.translated([40.0, 30.0]))
        );
        assert_eq!(tree.layer_logical_opener(popup), tree.occupant_id(canvas));
    }

    drop(registration);
    assert_eq!(
        tree.open_presentation(request(rejected, PlacementTarget::Point([30.0, 30.0]))),
        Err(TreeError::InvalidLayer)
    );
    assert!(tree.opening_id(rejected).is_none());
}

#[test]
fn legacy_portal_reference_update_supersedes_the_opener_or_domain_hit() {
    for domain in [false, true] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let panel = child(&mut tree, root, [50.0, 35.0, 140.0, 120.0]);
        let invoker = child(&mut tree, panel, [12.0, 14.0, 50.0, 24.0]);
        let popup = child(&mut tree, panel, [0.0, 0.0, 20.0, 10.0]);
        tree.layout(pass(root));
        let host = host(&tree, root, panel);
        let registration = tree
            .register_domain_hit(
                host,
                invoker,
                42_i64.into(),
                1,
                Rect::new(36.0, 20.0, 20.0, 12.0),
            )
            .unwrap();
        let hit = registration.hit();
        tree.open_presentation(
            fret_core::behaviors::OpenPresentation::portal_panel(
                host,
                Layer::new(popup, LayerKind::Persistent),
                tree.capture_presentation_seat(SeatId::PRIMARY),
            )
            .with_source(if let Some(hit) = domain.then_some(&hit) {
                fret_core::behaviors::PresentationSource::DomainHit(hit)
            } else {
                (!domain).then_some(invoker).map_or(
                    fret_core::behaviors::PresentationSource::None,
                    fret_core::behaviors::PresentationSource::Anchor,
                )
            }),
        )
        .unwrap();
        tree.layout(pass(root));
        let before = if domain {
            Rect::new(36.0, 32.0, 20.0, 10.0)
        } else {
            Rect::new(12.0, 38.0, 20.0, 10.0)
        };
        assert_eq!(tree.layer_placement(popup).unwrap().bounds, before);
        let opening = tree.opening_id(popup).unwrap();
        let target = PlacementTarget::Rect(Rect::new(72.0, 42.0, 9.0, 6.0));
        tree.update_presentation(
            opening,
            PresentationUpdate {
                placement_target: Some(Some(target)),
                ..Default::default()
            },
        )
        .unwrap();
        tree.layout(pass(root));
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(placed.target, target);
        assert_eq!(placed.bounds, Rect::new(72.0, 48.0, 20.0, 10.0));
        assert_eq!(
            tree.visual_bounds(popup),
            Some(Rect::new(122.0, 83.0, 20.0, 10.0))
        );
        assert_eq!(tree.opening_id(popup), Some(opening));
        assert_eq!(tree.layer_logical_opener(popup), tree.occupant_id(invoker));

        let origin = PlacementTarget::Point([0.0, 0.0]);
        for (target, expected) in [
            (Some(origin), Rect::new(0.0, 0.0, 20.0, 10.0)),
            (None, before),
        ] {
            tree.update_presentation(
                opening,
                PresentationUpdate {
                    placement_target: Some(target),
                    ..Default::default()
                },
            )
            .unwrap();
            tree.layout(pass(root));
            let placed = tree.layer_placement(popup).unwrap();
            assert_eq!(placed.bounds, expected);
            if let Some(target) = target {
                assert_eq!(placed.target, target);
            }
        }
    }
}
