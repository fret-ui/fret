use super::*;

#[cfg(feature = "source")]
#[test]
fn rejected_resident_plans_leave_rows_pending_for_the_next_publication() {
    use crate::{VirtualRowPool, VirtualRowPoolError};
    use fret_core::NodeStyle;

    let module = crate::parse_blueprint(
        r#"@fret(1)
component Row() {
    state name: String = ""
    text(name)
}"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut pool = VirtualRowPool::new(module.clone(), "Row", 9, ["name"]);
    let mut other = VirtualRowPool::<usize>::new(module, "Row", 9, ["name"]);
    let fields = [UiValue::from("old")];
    pool.reconcile(
        &mut tree,
        &mut store,
        root,
        (0..9).map(|key| (key, fields.as_slice())),
    )
    .unwrap();
    let rows = tree.children(root).to_vec();
    for key in 0..9 {
        assert!(store.set(pool.row_path(&key, "name").unwrap(), "new".into()));
    }
    for attempt in 0..4 {
        let mut batch = store.begin_publication().unwrap();
        let plan = pool
            .prepare_resident_flush(&mut tree, &mut batch)
            .unwrap()
            .unwrap();
        match attempt {
            0 => drop(plan),
            1 => assert!(matches!(
                pool.try_publish_module_reload(&mut tree, &mut batch, plan),
                Err(VirtualRowPoolError::PublicationStage)
            )),
            2 => {
                batch.start_projection(plan.closing_layers());
                assert!(matches!(
                    other.try_publish_module_reload(&mut tree, &mut batch, plan),
                    Err(VirtualRowPoolError::ForeignOwner)
                ));
            }
            _ => {
                batch.start_projection(plan.closing_layers());
                pool.try_publish_module_reload(&mut tree, &mut batch, plan)
                    .unwrap();
                batch.commit_publication_inputs();
                batch.finish_publication(&mut tree);
            }
        }
        if attempt < 3 {
            batch.reject_publication(&mut tree);
        }
        assert_eq!(tree.children(root), rows);
        for &row in &rows {
            let label = tree.children(row)[0];
            assert_eq!(
                tree.text_content(label).unwrap().as_str(),
                if attempt < 3 { "old" } else { "new" }
            );
        }
    }
}

#[test]
fn deep_row_projection_pushdown_writeback_and_rollback_fit_a_debug_thread() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let bundle = |value| {
                (0..768).fold(I64(value), |child, _| {
                    UiValue::from(vec![UiValue::from(std::collections::BTreeMap::from([
                        ("id".into(), I64(1)),
                        ("child".into(), child),
                    ]))])
                })
            };
            let mut store = DataStore::new();
            let mut tree = UiTree::new();
            let root = store.path("rows");
            assert!(store.set(root, bundle(1)));
            let leaf = (0..768).fold(root, |path, _| {
                store
                    .project_row(path, "id", &ValueKey::I64(1), 0, "child")
                    .unwrap()
            });
            assert_eq!(store.get(leaf), Some(&I64(1)));
            assert!(store.set(root, bundle(2)));
            assert_eq!(store.get(leaf), Some(&I64(2)));
            assert!(store.set(leaf, I64(3)));
            assert_eq!(store.get(leaf), Some(&I64(3)));
            assert!(values_equal(store.get(root).unwrap(), &bundle(3)));
            let revision = store.value_revision();
            let mut publication = store.begin_publication().unwrap();
            publication
                .prepare_mount(MountToken::default(), |store| {
                    assert!(store.set(leaf, I64(4)));
                    Ok(())
                })
                .unwrap();
            assert_eq!(publication.get(leaf), Some(&I64(4)));
            publication.reject_publication(&mut tree);
            drop(publication);
            assert_eq!(store.value_revision(), revision);
            assert_eq!(store.get(leaf), Some(&I64(3)));
            assert!(values_equal(store.get(root).unwrap(), &bundle(3)));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn lagged_surface_removals_and_tree_retirement_release_owned_state() {
    use fret_core::{NodeStyle, layout::ViewportMetrics};

    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let owner = tree.id();
    let [gone, kept] = [(); 2].map(|_| tree.spawn(NodeKind::Box, NodeStyle::default()));
    let environment = SurfaceEnvironment::new(ViewportMetrics::new([100.0; 2]), 1.0, 1.0);
    store.set_surface_metrics(&tree, gone, environment);
    store.set_surface_metrics(&tree, kept, environment);
    let path = |store: &DataStore, root| {
        store
            .surface_environment_path(owner, root, "$env.dpi")
            .unwrap()
    };
    let [retired, alive] = [path(&store, gone), path(&store, kept)];
    tree.set_reduced_motion(true);
    store.flush(&mut tree);

    let mut probe = tree.removal_cursor();
    assert!(tree.remove_subtree(gone));
    for _ in 0..4_100 {
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        assert!(tree.remove_subtree(node));
    }
    assert!(tree.drain_removals(&mut probe).is_err());
    store.flush(&mut tree);
    assert_eq!(
        store.surface_environment_path(owner, gone, "$env.dpi"),
        None
    );
    assert_eq!(store.get(retired), None);
    assert_eq!(store.get(alive), Some(&UiValue::F64(1.0)));

    assert!(tree.remove_subtree(kept));
    store.flush(&mut tree);
    assert_eq!(store.get(alive), None);
    assert!(!store.surface_removals.contains_key(&owner));
    store.remove_tree(owner);
    assert!(probe.is_live());
}

#[test]
fn mount_churn_reuses_dense_slots_without_reusing_ids() {
    let mut store = DataStore::new();
    let tree = UiTree::new();
    let namespace = MountId("scope".into());
    let name = namespace.qualify("counter");
    let mut previous = None;

    for count in 0..64 {
        let token = MountToken(next_id());
        assert!(store.register_mount(tree.id(), token, &namespace).is_some());
        let path = store
            .transaction(token, |store| {
                let path = store.path_with_origin(&name, Local);
                assert!(store.set(path, I64(count)));
                Ok(path)
            })
            .unwrap();
        assert_ne!(previous, Some(path));
        assert_eq!(store.get(path), Some(&I64(count)));
        assert_eq!(store.state.values.len(), 2);
        assert!(store.remove_mount(token).is_some());
        assert_eq!(store.get(path), None);
        previous = Some(path);
    }
}

#[test]
fn secret_string_channel_caches_ui_value_on_demand_and_invalidates_on_write() {
    let mut store = DataStore::new();
    let path = store.path("auth.password");
    assert!(store.set_privacy(path, PathPrivacy::Secret));
    assert!(store.set_secret_str(path, "correct-horse-battery-staple"));
    assert_eq!(store.secret_str(path), Some("correct-horse-battery-staple"));
    assert_eq!(store.public_value(path), None);

    let key = store.key::<String>("auth.password");
    assert_eq!(
        store.get_typed_ref(key),
        Some("correct-horse-battery-staple")
    );
    let idx = store.state.interner.index(path).unwrap();
    assert!(
        !store.state.paths[idx]
            .secret
            .as_ref()
            .unwrap()
            .has_cached_ui_value()
    );

    assert!(!store.set_secret_str(path, "correct-horse-battery-staple"));
    assert!(store.set_secret_str(path, "rotated-secret-value"));
    assert_eq!(store.secret_str(path), Some("rotated-secret-value"));
    assert!(
        !store.state.paths[idx]
            .secret
            .as_ref()
            .unwrap()
            .has_cached_ui_value()
    );
    // DataStore::get() materializes and reuses the borrowed value.
    assert_eq!(
        store.get(path),
        Some(&UiValue::from("rotated-secret-value"))
    );
    assert!(
        store.state.paths[idx]
            .secret
            .as_ref()
            .unwrap()
            .has_cached_ui_value()
    );
    assert!(std::ptr::eq(
        store.get(path).unwrap(),
        store.get(path).unwrap()
    ));
    // Subsequent secret writes discard the cached value.
    assert!(store.set_secret_str(path, "next-secret-value"));
    assert!(
        !store.state.paths[idx]
            .secret
            .as_ref()
            .unwrap()
            .has_cached_ui_value()
    );
}

#[test]
fn retiring_a_live_mount_or_pool_cancels_its_native_session() {
    use fret_core::{
        ChangeSource, CommitPolicy, FocusMode, NodeStyle, TextSettlementStatus, WriteBinding,
        text::TextEditConfig,
    };
    for pooled in [false, true] {
        let (mut store, mut tree) = (DataStore::new(), UiTree::new());
        let path = store.path_with_origin("draft", Local);
        assert!(store.set(path, "".into()));
        let id = tree.spawn(
            NodeKind::Text(Default::default()),
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        );
        tree.set_text_input(id, Some(TextEditConfig::default()));
        tree.set_write_bindings(
            id,
            &[(
                "value".into(),
                WriteBinding {
                    path,
                    commit: CommitPolicy::Session,
                },
            )],
        );
        assert!(tree.set_focus_in(id, id));
        assert!(tree.paste_text(id, "pending", ChangeSource::Keyboard));
        store.publish_frame(&mut tree, []).unwrap();
        let last = tree.pending_text_edits(id).next_back().unwrap();
        if pooled {
            store.retire_pooled_edits(&mut tree, [path]);
        } else {
            store.cancel_mount_edits(&mut tree, |source| source == id);
        }
        assert_eq!(tree.pending_text_edits(id).len(), 0);
        assert_eq!(
            tree.last_text_settlement(id),
            Some((last.seq(), last.tx(), TextSettlementStatus::Cancelled))
        );
    }
}
