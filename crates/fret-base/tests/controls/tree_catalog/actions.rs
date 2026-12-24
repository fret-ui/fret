use super::*;

#[test]
fn raw_tree_shoulders_emit_one_drop_for_the_requesting_seat() {
    let seat = SeatId(2);
    for (button, target, zone) in [
        (KeyCode::GamepadL1, "a", "before"),
        (KeyCode::GamepadR1, "c", "after"),
    ] {
        for disabled in [true, false] {
            let mut scene = Scene::from_source(&with_drop_action(SCENE));
            scene.set_rows(["a", "b", "c"].map(|key| {
                let mut row = TreeRow::new(key, key);
                row.disabled = disabled && key == target;
                row
            }));
            scene.install_skin(4, Some(DragKindId(7)));
            assert!(
                scene
                    .tree
                    .set_focus_for_seat(scene.mount.root(), seat, scene.root)
            );
            let direction = if target == "a" && disabled {
                NavDirection::Up
            } else {
                NavDirection::Down
            };
            scene.dispatch(InputEvent::Navigate {
                seat,
                direction,
                device: fret_core::ActiveInputDevice::Gamepad,
            });
            let _ = scene.store.publish_frame(&mut scene.tree, []).unwrap();
            for (pressed, repeat) in [(false, false), (true, true), (true, false)] {
                let response = scene.dispatch(InputEvent::GamepadButton {
                    seat,
                    button: button.clone(),
                    pressed,
                    repeat,
                });
                assert_eq!(response.seat, seat);
                let actions = scene
                    .store
                    .publish_frame(&mut scene.tree, [])
                    .unwrap()
                    .into_actions()
                    .collect::<Vec<_>>();
                if !pressed || repeat || disabled {
                    assert!(actions.is_empty(), "{actions:?}");
                } else {
                    assert!(response.consumed);
                    assert!(
                        matches!(actions.as_slice(), [UiAction::Trigger { seat: owner, source_kind: ChangeSource::Gamepad, payload: Some(value), .. }]
                        if *owner == seat && value.as_object().is_some_and(|fields|
                            fields["target"].as_str() == Some(target) && fields["zone"].as_str() == Some(zone)
                            && fields["sources"].as_list().unwrap() == [UiValue::from("b")])),
                        "{actions:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn drop_zones_reject_cycles_and_expand_after_a_caller_clocked_dwell() {
    let source = with_drop_action(SCENE);
    let mut scene = Scene::from_source(&source);
    let mut moving = TreeRow::new("moving", "Moving");
    moving.expanded = true;
    scene.set_rows([
        moving,
        child("nested", "Nested", "moving"),
        TreeRow::new("target", "Target"),
        child("hidden", "Hidden", "target"),
    ]);
    scene.install_skin(4, Some(DragKindId(7)));
    let source = scene.view().row_node("moving").unwrap();
    let descendant = scene.view().row_node("nested").unwrap();
    let target = scene.view().row_node("target").unwrap();
    let position = |node, fraction| {
        let bounds = scene.tree.bounds(node).unwrap();
        [bounds.x + 120.0, bounds.y + bounds.height * fraction]
    };
    let start = position(source, 0.5);
    let cycle = position(descendant, 0.5);
    let before = position(target, 0.1);
    let after = position(target, 0.9);
    let inside = position(target, 0.5);
    let event = |point| InputEvent::PointerMove {
        id: PointerId::Mouse,
        point,
        delta: [0.0, 20.0],
    };
    let _ = scene.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: start,
        button: PointerButton::Primary,
    });
    let _ = scene.dispatch(event(cycle));
    assert!(scene.tree.drag_session().is_some());
    assert_eq!(scene.tree.drag_over(), None);
    let _ = scene.dispatch(event(before));
    assert_eq!(scene.tree.drag_over(), Some((target, DropZone::Before)));
    let _ = scene.dispatch(event(after));
    assert_eq!(scene.tree.drag_over(), Some((target, DropZone::After)));
    let _ = scene.dispatch(event(inside));
    assert_eq!(scene.tree.drag_over(), Some((target, DropZone::Inside)));
    scene.runtime.advance(
        &mut scene.tree,
        &mut scene.store,
        1,
        Duration::from_millis(499),
    );
    assert!(scene.view().row_info("hidden").is_none());
    scene.runtime.advance(
        &mut scene.tree,
        &mut scene.store,
        2,
        Duration::from_millis(1),
    );
    assert!(scene.view().row_info("hidden").is_some());
    scene.layout();
    let _ = scene.dispatch(InputEvent::PointerUp {
        id: PointerId::Mouse,
        point: inside,
        button: PointerButton::Primary,
    });
    let actions = scene
        .store
        .publish_frame(&mut scene.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(actions.iter().any(|action| matches!(
        action, UiAction::DragDrop { source: Some(from), target: to, zone: DropZone::Inside, payload, .. }
            if *from == source && *to == target && payload.text.as_deref() == Some("moving")
    )));
    assert!(actions.iter().any(|action| matches!(
        action, UiAction::Trigger { action, payload: Some(value), .. }
            if scene.store.action_interner().resolve(*action) == Some("move_rows")
                && value.as_object().is_some_and(|fields| fields["target"].as_str() == Some("target")
                    && fields["sources"].as_list().is_some_and(|keys| keys == [UiValue::from("moving")])
                    && fields["zone"].as_str() == Some("inside"))
    )));

    assert!(
        scene
            .runtime
            .set_tree_row_expanded(&mut scene.tree, &mut scene.store, scene.id, "target", false,)
            .unwrap()
    );
    scene.layout();
    let token = scene.view().slot_token(&"target".into()).unwrap();
    let _ = scene.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: start,
        button: PointerButton::Primary,
    });
    let _ = scene.dispatch(event(inside));
    assert_eq!(scene.tree.drag_over(), Some((target, DropZone::Inside)));
    scene.runtime.advance(
        &mut scene.tree,
        &mut scene.store,
        3,
        Duration::from_millis(499),
    );
    let moving = scene.view().row("moving").unwrap().clone();
    scene.set_rows([
        moving,
        child("nested", "Nested", "moving"),
        TreeRow::new("replacement", "Replacement"),
        child("replacement-child", "Hidden", "replacement"),
    ]);
    assert_eq!(scene.view().row_node("replacement"), Some(target));
    assert!(!scene.view().accepts_slot_token(token));
    scene.runtime.advance(
        &mut scene.tree,
        &mut scene.store,
        4,
        Duration::from_millis(1),
    );
    assert!(scene.view().row_info("replacement-child").is_none());
    let _ = scene.dispatch(InputEvent::PointerUp {
        id: PointerId::Mouse,
        point: inside,
        button: PointerButton::Primary,
    });
    let actions = scene
        .store
        .publish_frame(&mut scene.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(
        matches!(actions.as_slice(), [UiAction::DragCancel { source: node, .. }] if *node == source)
    );
}

#[test]
fn tree_drop_veto_precedes_core_authored_events_and_cues() {
    for disabled_member in [false, true] {
        let kind = DragKindId(7);
        let source = SCENE
            .replace("@fret(1)", "@fret(1)\nextern selection: List<String>\naction row_dropped()")
            .replace(
                "row_height: 20",
                "row_height: 20, row_template: \"HerbariumSlip\", row_capacity: 5, row_overscan: 0, drag_kind: 7, selection_mode: \"multiple\", value <=> selection",
            )
            + &row_template_body().replace(
                "as export part item {",
                "as export part item {\n        on drop => emit row_dropped()",
            );
        let mut scene = Scene::from_source(&source);
        let mut branch = TreeRow::new("branch", "Branch");
        branch.expanded = true;
        scene.set_rows([
            branch,
            child("nested", "Nested", "branch"),
            TreeRow::new("peer", "Peer"),
            TreeRow::new("target", "Target"),
        ]);
        scene.layout();
        scene.refresh();
        bind_selection(&mut scene, &["branch", "peer"]);
        let branch = scene.view().row_node("branch").unwrap();
        let peer = scene.view().row_node("peer").unwrap();
        let target = scene.view().row_node("target").unwrap();
        let destination = if disabled_member {
            target
        } else {
            scene.view().row_node("nested").unwrap()
        };
        let center = |node| {
            let rect = scene.tree.bounds(node).unwrap();
            [rect.x + 110.0, rect.y + rect.height / 2.0]
        };
        let (start, hover, release) = (center(peer), center(target), center(destination));
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        scene.dispatch(InputEvent::PointerDown {
            id,
            button,
            point: start,
        });
        scene.dispatch(InputEvent::PointerMove {
            id,
            point: hover,
            delta: [0.0, 20.0],
        });
        assert_eq!(scene.tree.drag_over(), Some((target, DropZone::Inside)));
        assert_eq!(
            scene.tree.drag_session().unwrap().payload().handles.len(),
            2
        );
        if disabled_member {
            scene
                .tree
                .set_pseudo_state(branch, fret_core::PseudoState::DISABLED, true);
        } else {
            // Another transfer or the host can also register this physical target.
            scene
                .tree
                .set_drop_target(destination, Some(DropTarget::new(kind)));
        }
        scene.tree.set_cue_capacity(4);
        scene.tree.set_cue(
            destination,
            CueTrigger::Drop,
            Some(CueSpec {
                cue: CueId("drop".into()),
                haptic: Default::default(),
                param: None,
            }),
        );
        let _ = scene.tree.dispatch(
            scene.mount.root(),
            InputEvent::PointerUp {
                id,
                button,
                point: release,
            },
            Default::default(),
        );
        assert!(scene.tree.drain_cues().next().is_none());
        let actions = scene
            .store
            .publish_frame(&mut scene.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        assert!(
            matches!(actions.as_slice(), [UiAction::DragCancel { source, .. }] if *source == peer),
            "{actions:?}"
        );
    }
}

#[test]
fn authored_tree_actions_report_activation_expansion_and_delete() {
    let source = with_delete_action(SCENE)
        .replace("row_height: 20", "row_height: 20, activate_on_click: true")
        .replace("@fret(1)", "@fret(1)\naction choose(String)\naction expand_branch(key: String, expanded: Bool)")
        .replace("Ledger &ledger {", "Ledger &ledger {\n        on activate(key) => emit choose(key)\n        on expand(key: row, expanded: expanded) => emit expand_branch(key: row, expanded: expanded)");
    let mut scene = Scene::from_source(&source);
    scene.set_rows([
        TreeRow::new("forest", "Forest"),
        child("oak", "Oak", "forest"),
    ]);
    scene.install_skin(4, None);
    let row = scene.view().row_node("forest").unwrap();
    let bounds = scene.tree.bounds(row).unwrap();
    let point = [bounds.x + 65.0, bounds.y + bounds.height * 0.5];
    let _ = scene.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        point,
        button: PointerButton::Primary,
    });
    let _ = scene.dispatch(InputEvent::PointerUp {
        id: PointerId::Mouse,
        point,
        button: PointerButton::Primary,
    });
    let expand = SemanticActionRequest::new(&scene.tree, row, SemanticsActions::EXPAND, None);
    assert!(
        scene
            .runtime
            .dispatch_semantic(
                &mut scene.tree,
                &mut scene.store,
                scene.mount.root(),
                SeatId::PRIMARY,
                expand
            )
            .is_some()
    );
    assert!(scene.key(KeyCode::Delete).consumed);
    let actions = scene
        .store
        .publish_frame(&mut scene.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let payload = |name| {
        actions
            .iter()
            .find_map(|action| match action {
                UiAction::Trigger {
                    action, payload, ..
                } if scene.store.action_interner().resolve(*action) == Some(name) => {
                    payload.as_ref()
                }
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(payload("choose").as_str(), Some("forest"));
    let fields = payload("expand_branch").as_object().unwrap();
    assert_eq!(fields["key"].as_str(), Some("forest"));
    assert_eq!(fields["expanded"], UiValue::Bool(true));
    assert_eq!(
        payload("remove_rows").as_list().unwrap(),
        [UiValue::from("forest")]
    );
}
