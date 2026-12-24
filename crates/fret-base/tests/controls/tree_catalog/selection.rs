use super::*;

#[test]
fn selected_tree_drag_carries_the_live_model_order_and_rejects_cycles_for_every_source() {
    let source = SCENE
        .replace("@fret(1)", "@fret(1)\nextern selection: List<String>")
        .replace(
            "row_height: 20",
            "row_height: 20, selection_mode: \"multiple\", value <=> selection",
        );
    let source = with_drop_action(&source);
    let mut scene = Scene::from_source(&source);
    let mut branch = TreeRow::new("branch", "Branch");
    branch.expanded = true;
    scene.set_rows([
        branch,
        child("nested", "Nested", "branch"),
        TreeRow::new("peer", "Peer"),
        TreeRow::new("target", "Target"),
        TreeRow::new("offscreen", "Offscreen"),
    ]);
    scene.install_skin(4, Some(DragKindId(7)));
    bind_selection(
        &mut scene,
        &["offscreen", "peer", "stale", "branch", "peer"],
    );
    let point = |key| {
        let rect = scene
            .tree
            .bounds(scene.view().row_node(key).unwrap())
            .unwrap();
        [rect.x + 52.0, rect.y + rect.height / 2.0]
    };
    let selected = point("peer");
    let unselected = point("nested");
    let valid = point("target");
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    for (start, expected) in [
        (selected, &["branch", "peer", "offscreen"][..]),
        (unselected, &["nested"][..]),
    ] {
        scene.dispatch(InputEvent::PointerDown {
            id,
            button,
            point: start,
        });
        if start == selected {
            scene.dispatch(InputEvent::PointerMove {
                id,
                point: unselected,
                delta: [0.0, -20.0],
            });
            assert!(scene.tree.drag_session().is_some());
            assert_eq!(
                scene.tree.drag_over(),
                None,
                "a descendant of another selected source"
            );
        }
        scene.dispatch(InputEvent::PointerMove {
            id,
            point: valid,
            delta: [0.0, 40.0],
        });
        let payload = scene.tree.drag_session().unwrap().payload();
        assert_eq!(payload.handles.len(), expected.len());
        assert_eq!(
            payload
                .handles
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            expected.len()
        );
        assert!(scene.tree.drag_over().is_some());
        scene.dispatch(InputEvent::PointerUp {
            id,
            button,
            point: valid,
        });
        let actions = scene
            .store
            .publish_frame(&mut scene.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        let expected: Vec<_> = expected.iter().copied().map(UiValue::from).collect();
        assert!(actions.iter().any(|action| matches!(action, UiAction::Trigger { action, payload: Some(value), .. }
            if scene.store.action_interner().resolve(*action) == Some("move_rows")
                && value.as_object().is_some_and(|fields| fields["sources"].as_list() == Some(expected.as_slice())))), "{actions:?}");
    }
}

#[test]
fn delete_never_falls_back_from_an_explicit_ineligible_selection() {
    let source = with_delete_action(SCENE)
        .replace("@fret(1)", "@fret(1)\nextern selection: List<String>")
        .replace(
            "row_height: 20",
            "row_height: 20, selection_mode: \"multiple\", value <=> selection",
        );
    let mut scene = Scene::from_source(&source);
    scene.set_rows([
        TreeRow::new("gone", "Gone"),
        TreeRow::new("active", "Active"),
        TreeRow::new("live", "Live"),
    ]);
    scene.install_skin(4, None);
    let active = scene.view().row_node("active").unwrap();
    let rect = scene.tree.bounds(active).unwrap();
    scene.dispatch(InputEvent::PointerDown {
        id: PointerId::Mouse,
        button: PointerButton::Primary,
        point: [rect.x + 52.0, rect.y + 10.0],
    });
    scene.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    bind_selection(&mut scene, &["gone", "live"]);
    let mut disabled = TreeRow::new("disabled", "Disabled");
    disabled.disabled = true;
    scene.set_rows([
        TreeRow::new("live", "Live"),
        TreeRow::new("active", "Active"),
        disabled,
    ]);
    for (selected, expected) in [
        (&["gone", "live", "disabled"][..], "live"),
        (&[][..], "active"),
    ] {
        bind_selection(&mut scene, selected);
        assert!(scene.key(KeyCode::Delete).consumed);
        let actions = scene
            .store
            .publish_frame(&mut scene.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger { action, payload: Some(value), .. }]
            if scene.store.action_interner().resolve(*action) == Some("remove_rows") && value.as_list() == Some(&[UiValue::from(expected)])),
            "{actions:?}"
        );
    }
    bind_selection(&mut scene, &["gone", "disabled"]);
    scene.key(KeyCode::Delete);
    assert!(
        scene
            .store
            .publish_frame(&mut scene.tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
    scene.set_rows([]);
    scene.key(KeyCode::Delete);
    assert!(
        scene
            .store
            .publish_frame(&mut scene.tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
}

#[test]
fn authored_outliner_indents_pooled_rows_and_reports_multiple_selection() {
    let source = SCENE
        .replace("@fret(1)", "@fret(1)\naction choose_rows(List<String>)")
        .replace(
            "row_height: 20",
            "row_height: 20, indentation: 12, drag_kind: 17, selection_mode: \"multiple\"",
        )
        .replace(
            "Ledger &ledger {",
            "Ledger &ledger {\n        on select(selection) => emit choose_rows(selection)",
        );
    let mut scene = Scene::from_source(&source);
    let mut parent = TreeRow::new("forest", "Forest");
    parent.expanded = true;
    let mut child = TreeRow::new("spruce", "Spruce");
    child.parent = Some("forest".into());
    scene.set_rows([parent, child]);
    scene.install_skin(4, None);
    let forest = scene.view().row_node("forest").unwrap();
    let spruce = scene.view().row_node("spruce").unwrap();
    let first = scene.tree.bounds(forest).unwrap();
    let second = scene.tree.bounds(spruce).unwrap();
    assert_eq!(second.x - first.x, 12.0);
    assert!(
        scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .multiselectable
    );

    let click = |scene: &mut Scene, rect: fret_render::Rect| {
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let point = [rect.x + 50.0, rect.y + 10.0];
        scene.dispatch(InputEvent::PointerDown { id, button, point });
        scene.dispatch(InputEvent::PointerUp { id, button, point });
    };
    click(&mut scene, first);
    scene.tree.set_input_modifiers(fret_core::Modifiers {
        shift: true,
        ..Default::default()
    });
    click(&mut scene, second);
    let expected = UiValue::List([UiValue::from("forest"), UiValue::from("spruce")].into());
    assert_eq!(
        scene.runtime.state(scene.id).unwrap().accepted_value(),
        &expected
    );
    let actions = scene
        .store
        .publish_frame(&mut scene.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(
        matches!(actions.last(), Some(UiAction::Trigger { action, payload: Some(selection), .. })
        if scene.store.action_interner().resolve(*action) == Some("choose_rows") && selection == &expected)
    );
    let id = PointerId::Mouse;
    scene.dispatch(InputEvent::PointerDown {
        id,
        button: PointerButton::Primary,
        point: [second.x + 50.0, second.y + 10.0],
    });
    scene.dispatch(InputEvent::PointerMove {
        id,
        point: [first.x + 50.0, first.y + 10.0],
        delta: [0.0, -20.0],
    });
    assert_eq!(
        scene.tree.drag_session().unwrap().payload().kind,
        DragKindId(17)
    );
}
