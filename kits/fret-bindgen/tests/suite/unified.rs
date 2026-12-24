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
export component Panel(inout selection: Int = 0) {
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
            let panel::WriteIntent::PanelSelection { mount, edit } = intent;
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
        .into_actions()
        .next()
        .unwrap();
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
