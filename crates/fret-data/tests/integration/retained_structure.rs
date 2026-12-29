#![cfg(feature = "hot-reload")]

use fret_core::text::RevealLimit;
use fret_core::{
    NodeId, PseudoState, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    semantics::ControlSemantics,
};
use fret_data::{
    DataStore, PathId, UiValue, ValueKey, parse_blueprint,
    patch::{
        MountDelta, MountOptions, MountedBlueprint, VirtualAdapterSnapshot, VirtualAdapters,
        VirtualRowSize, patch_blueprint,
    },
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};

#[derive(Clone, Copy)]
enum Api {
    Blueprint,
    Bundle,
}

enum Mount {
    Blueprint(Box<MountedBlueprint>),
    Bundle(Box<MountedBundle>),
}

impl Mount {
    fn new(
        api: Api,
        source: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        extern_paths: &[PathId],
        adapters: &VirtualAdapters,
    ) -> Self {
        match api {
            Api::Blueprint => Self::Blueprint(Box::new(
                parse_blueprint(source)
                    .unwrap()
                    .compile(&[])
                    .unwrap()
                    .mount_with_virtual_adapters(
                        tree,
                        store,
                        "Main",
                        MountOptions {
                            track_changes: true,
                            ..Default::default()
                        },
                        adapters.clone(),
                    )
                    .unwrap(),
            )),
            Api::Bundle => Self::Bundle(Box::new(
                FretBundle::compile_single_module(source)
                    .unwrap()
                    .mount(
                        "Main",
                        tree,
                        store,
                        BundleMountOptions::default()
                            .with_extern_paths(extern_paths)
                            .with_virtual_adapters(adapters),
                    )
                    .unwrap(),
            )),
        }
    }

    fn named(&self, name: &str) -> NodeId {
        match self {
            Self::Blueprint(mount) => mount.named_node(name),
            Self::Bundle(mount) => mount.named_node(name),
        }
        .unwrap()
    }

    fn slots(&self, key: &str) -> Vec<NodeId> {
        match self {
            Self::Blueprint(mount) => mount.host_slots(key),
            Self::Bundle(mount) => mount.host_slots(key),
        }
    }

    fn first_slot(&self, key: &str) -> Option<NodeId> {
        match self {
            Self::Blueprint(mount) => mount.host_slot(key),
            Self::Bundle(mount) => mount.host_slot(key),
        }
    }

    fn slot_in(&self, owner: NodeId, key: &str) -> Option<NodeId> {
        match self {
            Self::Blueprint(mount) => mount.host_slot_in(owner, key),
            Self::Bundle(mount) => mount.host_slot_in(owner, key),
        }
    }

    fn flush(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        match self {
            Self::Blueprint(mount) => {
                mount.flush(tree, store).unwrap();
            }
            Self::Bundle(mount) => mount.flush(tree, store).unwrap(),
        }
    }

    fn reload(&mut self, source: &str, tree: &mut UiTree, store: &mut DataStore, paths: &[PathId]) {
        match self {
            Self::Blueprint(mount) => {
                patch_blueprint(tree, store, mount, parse_blueprint(source).unwrap()).unwrap();
            }
            Self::Bundle(mount) => mount
                .reload(
                    &FretBundle::compile_single_module(source).unwrap(),
                    "Main",
                    tree,
                    store,
                    BundleMountOptions::default().with_extern_paths(paths),
                )
                .unwrap(),
        }
    }

    fn replace_window(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        snapshot: VirtualAdapterSnapshot,
    ) {
        match self {
            Self::Blueprint(mount) => {
                mount.set_virtual_adapter("items", snapshot).unwrap();
                mount.flush(tree, store).unwrap();
            }
            Self::Bundle(mount) => mount
                .set_virtual_adapter(tree, store, "items", snapshot)
                .unwrap(),
        }
    }

    fn take_delta(&mut self, store: &mut DataStore) -> MountDelta {
        match self {
            Self::Blueprint(mount) => mount.take_delta(store),
            Self::Bundle(mount) => mount.take_delta(),
        }
    }
}

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 160.0])));
}

fn set_items(store: &mut DataStore, path: PathId, items: &[i64]) {
    assert!(
        store.set(
            path,
            items
                .iter()
                .copied()
                .map(UiValue::I64)
                .collect::<Vec<_>>()
                .into()
        )
    );
}

#[test]
fn reopening_an_exiting_row_releases_revoked_authored_fields() {
    let source = r##"@fret(1)
extern readonly rows: List<Int>
extern readonly styled: Bool
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col &list {
        frame &help(w: 20px, h: 8px)
        for item in rows key item {
            frame(w: 80px, h: 24px, bg: #123456)
            @animation(frames: leave, track: "leave", duration: 200ms, curve: .linear, phase: .exit) {
                when (styled) {
                    aria_label: "Export pending"
                    aria_busy: true
                    selected: true
                    transform: { x: 12px }
                    backdrop_saturation: 0.25
                    bg: linear_gradient(0.5rad, [(#ffffff, ratio(0.0)), (#0000ff, ratio(1.0))])
                }
                text("Waiting") { when (styled) { visible_chars: 3 } }
            }
        }
    }
}
"##;
    for api in [Api::Blueprint, Api::Bundle] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let [rows, styled] = ["rows", "styled"].map(|name| store.path(name));
        set_items(&mut store, rows, &[7]);
        assert!(store.set(styled, true.into()));
        let mut mount = Mount::new(
            api,
            source,
            &mut tree,
            &mut store,
            &[rows, styled],
            &VirtualAdapters::default(),
        );
        let list = mount.named("list");
        let [help, row]: [_; 2] = tree.children(list).try_into().unwrap();
        let text = tree.children(row)[0];
        let feedback = ControlSemantics {
            controls: vec![help],
            owned: PseudoState::CHECKED,
            state: PseudoState::CHECKED,
            ..Default::default()
        };
        tree.set_control_semantics(row, Some(feedback.clone()));
        layout(&mut tree);
        mount.take_delta(&mut store);

        let assert_styled = |tree: &UiTree| {
            let semantics = tree.authored_semantics(row).unwrap();
            assert_eq!(semantics.label.as_deref(), Some("Export pending"));
            assert_eq!(semantics.properties.as_ref().unwrap().busy, Some(true));
            assert!(tree.pseudo_state(row).contains(PseudoState::SELECTED));
            assert_eq!(tree.transform(row).unwrap().translate, [12.0, 0.0]);
            assert_eq!(tree.backdrop_saturation(row), 0.25);
            assert!(
                tree.style(row)
                    .unwrap()
                    .decoration
                    .unwrap()
                    .gradient
                    .is_some()
            );
            assert_eq!(tree.text_style(text).unwrap().reveal, RevealLimit::Chars(3));
        };
        assert_styled(&tree);
        set_items(&mut store, rows, &[]);
        mount.flush(&mut tree, &mut store);
        assert!(tree.is_exiting_snapshot(row));
        assert!(tree.tick_animations(0.05));
        assert!(store.set(styled, false.into()));
        mount.flush(&mut tree, &mut store);
        assert_styled(&tree);

        set_items(&mut store, rows, &[7]);
        mount.flush(&mut tree, &mut store);
        assert_eq!(tree.children(list), [help, row]);
        assert_eq!(tree.children(row), [text]);
        assert!(!tree.is_exiting_snapshot(row));
        let semantics = tree.authored_semantics(row).cloned().unwrap_or_default();
        assert_eq!(semantics.label, None);
        assert_eq!(
            semantics.properties.as_ref().and_then(|props| props.busy),
            None
        );
        assert!(!tree.pseudo_state(row).contains(PseudoState::SELECTED));
        assert!(tree.pseudo_state(row).contains(PseudoState::CHECKED));
        assert_eq!(tree.transform(row), None);
        assert_eq!(tree.backdrop_saturation(row), 1.0);
        assert!(
            tree.style(row)
                .unwrap()
                .decoration
                .and_then(|style| style.gradient)
                .is_none()
        );
        assert_eq!(
            tree.text_style(text)
                .map_or(RevealLimit::All, |style| style.reveal),
            RevealLimit::All
        );
        assert_eq!(tree.control_semantics(row), Some(&feedback));
        assert_eq!(tree.semantic_node(row).unwrap().controls, [help]);

        layout(&mut tree);
        set_items(&mut store, rows, &[]);
        mount.flush(&mut tree, &mut store);
        assert!(tree.is_exiting_snapshot(row));
        assert!(tree.tick_animations(0.21));
        mount.flush(&mut tree, &mut store);
        assert_eq!(tree.children(list), [help]);
        assert!(tree.kind(row).is_none() && tree.kind(text).is_none());
    }
}

#[test]
fn both_mount_apis_coalesce_structural_deltas_at_the_public_drain() {
    let source = r#"@fret(1)
extern readonly rows: List<Int>
extern readonly nested: Bool
extern readonly shown: Bool
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col {
        col &left { frame &moving }
        col &right {}
        host_slot &content(key: "content") {
            for item in rows key item { text(f"{item}") }
            if nested { host_slot(key: "nested") }
        }
        col &exits {
            if shown {
                frame &outgoing(w: 24px, h: 24px)
                @animation(frames: leave, track: "leave", duration: 200ms, curve: .linear, phase: .exit)
            }
        }
    }
}
"#;
    let reparented = source
        .replace("col &left { frame &moving }", "col &left {}")
        .replace("col &right {}", "col &right { frame &moving }");
    for api in [Api::Blueprint, Api::Bundle] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = ["rows", "nested", "shown"].map(|name| store.path(name));
        let [rows, nested, shown] = paths;
        set_items(&mut store, rows, &[]);
        assert!(store.set(nested, false.into()));
        assert!(store.set(shown, true.into()));
        let mut mount = Mount::new(
            api,
            source,
            &mut tree,
            &mut store,
            &paths,
            &VirtualAdapters::default(),
        );
        let [left, right, moving, slot, exits, outgoing] =
            ["left", "right", "moving", "content", "exits", "outgoing"].map(|key| mount.named(key));
        let initial = mount.take_delta(&mut store);
        assert!(initial.spawned.contains(&moving) && initial.spawned.contains(&outgoing));
        assert!(initial.dirty_parents.is_empty());

        set_items(&mut store, rows, &[7, 8]);
        mount.flush(&mut tree, &mut store);
        let [first, second]: [_; 2] = tree.children(slot).try_into().unwrap();
        let appended = mount.take_delta(&mut store);
        let mut spawned = [first, second];
        spawned.sort_unstable();
        assert_eq!(appended.spawned, spawned);
        assert_eq!(appended.dirty_parents, [slot]);
        assert!(appended.reordered.is_empty());

        assert!(store.set(nested, true.into()));
        mount.flush(&mut tree, &mut store);
        let nested_slot = mount.first_slot("nested").unwrap();
        assert_eq!(tree.children(slot), [first, second, nested_slot]);
        assert_eq!(
            mount.take_delta(&mut store),
            MountDelta {
                spawned: vec![nested_slot],
                dirty_parents: vec![slot],
                ..Default::default()
            }
        );
        assert!(store.set(nested, false.into()));
        mount.flush(&mut tree, &mut store);
        assert_eq!(
            mount.take_delta(&mut store),
            MountDelta {
                removed: vec![nested_slot],
                dirty_parents: vec![slot],
                ..Default::default()
            }
        );

        set_items(&mut store, rows, &[8, 7]);
        mount.flush(&mut tree, &mut store);
        assert_eq!(tree.children(slot), [second, first]);
        assert_eq!(
            mount.take_delta(&mut store),
            MountDelta {
                reordered: vec![slot],
                ..Default::default()
            }
        );
        set_items(&mut store, rows, &[7, 8, 99]);
        assert!(store.set(nested, true.into()));
        mount.flush(&mut tree, &mut store);
        let temporary = tree.children(slot)[2];
        let temporary_slot = mount.first_slot("nested").unwrap();
        assert_ne!(temporary, temporary_slot);
        set_items(&mut store, rows, &[8, 7]);
        assert!(store.set(nested, false.into()));
        mount.flush(&mut tree, &mut store);
        assert!(tree.kind(temporary).is_none() && tree.kind(temporary_slot).is_none());
        assert_eq!(mount.take_delta(&mut store), MountDelta::default());

        assert_eq!(tree.parent(moving), Some(left));
        mount.reload(&reparented, &mut tree, &mut store, &paths);
        assert_eq!(mount.named("moving"), moving);
        assert_eq!(tree.parent(moving), Some(right));
        let moved = mount.take_delta(&mut store);
        let mut parents = [left, right];
        parents.sort_unstable();
        assert_eq!(moved.dirty_parents, parents);
        assert!(moved.spawned.is_empty() && moved.removed.is_empty() && moved.reordered.is_empty());

        layout(&mut tree);
        assert!(store.set(shown, false.into()));
        mount.flush(&mut tree, &mut store);
        assert!(tree.is_exiting_snapshot(outgoing));
        assert_eq!(tree.parent(outgoing), Some(exits));
        let closing = mount.take_delta(&mut store);
        assert_eq!(closing.removed, [outgoing]);
        assert_eq!(closing.dirty_parents, [exits]);
        assert!(tree.tick_animations(0.21));
        mount.flush(&mut tree, &mut store);
        assert!(tree.kind(outgoing).is_none());
        assert_eq!(mount.take_delta(&mut store), MountDelta::default());
    }
}

#[test]
fn fast_virtual_reorder_updates_deltas_and_authored_host_slot_order() {
    let source = r#"@fret(1)
extern readonly items: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 80px) {
        for item in @virtual(items, extent: 20px, capacity: 2, overscan: 0) {
            row(h: 20px) {
                text(f"{item}")
                host_slot(key: "tools")
            }
        }
    }
}
"#;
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
    for api in [Api::Blueprint, Api::Bundle] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut adapters = VirtualAdapters::default();
        adapters.insert("items", snapshot(1, [7, 8])).unwrap();
        let mut mount = Mount::new(api, source, &mut tree, &mut store, &[], &adapters);
        let list = mount.named("list");
        let [first, second]: [_; 2] = tree.children(list).try_into().unwrap();
        let [first_slot, second_slot]: [_; 2] = mount.slots("tools").try_into().unwrap();
        let occupants = [first, second].map(|node| tree.occupant_id(node).unwrap());
        assert_eq!(tree.parent(first_slot), Some(first));
        assert_eq!(tree.parent(second_slot), Some(second));
        mount.take_delta(&mut store);

        for (revision, keys, rows, slots, reordered) in [
            (
                2,
                [8, 7],
                [second, first],
                [second_slot, first_slot],
                vec![list],
            ),
            (
                3,
                [7, 8],
                [first, second],
                [first_slot, second_slot],
                vec![list],
            ),
            (
                4,
                [7, 8],
                [first, second],
                [first_slot, second_slot],
                vec![],
            ),
        ] {
            mount.replace_window(&mut tree, &mut store, snapshot(revision, keys));
            assert_eq!(tree.children(list), rows);
            assert_eq!(mount.slots("tools"), slots);
            assert_eq!(mount.first_slot("tools"), Some(slots[0]));
            assert_eq!(mount.slot_in(list, "tools"), Some(slots[0]));
            assert_eq!(mount.slot_in(first, "tools"), Some(first_slot));
            assert!(occupants.iter().all(|occupant| occupant.is_live_in(&tree)));
            let delta = mount.take_delta(&mut store);
            assert_eq!(delta.reordered, reordered);
            assert!(delta.dirty_parents.is_empty());
            assert!(
                delta.spawned.is_empty()
                    && delta.removed.is_empty()
                    && delta.sessions_reset.is_empty()
            );
            mount.flush(&mut tree, &mut store);
            assert_eq!(mount.take_delta(&mut store), MountDelta::default());
        }

        mount.replace_window(&mut tree, &mut store, snapshot(5, [8, 7]));
        mount.replace_window(&mut tree, &mut store, snapshot(6, [7, 8]));
        assert_eq!(mount.slots("tools"), [first_slot, second_slot]);
        assert_eq!(mount.take_delta(&mut store), MountDelta::default());
    }
}

#[test]
fn keyed_rows_recover_after_duplicate_ordinals_empty_ranges_and_external_removal() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: List<Int>
export component Main() {
    col &list { for item in rows key item % 10 { text(f"{item}") } }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    set_items(&mut store, rows, &[1, 11, 2]);
    let paths = [rows];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let [first, second, last] = tree.children(list).try_into().unwrap();
    let _ = mount.take_delta();
    for values in [&[2, 21, 31, 4][..], &[2, 1], &[], &[5, 15], &[15, 6, 25]] {
        set_items(&mut store, rows, values);
        mount.flush(&mut tree, &mut store).unwrap();
        let live = tree.children(list);
        assert_eq!(live.len(), values.len());
        for (&node, value) in live.iter().zip(values) {
            assert_eq!(tree.text_content(node).unwrap().as_str(), value.to_string());
        }
        if values.len() == 4 {
            assert_eq!(&live[..3], &[last, first, second]);
        }
        if values.is_empty() {
            assert!(
                [first, second, last]
                    .iter()
                    .all(|&id| tree.kind(id).is_none())
            );
        }
        let _ = mount.take_delta();
    }
    let [kept, missing, tail] = tree.children(list).try_into().unwrap();
    assert!(tree.remove_subtree(missing));
    mount.flush(&mut tree, &mut store).unwrap();
    let live = tree.children(list);
    assert_eq!((live[0], live[2]), (kept, tail));
    assert_ne!(live[1], missing);
    assert_eq!(tree.text_content(live[1]).unwrap().as_str(), "6");
    assert_eq!(mount.take_delta().removed, [missing]);
}

#[test]
fn failed_reload_keeps_the_old_reader_and_successful_reparent_keeps_the_occupant() {
    let source = r#"@fret(1)
extern readonly label: String
export component Main() { col { col &left { text &moving(label) }; col &right {} } }
"#;
    let base = FretBundle::compile_single_module(source).unwrap();
    let moved = FretBundle::compile_single_module(&source.replace(
        "col &left { text &moving(label) }; col &right {}",
        "col &left {}; col &right { text &moving(label) }",
    ))
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("label");
    assert!(store.set(path, "initial".into()));
    let paths = [path];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = base.mount("Main", &mut tree, &mut store, options).unwrap();
    let [left, right, node] =
        ["left", "right", "moving"].map(|name| mount.named_node(name).unwrap());
    let occupant = tree.occupant_id(node).unwrap();
    let _ = mount.take_delta();
    assert!(store.set(path, "pending".into()));
    assert!(
        mount
            .reload(&moved, "Missing", &mut tree, &mut store, options)
            .is_err()
    );
    assert_eq!(tree.parent(node), Some(left));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(node).unwrap().as_str(), "pending");
    mount
        .reload(&moved, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(tree.parent(node), Some(right));
    assert!(occupant.is_live_in(&tree));
    assert!(store.set(path, "moved".into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(node).unwrap().as_str(), "moved");
    assert!(mount.take_delta().removed.is_empty());
}
