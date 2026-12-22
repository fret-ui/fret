#![forbid(unsafe_code)]

use fret_core::{
    ChangeSource, DraftRevision, EventKind, FocusMode, LeaveGuard, NavigationIntent,
    NavigationOutcome, NavigationStack, UiTree,
};
use fret_data::{
    DataStore, UiValue,
    runtime::{BundleMountOptions, FretBundle},
};

fn image(chunks: usize) -> FretBundle {
    let source = format!(
        r#"@fret(1)
extern readonly draft: Bool
action discard()
export component Main() {{
    col &page {{
        text(draft ? "Unsaved" : "Clean", key: "status")
        button &confirm(key: "confirm") {{ on click => emit discard() }}
        {}
    }}
}}"#,
        "text(\"Chunk\")\n".repeat(chunks)
    );
    FretBundle::compile_single_module_with_tags(&source, &[]).unwrap()
}

#[test]
fn rejected_then_progressive_images_preserve_pending_consent_focus_and_one_commit() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let draft = store.key::<bool>("draft");
    assert!(store.set_typed(draft, true));
    let paths = [draft.id()];
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with_actions(&["discard"]);
    let mut mount = image(0)
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let root = mount.root();
    let button = tree.find_by_key(root, "confirm").unwrap();
    tree.set_control_focus_mode(button, Some(FocusMode::All));
    assert!(tree.set_focus_in(root, button));
    let handler = tree.authored_handler(button, &EventKind::Click).unwrap();
    let nodes: Vec<_> = mount
        .live_nodes()
        .map(|id| tree.occupant_id(id).unwrap())
        .collect();
    let generation = mount.structure_generation();
    let digest = mount.bundle().header().content_blake3_128;
    let revision = store.value_revision();
    let mut routes = NavigationStack::new("home");
    routes.navigate(NavigationIntent::Push("network"));
    let entry = routes.current().id();
    routes.set_current_leave_guard_with_revision(LeaveGuard::dirty("proxy"), DraftRevision::new(2));
    let NavigationOutcome::AwaitingConfirmation { token, .. } =
        routes.navigate(NavigationIntent::Pop)
    else {
        panic!()
    };
    let args = [("unknown", UiValue::Bool(false))];
    assert!(
        mount
            .reload_streaming_with_impact(
                &image(1),
                "Main",
                &mut tree,
                &mut store,
                options.with_parameters(&args)
            )
            .is_err()
    );
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(mount.bundle().header().content_blake3_128, digest);
    assert_eq!(store.value_revision(), revision);
    assert_eq!(nodes.len(), mount.live_nodes().count());
    assert!(nodes.iter().all(|id| id.is_live_in(&tree)));
    let mut commits = 0;
    for chunk in 0..=8 {
        if chunk != 0 {
            mount
                .reload_streaming_with_impact(&image(chunk), "Main", &mut tree, &mut store, options)
                .unwrap();
        }
        assert_eq!(tree.focused(), Some(button));
        assert_eq!(
            tree.authored_handler(button, &EventKind::Click),
            Some(handler)
        );
        assert_eq!(store.get_typed(draft), Some(true));
        let status = tree.find_by_key(root, "status").unwrap();
        assert_eq!(tree.text_content(status).unwrap().as_str(), "Unsaved");
        if chunk <= 6 {
            assert_eq!(routes.current().id(), entry);
            assert_eq!(routes.current().route(), &"network");
            assert_eq!(routes.current().draft_revision(), DraftRevision::new(2));
            assert_eq!(routes.pending().unwrap().token(), token);
        }
        if chunk == 6 {
            assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Keyboard));
        }
        let batch = store
            .publish_frame_with_bundles(&mut tree, [], [&mut mount])
            .unwrap();
        assert_eq!(batch.actions.len(), usize::from(chunk == 6));
        for action in batch.actions {
            assert!(action.is_deliverable_in(&tree));
            assert!(
                matches!(action.action, fret_core::UiAction::Trigger { action, source, .. } if source == button && store.action_interner().resolve(action) == Some("discard"))
            );
            assert!(matches!(
                routes.confirm_pending(token),
                NavigationOutcome::Committed { .. }
            ));
            commits += 1;
        }
    }
    assert_eq!(commits, 1);
    assert_eq!(routes.current().route(), &"home");
    assert!(routes.pending().is_none());
}
