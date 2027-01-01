use super::*;
use fret_base::BaseRuntime;
use fret_inspector::{InspectorSession, ReflectedDocument};

#[test]
fn document_actions_settle_multi_target_drafts_axes_and_overrides() {
    let skin = SKIN
        .replace("fret.inspector.optional", "fret.inspector.revert")
        .replace(
            r#"line.optional == true && line.path == "maybe""#,
            r#"line.path == "weight""#,
        )
        .replace(
            r#"line.role == "field" && line.kind == "string""#,
            r#"line.kind == "string" || line.role == "channel""#,
        );
    let mut ui = Harness::with_skin(&skin);
    ui.inspector.set_selection(DOCUMENT, [A, B]);
    ui.entries.0.get_mut(&target(B)).unwrap().rejects_title = true;
    ui.refresh();
    let title = ui.editor("field", "Fabric");
    let axis = ui
        .rows()
        .find(|row| {
            row["role"].as_str() == Some("channel") && row["path"].as_str() == Some("position")
        })
        .unwrap();
    let axis = ui.editor_for_row(axis["id"].as_str().unwrap());
    ui.queue_input(title, "reserved");
    let Harness {
        mut tree,
        mut store,
        mount,
        parts,
        inspector,
        mut entries,
    } = ui;
    let mut session =
        InspectorSession::attach(&tree, &mut store, mount, parts.root(), inspector).unwrap();
    let mut controls = BaseRuntime::default();
    let mut history = EditHistory::<DocumentEdit>::default();
    session
        .sync_document(
            &mut tree,
            &mut store,
            &ReflectedDocument::new(&mut entries, &mut history),
        )
        .unwrap();
    let batch = store
        .publish_frame(&mut tree, [session.mount_mut()])
        .unwrap();
    let mut action = batch.into_published_actions().pop().unwrap();
    let mut deliver = |session: &mut InspectorSession,
                       tree: &mut UiTree,
                       store: &mut DataStore,
                       action: &fret_data::frame::PublishedAction,
                       entries: &mut Entries,
                       history: &mut EditHistory<DocumentEdit>| {
        session
            .handle_action_with_document(
                tree,
                store,
                &mut controls,
                action,
                &mut ReflectedDocument::new(entries, history),
            )
            .unwrap()
            .unwrap()
    };
    assert!(
        matches!(deliver(&mut session, &mut tree, &mut store, &action, &mut entries, &mut history), InspectorAction::Rejected(issue) if issue.code() == "name.reserved")
    );
    assert_eq!(history.undo_len(), 0);
    assert_eq!(
        session.controller().draft("title", None).unwrap().mode(),
        &EditMode::Absolute("reserved".into())
    );
    for id in [A, B] {
        assert_eq!(entries.0[&target(id)].values["title"], "Cloth".into());
    }
    entries.0.get_mut(&target(B)).unwrap().rejects_title = false;
    let UiAction::SetPath { tx, .. } = &mut action.action else {
        panic!("expected a projected field edit")
    };
    *tx = TransactionId::allocate();
    assert!(
        matches!(deliver(&mut session, &mut tree, &mut store, &action, &mut entries, &mut history), InspectorAction::Applied(receipt) if receipt.applied().changes().len() == 2)
    );
    assert!(session.controller().draft("title", None).is_none());
    let UiAction::SetPath {
        source,
        path,
        tx,
        mode,
        ..
    } = &mut action.action
    else {
        unreachable!()
    };
    *source = axis;
    *path = session.mount().write_binding(axis, "value").unwrap().path();
    *tx = TransactionId::allocate();
    *mode = EditMode::Absolute(7.0.into());
    action.occupant = tree.occupant_id(axis);
    assert!(matches!(
        deliver(
            &mut session,
            &mut tree,
            &mut store,
            &action,
            &mut entries,
            &mut history
        ),
        InspectorAction::Applied(_)
    ));
    let button = node_with_test_id(session.mount(), &store, "presence").unwrap();
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Keyboard));
    let batch = store
        .publish_frame(&mut tree, [session.mount_mut()])
        .unwrap();
    assert!(matches!(
        deliver(
            &mut session,
            &mut tree,
            &mut store,
            &batch.actions()[0],
            &mut entries,
            &mut history
        ),
        InspectorAction::Applied(_)
    ));
    for id in [A, B] {
        let entry = &entries.0[&target(id)];
        assert_eq!(entry.values["title"], "reserved".into());
        assert_eq!(entry.values["position"], UiValue::Vec3([7., 2., 3.]));
        assert_eq!(entry.local, None);
    }
    assert_eq!(history.undo_len(), 3);
}
