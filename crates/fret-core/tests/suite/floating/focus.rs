use std::sync::Arc;

use fret_core::behaviors::{
    FloatingSpec, Layer, LayerKind, OpenPresentation, PlacementTarget, PresentationSource,
    PresentationUpdate,
};
use fret_core::input::PointerPhase;
use fret_core::layout::AnchorPlacement;
use fret_core::{PointerId, PseudoState, ScopeExtent, SeatId, UiTree};

use super::fixtures::{child, pass, surface};

#[test]
fn menu_close_checks_the_updated_invoker_focus_preference() {
    for prefer_invoker in [false, true] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let previous = child(&mut tree, root, [0.0, 0.0, 15.0, 15.0]);
        let invoker = child(&mut tree, root, [20.0, 0.0, 15.0, 15.0]);
        let popup = child(&mut tree, root, [20.0, 20.0, 50.0, 35.0]);
        assert!(tree.set_focus_in(root, previous));
        let layer = Layer::new(popup, LayerKind::Menu).with(|layer| {
            layer.anchor = Some(invoker);
            layer.initial_focus = Some(popup);
            layer.prefer_anchor_focus_on_close = !prefer_invoker;
        });
        let opening = tree
            .open_presentation(OpenPresentation::surface(root, layer))
            .unwrap();
        assert_eq!(tree.focused(), Some(popup));
        tree.update_presentation(
            opening,
            PresentationUpdate {
                prefer_anchor_focus_on_close: Some(prefer_invoker),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(tree.close_presentation(opening));
        assert_eq!(
            tree.focused(),
            Some(if prefer_invoker { invoker } else { previous })
        );
    }
}

#[test]
fn closing_a_cross_surface_modal_restores_an_idle_seats_route() {
    let mut tree = UiTree::new();
    let prior = surface(&mut tree);
    let destination = surface(&mut tree);
    let previous = child(&mut tree, prior, [0.0, 0.0, 30.0, 30.0]);
    let modal = child(&mut tree, destination, [40.0, 40.0, 60.0, 55.0]);
    let seat = SeatId(11);
    assert!(tree.set_focus_for_seat(prior, seat, previous));
    tree.clear_focus_for_seat(seat);
    assert_eq!(tree.focused_for_seat(seat), None);
    assert_eq!(tree.focus_surface(seat), Some(prior));
    let layer = Layer::new(modal, LayerKind::Modal).with(|layer| layer.initial_focus = Some(modal));
    let mut request = OpenPresentation::surface(destination, layer);
    request.seat = Some(tree.capture_presentation_seat(seat));
    let opening = tree.open_presentation(request).unwrap();
    assert_eq!(tree.focus_surface(seat), Some(destination));
    assert_eq!(tree.focused_for_seat(seat), Some(modal));
    assert!(tree.close_presentation(opening));
    assert_eq!(tree.focused_for_seat(seat), None);
    assert_eq!(tree.focus_surface(seat), Some(prior));
}

#[test]
fn closing_a_local_popover_restores_the_idle_seat_to_its_prior_surface() {
    for (exit, default_pane) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut tree = UiTree::new();
        let prior = surface(&mut tree);
        let destination = surface(&mut tree);
        let previous = child(&mut tree, prior, [0.0, 0.0, 30.0, 30.0]);
        let mount = child(&mut tree, destination, [0.0, 0.0, 120.0, 100.0]);
        let popup = child(&mut tree, mount, [40.0, 40.0, 60.0, 55.0]);
        let lifetime = Arc::new(());
        tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 1, 0)
            .unwrap();
        let seat = SeatId(11);
        if default_pane {
            let pane = child(&mut tree, destination, [140.0, 0.0, 100.0, 100.0]);
            assert!(tree.set_seat_default_scope(seat, Some(pane)));
        }
        assert!(tree.set_focus_for_seat(prior, seat, previous));
        tree.clear_focus_for_seat(seat);
        assert_eq!(tree.focus_surface(seat), Some(prior));
        let mut request =
            OpenPresentation::surface(destination, Layer::new(popup, LayerKind::Popover));
        request.seat = Some(tree.capture_presentation_seat(seat));
        let opening = tree.open_presentation(request).unwrap();
        assert_eq!(
            tree.scope_tree()
                .presentation_scope(popup)
                .unwrap()
                .scope_extent,
            ScopeExtent::LocalPanel
        );
        assert_eq!(tree.focused_for_seat(seat), None);
        assert_eq!(tree.focus_surface(seat), Some(destination));
        if exit {
            tree.set_exit_transition(popup, true);
            assert!(tree.retire_presentation(opening));
            assert!(tree.is_exiting_snapshot(popup));
        } else {
            assert!(tree.close_presentation(opening));
        }
        assert_eq!(tree.focused_for_seat(seat), None);
        assert_eq!(tree.focus_surface(seat), Some(prior));
    }
}

#[test]
fn submenu_corridor_uses_the_floating_reference_not_the_invoker() {
    for explicit_invoker in [false, true] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let menu = child(&mut tree, root, [0.0, 0.0, 110.0, 100.0]);
        let invoker = child(&mut tree, menu, [10.0, 40.0, 20.0, 20.0]);
        let anchor = child(&mut tree, menu, [45.0, 40.0, 25.0, 20.0]);
        let submenu = child(&mut tree, menu, [0.0, 0.0, 40.0, 35.0]);
        let parent = tree
            .open_presentation(OpenPresentation::surface(
                root,
                Layer::new(menu, LayerKind::Menu),
            ))
            .unwrap();
        let mut request = OpenPresentation::surface(
            root,
            Layer::new(submenu, LayerKind::Menu).with(|layer| layer.safe_corridor = true),
        );
        request.parent_opening = Some(parent);
        if explicit_invoker {
            request.source = PresentationSource::Anchor(invoker);
        }
        let mut spec =
            FloatingSpec::new(PlacementTarget::Anchor(anchor), AnchorPlacement::EndStart);
        spec.policy.pipeline = spec
            .policy
            .pipeline
            .try_with_reference_offset([30.0, 0.0])
            .unwrap();
        request.floating = Some(spec);
        tree.open_presentation(request).unwrap();
        tree.layout(pass(root));
        assert_eq!(
            tree.layer_logical_opener(submenu),
            tree.occupant_id(if explicit_invoker { invoker } else { menu })
        );
        let from_invoker = [25.0, 50.0];
        let from_anchor = [68.0, 50.0];
        let gap = [82.0, 50.0];
        assert_ne!(tree.hit_test(root, gap), Some(anchor));
        let pointer = |tree: &mut UiTree, point, delta| {
            tree.dispatch_surface_pointer(
                root,
                PointerPhase::Move(delta).at(PointerId::Mouse, point),
                Default::default(),
            )
            .target
        };
        let _ = pointer(&mut tree, from_invoker, [0.0; 2]);
        let picked = pointer(&mut tree, gap, [57.0, 0.0]);
        assert_ne!(picked, Some(invoker));
        assert_ne!(picked, Some(anchor));
        let _ = pointer(&mut tree, from_anchor, [-14.0, 0.0]);
        assert_eq!(pointer(&mut tree, gap, [14.0, 0.0]), Some(anchor));
        assert!(tree.pseudo_state(anchor).contains(PseudoState::HOVERED));
        assert!(!tree.pseudo_state(invoker).contains(PseudoState::HOVERED));
    }
}
