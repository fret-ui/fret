use std::sync::Arc;

use fret_core::behaviors::{
    Layer, LayerKind, OpenPresentation, PlacementTarget, PresentationDestination,
    PresentationSource, PresentationUpdate,
};
use fret_core::layout::AnchorPlacement;
use fret_core::{SeatId, TreeError, UiTree};
use fret_render::Rect;

use super::fixtures::{
    anchor_spec, child, host, managed, overlay, pass, receipt, snapshot, surface,
};

#[test]
fn sibling_eviction_and_revoked_domain_hits_fail_before_mutation() {
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let mount = child(&mut tree, surface, [0.0, 0.0, 200.0, 150.0]);
    let parent = child(&mut tree, mount, [0.0, 0.0, 60.0, 40.0]);
    let old = child(&mut tree, mount, [65.0, 0.0, 60.0, 40.0]);
    let old_anchor = child(&mut tree, old, [0.0, 0.0, 20.0, 15.0]);
    let next = child(&mut tree, mount, [0.0, 0.0, 40.0, 30.0]);
    let managed_root = child(&mut tree, mount, [120.0, 0.0, 40.0, 30.0]);
    let canvas = child(&mut tree, mount, [0.0, 80.0, 50.0, 30.0]);
    let lifetime = Arc::new(());
    tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 3, 2)
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(parent, LayerKind::Menu),
    ))
    .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(old, LayerKind::Menu).with(|layer| layer.parent_layer = Some(parent)),
    ))
    .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        managed(managed_root, LayerKind::Popover),
    ))
    .unwrap();
    tree.layout(pass(surface));
    let attempt = receipt(&mut tree, surface, SeatId::PRIMARY);
    assert_eq!(attempt.root, managed_root);
    assert!(tree.has_pending_dismiss_attempt(managed_root));
    let host = host(&tree, surface, mount);
    let registration = tree
        .register_domain_hit(
            host,
            canvas,
            42_i64.into(),
            1,
            Rect::new(5.0, 90.0, 8.0, 9.0),
        )
        .unwrap();
    let hit = registration.hit();
    drop(registration);
    let before = snapshot(&tree);
    let menu = Layer::new(next, LayerKind::Menu).with(|layer| layer.parent_layer = Some(parent));
    assert_eq!(
        tree.open_presentation(
            fret_core::behaviors::OpenPresentation::portal_overlay(
                host,
                menu,
                tree.capture_presentation_seat(fret_core::SeatId::PRIMARY)
            )
            .with_floating(fret_core::behaviors::FloatingSpec::from_anchor(
                anchor_spec(old_anchor, AnchorPlacement::BottomStart)
            ))
        ),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
    assert_eq!(
        tree.check_mount_interaction_limits(mount, 2, 2),
        Err(TreeError::MountOverlayLimit(2))
    );
    let mut request = overlay(&tree, host, Layer::new(next, LayerKind::Popover));
    request.source = PresentationSource::DomainHit(&hit);
    assert_eq!(
        tree.open_presentation(request),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
    assert!(tree.is_current_dismiss_attempt(attempt));
    assert!(tree.resolve_dismiss_attempt(attempt, false));

    // A valid sibling can claim the reservation vacated by its predecessor.
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::portal_overlay(
            host,
            menu,
            tree.capture_presentation_seat(fret_core::SeatId::PRIMARY),
        )
        .with_floating(fret_core::behaviors::FloatingSpec::from_anchor(
            anchor_spec(canvas, AnchorPlacement::BottomStart),
        )),
    )
    .unwrap();
    assert!(tree.opening_id(old).is_none());
    assert!(tree.opening_id(next).is_some());
    assert_eq!(tree.layers().open_child_layers(parent), 1);
    assert_eq!(tree.check_mount_interaction_limits(mount, 3, 2), Ok(()));
}

#[test]
fn portal_updates_preserve_credentials_and_replace_validates_the_new_opening_atomically() {
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let parent_a = child(&mut tree, surface, [0.0, 0.0, 90.0, 100.0]);
    let parent_b = child(&mut tree, surface, [100.0, 0.0, 90.0, 100.0]);
    let panel_a = child(&mut tree, parent_a, [0.0, 0.0, 80.0, 90.0]);
    let panel_b = child(&mut tree, parent_b, [0.0, 0.0, 80.0, 90.0]);
    let root = child(&mut tree, surface, [0.0, 0.0, 24.0, 18.0]);
    let a = tree
        .open_presentation(OpenPresentation::surface(
            surface,
            Layer::new(parent_a, LayerKind::Persistent),
        ))
        .unwrap();
    let b = tree
        .open_presentation(OpenPresentation::surface(
            surface,
            Layer::new(parent_b, LayerKind::Persistent),
        ))
        .unwrap();
    tree.layout(pass(surface));
    let host_a = host(&tree, surface, panel_a);
    let host_b = host(&tree, surface, panel_b);
    let seat = SeatId(7);
    let first_seat = tree.capture_presentation_seat(seat);
    let mut layer = managed(root, LayerKind::Popover);
    let mut request = OpenPresentation::portal_overlay(host_a, layer, first_seat);
    request.parent_opening = Some(a);
    let opening = tree.open_presentation(request).unwrap();
    assert_eq!(opening.root(), tree.occupant_id(root).unwrap());
    tree.layout(pass(surface));
    assert_eq!(
        tree.scope_tree()
            .presentation_scope(root)
            .unwrap()
            .opening_seat,
        Some(seat)
    );
    assert_eq!(tree.focused_for_seat(seat), None);
    assert!(tree.set_focus_for_seat(surface, seat, root));
    let attempt = receipt(&mut tree, surface, seat);
    assert_eq!(attempt.root, root);
    tree.update_presentation(
        opening,
        PresentationUpdate {
            placement_target: Some(Some(PlacementTarget::Rect(Rect::new(12.0, 20.0, 4.0, 2.0)))),
            scrim_opacity: Some(0.5),
            ..Default::default()
        },
    )
    .unwrap();
    layer.safe_corridor = true;
    assert!(tree.update_open_layer(surface, layer).unwrap());
    assert_eq!(tree.opening_id(root), Some(opening));
    assert_eq!(tree.portal_host(root), Some(host_a));
    assert_eq!(tree.presentation_seat(root), Some(first_seat.stamp()));
    assert_eq!(tree.layers().open_child_layers(parent_a), 1);
    assert!(tree.has_pending_dismiss_attempt(root));
    assert!(tree.is_current_dismiss_attempt(attempt));

    let second_seat = SeatId(8);
    let stale = tree.capture_presentation_seat(second_seat);
    tree.retire_input_seat(second_seat);
    assert!(tree.set_seat_default_scope(second_seat, Some(panel_b)));
    let before = snapshot(&tree);
    let mut request = OpenPresentation::portal_panel(host_b, layer, stale);
    request.parent_opening = Some(b);
    assert_eq!(
        tree.replace_presentation(opening, request.clone()),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
    request.destination = PresentationDestination::PortalPanel {
        host: host_b,
        seat: tree.capture_presentation_seat(second_seat),
    };
    let replacement = tree.replace_presentation(opening, request).unwrap();
    assert_eq!(replacement.root(), opening.root());
    assert_ne!(replacement.generation(), opening.generation());
    assert_eq!(tree.portal_host(root), Some(host_b));
    assert_eq!(
        tree.presentation_seat(root),
        Some(tree.seat_stamp(second_seat))
    );
    assert_eq!(tree.layers().open_child_layers(parent_a), 0);
    assert_eq!(tree.layers().open_child_layers(parent_b), 1);
    assert!(!tree.has_pending_dismiss_attempt(root));
    assert!(!tree.resolve_dismiss_attempt(attempt, true));
    assert_eq!(
        tree.update_presentation(opening, PresentationUpdate::default()),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(
        tree.update_presentation(
            replacement,
            PresentationUpdate {
                layer: Some(Layer::new(root, LayerKind::Menu)),
                ..Default::default()
            }
        ),
        Err(TreeError::InvalidLayer)
    );
}

#[test]
fn retiring_the_owner_seat_leaves_a_surface_global_opening_reopenable() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let opener = child(&mut tree, root, [0.0, 0.0, 30.0, 30.0]);
    let popup = child(&mut tree, root, [40.0, 40.0, 60.0, 55.0]);
    let seat = SeatId(10);
    let stamp = tree.seat_stamp(seat);
    let context = tree
        .capture_command_context(root, seat, Some(opener))
        .unwrap();
    let mut request = OpenPresentation::surface(root, managed(popup, LayerKind::Popover));
    request.seat = Some(tree.capture_presentation_seat(seat));
    request.source = PresentationSource::CommandContext(Arc::new(context));
    let opening = tree.open_presentation(request).unwrap();
    tree.layout(pass(root));
    assert_eq!(tree.presentation_seat(popup), Some(stamp));
    assert!(tree.layer_command_context(popup, seat).is_some());
    tree.retire_input_seat(seat);
    assert!(!tree.is_seat_stamp_live(stamp));
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(tree.presentation_seat(popup), None);
    assert_eq!(
        tree.scope_tree()
            .presentation_scope(popup)
            .unwrap()
            .opening_seat,
        None
    );
    assert!(tree.layer_command_context(popup, seat).is_none());
    tree.update_presentation(opening, PresentationUpdate::default())
        .unwrap();
    tree.set_exit_transition(popup, true);
    assert!(tree.retire_presentation(opening));
    tree.cancel_exit(popup);
    let reopened = tree.opening_id(popup).unwrap();
    assert_ne!(reopened, opening);
    assert_eq!(tree.presentation_seat(popup), None);
    assert_eq!(tree.layer_logical_opener(popup), tree.occupant_id(opener));
}

#[test]
fn typed_openings_reject_a_retired_seat_from_another_tree() {
    let mut issuer = UiTree::new();
    let seat = SeatId(15);
    let stale = issuer.capture_presentation_seat(seat);
    assert!(issuer.is_presentation_seat_live(stale));
    assert_eq!(stale.tree(), issuer.id());
    assert_eq!(stale.seat(), seat);
    issuer.retire_input_seat(seat);
    assert!(!issuer.is_presentation_seat_live(stale));

    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = child(&mut tree, root, [0.0, 0.0, 90.0, 90.0]);
    let popup = child(&mut tree, panel, [0.0, 0.0, 30.0, 20.0]);
    let host = host(&tree, root, panel);
    let layer = Layer::new(popup, LayerKind::Popover);
    let local = tree.capture_presentation_seat(seat);
    assert_eq!(local.stamp(), stale.stamp());
    assert!(!tree.is_presentation_seat_live(stale));
    let mut surface_request = OpenPresentation::surface(root, layer);
    surface_request.seat = Some(stale);
    let before = snapshot(&tree);
    for request in [
        surface_request,
        OpenPresentation::portal_panel(host, layer, stale),
        OpenPresentation::portal_overlay(host, layer, stale),
    ] {
        assert_eq!(
            tree.open_presentation(request),
            Err(TreeError::InvalidLayer)
        );
        assert_eq!(snapshot(&tree), before);
    }
    assert!(
        tree.open_presentation(OpenPresentation::portal_panel(host, layer, local))
            .is_ok()
    );
}

#[test]
fn explicit_command_context_wins_over_the_current_input_seat() {
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let anchor = child(&mut tree, surface, [0.0, 0.0, 30.0, 20.0]);
    let panel = child(&mut tree, surface, [30.0, 0.0, 30.0, 20.0]);
    let command_seat = SeatId(2);
    tree.layout(pass(surface));
    let command = Arc::new(
        tree.capture_command_context(surface, command_seat, Some(anchor))
            .unwrap(),
    );
    let request = OpenPresentation::surface(surface, Layer::new(panel, LayerKind::Popover))
        .with_source(PresentationSource::CommandContext(command));
    let conflicting = request
        .clone()
        .with_seat(tree.capture_presentation_seat(SeatId::PRIMARY));
    tree.with_input_origin(surface, SeatId::PRIMARY, |tree| {
        assert_eq!(
            tree.open_presentation(conflicting),
            Err(TreeError::InvalidLayer)
        );
        tree.open_presentation(request).unwrap();
    });
    assert_eq!(
        tree.layer_command_context(panel, command_seat)
            .unwrap()
            .seat(),
        command_seat
    );
}

#[test]
fn reconciliation_separates_reference_changes_from_opener_and_seat_changes() {
    use fret_core::behaviors::{FloatingSpec, PlacementStatus};
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let a = child(&mut tree, surface, [10., 15., 20., 10.]);
    let b = child(&mut tree, surface, [80., 25., 20., 10.]);
    let root = child(&mut tree, surface, [0., 0., 18., 12.]);
    let seat = tree.capture_presentation_seat(SeatId(1));
    let other = tree.capture_presentation_seat(SeatId(2));
    let request = |owner, target, seat| {
        let layer = Layer::new(root, LayerKind::Popover).with(|layer| {
            layer.anchor = Some(owner);
            // The typed reference must supersede even a cyclic shorthand target.
            layer.placement_target = Some(PlacementTarget::Anchor(root));
        });
        OpenPresentation::surface(surface, layer)
            .with_seat(seat)
            .with_floating(FloatingSpec::new(
                PlacementTarget::Anchor(target),
                AnchorPlacement::BottomStart,
            ))
    };
    let id = tree.open_presentation(request(a, a, seat)).unwrap();
    tree.layout(pass(surface));
    let before = tree.layer_placement(root).unwrap();
    assert_eq!(tree.reconcile_presentation(id, request(a, b, seat)), Ok(id));
    assert_eq!(tree.placement_status(root), Some(PlacementStatus::Pending));
    assert_eq!(tree.layer_logical_opener(root), tree.occupant_id(a));
    assert_eq!(
        tree.presentation_layer(id).unwrap().placement_target,
        Some(PlacementTarget::Anchor(b))
    );
    tree.layout(pass(surface));
    let placed = tree.layer_placement(root).unwrap();
    assert_eq!(placed.target, PlacementTarget::Anchor(b));
    assert_ne!(placed.bounds, before.bounds);
    assert_eq!(tree.reconcile_presentation(id, request(a, b, seat)), Ok(id));
    assert_eq!(tree.layer_placement(root), Some(placed));
    assert!(
        tree.reconcile_presentation(id, request(a, root, seat))
            .is_err()
    );
    assert_eq!(tree.layer_placement(root), Some(placed));
    let replaced = tree
        .reconcile_presentation(id, request(b, b, seat))
        .unwrap();
    assert_ne!(id, replaced);
    assert_eq!(tree.layer_logical_opener(root), tree.occupant_id(b));
    let rotated = tree
        .reconcile_presentation(replaced, request(b, b, other))
        .unwrap();
    assert_ne!(replaced, rotated);
    assert_eq!(tree.presentation_seat(root), Some(other.stamp()));
    for stale in [id, replaced] {
        assert!(
            tree.reconcile_presentation(stale, request(a, a, seat))
                .is_err()
        );
        assert!(
            tree.update_presentation(stale, PresentationUpdate::default())
                .is_err()
        );
        assert!(!tree.close_presentation(stale));
    }
    assert_eq!(tree.opening_id(root), Some(rotated));
}

#[test]
fn reconciliation_keeps_the_consumed_command_and_leaves_the_next_invocation_queued() {
    for portal in [false, true] {
        let mut tree = UiTree::new();
        let surface = surface(&mut tree);
        let invoker = child(&mut tree, surface, [10., 10., 20., 12.]);
        let anchor = child(&mut tree, surface, [60., 10., 20., 12.]);
        let root = child(&mut tree, surface, [0., 0., 50., 20.]);
        tree.layout(pass(surface));
        let seat = SeatId::PRIMARY;
        let command = Arc::new(
            tree.capture_command_context(surface, seat, Some(invoker))
                .unwrap(),
        );
        let next = Arc::new(
            tree.capture_command_context(surface, seat, Some(anchor))
                .unwrap(),
        );
        let layer = Layer::new(root, LayerKind::Popover).with(|layer| layer.anchor = Some(anchor));
        let request = if portal {
            overlay(&tree, host(&tree, surface, surface), layer)
        } else {
            OpenPresentation::surface(surface, layer)
        };
        assert!(tree.set_next_layer_command_context(root, command.clone()));
        let id = tree.open_presentation(request.clone()).unwrap();
        assert!(tree.queued_layer_command_context(root).is_none());
        let retained = tree.layer_command_context(root, seat).unwrap().clone();
        assert_eq!(retained.target(), invoker);
        assert!(tree.set_next_layer_command_context(root, next.clone()));
        assert_eq!(tree.reconcile_presentation(id, request.clone()), Ok(id));
        assert_eq!(tree.layer_logical_opener(root), tree.occupant_id(invoker));
        assert!(Arc::ptr_eq(
            tree.layer_command_context(root, seat).unwrap(),
            &retained
        ));
        assert!(Arc::ptr_eq(
            tree.queued_layer_command_context(root).unwrap(),
            &next
        ));
        assert!(tree.clear_next_command_opener(root));
        let explicit = request
            .clone()
            .with_source(PresentationSource::CommandContext(command));
        let replaced = tree.reconcile_presentation(id, explicit).unwrap();
        assert_ne!(replaced, id);
        let cleared = tree.reconcile_presentation(replaced, request).unwrap();
        assert_ne!(cleared, replaced);
        assert_eq!(tree.layer_logical_opener(root), tree.occupant_id(anchor));
    }
}

#[test]
fn reconciliation_outside_dispatch_keeps_the_implicit_input_seat() {
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let root = child(&mut tree, surface, [0., 0., 50., 20.]);
    let seat = SeatId(7);
    let request = OpenPresentation::surface(surface, Layer::new(root, LayerKind::Popover));
    let id = tree
        .with_input_origin(surface, seat, |tree| {
            tree.open_presentation(request.clone())
        })
        .unwrap();
    tree.layout(pass(surface));
    assert_eq!(tree.reconcile_presentation(id, request.clone()), Ok(id));
    assert_eq!(
        tree.presentation_seat(root),
        Some(tree.capture_presentation_seat(seat).stamp())
    );
    let other = tree
        .with_input_origin(surface, SeatId::PRIMARY, |tree| {
            tree.reconcile_presentation(id, request)
        })
        .unwrap();
    assert_ne!(id, other);
    assert_eq!(tree.presentation_seat(root).unwrap().seat, SeatId::PRIMARY);
}
