#![cfg(feature = "source")]

use fret_core::{
    ChangeSource, CommitPolicy, EditMode, EditPhase, EventKind, NodeId, NodeKind, NodeStyle,
    UiAction, UiTree, ValueEdit,
};
#[cfg(feature = "hot-reload")]
use fret_data::patch::patch_blueprint;
use fret_data::{
    DataStore, MountId, UiValue, parse_blueprint,
    patch::{MountDelta, MountOptions, MountedBlueprint},
};

fn mount(
    tree: &mut UiTree,
    store: &mut DataStore,
    namespace: &str,
    source: &str,
) -> MountedBlueprint {
    parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            tree,
            store,
            "Main",
            MountOptions {
                namespace: Some(MountId(namespace.into())),
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap()
}

const CONDITIONAL: &str = r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    if shown { row &detail }
}
"#;

#[test]
fn bounded_bundle_rejection_keeps_staged_values_and_input() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let initial = UiValue::from(vec![1_i64.into()]);
    assert!(store.set(rows, initial.clone()));
    let mut mount = mount(
        &mut tree,
        &mut store,
        "bounded",
        r#"@fret(1)
extern readonly rows: List<Int>
action clicked()
export component Main() {
    button &button { on click => emit clicked() }
    col &list {
        for group in [0] key group {
            for entry, _ in rows key entry @bounded(max: 2) {
                text("entry")
            }
        }
    }
}"#,
    );
    let ingress = store.enable_ingress();
    let button = mount.named_node("button").unwrap();
    let list = mount.named_node("list").unwrap();
    let before = tree.children(list).to_vec();
    ingress.submit(
        rows,
        UiValue::from(vec![1_i64.into(), 2_i64.into(), 3_i64.into()]),
    );
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    let error = store.publish_frame(&mut tree, [&mut mount]).unwrap_err();
    assert!(error.message.contains("@bounded maximum"), "{error}");
    assert_eq!(store.get(rows), Some(&initial));
    assert_eq!(tree.children(list), before);
    assert!(tree.has_input_output());
    assert!(!ingress.is_empty());

    ingress.submit(rows, UiValue::from(vec![1_i64.into(), 2_i64.into()]));
    let published = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert_eq!(published.actions.len(), 1);
    assert_eq!(tree.children(list).len(), 2);
    assert_eq!(&tree.children(list)[..1], before);
    assert!(ingress.is_empty());
}

#[test]
fn rejected_bundle_reset_keeps_local_state_and_queued_edits() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let defaults = store.path("defaults");
    assert!(store.set(defaults, UiValue::from(vec![1_i64.into()])));
    let mut mount = mount(
        &mut tree,
        &mut store,
        "reset",
        r#"@fret(1)
extern readonly defaults: List<Int>
export component Main() {
    state rows: List<Int> = defaults
    state caption: String = "initial"
    text_input &editor(value <=> caption using .enter)
    col &list {
        for group in [0] key group {
            for entry, _ in rows key entry @bounded(max: 2) {
                text("entry")
            }
        }
    }
}"#,
    );
    let editor = mount.named_node("editor").unwrap();
    let caption = mount.write_binding(editor, "value").unwrap().path;
    assert!(store.set(caption, "accepted".into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let nodes = tree.children(mount.root()).to_vec();
    assert!(store.set(
        defaults,
        UiValue::from(vec![1_i64.into(), 2_i64.into(), 3_i64.into()])
    ));
    assert!(tree.edit_bound_value(
        editor,
        "value",
        ValueEdit {
            mode: EditMode::Absolute("pending".into()),
            phase: EditPhase::Commit,
            trigger: CommitPolicy::Enter,
            source_kind: ChangeSource::Programmatic,
        }
    ));
    let error = mount.hard_reset_state(&mut tree, &mut store).unwrap_err();
    assert!(error.message.contains("@bounded maximum"), "{error}");
    assert_eq!(store.get(caption), Some(&"accepted".into()));
    assert_eq!(tree.children(mount.root()), nodes);
    assert!(tree.has_input_output());
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert_eq!(store.get(caption), Some(&"pending".into()));
    assert!(store.set(defaults, UiValue::from(vec![2_i64.into()])));
    mount.hard_reset_state(&mut tree, &mut store).unwrap();
    assert_eq!(store.get(caption), Some(&"initial".into()));
}

#[test]
fn single_tree_publication_requires_the_other_structural_reader() {
    let [mut left, mut right] = [UiTree::new(), UiTree::new()];
    let mut store = DataStore::new();
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let ingress = store.enable_ingress();
    let mut a = mount(&mut left, &mut store, "left", CONDITIONAL);
    let mut b = mount(&mut right, &mut store, "right", CONDITIONAL);
    let revision = store.value_revision();

    ingress.submit(shown, true.into());
    for (tree, view) in [(&mut left, &mut a), (&mut right, &mut b)] {
        let error = store.publish_frame(tree, [&mut *view]).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("must participate in publication")
        );
        assert!(view.named_node("detail").is_none());
        assert_eq!(store.value_revision(), revision);
        assert_eq!(store.get(shown), Some(&false.into()));
        assert!(!ingress.is_empty());
    }
    let error = store
        .publish_frame(&mut left, [&mut a, &mut b])
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("mount belongs to a different UI tree")
    );
    assert_eq!(store.value_revision(), revision);
    assert!(!ingress.is_empty());
}

#[test]
fn shared_ingress_and_tree_input_publish_only_when_both_trees_admit() {
    const SOURCE: &str = r#"@fret(1)
extern readonly shown: Bool
action clicked(Int) = "clicked"
export component Main() {
    state count: String = "0"
    out value: String = count
    button &button { on click => emit clicked(1) }
    text_input &editor(value <=> count using .enter)
    if shown { col &detail { text("one"); text("two") } }
}
"#;
    for rejecting in [None, Some(0), Some(1)] {
        let [mut left, mut right] = [UiTree::new(), UiTree::new()];
        let mut store = DataStore::new();
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let ingress = store.enable_ingress();
        let mut a = mount(&mut left, &mut store, "left", SOURCE);
        let mut b = mount(&mut right, &mut store, "right", SOURCE);
        let counts = [&a, &b].map(|view| {
            view.write_binding(view.named_node("editor").unwrap(), "value")
                .unwrap()
                .path
        });
        let mut guard = rejecting.map(|index| {
            let tree = if index == 0 { &mut left } else { &mut right };
            mount(tree, &mut store, "structural_guard", CONDITIONAL)
        });
        let event = a.host_action("clicked").unwrap();
        let occupants = [(&mut left, &a), (&mut right, &b)].map(|(tree, view)| {
            let button = view.named_node("button").unwrap();
            assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
            assert!(tree.edit_bound_value(
                view.named_node("editor").unwrap(),
                "value",
                ValueEdit {
                    mode: EditMode::Absolute("1".into()),
                    phase: EditPhase::Commit,
                    trigger: CommitPolicy::Enter,
                    source_kind: ChangeSource::Programmatic,
                }
            ));
            view.take_delta(&mut store);
            tree.occupant_id(button).unwrap()
        });
        let revision = store.value_revision();
        let paths = [shown, counts[0], counts[1]];
        let revisions = paths.map(|path| store.revision(path));
        ingress.submit(shown, true.into());
        if rejecting.is_some() {
            let error = store
                .publish_frames([(&mut left, [&mut a]), (&mut right, [&mut b])])
                .unwrap_err();
            assert!(
                error.message.contains("must participate in publication"),
                "{error}"
            );
            assert_eq!(store.publication_stage(), None);
            assert_eq!(store.value_revision(), revision);
            assert_eq!(paths.map(|path| store.revision(path)), revisions);
            assert_eq!(store.get(shown), Some(&false.into()));
            assert!(!ingress.is_empty());
            for ((tree, view), path) in [(&left, &a), (&right, &b)].into_iter().zip(counts) {
                assert_eq!(store.get(path), Some(&"0".into()));
                assert_eq!(view.output("value"), Some(&"0".into()));
                assert!(view.named_node("detail").is_none());
                assert!(tree.has_input_output());
                assert_eq!(view.take_delta(&mut store), MountDelta::default());
            }
        }

        let mut left_mounts = vec![&mut a];
        let mut right_mounts = vec![&mut b];
        if let Some(guard) = &mut guard {
            if rejecting == Some(0) {
                left_mounts.push(guard);
            } else {
                right_mounts.push(guard);
            }
        }
        let published = store
            .publish_frames([(&mut left, left_mounts), (&mut right, right_mounts)])
            .unwrap();
        let [first, second] = published.as_slice() else {
            panic!("expected one batch per tree");
        };
        assert_eq!(first.id, second.id);
        assert_eq!(store.publication_stage(), None);
        assert!(ingress.is_empty());
        assert_eq!(store.get(shown), Some(&true.into()));
        for (index, (tree, view)) in [(&left, &a), (&right, &b)].into_iter().enumerate() {
            assert_eq!(store.get(counts[index]), Some(&"1".into()));
            assert_eq!(view.output("value"), Some(&"1".into()));
            assert_eq!(
                store.revision(counts[index]),
                revisions[index + 1].map(|revision| revision + 1)
            );
            assert!(!tree.has_input_output());
            let detail = view.named_node("detail").unwrap();
            assert!(tree.is_available(detail));
            assert_eq!(tree.children(detail).len(), 2);
            let mut triggers = published[index]
                .actions
                .iter()
                .filter(|action| matches!(action.action, UiAction::Trigger { .. }));
            let action = triggers.next().expect("one trigger per tree");
            assert!(triggers.next().is_none());
            assert_eq!(action.occupant, Some(occupants[index]));
            assert!(occupants[index].is_live_in(tree));
            assert!(
                matches!(&action.action, UiAction::Trigger { action, payload: Some(value), .. }
                if *action == event && value.as_i64() == Some(1))
            );
        }
    }
}

#[cfg(feature = "hot-reload")]
#[test]
fn removing_a_host_slot_retires_an_omitted_child_unless_it_has_moved() {
    const PARENT: &str = r#"@fret(1)
export component Main() {
    host_slot &old(key: "old")
    host_slot &kept(key: "kept")
}
"#;
    const REPLACEMENT: &str = r#"@fret(1)
export component Main() { host_slot &kept(key: "kept") }
"#;
    const CHILD: &str = r#"@fret(1)
export component Main() {
    state saved: String = "draft"
    out caption: String = saved
    text &editor(saved)
    row
}
"#;

    for (moved, supplied) in [(true, false), (false, false), (false, true)] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut parent = mount(&mut tree, &mut store, "parent", PARENT);
        let mut child = mount(&mut tree, &mut store, "child", CHILD);
        let root = child.root();
        let mut authored = child.live_nodes().collect::<Vec<_>>();
        authored.sort_unstable();
        assert_eq!(child.output("caption"), Some(&"draft".into()));
        let old = parent.named_node("old").unwrap();
        let kept = parent.named_node("kept").unwrap();
        let wrapper = tree
            .spawn_child(old, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.append_child(wrapper, root).unwrap();
        child.take_delta(&mut store);
        if moved {
            tree.append_child(kept, root).unwrap();
        }

        let replacement = parse_blueprint(REPLACEMENT).unwrap();
        if supplied {
            store
                .reload_mount_group_with(&mut tree, &mut parent, replacement, [&mut child], &mut ())
                .unwrap();
        } else {
            patch_blueprint(&mut tree, &mut store, &mut parent, replacement).unwrap();
        }

        assert_eq!(parent.named_node("kept"), Some(kept));
        assert!(tree.kind(old).is_none());
        assert!(tree.kind(wrapper).is_none());
        if moved {
            assert_eq!(tree.parent(root), Some(kept));
            assert!(child.tracks_changes(&store));
            assert_eq!(child.output("caption"), Some(&"draft".into()));
            assert!(child.take_delta(&mut store).removed.is_empty());
        } else {
            assert!(tree.kind(root).is_none());
            let retired = !child.tracks_changes(&store);
            let replacement = mount(&mut tree, &mut store, "child", CHILD);
            assert!(retired);
            assert!(child.flush(&mut tree, &mut store).is_err());
            assert!(tree.kind(replacement.root()).is_some());
            assert_eq!(child.take_delta(&mut store).removed, authored);
            assert!(child.take_delta(&mut store).removed.is_empty());
        }
    }
}

#[test]
fn direct_bundle_rejection_rolls_back_the_source_peer_ingress_and_queued_actions() {
    use fret_data::runtime::{BundleMountOptions, FretBundle};
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    let initial = UiValue::from(vec![1_i64.into()]);
    assert!(store.set(rows, initial.clone()));
    let mut source = mount(
        &mut tree,
        &mut store,
        "peer",
        r#"@fret(1)
extern readonly rows: List<Int>
action source_clicked()
export component Main() {
    col &list { for row in rows key row { text(f"{row}") } }
    button &button { on click => emit source_clicked() }
}
"#,
    );
    let mut binary = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: List<Int>
action binary_clicked()
export component Main() {
    col &bounded {
        for group in [0] key group {
            for row in rows key row @bounded(max: 2) { text(f"{row}") }
        }
    }
    button &button { on click => emit binary_clicked() }
}
"#,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default()
            .with_extern_paths(&[rows])
            .with_actions(&["binary_clicked"]),
    )
    .unwrap();
    let ingress = store.enable_ingress();
    let source_list = source.named_node("list").unwrap();
    let binary_list = binary.named_node("bounded").unwrap();
    let original = [source_list, binary_list].map(|list| tree.children(list).to_vec());
    let revision = store.value_revision();
    ingress.submit(
        rows,
        UiValue::from(vec![1_i64.into(), 2_i64.into(), 3_i64.into()]),
    );
    for button in [
        source.named_node("button").unwrap(),
        binary.named_node("button").unwrap(),
    ] {
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    }
    let error = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap_err();
    assert!(error.to_string().contains("@bounded maximum"), "{error}");
    assert_eq!(store.value_revision(), revision);
    assert_eq!(store.get(rows), Some(&initial));
    assert_eq!(
        [source_list, binary_list].map(|list| tree.children(list).to_vec()),
        original
    );
    assert!(tree.has_input_output());
    assert!(!ingress.is_empty());

    ingress.submit(rows, UiValue::from(vec![1_i64.into(), 2_i64.into()]));
    let published = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    let names: Vec<_> = published
        .into_actions()
        .map(|action| match action {
            UiAction::Trigger { action, .. } => {
                store.action_interner().resolve(action).unwrap().to_owned()
            }
            other => panic!("unexpected action {other:?}"),
        })
        .collect();
    assert_eq!(names, ["source_clicked", "binary_clicked"]);
    for (list, original) in [source_list, binary_list].into_iter().zip(original) {
        assert_eq!(tree.children(list).len(), 2);
        assert_eq!(&tree.children(list)[..1], original);
    }
    assert!(ingress.is_empty());
    assert!(!tree.has_input_output());
}

#[test]
fn mixed_scope_quota_rejection_keeps_both_mounts_and_their_input() {
    use fret_core::runtime::ThemeContextId;
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    const APP: &str = r#"@fret(1)
extern readonly shown: Bool
action clicked()
tokens Palette { enabled: Bool = false }
theme active for Palette { enabled = true }
export component Main() {
    col &panel {
        button &button { on click => emit clicked() }
        if shown { frame &themed @theme(apply: active) }
    }
}
"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    let binary_shown = store.path("binary_shown");
    assert!(store.set(shown, false.into()));
    assert!(store.set(binary_shown, false.into()));
    let mut source = mount(&mut tree, &mut store, "scope_quota", APP);
    let mut binary = FretBundle::compile_single_module(&APP.replace("shown", "binary_shown"))
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[binary_shown])
                .with_actions(&["clicked"]),
        )
        .unwrap();
    let mut reserved = NodeId::default();
    for _ in 0..u16::MAX {
        reserved = tree.spawn(NodeKind::Box, NodeStyle::default());
        assert!(
            tree.mount_theme_scope(reserved, ThemeContextId(0), [0; 4])
                .is_some()
        );
    }
    assert!(tree.reserve_theme_scope_replacement(1, |_| false));
    assert!(!tree.reserve_theme_scope_replacement(2, |_| false));
    let _ = source.take_delta(&mut store);
    let _ = binary.take_delta();

    let panels = [
        source.named_node("panel").unwrap(),
        binary.named_node("panel").unwrap(),
    ];
    let before = panels.map(|panel| tree.children(panel).to_vec());
    let buttons = [
        source.named_node("button").unwrap(),
        binary.named_node("button").unwrap(),
    ];
    for button in buttons {
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    }
    let ingress = store.enable_ingress();
    ingress.submit(shown, true.into());
    ingress.submit(binary_shown, true.into());
    let error = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap_err();
    assert!(error.to_string().contains("quota"), "{error}");
    assert_eq!(panels.map(|panel| tree.children(panel).to_vec()), before);
    assert!(source.named_node("themed").is_none());
    assert!(binary.named_node("themed").is_none());
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(binary.take_delta(), MountDelta::default());
    assert_eq!(store.get(shown), Some(&false.into()));
    assert_eq!(store.get(binary_shown), Some(&false.into()));
    assert!(tree.has_input_output());
    assert!(!ingress.is_empty());

    assert!(tree.unmount_theme_scope(reserved));
    let actions = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap()
        .into_actions()
        .map(|action| match action {
            UiAction::Trigger { source, action, .. } => {
                assert_eq!(store.action_interner().resolve(action), Some("clicked"));
                source
            }
            other => panic!("unexpected action {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(actions, buttons);
    for node in [
        source.named_node("themed").unwrap(),
        binary.named_node("themed").unwrap(),
    ] {
        assert!(tree.node_theme_scope(node).is_some());
    }
    assert!(ingress.is_empty());
    assert!(!tree.has_input_output());
    assert!(
        store
            .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
            .unwrap()
            .actions
            .is_empty()
    );

    assert!(store.set(shown, false.into()));
    store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert!(
        tree.mount_theme_scope(reserved, ThemeContextId(0), [0; 4])
            .is_some()
    );
    assert!(!tree.reserve_theme_scope_replacement(1, |_| false));
    assert!(store.set(shown, true.into()));
    assert!(store.set(binary_shown, false.into()));
    store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert!(source.named_node("themed").is_some());
    assert!(binary.named_node("themed").is_none());
}

#[test]
fn mixed_publication_rejects_new_theme_anchors_under_a_live_exit_snapshot() {
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut source = mount(
        &mut tree,
        &mut store,
        "theme_peer",
        r#"@fret(1)
extern readonly shown: Bool
action source_clicked() = "source.clicked"
export component Main() {
    button &button { on click => emit source_clicked() }
    if shown { frame &detail }
}
"#,
    );
    let mut binary = FretBundle::compile_single_module(
        r##"@fret(1)
extern readonly shown: Bool
action binary_clicked() = "binary.clicked"
tokens Palette { ink: Color = #000 }
theme light for Palette { ink = #fff }
export component Main() {
    button &button { on click => emit binary_clicked() }
    col &panel {
        if shown { frame &detail(bg: $Palette.ink) @theme(apply: light) }
    }
}
"##,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default()
            .with_extern_paths(&[shown])
            .with_actions(&["binary.clicked"]),
    )
    .unwrap();
    let panel = binary.named_node("panel").unwrap();
    let parents = [source.root(), binary.root(), panel];
    let children = parents.map(|parent| tree.children(parent).to_vec());
    assert!(tree.reserve_exit_snapshots(1));
    let exit = tree.begin_exit_snapshot(panel, 1).unwrap();
    let buttons = [
        source.named_node("button").unwrap(),
        binary.named_node("button").unwrap(),
    ];
    for button in buttons {
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    }
    let queued = tree.pending_actions().len();
    let occupants = buttons.map(|button| tree.occupant_id(button));
    let _ = source.take_delta(&mut store);
    let _ = binary.take_delta();
    let ingress = store.enable_ingress();
    ingress.submit(shown, true.into());
    let revision = store.value_revision();

    let error = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap_err();
    assert!(
        error
            .message
            .contains("theme anchor is inside an exiting snapshot"),
        "{error}"
    );
    assert_eq!(
        parents.map(|parent| tree.children(parent).to_vec()),
        children
    );
    assert_eq!(buttons.map(|button| tree.occupant_id(button)), occupants);
    assert!(tree.is_exiting_snapshot(panel));
    assert_eq!(source.named_node("detail"), None);
    assert_eq!(binary.named_node("detail"), None);
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(binary.take_delta(), MountDelta::default());
    assert_eq!(store.publication_stage(), None);
    assert_eq!(store.value_revision(), revision);
    assert_eq!(store.get(shown), Some(&false.into()));
    assert_eq!(tree.pending_actions().len(), queued);
    assert!(tree.has_input_output());
    assert!(!ingress.is_empty());

    assert!(tree.cancel_exit_snapshot(exit));
    let accepted = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    let actions = accepted
        .into_actions()
        .map(|action| match action {
            UiAction::Trigger { action, source, .. } => {
                (source, store.action_interner().resolve(action).unwrap())
            }
            other => panic!("unexpected action {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actions,
        [
            (buttons[0], "source.clicked"),
            (buttons[1], "binary.clicked")
        ]
    );
    assert!(!tree.has_input_output());
    assert!(ingress.is_empty());
    assert!(source.named_node("detail").is_some());
    assert!(
        tree.node_theme_scope(binary.named_node("detail").unwrap())
            .is_some()
    );
}

#[test]
fn mixed_publication_admits_new_theme_anchors_only_after_the_branch_reopens() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [shown, keep_panel] = ["shown", "keep_panel"].map(|name| store.path(name));
    assert!(store.set(shown, false.into()));
    assert!(store.set(keep_panel, true.into()));
    let mut source = mount(
        &mut tree,
        &mut store,
        "exiting_parent",
        r#"@fret(1)
extern readonly shown: Bool
extern readonly keep_panel: Bool
keyframes fade { from { opacity: 1.0 }; to { opacity: 0.0 } }
export component Main() {
    if keep_panel {
        col &panel(w: 100px, h: 100px)
            @animation(frames: fade, duration: 100ms, track: "fade", phase: .exit)
    }
    if shown { frame &detail }
}
"#,
    );
    let panel = source.named_node("panel").unwrap();
    let mut binary = FretBundle::compile_single_module(
        r##"@fret(1)
extern readonly shown: Bool
tokens Palette { ink: Color = #000 }
theme light for Palette { ink = #fff }
export component Main() {
    if shown { col { frame &detail(bg: $Palette.ink) @theme(apply: light) } }
}
"##,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default()
            .with(|options| options.parent = Some(panel))
            .with_extern_paths(&[shown]),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 120.0])));
    assert!(tree.bounds(panel).is_some());
    assert!(tree.can_retain_exit(panel));
    let _ = source.take_delta(&mut store);
    let _ = binary.take_delta();
    let ingress = store.enable_ingress();
    ingress.submit(keep_panel, false.into());
    ingress.submit(shown, true.into());

    let error = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap_err();
    assert_eq!(source.named_node("panel"), Some(panel), "{error}");
    assert!(
        error
            .message
            .contains("theme anchor is inside an exiting snapshot"),
        "{error}"
    );
    assert_eq!(source.named_node("detail"), None);
    assert_eq!(binary.named_node("detail"), None);
    assert!(tree.children(binary.root()).is_empty());
    assert!(!tree.is_exiting_snapshot(panel));
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(binary.take_delta(), MountDelta::default());
    assert_eq!(store.get(shown), Some(&false.into()));
    assert_eq!(store.get(keep_panel), Some(&true.into()));
    assert!(!ingress.is_empty());

    ingress.submit(shown, false.into());
    store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert!(tree.is_exiting_snapshot(panel));
    assert_eq!(tree.parent(binary.root()), Some(panel));
    assert!(ingress.is_empty());

    ingress.submit(keep_panel, true.into());
    ingress.submit(shown, true.into());
    store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert_eq!(source.named_node("panel"), Some(panel));
    assert!(!tree.is_exiting_snapshot(panel));
    assert_eq!(tree.parent(binary.root()), Some(panel));
    assert!(source.named_node("detail").is_some());
    let detail = binary.named_node("detail").unwrap();
    assert!(tree.node_theme_scope(detail).is_some());
    assert!(ingress.is_empty());
}

#[test]
fn mixed_publication_rejects_theme_anchors_under_a_cascading_portal_exit() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [open, shown] = ["open", "shown"].map(|name| store.path(name));
    assert!(store.set(open, true.into()));
    assert!(store.set(shown, false.into()));
    let mut source = mount(
        &mut tree,
        &mut store,
        "nested_portals",
        r#"@fret(1)
extern readonly open: Bool
extern readonly shown: Bool
action clicked()
keyframes fade { from { opacity: 1.0 }; to { opacity: 0.0 } }
export component Main() {
    button &button { on click => emit clicked() }
    if shown { frame &detail }
    stack &outer_host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &outer(w: 80px, h: 80px, open: open) @portal(to: &outer_host) {
            frame &anchor(w: 20px, h: 20px)
        }
        col &inner(w: 40px, h: 40px) @portal(to: &outer_host) @anchor_to(&anchor)
            @animation(frames: fade, duration: 100ms, track: "fade", phase: .exit)
    }
}
"#,
    );
    let [outer, inner, button] =
        ["outer", "inner", "button"].map(|name| source.named_node(name).unwrap());
    let mut binary = FretBundle::compile_single_module(
        r##"@fret(1)
extern readonly shown: Bool
tokens Palette { ink: Color = #000 }
theme light for Palette { ink = #fff }
export component Main() {
    if shown { frame &detail(bg: $Palette.ink) @theme(apply: light) }
}
"##,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default()
            .with(|options| options.parent = Some(inner))
            .with_extern_paths(&[shown]),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 120.0])));
    let _ = source.take_delta(&mut store);
    let _ = binary.take_delta();
    let openings = [outer, inner].map(|id| tree.opening_id(id).unwrap());
    assert_eq!(
        tree.presentation_layer(openings[1]).unwrap().parent_layer,
        Some(outer)
    );
    assert!(!tree.can_retain_exit(outer));
    assert!(tree.can_retain_exit(inner));
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    let ingress = store.enable_ingress();
    ingress.submit(open, false.into());
    ingress.submit(shown, true.into());
    let parents = [source.root(), inner, binary.root()];
    let children = parents.map(|node| tree.children(node).to_vec());
    let revision = store.value_revision();

    let error = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap_err();
    assert!(
        error
            .message
            .contains("theme anchor is inside an exiting snapshot"),
        "{error}"
    );
    assert_eq!(parents.map(|node| tree.children(node).to_vec()), children);
    assert_eq!(
        [outer, inner].map(|id| tree.opening_id(id).unwrap()),
        openings
    );
    assert!(!tree.is_exiting_snapshot(inner));
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(binary.take_delta(), MountDelta::default());
    assert_eq!(store.value_revision(), revision);
    assert_eq!(store.get(open), Some(&true.into()));
    assert_eq!(store.get(shown), Some(&false.into()));
    assert!(tree.has_input_output());
    assert!(!ingress.is_empty());

    ingress.submit(shown, false.into());
    let published = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert_eq!(published.actions.len(), 1);
    assert!(tree.layer_surface(outer).is_none());
    assert!(tree.is_exit_snapshot_root(inner));
    assert!(ingress.is_empty());
}

#[test]
fn resident_theme_rows_wait_for_their_exiting_container_to_reopen() {
    use fret_data::{
        BlueprintError, VirtualRowPool,
        patch::{MountPublication, PreparedRowWindow, ResidentMountCandidate},
    };
    use smallvec::SmallVec;

    struct Resident {
        container: NodeId,
        pool: VirtualRowPool<u32>,
        plan: Option<PreparedRowWindow<u32>>,
    }

    impl MountPublication for Resident {
        fn has_resident_mounts(&self, _: &MountedBlueprint, _: bool) -> bool {
            true
        }

        fn prepare_resident_mounts(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &MountedBlueprint,
            _: &ResidentMountCandidate<'_>,
        ) -> Result<SmallVec<[NodeId; 4]>, BlueprintError> {
            self.plan = Some(
                self.pool
                    .prepare_window(
                        tree,
                        store,
                        self.container,
                        [(1, &[][..]), (2, &[][..])],
                        false,
                    )
                    .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?,
            );
            Ok(SmallVec::new())
        }

        fn publish_resident_mounts(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &MountedBlueprint,
        ) {
            self.pool
                .publish_window(tree, store, self.plan.take().unwrap());
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut source = mount(
        &mut tree,
        &mut store,
        "resident_themes",
        r##"@fret(1)
tokens Palette { ink: Color = #000 }
theme light for Palette { ink = #fff }
export component Row() { frame &card(bg: $Palette.ink) @theme(apply: light) }
export component Main() { col &panel }
"##,
    );
    let container = source.named_node("panel").unwrap();
    let mut resident = Resident {
        container,
        pool: VirtualRowPool::new(source.module().clone(), "Row", 2, [] as [&str; 0]),
        plan: None,
    };
    resident
        .pool
        .reconcile(&mut tree, &mut store, container, [(1, &[][..])])
        .unwrap();
    let first = resident.pool.slot_token(&1).unwrap();
    let _ = source.take_delta(&mut store);
    assert!(tree.reserve_exit_snapshots(1));
    let exit = tree.begin_exit_snapshot(container, 1).unwrap();
    let revision = store.value_revision();

    let error = store
        .publish_mounts_with(&mut tree, [&mut source], None, true, &mut resident)
        .unwrap_err();
    assert!(
        error
            .message
            .contains("theme anchor is inside an exiting snapshot"),
        "{error}"
    );
    assert_eq!(tree.children(container), [first.occupant().node]);
    assert_eq!(resident.pool.slot_token(&1), Some(first));
    assert!(resident.pool.slot_token(&2).is_none());
    assert!(tree.is_exiting_snapshot(container));
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(store.value_revision(), revision);

    assert!(tree.cancel_exit_snapshot(exit));
    store
        .publish_mounts_with(&mut tree, [&mut source], None, true, &mut resident)
        .unwrap();
    assert_eq!(resident.pool.slot_token(&1), Some(first));
    let second = resident.pool.row_mount(&2).unwrap();
    assert_eq!(
        tree.children(container),
        [first.occupant().node, second.root()]
    );
    assert!(
        tree.node_theme_scope(second.named_node("card").unwrap())
            .is_some()
    );
}

#[test]
fn initial_theme_rows_wait_for_their_exiting_ancestor_to_reopen() {
    use fret_data::{
        BlueprintError, VirtualRowPool,
        patch::{MountPublication, PreparedRowPoolMount, ResidentMountCandidate},
    };
    use smallvec::SmallVec;

    struct Resident {
        container: NodeId,
        pool: VirtualRowPool<u32>,
        plan: Option<PreparedRowPoolMount<u32>>,
    }

    impl MountPublication for Resident {
        fn has_resident_mounts(&self, _: &MountedBlueprint, _: bool) -> bool {
            true
        }

        fn prepare_resident_mounts(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &MountedBlueprint,
            _: &ResidentMountCandidate<'_>,
        ) -> Result<SmallVec<[NodeId; 4]>, BlueprintError> {
            self.plan = Some(
                self.pool
                    .prepare_initial_window(
                        tree,
                        store,
                        self.container,
                        (Default::default(), false),
                        [(Some(1), &[][..], None)],
                        |_, _| Ok(()),
                    )
                    .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?,
            );
            Ok(SmallVec::new())
        }

        fn publish_resident_mounts(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &MountedBlueprint,
        ) {
            self.pool.publish_initial_window(
                tree,
                store,
                self.container,
                self.plan.take().unwrap(),
            );
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut source = mount(
        &mut tree,
        &mut store,
        "initial_row_themes",
        r##"@fret(1)
tokens Palette { ink: Color = #000 }
theme light for Palette { ink = #fff }
export component Row() { frame &card(bg: $Palette.ink) @theme(apply: light) }
export component Main() { col &ancestor { col &panel } }
"##,
    );
    let [ancestor, container] = ["ancestor", "panel"].map(|name| source.named_node(name).unwrap());
    let mut resident = Resident {
        container,
        pool: VirtualRowPool::new(source.module().clone(), "Row", 1, [] as [&str; 0])
            .with_presenting_surface(source.presenting_surface()),
        plan: None,
    };
    let _ = source.take_delta(&mut store);
    assert!(tree.reserve_exit_snapshots(1));
    let exit = tree.begin_exit_snapshot(ancestor, 1).unwrap();
    let revision = store.value_revision();

    let error = store
        .publish_mounts_with(&mut tree, [&mut source], None, true, &mut resident)
        .unwrap_err();
    assert!(
        error
            .message
            .contains("theme anchor is inside an exiting snapshot"),
        "{error}"
    );
    assert!(tree.is_exiting_snapshot(container));
    assert!(tree.children(container).is_empty());
    assert_eq!(resident.pool.resident_slots(), 0);
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(store.value_revision(), revision);

    assert!(tree.cancel_exit_snapshot(exit));
    store
        .publish_mounts_with(&mut tree, [&mut source], None, true, &mut resident)
        .unwrap();
    let row = resident.pool.row_mount(&1).unwrap();
    assert_eq!(tree.children(container), [row.root()]);
    assert!(
        tree.node_theme_scope(row.named_node("card").unwrap())
            .is_some()
    );
}

#[test]
fn full_theme_pool_admits_mixed_additions_and_releases_in_either_parent_order() {
    use fret_core::runtime::ThemeContextId;
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    const APP: &str = r##"@fret(1)
extern readonly changed: Bool
tokens Palette { ink: Color = #000 }
theme tint for Palette { ink = #fff }
export component Main() {
    if changed { frame &added @theme(apply: tint) }
}
"##;
    let donor = APP.replace("    if changed", "    if !changed {\n        frame &first @theme(apply: tint)\n        frame &second @theme(apply: tint)\n    }\n    if changed");
    for source_first in [true, false] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let changed = store.path("changed");
        assert!(store.set(changed, false.into()));
        let mut source = mount(&mut tree, &mut store, "scope_receiver", APP);
        let mut binary = FretBundle::compile_single_module(&donor)
            .unwrap()
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[changed]),
            )
            .unwrap();
        let before = ["first", "second"].map(|name| binary.named_node(name).unwrap());
        let parent = tree.spawn(NodeKind::Box, NodeStyle::default());
        let later = if source_first {
            binary.root()
        } else {
            source.root()
        };
        tree.append_child(parent, later).unwrap();
        for _ in 0..(usize::from(u16::MAX) - 1) {
            let node = tree.spawn(NodeKind::Box, NodeStyle::default());
            assert!(
                tree.mount_theme_scope(node, ThemeContextId(0), [0; 4])
                    .is_some()
            );
        }
        assert!(!tree.reserve_theme_scope_replacement(1, |_| false));
        assert!(store.set(changed, true.into()));
        store
            .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
            .unwrap();
        assert!(before.into_iter().all(|node| tree.kind(node).is_none()));
        for node in [
            source.named_node("added").unwrap(),
            binary.named_node("added").unwrap(),
        ] {
            assert!(tree.node_theme_scope(node).is_some());
        }
        assert!(!tree.reserve_theme_scope_replacement(1, |_| false));
    }
}

#[test]
fn mixed_publication_swaps_portal_occupancy_at_quota_in_both_directions() {
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    const APP: &str = r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        if shown { frame &popup(w: 20px, h: 20px) @portal(to: &host) }
    }
}
"#;
    let retained = |property| {
        APP.replace(
            "if shown { frame &popup(w: 20px, h: 20px) @portal(to: &host) }",
            &format!("frame &popup(w: 20px, h: 20px, {property}: shown) @portal(to: &host)"),
        )
    };
    for (app, retains_node) in [
        (APP, false),
        (retained("open").as_str(), true),
        (retained("visible").as_str(), true),
    ] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let [source_open, binary_open] = ["shown", "binary_shown"].map(|name| store.path(name));
        assert!(store.set(source_open, false.into()));
        assert!(store.set(binary_open, false.into()));
        let mut source = mount(&mut tree, &mut store, "overlay_swap", app);
        let mut binary = FretBundle::compile_single_module(&app.replace("shown", "binary_shown"))
            .unwrap()
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[binary_open]),
            )
            .unwrap();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let lifetime = std::sync::Arc::new(());
        tree.set_mount_interaction_limits(root, std::sync::Arc::downgrade(&lifetime), 1, 0)
            .unwrap();
        tree.append_child(root, source.root()).unwrap();
        tree.append_child(root, binary.root()).unwrap();
        let retained_nodes = [source.named_node("popup"), binary.named_node("popup")];
        let ingress = store.enable_ingress();
        for source_wins in [true, false, true] {
            ingress.submit(source_open, source_wins.into());
            ingress.submit(binary_open, (!source_wins).into());
            store
                .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
                .unwrap();
            let nodes = [source.named_node("popup"), binary.named_node("popup")];
            let winner = nodes[usize::from(!source_wins)].unwrap();
            assert_eq!(tree.layer_surface(winner), Some(root));
            assert!(tree.opening_id(winner).is_some());
            assert_eq!(
                tree.layers()
                    .paint_order()
                    .map(|layer| layer.root)
                    .collect::<Vec<_>>(),
                [winner]
            );
            if retains_node {
                assert_eq!(nodes, retained_nodes);
                let loser = nodes[usize::from(source_wins)].unwrap();
                assert!(tree.opening_id(loser).is_none());
            } else {
                assert_eq!(nodes[usize::from(source_wins)], None);
            }
            assert!(ingress.is_empty());
        }
    }
}

#[test]
fn mixed_publication_admits_openings_against_the_shared_mount_limit() {
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    const APP: &str = r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        if shown { frame &popup(w: 20px, h: 20px) @portal(to: &host) }
    }
}
"#;
    let retained = APP.replace(
        "if shown { frame &popup(w: 20px, h: 20px) @portal(to: &host) }",
        "frame &popup(w: 20px, h: 20px, open: shown) @portal(to: &host)",
    );
    for (app, initially_present) in [(APP, false), (&retained, true)] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = ["shown", "binary_shown"].map(|name| store.path(name));
        for path in paths {
            assert!(store.set(path, false.into()));
        }
        let mut source = mount(&mut tree, &mut store, "overlay_quota", app);
        let mut binary = FretBundle::compile_single_module(&app.replace("shown", "binary_shown"))
            .unwrap()
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths[1..]),
            )
            .unwrap();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let lifetime = std::sync::Arc::new(());
        tree.set_mount_interaction_limits(root, std::sync::Arc::downgrade(&lifetime), 1, 0)
            .unwrap();
        tree.append_child(root, source.root()).unwrap();
        tree.append_child(root, binary.root()).unwrap();
        let before = [source.named_node("popup"), binary.named_node("popup")];
        assert_eq!(before.map(|node| node.is_some()), [initially_present; 2]);
        let _ = source.take_delta(&mut store);
        let _ = binary.take_delta();
        let ingress = store.enable_ingress();
        for path in paths {
            ingress.submit(path, true.into());
        }
        let error = store
            .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
            .unwrap_err();
        assert!(
            error.to_string().contains("Overlays limit of 1 exceeded"),
            "{error}"
        );
        assert_eq!(source.take_delta(&mut store), MountDelta::default());
        assert_eq!(binary.take_delta(), MountDelta::default());
        assert!(tree.layers().paint_order().next().is_none());
        assert_eq!(
            [source.named_node("popup"), binary.named_node("popup")],
            before
        );
        assert!(
            paths
                .into_iter()
                .all(|path| store.get(path) == Some(&false.into()))
        );
        assert!(!ingress.is_empty());

        tree.set_mount_interaction_limits(root, std::sync::Arc::downgrade(&lifetime), 2, 0)
            .unwrap();
        store
            .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
            .unwrap();
        assert!(ingress.is_empty());
        let popups = [
            source.named_node("popup").unwrap(),
            binary.named_node("popup").unwrap(),
        ];
        for (node, previous) in popups.into_iter().zip(before) {
            assert_eq!(tree.layer_surface(node), Some(root));
            if let Some(previous) = previous {
                assert_eq!(node, previous);
            }
        }
    }
}

#[test]
fn mixed_publication_checks_choreography_writers_before_projecting_peers() {
    use fret_core::behaviors::MotionProperty;
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [shown, playing] = ["shown", "playing"].map(|name| store.path(name));
    assert!(store.set(shown, false.into()));
    assert!(store.set(playing, false.into()));
    let mut source = mount(
        &mut tree,
        &mut store,
        "choreography_peer",
        r#"@fret(1)
extern readonly shown: Bool
action clicked()
export component Main() {
    button &button { on click => emit clicked() }
    if shown { frame &entered }
}
"#,
    );
    let mut binary = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly playing: Bool
keyframes fade { from { opacity: 1.0 } to { opacity: 0.25 } }
export component Main() {
    choreography flow(playing) {
        from false -> true { &card { play fade duration: 100ms curve: .linear } }
    }
    frame &card(opacity: 1.0)
}
"#,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default().with_extern_paths(&[playing]),
    )
    .unwrap();
    let card = binary.named_node("card").unwrap();
    let lease = tree
        .lease_motion_sample(card, MotionProperty::Opacity)
        .unwrap();
    let button = source.named_node("button").unwrap();
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    let _ = source.take_delta(&mut store);
    let _ = binary.take_delta();
    let ingress = store.enable_ingress();
    ingress.submit(shown, true.into());
    ingress.submit(playing, true.into());
    let error = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap_err();
    assert!(error.to_string().contains("exclusive writer"), "{error}");
    assert_eq!(tree.children(source.root()), [button]);
    assert_eq!(binary.named_node("card"), Some(card));
    assert!(tree.motion_sample_lease_live(lease));
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(binary.take_delta(), MountDelta::default());
    assert!(tree.has_input_output());
    assert!(!ingress.is_empty());
    assert_eq!(store.get(shown), Some(&false.into()));
    assert_eq!(store.get(playing), Some(&false.into()));

    assert!(tree.release_motion_sample(lease));
    let published = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert_eq!(published.actions.len(), 1);
    assert!(source.named_node("entered").is_some());
    assert_eq!(binary.named_node("card"), Some(card));
    assert!(ingress.is_empty());
    assert!(!tree.has_input_output());
}

#[test]
fn staged_window_swap_does_not_bypass_admission_of_other_dirty_bindings() {
    use fret_core::behaviors::MotionProperty;
    use fret_data::{
        ValueKey,
        patch::{VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize},
        runtime::{BundleMountOptions, FretBundle},
    };

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [shown, playing] = ["shown", "playing"].map(|name| store.path(name));
    assert!(store.set(shown, false.into()));
    assert!(store.set(playing, false.into()));
    let snapshot = |revision, keys: [u64; 2]| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            keys.into_iter()
                .map(|key| (ValueKey::U64(key), i64::try_from(key).unwrap().into()))
                .collect(),
            0..2,
            VirtualRowSize::Fixed(20.0),
        )
        .unwrap()
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("items", snapshot(1, [7, 8])).unwrap();
    let mut source = parse_blueprint(
        r#"@fret(1)
extern readonly items: VirtualAdapter<Int>
extern readonly playing: Bool
action clicked()
keyframes fade { from { opacity: 1.0 } to { opacity: 0.25 } }
export component Main() {
    choreography flow(playing) {
        from false -> true { &card { play fade duration: 100ms curve: .linear } }
    }
    button &card(opacity: 1.0) { on click => emit clicked() }
    scroll_view &list(w: 120px, h: 80px) {
        for item in @virtual(items, extent: 20px, capacity: 2, overscan: 0) {
            text(f"{item}")
        }
    }
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount_with_virtual_adapters(
        &mut tree,
        &mut store,
        "Main",
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
        adapters,
    )
    .unwrap();
    let mut binary = FretBundle::compile_single_module(CONDITIONAL)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[shown]),
        )
        .unwrap();
    tree.append_child(binary.root(), source.root()).unwrap();
    store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    let _ = source.take_delta(&mut store);
    let _ = binary.take_delta();
    let list = source.named_node("list").unwrap();
    let [first, second]: [_; 2] = tree.children(list).try_into().unwrap();
    let card = source.named_node("card").unwrap();
    let lease = tree
        .lease_motion_sample(card, MotionProperty::Opacity)
        .unwrap();
    assert!(tree.trigger(card, &EventKind::Click, ChangeSource::Mouse));
    source
        .set_virtual_adapter("items", snapshot(2, [8, 7]))
        .unwrap();
    let ingress = store.enable_ingress();
    ingress.submit(shown, true.into());
    ingress.submit(playing, true.into());

    let error = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap_err();
    assert!(error.to_string().contains("exclusive writer"), "{error}");
    assert_eq!(tree.children(list), [first, second]);
    assert!(binary.named_node("detail").is_none());
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(binary.take_delta(), MountDelta::default());
    assert!(tree.has_input_output());
    assert!(!ingress.is_empty());
    assert_eq!(store.get(shown), Some(&false.into()));
    assert_eq!(store.get(playing), Some(&false.into()));

    assert!(tree.release_motion_sample(lease));
    let published = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert_eq!(published.actions.len(), 1);
    assert_eq!(tree.children(list), [second, first]);
    assert!(binary.named_node("detail").is_some());
    assert!(ingress.is_empty());
    assert!(!tree.has_input_output());
}

#[test]
fn same_key_virtual_portal_opening_obeys_the_joint_overlay_limit() {
    for portal in [
        r#"frame(key: "popup", w: 20px, h: 20px, open: item) @portal(to: &host)"#,
        r#"frame &anchor(w: 20px, h: 20px, disabled: !item)
           frame(key: "popup", w: 20px, h: 20px) @portal(to: &host) @anchor_to(&anchor)"#,
        r#"frame &anchor(w: 20px, h: 20px) { when !item { a11y: .decorative } }
           frame(key: "popup", w: 20px, h: 20px) @portal(to: &host) @anchor_to(&anchor)"#,
    ] {
        assert_atomic_virtual_portal_opening(portal);
    }
}

fn assert_atomic_virtual_portal_opening(portal: &str) {
    use fret_data::{
        ValueKey,
        patch::{VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize},
        runtime::{BundleMountOptions, FretBundle},
    };

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [busy, shown] = ["busy", "shown"].map(|name| store.path(name));
    assert!(store.set(busy, false.into()));
    assert!(store.set(shown, false.into()));
    let snapshot = |revision, open: bool| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            vec![(ValueKey::U64(7), open.into())],
            0..1,
            VirtualRowSize::Fixed(20.0),
        )
        .unwrap()
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, false)).unwrap();
    let app = r#"@fret(1)
extern readonly rows: VirtualAdapter<Bool>
action clicked()
export component Main() {
    button &button { on click => emit clicked() }
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        scroll_view &list(w: 80px, h: 80px) {
            for item in @virtual(rows, extent: 20px, capacity: 1, overscan: 0) {
                row &row {
                    $PORTAL
                }
            }
        }
    }
}
"#;
    let mut source = parse_blueprint(&app.replace("$PORTAL", portal))
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount_with_virtual_adapters(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
            adapters,
        )
        .unwrap();
    let mut binary = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly busy: Bool
extern readonly shown: Bool
export component Main() {
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &popup(w: 20px, h: 20px, open: busy) @portal(to: &host)
        if shown { frame &detail }
    }
}
"#,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default().with_extern_paths(&[busy, shown]),
    )
    .unwrap();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let lifetime = std::sync::Arc::new(());
    tree.set_mount_interaction_limits(root, std::sync::Arc::downgrade(&lifetime), 1, 0)
        .unwrap();
    tree.append_child(root, source.root()).unwrap();
    tree.append_child(root, binary.root()).unwrap();
    assert!(store.set(busy, true.into()));
    store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    let [list, button] = ["list", "button"].map(|name| source.named_node(name).unwrap());
    let [row]: [_; 1] = tree.children(list).try_into().unwrap();
    let popup = tree.find_by_key(row, "popup").unwrap();
    let peer = binary.named_node("popup").unwrap();
    let opening = tree.opening_id(peer).unwrap();
    let occupant = tree.occupant_id(row).unwrap();
    assert!(tree.opening_id(popup).is_none());
    let _ = source.take_delta(&mut store);
    let _ = binary.take_delta();
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Mouse));
    source
        .set_virtual_adapter("rows", snapshot(2, true))
        .unwrap();
    let ingress = store.enable_ingress();
    ingress.submit(shown, true.into());
    let revision = store.value_revision();

    let error = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap_err();
    assert!(
        error.message.contains("Overlays limit of 1 exceeded"),
        "{error}"
    );
    assert_eq!(tree.children(list), [row]);
    assert_eq!(tree.occupant_id(row), Some(occupant));
    assert_eq!(tree.opening_id(peer), Some(opening));
    assert!(tree.opening_id(popup).is_none());
    assert!(binary.named_node("detail").is_none());
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(binary.take_delta(), MountDelta::default());
    assert_eq!(store.value_revision(), revision);
    assert_eq!(store.get(shown), Some(&false.into()));
    assert!(tree.has_input_output());
    assert!(!ingress.is_empty());

    ingress.submit(busy, false.into());
    let published = store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert_eq!(published.actions.len(), 1);
    assert_eq!(tree.occupant_id(row), Some(occupant));
    assert!(tree.opening_id(popup).is_some());
    assert!(tree.opening_id(peer).is_none());
    assert!(binary.named_node("detail").is_some());
    assert!(ingress.is_empty());
    assert!(!tree.has_input_output());
}

#[test]
fn retained_pooled_row_and_peer_swap_portals_at_the_shared_limit() {
    use fret_data::{
        BlueprintError, VirtualRowPool,
        patch::{MountPublication, PreparedRowWindow, ResidentMountCandidate},
        runtime::{BundleMountOptions, FretBundle},
    };
    use smallvec::SmallVec;

    struct Resident {
        container: NodeId,
        pool: VirtualRowPool<u32>,
        shown: bool,
        plan: Option<PreparedRowWindow<u32>>,
    }

    impl MountPublication for Resident {
        fn has_resident_mounts(&self, _: &MountedBlueprint, _: bool) -> bool {
            true
        }

        fn prepare_resident_mounts(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &MountedBlueprint,
            _: &ResidentMountCandidate<'_>,
        ) -> Result<SmallVec<[NodeId; 4]>, BlueprintError> {
            let fields = [self.shown.into()];
            let plan = self
                .pool
                .prepare_window(tree, store, self.container, [(7, &fields[..])], true)
                .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?;
            let closing = plan.closing_layers().collect();
            self.plan = Some(plan);
            Ok(closing)
        }

        fn publish_resident_mounts(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &MountedBlueprint,
        ) {
            self.pool
                .publish_window(tree, store, self.plan.take().unwrap());
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut source = mount(
        &mut tree,
        &mut store,
        "row_portal_swap",
        r#"@fret(1)
export component Row() {
    state shown: Bool = true
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &popup(w: 20px, h: 20px, visible: shown) @portal(to: &host)
    }
}
export component Main() { col &list }
"#,
    );
    let mut peer = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &popup(w: 20px, h: 20px, open: shown) @portal(to: &host)
    }
}
"#,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default().with_extern_paths(&[shown]),
    )
    .unwrap();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let lifetime = std::sync::Arc::new(());
    tree.set_mount_interaction_limits(root, std::sync::Arc::downgrade(&lifetime), 1, 0)
        .unwrap();
    let wrapper = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.append_child(root, wrapper).unwrap();
    // The shallower peer publishes before the row, so the swap needs pre-release.
    tree.append_child(wrapper, source.root()).unwrap();
    tree.append_child(root, peer.root()).unwrap();
    let container = source.named_node("list").unwrap();
    let mut resident = Resident {
        container,
        pool: VirtualRowPool::new(source.module().clone(), "Row", 1, ["shown"]),
        shown: true,
        plan: None,
    };
    resident
        .pool
        .reconcile(&mut tree, &mut store, container, [(7, &[true.into()][..])])
        .unwrap();
    let token = resident.pool.slot_token(&7).unwrap();
    let row_popup = resident
        .pool
        .row_mount(&7)
        .unwrap()
        .named_node("popup")
        .unwrap();
    let peer_popup = peer.named_node("popup").unwrap();
    assert!(tree.opening_id(row_popup).is_some());
    assert!(tree.opening_id(peer_popup).is_none());

    let ingress = store.enable_ingress();
    for (row_shown, winner, loser) in [
        (false, peer_popup, row_popup),
        (true, row_popup, peer_popup),
    ] {
        resident.shown = row_shown;
        ingress.submit(shown, (!row_shown).into());
        store
            .publish_mounts_and_bundles_with(
                &mut tree,
                [&mut source],
                [&mut peer],
                None,
                true,
                &mut resident,
            )
            .unwrap();
        assert_eq!(resident.pool.slot_token(&7), Some(token));
        assert_eq!(
            resident.pool.row_mount(&7).unwrap().named_node("popup"),
            Some(row_popup)
        );
        assert!(tree.opening_id(winner).is_some());
        assert!(tree.retained_opening_id(loser).is_none());
        assert_eq!(
            tree.layers()
                .paint_order()
                .map(|layer| layer.root)
                .collect::<Vec<_>>(),
            [winner]
        );
        assert!(ingress.is_empty());
    }
}

#[test]
fn guarded_refresh_releases_a_retained_rows_portal_before_opening_a_new_rows_portal() {
    use fret_data::VirtualRowPool;

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = mount(
        &mut tree,
        &mut store,
        "guarded_portal_swap",
        r#"@fret(1)
export component Row() {
    state shown: Bool = true
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        frame &popup(w: 20px, h: 20px, visible: shown) @portal(to: &host)
    }
}
export component Main() { col &list }
"#,
    );
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let lifetime = std::sync::Arc::new(());
    tree.set_mount_interaction_limits(root, std::sync::Arc::downgrade(&lifetime), 1, 0)
        .unwrap();
    tree.append_child(root, mount.root()).unwrap();
    let list = mount.named_node("list").unwrap();
    let mut pool = VirtualRowPool::new(mount.module().clone(), "Row", 2, ["shown"]);
    let shown = [true.into()];
    pool.reconcile(&mut tree, &mut store, list, [(1, &shown[..])])
        .unwrap();
    let token = pool.slot_token(&1).unwrap();
    let old = pool.row_mount(&1).unwrap().named_node("popup").unwrap();
    let opening = tree.opening_id(old).unwrap();

    assert!(
        pool.refresh_guarded(&tree, &mut store, token, &[false.into()])
            .unwrap()
    );
    assert_eq!(tree.opening_id(old), Some(opening));
    pool.reconcile(
        &mut tree,
        &mut store,
        list,
        [(2, &shown[..]), (1, &shown[..])],
    )
    .unwrap();

    assert_eq!(pool.slot_token(&1), Some(token));
    assert_eq!(pool.row_mount(&1).unwrap().named_node("popup"), Some(old));
    assert!(tree.retained_opening_id(old).is_none());
    let new = pool.row_mount(&2).unwrap().named_node("popup").unwrap();
    assert!(tree.opening_id(new).is_some());
    assert_eq!(
        tree.layers()
            .paint_order()
            .map(|layer| layer.root)
            .collect::<Vec<_>>(),
        [new]
    );
}

#[test]
fn mixed_publication_checks_portals_against_the_live_interaction_mount() {
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut source = mount(&mut tree, &mut store, "portal_peer", CONDITIONAL);
    let mut binary = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .surface) {
        if shown { frame &popup(w: 20px, h: 20px, layer: .modal) @portal(to: &host) }
    }
}
"#,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default().with_extern_paths(&[shown]),
    )
    .unwrap();
    let restricted = tree.spawn(NodeKind::Box, NodeStyle::default());
    let lifetime = std::sync::Arc::new(());
    tree.set_mount_interaction_limits(restricted, std::sync::Arc::downgrade(&lifetime), 2, 0)
        .unwrap();
    tree.append_child(restricted, binary.root()).unwrap();
    let _ = source.take_delta(&mut store);
    let _ = binary.take_delta();
    let ingress = store.enable_ingress();
    ingress.submit(shown, true.into());

    assert!(
        store
            .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
            .is_err()
    );
    assert_eq!(source.take_delta(&mut store), MountDelta::default());
    assert_eq!(binary.take_delta(), MountDelta::default());
    assert!(source.named_node("detail").is_none());
    assert!(binary.named_node("popup").is_none());
    assert!(tree.layers().paint_order().next().is_none());
    assert_eq!(store.get(shown), Some(&false.into()));
    assert!(!ingress.is_empty());

    tree.detach_subtree(binary.root()).unwrap();
    store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();
    assert!(source.named_node("detail").is_some());
    assert_eq!(
        tree.layer_surface(binary.named_node("popup").unwrap()),
        Some(binary.root())
    );
    assert!(ingress.is_empty());
}

#[test]
fn mixed_publication_installs_query_scopes_after_the_candidate_style() {
    use fret_core::layout::{Display, LayoutPass, ViewportMetrics};
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut source = mount(&mut tree, &mut store, "query_peer", CONDITIONAL);
    let mut binary = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    col &host(w: 120px, h: 80px) @container(axis: .inline) {
        if shown {
            frame &reader(w: 20px, h: 20px) {
                when container.w > 100px { w: 44px }
            }
        }
    }
}
"#,
    )
    .unwrap()
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default().with_extern_paths(&[shown]),
    )
    .unwrap();
    let host = binary.named_node("host").unwrap();
    tree.node_mut(host)
        .unwrap()
        .edit_style(|style| style.display = Display::Contents)
        .unwrap();
    assert_eq!(tree.layout_display(host), Some(Display::Contents));

    let ingress = store.enable_ingress();
    ingress.submit(shown, true.into());
    store
        .publish_frame_with_bundles(&mut tree, [&mut source], [&mut binary])
        .unwrap();

    assert!(ingress.is_empty());
    assert!(source.named_node("detail").is_some());
    assert_eq!(binary.named_node("host"), Some(host));
    let reader = binary.named_node("reader").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 120.0])));
    assert_eq!(tree.container_query_matches(host), Some(1));
    assert_eq!(tree.bounds(reader).unwrap().width, 44.0);
}

#[test]
fn direct_bundle_batch_keeps_the_frame_mod_quota_diagnostic() {
    use fret_core::{
        ModFrameUsage,
        runtime::{ModRuntimeState, ModRuntimeUsage},
    };
    use fret_data::runtime::FretBundle;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let bundle =
        FretBundle::compile_single_module("@fret(1)\nexport component Main() { frame }").unwrap();
    let mut first = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let mut second = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let mod_id = tree.register_mod_runtime(ModFrameUsage::default());
    let usage = ModFrameUsage {
        resources: ModRuntimeUsage {
            offscreen_layers: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        tree.record_mod_runtime_usage(mod_id, usage),
        Some(ModRuntimeState::Quarantined)
    );
    store
        .publish_frame_with_bundles(&mut tree, [], [&mut first, &mut second])
        .unwrap();
    let diagnostics = tree.last_mod_frame_diagnostics();
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].mod_id, mod_id);
    assert_eq!(diagnostics[0].diagnostic.code, "W603");
    assert!(tree.kind(first.root()).is_some());
    assert!(tree.kind(second.root()).is_some());
}

#[test]
fn parent_slot_removal_retires_a_direct_bundle_once() {
    use fret_data::runtime::{BundleError, BundleMountOptions, FretBundle};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut parent = mount(
        &mut tree,
        &mut store,
        "parent",
        r#"@fret(1)
state shown: Bool = true
component Pane() { col { host_slot(key: "child") } }
export component Main() {
    col { Pane &first(); if shown { Pane &second() } }
}
"#,
    );
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
action clicked()
component Pane() { col { host_slot(key: "child") } }
export component Main() {
    col { Pane &first(); Pane &second(); button &button { on click => emit clicked() } }
}
"#,
    )
    .unwrap();
    let mut child = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_actions(&["clicked"]),
        )
        .unwrap();
    let parent_owner = parent.named_node("second").unwrap();
    let parent_slot = parent.host_slot_in(parent_owner, "child").unwrap();
    assert_eq!(parent.host_slots("child").len(), 2);
    tree.append_child(parent_slot, child.root()).unwrap();
    let [first, second, button] =
        ["first", "second", "button"].map(|name| child.named_node(name).unwrap());
    let a = tree.children(first)[0];
    let b = tree.children(second)[0];
    assert_eq!(child.host_slot("child"), Some(a));
    assert_eq!(child.host_slots("child"), [a, b]);
    assert_eq!(child.host_slot_in(second, "child"), Some(b));
    assert_eq!(child.host_slot_in(parent_owner, "child"), None);
    child.take_delta();
    assert!(!child.retire_if_root_lost(&mut tree, &mut store).unwrap());
    let foreign_tree = child.retire_if_root_lost(&mut UiTree::new(), &mut store);
    let foreign_store = child.retire_if_root_lost(&mut tree, &mut DataStore::new());
    for error in [foreign_tree, foreign_store] {
        assert!(
            matches!(error, Err(BundleError::Mount { code: "E609", .. })),
            "{error:?}"
        );
    }
    let shown = parent.state_path(None, "shown").unwrap();
    assert!(store.set(shown, false.into()));
    parent.flush(&mut tree, &mut store).unwrap();
    assert!(tree.kind(button).is_none());
    assert!(child.retire_if_root_lost(&mut tree, &mut store).unwrap());
    let mut removed = child.take_delta().removed;
    removed.sort_unstable();
    let mut expected = [a, b, first, second, button];
    expected.sort_unstable();
    assert!(
        expected
            .iter()
            .all(|node| removed.binary_search(node).is_ok())
    );
    assert!(!child.retire_if_root_lost(&mut tree, &mut store).unwrap());
    assert!(child.take_delta().removed.is_empty());
    assert!(child.host_slots("child").is_empty());
    assert_eq!(parent.host_slots("child").len(), 1);
    child.unmount(&mut tree, &mut store).unwrap();
}

#[test]
fn guarded_pool_writes_reject_dynamic_key_changes_before_committing_fields() {
    use fret_data::{VirtualRowPool, VirtualRowPoolError};

    let source = r#"@fret(1)
export component Row() {
    state identity: String = "alpha"
    state label: String = "original"
    row { text(label, key: identity) }
}
"#;
    let root_key_source = source.replace(
        "row { text(label, key: identity) }",
        "row(key: identity) { text(label) }",
    );
    for (refresh, root_key) in [(false, false), (true, false), (false, true), (true, true)] {
        let source = if root_key { &root_key_source } else { source };
        let program = parse_blueprint(source).unwrap().compile(&[]).unwrap();
        let mut pool = VirtualRowPool::new(program, "Row", 1, ["identity", "label"]);
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let container = tree.spawn(NodeKind::Box, Default::default());
        let initial = ["alpha".into(), "original".into()];
        pool.reconcile_authoritative(&mut tree, &mut store, container, [(7, initial.as_slice())])
            .unwrap();
        let token = pool.slot_token(&7).unwrap();
        let root = token.occupant().node;
        let keyed_node = tree.find_by_key(root, "alpha").unwrap();
        let label = if root_key {
            tree.children(keyed_node)[0]
        } else {
            keyed_node
        };
        let occupant = tree.occupant_id(keyed_node).unwrap();
        let [identity_path, label_path] =
            ["identity", "label"].map(|name| pool.row_path(&7, name).unwrap());
        let revisions = [identity_path, label_path].map(|path| store.revision(path));
        if refresh {
            assert!(matches!(
                pool.refresh_guarded(
                    &tree,
                    &mut store,
                    token,
                    &["beta".into(), "discarded".into()]
                ),
                Err(VirtualRowPoolError::IncompatibleTemplate)
            ));
        } else {
            assert!(!pool.set_guarded(&tree, &mut store, token, identity_path, "beta".into()));
        }
        for (path, value) in [identity_path, label_path].into_iter().zip(&initial) {
            assert_eq!(store.get(path), Some(value));
        }
        assert_eq!(
            [identity_path, label_path].map(|path| store.revision(path)),
            revisions
        );
        assert_eq!(pool.slot_token(&7), Some(token));
        assert!(occupant.is_live_in(&tree));
        assert_eq!(tree.find_by_key(root, "alpha"), Some(keyed_node));
        assert!(tree.find_by_key(root, "beta").is_none());
        pool.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.text_content(label).unwrap().as_str(), "original");

        if refresh {
            assert!(
                pool.refresh_guarded(
                    &tree,
                    &mut store,
                    token,
                    &["alpha".into(), "accepted".into()]
                )
                .unwrap()
            );
        } else {
            assert!(pool.set_guarded(&tree, &mut store, token, label_path, "accepted".into()));
        }
        pool.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.text_content(label).unwrap().as_str(), "accepted");
        assert_eq!(tree.find_by_key(root, "alpha"), Some(keyed_node));
        assert_eq!(pool.slot_token(&7), Some(token));
        assert!(occupant.is_live_in(&tree));
    }
}

#[test]
fn same_route_and_payload_push_creates_distinct_page_sessions() {
    use fret_core::{NavigationIntent, NavigationPreparation, NavigationStack};
    #[derive(Debug)]
    enum Route {
        Home,
        Detail(i64),
    }
    let mut stack = NavigationStack::new(Route::Home);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let nav = store.path("nav");
    let projection = |entry: u64, item: i64| {
        UiValue::from(std::collections::BTreeMap::from([
            ("entry".into(), UiValue::from(entry.to_string())),
            ("item".into(), item.into()),
        ]))
    };
    assert!(store.set(nav, projection(stack.current().id().raw(), 0)));
    let mut mount = mount(
        &mut tree,
        &mut store,
        "sessions",
        r#"@fret(1)
struct Nav { entry: String; item: Int }
extern readonly nav: Nav
component Detail() {
    state draft: String = "fresh"
    text_input(key: "editor", value <=> draft)
}
export component Main() {
    col { for page in [nav] key page.entry { Detail() } }
}"#,
    );
    let mut previous = None;
    for _ in 0..2 {
        let NavigationPreparation::Ready(tx) =
            stack.prepare(NavigationIntent::Push(Route::Detail(42)))
        else {
            panic!()
        };
        let id = tx.destination_id();
        let Route::Detail(item) = tx.destination() else {
            panic!()
        };
        store
            .try_publish_projection(&mut tree, [&mut mount], |store| {
                assert!(store.set(nav, projection(id.raw(), *item)));
            })
            .unwrap();
        tx.commit();
        let editor = tree.find_unique_by_key(mount.root(), "editor").unwrap();
        let instance = mount.instance(editor).unwrap();
        let path = mount.write_binding(editor, "value").unwrap().path;
        assert_eq!(store.get(path), Some(&"fresh".into()));
        if let Some((old_id, old_instance, old_path)) = previous {
            assert_ne!(old_id, id);
            assert_ne!(old_instance, instance);
            assert_ne!(old_path, path);
        }
        assert!(store.set(path, "edited".into()));
        store.flush_mounts(&mut tree, [&mut mount]).unwrap();
        previous = Some((id, instance, path));
    }
}

#[test]
fn rejected_replace_preserves_history_projection_and_pending() {
    use fret_core::{NavigationIntent, NavigationPreparation, NavigationStack};
    let mut stack = NavigationStack::new("Home");
    stack.navigate(NavigationIntent::Push("GoodRoute"));
    stack.set_current_dirty(true);
    let ids = stack
        .entries()
        .iter()
        .map(|entry| entry.id())
        .collect::<Vec<_>>();
    stack.navigate(NavigationIntent::Replace("BadRoute"));
    let token = stack.pending().unwrap().token();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let page = store.path("page");
    let initial = UiValue::from(vec![1_i64.into()]);
    assert!(store.set(rows, initial.clone()));
    assert!(store.set(page, "GoodRoute".into()));
    let mut mount = mount(
        &mut tree,
        &mut store,
        "rollback",
        r#"@fret(1)
extern readonly rows: List<Int>
extern readonly page: String
export component Main() {
    text &label(page)
    col &list {
        for group in [0] key group {
            for item, _ in rows key item @bounded(max: 1) { text("row") }
        }
    }
}"#,
    );
    let list = mount.named_node("list").unwrap();
    let label = mount.named_node("label").unwrap();
    let before = tree.children(list).to_vec();
    let revisions = [store.revision(page), store.revision(rows)];
    for flush in [false, true] {
        let NavigationPreparation::Ready(tx) = stack.prepare_confirm(token) else {
            panic!()
        };
        let stage = |store: &mut DataStore| {
            assert!(store.set(page, (*tx.destination()).into()));
            assert!(store.set(rows, UiValue::from(vec![1_i64.into(), 2_i64.into()])));
        };
        let error = if flush {
            store
                .try_publish_projection_flush(&mut tree, [&mut mount], stage)
                .unwrap_err()
        } else {
            store
                .try_publish_projection(&mut tree, [&mut mount], stage)
                .unwrap_err()
        };
        assert!(error.message.contains("@bounded"), "{error}");
        tx.abort();
        assert_eq!(stack.pending().unwrap().token(), token);
        assert_eq!(stack.cursor(), 1);
        assert!(
            stack
                .entries()
                .iter()
                .map(|e| e.id())
                .eq(ids.iter().copied())
        );
        assert_eq!([store.revision(page), store.revision(rows)], revisions);
        assert_eq!(store.get(page), Some(&"GoodRoute".into()));
        assert_eq!(store.get(rows), Some(&initial));
        store.publish_frame(&mut tree, [&mut mount]).unwrap();
        store.flush_mounts(&mut tree, [&mut mount]).unwrap();
        assert_eq!(tree.children(list), before);
        assert_eq!(tree.text_content(label).unwrap().as_str(), "GoodRoute");
        assert_eq!(store.get(rows), Some(&initial));
    }
}

#[test]
fn bundle_frames_retry_shared_ingress_after_a_peer_rejects_admission() {
    use fret_data::runtime::{BundleMountOptions, FretBundle, MountedBundle};
    let (mut left, mut right, mut store) = (UiTree::new(), UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    let values = |n: i64| UiValue::from((1..=n).map(UiValue::I64).collect::<Vec<_>>());
    assert!(store.set(rows, values(1)));
    let source = r#"@fret(1)
extern readonly rows: List<Int>
export component Main() {
    col &list { for group in [0] key group { for entry in rows key entry @bounded(max: 2) { text(f"{entry}") } } }
}
"#;
    let handle = mount(
        &mut left,
        &mut store,
        "left",
        &source.replace("max: 2", "max: 4"),
    );
    let mut a: MountedBundle = handle.into_bundle();
    let mut b = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut right,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[rows]),
        )
        .unwrap();
    let (one, two) = (a.named_node("list").unwrap(), b.named_node("list").unwrap());
    let prior = [left.children(one)[0], right.children(two)[0]];
    a.take_delta();
    b.take_delta();
    let ingress = store.enable_ingress();
    ingress.submit(rows, values(3));
    let err = store
        .publish_frames([(&mut left, [&mut a]), (&mut right, [&mut b])])
        .unwrap_err();
    assert!(err.message.contains("@bounded maximum"), "{err}");
    assert_eq!(store.get(rows), Some(&values(1)));
    assert_eq!(left.children(one), [prior[0]]);
    assert_eq!(right.children(two), [prior[1]]);
    assert_eq!(a.take_delta(), MountDelta::default());
    assert_eq!(b.take_delta(), MountDelta::default());
    assert!(!ingress.is_empty());
    ingress.submit(rows, values(2));
    let batches = store
        .publish_frames([(&mut left, [&mut a]), (&mut right, [&mut b])])
        .unwrap();
    assert_eq!(batches[0].id, batches[1].id);
    assert!(ingress.is_empty());
    assert_eq!(left.children(one).len(), 2);
    assert_eq!(right.children(two).len(), 2);
    assert_eq!([left.children(one)[0], right.children(two)[0]], prior);
}

#[cfg(feature = "hot-reload")]
#[test]
fn enclosing_removal_merges_pending_child_removals_exactly_once() {
    for drain_before_cleanup in [false, true] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut parent = mount(
            &mut tree,
            &mut store,
            "parent",
            r#"@fret(1)
export component Main() { host_slot &outlet(key: "slot") }"#,
        );
        let mut child = mount(
            &mut tree,
            &mut store,
            "child",
            r#"@fret(1)
export component Main() {
    state shown: Bool = true
    if shown { row &early }
    row &late
}"#,
        );
        tree.append_child(parent.named_node("outlet").unwrap(), child.root())
            .unwrap();
        let mut expected = [
            child.named_node("early").unwrap(),
            child.named_node("late").unwrap(),
        ];
        expected.sort_unstable();
        child.take_delta(&mut store);
        assert!(store.set(child.state_path(None, "shown").unwrap(), false.into()));
        child.flush(&mut tree, &mut store).unwrap();
        patch_blueprint(
            &mut tree,
            &mut store,
            &mut parent,
            parse_blueprint("@fret(1)\nexport component Main() { row }").unwrap(),
        )
        .unwrap();
        assert!(!child.tracks_changes(&store));
        assert!(tree.kind(child.root()).is_none());
        let delta = if drain_before_cleanup {
            let delta = child.take_delta(&mut store);
            assert_eq!(child.unmount(&mut tree, &mut store), MountDelta::default());
            delta
        } else {
            child.unmount(&mut tree, &mut store)
        };
        assert_eq!(delta.removed, expected);
        assert_eq!(child.take_delta(&mut store), MountDelta::default());
    }
}

#[test]
fn repeated_unmount_leaves_the_retirement_delta_for_its_consumer() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut child = mount(
        &mut tree,
        &mut store,
        "child",
        "@fret(1)\nexport component Main() { row &leaf }",
    );
    let leaf = child.named_node("leaf").unwrap();
    child.take_delta(&mut store);
    assert!(tree.remove_subtree(child.root()));
    assert!(child.flush(&mut tree, &mut store).is_err());
    assert_eq!(child.root(), NodeId::default());
    assert_eq!(child.unmount(&mut tree, &mut store), MountDelta::default());
    assert_eq!(child.take_delta(&mut store).removed, [leaf]);
    assert_eq!(child.take_delta(&mut store), MountDelta::default());
}
