use fret_core::UiTree;
use fret_data::{DataStore, HostBindableMount, RawTokenHandle, TokenHandle, TokenValue, UiValue};
use fret_data::{
    parse_blueprint,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_render::Color;

#[test]
fn claiming_a_record_routes_existing_fields_to_the_host_across_reload() {
    use fret_core::{
        ChangeReason, ChangeSource, CoreEditProposal, EditPhase, SeatId, TransactionId,
    };
    use fret_data::{
        EditMode, MountSettleContext, PathStep, SettleBackend, SettleToken, StackPath, TargetSlot,
        UiAction, ValueTaint, WriteContext, WriteLens, WriteRejection, WriterAuthority,
    };
    struct Toggle<'s>(bool, SettleToken<'s>);

    impl<'s> WriteLens<'s> for Toggle<'s> {
        type Target = bool;

        fn into_token(self) -> SettleToken<'s> {
            self.1
        }

        fn apply_and_extract(
            self,
            staged: &mut bool,
        ) -> Result<(SettleToken<'s>, fret_data::ExtractLeaf<bool>), WriteRejection> {
            *staged = self.0;
            Ok((self.1, |value, steps| {
                steps.is_empty().then_some((*value).into())
            }))
        }
    }

    const SOURCE: &str = r#"@fret(1)
struct Settings { checked: Bool, count: Int }
export component Main(inout prefs: Settings = state({ checked: false, count: 7 })) {
    col {
        row &toggle(value <=>? prefs.checked)
        text("stable")
    }
}"#;
    let bundle = FretBundle::compile_single_module(SOURCE).unwrap();
    let next = FretBundle::compile_single_module(&SOURCE.replace("stable", "updated")).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let other = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let port = mount.entry_ports()[0].port_id;
    let node = mount.named_node("toggle").unwrap();
    let leaf = mount.node_write_binding(node, "value").unwrap().path;
    assert_eq!(
        store.writer_authority(leaf),
        WriterAuthority::MountedLocalPath(leaf)
    );
    let root = mount.claim_entry_port(&tree, &mut store, port).unwrap();
    assert_eq!(
        store.writer_authority(leaf),
        WriterAuthority::HostPath(leaf)
    );
    let mut domain = false;
    for accept in [true, false] {
        let node = mount.named_node("toggle").unwrap();
        let leaf = mount.node_write_binding(node, "value").unwrap().path;
        assert_eq!(
            store.writer_authority(leaf),
            WriterAuthority::HostPath(leaf)
        );
        assert_eq!(store.get(leaf), Some(&UiValue::Bool(!accept)));
        let occupant = tree.occupant_id(node).unwrap();
        let tx = TransactionId::allocate();
        let mut proposal = CoreEditProposal::absolute(
            tx,
            EditPhase::Commit,
            accept.into(),
            ChangeReason::Drag,
            SeatId::PRIMARY,
            tree.surface_origin(mount.root()),
        )
        .with_occupant(occupant);
        proposal.writer = Some(store.writer_authority(leaf));
        assert!(tree.queue_path_proposal(
            occupant,
            leaf,
            None,
            ChangeSource::Mouse,
            proposal,
            false
        ));
        let batch = store.publish_frame(&mut tree, []).unwrap();
        assert!(batch.settlements.is_empty());
        let [published] = batch.actions.as_slice() else {
            panic!("{:?}", batch.actions)
        };
        assert!(
            matches!(&published.action, UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::List(values)), .. }
                if *path == root && values.as_ref() == [UiValue::Bool(accept), UiValue::I64(7)])
        );
        assert_eq!(store.get(leaf), Some(&UiValue::Bool(!accept)));
        assert!(published.resolve_write(&UiTree::new(), &store).is_none());
        let mut missing = published.clone();
        missing.edit = None;
        assert!(missing.resolve_write(&tree, &store).is_none());
        let mut unrelated = published.clone();
        unrelated.writer = Some(WriterAuthority::HostPath(store.path("unrelated")));
        assert!(unrelated.resolve_write(&tree, &store).is_none());
        let mut direct = published.clone();
        direct.writer = Some(WriterAuthority::HostPath(root));
        assert_eq!(
            direct.resolve_write(&tree, &store).as_ref(),
            Some(&direct.action)
        );
        let wrong =
            MountSettleContext::new(&other, &mut tree, &mut store, |_, _, _, _| unreachable!());
        assert!(wrong.resolve_published_write(published).is_none());
        let mut receipts = Vec::new();
        let mut backend =
            MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, key, outcome| {
                receipts.push((key.clone(), outcome))
            });
        assert_eq!(backend.mounted_entry_name(), Some("Main"));
        let action = backend.resolve_published_write(published).unwrap();
        assert!(
            matches!(action, UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::Bool(value)), tx: id, .. }
                if path == leaf && value == accept && id == tx)
        );
        let ctx = WriteContext::new(EditPhase::Commit, SeatId::PRIMARY, tx, ValueTaint::Public)
            .with_edit_key(&action);
        let token = SettleToken::new(
            &mut backend,
            TargetSlot::EntryPort {
                mount: mount.mount_id(),
                port_id: port,
            },
            StackPath::default().descend(PathStep::Index(0)).unwrap(),
            ctx,
        );
        let result =
            Toggle(accept, token.at_subtree()).settle_commit_only(&mut domain, ctx, |staged| {
                assert_eq!(*staged, accept);
                if accept {
                    return Ok(());
                }
                Err(WriteRejection {
                    code: "denied".into(),
                    message: "Rejected".into(),
                })
            });
        assert_eq!(result.is_ok(), accept);
        assert!(domain);
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].0, action);
        if accept {
            assert_eq!(
                receipts[0].1,
                Ok((true.into(), store.revision(root).unwrap()))
            );
        } else {
            assert_eq!(receipts[0].1.as_ref().unwrap_err().code, "denied");
        }
        assert_eq!(store.get(leaf), Some(&UiValue::Bool(true)));
        if accept {
            mount
                .reload(&next, "Main", &mut tree, &mut store, options)
                .unwrap();
            assert_eq!(mount.entry_port_path(&tree, &store, port), Some(root));
        }
    }
}

#[test]
fn typed_tokens_match_the_lexical_cascade_without_allocating() {
    const SOURCE: &str = r##"@fret(1)
tokens Palette { ink: Color = #000 }
theme light for Palette { ink = #fff }
theme dark for Palette { ink = #333 }
export component App() {
    col &outer @theme(apply: light) {
        col &inner @theme(apply: dark) {
            frame &leaf(bg: $Palette.ink)
        }
    }
}
"##;
    let check = |tree: &UiTree, mount: &dyn HostBindableMount| {
        assert_eq!(mount.mounted_entry_name(), Some("App"));
        let outer = mount.named_node("outer").unwrap();
        let leaf = mount.named_node("leaf").unwrap();
        let ink = TokenHandle::<Color>::new(2, 0, "Palette.ink");
        let expected = tree.style(leaf).unwrap().background;
        let bytes = allocation_counter::measure(|| {
            let query =
                |node| Color::decode_token(mount.resolve_raw_token(tree, node, ink.raw()).unwrap());
            assert_eq!(query(outer), Some(Color::WHITE));
            assert_eq!(query(leaf), Some(expected));
            assert!(
                mount
                    .resolve_raw_token(tree, leaf, RawTokenHandle::new(2, 0, "Palette.missing"))
                    .is_none()
            );
        });
        assert_ne!(expected, Color::WHITE);
        assert_eq!(bytes.bytes_total, 0);
    };
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let bundle = FretBundle::compile_single_module(SOURCE).unwrap();
    let mount = bundle
        .mount("App", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    check(&tree, &mount);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = fret_data::patch::mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(SOURCE).unwrap(),
        "App",
        None,
    )
    .unwrap();
    check(&tree, &mount);
    let leaf = mount.named_node("leaf").unwrap();
    assert!(
        mount
            .resolve_token(&tree, leaf, TokenHandle::<bool>::new(2, 0, "Palette.ink"))
            .is_none()
    );
}
