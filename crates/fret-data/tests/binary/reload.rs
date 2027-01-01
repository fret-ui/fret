use std::{collections::BTreeMap, sync::Arc};

use fret_core::{ChangeSource, EventKind, FocusMode, UiAction};

use fret_core::{NodeKind, UiTree};
use fret_data::{
    DataStore, ReadScopedPath, UiValue, VirtualRowPool,
    patch::CompiledModule,
    runtime::{BundleMountOptions, FretBundle},
};

use super::mount::{DIALOG, IMAGE};
use fret_data::{
    MountId, MountProfile, SandboxPolicy, VirtualRowPoolError,
    patch::{BundleHostBindings, BundleRowTemplate, CompiledBundleOptions, RowPoolTemplate},
};

const RENAMED: &[u8] = include_bytes!("../../src/runtime/binary_fixtures/row-renamed.fretb");
const RETYPED: &[u8] = include_bytes!("../../src/runtime/binary_fixtures/row-retyped.fretb");
const ADDED_STATE: &[u8] =
    include_bytes!("../../src/runtime/binary_fixtures/row-added-state.fretb");
const CHANGED_DEFAULT: &[u8] =
    include_bytes!("../../src/runtime/binary_fixtures/row-changed-default.fretb");
const BINDINGS: &[u8] = include_bytes!("../../src/runtime/binary_fixtures/bindings.fretb");
const BINDINGS_RELOAD: &[u8] =
    include_bytes!("../../src/runtime/binary_fixtures/bindings-reload.fretb");
const SCOPES: &[u8] = include_bytes!("../../src/runtime/binary_fixtures/scopes.fretb");

fn load(bytes: &[u8]) -> FretBundle {
    FretBundle::from_fretb(bytes, &Default::default()).unwrap()
}

fn runtime_module(bytes: &[u8], options: CompiledBundleOptions) -> Arc<CompiledModule> {
    CompiledModule::from_verified_bundle_with_options(load(bytes), &[DIALOG], options).unwrap()
}

#[cfg(feature = "source")]
#[test]
fn reload_fixtures_match_compiler_output() {
    let original = include_str!("../../src/runtime/binary_runtime.fret").replace("\r\n", "\n");
    let bindings =
        include_str!("../../src/runtime/binary_fixtures/bindings.fret").replace("\r\n", "\n");
    let original_state = "state label: String = \"\"";
    let binary_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/runtime/binary_fixtures");
    for (file, source, image) in [
        (
            "row-renamed.fretb",
            original
                .replace("state label:", "state caption:")
                .replace("text &label(label)", "text &label(caption)")
                .replace("\"Ready\"", "\"Staged\""),
            RENAMED,
        ),
        (
            "row-retyped.fretb",
            original
                .replace(original_state, "state label: Int = 0")
                .replace("text &label(label)", "text &label(f\"{label}\")"),
            RETYPED,
        ),
        (
            "row-added-state.fretb",
            original.replace(
                original_state,
                &format!("{original_state}\n    state selected: Bool = false"),
            ),
            ADDED_STATE,
        ),
        (
            "row-changed-default.fretb",
            original.replace(original_state, "state label: String = \"Different\""),
            CHANGED_DEFAULT,
        ),
        ("bindings.fretb", bindings.clone(), BINDINGS),
        (
            "bindings-reload.fretb",
            bindings.replace("#102030", "#405060").replace(
                "f\"{contact.name}: {contact.count}\"",
                "f\"Updated {contact.name}: {contact.count}\"",
            ),
            BINDINGS_RELOAD,
        ),
    ] {
        let module = fret_data::blueprint::parse_blueprint_with_tags(&source, &[DIALOG])
            .unwrap()
            .compile(&[DIALOG])
            .unwrap();
        if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
            std::fs::write(binary_dir.join(file), module.fretb_bytes().unwrap()).unwrap();
            continue;
        }
        assert_eq!(module.fretb_bytes(), Some(image));
    }

    let mut files = fret_compiler::MemoryPackageFs::new();
    for (name, contents) in [
        (
            "fret.toml",
            include_str!("../../src/runtime/binary_fixtures/scopes/fret.toml"),
        ),
        (
            "src/main.fret",
            include_str!("../../src/runtime/binary_fixtures/scopes/src/main.fret"),
        ),
        (
            "src/left.fret",
            include_str!("../../src/runtime/binary_fixtures/scopes/src/left.fret"),
        ),
        (
            "src/right.fret",
            include_str!("../../src/runtime/binary_fixtures/scopes/src/right.fret"),
        ),
    ] {
        files.insert_text(name, contents.replace("\r\n", "\n"));
    }
    let result = fret_compiler::compile_package(&files, "", None, &Default::default());
    if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
        std::fs::write(
            binary_dir.join("scopes.fretb"),
            result.fretb.as_deref().unwrap(),
        )
        .unwrap();
        return;
    }
    assert_eq!(
        result.fretb.as_deref(),
        Some(SCOPES),
        "{:?}",
        result.diagnostics
    );
    for (file, entry) in [
        ("src/left.fret", "scopes::Row"),
        ("src/right.fret", "scopes::Row@2"),
    ] {
        assert!(
            result.row_templates.iter().any(|row| row.path() == file
                && row.reference() == "Row"
                && row.rom_entry() == entry)
        );
    }
}

fn assert_incompatible_row_reload(replacement: &[u8]) {
    let original = runtime_module(IMAGE, Default::default());
    let replacement = runtime_module(replacement, Default::default());
    assert_eq!(
        original.bundle().unwrap().header().binding_hash,
        replacement.bundle().unwrap().header().binding_hash
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let container = tree.spawn(NodeKind::Box, Default::default());
    let mut pool = VirtualRowPool::new(original, "Row", 1, ["label"]);
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(1, &["Edited".into()][..])],
    )
    .unwrap();
    let path = pool.row_path(&1, "label").unwrap();
    assert!(matches!(
        pool.reload_module(&mut tree, &mut store, replacement),
        Err(VirtualRowPoolError::IncompatibleTemplate)
    ));
    assert_eq!(pool.row_path(&1, "label"), Some(path));
    assert_eq!(store.get(path), Some(&"Edited".into()));
}

#[test]
fn renamed_binary_row_field_is_incompatible() {
    assert_incompatible_row_reload(RENAMED);
}

#[test]
fn retyped_binary_row_field_is_incompatible() {
    assert_incompatible_row_reload(RETYPED);
}

#[test]
fn added_binary_row_state_is_incompatible() {
    assert_incompatible_row_reload(ADDED_STATE);
}

#[test]
fn changed_binary_row_default_is_incompatible() {
    assert_incompatible_row_reload(CHANGED_DEFAULT);
}

#[test]
fn failed_binary_pool_reload_leaves_all_slots_and_paths_live() {
    let original = runtime_module(IMAGE, Default::default());
    let replacement = runtime_module(RENAMED, Default::default());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let container = tree.spawn(NodeKind::Box, Default::default());
    let mut pool = VirtualRowPool::new_heterogeneous(
        Arc::clone(&original),
        [
            RowPoolTemplate::new("Main", 1, [] as [&str; 0]),
            RowPoolTemplate::new("Row", 1, ["label"]),
        ],
    )
    .unwrap();
    pool.reconcile_templated(
        &mut tree,
        &mut store,
        container,
        [(1, "Main", &[][..]), (2, "Row", &["Second".into()][..])],
    )
    .unwrap();
    let [first, second] = [1, 2].map(|key| pool.slot_token(&key).unwrap());
    let detail = pool.row_mount(&1).unwrap().named_node("detail").unwrap();
    let field = pool.row_path(&2, "label").unwrap();
    let children = tree.children(container).to_vec();
    assert!(matches!(
        pool.reload_module(&mut tree, &mut store, replacement),
        Err(VirtualRowPoolError::IncompatibleTemplate)
    ));
    assert_eq!(tree.children(container), children);
    assert_eq!(tree.text_content(detail).unwrap().as_str(), "Ready");
    assert_eq!(
        [1, 2].map(|key| pool.slot_token(&key).unwrap()),
        [first, second]
    );
    assert!(Arc::ptr_eq(
        pool.row_mount(&1).unwrap().module().unwrap(),
        &original
    ));
    assert!(Arc::ptr_eq(
        pool.row_mount(&2).unwrap().module().unwrap(),
        &original
    ));
    assert_eq!(pool.row_path(&2, "label"), Some(field));
    assert!(pool.set_guarded(&tree, &mut store, second, field, "Still live".into()));
    assert_eq!(store.get(field), Some(&"Still live".into()));
    pool.reconcile_templated(
        &mut tree,
        &mut store,
        container,
        [(1, "Main", &[][..]), (3, "Row", &["Reused".into()][..])],
    )
    .unwrap();
    assert!(!pool.accepts_slot_token_in(&tree, second));
    assert_eq!(pool.row_path(&3, "label"), Some(field));
    assert_eq!(store.get(field), Some(&"Reused".into()));
}

#[test]
fn binary_pool_reload_checks_the_pinned_host_schema() {
    let hash = load(IMAGE).header().binding_hash;
    let options = CompiledBundleOptions::default().with(|config| {
        config.bindings =
            BundleHostBindings::default().with(|options| options.host_schema_hash = Some(hash))
    });
    let original = runtime_module(IMAGE, options);
    let replacement = runtime_module(BINDINGS, Default::default());
    assert_ne!(hash, load(BINDINGS).header().binding_hash);
    assert_atomic_admission_failure(
        Arc::clone(&original),
        None,
        Arc::clone(&replacement),
        "E609",
    );
    let unpinned = runtime_module(IMAGE, Default::default());
    assert_atomic_admission_failure(original, Some(unpinned), replacement, "E609");
}

#[test]
fn row_pool_keeps_its_abi_pin_without_resident_slots() {
    let hash = load(IMAGE).host_schema_hash().unwrap();
    let pinned = || {
        runtime_module(
            IMAGE,
            CompiledBundleOptions::default().with(|config| {
                config.bindings = BundleHostBindings::default()
                    .with(|options| options.host_schema_hash = Some(hash))
            }),
        )
    };
    let unpinned = || runtime_module(IMAGE, Default::default());
    let incompatible = || runtime_module(BINDINGS, Default::default());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let container = tree.spawn(NodeKind::Box, Default::default());
    for original in [pinned(), unpinned()] {
        let mut pool = VirtualRowPool::new(original, "Row", 1, ["label"]);
        pool.reload_module(&mut tree, &mut store, pinned()).unwrap();
        for with_row in [false, true, false, true] {
            if with_row {
                pool.reconcile(&mut tree, &mut store, container, [(1, &["row".into()][..])])
                    .unwrap();
            } else {
                pool.unmount(&mut tree, &mut store).unwrap();
            }
            assert_eq!(pool.resident_slots(), usize::from(with_row));
            let token = pool.slot_token(&1);
            for compatible in [unpinned(), unpinned()] {
                pool.reload_module(&mut tree, &mut store, Arc::clone(&compatible))
                    .unwrap();
                assert_eq!(pool.slot_token(&1), token);
                let revision = store.value_revision();
                let error = pool
                    .reload_module(&mut tree, &mut store, incompatible())
                    .unwrap_err();
                assert!(
                    matches!(&error, VirtualRowPoolError::Blueprint(error) if error.message.contains("E609")),
                    "{error}"
                );
                assert_eq!(store.value_revision(), revision);
                assert_eq!(pool.slot_token(&1), token);
                assert_eq!(tree.children(container).len(), usize::from(with_row));
                if with_row {
                    let row = pool.row_mount(&1).unwrap();
                    assert_eq!(row.host_schema_hash(), hash);
                    assert!(Arc::ptr_eq(row.module().unwrap(), &compatible));
                    assert_eq!(
                        store.get(pool.row_path(&1, "label").unwrap()),
                        Some(&"row".into())
                    );
                }
            }
        }
        pool.unmount(&mut tree, &mut store).unwrap();
    }
}

#[test]
fn consecutive_mount_and_pool_reloads_share_the_effective_sandbox() {
    let bytes = include_bytes!("fixtures/row_pool.fretb");
    let namespace = MountId("mod.binary_policy".into());
    let mut initial = SandboxPolicy::for_mount(namespace.clone());
    initial.limits.max_depth = 16;
    let mut stricter = initial.clone();
    stricter.limits.max_nodes /= 2;
    stricter.limits.max_depth *= 2;
    let initial = MountProfile::sandboxed(initial);
    let stricter = MountProfile::sandboxed(stricter);
    let tightened = initial.tightened(&stricter);
    let make = |profile| {
        super::module(
            bytes,
            CompiledBundleOptions::default().with(|options| {
                options.profile = profile;
                options.namespace = Some(namespace.clone());
            }),
        )
    };
    let original = make(initial.clone());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = original
        .mount(&mut tree, &mut store, "Window", Default::default())
        .unwrap();
    let root = mount.root();
    let mut pool = VirtualRowPool::new(original, "Window", 1, ["name"]);
    let container = tree.spawn(NodeKind::Box, Default::default());
    let admit_row = |pool: &mut VirtualRowPool<_>, tree: &mut UiTree, store: &mut DataStore| {
        pool.reconcile(tree, store, container, [(1, &["row".into()][..])])
            .unwrap();
    };
    let verify = |mount: &fret_data::runtime::MountedBundle, expected: &MountProfile| {
        assert_eq!(&mount.mount_profile(), expected);
        assert_eq!(mount.sandbox_policy(), expected.sandbox_policy());
        let runtime = &mount;
        assert_eq!(&runtime.mount_profile(), expected);
        assert_eq!(runtime.sandbox_policy(), expected.sandbox_policy());
    };
    admit_row(&mut pool, &mut tree, &mut store);
    verify(&mount, &initial);
    verify(pool.row_mount(&1).unwrap(), &initial);
    for (requested, expected) in [
        (MountProfile::default(), &initial),
        (initial.clone(), &initial),
        (stricter, &tightened),
        (MountProfile::default(), &tightened),
        (tightened.clone(), &tightened),
    ] {
        let token = pool.slot_token(&1).unwrap();
        let next = make(requested);
        mount
            .reload_module(&mut tree, &mut store, Arc::clone(&next))
            .unwrap();
        pool.reload_module(&mut tree, &mut store, next).unwrap();
        assert_eq!(mount.root(), root);
        assert_eq!(pool.slot_token(&1), Some(token));
        verify(&mount, expected);
        verify(pool.row_mount(&1).unwrap(), expected);
        pool.unmount(&mut tree, &mut store).unwrap();
        admit_row(&mut pool, &mut tree, &mut store);
        verify(pool.row_mount(&1).unwrap(), expected);
    }
}

#[test]
fn identical_image_reloads_changed_custom_tag_registrations() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let program = |tag| CompiledModule::from_verified_bundle(load(IMAGE), &[tag]).unwrap();
    let original = DIALOG.with_default_focusable(false);
    let updated = DIALOG.with_default_focusable(true);
    let first = program(original);
    let mut mount = first
        .mount(&mut tree, &mut store, "Presence", Default::default())
        .unwrap();
    let dialog = mount.named_node("dialog").unwrap();
    assert_eq!(tree.focus_mode(dialog), FocusMode::None);
    let next = program(updated);
    assert_eq!(first.fretb_bytes(), next.fretb_bytes());
    mount
        .reload_module(&mut tree, &mut store, Arc::clone(&next))
        .unwrap();
    assert!(Arc::ptr_eq(mount.module().unwrap(), &next));
    let [published] = mount.registered_tags() else {
        panic!("expected the dialog registration")
    };
    assert!(published.is_compatible_with(&mount.module().unwrap().custom_tags()[0]));
    assert!(!published.is_compatible_with(&original));
    assert_eq!(
        tree.focus_mode(mount.named_node("dialog").unwrap()),
        FocusMode::All
    );
}

#[test]
fn binary_pool_reload_rejects_a_candidate_over_sandbox_budget() {
    let namespace = MountId("mod.binary_rows".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    let make = |policy| {
        runtime_module(
            IMAGE,
            CompiledBundleOptions::default().with(|options| {
                options.profile = MountProfile::sandboxed(policy);
                options.namespace = Some(namespace.clone());
            }),
        )
    };
    let original = make(policy.clone());
    policy.limits.max_nodes = 0;
    assert_atomic_admission_failure(original, None, make(policy), "Limit(Nodes)");
}

fn assert_atomic_admission_failure(
    original: Arc<CompiledModule>,
    intermediate: Option<Arc<CompiledModule>>,
    replacement: Arc<CompiledModule>,
    message: &str,
) {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let container = tree.spawn(NodeKind::Box, Default::default());
    let mut pool = VirtualRowPool::new(Arc::clone(&original), "Row", 1, ["label"]);
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(1, &["Admitted".into()][..])],
    )
    .unwrap();
    let token = pool.slot_token(&1).unwrap();
    let path = pool.row_path(&1, "label").unwrap();
    let live = if let Some(module) = intermediate {
        pool.reload_module(&mut tree, &mut store, Arc::clone(&module))
            .unwrap();
        module
    } else {
        original
    };
    let error = pool
        .reload_module(&mut tree, &mut store, replacement)
        .unwrap_err();
    assert!(
        matches!(&error, VirtualRowPoolError::Blueprint(issue) if issue.message.contains(message)),
        "{error}"
    );
    assert_eq!(pool.slot_token(&1), Some(token));
    assert_eq!(pool.row_path(&1, "label"), Some(path));
    assert_eq!(store.get(path), Some(&"Admitted".into()));
    assert!(Arc::ptr_eq(
        pool.row_mount(&1).unwrap().module().unwrap(),
        &live
    ));
}

#[test]
fn verified_binary_mount_and_pool_reload_bind_externs_actions_records_and_tokens() {
    let initial = load(BINDINGS);
    let externs = initial.externs().unwrap();
    let [declaration] = externs.as_slice() else {
        panic!("expected one public extern")
    };
    let ty = declaration.type_id();
    let options = CompiledBundleOptions::default().with(|config| {
        config.bindings = BundleHostBindings::default().with(|options| {
            options.externs = vec!["host.contact".into()];
            options.actions = vec!["host.choose".into()];
            options.token_schemas = vec!["Palette".into()];
            options.record_fields = BTreeMap::from([(ty, vec!["name".into(), "count".into()])]);
            options.host_schema_hash = Some(initial.header().binding_hash);
        })
    });
    let module =
        CompiledModule::from_verified_bundle_with_options(initial, &[], options.clone()).unwrap();
    assert_eq!(
        module.public_bundle_externs().unwrap(),
        [("host.contact", true, ty)]
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let contact = store.path("host.contact");
    let record = |name: &str, count: i64| {
        UiValue::Object(
            BTreeMap::from([("name".into(), name.into()), ("count".into(), count.into())]).into(),
        )
    };
    assert!(store.set(contact, record("Ada", 7)));
    let mut mount = module
        .mount(&mut tree, &mut store, "Row", Default::default())
        .unwrap();
    let mut pool = VirtualRowPool::new(module, "Row", 1, ["label"]);
    let container = tree.spawn(NodeKind::Box, Default::default());
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(1, &["Custom".into()][..])],
    )
    .unwrap();
    let assert_bindings = |tree: &mut UiTree,
                           store: &mut DataStore,
                           mount: &fret_data::runtime::MountedBundle,
                           caption: &str,
                           payload: &str| {
        let node = mount.named_node("caption").unwrap();
        assert_eq!(tree.text_content(node).unwrap().as_str(), caption);
        let row = mount.named_node("row").unwrap();
        let token = ReadScopedPath::<UiValue>::token("$Palette.background", None)
            .id_at(store, mount, row)
            .unwrap();
        let color = store.get(token).unwrap().clone();
        assert!(matches!(color, UiValue::Color(_)));
        let choose = mount.named_node("choose").unwrap();
        let action = mount.host_action("host.choose").unwrap();
        assert!(tree.trigger(choose, &EventKind::Click, ChangeSource::Mouse));
        let actions = store
            .publish_frame(tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger { source, action: id, payload: Some(value), .. }]
            if *source == choose && *id == action && *value == UiValue::from(payload)),
            "{actions:?}"
        );
        color
    };
    let before = assert_bindings(&mut tree, &mut store, &mount, "Ada: 7", "Ada");
    let row = pool.row_mount(&1).unwrap();
    assert_eq!(
        assert_bindings(&mut tree, &mut store, row, "Ada: 7", "Ada"),
        before
    );
    let caption = row.named_node("caption").unwrap();
    let slot = pool.slot_token(&1).unwrap();
    let field = pool.row_path(&1, "label").unwrap();
    assert!(store.set(contact, record("Lin", 9)));
    mount.flush(&mut tree, &mut store).unwrap();
    let next =
        CompiledModule::from_verified_bundle_with_options(load(BINDINGS_RELOAD), &[], options)
            .unwrap();
    pool.reload_module(&mut tree, &mut store, next).unwrap();
    let row = pool.row_mount(&1).unwrap();
    assert_eq!(row.named_node("caption"), Some(caption));
    assert_eq!(pool.slot_token(&1), Some(slot));
    assert_eq!(pool.row_path(&1, "label"), Some(field));
    assert_eq!(store.get(field), Some(&"Custom".into()));
    let after = assert_bindings(&mut tree, &mut store, row, "Updated Lin: 9", "Lin");
    assert_ne!(before, after);
}

#[test]
fn binary_row_templates_resolve_by_rom_site_across_modules() {
    let bundle = load(SCOPES);
    const INTERNAL: [&str; 2] = ["scopes::Row", "scopes::Row@2"];
    assert_eq!(
        bundle.entry_names().unwrap(),
        ["Main", "Row", INTERNAL[0], INTERNAL[1]]
    );
    let handles = ["left", "right"];
    let (mut probe_tree, mut probe_store) = (UiTree::new(), DataStore::new());
    let probe = bundle
        .mount(
            "Main",
            &mut probe_tree,
            &mut probe_store,
            BundleMountOptions::default(),
        )
        .unwrap();
    let row_templates = handles
        .into_iter()
        .zip(INTERNAL)
        .map(|(handle, entry)| {
            BundleRowTemplate::new(
                probe
                    .node_source_key(probe.named_node(handle).unwrap())
                    .unwrap(),
                "Row".into(),
                entry.into(),
            )
        })
        .collect::<Vec<_>>();
    let options = CompiledBundleOptions::default().with(|options| {
        options.row_templates = row_templates;
        options.internal_row_entries = INTERNAL.into_iter().map(Into::into).collect();
    });
    let mut invalid = options.clone();
    invalid.row_templates[0] = options.row_templates[0]
        .clone()
        .with_entry("Missing".into());
    assert!(
        CompiledModule::from_verified_bundle_with_options(bundle.clone(), &[], invalid).is_err()
    );
    let mut invalid = options.clone();
    let site = options.row_templates[0].site();
    invalid.row_templates[0] = options.row_templates[0]
        .clone()
        .with_site((site.0, u32::MAX));
    assert!(
        CompiledModule::from_verified_bundle_with_options(bundle.clone(), &[], invalid).is_err()
    );
    let module = CompiledModule::from_verified_bundle_with_options(bundle, &[], options).unwrap();
    assert_eq!(module.entry_template_names(), ["Main", "Row"]);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = module
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    assert_eq!(
        mount.resolve_entry_template(mount.root(), "Row"),
        Some("Row")
    );
    for ((handle, entry), text) in handles
        .into_iter()
        .zip(INTERNAL)
        .zip(["Left: Item", "Right: Item"])
    {
        let control = mount.named_node(handle).unwrap();
        assert_eq!(mount.resolve_entry_template(control, "Row"), Some(entry));
        assert!(
            module
                .mount(&mut tree, &mut store, entry, Default::default())
                .is_err()
        );
        let container = tree.spawn(NodeKind::Box, Default::default());
        let mut pool = VirtualRowPool::new(Arc::clone(&module), entry, 1, ["label"]);
        pool.reconcile(
            &mut tree,
            &mut store,
            container,
            [(1, &["Item".into()][..])],
        )
        .unwrap();
        let label = pool.row_mount(&1).unwrap().named_node("label").unwrap();
        assert_eq!(tree.text_content(label).unwrap().as_str(), text);
    }
}
