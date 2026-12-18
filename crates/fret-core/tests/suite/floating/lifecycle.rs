use std::sync::Arc;

use fret_core::behaviors::{
    Animation, KeyframeTrack, Layer, LayerKind, MotionProperty, OpenPresentation, OpeningId,
    PlacementSize, PlacementStatus, PresentationDestination, PresentationSource,
    PresentationUpdate,
};
use fret_core::layout::AnchorPlacement;
use fret_core::semantics::SemanticsFlags;
use fret_core::{ActionId, PseudoState, ScopeExtent, SeatId, TreeError, UiAction, UiTree, UiValue};
use fret_render::Color;

use super::fixtures::{
    anchor_spec, child, floating, host, managed, move_node, overlay, paint_fills, pass, receipt,
    snapshot, surface,
};

#[test]
fn named_exit_tracks_finish_together_at_the_last_timeline() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let popup = child(&mut tree, root, [10.0, 10.0, 40.0, 30.0]);
    let animation = |property, end, duration| {
        Arc::new(Animation {
            duration,
            tracks: vec![
                KeyframeTrack::new(
                    property,
                    vec![(0.0, UiValue::F64(1.0)), (1.0, UiValue::F64(end))],
                )
                .unwrap(),
            ],
            ..Animation::default()
        })
    };
    tree.set_exit_animation(popup, Some(animation(MotionProperty::Opacity, 0.8, 0.50)));
    tree.set_named_exit_animation(
        popup,
        "fade",
        Some(animation(MotionProperty::Opacity, 0.0, 0.10)),
    );
    tree.set_named_exit_animation(
        popup,
        "slide",
        Some(animation(MotionProperty::TranslateX, 18.0, 0.18)),
    );
    tree.set_exit_animation(popup, None);
    assert!(tree.can_retain_exit(popup));
    tree.set_event_actions(
        popup,
        &[(fret_core::EventKind::AnimationEnd, ActionId(123))],
    );
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover),
    ))
    .unwrap();
    tree.layout(pass(root));
    assert!(tree.retire_layer(popup));
    let _ = tree.tick_animations(0.05);
    let opacity = tree.motion_sample(popup, MotionProperty::Opacity).unwrap()[0];
    let translate = tree
        .motion_sample(popup, MotionProperty::TranslateX)
        .unwrap()[0];
    assert!((opacity - 0.5).abs() < 0.001);
    assert!((translate - 5.0).abs() < 0.001);
    let _ = tree.tick_animations(0.06);
    assert!(tree.animation_running(popup));
    assert!(tree.layers().contains(popup));
    assert_eq!(
        tree.motion_sample(popup, MotionProperty::Opacity).unwrap()[0],
        0.0
    );
    assert!(!tree.drain_actions().any(|action| matches!(
        action,
        UiAction::Trigger {
            action: ActionId(123),
            ..
        }
    )));
    let _ = tree.tick_animations(0.08);
    assert!(!tree.layers().contains(popup));
    assert!(!tree.animation_running(popup));
    assert_eq!(
        tree.drain_actions()
            .filter(|action| matches!(
                action,
                UiAction::Trigger {
                    action: ActionId(123),
                    ..
                }
            ))
            .count(),
        1
    );
    tree.clear_exit_animations(popup);
    assert!(!tree.can_retain_exit(popup));
}

#[test]
fn parent_exit_retires_a_mixed_layer_chain_and_keeps_its_exit_paint() {
    for tooltip_already_exiting in [false, true] {
        for reopen in [false, true] {
            let mut tree = UiTree::new();
            let surface = surface(&mut tree);
            let outside = child(&mut tree, surface, [180.0, 120.0, 30.0, 30.0]);
            let modal = child(&mut tree, surface, [10.0, 10.0, 100.0, 95.0]);
            let select = child(&mut tree, modal, [0.0, 0.0, 40.0, 30.0]);
            let option = child(&mut tree, select, [5.0, 5.0, 15.0, 15.0]);
            let tooltip = child(&mut tree, surface, [0.0, 0.0, 24.0, 20.0]);
            tree.node_mut(tooltip)
                .unwrap()
                .edit_style(|style| style.background = Color::WHITE)
                .unwrap();
            assert!(tree.set_focus_in(surface, outside));
            let modal_layer = managed(modal, LayerKind::Modal);
            let select_layer = managed(select, LayerKind::Popover).with(|layer| {
                layer.parent_layer = Some(modal);
                layer.anchor = Some(modal);
            });
            let tip_layer = Layer::new(tooltip, LayerKind::Tooltip).with(|layer| {
                layer.parent_layer = Some(select);
                layer.anchor = Some(option);
            });
            tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                surface,
                modal_layer,
            ))
            .unwrap();
            tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                surface,
                select_layer,
            ))
            .unwrap();
            tree.layout(pass(surface));
            let host = host(&tree, surface, surface);
            let open_tip = |tree: &mut UiTree| {
                let mut request = overlay(tree, host, tip_layer);
                request.floating = Some(floating(option));
                tree.open_presentation(request).unwrap()
            };
            let tip_opening = open_tip(&mut tree);
            tree.layout(pass(surface));
            for (id, duration) in [(modal, 0.10), (select, 0.18), (tooltip, 0.30)] {
                tree.set_exit_animation(
                    id,
                    Some(Arc::new(Animation {
                        duration,
                        ..Animation::default()
                    })),
                );
            }
            assert!(tree.set_focus_in(surface, option));
            let context = tree
                .capture_command_context(surface, SeatId::PRIMARY, Some(option))
                .unwrap();
            let attempt = receipt(&mut tree, surface, SeatId::PRIMARY);
            assert_eq!(attempt.root, select);
            if tooltip_already_exiting {
                assert!(tree.retire_presentation(tip_opening));
                let _ = tree.tick_animations(0.04);
            }
            let tooltip_epoch = tree.transition_epoch(tooltip);
            let bounds = tree.bounds(tooltip).unwrap();
            assert!(tree.retire_layer(modal));
            for id in [modal, select, tooltip] {
                assert!(tree.layers().contains(id));
                assert!(tree.pseudo_state(id).contains(PseudoState::EXITING));
                assert!(tree.opening_id(id).is_none());
                assert!(tree.semantic_flags(id).contains(SemanticsFlags::HIDDEN));
            }
            if tooltip_already_exiting {
                assert_eq!(tree.transition_epoch(tooltip), tooltip_epoch);
            }
            assert!(!context.is_valid_in(&tree));
            assert!(!tree.resolve_dismiss_attempt(attempt, true));
            assert_eq!(tree.focused(), Some(outside));
            tree.layout(pass(surface));
            assert_eq!(tree.exit_snapshot_bounds(tooltip), Some(bounds));
            assert_eq!(paint_fills(&tree, surface, Color::WHITE), 1);
            if reopen {
                tree.cancel_exit(modal);
                for id in [select, tooltip] {
                    assert!(!tree.layers().contains(id));
                    assert!(!tree.animation_running(id));
                    assert!(tree.exit_snapshot_bounds(id).is_none());
                }
                tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    surface,
                    select_layer,
                ))
                .unwrap();
                let reopened_tip = open_tip(&mut tree);
                assert_ne!(reopened_tip, tip_opening);
                let _ = tree.tick_animations(0.40);
                assert_eq!(tree.opening_id(tooltip), Some(reopened_tip));
                assert!(tree.exit_snapshot_bounds(tooltip).is_none());
            } else {
                let _ = tree.tick_animations(0.11);
                assert!(!tree.layers().contains(modal));
                assert!(tree.layers().contains(select));
                assert!(tree.layers().contains(tooltip));
                let _ = tree.tick_animations(0.08);
                assert!(!tree.layers().contains(select));
                assert!(tree.layers().contains(tooltip));
                assert_eq!(paint_fills(&tree, surface, Color::WHITE), 1);
                let _ = tree.tick_animations(0.12);
                assert!(!tree.layers().contains(tooltip));
                assert!(tree.exit_snapshot_bounds(tooltip).is_none());
            }
        }
    }
}

#[test]
fn cancel_exit_restores_declarative_anchor_and_revokes_old_receipts() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = child(&mut tree, root, [0.0, 0.0, 140.0, 90.0]);
    let opener = child(&mut tree, panel, [30.0, 15.0, 16.0, 20.0]);
    let popup = child(&mut tree, panel, [0.0, 0.0, 25.0, 10.0]);
    let host = host(&tree, root, panel);
    let seat = SeatId(3);
    assert!(tree.set_focus_for_seat(root, seat, opener));
    let stamp = tree.capture_presentation_seat(seat);
    let mut request =
        OpenPresentation::portal_overlay(host, managed(popup, LayerKind::Popover), stamp);
    request.floating = Some(floating(opener));
    request.source = PresentationSource::Anchor(opener);
    let first = tree.open_presentation(request).unwrap();
    tree.layout(pass(root));
    let initial = tree.layer_placement(popup).unwrap();
    assert_eq!(tree.focused_for_seat(seat), Some(opener));
    assert!(tree.set_focus_for_seat(root, seat, popup));
    let attempt = receipt(&mut tree, root, seat);
    assert_eq!(attempt.root, popup);
    tree.set_exit_animation(popup, Some(Arc::new(Animation::default())));
    assert!(tree.retire_layer(popup));
    assert!(tree.pseudo_state(popup).contains(PseudoState::EXITING));
    assert!(tree.opening_id(popup).is_none());
    assert_eq!(
        tree.update_presentation(first, PresentationUpdate::default()),
        Err(TreeError::InvalidLayer)
    );
    tree.cancel_exit(popup);
    let reopened = tree.opening_id(popup).unwrap();
    assert_ne!(reopened.generation(), first.generation());
    assert_eq!(
        tree.presentation_destination(popup),
        Some(PresentationDestination::PortalOverlayPlane { host, seat: stamp })
    );
    assert_eq!(tree.layer_logical_opener(popup), tree.occupant_id(opener));
    assert!(!tree.has_pending_dismiss_attempt(popup));
    assert!(!tree.resolve_dismiss_attempt(attempt, true));
    tree.layout(pass(root));
    assert_eq!(tree.layer_placement(popup), Some(initial));
    move_node(&mut tree, opener, [5.0, 10.0]);
    tree.layout(pass(root));
    assert_eq!(
        tree.visual_bounds(popup),
        Some(initial.bounds.translated([5.0, 10.0]))
    );
}

#[test]
fn cancelling_before_layout_revokes_exit_ticket_and_reuses_its_slot() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let branch = child(&mut tree, root, [20.0, 20.0, 40.0, 40.0]);
    assert!(tree.reserve_exit_snapshots(1));

    let first = tree.begin_exit_snapshot(branch, 1).unwrap();
    assert_eq!(tree.exit_snapshot_bounds(branch), None);
    assert!(tree.cancel_exit_snapshot(first));
    let second = tree.begin_exit_snapshot(branch, 2);
    let stale_accepted = tree.set_exit_snapshot_remaining_tracks(first, 0);
    tree.begin_frame();
    assert!(tree.kind(branch).is_some());
    assert!(!stale_accepted);

    let second = second.expect("cancellation frees the only slot before the next frame");
    assert_ne!(second, first);
    assert!(!tree.cancel_exit_snapshot(first));
    assert!(tree.set_exit_snapshot_remaining_tracks(second, 1));
    tree.begin_frame();
    assert!(tree.kind(branch).is_some());
    assert!(tree.set_exit_snapshot_remaining_tracks(second, 0));
    tree.begin_frame();
    assert!(tree.kind(branch).is_none());
}

#[test]
fn a_new_opening_can_revoke_its_own_exit_snapshot() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let popup = child(&mut tree, root, [20.0, 20.0, 40.0, 40.0]);
    tree.layout(pass(root));
    assert!(tree.reserve_exit_snapshots(1));
    let exit = tree.begin_exit_snapshot(popup, 1).unwrap();
    let opening = tree
        .open_presentation(OpenPresentation::surface(
            root,
            Layer::new(popup, LayerKind::Popover),
        ))
        .unwrap();
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert!(!tree.is_exiting_snapshot(popup));
    assert!(!tree.cancel_exit_snapshot(exit));
}

#[derive(Clone, Copy, Debug)]
enum ModelOpening {
    Closed,
    Live { id: OpeningId, parent: bool },
    Exiting { old: OpeningId, parent: bool },
}

#[test]
fn seeded_lifecycle_keeps_openings_scopes_and_placement_consistent() {
    let mut tree = UiTree::new();
    let surface = surface(&mut tree);
    let mount = child(&mut tree, surface, [0.0, 0.0, 150.0, 140.0]);
    let anchor = child(&mut tree, mount, [15.0, 20.0, 25.0, 15.0]);
    let parent = child(&mut tree, mount, [0.0, 90.0, 120.0, 30.0]);
    let lifetime = Arc::new(());
    tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 5, 2)
        .unwrap();
    let parent_id = tree
        .open_presentation(OpenPresentation::surface(
            surface,
            Layer::new(parent, LayerKind::Persistent),
        ))
        .unwrap();
    let host = host(&tree, surface, mount);
    let spawn = |tree: &mut UiTree| {
        let node = child(tree, mount, [0.0, 0.0, 12.0, 8.0]);
        tree.set_exit_animation(node, Some(Arc::new(Animation::default())));
        tree.park_layer(node).unwrap();
        node
    };
    let mut nodes = std::array::from_fn::<_, 4, _>(|_| spawn(&mut tree));
    let mut model = [ModelOpening::Closed; 4];
    let mut last = [None; 4];
    let mut saw = [false; 8];
    let mut seed = 0x3ab7_0fb3_u32;
    for step in 0..384 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let i = (seed as usize >> 8) % nodes.len();
        let operation = seed as usize % saw.len();
        let root = nodes[i];
        let parented = seed & 0x8000 != 0;
        let mut request = overlay(&tree, host, Layer::new(root, LayerKind::Popover));
        request.floating = Some(floating(anchor));
        request.parent_opening = parented.then_some(parent_id);
        match (operation, model[i]) {
            (0, ModelOpening::Closed) => {
                let id = tree.open_presentation(request).unwrap();
                assert_ne!(Some(id), last[i]);
                model[i] = ModelOpening::Live {
                    id,
                    parent: parented,
                };
                last[i] = Some(id);
            }
            (1, ModelOpening::Live { id, .. }) => tree
                .update_presentation(
                    id,
                    PresentationUpdate {
                        placement_size: Some(PlacementSize::empty()),
                        scrim_opacity: Some(if parented { 0.4 } else { 0.9 }),
                        ..Default::default()
                    },
                )
                .unwrap(),
            (2, ModelOpening::Live { id, .. }) => {
                let next = tree.replace_presentation(id, request).unwrap();
                assert_ne!(next, id);
                model[i] = ModelOpening::Live {
                    id: next,
                    parent: parented,
                };
                last[i] = Some(next);
            }
            (3, ModelOpening::Live { id, parent }) => {
                assert!(tree.retire_layer(root));
                model[i] = ModelOpening::Exiting { old: id, parent };
            }
            (4, ModelOpening::Exiting { old, parent }) => {
                tree.cancel_exit(root);
                let id = tree.opening_id(root).unwrap();
                assert_ne!(id, old);
                model[i] = ModelOpening::Live { id, parent };
                last[i] = Some(id);
            }
            (5, ModelOpening::Live { .. }) => {
                let side = if parented {
                    AnchorPlacement::TopEnd
                } else {
                    AnchorPlacement::BottomStart
                };
                tree.set_anchor_placement(root, Some(anchor_spec(anchor, side)))
                    .unwrap();
            }
            (6, _) => {
                assert!(tree.remove_subtree(root));
                assert!(tree.opening_id(root).is_none());
                nodes[i] = spawn(&mut tree);
                model[i] = ModelOpening::Closed;
            }
            (7, _) => tree.layout(pass(surface)),
            _ => {
                if let Some(stale) =
                    last[i].filter(|_| !matches!(model[i], ModelOpening::Live { .. }))
                {
                    let before = snapshot(&tree);
                    assert_eq!(
                        tree.update_presentation(stale, PresentationUpdate::default()),
                        Err(TreeError::InvalidLayer)
                    );
                    assert_eq!(snapshot(&tree), before);
                }
            }
        }
        saw[operation] = true;
        let mut expected_children = 0;
        let mut expected_reservations = 1;
        for (i, &node) in nodes.iter().enumerate() {
            let record = tree.scope_tree().presentation_scope(node).unwrap();
            let state = model[i];
            let stale = match state {
                ModelOpening::Live { id, parent } => {
                    expected_children += usize::from(parent);
                    expected_reservations += 1;
                    assert_eq!(tree.opening_id(node), Some(id), "step {step}");
                    assert_eq!(record.opening_generation, id.generation());
                    assert_eq!(record.scope_extent, ScopeExtent::LocalPanel);
                    assert_eq!(record.mount_scope, Some(mount));
                    assert_eq!(tree.portal_host(node), Some(host));
                    assert_eq!(
                        tree.layers()
                            .paint_order()
                            .find(|layer| layer.root == node)
                            .unwrap()
                            .parent_layer,
                        parent.then_some(parent_id.root().node)
                    );
                    assert!(record.active);
                    let status = tree.placement_status(node).unwrap();
                    if operation == 7 {
                        assert!(
                            matches!(status, PlacementStatus::Placed(_)),
                            "step {step}: {status:?}"
                        );
                    } else {
                        assert_ne!(status, PlacementStatus::Unprojectable);
                    }
                    None
                }
                ModelOpening::Closed | ModelOpening::Exiting { .. } => {
                    expected_reservations +=
                        usize::from(matches!(state, ModelOpening::Exiting { .. }));
                    assert!(!record.active);
                    assert_eq!(tree.opening_id(node), None);
                    assert_eq!(tree.placement_status(node), None);
                    last[i]
                }
            };
            if let Some(stale) = stale {
                assert_eq!(
                    tree.update_presentation(stale, PresentationUpdate::default()),
                    Err(TreeError::InvalidLayer)
                );
            }
        }
        assert_eq!(
            tree.layers().open_child_layers(parent),
            expected_children,
            "step {step}"
        );
        assert_eq!(
            tree.check_mount_interaction_limits(mount, expected_reservations, 2),
            Ok(())
        );
        assert_eq!(
            tree.check_mount_interaction_limits(mount, expected_reservations - 1, 2),
            Err(TreeError::MountOverlayLimit(expected_reservations - 1))
        );
    }
    assert_eq!(saw, [true; 8]);
}

#[test]
fn reversing_exit_retains_each_seats_original_command_route_and_queued_opener() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let first = child(&mut tree, root, [0.0, 0.0, 10.0, 10.0]);
    let second = child(&mut tree, root, [20.0, 0.0, 10.0, 10.0]);
    let popup = child(&mut tree, root, [0.0, 20.0, 20.0, 20.0]);
    let seats = [SeatId::PRIMARY, SeatId(2)];
    for seat in seats {
        assert!(tree.set_focus_for_seat(root, seat, first));
    }
    let layer = Layer::new(popup, LayerKind::Popover);
    let original = tree
        .open_presentation(OpenPresentation::surface(root, layer))
        .unwrap();
    let old = tree.layer_command_context(popup, seats[0]).unwrap().clone();
    assert_eq!(old.target(), first);
    tree.set_exit_animation(popup, Some(Arc::new(Animation::default())));
    assert!(tree.retire_layer(popup));
    for seat in seats {
        assert!(tree.set_focus_for_seat(root, seat, second));
    }
    let queued = Arc::new(
        tree.capture_command_context(root, seats[0], Some(second))
            .unwrap(),
    );
    assert!(tree.set_next_layer_command_context(popup, Arc::clone(&queued)));
    let reopened = tree.reopen_presentation(original).unwrap();
    assert_ne!(original, reopened);
    assert!(!old.is_valid_in(&tree));
    for seat in seats {
        let context = tree.layer_command_context(popup, seat).unwrap();
        assert!(context.is_valid_in(&tree));
        assert_eq!(context.target(), first);
    }
    assert!(Arc::ptr_eq(
        tree.peek_next_layer_command_context(popup).unwrap(),
        &queued
    ));
    assert!(tree.close_presentation(reopened));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
        .unwrap();
    assert_eq!(
        tree.layer_command_context(popup, seats[0])
            .unwrap()
            .target(),
        second
    );
    assert!(tree.peek_next_layer_command_context(popup).is_none());
}
