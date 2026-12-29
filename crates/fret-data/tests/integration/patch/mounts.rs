use fret_core::{ChangeSource, EditMode, EditPhase, NodeKind, UiTree};
use fret_data::{
    DataStore, MountId, PathOrigin, UiValue,
    blueprint::parse_blueprint,
    patch::{MountDelta, MountOptions, mount_blueprint, patch_blueprint},
    store::FlushStats,
};
use smol_str::SmolStr;

use super::helpers::TRACK_CHANGES;

#[test]
fn typed_key_mismatch_and_retired_mount_reject_without_modifying_the_store() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    store.path("count");
    let source = r#"@fret(1)
extern count: Int = "count"; export component Main() { text(f"{count}") }"#;
    let mut mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let key = store.try_key::<i32>("count").unwrap();
    assert_eq!(
        store.try_key::<String>("count"),
        Err(fret_data::store::StoreError::Extern(key.id()))
    );
    assert_eq!(store.try_key::<i32>("count").unwrap(), key);
    assert!(store.set_typed(key, 3));
    assert!(tree.remove_subtree(mounted.root()));
    assert!(
        mounted
            .flush_with_stats(&mut tree, &mut store)
            .unwrap_err()
            .message
            .contains("no longer exists")
    );
    let replacement = parse_blueprint(
        r#"@fret(1)
state pending: Int = 7; export component Main() { text("replacement") }"#,
    )
    .unwrap();
    assert!(patch_blueprint(&mut tree, &mut store, &mut mounted, replacement).is_err());
    assert!(tree.is_empty());
    assert_eq!(
        store.find_path(&mounted.namespace().unwrap().qualify("pending")),
        None
    );
    assert_eq!(store.get_typed(key), Some(3));
}

#[test]
fn an_immutable_compiled_module_can_mount_twice_with_distinct_state() {
    let module = parse_blueprint(
        r#"@fret(1)
extern readonly label: String = "host.label"
component Counter(label: String) {
    state counter: Int = 1
    button &bump { on click => set counter = counter + 7; text(f"{counter} {label}") }
}
export component Main() { Counter(label: label) }
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let manifest = module.manifest("Main").unwrap();
    assert!(
        manifest
            .read_paths
            .iter()
            .any(|entry| entry.name == "host.label")
    );
    assert!(
        !manifest
            .read_paths
            .iter()
            .any(|entry| entry.name == "outside.secret")
    );
    assert!(
        !manifest
            .templates
            .iter()
            .any(|entry| entry.name == "Unused")
    );

    let mut left = UiTree::new();
    let mut right = UiTree::new();
    let mut store = DataStore::new();
    let label = store.path("host.label");
    assert!(store.set(label, "Shared".into()));
    let mut left_mount = module
        .mount(&mut left, &mut store, "Main", MountOptions::default())
        .unwrap();
    let mut right_mount = module
        .mount(&mut right, &mut store, "Main", MountOptions::default())
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(
        left_mount.module().unwrap(),
        right_mount.module().unwrap()
    ));
    let bump = left.children(left_mount.root())[0];
    assert!(left.trigger(
        bump,
        &fret_core::EventKind::Click,
        ChangeSource::Programmatic
    ));
    assert!(
        store
            .publish_frame(&mut left, [&mut left_mount])
            .unwrap()
            .actions
            .is_empty()
    );
    right_mount.flush(&mut right, &mut store).unwrap();
    assert_eq!(
        left.text_content(left.children(bump)[0]).unwrap().as_str(),
        "8 Shared"
    );
    assert_eq!(
        right
            .text_content(right.children(right.children(right_mount.root())[0])[0])
            .unwrap()
            .as_str(),
        "1 Shared"
    );
    assert_eq!(left_mount.take_delta(&mut store), Default::default());
}

#[test]
fn rejects_unknown_themes_and_duplicate_state_paths() {
    for (source, diagnostic) in [
        (
            r#"@fret(1)
export component Main() { frame @theme(apply: missing) }"#,
            "E",
        ),
        (
            r#"@fret(1)
state value: Int = 1; computed value: Int = 2; export component Main() {}"#,
            "E",
        ),
    ] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let error = parse_blueprint(source)
            .and_then(|blueprint| mount_blueprint(&mut tree, &mut store, blueprint, "Main", None))
            .unwrap_err();
        assert!(error.message.starts_with(diagnostic), "{error}");
    }
}

#[test]
fn two_mounted_trees_flush_shared_paths_without_aliasing_node_ids() {
    let mut store = DataStore::new();
    let hp = store.key::<i64>("player.hp");
    let _ = store.set_typed(hp, 10);
    let source = r#"@fret(1)
extern readonly hp: Int = "player.hp"
computed score: Int = hp * 2
export component Hud() { text(f"HUD {score}") }
export component World() { text(f"World {score}") }
"#;
    let mut hud = UiTree::new();
    let mut world = UiTree::new();
    let mut mount = |tree: &mut UiTree, template| {
        parse_blueprint(source)
            .unwrap()
            .compile(&[])
            .unwrap()
            .mount(tree, &mut store, template, TRACK_CHANGES)
            .unwrap()
    };
    let mut hud_mount = mount(&mut hud, "Hud");
    let mut world_mount = mount(&mut world, "World");
    let node = hud.children(hud_mount.root())[0];
    assert_eq!(world.children(world_mount.root()), [node]);
    let _ = store.set_typed(hp, 11);
    hud_mount.flush(&mut hud, &mut store).unwrap();
    assert_eq!(world.text_content(node).unwrap().as_str(), "World 20");
    world_mount.flush(&mut world, &mut store).unwrap();
    assert_eq!(hud.text_content(node).unwrap().as_str(), "HUD 22");
    assert_eq!(world.text_content(node).unwrap().as_str(), "World 22");
    assert!(world_mount.flush(&mut hud, &mut store).is_err());
    assert_eq!(
        hud_mount.unmount(&mut world, &mut store),
        MountDelta::default()
    );
    assert_eq!(world.text_content(node).unwrap().as_str(), "World 22");
    hud_mount.unmount(&mut hud, &mut store);
    let _ = store.set_typed(hp, 12);
    world_mount.flush(&mut world, &mut store).unwrap();
    assert_eq!(world.text_content(node).unwrap().as_str(), "World 24");
}

#[test]
fn anonymous_mounts_own_state_computed_and_tokens_and_flush_independently() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let label = store.key::<SmolStr>("host.label");
    let _ = store.set_typed(label, "before".into());
    let source = |default, factor, themed| {
        parse_blueprint(&format!(
            r#"@fret(1)
extern readonly label: String = "host.label"
tokens Palette {{ tone: Int = 1 }}
theme plus for Palette {{ tone = 5 }}
export component Main() {{
    state count: Int = {default}
    computed total: Int = count * {factor}
    button &bump @theme(apply: {themed}) {{
        on click => set count = 10
        text(f"{{total + $Palette.tone}} {{label}}")
    }}
}}
"#
        ))
        .unwrap()
    };
    let [mut left, mut right, mut peer] = [(2, 2, "plus"), (3, 4, "Palette"), (2, 2, "Palette")]
        .map(|(default, factor, theme)| {
            mount_blueprint(
                &mut tree,
                &mut store,
                source(default, factor, theme),
                "Main",
                None,
            )
            .unwrap()
        });
    let [a, b, c] =
        [&left, &right, &peer].map(|mount| tree.children(mount.named_node("bump").unwrap())[0]);
    assert_eq!(tree.text_content(a).unwrap().as_str(), "9 before");
    assert_eq!(tree.text_content(b).unwrap().as_str(), "13 before");
    assert_eq!(tree.text_content(c).unwrap().as_str(), "5 before");
    assert!(tree.trigger(
        left.named_node("bump").unwrap(),
        &fret_core::EventKind::Click,
        ChangeSource::Programmatic
    ));
    let _ = store.set_typed(label, "after".into());
    assert!(
        store
            .publish_frame(&mut tree, [&mut left])
            .unwrap()
            .actions
            .is_empty()
    );
    assert_eq!(tree.text_content(a).unwrap().as_str(), "25 after");
    assert_eq!(tree.text_content(b).unwrap().as_str(), "13 before");
    right.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(b).unwrap().as_str(), "13 after");
    peer.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(c).unwrap().as_str(), "5 after");
    let namespace = left.namespace().unwrap().clone();
    left.unmount(&mut tree, &mut store);
    assert!(tree.kind(a).is_none());
    assert_eq!(
        right.flush_with_stats(&mut tree, &mut store).unwrap(),
        FlushStats::default()
    );
    let fresh = mount_blueprint(
        &mut tree,
        &mut store,
        source(7, 4, "Palette"),
        "Main",
        Some(namespace),
    )
    .unwrap();
    assert_eq!(
        tree.text_content(tree.children(fresh.named_node("bump").unwrap())[0])
            .unwrap()
            .as_str(),
        "29 after"
    );
    peer.unmount(&mut tree, &mut store);
}

#[test]
fn extern_contracts_are_global_and_live_until_the_last_mount_releases_them() {
    use fret_core::UiAction;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let wrong = store.key::<bool>("score");
    let score = store.key::<i32>("score");
    let _ = store.set_typed(score, 7);
    let source = || {
        parse_blueprint(
            r#"
        @fret(1)

        extern readonly score: Int = "score"
        export component Main() { text(f"{score}") }
    "#,
        )
        .unwrap()
    };
    let [mut a, mut b] = std::array::from_fn::<_, 2, _>(|_| {
        mount_blueprint(&mut tree, &mut store, source(), "Main", None).unwrap()
    });
    let conflicting = parse_blueprint(
        r#"@fret(1)
extern score: Int = "score"; export component Main() { frame }"#,
    )
    .unwrap();
    assert!(mount_blueprint(&mut tree, &mut store, conflicting, "Main", None).is_err());
    assert!(
        parse_blueprint(
            r#"@fret(1)
extern readonly score: Int
export component Main() { text_input(value <=> score) }"#
        )
        .is_err()
    );
    let action = UiAction::SetPath {
        source: a.root(),
        surface: tree.surface_origin(a.root()),
        seat: fret_core::SeatId::PRIMARY,
        tx: fret_core::TransactionId(1),
        channel: None,
        path: score.id(),
        mode: EditMode::Absolute(UiValue::I64(32)),
        reason: fret_core::ChangeReason::Programmatic,
        phase: EditPhase::Commit,
        source_kind: ChangeSource::Programmatic,
    };
    tree.emit_action(action);
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
    a.unmount(&mut tree, &mut store);
    assert!(store.try_key::<bool>("score").is_err());
    assert!(!store.set_typed(wrong, true));
    assert!(!store.set(score.id(), UiValue::Bool(false)));
    assert!(store.set_typed(score, 19));
    b.unmount(&mut tree, &mut store);
    assert!(store.try_key::<bool>("score").is_ok());
    assert!(store.set_typed(wrong, true));
}

#[test]
fn dropping_a_mount_releases_its_contracts_and_discards_queued_bindings() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let namespace = MountId("dropped".into());
    let score = store.key::<i64>("score");
    let visible = store.key::<bool>("visible");
    let label = store.key::<SmolStr>("label");
    let _ = store.set_typed(score, 7);
    let _ = store.set_typed(visible, true);
    let _ = store.set_typed(label, "before".into());
    let document = |initial| {
        parse_blueprint(&format!(
            r#"@fret(1)
extern readonly score: Int
extern readonly visible: Bool
extern label: String
tokens Palette {{ tone: Int = 1 }}
theme alternate for Palette {{ tone = 5 }}
export component Main() {{
    state count: Int = {initial}
    out total: Int = count * 2
    text_input &editor(value <=> label)
    text &base(f"{{$Palette.tone}}")
    if visible {{ text(f"{{$Palette.tone}}") @theme(apply: alternate) }}
}}
"#
        ))
        .unwrap()
    };
    let mount = mount_blueprint(
        &mut tree,
        &mut store,
        document(2),
        "Main",
        Some(namespace.clone()),
    )
    .unwrap();
    let stale = tree.children(mount.root())[0];
    assert_eq!(mount.named_output("total"), Some(&UiValue::I64(4)));
    let children = tree.children(mount.root());
    assert_eq!(tree.text_content(children[1]).unwrap().as_str(), "1");
    assert_eq!(tree.text_content(children[2]).unwrap().as_str(), "5");
    let mut peer = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(
            r#"@fret(1)
extern label: String
export component Main() { text(label) }"#,
        )
        .unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let live = tree.children(peer.root())[0];
    let action = fret_core::UiAction::SetPath {
        source: live,
        surface: tree.surface_origin(peer.root()),
        seat: fret_core::SeatId::PRIMARY,
        tx: fret_core::TransactionId(1),
        channel: None,
        path: score.id(),
        mode: EditMode::Absolute(UiValue::I64(8)),
        reason: fret_core::ChangeReason::Programmatic,
        phase: EditPhase::Commit,
        source_kind: ChangeSource::Programmatic,
    };
    tree.emit_action(action.clone());
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
    assert!(store.set_typed(label, "after".into()));
    drop(mount);

    tree.emit_action(action.clone());
    assert_eq!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .into_actions()
            .next(),
        Some(action)
    );
    assert!(store.try_key::<bool>("score").is_ok());
    assert_eq!(store.get_typed(score), Some(7));
    peer.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.kind(stale), Some(&NodeKind::Text("before".into())));
    assert_eq!(tree.text_content(live).unwrap().as_str(), "after");

    let fresh =
        mount_blueprint(&mut tree, &mut store, document(9), "Main", Some(namespace)).unwrap();
    assert_eq!(fresh.named_output("total"), Some(&UiValue::I64(18)));
    let fresh_editor = tree.children(fresh.root())[0];
    assert_eq!(tree.text_content(fresh_editor).unwrap().as_str(), "after");
}

#[test]
fn remove_tree_retires_mounts_and_preserves_other_trees() {
    let mut tree = UiTree::new();
    let mut other = UiTree::new();
    let mut store = DataStore::new();
    let namespace = MountId("retired".into());
    let score = store.key::<i64>("score");
    let _ = store.set_typed(score, 7);
    let document = || {
        parse_blueprint(
            r#"@fret(1)
extern readonly score: Int
export component Main() { state count: Int = 2; out initial: Int = count; text(f"{score + count}") }
"#,
        )
        .unwrap()
    };
    let mut retired = document()
        .compile(&[])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                namespace: Some(namespace.clone()),
                ..TRACK_CHANGES
            },
        )
        .unwrap();
    let mut live = mount_blueprint(&mut other, &mut store, document(), "Main", None).unwrap();
    assert_eq!(retired.named_output("initial"), Some(&UiValue::I64(2)));
    let stale = tree.children(retired.root())[0];
    let kept = other.children(live.root())[0];
    assert!(store.set_typed(score, 9));
    store.remove_tree(tree.id());

    assert_eq!(retired.active_prop(&store, stale, "value"), None);
    assert_eq!(retired.take_delta(&mut store), MountDelta::default());
    assert!(!retired.set_transition_value(
        &mut tree,
        &mut store,
        stale,
        "value",
        Some(UiValue::I64(10))
    ));
    assert!(retired.flush(&mut tree, &mut store).is_err());
    assert!(patch_blueprint(&mut tree, &mut store, &mut retired, document()).is_err());
    assert_eq!(store.flush(&mut tree), FlushStats::default());
    assert_eq!(tree.text_content(stale).unwrap().as_str(), "9");
    live.flush(&mut other, &mut store).unwrap();
    assert_eq!(other.text_content(kept).unwrap().as_str(), "11");
    assert!(store.try_key::<bool>("score").is_err());

    store.remove_tree(other.id());
    assert!(store.is_host_source(score.id()));
    assert!(store.try_key::<bool>("score").is_ok());
    let fresh =
        mount_blueprint(&mut other, &mut store, document(), "Main", Some(namespace)).unwrap();
    assert_eq!(fresh.named_output("initial"), Some(&UiValue::I64(2)));
}

#[test]
fn removing_the_last_binding_keeps_the_mount_and_its_structural_watches() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let visible = store.key::<bool>("visible");
    let label = store.key::<SmolStr>("label");
    let _ = store.set_typed(visible, true);
    let _ = store.set_typed(label, "present".into());
    let document = parse_blueprint(
        r#"@fret(1)
extern label: String
extern readonly visible: Bool
export component Main() { if visible { text(label) } }
"#,
    )
    .unwrap();
    let mut mount = mount_blueprint(&mut tree, &mut store, document, "Main", None).unwrap();
    assert_eq!(tree.children(mount.root()).len(), 1);
    assert!(store.set_typed(visible, false));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.children(mount.root()).iter().all(
        |&node| tree.style(node).unwrap().display_mode == fret_core::layout::DisplayMode::None
    ));
    assert!(store.try_key::<bool>("label").is_err());

    assert!(store.set_typed(visible, true));
    mount.flush(&mut tree, &mut store).unwrap();
    let node = tree.children(mount.root())[0];
    assert_eq!(tree.text_content(node).unwrap().as_str(), "present");
    assert!(tree.remove_subtree(node));
    store.flush(&mut tree);
    assert!(store.try_key::<bool>("label").is_err());
    assert!(store.set_typed(visible, false));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(store.set_typed(visible, true));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(mount.root()).len(), 1);
}

#[test]
fn a_mount_rejects_another_store_and_preserves_host_and_secret_origins() {
    use fret_data::PathPrivacy;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut wrong = DataStore::new();
    let scope = MountId("slot".into());
    let secret = store.path("slot.protected_value");
    let _ = store.set(secret, UiValue::I64(42));
    let _ = store.set_privacy(secret, PathPrivacy::Secret);
    assert_eq!(
        store.path_with_origin("slot.protected_value", PathOrigin::Local),
        secret
    );
    assert_eq!(store.origin(secret), Some(PathOrigin::Host));
    for declaration in [
        "state protected_value: Int = 10",
        "computed protected_value: Int = 1 + 2",
    ] {
        let blueprint = parse_blueprint(&format!(
            "@fret(1)\n{declaration}\nexport component Main() {{ frame }}"
        ))
        .unwrap();
        let mut mounted = mount_blueprint(
            &mut tree,
            &mut store,
            blueprint,
            "Main",
            Some(scope.clone()),
        )
        .unwrap();
        mounted.unmount(&mut tree, &mut store);
        assert_eq!(store.get(secret), Some(&UiValue::I64(42)));
        assert_eq!(store.privacy(secret), Some(PathPrivacy::Secret));
    }
    let source = || {
        parse_blueprint(
            r#"@fret(1)
computed derived: Int = 2 + 3; export component Main() { frame }"#,
        )
        .unwrap()
    };
    let mut mount = source()
        .compile(&[])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                namespace: Some(scope),
                ..TRACK_CHANGES
            },
        )
        .unwrap();
    assert!(mount.flush(&mut tree, &mut wrong).is_err());
    assert!(mount.set_themes(&mut tree, &mut wrong, []).is_err());
    assert!(patch_blueprint(&mut tree, &mut wrong, &mut mount, source()).is_err());
    assert_eq!(mount.unmount(&mut tree, &mut wrong), MountDelta::default());
    assert!(tree.kind(mount.root()).is_some());
    mount.unmount(&mut tree, &mut store);
    assert!(tree.is_empty());
    assert_eq!(store.get(secret), Some(&UiValue::I64(42)));
}
