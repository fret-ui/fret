use fret_core::{NodeId, UiTree};
use fret_data::BlueprintError;
use fret_data::{DataStore, PathId, patch::*, runtime::MountedBundle};
use smallvec::SmallVec;

#[test]
fn occupant_retirement_between_staging_and_publication_rejects_the_entire_batch() {
    use fret_core::{ChangeSource, EventKind};
    use fret_data::patch::{MountOptions, MountPublication, ResidentMountCandidate};

    struct Resident {
        owner: fret_data::InstanceId,
        container: NodeId,
        pool: VirtualRowPool<u32>,
        row: NodeId,
        field: PathId,
        retired: bool,
    }
    impl MountPublication for Resident {
        fn has_resident_mounts(&self, mount: &MountedBundle, _: bool) -> bool {
            mount.root_instance() == self.owner
        }
        fn prepare_resident_mounts(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            _: &MountedBundle,
            _: &ResidentMountCandidate<'_>,
        ) -> Result<SmallVec<[NodeId; 4]>, BlueprintError> {
            // Admission runs again after the first staging pass changes the field.
            let converged = store.get(self.field) == Some(&2.into());
            let plan = self.pool.prepare_window(
                tree,
                store,
                self.container,
                [(2, &[2.into()][..])],
                false,
            )?;
            assert_eq!(store.get(self.field), Some(&2.into()));
            if converged {
                assert!(tree.retire_occupant(self.row).is_some());
                self.retired = true;
            }
            Ok(plan.closing_layers().collect())
        }
        fn try_publish_resident_mounts(
            &mut self,
            _: &mut UiTree,
            _: &mut DataStore,
            _: &MountedBundle,
        ) -> Result<(), BlueprintError> {
            panic!("row owner validation must precede mount projection");
        }
    }

    let module = fret_data::parse_blueprint(
        r#"@fret(1)
extern readonly peer_value: Int
export component Peer() { text &label(f"{peer_value}") }
export component Main() { col &rows }
export component Row() {
    state field: Int = 0
    text &label(f"{field}")
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let peer_value = store.path("peer_value");
    assert!(store.set(peer_value, 10.into()));
    let mut peer = module
        .mount(&mut tree, &mut store, "Peer", MountOptions::default())
        .unwrap();
    let mut owner = module
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
    let container = owner.named_node("rows").unwrap();
    let mut pool = VirtualRowPool::new(module, "Row", 1, ["field"]);
    pool.reconcile(&mut tree, &mut store, container, [(1, &[1.into()][..])])
        .unwrap();
    let row = pool.row_mount(&1).unwrap().root();
    let label = pool.row_mount(&1).unwrap().named_node("label").unwrap();
    let field = pool.row_field_paths(&1).unwrap()[0];
    let mut resident = Resident {
        owner: owner.root_instance(),
        container,
        pool,
        row,
        field,
        retired: false,
    };
    let peer_label = peer.named_node("label").unwrap();
    tree.set_click_action(peer_label, Some(fret_core::ActionId(7)));
    assert!(tree.trigger(peer_label, &EventKind::Click, ChangeSource::Mouse));
    assert_eq!(tree.pending_actions().len(), 1);
    let ingress = store.enable_ingress();
    ingress.submit(peer_value, 20.into());

    let error = store
        .publish_mounts_with(
            &mut tree,
            [&mut peer, &mut owner],
            None,
            true,
            &mut resident,
        )
        .unwrap_err();
    assert!(resident.retired);
    assert!(error.to_string().contains("removed or detached"), "{error}");
    assert!(store.publication_stage().is_none());
    assert_eq!(store.get(field), Some(&1.into()));
    assert_eq!(store.get(peer_value), Some(&10.into()));
    assert_eq!(tree.text_content(label).unwrap().as_str(), "1");
    assert_eq!(tree.text_content(peer_label).unwrap().as_str(), "10");
    assert!(resident.pool.row_mount(&2).is_none());
    assert!(!ingress.is_empty());
    assert_eq!(tree.pending_actions().len(), 1);
}
