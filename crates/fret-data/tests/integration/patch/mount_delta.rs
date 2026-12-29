use fret_core::{NodeKind, UiTree};
use fret_data::{
    DataStore, UiValue,
    blueprint::parse_blueprint,
    patch::{MountDelta, mount_blueprint, patch_blueprint},
    store::FlushStats,
};

use super::helpers::TRACK_CHANGES;

#[test]
fn mount_delta_tracks_effective_values_and_reconciled_lifetimes() {
    let source = r#"@fret(1)
extern readonly amount: Int
extern readonly extras: List<Int>
export component Main() {
    frame &first(z_index: amount)
    for item in extras key item { frame &second(z_index: 2) }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let extras = store.path("extras");
    let amount = store.key::<i64>("amount");
    let set_extras = |store: &mut DataStore, present| {
        assert!(store.set(
            extras,
            UiValue::List(if present { vec![2.into()] } else { Vec::new() }.into())
        ));
    };
    set_extras(&mut store, false);
    let _ = store.set_typed(amount, 1);
    let mut mounted = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", TRACK_CHANGES)
        .unwrap();
    let id = tree.children(mounted.root())[0];
    assert_eq!(mounted.tag(id), Some("frame"));
    assert_eq!(mounted.tag(mounted.root()), None);
    assert_eq!(
        mounted.active_prop(&store, id, "z-index"),
        Some(UiValue::I64(1))
    );
    assert_eq!(
        mounted.take_delta(&mut store),
        MountDelta {
            spawned: vec![id],
            ..Default::default()
        }
    );

    let _ = store.set_typed(amount, 4);
    assert_eq!(
        mounted.active_prop(&store, id, "z-index"),
        Some(UiValue::I64(1))
    );
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        mounted.active_prop(&store, id, "z-index"),
        Some(UiValue::I64(4))
    );
    assert_eq!(
        mounted.take_delta(&mut store),
        MountDelta {
            props_changed: vec![id],
            ..Default::default()
        }
    );
    assert_eq!(
        mounted.flush_with_stats(&mut tree, &mut store).unwrap(),
        FlushStats::default()
    );
    assert_eq!(mounted.take_delta(&mut store), MountDelta::default());

    set_extras(&mut store, true);
    mounted.flush(&mut tree, &mut store).unwrap();
    let temporary = tree.children(mounted.root())[1];
    set_extras(&mut store, false);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert!(tree.kind(temporary).is_none());
    assert_eq!(mounted.take_delta(&mut store), MountDelta::default());

    set_extras(&mut store, true);
    mounted.flush(&mut tree, &mut store).unwrap();
    let second = tree.children(mounted.root())[1];
    assert_eq!(mounted.take_delta(&mut store).spawned, [second]);
    let updated = source
        .replace("z_index: amount", "z_index: amount + 1")
        .replace("z_index: 2", "");
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        parse_blueprint(&updated).unwrap(),
    )
    .unwrap();
    assert_eq!(tree.children(mounted.root()), &[id, second]);
    assert_eq!(mounted.active_prop(&store, id, "z-index"), Some(5.into()));
    assert_eq!(mounted.active_prop(&store, second, "z-index"), None);
    assert_eq!(mounted.take_delta(&mut store).props_changed, [id, second]);
    set_extras(&mut store, false);
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.tag(second), None);
    assert_eq!(mounted.active_prop(&store, second, "z-index"), None);
    let delta = mounted.take_delta(&mut store);
    assert_eq!(delta.removed, [second]);
    assert_eq!(delta.dirty_parents, [mounted.root()]);
    assert_eq!(mounted.unmount(&mut tree, &mut store).removed, [id]);
}

#[test]
fn untracked_mount_does_not_retain_deltas_across_replacements() {
    let slot_source = parse_blueprint(
        r#"@fret(1)
export component Main() { host_slot &tools(key: "tools") }"#,
    )
    .unwrap();
    let box_source = parse_blueprint(
        r#"@fret(1)
export component Main() { frame &tools }"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted =
        mount_blueprint(&mut tree, &mut store, slot_source.clone(), "Main", None).unwrap();
    let root = mounted.root();

    for _ in 0..128 {
        let slot = mounted.host_slot("tools").unwrap();
        let child = tree
            .spawn_child(slot, NodeKind::Box, Default::default())
            .unwrap();
        patch_blueprint(&mut tree, &mut store, &mut mounted, box_source.clone()).unwrap();
        assert!(tree.kind(slot).is_none());
        assert!(tree.kind(child).is_none());
        assert_eq!(tree.children(root).len(), 1);
        patch_blueprint(&mut tree, &mut store, &mut mounted, slot_source.clone()).unwrap();
    }

    assert_eq!(mounted.take_delta(&mut store), MountDelta::default());
    assert_eq!(
        mounted.unmount(&mut tree, &mut store),
        MountDelta::default()
    );
    assert!(tree.is_empty());
}
