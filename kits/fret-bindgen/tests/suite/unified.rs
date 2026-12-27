use fret_bindgen::{Options, generate};
use fret_data::parse_blueprint;

const SOURCE: &str = include_str!("../fixtures/unified.fret");
#[test]
fn unified_bindings() {
    let output = generate(&parse_blueprint(SOURCE).unwrap(), &Options::default()).unwrap();
    super::support::assert_fixture("unified.rs", &output);
    assert_eq!(output.code.matches("pub enum ItemWrite").count(), 1);
    assert!(!output.code.contains("ReadOnlyWrite"));
}

#[test]
fn write_router_erases_both_backend_and_handler_before_matching() {
    let output = generate(&parse_blueprint(SOURCE).unwrap(), &Options::default()).unwrap();
    let (_, wrapper) = output
        .code
        .split_once("pub fn settle_write<B: ::fret_data::SettleBackend>")
        .unwrap();
    let (_, body) = wrapper
        .split_once("-> ::fret_data::SettleDispatch {")
        .unwrap();
    let (body, _) = body.split_once("\n    }").unwrap();
    assert!(
        body.trim_start()
            .starts_with("let backend: &mut dyn ::fret_data::SettleBackend = backend;")
    );
    assert!(body.contains("self.dispatch_write(backend,"));
    assert!(!body.contains("match ") && !body.contains("WriteIntent::"));
    let (_, router) = wrapper.split_once("#[inline(never)]\n    fn dispatch_write(&self, backend: &mut dyn ::fret_data::SettleBackend,").unwrap();
    assert!(router.contains("handler: &mut WriteHandler<'_>"));
    assert!(
        router.contains("WriteIntent::Table")
            && router.contains("acknowledge_port(action,Err(error))")
    );
}

#[test]
fn recursive_lists_box_only_the_back_edge() {
    let source = "@fret(1)\nexport struct Node { count: Int, children: List<Node> }\nextern root: Node\nexport component App() { row }\n";
    let output = generate(&parse_blueprint(source).unwrap(), &Options::default()).unwrap();
    assert_eq!(output.code.matches("pub enum NodeWrite").count(), 1);
    assert!(
        output
            .code
            .contains("Children { index: usize, edit: ::std::boxed::Box<NodeWrite<'s>> }")
    );
}

const PANEL: &str = r#"@fret(1)
export tokens Palette { ink: Color = #fff }
export component Dialog(inout active: Bool = state(false)) { row }
export component Panel(inout selection: Int = state(0)) {
    event changed(Int)
    out result: Int = selection
    frame &panel(bg: $Palette.ink)
}
"#;
#[test]
fn panel_bindings() {
    let output = generate(&parse_blueprint(PANEL).unwrap(), &Options::default()).unwrap();
    super::support::assert_fixture("panel.rs", &output);
}

mod ui {
    include!("../fixtures/unified.rs");
}
mod panel {
    include!("../fixtures/panel.rs");
}
use fret_core::{EditMode, EditPhase, SurfaceOrigin, TransactionId, UiTree};
use fret_data::{
    DataStore, HostBindableMount, MountSettleContext, PathId, PathStep, SettleBackend,
    SettleDispatch, TargetSlot, UiAction, UiValue, WriteLens, WriteReceipt, WriteRejection,
    runtime::BundleMountOptions,
};
fn write(tree: &UiTree, source: fret_core::NodeId, path: PathId, value: UiValue) -> UiAction {
    UiAction::SetPath {
        source,
        path,
        mode: EditMode::Absolute(value),
        phase: EditPhase::Commit,
        seat: Default::default(),
        source_kind: Default::default(),
        reason: Default::default(),
        tx: TransactionId(42),
        surface: SurfaceOrigin {
            tree: tree.id(),
            root: source,
        },
        channel: None,
    }
}
#[test]
fn panel_instances_claim_distinct_paths_and_resolve_live_tokens() {
    let bundle = super::support::bundle(&parse_blueprint(PANEL).unwrap().compile(&[]).unwrap());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let a = bundle
        .mount(
            "Panel",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    let b = bundle
        .mount(
            "Panel",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    let first = panel::Bindings::bind_mount(&a, &tree, &mut store).unwrap();
    let second = panel::Bindings::bind_mount(&b, &tree, &mut store).unwrap();
    let dialog = bundle
        .mount(
            "Dialog",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    let third = panel::Bindings::bind_mount(&dialog, &tree, &mut store).unwrap();
    assert!(first.dialog_ports().is_none());
    assert!(third.panel_ports().is_none());
    assert_eq!(
        third.dialog_ports().unwrap().active.mount,
        dialog.mount_id()
    );
    let port = first.panel_ports().unwrap().selection;
    assert_ne!(port.mount, second.panel_ports().unwrap().selection.mount);
    let x = a.entry_port_path(&tree, &store, port.id).unwrap();
    let y = b.entry_port_path(&tree, &store, port.id).unwrap();
    assert_ne!(x, y);
    let node = a.named_node("panel").unwrap();
    assert_eq!(
        a.resolve_token(&tree, node, panel::PALETTE_INK),
        Some(fret_render::Color::WHITE)
    );
    let event = write(&tree, node, x, UiValue::I64(27));
    let mut receipts = vec![];
    let mut ctx = MountSettleContext::new(&a, &mut tree, &mut store, |_, _, _, outcome| {
        receipts.push(outcome)
    });
    assert_eq!(
        second.settle_write(&mut ctx, &event, |_, _| panic!()),
        SettleDispatch::UnmatchedMount
    );
    assert_eq!(
        first.settle_write(&mut ctx, &event, |_, intent| {
            let panel::WriteIntent::PanelSelection { mount, edit } = intent else {
                panic!()
            };
            assert_eq!(mount, port.mount);
            Ok(edit.commit_only(Ok))
        }),
        SettleDispatch::Handled
    );
    assert_eq!(receipts.len(), 1);
    assert_eq!(store.get(x), Some(&UiValue::I64(27)));
    assert_eq!(store.get(y), Some(&UiValue::I64(0)));
}

#[derive(Default)]
struct Backend {
    writes: Vec<(TargetSlot, Vec<PathStep>, UiValue)>,
    receipts: Vec<WriteReceipt>,
}
impl SettleBackend for Backend {
    fn expected_host_schema_hash(&self) -> Option<[u8; 16]> {
        Some(ui::HOST_SCHEMA_HASH)
    }
    fn write_subpath(
        &mut self,
        slot: TargetSlot,
        path: &[PathStep],
        value: UiValue,
    ) -> Result<u64, WriteRejection> {
        self.writes.push((slot, path.to_vec(), value));
        Ok(8)
    }
    fn read_subpath(&self, _: TargetSlot, _: &[PathStep]) -> Option<UiValue> {
        None
    }
    fn acknowledge_port(&mut self, _: &UiAction, outcome: WriteReceipt) {
        self.receipts.push(outcome);
    }
}
#[test]
fn nested_write_normalizes_the_leaf_and_acknowledges_once() {
    let bundle = super::support::bundle(&parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap());
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let host = super::support::bundle(&parse_blueprint(PANEL).unwrap().compile(&[]).unwrap());
    let mount = host
        .mount(
            "Panel",
            &mut tree,
            &mut store,
            BundleMountOptions::default(),
        )
        .unwrap();
    let node = mount.root();
    let bindings = ui::Bindings::bind(&bundle, &mut store).unwrap();
    let mut backend = Backend::default();
    let item = ui::Item {
        count: 3,
        label: "book".into(),
    };
    let mut cart = ui::Cart {
        selected: item.clone(),
        items: vec![item],
    };
    let mut model = ui::ViewModel::bind(&bundle, &mut store).unwrap();
    model.table.set_cart(cart.clone());
    model.set_total(5);
    assert!(bindings.paths.password.set(
        &mut store,
        fret_data::Secret::new("private text".to_owned())
    ));
    assert!(store.public_value(bindings.paths.password.id()).is_none());
    assert!(
        bindings
            .paths
            .pin
            .set(&mut store, fret_data::Secret::new(-123456))
    );
    assert!(
        bindings
            .paths
            .nonce
            .set(&mut store, fret_data::Secret::new(u64::MAX))
    );
    assert_eq!(
        *bindings.paths.nonce.get(&store).unwrap().expose_secret(),
        u64::MAX
    );
    let credentials = ui::Credentials {
        label: "account".into(),
        pin: bindings.paths.pin.get(&store).unwrap(),
    };
    assert!(!format!("{credentials:?}").contains("123456"));
    assert!(bindings.paths.credentials.set(&mut store, credentials));
    assert!(
        store
            .public_value(bindings.paths.credentials.id())
            .is_none()
    );
    assert_eq!(
        format!("{:?}", bindings.paths.password.get(&store).unwrap()),
        "Secret(••••••)"
    );
    assert_eq!(model.sync_to_store(&mut store), Ok(2));
    let pick = ui::Action::Table(ui::table::Action::Pick(2));
    assert_eq!(
        ui::Action::from_envelope(&pick.clone().into_envelope().unwrap()).unwrap(),
        pick
    );
    let event = write(&tree, node, bindings.paths.table_cart.id(), UiValue::I64(9));
    for index in [0, 1] {
        let steps = [
            PathStep::Field("items"),
            PathStep::Index(index),
            PathStep::Field("count"),
        ];
        assert_eq!(
            bindings.settle_subpath(&mut backend, &event, &steps, |ctx, intent| {
                let ui::WriteIntent::Table(ui::table::Write::Cart(edit)) = intent else {
                    panic!()
                };
                edit.settle_commit_only(&mut cart, ctx, |cart| {
                    cart.items[0].count += 1;
                    Ok(())
                })
            }),
            SettleDispatch::Handled
        );
    }
    assert_eq!(cart.items[0].count, 10);
    assert_eq!(backend.writes.len(), 1);
    assert_eq!(backend.receipts.len(), 2);
    assert_eq!(backend.receipts[0], Ok((UiValue::I64(10), 8)));
    assert!(backend.receipts[1].is_err());
    let mut event = write(
        &tree,
        node,
        bindings.paths.table_rows.id(),
        UiValue::I64(42),
    );
    let steps = [PathStep::Index(2), PathStep::Field("count")];
    let mut item = cart.selected.clone();
    for phase in [
        EditPhase::Begin,
        EditPhase::Live,
        EditPhase::Cancel,
        EditPhase::Commit,
    ] {
        let UiAction::SetPath { phase: current, .. } = &mut event else {
            unreachable!()
        };
        *current = phase;
        assert_eq!(
            bindings.settle_subpath(&mut backend, &event, &steps, |ctx, intent| {
                let ui::WriteIntent::Table(ui::table::Write::Rows { index, edit }) = intent else {
                    panic!()
                };
                assert_eq!(index, 2);
                edit.settle_commit_only(&mut item, ctx, |_| {
                    assert_eq!(phase, EditPhase::Commit);
                    Ok(())
                })
            }),
            SettleDispatch::Handled
        );
        if phase != EditPhase::Commit {
            assert_eq!(item.count, 3);
        }
    }
    assert_eq!(item.count, 42);
    assert_eq!(backend.writes.len(), 2);
    assert_eq!(backend.writes[1].1, [PathStep::Index(2)]);
    assert_eq!(backend.receipts.len(), 3);
    assert_eq!(backend.receipts[2], Ok((UiValue::I64(42), 8)));
    let event = write(
        &tree,
        node,
        bindings.paths.password.id(),
        UiValue::from("hidden password"),
    );
    assert_eq!(
        bindings.settle_write(&mut backend, &event, |_, intent| {
            let ui::WriteIntent::Password(edit) = intent else {
                panic!()
            };
            let value = edit.copied();
            assert_eq!(
                format!("{value:?} {value}"),
                "Secret(••••••) Secret(••••••)"
            );
            Ok(edit.defer_until_commit())
        }),
        SettleDispatch::Handled
    );
}

const FORM: &str = r#"@fret(1)
extern secret draft: String
action save()
export component Main() { col &form {
    text_input &editor(value <=> draft, w: 120px, h: 26px)
    button &submit { on click => emit save() }
} }
"#;
#[test]
fn form_bindings() {
    let output = generate(&parse_blueprint(FORM).unwrap(), &Options::default()).unwrap();
    super::support::assert_fixture("form.rs", &output);
}

mod form {
    include!("../fixtures/form.rs");
}
#[test]
fn a_trusted_submit_can_be_consumed_only_once() {
    use fret_core::{ChangeSource, EventKind};
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let bindings = form::Bindings::intern(&mut store);
    let draft = bindings.paths.draft;
    assert!(draft.set(&mut store, fret_data::Secret::new("test value".to_owned())));
    let mut mount = fret_data::patch::mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(FORM).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let submit = mount.named_node("submit").unwrap();
    let mut grant = mount
        .grant_submit(
            &tree,
            &mut store,
            submit,
            EventKind::Click,
            draft.id(),
            "recipient",
        )
        .unwrap();
    assert!(tree.trigger(submit, &EventKind::Click, ChangeSource::Programmatic));
    let event = store
        .publish_frame(&mut tree, [&mut mount])
        .unwrap()
        .actions
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(
        bindings.settle_published_write(&mut Backend::default(), &event, |_, _| panic!()),
        SettleDispatch::NotWrite
    );
    let event = event.action;
    let mut receipt = bindings
        .submit_receipt(&mut grant, &mount, &tree, &mut store, &event)
        .unwrap();
    let UiAction::Trigger { tx, .. } = event else {
        panic!()
    };
    assert_eq!(
        grant
            .consume(&mut receipt, &mount, &tree, &store, "recipient", tx)
            .unwrap()
            .as_str(),
        Some("test value")
    );
    assert_eq!(
        grant.consume(&mut receipt, &mount, &tree, &store, "recipient", tx),
        Err(fret_data::patch::SubmitReceiptError::Used)
    );
}

#[test]
fn generated_names_are_checked_before_emitting_rust() {
    for (declarations, identifier) in [
        (
            "export struct Row { count: Int }\nexport struct RowWrite { name: String }\nextern row_value: Row\nextern other: RowWrite",
            "RowWrite",
        ),
        ("bus Store { extern count: Int }", "store"),
        ("action save()\nbus Save { action run() }", "Save"),
    ] {
        let source = format!("@fret(1)\n{declarations}\nexport component App() {{ row }}\n");
        let error = generate(&parse_blueprint(&source).unwrap(), &Options::default()).unwrap_err();
        assert!(
            matches!(&error, fret_bindgen::Error::NameCollision { identifier: found, .. } if found == identifier),
            "{error:?}"
        );
    }
}

#[test]
fn multiple_buses_share_one_erased_publisher() {
    let source = "@fret(1)\nextern label: String\nbus First { extern count: Int }\nbus Second { extern on_flag: Bool }\nexport component App() { row }";
    let code = generate(&parse_blueprint(source).unwrap(), &Options::default())
        .unwrap()
        .code;
    assert_eq!(code.matches("#[inline(never)]\nfn publish(").count(), 1);
    assert_eq!(code.matches("let changed = publish(").count(), 3);
    assert!(!code.contains("fn publish<"));
}

#[test]
fn owned_write_bindings() {
    let source = include_str!("../fixtures/owned.fret");
    let options = Options::default().with(|options| {
        options
            .path_types
            .insert("domain".into(), "crate::Domain".into());
    });
    let output = generate(&parse_blueprint(source).unwrap(), &options).unwrap();
    super::support::assert_fixture("owned.rs", &output);
}

const SWITCH: &str = r#"@fret(1)
export struct Network { proxy: Bool }
bus Settings { extern network: Network }
export component Main() {
    switch(value <=> Settings::network.proxy) {
        row &toggle(a11y_label: "Proxy") @wire(headless::Switch::Trigger) as export part trigger: Skin<Paint> { text("Proxy") }
    }
}
"#;

#[test]
fn switch_bindings() {
    let output = generate(&parse_blueprint(SWITCH).unwrap(), &Options::default()).unwrap();
    super::support::assert_fixture("switch.rs", &output);
}

mod switch {
    include!("../fixtures/switch.rs");
}

#[test]
fn published_switch_field_acknowledges_the_scalar_controller_proposal() {
    use fret_base::{BaseRuntime, WriteOutcome};
    use fret_core::{InputEvent, KeyCode, KeyStroke};
    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let mut network = switch::Network { proxy: false };
    let paths = switch::Paths::intern(&mut store);
    assert!(paths.settings_network.set(&mut store, network.clone()));
    let mut mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(SWITCH).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let bindings = switch::Bindings::bind_mount(&mount, &tree, &mut store).unwrap();
    let toggle = mount.named_node("toggle").unwrap();
    assert!(tree.set_focus_in(mount.root(), toggle));
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    for event in [
        InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        },
        InputEvent::KeyUp { stroke },
    ] {
        controls.dispatch(
            &mut tree,
            &mut store,
            mount.root(),
            event,
            Default::default(),
        );
    }
    let batch = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let mut accepted = 0;
    for published in &batch.actions {
        assert_eq!(
            bindings.settle_published_write(&mut Backend::default(), published, |_, _| panic!()),
            SettleDispatch::UnmatchedMount
        );
        if published.edit_phase() == Some(EditPhase::Commit) {
            assert!(
                matches!(&published.action,UiAction::SetPath {path,mode:EditMode::Absolute(UiValue::List(_)),..} if *path == paths.settings_network.id())
            );
        }
        let mut backend = MountSettleContext::new(
            &mount,
            &mut tree,
            &mut store,
            |tree, store, key, outcome| {
                let (canonical, revision) = outcome.unwrap();
                assert_eq!(canonical, UiValue::Bool(true));
                let edit = controls.edit_key_for_action(key).unwrap();
                assert!(controls.acknowledge_write(
                    tree,
                    store,
                    edit,
                    WriteOutcome::Accepted {
                        canonical,
                        revision
                    }
                ));
                accepted += 1;
            },
        );
        assert_eq!(
            bindings.settle_published_write(
                &mut backend,
                published,
                |ctx, switch::WriteIntent::Settings(switch::settings::Write::Network(edit))| {
                    edit.settle_commit_only(&mut network, ctx, |_| Ok(()))
                }
            ),
            SettleDispatch::Handled
        );
    }
    assert_eq!(accepted, 1);
    assert!(network.proxy);
    assert_eq!(paths.settings_network.get(&store), Some(network));
}

#[test]
fn independent_and_composed_record_lenses_stage_only_the_selected_subtree() {
    use fret_data::ValueStep::{Field, Index};
    let mut tree = UiTree::new();
    let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
    let bindings = ui::Bindings::intern(&mut DataStore::new());
    let mut backend = Backend::default();
    let item = ui::Item {
        count: 0,
        label: "unchanged".into(),
    };
    let mut cart = ui::Cart {
        selected: item.clone(),
        items: vec![item],
    };
    let action = write(
        &tree,
        root,
        bindings.paths.table_cart.id(),
        UiValue::I64(11),
    );
    assert_eq!(
        bindings.settle_subpath(
            &mut backend,
            &action,
            &[Field("selected"), Field("count")],
            |ctx, intent| {
                let ui::WriteIntent::Table(ui::table::Write::Cart(ui::CartWrite::Selected(
                    item_edit,
                ))) = intent
                else {
                    panic!()
                };
                item_edit.settle_commit_only(&mut cart.selected, ctx, |item| {
                    item.count += 1;
                    Ok(())
                })
            }
        ),
        SettleDispatch::Handled
    );
    assert_eq!(cart.selected.count, 12);
    assert_eq!(backend.writes[0].1, [Index(0)]);
    assert_eq!(
        backend.writes[0].2,
        cart.selected.clone().into_ui_value().unwrap()
    );
    let action = write(&tree, root, bindings.paths.order.id(), UiValue::I64(21));
    let steps = [Field("cart"), Field("items"), Index(0), Field("count")];
    for stage_cart in [false, true] {
        assert_eq!(
            bindings.settle_subpath(&mut backend, &action, &steps, |ctx, intent| {
                let ui::WriteIntent::Order(ui::OrderWrite::Cart(edit)) = intent else {
                    panic!()
                };
                if stage_cart {
                    edit.settle_commit_only(&mut cart, ctx, |cart| {
                        cart.items[0].count += 1;
                        Ok(())
                    })
                } else {
                    let ui::CartWrite::Items { index, edit } = edit else {
                        panic!()
                    };
                    edit.settle_commit_only(&mut cart.items[index], ctx, |_| Ok(()))
                }
            }),
            SettleDispatch::Handled
        );
    }
    assert_eq!(cart.items[0].count, 22);
    assert_eq!(backend.writes[1].1, [Index(0), Index(1), Index(0)]);
    assert_eq!(backend.writes[2].1, [Index(0)]);
    assert_eq!(backend.writes[2].2, cart.into_ui_value().unwrap());
    assert_eq!(
        backend.receipts,
        [12, 21, 22].map(|count| Ok((UiValue::I64(count), 8)))
    );
}
