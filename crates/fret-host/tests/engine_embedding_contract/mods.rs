use super::*;

#[test]
fn sandbox_rejection_and_frame_quarantine_preserve_live_host_bindings() {
    use fret_core::{
        ModFrameUsage,
        runtime::{ModRuntimeState, ModRuntimeUsage},
    };
    use fret_data::{
        MountId, SandboxLimit, SandboxPolicy, ValidationKind,
        runtime::{BundleError, BundleMountOptions, FretBundle},
    };
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("caption");
    let _ = store.set(path, "safe".into());
    let mut host = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(
            "@fret(1)\nextern caption: String\nexport component Main() { text &label(caption) }",
        )
        .unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = host.root();
    let sentinel = tree
        .spawn_child(
            root,
            fret_core::NodeKind::Text("".into()),
            Default::default(),
        )
        .unwrap();
    store.replace_bindings(&tree, sentinel, [("value".into(), path, None)]);
    store.flush(&mut tree);
    let count = tree.len();
    let namespace = MountId("mod.budget".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.limits.max_nodes = 2;
    let options = BundleMountOptions::default().with(|o| {
        o.parent = Some(root);
        o.sandbox = Some(&policy);
        o.namespace = Some(&namespace);
    });
    let oversized = FretBundle::compile_single_module(
        "@fret(1)\nexport component Main() { for item in [1, 2, 3] key item { row } }",
    )
    .unwrap();
    let rejected = oversized
        .mount("Main", &mut tree, &mut store, options)
        .unwrap_err();
    assert!(
        matches!(rejected,BundleError::Sandbox(issue) if issue.kind()==&ValidationKind::Limit(SandboxLimit::Nodes))
    );
    assert_eq!(tree.len(), count);
    let bundle =
        FretBundle::compile_single_module("@fret(1)\nexport component Main() { frame &popup }")
            .unwrap();
    let mut admitted = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let popup = admitted.named_node("popup").unwrap();
    store.replace_bindings(&tree, popup, [("value".into(), path, None)]);
    store.flush(&mut tree);
    assert_eq!(store.inspect_path(path).unwrap().subscribers().len(), 2);
    let id = tree.register_mod_runtime(ModFrameUsage::default());
    assert!(tree.mount_mod_runtime(id, admitted.root()));
    tree.open_presentation(OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Persistent),
    ))
    .unwrap();
    let breach = ModFrameUsage::default().with(|config| {
        config.resources = ModRuntimeUsage::default().with(|options| options.offscreen_layers = 1)
    });
    assert_eq!(
        tree.record_mod_runtime_usage(id, breach),
        Some(ModRuntimeState::Quarantined)
    );
    assert!(tree.layers().contains(popup));
    tree.begin_frame();
    let [warning] = tree.last_mod_frame_diagnostics() else {
        panic!("expected one quarantine")
    };
    assert_eq!(
        (warning.mod_id(), warning.diagnostic().code()),
        (id, "W603")
    );
    assert_eq!(
        tree.mod_runtime_state(id),
        Some(ModRuntimeState::RolledBack)
    );
    assert!(!tree.layers().contains(popup));
    assert_eq!(tree.len(), count);
    assert!(admitted.retire_if_root_lost(&mut tree, &mut store).unwrap());
    let _ = store.set(path, "updated".into());
    store.flush(&mut tree);
    host.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.text_content(host.named_node("label").unwrap())
            .unwrap()
            .as_str(),
        "updated"
    );
    assert_eq!(tree.text_content(sentinel).unwrap().as_str(), "updated");
    assert_eq!(store.inspect_path(path).unwrap().subscribers().len(), 1);
    assert_eq!(
        host.flush_with_stats(&mut tree, &mut store)
            .unwrap()
            .bindings_evaluated,
        0
    );
    tree.begin_frame();
    assert!(tree.last_mod_frame_diagnostics().is_empty());
}

#[test]
fn verified_mod_quarantine_restores_paint_and_pool_watermark() {
    use fret_core::{
        ModFrameUsage,
        runtime::{ModRuntimeState, ModRuntimeUsage},
    };
    use fret_data::runtime::{BundleMountOptions, FretBundle, ModArchive};
    use fret_tooling::project::MemoryPackageFs;
    let mut files = MemoryPackageFs::new();
    files.insert_text("host/fret.toml", include_str!("fixture/host.toml"));
    files.insert_text("host/src/main.fret", include_str!("fixture/host.fret"));
    let bundle = FretBundle::compile_package(&files, "host", None, &Default::default()).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with(|o| o.package = Some("hud")),
        )
        .unwrap();
    let card = mount.named_node("card").unwrap();
    let before = mount.pool_watermark();
    let nodes = tree.len();
    assert_eq!(tree.style(card).unwrap().opacity, 0.875);
    let archive = ModArchive::from_fretpak(
        include_bytes!("fixture/overlay.fretpak"),
        &fret_loader::MountProfile::default(),
    )
    .unwrap();
    let id = mount
        .mount_mod(&archive, &mut tree, &mut store)
        .unwrap()
        .id()
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(card).unwrap().opacity, 0.5);
    assert_ne!(mount.pool_watermark(), before);
    let usage = ModFrameUsage::default().with(|config| {
        config.resources =
            ModRuntimeUsage::default().with(|options| options.offscreen_layers = u32::MAX)
    });
    assert_eq!(
        tree.record_mod_runtime_usage(id, usage),
        Some(ModRuntimeState::Quarantined)
    );
    assert_eq!(tree.style(card).unwrap().opacity, 0.5);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.mod_runtime_state(id),
        Some(ModRuntimeState::RolledBack)
    );
    assert_eq!(mount.pool_watermark(), before);
    assert_eq!(tree.len(), nodes);
    assert_eq!(tree.style(card).unwrap().opacity, 0.875);
    assert!(mount.mod_pool_base(id).is_none());
    assert!(!store.has_pending_publication(&tree));
}
