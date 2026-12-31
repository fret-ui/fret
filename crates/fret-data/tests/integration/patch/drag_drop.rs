use fret_core::input::CaptureRequest;
use fret_core::{InputEvent, NodeKind, PseudoState, UiTree};
use fret_data::{
    DataStore, UiValue,
    blueprint::parse_blueprint,
    patch::{mount_blueprint, patch_blueprint},
};

use super::helpers::track_changes;

#[test]
fn reusing_positional_slots_releases_capture_and_cancels_their_drag() {
    use fret_core::{
        PointerButton, PointerId,
        input::{DragKindId, DragPayload, PointerCapture, PointerPhase},
    };
    use fret_render::Rect;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = r#"@fret(1)
export component Main() { frame; viewport; frame &compatible }"#;
    let mut mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", track_changes())
        .unwrap();
    let root = mount.root();
    let [draggable, captured, keyed]: [_; 3] = tree.children(root).try_into().unwrap();
    tree.node_mut(root)
        .and_then(|mut node| node.set_bounds(Rect::new(0.0, 0.0, 120.0, 40.0)))
        .unwrap();
    for (i, node) in [draggable, captured, keyed].into_iter().enumerate() {
        tree.node_mut(node)
            .and_then(|mut node| node.set_bounds(Rect::new(i as f32 * 40.0, 0.0, 40.0, 40.0)))
            .unwrap();
    }
    tree.set_drag_source(draggable, Some(DragPayload::new(DragKindId(1), 5)));
    let touch = PointerId::Touch(1);
    let primary = PointerButton::Primary;
    let _ = tree.dispatch(
        root,
        PointerPhase::Down(primary).at(touch, [4.0, 4.0]),
        Default::default(),
    );
    let _ = tree.dispatch(
        root,
        PointerPhase::Move([12.0, 0.0]).at(touch, [16.0, 4.0]),
        Default::default(),
    );
    assert_eq!(tree.drag_session().unwrap().pointer(), touch);
    for (id, target, pointer_lock) in [
        (PointerId::Mouse, captured, true),
        (PointerId::Pen(7), keyed, false),
    ] {
        assert!(
            tree.capture_pointer(CaptureRequest::pointer(PointerCapture {
                id,
                target,
                button: primary,
                pointer_lock,
                cancel_on_escape: true
            }))
        );
    }
    assert_eq!(tree.take_pointer_lock_request(), Some(true));
    let _ = tree.dispatch(
        root,
        PointerPhase::Move([5.0, 0.0]).at(PointerId::Mouse, [45.0, 4.0]),
        Default::default(),
    );
    assert!(tree.pseudo_state(captured).contains(PseudoState::HOVERED));
    mount.take_delta(&mut store);
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(
            r#"@fret(1)
export component Main() { text &inserted("inserted"); frame; viewport; frame &compatible }"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(tree.children(root)[3], keyed);
    assert!(tree.kind(draggable).is_none());
    assert!(tree.kind(captured).is_none());
    assert!(tree.drag_session().is_none());
    assert!(tree.pointer_capture(PointerId::Mouse).is_none());
    assert_eq!(
        tree.pointer_capture(PointerId::Pen(7)).unwrap().target,
        keyed
    );
    assert_eq!(tree.take_pointer_lock_request(), Some(false));
    assert_eq!(mount.take_delta(&mut store).removed, [draggable, captured]);
    assert!(
        tree.dispatch(
            root,
            PointerPhase::Up(primary).at(touch, [300.0, 4.0]),
            Default::default()
        )
        .consumed
    );
}

#[test]
fn reloading_the_source_of_a_transferred_drag_suppresses_the_foreign_drop() {
    use fret_core::{
        PointerButton, PointerId,
        input::{DragKindId, DragPayload, DropTarget, PointerPhase},
    };
    use fret_render::Rect;

    let mut source = UiTree::new();
    let mut target = UiTree::new();
    let mut store = DataStore::new();
    let document = || {
        parse_blueprint(
            r#"@fret(1)
export component Main() { frame }
"#,
        )
        .unwrap()
    };
    let mut mount = mount_blueprint(&mut source, &mut store, document(), "Main", None).unwrap();
    let root = mount.root();
    let node = source.children(root)[0];
    let bounds = Rect::new(0.0, 0.0, 40.0, 40.0);
    source
        .node_mut(root)
        .and_then(|mut node| node.set_bounds(bounds))
        .unwrap();
    source
        .node_mut(node)
        .and_then(|mut node| node.set_bounds(bounds))
        .unwrap();
    let kind = DragKindId(5);
    source.set_drag_source(node, Some(DragPayload::new(kind, 1)));
    let pointer = PointerId::Mouse;
    let button = PointerButton::Primary;
    let _ = source.dispatch(
        root,
        PointerPhase::Down(button).at(pointer, [4.0, 4.0]),
        Default::default(),
    );
    let _ = source.dispatch(
        root,
        PointerPhase::Move([12.0, 0.0]).at(pointer, [16.0, 4.0]),
        Default::default(),
    );
    let drag = source
        .take_transfer_drag(source.drag_session().unwrap().pointer_sequence())
        .map(|(_, session)| session)
        .unwrap();

    let drop = target.spawn(NodeKind::Box, Default::default());
    target
        .node_mut(drop)
        .and_then(|mut node| node.set_bounds(bounds))
        .unwrap();
    target.set_drop_target(
        drop,
        Some(DropTarget {
            accepts: [kind].into_iter().collect(),
            zones: Default::default(),
            allow_ui_descendant: false,
        }),
    );
    target
        .resume_transfer_drag(drop, drag.handoff(), drag, [8.0, 8.0])
        .unwrap();
    let key = target.drag_session().unwrap().pointer_sequence();
    let _ = target.dispatch_transfer_drag(
        drop,
        key,
        PointerPhase::Move([1.0, 0.0]),
        [9.0, 8.0],
        Default::default(),
    );
    assert!(target.drag_over().is_some());
    target.reset_interactive_state(drop);
    assert!(target.drag_over().is_none());
    assert!(target.drag_session().is_some());
    let _ = target.dispatch_transfer_drag(
        drop,
        key,
        PointerPhase::Move([1.0, 0.0]),
        [10.0, 8.0],
        Default::default(),
    );
    assert!(target.drag_over().is_some());

    let drag = target
        .take_transfer_drag(target.drag_session().unwrap().pointer_sequence())
        .map(|(_, session)| session)
        .unwrap();
    patch_blueprint(&mut source, &mut store, &mut mount, document()).unwrap();
    assert_eq!(source.children(root), [node]);
    assert!(
        target
            .resume_transfer_drag(drop, drag.handoff(), drag, [9.0, 8.0])
            .is_err()
    );
    assert!(target.drag_session().is_none() && target.drag_over().is_none());
    assert!(target.drain_actions().next().is_none());
}

#[test]
fn transferred_drag_completion_never_triggers_a_reloaded_sources_handler() {
    use fret_core::{
        EventKind, PointerButton, PointerId, UiAction,
        input::{DragKindId, DropTarget, PointerPhase},
    };
    use fret_render::Rect;

    for accepted in [true, false] {
        let mut origin = UiTree::new();
        let mut receiver = UiTree::new();
        let mut store = DataStore::new();
        let document = |action: &str| {
            parse_blueprint(&format!(
                r#"@fret(1)
action ended() = "{action}.end"
action cancelled() = "{action}.cancel"
export component Main() {{
    frame &source(draggable: true, drag_kind: 17, drag_handle: 1) {{
        on drag_end => emit ended()
        on drag_cancel => emit cancelled()
    }}
}}
"#
            ))
            .unwrap()
        };
        let mut mount =
            mount_blueprint(&mut origin, &mut store, document("old"), "Main", None).unwrap();
        let root = mount.root();
        let source = origin.children(root)[0];
        assert!(origin.has_node_event(source, &EventKind::DragEnd));
        assert!(origin.has_node_event(source, &EventKind::DragCancel));
        let identity = origin.semantics_id(source);
        let bounds = Rect::new(0.0, 0.0, 40.0, 40.0);
        origin.node_mut(source).unwrap().set_bounds(bounds).unwrap();
        let target = receiver.spawn(NodeKind::Box, Default::default());
        receiver
            .node_mut(target)
            .unwrap()
            .set_bounds(bounds)
            .unwrap();
        receiver.set_drop_target(target, Some(DropTarget::new(DragKindId(17))));
        let pointer = PointerId::Mouse;
        let button = PointerButton::Primary;
        let _ = origin.dispatch(
            root,
            PointerPhase::Down(button).at(pointer, [4.0, 4.0]),
            Default::default(),
        );
        let _ = origin.dispatch(
            root,
            PointerPhase::Move([12.0, 0.0]).at(pointer, [16.0, 4.0]),
            Default::default(),
        );
        {
            let session = origin
                .take_transfer_drag(origin.drag_session().unwrap().pointer_sequence())
                .map(|(_, session)| session)
                .unwrap();
            receiver.resume_transfer_drag(target, session.handoff(), session, [8.0, 8.0])
        }
        .unwrap();
        let key = receiver.drag_session().unwrap().pointer_sequence();
        let release = |tree: &mut UiTree| {
            let _ = tree.dispatch_transfer_drag(
                target,
                key,
                PointerPhase::Up(button),
                [8.0, 8.0],
                Default::default(),
            );
        };
        if accepted {
            release(&mut receiver);
            assert!(matches!(
                receiver.pending_actions(),
                [UiAction::DragDrop { .. }]
            ));
            assert!(origin.has_pending_drag_events());
        }
        patch_blueprint(&mut origin, &mut store, &mut mount, document("new")).unwrap();
        assert_eq!(origin.children(root), [source]);
        assert_eq!(origin.semantics_id(source), identity);
        assert!(origin.has_node_event(source, &EventKind::DragEnd));
        assert!(origin.has_node_event(source, &EventKind::DragCancel));
        if !accepted {
            release(&mut receiver);
            assert!(receiver.pending_actions().is_empty());
        }
        let actions: Vec<_> = store
            .publish_frame(&mut origin, [])
            .unwrap()
            .into_actions()
            .collect();
        assert!(
            if accepted {
                matches!(actions.as_slice(), [UiAction::DragEnd { source: id, .. }] if *id == source)
            } else {
                matches!(actions.as_slice(), [UiAction::DragCancel { source: id, .. }] if *id == source)
            },
            "unexpected completion actions: {actions:?}"
        );
    }
}

#[test]
fn unmount_retires_drag_sources_and_drop_targets_reparented_out_of_the_mount() {
    use fret_core::{
        PointerButton, PointerId,
        input::{DragKindId, DragPayload, PointerPhase},
    };
    use fret_render::Rect;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let external = tree.spawn(NodeKind::Box, Default::default());
    let runtime_source = tree
        .spawn_child(external, NodeKind::Box, Default::default())
        .unwrap();
    tree.set_drag_source(runtime_source, Some(DragPayload::new(DragKindId(17), 2)));
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(
            r#"@fret(1)
export component Main() {
    frame &source(draggable: true, drag_kind: 17, drag_handle: 1)
    frame &target(drop_kinds: 17)
}
"#,
        )
        .unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let [source, target]: [_; 2] = tree.children(mount.root()).try_into().unwrap();
    for (node, left) in [(source, 0.0), (target, 50.0), (runtime_source, 100.0)] {
        tree.append_child(external, node).unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_bounds(Rect::new(left, 0.0, 40.0, 40.0))
            .unwrap();
    }
    let pointer = PointerId::Mouse;
    let button = PointerButton::Primary;
    let start = |tree: &mut UiTree, x| {
        let _ = tree.dispatch(
            external,
            PointerPhase::Down(button).at(pointer, [x, 5.0]),
            Default::default(),
        );
        let _ = tree.dispatch(
            external,
            PointerPhase::Move([55.0 - x, 0.0]).at(pointer, [55.0, 5.0]),
            Default::default(),
        );
    };
    start(&mut tree, 5.0);
    assert_eq!(tree.drag_over().map(|hit| hit.0), Some(target));
    let _ = tree.dispatch(
        external,
        PointerPhase::Up(button).at(pointer, [55.0, 5.0]),
        Default::default(),
    );
    let _ = mount.unmount(&mut tree, &mut store);
    assert_eq!(tree.parent(source), Some(external));
    assert_eq!(tree.parent(target), Some(external));

    start(&mut tree, 5.0);
    assert!(tree.drag_session().is_none());
    let _ = tree.dispatch(
        external,
        PointerPhase::Up(button).at(pointer, [55.0, 5.0]),
        Default::default(),
    );
    start(&mut tree, 105.0);
    assert!(tree.drag_session().is_some());
    assert!(tree.drag_over().is_none());
}

#[test]
fn authored_drag_props_mount_and_reconcile_bound_sources_targets_and_routes() {
    use fret_core::{
        DragEffect, NodeKind, PointerButton, PointerId, UiAction,
        input::{DragKindId, DropZone, PointerPhase},
    };
    use fret_render::Rect;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let enabled = store.key::<bool>("drag.enabled");
    let kinds = store.path("drag.targets");
    let handles = store.path("drag.entities");
    assert!(store.set_typed(enabled, true));
    assert!(store.set(
        kinds,
        UiValue::List([UiValue::U64(17), UiValue::U64(42)].into())
    ));
    assert!(store.set(
        handles,
        UiValue::List([UiValue::U64(5), UiValue::U64(u64::MAX)].into())
    ));
    let source = r##"@fret(1)
extern readonly enabled: Bool = "drag.enabled"
extern readonly entities: List<u64> = "drag.entities"
extern readonly targets: List<u64> = "drag.targets"
action studio_cancel() = "studio.cancel"
action studio_drop(String) = "studio.drop"
action studio_end() = "studio.end"
action studio_start() = "studio.start"
export component Main() {
    col &source(draggable: enabled, drag_kind: 17, drag_handle: entities, drag_effect: .copy, drag_preview: &ghost) {
        on drag_start => emit studio_start()
        on drag_end => emit studio_end()
        on drag_cancel => emit studio_cancel()
        frame &ghost(bg: #304050)
    }
    frame &target(drop_kinds: targets, drop_zones: .vertical_inset) { on drop => emit studio_drop("target") }
}
"##;
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = mount.root();
    let [from, to]: [_; 2] = tree.children(root).try_into().unwrap();
    let ghost = tree.children(from)[0];
    for (id, bounds) in [
        (root, Rect::new(0.0, 0.0, 160.0, 80.0)),
        (from, Rect::new(0.0, 0.0, 50.0, 80.0)),
        (ghost, Rect::new(25.0, 10.0, 22.0, 16.0)),
        (to, Rect::new(60.0, 0.0, 100.0, 80.0)),
    ] {
        tree.node_mut(id)
            .and_then(|mut node| node.set_bounds(bounds))
            .unwrap();
    }
    let pointer = PointerId::Mouse;
    let primary = PointerButton::Primary;
    let start = |tree: &mut UiTree| {
        let _ = tree.dispatch(
            root,
            PointerPhase::Down(primary).at(pointer, [5.0, 5.0]),
            Default::default(),
        );
        let _ = tree.dispatch(
            root,
            PointerPhase::Move([65.0, 15.0]).at(pointer, [70.0, 20.0]),
            Default::default(),
        );
    };
    let action_name = |store: &DataStore, action: &UiAction, name| matches!(action, UiAction::Trigger { action, .. } if store.action_interner().resolve(*action) == Some(name));
    start(&mut tree);
    let drag = tree.drag_session().unwrap().payload();
    assert_eq!(
        (drag.kind, drag.handles.as_slice(), drag.effect),
        (DragKindId(17), [5, u64::MAX].as_slice(), DragEffect::Copy)
    );
    let preview = tree.surface_layers(root).next().unwrap().root;
    assert_eq!(tree.kind(preview), Some(&NodeKind::Box));
    assert_eq!(
        tree.visual_bounds(preview),
        Some(Rect::new(78.0, 28.0, 22.0, 16.0))
    );
    assert_eq!(tree.drag_over(), Some((to, DropZone::Inside)));
    let _ = tree.dispatch(
        root,
        PointerPhase::Up(primary).at(pointer, [70.0, 65.0]),
        Default::default(),
    );
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let [started, drop, target_action, ended, source_action] = actions.as_slice() else {
        panic!("{actions:?}")
    };
    assert!(action_name(&store, started, "studio.start"));
    assert!(
        matches!(drop, UiAction::DragDrop { source: Some(id), target, zone: DropZone::After, .. } if (*id, *target) == (from, to))
    );
    assert!(action_name(&store, target_action, "studio.drop"));
    assert!(
        matches!(target_action, UiAction::Trigger { payload: Some(value), .. } if value.as_str() == Some("target"))
    );
    assert!(matches!(ended, UiAction::DragEnd { source, .. } if *source == from));
    assert!(action_name(&store, source_action, "studio.end"));

    assert!(store.set(kinds, UiValue::List([UiValue::U64(99)].into())));
    mount.flush(&mut tree, &mut store).unwrap();
    start(&mut tree);
    assert!(tree.drag_over().is_none());
    let _ = tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(
        matches!(actions.as_slice(), [start, UiAction::DragCancel { source, .. }, cancel]
        if *source == from && action_name(&store, start, "studio.start") && action_name(&store, cancel, "studio.cancel"))
    );

    assert!(store.set_typed(enabled, false));
    mount.flush(&mut tree, &mut store).unwrap();
    let _ = tree.dispatch(root, InputEvent::WindowFocus(true), Default::default());
    start(&mut tree);
    assert!(tree.drag_session().is_none());
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );
}
