use fret_core::input::CaptureRequest;
use fret_core::{
    ActionId, ChangeSource, EditMode, EditPhase, EventKind, FocusMode, InputDeviceId, InputEvent,
    NodeId, NodeKind, NodeStyle, PathId, PointerButton, PointerId, SeatId, UiAction, UiTree,
    UiValue,
    behaviors::FocusRecovery,
    input::{CommitPolicy, PointerCapture, PointerDispatchOptions, PointerPhase, WriteBinding},
};
use fret_render::Rect;

#[test]
fn raw_pointer_edit_cancels_the_captured_seat_transaction_once() {
    let primary = SeatId::PRIMARY;
    let secondary = SeatId(2);
    let device = InputDeviceId(42);
    let path = PathId(7);
    for blur in [false, true] {
        for (capture_first, source) in [
            (false, ChangeSource::Mouse),
            (true, ChangeSource::Mouse),
            (true, ChangeSource::Programmatic),
        ] {
            let mut tree = UiTree::new();
            let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
            let editor = tree
                .spawn_child(surface, NodeKind::Box, NodeStyle::default())
                .unwrap();
            tree.set_write_bindings(
                editor,
                &[(
                    "value".into(),
                    WriteBinding {
                        path,
                        commit: CommitPolicy::Session,
                    },
                )],
            );
            tree.set_pointer_device_seat(device, secondary);
            let edit = |tree: &mut UiTree, seat, phase, value| {
                tree.with_input_origin(surface, seat, |tree| {
                    tree.emit_path_edit(
                        editor,
                        path,
                        EditMode::Absolute(UiValue::I64(value)),
                        phase,
                        source,
                    );
                });
            };
            let capture = PointerCapture {
                id: PointerId::Mouse,
                button: PointerButton::Primary,
                target: editor,
                pointer_lock: false,
                cancel_on_escape: true,
            };
            let read = |tree: &mut UiTree, expected_seat, expected_phase, value| {
                let actions: Vec<_> = tree.drain_actions().collect();
                match actions.as_slice() {
                    [
                        UiAction::SetPath {
                            source,
                            path: actual_path,
                            phase,
                            seat,
                            surface: origin,
                            tx,
                            mode: EditMode::Absolute(UiValue::I64(actual)),
                            ..
                        },
                    ] => {
                        assert_eq!(
                            (*source, *actual_path, *seat),
                            (editor, path, expected_seat)
                        );
                        assert_eq!(
                            (*phase, origin.root, *actual),
                            (expected_phase, surface, value)
                        );
                        *tx
                    }
                    other => panic!(
                        "expected one {expected_phase:?} for {expected_seat:?}, got {other:?}"
                    ),
                }
            };
            edit(&mut tree, primary, EditPhase::Begin, 10);
            let primary_tx = read(&mut tree, primary, EditPhase::Begin, 10);
            if capture_first {
                assert!(tree.capture_pointer(CaptureRequest::edit(capture).with_device(device)));
            }
            edit(&mut tree, secondary, EditPhase::Begin, 20);
            let secondary_tx = read(&mut tree, secondary, EditPhase::Begin, 20);
            assert_ne!(primary_tx, secondary_tx);
            if !capture_first {
                assert!(tree.capture_pointer(CaptureRequest::edit(capture).with_device(device)));
            }

            for attempt in 0..2 {
                if blur {
                    let _ =
                        tree.dispatch(surface, InputEvent::WindowFocus(false), Default::default());
                } else {
                    tree.retire_input_seat(secondary);
                }
                assert_eq!(tree.pointer_capture_for_device(device, capture.id), None);
                if attempt == 0 {
                    assert_eq!(
                        read(&mut tree, secondary, EditPhase::Cancel, 20),
                        secondary_tx
                    );
                } else {
                    assert!(tree.pending_actions().is_empty());
                }
            }
            let _ = tree.dispatch(surface, InputEvent::WindowFocus(true), Default::default());
            tree.set_pointer_device_seat(device, secondary);
            edit(&mut tree, primary, EditPhase::Commit, 11);
            assert_eq!(read(&mut tree, primary, EditPhase::Commit, 11), primary_tx);
            edit(&mut tree, secondary, EditPhase::Begin, 21);
            let next = read(&mut tree, secondary, EditPhase::Begin, 21);
            assert_ne!(next, secondary_tx);
            edit(&mut tree, secondary, EditPhase::Commit, 22);
            assert_eq!(read(&mut tree, secondary, EditPhase::Commit, 22), next);
        }
    }
}

#[test]
fn blur_cancels_only_the_edit_from_the_dispatching_mouse_on_a_shared_seat() {
    let seat = SeatId(2);
    let mice = [InputDeviceId(41), InputDeviceId(42)];
    for (editor_index, cancel_other) in [(0, false), (1, false), (0, true), (1, true)] {
        let editing_mouse = mice[editor_index];
        let mut tree = UiTree::new();
        let (surface, editor) = target_on_surface(&mut tree);
        let path = PathId(7);
        let pointer = PointerId::Mouse;
        tree.set_write_bindings(
            editor,
            &[(
                "value".into(),
                WriteBinding {
                    path,
                    commit: CommitPolicy::Session,
                },
            )],
        );
        let capture = PointerCapture {
            id: pointer,
            button: PointerButton::Primary,
            target: editor,
            pointer_lock: false,
            cancel_on_escape: true,
        };
        for device in mice {
            tree.set_pointer_device_seat(device, seat);
            assert!(tree.capture_pointer(CaptureRequest::edit(capture).with_device(device)));
        }
        assert_eq!(tree.pointer_captures().count(), 2);
        tree.with_pointer_input_origin(surface, seat, editing_mouse, pointer, |tree| {
            for (phase, value) in [(EditPhase::Begin, 10), (EditPhase::Live, 20)] {
                tree.emit_path_edit(
                    editor,
                    path,
                    EditMode::Absolute(UiValue::I64(value)),
                    phase,
                    ChangeSource::Mouse,
                );
            }
        });
        let actions: Vec<_> = tree.drain_actions().collect();
        let [
            UiAction::SetPath {
                phase: EditPhase::Begin,
                tx,
                ..
            },
            UiAction::SetPath {
                phase: EditPhase::Live,
                tx: live_tx,
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("expected Begin and Live from the editing mouse, got {actions:?}");
        };
        assert_eq!(tx, live_tx);

        if cancel_other {
            let _ = tree.dispatch_with_pointer_options(
                surface,
                InputEvent::PointerCancel { id: pointer },
                Default::default(),
                PointerDispatchOptions {
                    device: Some(mice[1 - editor_index]),
                    ..Default::default()
                },
            );
            assert!(tree.pending_actions().is_empty());
            assert_eq!(
                tree.pointer_capture_for_device(editing_mouse, pointer),
                Some(capture)
            );
        }
        let _ = tree.dispatch(surface, InputEvent::WindowFocus(false), Default::default());
        assert_eq!(tree.pointer_captures().count(), 0);
        let cancelled: Vec<_> = tree.drain_actions().collect();
        assert!(
            matches!(cancelled.as_slice(), [UiAction::SetPath {
            source,
            path: cancelled_path,
            seat: cancelled_seat,
            surface: origin,
            tx: cancelled_tx,
            mode: EditMode::Absolute(UiValue::I64(10)),
            phase: EditPhase::Cancel,
            ..
        }] if (*source, *cancelled_path, *cancelled_seat, origin.root, cancelled_tx)
            == (editor, path, seat, surface, tx)),
            "{cancelled:?}"
        );
        tree.cancel_path_edits(editor);
        assert!(tree.pending_actions().is_empty());
    }
}

#[test]
fn effective_focus_revocation_recovers_both_seats() {
    for controller_override in [false, true] {
        let mut tree = UiTree::new();
        let (surface, target) = target_on_surface(&mut tree);
        let fallback = tree
            .spawn_child(
                surface,
                NodeKind::Box,
                NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
            )
            .unwrap();
        tree.set_focus_recovery(
            target,
            FocusRecovery {
                target: Some(fallback),
            },
        );
        if controller_override {
            tree.set_control_focus_mode(target, Some(FocusMode::All));
        } else {
            tree.node_mut(target)
                .unwrap()
                .edit_style(|style| style.focus_mode = FocusMode::All)
                .unwrap();
        }
        let seats = [SeatId::PRIMARY, SeatId(2)];
        for seat in seats {
            assert!(tree.set_focus_for_seat(surface, seat, target));
        }
        if controller_override {
            let _ = tree
                .node_mut(target)
                .unwrap()
                .apply_property("focusable", &UiValue::Bool(false));
            assert_eq!(tree.focus_mode(target), FocusMode::All);
            for seat in seats {
                assert_eq!(tree.focused_for_seat(seat), Some(target));
            }
            tree.set_control_focus_mode(target, None);
        } else {
            tree.node_mut(target)
                .unwrap()
                .edit_style(|style| style.focus_mode = FocusMode::None)
                .unwrap();
        }
        assert_eq!(tree.focus_mode(target), FocusMode::None);
        for seat in seats {
            assert_eq!(tree.focused_for_seat(seat), Some(fallback));
            assert!(!tree.set_focus_for_seat(surface, seat, target));
        }
    }
}

#[test]
fn revoking_only_the_parent_focus_policy_recovers_to_its_focusable_child() {
    let mut tree = UiTree::new();
    let (surface, parent) = target_on_surface(&mut tree);
    let child = tree
        .spawn_child(
            parent,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_focus_recovery(
        parent,
        FocusRecovery {
            target: Some(child),
        },
    );
    tree.set_control_focus_mode(parent, Some(FocusMode::All));
    let seat = SeatId(2);
    assert!(tree.set_focus_for_seat(surface, seat, parent));
    tree.set_control_focus_mode(parent, None);
    assert_eq!(tree.focus_mode(parent), FocusMode::None);
    assert_eq!(tree.focused_for_seat(seat), Some(child));
}

#[test]
fn authored_click_focus_replaces_a_controller_override_without_blurring_the_editor() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editor = tree
        .spawn_child(
            surface,
            NodeKind::Text("saved".into()),
            NodeStyle::default(),
        )
        .unwrap();
    let next = tree
        .spawn_child(
            surface,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_text_input(editor, Some(Default::default()));
    tree.set_write_bindings(
        editor,
        &[(
            "value".into(),
            WriteBinding {
                path: PathId(7),
                commit: CommitPolicy::Blur,
            },
        )],
    );
    assert_eq!(tree.focus_mode(editor), FocusMode::None);
    tree.set_control_focus_mode(editor, Some(FocusMode::All));
    assert!(tree.set_focus_in(surface, editor));
    assert!(tree.set_text_selection_utf16(editor, [5, 5]));
    assert!(
        tree.dispatch(
            surface,
            InputEvent::TextCommit("+draft".into()),
            Default::default()
        )
        .consumed
    );
    assert!(tree.is_text_editing(editor));
    assert!(tree.pending_actions().is_empty());

    tree.node_mut(editor)
        .unwrap()
        .edit_style(|style| style.focus_mode = FocusMode::Click)
        .unwrap();
    assert_eq!(tree.focus_mode(editor), FocusMode::Click);
    assert_eq!(tree.focused(), Some(editor));
    assert!(tree.is_text_editing(editor));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "saved+draft");
    assert!(tree.pending_actions().is_empty());

    assert!(tree.set_focus_in(surface, next));
    assert!(matches!(tree.pending_actions(), [UiAction::SetPath {
        source, phase: EditPhase::Commit, mode: EditMode::Absolute(value), ..
    }] if *source == editor && value.as_str() == Some("saved+draft")));
}

#[test]
fn an_implicit_press_only_grants_one_exclusive_lease() {
    let mut tree = UiTree::new();
    let (surface, target) = target_on_surface(&mut tree);
    let device = InputDeviceId(42);
    let pointer = PointerId::Mouse;
    let button = PointerButton::Primary;
    tree.set_click_action(target, Some(ActionId(1)));
    let _ = tree.dispatch_with_pointer_options(
        surface,
        PointerPhase::Down(button).at(pointer, [12.0; 2]),
        Default::default(),
        PointerDispatchOptions {
            device: Some(device),
            ..Default::default()
        },
    );
    let press = tree.pointer_capture_for_device(device, pointer).unwrap();
    assert_eq!(press.target, target);
    assert_eq!(
        tree.controller_capture_token_for_device(device, pointer),
        None
    );
    let token = tree.lease_pointer_press(device, press).unwrap();
    assert_eq!(tree.lease_pointer_press(device, press), None);
    assert_eq!(
        tree.controller_capture_token_for_device(device, pointer),
        Some(token)
    );
    assert!(tree.release_pointer_capture_for_device(device, pointer, target));
    let _ = tree.dispatch_with_pointer_options(
        surface,
        PointerPhase::Up(button).at(pointer, [12.0; 2]),
        Default::default(),
        PointerDispatchOptions {
            device: Some(device),
            ..Default::default()
        },
    );
    assert!(tree.pending_actions().is_empty());
    assert_eq!(tree.pointer_captures().count(), 0);
}

#[test]
fn explicit_context_menu_point_does_not_publish_during_exit() {
    let mut tree = UiTree::new();
    let (surface, parent) = target_on_surface(&mut tree);
    let target = tree
        .spawn_child(parent, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.set_event_actions(target, &[(EventKind::ContextMenu, ActionId(9))]);
    let point = Some([12.0; 2]);
    let invoke = |tree: &mut UiTree| {
        tree.with_input_origin(surface, SeatId(2), |tree| {
            tree.trigger_context_menu(target, ChangeSource::Programmatic, point)
        })
    };
    tree.set_exit_transition(parent, true);
    assert!(tree.start_exit(parent));
    assert!(tree.is_exiting_snapshot(target));
    let revision = tree.context_menu_publication_revision();
    assert!(!invoke(&mut tree));
    assert_eq!(tree.context_menu_publication_revision(), revision);
    assert_eq!(tree.context_menu_revision(surface, target), None);
    assert_eq!(tree.context_menu_point(surface, target), None);
    assert!(tree.pending_actions().is_empty());
    assert!(tree.take_authored_events().is_empty());

    tree.append_child(surface, target).unwrap();
    assert!(!tree.is_exiting_snapshot(target));
    assert!(invoke(&mut tree));
    assert_eq!(tree.context_menu_publication_revision(), revision + 1);
    assert_eq!(tree.context_menu_point(surface, target), point);
    assert!(matches!(
        tree.drain_actions().collect::<Vec<_>>().as_slice(),
        [UiAction::Trigger { source, action: ActionId(9), seat: SeatId(2), .. }] if *source == target
    ));
}

#[test]
fn explicit_context_menu_point_is_rejected_on_a_synchronously_parked_layer() {
    use fret_core::behaviors::{Layer, LayerKind};

    let mut tree = UiTree::new();
    let (surface, root) = target_on_surface(&mut tree);
    let target = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    tree.set_event_actions(target, &[(EventKind::ContextMenu, ActionId(9))]);
    let layer = Layer::new(root, LayerKind::Popover);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    assert!(tree.retire_layer(root));
    assert!(tree.opening_id(root).is_none());
    assert!(!tree.is_exiting_snapshot(target));
    assert!(tree.kind(target).is_some());
    let revision = tree.context_menu_publication_revision();
    let invoke = |tree: &mut UiTree| {
        tree.with_input_origin(surface, SeatId(2), |tree| {
            tree.trigger_context_menu(target, ChangeSource::Programmatic, Some([12.0; 2]))
        })
    };
    assert!(!invoke(&mut tree));
    assert_eq!(tree.context_menu_publication_revision(), revision);
    assert!(tree.pending_actions().is_empty());
    assert!(tree.take_authored_events().is_empty());

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    assert!(invoke(&mut tree));
    assert_eq!(tree.context_menu_publication_revision(), revision + 1);
    assert!(
        matches!(tree.pending_actions(), [UiAction::Trigger { source, action: ActionId(9), seat: SeatId(2), .. }]
        if *source == target)
    );
}

#[test]
fn repeated_open_close_and_removal_reclaims_interaction_state() {
    use fret_core::{
        GestureCollector, OwnerStamp, WakeDemand, WakeReason,
        behaviors::{Layer, LayerKind},
    };

    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(surface)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 100.0, 100.0))
        .unwrap();
    let seat = SeatId(2);
    let editor_device = InputDeviceId(41);
    let gesture_device = InputDeviceId(42);
    tree.set_pointer_device_seat(editor_device, seat);
    tree.set_pointer_device_seat(gesture_device, seat);
    let touch = PointerId::Touch(1);
    let button = PointerButton::Primary;
    let path = PathId(7);
    let mut now = 0;
    let mut previous_gesture = None;
    let dismiss = |tree: &mut UiTree| {
        for phase in [PointerPhase::Down(button), PointerPhase::Up(button)] {
            let _ = tree.dispatch(
                surface,
                phase.at(PointerId::Mouse, [80.0; 2]),
                Default::default(),
            );
        }
    };

    for cycle in 0..100 {
        let popup = tree.spawn(NodeKind::Box, NodeStyle::default());
        let editor = tree
            .spawn_child(popup, NodeKind::Box, NodeStyle::default())
            .unwrap();
        for node in [popup, editor] {
            tree.node_mut(node)
                .unwrap()
                .set_bounds(Rect::new(0.0, 0.0, 40.0, 40.0))
                .unwrap();
        }
        tree.set_click_action(editor, Some(ActionId(1)));
        tree.set_write_bindings(
            editor,
            &[(
                "value".into(),
                WriteBinding {
                    path,
                    commit: CommitPolicy::Session,
                },
            )],
        );
        tree.set_exit_transition(popup, true);
        let layer = Layer::new(popup, LayerKind::Modal).with(|layer| {
            layer.managed_dismissal = true;
            layer.dismiss_on_backdrop = true;
        });
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface, layer,
        ))
        .unwrap();
        let old_opening = tree.opening_id(popup).unwrap();
        let owner = tree.occupant_id(editor).unwrap();
        let mut collect = |collector: &mut GestureCollector<'_>| {
            collector
                .register_hold(
                    OwnerStamp {
                        node: editor,
                        occupant: owner.epoch,
                        registration_gen: 1,
                    },
                    2,
                    500,
                    8.0,
                )
                .unwrap();
        };
        let response = tree.dispatch_with_pointer_options(
            surface,
            PointerPhase::Down(button).at(touch, [12.0; 2]),
            Default::default(),
            PointerDispatchOptions {
                device: Some(gesture_device),
                collect_gestures: Some(&mut collect),
            },
        );
        assert_eq!(response.target, Some(editor));
        let gesture = tree
            .pointer_gesture_for_device(surface, gesture_device, touch, button)
            .unwrap();
        let key = tree.gesture_arena().sequence(gesture).unwrap().key;
        assert_eq!(tree.gesture_arena().active_id(key), Some(gesture));
        if let Some(previous) = previous_gesture.replace(gesture) {
            assert!(
                tree.gesture_arena().sequence(previous).is_none(),
                "cycle {cycle} must reuse the idle arena slot"
            );
        }
        assert!(tree.next_gesture_deadline().is_some());
        tree.with_input_origin(surface, seat, |tree| {
            tree.emit_path_edit(
                editor,
                path,
                EditMode::Absolute(UiValue::I64(cycle)),
                EditPhase::Begin,
                ChangeSource::Mouse,
            );
        });
        let [
            UiAction::SetPath {
                tx,
                phase: EditPhase::Begin,
                ..
            },
        ]: [_; 1] = tree.drain_actions().collect::<Vec<_>>().try_into().unwrap()
        else {
            panic!("cycle {cycle} must begin one edit");
        };
        assert!(
            tree.capture_pointer(
                CaptureRequest::edit(PointerCapture {
                    id: PointerId::Mouse,
                    button,
                    target: editor,
                    pointer_lock: false,
                    cancel_on_escape: true,
                })
                .with_device(editor_device)
            )
        );
        assert_eq!(tree.pointer_captures().count(), 2);
        let lease = tree.acquire_wake_lease(
            surface,
            Some(owner),
            WakeReason::Custom("cycle"),
            WakeDemand::ContinuousFrame,
        );

        dismiss(&mut tree);
        assert!(tree.has_pending_dismiss_attempt(popup));
        let [attempt]: [_; 1] = tree
            .drain_dismiss_attempts()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(tree.resolve_dismiss_attempt(attempt, true));
        assert!(tree.is_exiting_snapshot(editor));
        assert_eq!(tree.gesture_arena().active_id(key), None);
        assert_eq!(tree.pointer_captures().count(), 0);
        assert!(
            matches!(tree.drain_actions().collect::<Vec<_>>().as_slice(),
            [UiAction::SetPath { phase: EditPhase::Cancel, seat: cancelled_seat, tx: cancelled_tx, .. }]
            if (*cancelled_seat, *cancelled_tx) == (seat, tx))
        );
        tree.cancel_path_edits(editor);
        assert!(tree.pending_actions().is_empty());

        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface, layer,
        ))
        .unwrap();
        assert_ne!(tree.opening_id(popup).unwrap(), old_opening);
        assert!(!tree.is_exiting_snapshot(editor));
        assert!(!tree.resolve_dismiss_attempt(attempt, true));
        dismiss(&mut tree);
        assert!(tree.has_pending_dismiss_attempt(popup));
        assert!(tree.remove_subtree(popup));
        tree.request_anim_frame(surface);
        settle_until_parked(&mut tree, surface, &mut now);

        assert_eq!(tree.len(), 1, "cycle {cycle}");
        assert_eq!(tree.layers().paint_order().count(), 0);
        assert!(!tree.has_active_animations());
        assert_eq!(tree.pointer_captures().count(), 0);
        assert_eq!(tree.next_gesture_deadline(), None);
        assert_eq!(tree.wake_leases(surface).count(), 0);
        assert!(!tree.release_wake_lease(lease));
        assert!(!tree.has_pending_dismiss_attempt(popup));
        assert!(tree.drain_dismiss_attempts().next().is_none());
        assert!(!tree.has_input_output());
        now += 1_000_000_000;
        let _ = tree.advance_gestures(now);
        assert_eq!(
            tree.surface_wake_demand(surface, now).demand,
            WakeDemand::Parked
        );
    }
}

fn settle_until_parked(tree: &mut UiTree, surface: NodeId, now: &mut u64) {
    use fret_core::WakeDemand;

    for _ in 0..64 {
        let next = match tree.surface_wake_demand(surface, *now).demand {
            WakeDemand::Parked => return,
            WakeDemand::OneShotDeadline { deadline_ns } => deadline_ns.max(*now),
            WakeDemand::ContinuousFrame => *now + 16_000_000,
        };
        let elapsed = std::time::Duration::from_nanos(next - *now);
        *now = next;
        let _ = tree.admit_anim_frame_requests(surface);
        let _ = tree.tick_animations(elapsed.as_secs_f32());
        let _ = tree.advance_keymap_clock(elapsed);
        let _ = tree.advance_gestures(next);
    }
    panic!(
        "surface did not settle: {:?}",
        tree.surface_wake_snapshot(surface, *now)
    );
}

fn target_on_surface(tree: &mut UiTree) -> (NodeId, NodeId) {
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let target = tree
        .spawn_child(surface, NodeKind::Box, NodeStyle::default())
        .unwrap();
    for node in [surface, target] {
        tree.node_mut(node)
            .unwrap()
            .set_bounds(Rect::new(0.0, 0.0, 50.0, 50.0))
            .unwrap();
    }
    (surface, target)
}
