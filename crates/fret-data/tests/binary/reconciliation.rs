//! Dynamic structure is part of the verified-image runtime, even without source support.
use fret_core::{InputEvent, NodeId, UiTree, layout::ViewportMetrics};
use fret_data::{
    DataStore, MountId, SandboxLimit, SandboxPolicy, SurfaceEnvironment, UiValue, ValidationKind,
    ValueKey,
    patch::{VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize},
    runtime::{BundleError, BundleMountOptions, FretBundle, MountedBundle},
};

fn load(bytes: &[u8]) -> FretBundle {
    FretBundle::from_fretb(bytes, &Default::default()).unwrap()
}

fn view(width: f32) -> SurfaceEnvironment {
    SurfaceEnvironment::new(ViewportMetrics::new([width, 480.0]), 1.0, 1.0)
}

fn mount_rows(policy: Option<&SandboxPolicy>) -> (UiTree, DataStore, MountedBundle) {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["rows", "expanded"].map(|name| store.path(name));
    assert!(store.set(paths[0], UiValue::List(["A".into(), "B".into()].into())));
    assert!(store.set(paths[1], false.into()));
    let namespace = MountId("mod.rows".into());
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with_environment(view(720.0))
        .with(|options| {
            options.capture_properties = true;
            options.sandbox = policy;
            options.namespace = policy.map(|_| &namespace);
        });
    let mount = load(include_bytes!("fixtures/reconciliation.fretb"))
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    (tree, store, mount)
}

fn edit(tree: &mut UiTree, mount: &MountedBundle, editor: NodeId) {
    assert!(tree.set_focus_in(mount.root(), editor));
    assert!(
        tree.dispatch(
            mount.root(),
            InputEvent::TextCommit(" draft".into()),
            Default::default()
        )
        .consumed
    );
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "A draft");
}

#[test]
fn viewport_branch_reenters_with_a_new_occupant() {
    let (mut tree, mut store, mut mount) = mount_rows(None);
    let panel = mount.named_node("panel").unwrap();
    let list = mount.named_node("list").unwrap();
    assert_eq!(tree.children(panel), [list]);
    for _ in 0..2 {
        mount.set_surface_environment(view(721.0));
        mount.flush(&mut tree, &mut store).unwrap();
        let wide = mount.named_node("wide").unwrap();
        let occupant = tree.occupant_id(wide).unwrap();
        assert_eq!(tree.children(panel), [wide, list]);
        mount.set_surface_environment(view(720.0));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.named_node("wide"), None);
        assert!(!occupant.is_live_in(&tree));
        assert_eq!(tree.children(panel), [list]);
    }
}

#[test]
fn keyed_reorder_keeps_focus_draft_and_controlled_value_with_the_key() {
    let (mut tree, mut store, mut mount) = mount_rows(None);
    let list = mount.named_node("list").unwrap();
    let [a, b] = <[_; 2]>::try_from(tree.children(list)).unwrap();
    let occupants = [a, b].map(|id| tree.occupant_id(id).unwrap());
    let paths = [a, b].map(|id| mount.node_write_binding(id, "value").unwrap().path());
    edit(&mut tree, &mount, a);
    let rows = store.path("rows");
    assert!(store.set(rows, UiValue::List(["B".into(), "A".into()].into())));
    assert!(store.set(paths[1], "updated".into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(list), [b, a]);
    assert_eq!(tree.focused(), Some(a));
    assert_eq!([a, b].map(|id| tree.occupant_id(id).unwrap()), occupants);
    assert_eq!(
        [a, b].map(|id| mount.node_write_binding(id, "value").unwrap().path()),
        paths
    );
    assert_eq!(store.get(paths[0]), Some(&"A".into()));
    assert_eq!(tree.text_edit(a).unwrap().draft(), "A draft");
    assert_eq!(tree.text_edit(b).unwrap().draft(), "updated");
}

#[test]
fn scoped_edits_and_portal_host_fallback_match_forced_full_reconciliation() {
    // Inserting a portal host requires full projection of the candidate. Compare
    // ordinary scope selection against forcing full staging for every change.
    for force in [false, true] {
        let (mut tree, mut store, mut mount) = mount_rows(None);
        let panel = mount.named_node("panel").unwrap();
        let list = mount.named_node("list").unwrap();
        let editors = tree.children(list).to_vec();
        let a = editors[0];
        let occupant = tree.occupant_id(a).unwrap();
        let path = mount.node_write_binding(a, "value").unwrap().path();
        edit(&mut tree, &mount, a);
        let expanded = store.path("expanded");
        for (wide, open) in [(true, false), (true, true), (false, false)] {
            mount.set_surface_environment(view(if wide { 800.0 } else { 720.0 }));
            let _ = store.set(expanded, open.into());
            mount
                .flush_with_controllers(&mut tree, &mut store, force, &|_, _| None, |_, _, _| {})
                .unwrap();
            let mut expected = vec![list];
            assert_eq!(mount.named_node("wide").is_some(), wide);
            assert_eq!(mount.named_node("host").is_some(), open);
            if wide {
                expected.insert(0, mount.named_node("wide").unwrap());
            }
            if open {
                expected.push(mount.named_node("host").unwrap());
            }
            assert_eq!(tree.children(panel), expected);
            assert_eq!(tree.children(list), editors);
            assert_eq!(tree.focused(), Some(a));
            assert_eq!(tree.occupant_id(a), Some(occupant));
            assert_eq!(mount.node_write_binding(a, "value").unwrap().path(), path);
            assert_eq!(store.get(path), Some(&"A".into()));
            assert_eq!(tree.text_edit(a).unwrap().draft(), "A draft");
        }
    }
}

#[test]
fn rejected_expansion_preserves_the_live_tree_and_allows_retry() {
    let mut policy = SandboxPolicy::for_mount(MountId("mod.rows".into()));
    policy.allow_read("rows").allow_read("expanded");
    policy.limits.max_nodes = 12;
    let (mut tree, mut store, mut mount) = mount_rows(Some(&policy));
    let list = mount.named_node("list").unwrap();
    let editors = tree.children(list).to_vec();
    let a = editors[0];
    edit(&mut tree, &mount, a);
    let occupant = tree.occupant_id(a).unwrap();
    let path = mount.node_write_binding(a, "value").unwrap().path();
    let nodes = tree.node_ids().collect::<Vec<_>>();
    let generation = mount.structure_generation();
    let _ = mount.take_delta(&mut store);
    let rows = store.path("rows");
    let oversized = (0..16)
        .map(|i| UiValue::from(i.to_string()))
        .collect::<Vec<_>>();
    assert!(store.set(rows, oversized.into()));
    let error = mount.flush(&mut tree, &mut store).unwrap_err();
    assert!(
        matches!(&error, BundleError::Sandbox(issue) if issue.kind() == &ValidationKind::Limit(SandboxLimit::Nodes)),
        "{error:?}"
    );
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(mount.take_delta(&mut store), Default::default());
    assert_eq!(tree.node_ids().collect::<Vec<_>>(), nodes);
    assert_eq!(tree.children(list), editors);
    assert_eq!(tree.focused(), Some(a));
    assert_eq!(tree.occupant_id(a), Some(occupant));
    assert_eq!(mount.node_write_binding(a, "value").unwrap().path(), path);
    assert_eq!(store.get(path), Some(&"A".into()));
    assert_eq!(tree.text_edit(a).unwrap().draft(), "A draft");
    assert!(store.set(rows, UiValue::List(["A".into()].into())));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(list), [a]);
    assert_eq!(tree.focused(), Some(a));
}

#[test]
fn sliding_a_single_slot_window_retires_each_previous_occupant() {
    let window = |revision, start| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            vec![
                (ValueKey::U64(1), "A".into()),
                (ValueKey::U64(2), "B".into()),
            ],
            start..start + 1,
            VirtualRowSize::Fixed(20.0),
        )
        .unwrap()
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", window(1, 0)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = load(include_bytes!("fixtures/window.fretb"))
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let slot = tree.children(list)[0];
    let initial = tree.occupant_id(slot).unwrap();
    for (revision, start, text) in [(2, 1, "B"), (3, 0, "A")] {
        let previous = tree.occupant_id(slot).unwrap();
        mount
            .set_virtual_adapter(&mut tree, &mut store, "rows", window(revision, start))
            .unwrap();
        let viewport = mount.virtual_viewport_snapshot(list).unwrap();
        assert_eq!(viewport.revision(), revision);
        assert_eq!(viewport.visible(), start..start + 1);
        assert_eq!(tree.children(list), [slot]);
        assert!(!previous.is_live_in(&tree));
        assert!(!initial.is_live_in(&tree));
        assert_eq!(tree.text_edit(slot).unwrap().draft(), text);
    }
}

#[test]
fn verified_image_replacement_updates_paint_in_place() {
    let original = load(include_bytes!("fixtures/row_pool.fretb"));
    let replacement = load(include_bytes!("fixtures/row_pool_paint.fretb"));
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = original
        .mount("Presentation", &mut tree, &mut store, Default::default())
        .unwrap();
    let root = mount.root();
    let label = tree.children(root)[0];
    let occupant = tree.occupant_id(label).unwrap();
    assert_eq!(tree.style(label).unwrap().opacity, 0.5);
    mount
        .reload(
            &replacement,
            "Presentation",
            &mut tree,
            &mut store,
            Default::default(),
        )
        .unwrap();
    assert_eq!(
        mount.bundle().header().content_blake3_128,
        replacement.header().content_blake3_128
    );
    assert_eq!(mount.root(), root);
    assert_eq!(tree.children(root), [label]);
    assert_eq!(tree.occupant_id(label), Some(occupant));
    assert_eq!(tree.style(label).unwrap().opacity, 0.25);
}
