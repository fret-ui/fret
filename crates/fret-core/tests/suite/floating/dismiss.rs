use std::sync::Arc;

use fret_core::behaviors::{
    DismissReason, Layer, LayerKind, OpenPresentation, PlacementStatus, PresentationUpdate,
};
use fret_core::input::PointerPhase;
use fret_core::{
    ActiveInputDevice, CommitPolicy, EditMode, InputEvent, KeyCode, KeyStroke, PathId,
    PointerButton, PointerId, SeatId, Transform2d, UiAction, UiTree, UiValue, WriteBinding,
};

use super::fixtures::{
    child, floating, floating_layer, managed, move_node, pass, receipt, surface,
};

fn write_on_change(path: u32) -> WriteBinding {
    WriteBinding {
        path: PathId(path),
        commit: CommitPolicy::Change,
    }
}

fn dismissed_open_paths(tree: &mut UiTree) -> Vec<PathId> {
    tree.drain_actions()
        .filter_map(|action| match action {
            UiAction::SetPath {
                path,
                mode: EditMode::Absolute(UiValue::Bool(false)),
                ..
            } => Some(path),
            _ => None,
        })
        .collect()
}

#[test]
fn held_outside_press_cannot_cross_dismissal_policy_revisions() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let popup = child(&mut tree, root, [25.0, 25.0, 30.0, 30.0]);
    let opening = tree
        .open_presentation(OpenPresentation::surface(
            root,
            managed(popup, LayerKind::Popover),
        ))
        .unwrap();
    tree.layout(pass(root));
    let point = [150.0, 130.0];
    let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
    let up = PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point);
    let _ = tree.dispatch_surface_pointer(root, down.clone(), Default::default());
    assert!(tree.has_pending_outside_press(popup));
    let revision = tree.layer_dismissal_revision(popup).unwrap();
    for allowed in [false, true] {
        tree.update_presentation(
            opening,
            PresentationUpdate {
                dismiss_on_backdrop: Some(allowed),
                ..Default::default()
            },
        )
        .unwrap();
    }
    assert_ne!(tree.layer_dismissal_revision(popup), Some(revision));
    assert!(!tree.has_pending_outside_press(popup));
    let _ = tree.dispatch_surface_pointer(root, up.clone(), Default::default());
    assert!(!tree.has_pending_dismiss_attempt(popup));
    assert!(tree.drain_dismiss_attempts().next().is_none());
    for event in [down, up] {
        let _ = tree.dispatch_surface_pointer(root, event, Default::default());
    }
    assert!(tree.has_pending_dismiss_attempt(popup));
    assert_eq!(tree.drain_dismiss_attempts().next().unwrap().root, popup);
}

#[test]
fn menu_blur_receipts_are_revoked_when_the_only_authorizing_submenu_changes() {
    #[derive(Clone, Copy, Debug)]
    enum Revoke {
        Disable,
        Close,
        Exit,
        FreezeAncestor,
        Replace,
    }

    for revoke in [
        Revoke::Disable,
        Revoke::Close,
        Revoke::Exit,
        Revoke::FreezeAncestor,
        Revoke::Replace,
    ] {
        for delivered in [false, true] {
            let mut tree = UiTree::new();
            let root = surface(&mut tree);
            let menu = child(&mut tree, root, [0.0, 0.0, 55.0, 90.0]);
            let branch = child(&mut tree, menu, [60.0, 0.0, 50.0, 60.0]);
            let submenu = child(&mut tree, branch, [0.0, 0.0, 50.0, 60.0]);
            let parent = tree
                .open_presentation(OpenPresentation::surface(
                    root,
                    managed(menu, LayerKind::Menu),
                ))
                .unwrap();
            let mut request = OpenPresentation::surface(
                root,
                Layer::new(submenu, LayerKind::Menu).with(|layer| layer.dismiss_on_blur = true),
            );
            request.parent_opening = Some(parent);
            let member = tree.open_presentation(request.clone()).unwrap();
            tree.layout(pass(root));
            assert!(
                tree.dispatch(root, InputEvent::WindowFocus(false), Default::default())
                    .consumed
            );
            assert!(tree.has_pending_dismiss_attempt(menu), "{revoke:?}");
            let attempt = delivered.then(|| {
                let attempt = tree.drain_dismiss_attempts().next().unwrap();
                assert_eq!((attempt.root, attempt.reason), (menu, DismissReason::Blur));
                attempt
            });
            let disable = PresentationUpdate {
                dismiss_on_blur: Some(false),
                ..Default::default()
            };
            let mut snapshot = None;
            let replacement = match revoke {
                Revoke::Disable => {
                    tree.update_presentation(member, disable).unwrap();
                    Some(member)
                }
                Revoke::Close => {
                    assert!(tree.close_presentation(member));
                    None
                }
                Revoke::Exit => {
                    tree.set_exit_transition(submenu, true);
                    assert!(tree.retire_presentation(member));
                    None
                }
                Revoke::FreezeAncestor => {
                    assert!(tree.reserve_exit_snapshots(1));
                    snapshot = Some(tree.begin_exit_snapshot(branch, 1).unwrap());
                    assert!(tree.layers().contains(submenu));
                    assert_eq!(tree.opening_id(submenu), None);
                    None
                }
                Revoke::Replace => {
                    let mut next = request.clone();
                    next.layer.dismiss_on_blur = false;
                    Some(tree.replace_presentation(member, next).unwrap())
                }
            };
            assert!(!tree.has_pending_dismiss_attempt(menu), "{revoke:?}");
            if let Some(replacement) = replacement {
                tree.update_presentation(
                    replacement,
                    PresentationUpdate {
                        dismiss_on_blur: Some(true),
                        ..Default::default()
                    },
                )
                .unwrap();
            } else if matches!(revoke, Revoke::Exit) {
                tree.cancel_exit(submenu);
                assert!(tree.opening_id(submenu).is_some());
            } else if let Some(snapshot) = snapshot {
                assert!(tree.cancel_exit_snapshot(snapshot));
                assert_eq!(tree.opening_id(submenu), Some(member));
            } else {
                tree.open_presentation(request).unwrap();
            }
            assert!(!tree.has_pending_dismiss_attempt(menu), "{revoke:?}");
            assert!(tree.drain_dismiss_attempts().next().is_none(), "{revoke:?}");
            if let Some(attempt) = attempt {
                assert!(!tree.is_current_dismiss_attempt(attempt));
                assert!(!tree.resolve_dismiss_attempt(attempt, true));
            }
            assert_eq!(tree.opening_id(menu), Some(parent));
            let _ = tree.dispatch(root, InputEvent::WindowFocus(true), Default::default());
            let _ = tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
            let fresh = tree.drain_dismiss_attempts().next().unwrap();
            assert_eq!((fresh.root, fresh.reason), (menu, DismissReason::Blur));
        }
    }
}

#[test]
fn dismissal_does_not_write_to_a_recycled_binding_owner() {
    for recycle in [false, true] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let target = child(&mut tree, root, [0.0, 0.0, 20.0, 20.0]);
        let popup = child(&mut tree, root, [35.0, 35.0, 50.0, 50.0]);
        let bind = |tree: &mut UiTree, path| {
            tree.set_write_bindings(
                target,
                &[(
                    "open".into(),
                    WriteBinding {
                        path,
                        commit: CommitPolicy::Change,
                    },
                )],
            );
        };
        bind(&mut tree, PathId(7));
        let layer = managed(popup, LayerKind::Popover)
            .with(|layer| layer.dismiss_open_target = Some(target));
        tree.open_presentation(OpenPresentation::surface(root, layer))
            .unwrap();
        let attempt = receipt(&mut tree, root, SeatId::PRIMARY);
        if recycle {
            let owner = tree.occupant_id(target).unwrap();
            tree.retire_occupant(target).unwrap();
            assert!(!owner.is_live_in(&tree));
            bind(&mut tree, PathId(8));
        }
        assert!(tree.resolve_dismiss_attempt(attempt, true));
        let writes: Vec<_> = tree
            .drain_actions()
            .filter_map(|action| match action {
                UiAction::SetPath {
                    path,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                } => Some(path),
                _ => None,
            })
            .collect();
        assert_eq!(
            writes.as_slice(),
            if recycle { &[][..] } else { &[PathId(7)] }
        );
    }
}

#[test]
fn dismissal_does_not_write_to_a_rebound_open_path_on_the_same_occupant() {
    for mode in ["rebind", "aba_rebind", "clear_and_rebind", "noop_same"] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let target = child(&mut tree, root, [0.0, 0.0, 20.0, 20.0]);
        let popup = child(&mut tree, root, [35.0, 35.0, 50.0, 50.0]);
        let bind = |tree: &mut UiTree, path| {
            tree.set_write_bindings(
                target,
                &[(
                    "open".into(),
                    WriteBinding {
                        path,
                        commit: CommitPolicy::Change,
                    },
                )],
            );
        };
        bind(&mut tree, PathId(7));
        let owner = tree.occupant_id(target).unwrap();
        let layer = managed(popup, LayerKind::Popover)
            .with(|layer| layer.dismiss_open_target = Some(target));
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
            .unwrap();
        let attempt = receipt(&mut tree, root, SeatId::PRIMARY);
        match mode {
            "rebind" => bind(&mut tree, PathId(8)),
            "aba_rebind" => {
                bind(&mut tree, PathId(8));
                bind(&mut tree, PathId(7));
            }
            "clear_and_rebind" => {
                tree.set_write_bindings(target, &[]);
                bind(&mut tree, PathId(7));
            }
            "noop_same" => bind(&mut tree, PathId(7)),
            _ => unreachable!(),
        }
        assert_eq!(tree.occupant_id(target), Some(owner));
        assert!(tree.resolve_dismiss_attempt(attempt, true));
        let writes: Vec<_> = tree
            .drain_actions()
            .filter_map(|action| match action {
                UiAction::SetPath {
                    path,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                } => Some(path),
                _ => None,
            })
            .collect();
        assert_eq!(
            writes,
            if mode == "noop_same" {
                &[PathId(7)][..]
            } else {
                &[][..]
            },
            "unexpected dismissal writes for mode={mode}"
        );
    }
}

#[test]
fn default_dismissal_writes_only_the_open_binding_captured_on_the_layer_root() {
    for (initial, replacements, expected) in [
        (Some(7), &[][..], &[PathId(7)][..]),
        (Some(7), &[Some(8)][..], &[][..]),
        (Some(7), &[Some(8), Some(7)][..], &[][..]),
        (Some(7), &[None, Some(7)][..], &[][..]),
        (None, &[Some(8)][..], &[][..]),
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let popup = child(&mut tree, root, [35.0, 35.0, 50.0, 50.0]);
        let bind = |tree: &mut UiTree, path: Option<u32>| {
            let binding = path.map(|path| ("open".into(), write_on_change(path)));
            tree.set_write_bindings(popup, binding.as_slice());
        };
        bind(&mut tree, initial);
        let layer = managed(popup, LayerKind::Popover);
        assert_eq!(layer.dismiss_open_target, None);
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
            .unwrap();
        let attempt = receipt(&mut tree, root, SeatId::PRIMARY);

        for &path in replacements {
            bind(&mut tree, path);
        }
        assert!(tree.resolve_dismiss_attempt(attempt, true));
        assert_eq!(tree.opening_id(popup), None);
        assert_eq!(
            dismissed_open_paths(&mut tree),
            expected,
            "initial={initial:?}, replacements={replacements:?}"
        );
    }
}

#[test]
fn a_fresh_receipt_can_write_to_an_open_binding_adopted_with_its_layer() {
    for (rebound, update, expected) in [
        (false, false, &[PathId(7)][..]),
        (true, false, &[][..]),
        (true, true, &[PathId(8)][..]),
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let mount = child(&mut tree, root, [0.0, 0.0, 150.0, 120.0]);
        let target = child(&mut tree, mount, [10.0, 10.0, 20.0, 20.0]);
        let popup = child(&mut tree, mount, [35.0, 35.0, 50.0, 50.0]);
        tree.set_write_bindings(target, &[("open".into(), write_on_change(7))]);
        let opening = tree
            .open_presentation(OpenPresentation::surface(
                root,
                managed(popup, LayerKind::Popover)
                    .with(|layer| layer.dismiss_open_target = Some(target)),
            ))
            .unwrap();
        let old = receipt(&mut tree, root, SeatId::PRIMARY);
        if rebound {
            tree.set_write_bindings(target, &[("open".into(), write_on_change(8))]);
        }

        let lifetime = Arc::new(());
        tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 1, 0)
            .unwrap();
        assert_eq!(tree.opening_id(popup), Some(opening));
        assert!(!tree.is_current_dismiss_attempt(old));
        assert!(!tree.resolve_dismiss_attempt(old, true));
        if update {
            tree.update_presentation(
                opening,
                PresentationUpdate {
                    dismiss_open_target: Some(Some(target)),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        tree.layout(pass(root));
        assert!(tree.set_focus_in(root, popup));
        let fresh = receipt(&mut tree, root, SeatId::PRIMARY);
        assert!(tree.resolve_dismiss_attempt(fresh, true));
        assert_eq!(dismissed_open_paths(&mut tree), expected);
    }
}

#[test]
fn unrelated_binding_edits_and_reordering_preserve_dismissal_authority() {
    for (value_changed, reordered) in [(true, false), (false, true)] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let target = child(&mut tree, root, [0.0, 0.0, 20.0, 20.0]);
        let popup = child(&mut tree, root, [35.0, 35.0, 50.0, 50.0]);
        let mut bindings = [
            ("open".into(), write_on_change(7)),
            ("value".into(), write_on_change(1)),
        ];
        tree.set_write_bindings(target, &bindings);
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            managed(popup, LayerKind::Popover)
                .with(|layer| layer.dismiss_open_target = Some(target)),
        ))
        .unwrap();
        let attempt = receipt(&mut tree, root, SeatId::PRIMARY);
        if value_changed {
            bindings[1].1 = write_on_change(2);
        }
        if reordered {
            bindings.swap(0, 1);
        }
        tree.set_write_bindings(target, &bindings);

        assert!(tree.resolve_dismiss_attempt(attempt, true));
        assert_eq!(
            dismissed_open_paths(&mut tree),
            [PathId(7)],
            "changed={value_changed}, reordered={reordered}"
        );
    }
}

#[test]
fn sibling_modal_takeover_revokes_controller_authority_without_a_receipt() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let lower = child(&mut tree, root, [20.0, 20.0, 50.0, 50.0]);
    let upper = child(&mut tree, root, [80.0, 60.0, 50.0, 50.0]);
    let opening = tree
        .open_presentation(OpenPresentation::surface(
            root,
            managed(lower, LayerKind::Popover),
        ))
        .unwrap();
    let revision = tree.layer_dismissal_revision(lower).unwrap();
    assert!(!tree.has_pending_dismiss_attempt(lower));

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        managed(upper, LayerKind::Modal),
    ))
    .unwrap();
    assert!(tree.layer_dismissal_blocked(root, lower));
    assert!(tree.layer_dismissal_revision(lower).unwrap() > revision);
    assert!(tree.close_layer(upper));
    assert!(!tree.layer_dismissal_blocked(root, lower));
    assert_eq!(tree.opening_id(lower), Some(opening));
    assert!(tree.layer_dismissal_revision(lower).unwrap() > revision);
    assert!(tree.drain_dismiss_attempts().next().is_none());
}

#[test]
fn a_sibling_modal_permanently_revokes_delivered_and_queued_dismissal_receipts() {
    for (kind, delivered) in [
        (LayerKind::Modal, false),
        (LayerKind::Modal, true),
        (LayerKind::Popover, false),
        (LayerKind::Popover, true),
    ] {
        let mut tree = UiTree::new();
        let root = surface(&mut tree);
        let lower = child(&mut tree, root, [20.0, 20.0, 50.0, 50.0]);
        let upper = child(&mut tree, root, [60.0, 60.0, 50.0, 50.0]);
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            managed(lower, kind),
        ))
        .unwrap();
        assert!(
            tree.dispatch(
                root,
                InputEvent::Cancel {
                    seat: SeatId::PRIMARY,
                    device: ActiveInputDevice::Gamepad
                },
                Default::default()
            )
            .consumed
        );
        let attempt = delivered.then(|| tree.drain_dismiss_attempts().next().unwrap());
        assert!(tree.has_pending_dismiss_attempt(lower));
        let revision = tree.layer_dismissal_revision(lower);
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            managed(upper, LayerKind::Modal),
        ))
        .unwrap();
        assert!(!tree.has_pending_dismiss_attempt(lower));
        if let Some(attempt) = attempt {
            assert!(!tree.is_current_dismiss_attempt(attempt));
        }
        assert!(tree.close_layer(upper));
        assert_ne!(tree.layer_dismissal_revision(lower), revision);
        assert!(tree.drain_dismiss_attempts().next().is_none());
        if let Some(attempt) = attempt {
            assert!(!tree.is_current_dismiss_attempt(attempt));
            assert!(!tree.resolve_dismiss_attempt(attempt, true));
        }
        assert!(tree.opening_id(lower).is_some());
        let fresh = receipt(&mut tree, root, SeatId::PRIMARY);
        assert_eq!(fresh.root, lower);
        assert!(tree.resolve_dismiss_attempt(fresh, true));
    }
}

#[test]
fn an_escape_receipt_stays_revoked_when_a_menu_recovers_its_projection() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let anchor = child(&mut tree, root, [100.0, 60.0, 20.0, 20.0]);
    let menu = child(&mut tree, root, [0.0, 0.0, 40.0, 32.0]);
    let opening = tree
        .open_presentation(floating_layer(
            root,
            managed(menu, LayerKind::Menu),
            floating(anchor),
        ))
        .unwrap();
    tree.layout(pass(root));
    assert!(tree.layer_placement(menu).is_some());
    let escape = KeyStroke::logical(KeyCode::Escape, Default::default());
    let press = |tree: &mut UiTree| {
        assert!(
            tree.dispatch(
                root,
                InputEvent::KeyDown {
                    stroke: escape.clone(),
                    repeat: false
                },
                Default::default(),
            )
            .consumed
        );
        let attempt = tree.drain_dismiss_attempts().next().unwrap();
        assert_eq!(
            (attempt.root, attempt.reason),
            (menu, DismissReason::Escape)
        );
        attempt
    };
    let old = press(&mut tree);
    assert!(tree.is_current_dismiss_attempt(old));
    let _ = tree.dispatch(
        root,
        InputEvent::KeyUp {
            stroke: escape.clone(),
        },
        Default::default(),
    );

    tree.node_mut(anchor)
        .unwrap()
        .set_transform(Transform2d {
            translate_z: 120.0,
            perspective: 100.0,
            ..Default::default()
        })
        .unwrap();
    tree.layout(pass(root));
    assert_eq!(
        tree.placement_status(menu),
        Some(PlacementStatus::Unprojectable)
    );
    assert_eq!(tree.opening_id(menu), Some(opening));
    assert!(!tree.is_current_dismiss_attempt(old));

    move_node(&mut tree, anchor, [0.0; 2]);
    tree.layout(pass(root));
    assert!(tree.layer_placement(menu).is_some());
    assert!(!tree.is_current_dismiss_attempt(old));
    assert!(!tree.resolve_dismiss_attempt(old, true));
    assert_eq!(tree.opening_id(menu), Some(opening));
    let fresh = press(&mut tree);
    assert!(tree.is_current_dismiss_attempt(fresh));
    assert!(tree.resolve_dismiss_attempt(fresh, true));
}

#[test]
fn interior_non_focusable_pointer_blur_does_not_dismiss_focus_outside() {
    use fret_core::FocusMode;

    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let outside = child(&mut tree, root, [140.0, 120.0, 40.0, 40.0]);
    let popup = child(&mut tree, root, [20.0, 20.0, 100.0, 80.0]);
    let input = child(&mut tree, popup, [4.0, 4.0, 40.0, 20.0]);
    let handle = child(&mut tree, popup, [4.0, 32.0, 40.0, 20.0]);
    for non_focusable in [root, outside, popup, handle] {
        let mut style = tree.style(non_focusable).unwrap().clone();
        style.focus_mode = FocusMode::None;
        tree.node_mut(non_focusable)
            .unwrap()
            .set_style(style)
            .unwrap();
    }
    tree.set_control_activation(input, true);
    let mut layer = Layer::new(popup, LayerKind::Popover);
    layer.dismiss_on_backdrop = false;
    layer.dismiss_on_focus_outside = true;
    layer.managed_dismissal = true;
    let opening = tree
        .open_presentation(OpenPresentation::surface(root, layer))
        .unwrap();
    tree.layout(pass(root));

    assert!(tree.set_focus_in(root, input));
    assert_eq!(tree.focused(), Some(input));

    // Clicking a non-focusable interior element blurs the focused input without leaving the layer.
    let handle_point = [34.0, 62.0];
    assert_eq!(tree.hit_test(root, handle_point), Some(handle));
    let _ = tree.dispatch_surface_pointer(
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, handle_point),
        Default::default(),
    );
    let _ = tree.dispatch_surface_pointer(
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, handle_point),
        Default::default(),
    );
    assert_eq!(tree.focused(), None);
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert!(tree.drain_dismiss_attempts().next().is_none());

    // Clicking a non-focusable element outside the layer still triggers FocusOutside when backdrop
    // dismissal is disabled.
    assert!(tree.set_focus_in(root, input));
    let outside_point = [160.0, 140.0];
    assert_eq!(tree.hit_test(root, outside_point), Some(outside));
    let _ = tree.dispatch_surface_pointer(
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, outside_point),
        Default::default(),
    );
    let attempt = tree.drain_dismiss_attempts().next().unwrap();
    assert_eq!(
        (attempt.root, attempt.reason),
        (popup, DismissReason::FocusOutside)
    );
    assert!(tree.resolve_dismiss_attempt(attempt, false));

    // Clearing focus programmatically still triggers FocusOutside.
    assert!(tree.set_focus_in(root, input));
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    let attempt = tree.drain_dismiss_attempts().next().unwrap();
    assert_eq!(
        (attempt.root, attempt.reason),
        (popup, DismissReason::FocusOutside)
    );
    assert!(tree.resolve_dismiss_attempt(attempt, true));
}
