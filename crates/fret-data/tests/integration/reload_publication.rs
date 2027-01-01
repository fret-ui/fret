//! Observable postconditions shared by retained and replacement publications.
use fret_core::{CursorIcon, NodeKind, SeatId, UiTree, layout::ViewportMetrics};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue, ValueKey, parse_blueprint,
    patch::{
        MountDelta, MountOptions, VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize,
        patch_blueprint,
    },
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{Color, Icon, TextureId};

fn snapshot(revision: u64, keys: [i64; 2]) -> VirtualAdapterSnapshot {
    VirtualAdapterSnapshot::new(
        1,
        revision,
        keys.map(|key| (ValueKey::I64(key), UiValue::I64(key)))
            .into(),
        0..2,
        VirtualRowSize::Fixed(20.0),
    )
    .unwrap()
}

fn stage(mount: &mut MountedBundle, revision: u64) {
    mount
        .stage_virtual_adapter("inactive", snapshot(revision, [1, 2]))
        .unwrap();
}

fn settled(mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore, revision: u64) {
    assert_eq!(
        mount
            .virtual_adapter_revision("inactive")
            .unwrap()
            .revision(),
        revision
    );
    let generation = mount.structure_generation();
    let _ = mount.take_delta(store);
    let _ = mount.take_presence_changes();
    mount.flush(tree, store).unwrap();
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(mount.take_delta(store), MountDelta::default());
    assert!(mount.take_presence_changes().is_empty());
    // A second staged operation starts from committed providers, even if the
    // previous operation moved an entirely new image into the mount.
    mount
        .stage_virtual_adapter("other", snapshot(revision, [3, 4]))
        .unwrap();
    mount.flush(tree, store).unwrap();
    assert_eq!(
        mount
            .virtual_adapter_revision("inactive")
            .unwrap()
            .revision(),
        revision
    );
}

#[test]
fn binary_image_and_presentation_keep_host_inputs_and_diagnostics() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<MountedBundle>();
    let compile = |extra: &str, ink: &str| {
        FretBundle::compile_single_module(&format!(
            r#"@fret(1)
extern readonly invalid: Bool
export component Main() {{
    col &panel(bg: {ink}) {{
        frame &meter(opacity: 1.0 / (invalid ? 0.0 : 2.0)) @input_seat(.player)
        icon &mark(path: "icon://logo")
        {extra}
    }}
}}"#
        ))
        .unwrap()
    };
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("invalid")];
    assert!(store.set(paths[0], true.into()));
    let roles = [("player".into(), SeatId(2))];
    let icons = [(
        "logo",
        Icon::from_svg_bytes(br#"<svg viewBox="0 0 12 12"><path d="M0 0H10V10Z"/></svg>"#).unwrap(),
    )];
    let textures = [([7; 16], TextureId(42))];
    let cursors = [([9; 16], CursorIcon::Crosshair)];
    let environment = SurfaceEnvironment::new(ViewportMetrics::new([320., 240.]), 2., 1.5);
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with_input_roles(&roles)
        .with_named_icons(&icons)
        .with_textures(&textures)
        .with_cursors(&cursors)
        .with_environment(environment)
        .with(|options| {
            options.presentation_seat = SeatId(3);
            options.capture_properties = true;
        });
    let initial = compile("", "#000000");
    let mut mount = initial
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let root = mount.root();
    let meter = mount.named_node("meter").unwrap();
    assert_eq!(mount.lower_fault_count(), 1);
    let history = mount.lower_faults().to_vec();
    stage(&mut mount, 1);
    let generation = mount.structure_generation();
    let rejected = compile("row &added", "#ffffff");
    assert!(
        mount
            .reload(
                &rejected,
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
            )
            .is_err()
    );
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(mount.root(), root);
    assert_eq!(mount.named_node("meter"), Some(meter));
    assert_eq!(mount.input_scope_seat(&tree, meter), Some(SeatId(2)));
    assert_eq!(mount.input_seat(&tree, &store, root), Some(SeatId(3)));
    assert_eq!(mount.lower_faults(), history);
    assert!(mount.tracks_changes(&store));
    assert_eq!(
        mount
            .virtual_adapter_revision("inactive")
            .unwrap()
            .revision(),
        1
    );
    assert!(
        matches!(tree.kind(mount.named_node("mark").unwrap()), Some(NodeKind::Icon(icon)) if icon == &icons[0].1)
    );
    assert!(store.set(paths[0], false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    for (revision, extra, ink, full) in [
        (2, "row &added", "#000000", true),
        (3, "row &added", "#ffffff", false),
        (4, "", "#ffffff", true),
    ] {
        let generation = mount.structure_generation();
        stage(&mut mount, revision);
        let next = compile(extra, ink);
        mount
            .reload(&next, "Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(mount.structure_generation(), generation + u64::from(full));
        assert_eq!(mount.root(), root);
        assert_eq!(mount.named_node("meter"), Some(meter));
        assert_eq!(mount.input_scope_seat(&tree, meter), Some(SeatId(2)));
        assert_eq!(mount.input_seat(&tree, &store, root), Some(SeatId(3)));
        assert_eq!(mount.lower_faults(), history);
        assert!(mount.tracks_changes(&store));
        assert_eq!(
            tree.style(mount.named_node("panel").unwrap())
                .unwrap()
                .background,
            Color::from_hex(ink).unwrap()
        );
        assert!(
            matches!(tree.kind(mount.named_node("mark").unwrap()), Some(NodeKind::Icon(icon)) if icon == &icons[0].1)
        );
        settled(&mut mount, &mut tree, &mut store, revision);
    }
    let measured = allocation_counter::measure(|| {
        for _ in 0..16 {
            mount.flush(&mut tree, &mut store).unwrap();
        }
    });
    assert_eq!(measured.bytes_total, 0, "{measured:?}");
}

#[test]
fn source_replacement_rebinds_new_structural_reads_and_keeps_theme_and_state() {
    let source = r#"@fret(1)
extern readonly shown: Bool = "shown"
tokens Palette { ink: Color = #000000 }
theme pale for Palette { ink = #ffffff }
export component Main() {
    state title: String = "initial"
    col &panel(bg: $Palette.ink) { text &label(title) }
}"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions::default().with(|options| options.track_changes = true),
        )
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let label = mount.named_node("label").unwrap();
    let title = mount
        .local_path(mount.instance(label).unwrap(), "title")
        .unwrap();
    assert!(store.set(title, "draft".into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let namespace = mount.namespace().cloned();
    let generation = mount.structure_generation();
    stage(&mut mount, 1);
    mount
        .set_themes(&mut tree, &mut store, ["pale".into()])
        .unwrap();
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(tree.style(panel).unwrap().background, Color::WHITE);
    settled(&mut mount, &mut tree, &mut store, 1);
    stage(&mut mount, 2);
    let next = source.replace(
        "text &label(title)",
        "text &label(title); if shown { row &extra }",
    );
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&next).unwrap(),
    )
    .unwrap();
    assert_eq!(mount.structure_generation(), generation + 1);
    assert_eq!(mount.namespace(), namespace.as_ref());
    assert!(mount.reload_impact().is_some());
    assert_eq!(mount.named_node("panel"), Some(panel));
    assert_eq!(tree.style(panel).unwrap().background, Color::WHITE);
    assert_eq!(tree.text_content(label).unwrap().as_str(), "draft");
    settled(&mut mount, &mut tree, &mut store, 2);
    stage(&mut mount, 3);
    assert!(store.set(shown, true.into()));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let extra = mount.named_node("extra").unwrap();
    assert!(mount.take_delta(&mut store).spawned.contains(&extra));
    assert_eq!(
        mount.local_path(mount.instance(label).unwrap(), "title"),
        Some(title)
    );
    settled(&mut mount, &mut tree, &mut store, 3);
}

#[test]
fn scoped_branch_and_keyed_reorder_publish_inactive_providers_once() {
    for keyed in [false, true] {
        let source = if keyed {
            r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col &list { for item in items key item { text(f"{item}") } } }"#
        } else {
            r#"@fret(1)
extern readonly shown: Bool
export component Main() { col &list { if shown { row &extra } text("stable") } }"#
        };
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = [store.path(if keyed { "items" } else { "shown" })];
        let sample = |reverse| {
            if keyed {
                UiValue::from(if reverse {
                    vec![2.into(), 1.into()]
                } else {
                    vec![1.into(), 2.into()]
                })
            } else {
                UiValue::Bool(reverse)
            }
        };
        assert!(store.set(paths[0], sample(false)));
        let mut mount = FretBundle::compile_single_module(source)
            .unwrap()
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        let first = tree.children(list)[0];
        let _ = mount.take_delta(&mut store);
        stage(&mut mount, 1);
        assert!(store.set(paths[0], sample(true)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(list)[1], first);
        let delta = mount.take_delta(&mut store);
        if keyed {
            assert!(delta.spawned.is_empty() && delta.removed.is_empty());
        } else {
            assert_eq!(mount.last_flush_node_count(), 1);
            assert_eq!(delta.spawned, [mount.named_node("extra").unwrap()]);
        }
        settled(&mut mount, &mut tree, &mut store, 1);
    }
}

#[test]
fn pending_control_callbacks_can_reenter_and_unwind_after_reload() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let source = r#"@fret(1)
extern readonly flag: Bool
export component Main() { button &target(focusable: flag) as export part target: Skin<Paint> }"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("flag")];
    assert!(store.set(paths[0], false.into()));
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with(|options| options.capture_properties = true);
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let replacement =
        FretBundle::compile_single_module(&source.replace("{ button", "{ row; button")).unwrap();
    mount
        .reload(&replacement, "Main", &mut tree, &mut store, options)
        .unwrap();
    let target = mount.named_node("target").unwrap();
    assert!(store.set(paths[0], true.into()));
    let interrupted = catch_unwind(AssertUnwindSafe(|| {
        mount.visit_pending_control_bindings(&store, |_, _| true, |_| panic!("interrupted visit"));
    }));
    assert!(interrupted.is_err());
    let visit = || {
        let mut count = 0;
        mount.visit_pending_control_bindings(
            &store,
            |_, _| true,
            |node| {
                assert_eq!(node, target);
                count += 1;
                mount.visit_pending_control_bindings(
                    &store,
                    |_, _| true,
                    |nested| {
                        assert_eq!(nested, node);
                        count += 1;
                    },
                );
            },
        );
        assert_eq!(count, 2);
    };
    visit();
    let measured = allocation_counter::measure(|| {
        for _ in 0..16 {
            visit();
        }
    });
    assert_eq!(measured.bytes_total, 0, "{measured:?}");
}

#[test]
fn window_recycles_only_departures_and_preserves_admitted_leases() {
    let image = FretBundle::compile_single_module(r#"@fret(1)
extern readonly items: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 40px) {
        for item in @virtual(items, extent: 20px, capacity: 2, overscan: 0) { row(h: 20px) { text(f"{item}") } }
    }
}"#).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut adapters = VirtualAdapters::default();
    adapters.insert("items", snapshot(1, [7, 8])).unwrap();
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let generation = mount.structure_generation();
    let leases = [0, 1].map(|i| {
        mount
            .virtual_row_lease(&tree, tree.children(list)[i])
            .unwrap()
    });
    stage(&mut mount, 1);
    mount
        .set_virtual_adapter(&mut tree, &mut store, "items", snapshot(2, [8, 9]))
        .unwrap();
    assert_eq!(mount.structure_generation(), generation);
    assert!(!mount.accepts_virtual_row_lease(&tree, leases[0]));
    assert!(mount.accepts_virtual_row_lease(&tree, leases[1]));
    assert_eq!(
        mount.virtual_item_key(&tree, tree.children(list)[0]),
        Some(&fret_data::patch::VirtualItemKey::Row(ValueKey::I64(8)))
    );
    settled(&mut mount, &mut tree, &mut store, 1);
}

#[test]
fn pooled_field_updates_reclassify_the_reloaded_template() {
    let compile = |scope: &str| {
        parse_blueprint(&format!(
            r#"@fret(1)
export component Row() {{
    state label: String = ""
    col &panel {scope} {{ text &caption(label) }}
}}"#
        ))
        .unwrap()
        .compile(&[])
        .unwrap()
    };
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let parent = tree.spawn(NodeKind::Box, Default::default());
    let mut pool = fret_data::VirtualRowPool::new(compile(""), "Row", 1, ["label"]);
    pool.reconcile(&mut tree, &mut store, parent, [(1, &["first".into()][..])])
        .unwrap();
    let slot = pool.slot_token(&1).unwrap();
    let generation = pool.row_mount(&1).unwrap().structure_generation();
    pool.publish_row_field(&mut tree, &mut store, &1, 0, "second".into())
        .unwrap();
    assert_eq!(
        pool.row_mount(&1).unwrap().structure_generation(),
        generation
    );
    pool.reload_module(
        &mut tree,
        &mut store,
        compile("@focus(scope: .trap, remember: true)"),
    )
    .unwrap();
    let generation = pool.row_mount(&1).unwrap().structure_generation();
    pool.publish_row_field(&mut tree, &mut store, &1, 0, "third".into())
        .unwrap();
    let row = pool.row_mount(&1).unwrap();
    assert_eq!(row.structure_generation(), generation + 1);
    assert_eq!(pool.slot_token(&1), Some(slot));
    assert_eq!(
        tree.text_content(row.named_node("caption").unwrap())
            .unwrap()
            .as_str(),
        "third"
    );
}

#[test]
fn invalid_projection_preserves_shared_rows_and_nested_rekeys_follow_identity() {
    use std::{collections::BTreeMap, sync::Arc};
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let groups = store.path("groups");
    let object = |id: i64, value: UiValue| {
        UiValue::from(BTreeMap::from([
            ("id".into(), id.into()),
            ("value".into(), value),
        ]))
    };
    let original = UiValue::from(vec![object(
        1,
        UiValue::from(vec![object(2, 10.into()), object(3, 20.into())]),
    )]);
    assert!(store.set(groups, original.clone()));
    let items = store
        .project_row(groups, "id", &ValueKey::I64(1), 0, "value")
        .unwrap();
    let invalid = store
        .project_row(items, "id", &ValueKey::I64(2), 0, "value.missing")
        .unwrap();
    let value = store
        .project_row(items, "id", &ValueKey::I64(2), 0, "value")
        .unwrap();
    let peer = store
        .project_row(items, "value", &ValueKey::I64(10), 0, "id")
        .unwrap();
    let revision = store.revision(groups);
    store
        .try_publish_projection(&mut tree, [], |store| {
            assert!(store.try_set(invalid, 9.into()).is_err());
            let (UiValue::List(old), Some(UiValue::List(current))) = (&original, store.get(groups))
            else {
                panic!("expected groups")
            };
            assert!(Arc::ptr_eq(old, current));
        })
        .unwrap();
    assert_eq!(store.revision(groups), revision);
    let rejected = store.try_publish_projection_fallible(&mut tree, [], |store| {
        assert!(store.set(value, 11.into()));
        Err(fret_data::BlueprintError::new(
            Default::default(),
            "reject edit",
        ))
    });
    assert!(rejected.is_err());
    assert_eq!(store.get(groups), Some(&original));
    assert_eq!(store.revision(groups), revision);
    assert_eq!(store.get(peer), Some(&UiValue::I64(2)));
    store
        .try_publish_projection(&mut tree, [], |store| {
            assert!(store.set(value, 11.into()));
        })
        .unwrap();
    assert_eq!(store.get(value), Some(&UiValue::I64(11)));
    assert_eq!(store.get(peer), Some(&UiValue::Null));
    assert!(store.set(value, 10.into()));
    assert_eq!(store.get(peer), Some(&UiValue::I64(2)));
}

#[test]
fn selectable_text_tracks_committed_authored_values_and_keeps_controller_text() {
    struct Controller {
        reject: bool,
    }
    impl fret_data::patch::MountPublication for Controller {
        fn try_commit(
            &mut self,
            tree: &mut UiTree,
            _: &mut DataStore,
            mount: &mut MountedBundle,
            _: &[fret_core::NodeId],
            _: &[fret_data::frame::EditSettlement],
        ) -> Result<(), fret_data::BlueprintError> {
            tree.set_text_authoritative_str(mount.named_node("label").unwrap(), "controller")
                .unwrap();
            if self.reject {
                return Err(fret_data::BlueprintError::new(
                    Default::default(),
                    "reject controller",
                ));
            }
            Ok(())
        }
    }
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly content: String
extern readonly faded: Bool
export component Main() { text &label(content, selectable: true, opacity: faded ? 0.5 : 1.0) }"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("content"), store.path("faded")];
    assert!(store.set(paths[0], "A".into()));
    assert!(store.set(paths[1], false.into()));
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = image.mount("Main", &mut tree, &mut store, options).unwrap();
    let label = mount.named_node("label").unwrap();
    let check = |tree: &UiTree, expected: &str| {
        assert!(tree.is_text_selectable(label));
        assert_eq!(tree.text_edit(label).unwrap().draft(), expected);
    };
    check(&tree, "A");
    for text in ["B", "A"] {
        assert!(store.set(paths[0], text.into()));
        store
            .reload_bundle_with(&mut tree, &mut mount, &image, "Main", options, &mut ())
            .unwrap();
        check(&tree, text);
    }
    for text in ["B", "A"] {
        assert!(store.set(paths[0], text.into()));
        store.publish_frame(&mut tree, [&mut mount]).unwrap();
        check(&tree, text);
    }
    let failed = store.try_publish_projection_flush_with(
        &mut tree,
        [&mut mount],
        |store| {
            assert!(store.set(paths[0], "B".into()));
            Ok(())
        },
        &mut Controller { reject: true },
    );
    assert!(failed.is_err());
    check(&tree, "A");
    assert_eq!(store.get(paths[0]), Some(&UiValue::from("A")));
    assert!(store.set(paths[0], "B".into()));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    check(&tree, "B");
    assert!(store.set(paths[0], "".into()));
    store
        .publish_mounts_with(
            &mut tree,
            [&mut mount],
            None,
            true,
            &mut Controller { reject: false },
        )
        .unwrap();
    check(&tree, "controller");
    assert!(store.set(paths[1], true.into()));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert_eq!(tree.style(label).unwrap().opacity, 0.5);
    check(&tree, "controller");
    assert!(store.set(paths[0], "A".into()));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    check(&tree, "A");
}
