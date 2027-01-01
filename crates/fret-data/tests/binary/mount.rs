use fret_core::{
    NodeId, NodeKind, UiTree,
    behaviors::{Layer, LayerKind},
};

use fret_data::{
    DataStore, UiValue, VirtualRowPool,
    frame::EditSettlement,
    patch::{
        CompiledModule, ControllerCandidate, ControllerProjections, CustomTagSpec, MountPublication,
    },
    schema::{ControlPortSpec, PartSpec, PortKind, PortPhase, PropSpec, PropType},
};

use fret_data::runtime::{BundleMountOptions, FretBundle, MountedBundle};

pub(super) const IMAGE: &[u8] = include_bytes!("../../src/runtime/binary_runtime.fretb");

fn bundle() -> FretBundle {
    FretBundle::from_fretb(IMAGE, &Default::default()).unwrap()
}

#[cfg(feature = "source")]
#[test]
fn fixture_matches_its_source() {
    let source = include_str!("../../src/runtime/binary_runtime.fret");
    let module = fret_data::blueprint::parse_blueprint_with_tags(source, &[DIALOG])
        .unwrap()
        .compile(&[DIALOG])
        .unwrap();
    if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/runtime/binary_runtime.fretb");
        std::fs::write(path, module.fretb_bytes().unwrap()).unwrap();
        return;
    }
    assert_eq!(module.fretb_bytes(), Some(IMAGE));
}

#[test]
fn bundle_frame_settles_dormant_children_before_publication() {
    struct Controller {
        gate: NodeId,
        mounted: bool,
        preparations: usize,
    }

    impl MountPublication for Controller {
        fn pending(&self, _: &UiTree, _: &DataStore, _: &MountedBundle) -> bool {
            true
        }

        fn prepare(
            &mut self,
            _: &UiTree,
            _: &mut DataStore,
            _: &MountedBundle,
            candidate: ControllerCandidate<'_>,
            edits: &mut ControllerProjections<'_>,
        ) {
            if candidate.previous() == Some(self.gate) {
                self.preparations += 1;
                edits.children_mounted(self.mounted);
            }
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle()
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let gate = mount.named_node("gate").unwrap();
    assert!(mount.node_debug_origin(gate).is_none());
    assert!(tree.node_debug_label(gate).is_none());
    let detail = mount.named_node("detail").unwrap();
    assert_eq!(tree.parent(detail), Some(gate));
    let mut controller = Controller {
        gate,
        mounted: false,
        preparations: 0,
    };

    store
        .publish_mounts_with(&mut tree, [&mut mount], None, true, &mut controller)
        .unwrap();
    assert!(controller.preparations >= 2);
    assert!(tree.children(gate).is_empty());
    assert!(mount.named_node("detail").is_none());

    controller.mounted = true;
    store
        .publish_mounts_with(&mut tree, [&mut mount], None, true, &mut controller)
        .unwrap();
    let detail = mount.named_node("detail").unwrap();
    assert_eq!(mount.named_node("gate"), Some(gate));
    assert_eq!(tree.children(gate), [detail]);
    assert_eq!(tree.text_content(detail).unwrap().as_str(), "Ready");
}

#[test]
fn bundle_reload_rejects_an_unsettled_controller_candidate_before_publication() {
    struct Controller {
        gate: NodeId,
        staged: fret_data::PathId,
        update: fret_data::PathId,
        settle: bool,
        mount_children: bool,
        commits: usize,
    }

    impl MountPublication for Controller {
        fn stage(
            &mut self,
            _: &UiTree,
            store: &mut DataStore,
            _: &MountedBundle,
            _: &[EditSettlement],
        ) {
            assert!(store.set(self.staged, "Updated".into()));
        }

        fn pending(&self, _: &UiTree, _: &DataStore, _: &MountedBundle) -> bool {
            true
        }

        fn prepare(
            &mut self,
            _: &UiTree,
            store: &mut DataStore,
            _: &MountedBundle,
            candidate: ControllerCandidate<'_>,
            edits: &mut ControllerProjections<'_>,
        ) {
            if candidate.previous() == Some(self.gate) {
                let _ = store.set(self.update, "Prepared".into());
                edits.children_mounted(!self.settle && self.mount_children);
                self.mount_children = !self.mount_children;
            }
        }

        fn commit(
            &mut self,
            _: &mut UiTree,
            _: &mut DataStore,
            _: &mut MountedBundle,
            _: &[NodeId],
            _: &[EditSettlement],
        ) {
            self.commits += 1;
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let image = bundle();
    let options = BundleMountOptions::default();
    let mut mount = image.mount("Main", &mut tree, &mut store, options).unwrap();
    let gate = mount.named_node("gate").unwrap();
    let detail = mount.named_node("detail").unwrap();
    let occupant = tree.occupant_id(detail).unwrap();
    let staged = store.path("staged");
    let update = store.path("update");
    assert!(store.set(staged, "Original".into()));
    assert!(store.set(update, "Original".into()));
    let revision = store.value_revision();
    let generation = mount.structure_generation();
    let mut controller = Controller {
        gate,
        staged,
        update,
        settle: false,
        mount_children: false,
        commits: 0,
    };

    let error = store
        .reload_bundle_with(
            &mut tree,
            &mut mount,
            &image,
            "Main",
            options,
            &mut controller,
        )
        .unwrap_err();
    assert!(error.to_string().contains("do not settle"));
    assert_eq!(controller.commits, 0);
    assert_eq!(store.value_revision(), revision);
    assert_eq!(store.get(staged), Some(&"Original".into()));
    assert_eq!(store.get(update), Some(&"Original".into()));
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(mount.named_node("detail"), Some(detail));
    assert!(occupant.is_live_in(&tree));

    controller.settle = true;
    let impact = store
        .reload_bundle_with(
            &mut tree,
            &mut mount,
            &image,
            "Main",
            options,
            &mut controller,
        )
        .unwrap();
    assert_eq!(controller.commits, 1);
    assert_eq!(store.get(staged), Some(&"Updated".into()));
    assert_eq!(store.get(update), Some(&"Prepared".into()));
    assert_eq!(mount.named_node("gate"), Some(gate));
    assert!(tree.children(gate).is_empty());
    assert!(impact.survivors.iter().any(|entry| entry.previous == detail
        && entry.decision == fret_data::patch::ReloadDecision::Remove));
}

#[test]
fn failed_binary_commit_rolls_back_staged_writes_and_allows_retry() {
    struct Controller {
        path: fret_data::PathId,
        editor: NodeId,
        reject: bool,
    }

    impl MountPublication for Controller {
        fn stage(
            &mut self,
            _: &UiTree,
            store: &mut DataStore,
            _: &MountedBundle,
            _: &[EditSettlement],
        ) {
            assert!(store.set(self.path, "candidate".into()));
        }

        fn try_commit(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &mut MountedBundle,
            _: &[NodeId],
            _: &[EditSettlement],
        ) -> Result<(), fret_data::BlueprintError> {
            assert_eq!(store.get(self.path), Some(&"candidate".into()));
            tree.apply_bound_editor_text(
                self.editor,
                "candidate",
                fret_core::TextValueOrigin::new(self.path, 2),
            );
            if self.reject {
                return Err(fret_data::BlueprintError::new(
                    Default::default(),
                    "controller rejected",
                ));
            }
            Ok(())
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let image = bundle();
    let mut mount = image
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let path = store.path("staged");
    assert!(store.set(path, "original".into()));
    let revision = store.value_revision();
    let editor = tree.spawn(NodeKind::Text("original".into()), Default::default());
    tree.set_text_input(editor, Some(Default::default()));
    let mut controller = Controller {
        path,
        editor,
        reject: true,
    };
    let error = store
        .reload_bundle_with(
            &mut tree,
            &mut mount,
            &image,
            "Main",
            Default::default(),
            &mut controller,
        )
        .unwrap_err();
    assert!(error.to_string().contains("controller rejected"));
    assert_eq!(store.publication_stage(), None);
    assert_eq!(store.value_revision(), revision);
    assert_eq!(store.get(path), Some(&"original".into()));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "original");
    controller.reject = false;
    store
        .reload_bundle_with(
            &mut tree,
            &mut mount,
            &image,
            "Main",
            Default::default(),
            &mut controller,
        )
        .unwrap();
    assert_eq!(store.get(path), Some(&"candidate".into()));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "candidate");
}

#[test]
fn direct_mount_flush_leaves_manual_bindings_for_the_store() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle()
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let node = tree.spawn(NodeKind::Text("old".into()), Default::default());
    let path = store.path("manual");
    store.replace_bindings(&tree, node, [("value".into(), path, None)]);
    assert!(store.set(path, "new".into()));
    let stats = mount.flush_with_stats(&mut tree, &mut store).unwrap();
    assert_eq!(stats.bindings_evaluated, 0);
    assert_eq!(tree.text_content(node).unwrap().as_str(), "old");
    assert_eq!(store.flush(&mut tree).bindings_patched, 1);
    assert_eq!(tree.text_content(node).unwrap().as_str(), "new");
}

#[test]
fn a_manual_binding_does_not_restage_unrelated_binary_controllers() {
    struct Controller {
        observer: NodeId,
        path: fret_data::PathId,
        observations: usize,
    }
    impl MountPublication for Controller {
        fn stage(
            &mut self,
            _: &UiTree,
            store: &mut DataStore,
            mount: &MountedBundle,
            _: &[EditSettlement],
        ) {
            if mount.root() == self.observer {
                self.observations += 1;
            } else {
                let _ = store.set(self.path, "published".into());
            }
        }
    }
    let observations = |bind: bool| {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let image = bundle();
        let mut observer = image
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let mut writer = image
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let node = tree.spawn(NodeKind::Text("old".into()), Default::default());
        let path = store.path("manual");
        if bind {
            store.replace_bindings(&tree, node, [("value".into(), path, None)]);
        }
        let mut controller = Controller {
            observer: observer.root(),
            path,
            observations: 0,
        };
        store
            .publish_mounts_with(
                &mut tree,
                [&mut observer, &mut writer],
                None,
                false,
                &mut controller,
            )
            .unwrap();
        assert_eq!(
            tree.text_content(node).unwrap().as_str(),
            if bind { "published" } else { "old" }
        );
        controller.observations
    };
    // The writer restarts admission for the whole group. A manual reader must
    // not cause an extra pass for the unrelated observer within that group.
    assert_eq!(observations(true), observations(false));
}

#[test]
fn bundle_reload_rejects_reentry_from_controller_commit() {
    struct Controller<'a> {
        other: &'a mut MountedBundle,
        image: &'a FretBundle,
        attempted: bool,
    }

    impl MountPublication for Controller<'_> {
        fn commit(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &mut MountedBundle,
            _: &[NodeId],
            _: &[EditSettlement],
        ) {
            let active = store.publication_stage().unwrap();
            let error = store
                .reload_bundle_with(
                    tree,
                    self.other,
                    self.image,
                    "Main",
                    Default::default(),
                    &mut (),
                )
                .unwrap_err();
            assert!(matches!(
                error,
                fret_data::runtime::BundleError::Runtime { .. }
            ));
            assert_eq!(store.publication_stage(), Some(active));
            self.attempted = true;
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let image = bundle();
    let mut mount = image
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let mut other = image
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let generation = other.structure_generation();
    let mut controller = Controller {
        other: &mut other,
        image: &image,
        attempted: false,
    };
    store
        .reload_bundle_with(
            &mut tree,
            &mut mount,
            &image,
            "Main",
            Default::default(),
            &mut controller,
        )
        .unwrap();
    assert!(controller.attempted);
    assert_eq!(other.structure_generation(), generation);
    assert_eq!(store.publication_stage(), None);
    store
        .reload_bundle_with(
            &mut tree,
            &mut other,
            &image,
            "Main",
            Default::default(),
            &mut (),
        )
        .unwrap();
}

pub(super) const DIALOG: CustomTagSpec = CustomTagSpec::new("dialog", &[])
    .with_properties(&[PropSpec::new("open", PropType::Bool)])
    .with_parts(&[PartSpec::required("content")])
    .with_control_metadata(
        &[ControlPortSpec {
            name: "open",
            kind: PortKind::Bool,
            phase: PortPhase::Presence,
            default_prop: None,
            request_action: None,
        }],
        &[],
    );

#[test]
fn bundle_frame_freezes_closing_controller_layer_bindings() {
    #[derive(Default)]
    struct Controller(Vec<NodeId>);

    impl MountPublication for Controller {
        fn commit(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            mount: &mut MountedBundle,
            changed: &[NodeId],
            _: &[EditSettlement],
        ) {
            let owner = mount.named_node("dialog").unwrap();
            let panel = mount.named_node("panel").unwrap();
            assert_eq!(changed, [owner]);
            assert_eq!(
                mount.presence_value(store, owner),
                Some(&UiValue::Bool(false))
            );
            assert!(tree.retire_layer(panel));
            self.0.extend_from_slice(changed);
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    let message = store.path("message");
    assert!(store.set(shown, true.into()));
    assert!(store.set(message, "Opening".into()));
    let mut mount = bundle()
        .mount(
            "Presence",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[shown, message])
                .with_tags(&[DIALOG]),
        )
        .unwrap();
    let owner = mount.named_node("dialog").unwrap();
    let panel = mount.named_node("panel").unwrap();
    let caption = mount.named_node("caption").unwrap();
    let generation = mount.structure_generation();
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "Opening");
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        mount.root(),
        Layer::new(panel, LayerKind::Modal),
    ))
    .unwrap();
    let opening = tree.opening_id(panel).unwrap();
    tree.set_exit_transition(panel, true);

    assert!(store.set(shown, false.into()));
    assert!(store.set(message, "Updated".into()));
    let mut controller = Controller::default();
    store
        .publish_mounts_with(&mut tree, [&mut mount], None, true, &mut controller)
        .unwrap();
    assert_eq!(controller.0, [owner]);
    assert_eq!(mount.structure_generation(), generation);
    assert!(tree.opening_id(panel).is_none());
    assert_eq!(tree.retained_opening_id(panel), Some(opening));
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "Opening");
    assert_eq!(store.get(message), Some(&UiValue::from("Updated")));
}

#[test]
fn verified_bundle_row_pool_reuses_slots_and_revokes_old_occupants() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let container = tree.spawn(NodeKind::Box, Default::default());
    let module = CompiledModule::from_verified_bundle(bundle(), &[DIALOG]).unwrap();
    assert_eq!(module.fretb_bytes(), Some(IMAGE));
    let mut pool = VirtualRowPool::new(module, "Row", 2, ["label"]);
    let [first, second, third] = ["First", "Second", "Third"].map(|label| [UiValue::from(label)]);
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(1, &first[..]), (2, &second[..])],
    )
    .unwrap();
    let retired = pool.slot_token(&1).unwrap();
    let survivor = pool.slot_token(&2).unwrap();
    let label = |pool: &VirtualRowPool<u32>, key| {
        pool.row_mount(&key).unwrap().named_node("label").unwrap()
    };
    let member = label(&pool, 2);
    assert_eq!(
        tree.text_content(label(&pool, 1)).unwrap().as_str(),
        "First"
    );

    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(2, &second[..]), (3, &third[..])],
    )
    .unwrap();
    let reused = pool.slot_token(&3).unwrap();
    assert_eq!(reused.occupant().node(), retired.occupant().node());
    assert_ne!(reused.generation, retired.generation);
    assert!(!pool.accepts_slot_token_in(&tree, retired));
    let path = pool.row_path(&3, "label").unwrap();
    assert!(!pool.set_guarded(&tree, &mut store, retired, path, "Stale".into()));
    assert!(pool.accepts_slot_token_in(&tree, reused));
    assert_eq!(pool.slot_token(&2), Some(survivor));
    assert_eq!(label(&pool, 2), member);
    assert_eq!(tree.text_content(member).unwrap().as_str(), "Second");
    assert_eq!(
        tree.text_content(label(&pool, 3)).unwrap().as_str(),
        "Third"
    );
    assert_eq!(
        tree.children(container),
        [survivor.occupant().node(), reused.occupant().node()]
    );
}
