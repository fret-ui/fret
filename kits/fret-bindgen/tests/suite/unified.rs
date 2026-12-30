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

const VECTORS: &str = r#"@fret(1)
export struct Point { x: Number, y: Number }
export struct Position { x: Number, y: Number, z: Number }
export struct Rotation { x: Number, y: Number, z: Number, w: Number }
export struct Transform { position: Position, weight: Number }
extern point: Point
extern rotation: Rotation
extern transform: Transform
export component Main() { row &root }
"#;

#[test]
fn vector_bindings() {
    let output = generate(&parse_blueprint(VECTORS).unwrap(), &Options::default()).unwrap();
    super::support::assert_fixture("vectors.rs", &output);
}

mod vectors {
    include!("../fixtures/vectors.rs");
}

#[test]
fn mounted_lenses_follow_late_registration_and_in_place_reload() {
    use fret_data::patch::{mount_blueprint, patch_blueprint};
    use vectors::{TransformWrite, WriteIntent};
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let paths = vectors::Paths::intern(&mut store);
    let root = paths.transform.id();
    assert!(store.set(
        root,
        UiValue::from(vec![UiValue::Vec3([1., 2., 3.]), UiValue::F64(10.)])
    ));
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(VECTORS).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let bindings = vectors::Bindings::bind_mount(&mount, &tree, &mut store).unwrap();
    let mut previous = None;
    for (field, mode, expected) in [
        ("weight", EditMode::RelativeDelta(2.), 12.),
        ("position.z", EditMode::ScaleRatio(3.), 9.),
    ] {
        let source = VECTORS.replace(
            "row &root",
            &format!("row &root(value <=> transform.{field})"),
        );
        patch_blueprint(
            &mut tree,
            &mut store,
            &mut mount,
            parse_blueprint(&source).unwrap(),
        )
        .unwrap();
        let node = mount.named_node("root").unwrap();
        let lens = mount.node_write_binding(node, "value").unwrap().path;
        if let Some(old) = previous {
            assert_ne!(old, lens);
            assert!(store.resolve_write_lens(old).is_none());
        }
        previous = Some(lens);
        let mut event = write(&tree, node, lens, UiValue::Null);
        let UiAction::SetPath { mode: op, .. } = &mut event else {
            unreachable!()
        };
        *op = mode;
        let mut receipts = Vec::new();
        let mut backend =
            MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, result| {
                receipts.push(result)
            });
        assert_eq!(
            bindings.settle_write(&mut backend, &event, |ctx, intent| {
                let WriteIntent::Transform(edit) = intent else {
                    panic!()
                };
                let leaf = match edit {
                    TransformWrite::Weight(edit) => {
                        assert_eq!(ctx.apply_to(20.0_f64), Some(22.));
                        edit
                    }
                    TransformWrite::Position(vectors::PositionWrite::Z(edit)) => {
                        assert_eq!(ctx.channel(), Some(fret_data::VectorChannel::Z));
                        assert_eq!(ctx.apply_to(20.0_f64), Some(60.));
                        edit
                    }
                    _ => panic!(),
                };
                assert_eq!(leaf.copied(), expected);
                Ok(leaf.commit_only(Ok))
            }),
            SettleDispatch::Handled
        );
        assert_eq!(
            receipts,
            [Ok((UiValue::F64(expected), store.revision(root).unwrap()))]
        );
    }
    assert_eq!(
        store.get(root).unwrap().as_list().unwrap(),
        &[UiValue::Vec3([1., 2., 9.]), UiValue::F64(12.)]
    );
}

#[test]
fn channel_proposals_preserve_siblings_and_acknowledge_the_canonical_scalar_once() {
    use fret_data::{VectorChannel::*, patch::mount_blueprint};
    use vectors::{PointWrite, RotationWrite, WriteIntent};
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let paths = vectors::Paths::intern(&mut store);
    let (point, rotation) = (paths.point.id(), paths.rotation.id());
    assert!(store.set(point, UiValue::Vec2([1., 4.])));
    assert!(store.set(rotation, UiValue::Vec4([1., 2., 3., 4.])));
    let mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(VECTORS).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let bindings = vectors::Bindings::bind_mount(&mount, &tree, &mut store).unwrap();
    for (path, axis, mode, expected) in [
        (point, X, EditMode::Absolute(UiValue::F64(6.)), Some(6.)),
        (point, Y, EditMode::RelativeDelta(3.), Some(7.)),
        (rotation, W, EditMode::ScaleRatio(2.), Some(9.)),
        (point, X, EditMode::ScaleRatio(2.), None),
        (point, W, EditMode::RelativeDelta(1.), None),
        (point, Y, EditMode::RelativeDelta(f64::INFINITY), None),
    ] {
        let mut event = write(&tree, mount.root(), path, UiValue::Null);
        let UiAction::SetPath {
            channel, mode: op, ..
        } = &mut event
        else {
            unreachable!()
        };
        *channel = Some(axis);
        *op = mode;
        let mut receipts = Vec::new();
        let mut staged = paths.rotation.get(&store).unwrap();
        let mut backend =
            MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, result| {
                receipts.push(result)
            });
        assert_eq!(
            bindings.settle_write(&mut backend, &event, |ctx, intent| {
                assert_eq!(ctx.channel(), Some(axis));
                match intent {
                    WriteIntent::Point(PointWrite::X(edit) | PointWrite::Y(edit)) => {
                        if expected.is_none() {
                            assert_eq!(edit.copied(), 12.);
                            return Err(WriteRejection {
                                code: "veto".into(),
                                message: "locked".into(),
                            });
                        }
                        Ok(edit.commit_only(Ok))
                    }
                    WriteIntent::Rotation(edit @ RotationWrite::W(_)) => {
                        edit.settle_commit_only(&mut staged, ctx, |rotation| {
                            rotation.w += 1.;
                            Ok(())
                        })
                    }
                    _ => panic!(),
                }
            }),
            SettleDispatch::Handled
        );
        assert_eq!(receipts.len(), 1);
        assert_eq!(
            receipts.pop().unwrap().ok(),
            expected.map(|n| (UiValue::F64(n), store.revision(path).unwrap()))
        );
    }
    assert_eq!(store.get(point), Some(&UiValue::Vec2([6., 7.])));
    assert_eq!(store.get(rotation), Some(&UiValue::Vec4([1., 2., 3., 9.])));
}

#[test]
fn view_model_keeps_one_state_and_skips_clean_collections() {
    let output = generate(&parse_blueprint(SOURCE).unwrap(), &Options::default()).unwrap();
    assert!(!output.code.contains("pending: ViewModelState"));
    assert!(!output.code.contains("store.write_lenses()"));
    let bundle = super::support::bundle(&parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap());
    let mut store = DataStore::new();
    let paths = ui::Paths::intern(&mut store);
    let mut model = ui::ViewModel::bind(&bundle, &mut store).unwrap();
    let item = ui::Item {
        count: 1,
        label: "preserve unchanged rows".into(),
    };
    model.table.set_rows(vec![item.clone()]);
    assert_eq!(model.sync_to_store(&mut store), Ok(1));
    let rows = paths.table_rows.id();
    let revision = store.revision(rows);
    model.set_total(42);
    assert!(store.set(paths.total.id(), UiValue::I64(3)));
    model.sync_from_store(&store).unwrap();
    assert_eq!(model.sync_to_store(&mut store), Ok(1));
    assert_eq!(store.get(paths.total.id()), Some(&UiValue::I64(42)));
    assert_eq!(store.revision(rows), revision);
    assert_eq!(paths.table_rows.get(&store), Some(vec![item.clone()]));
    let old_owners = std::sync::Arc::strong_count(&item.label);
    model.set_total(99);
    model.invalidate();
    // Invalidation drops the clean collection but keeps the queued scalar.
    assert_eq!(std::sync::Arc::strong_count(&item.label), old_owners - 1);
    assert_eq!(model.sync_to_store(&mut store), Ok(1));
    assert_eq!(store.get(paths.total.id()), Some(&UiValue::I64(99)));
    model.sync_from_store(&store).unwrap();
    model.table.set_rows(Vec::new());
    // Replacing a queued value releases the previous model allocation immediately.
    assert_eq!(std::sync::Arc::strong_count(&item.label), old_owners - 1);
    model.sync_from_store(&store).unwrap();
    assert_eq!(std::sync::Arc::strong_count(&item.label), old_owners - 1);
    assert_eq!(model.sync_to_store(&mut store), Ok(1));
    assert_eq!(paths.table_rows.get(&store), Some(vec![]));
}

#[test]
fn late_mounted_vector_routes_a_published_relative_write_through_existing_bindings() {
    use fret_core::{CommitPolicy, ValueEdit};
    let source = VECTORS.replace("row &root", "row &root(value <=> point.y)");
    let bundle = super::support::bundle(&parse_blueprint(&source).unwrap().compile(&[]).unwrap());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let bindings = vectors::Bindings::bind(&bundle, &mut store).unwrap();
    let point = bindings.paths.point.id();
    assert!(store.set(point, UiValue::Vec2([1., 5.])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&bindings.paths.extern_paths()),
        )
        .unwrap();
    let node = mount.named_node("root").unwrap();
    assert!(tree.edit_bound_value(
        node,
        "value",
        ValueEdit {
            mode: EditMode::RelativeDelta(4.),
            phase: EditPhase::Commit,
            trigger: CommitPolicy::Change,
            source_kind: Default::default(),
        }
    ));
    let frame = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let [event] = frame.actions.as_slice() else {
        panic!("expected one published write")
    };
    let mut receipts = Vec::new();
    let mut backend = MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, result| {
        receipts.push(result)
    });
    assert_eq!(
        bindings.settle_published_write(&mut backend, event, |ctx, intent| {
            let vectors::WriteIntent::Point(vectors::PointWrite::Y(edit)) = intent else {
                panic!()
            };
            assert_eq!(ctx.apply_to(11.0_f64), Some(15.));
            Ok(edit.commit_only(Ok))
        }),
        SettleDispatch::Handled
    );
    assert_eq!(store.get(point), Some(&UiValue::Vec2([1., 9.])));
    assert_eq!(
        receipts,
        [Ok((UiValue::F64(9.), store.revision(point).unwrap()))]
    );
}

#[test]
fn inserted_rows_publish_typed_writes_without_rebinding() {
    use fret_core::{CommitPolicy, ValueEdit};
    use fret_data::{ListDelta, patch::mount_blueprint};
    let source = SOURCE.replace(
        "    frame &panel(bg: $Palette.ink)",
        r#"
    for item, index in Table::rows key item.label {
        row(key: "editor", value <=> Table::rows[index].count)
    }"#,
    );
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = ui::Paths::intern(&mut store).table_rows;
    assert!(rows.set(&mut store, vec![]));
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(&source).unwrap(),
        "App",
        None,
    )
    .unwrap();
    let bindings = ui::Bindings::bind_mount(&mount, &tree, &mut store).unwrap();
    let delta = ListDelta::Insert {
        index: 0,
        item: ui::Item {
            count: 3,
            label: "book".into(),
        },
    };
    assert_eq!(
        store.apply_list_delta(
            rows.id(),
            delta.try_map(ui::Item::into_ui_value).unwrap(),
            |row| Some(ui::Item::from_ui_value(row)?.label)
        ),
        Ok(true)
    );
    store.flush_mounts(&mut tree, [&mut mount]).unwrap();
    let editor = tree.find_by_key(mount.root(), "editor").unwrap();
    assert!(tree.edit_bound_value(
        editor,
        "value",
        ValueEdit {
            mode: EditMode::RelativeDelta(2.),
            phase: EditPhase::Commit,
            trigger: CommitPolicy::Change,
            source_kind: Default::default(),
        }
    ));
    let frame = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let [event] = frame.actions.as_slice() else {
        panic!("expected one row proposal")
    };
    let mut receipts = Vec::new();
    let mut backend = MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, result| {
        receipts.push(result)
    });
    assert_eq!(
        bindings.settle_published_write(&mut backend, event, |ctx, intent| {
            let ui::WriteIntent::Table(ui::table::Write::Rows {
                index,
                edit: ui::ItemWrite::Count(edit),
            }) = intent
            else {
                panic!()
            };
            assert_eq!(index, 0);
            assert_eq!(ctx.apply_to(10_i64), Some(12));
            Ok(edit.commit_only(Ok))
        }),
        SettleDispatch::Handled
    );
    assert_eq!(rows.get(&store).unwrap()[0].count, 5);
    assert_eq!(
        receipts,
        [Ok((UiValue::I64(5), store.revision(rows.id()).unwrap()))]
    );

    // The editor and row disappear between Begin and final delivery.
    assert!(tree.edit_bound_value(
        editor,
        "value",
        ValueEdit {
            mode: EditMode::RelativeDelta(0.),
            phase: EditPhase::Begin,
            trigger: CommitPolicy::Change,
            source_kind: Default::default(),
        }
    ));
    let begin = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert_eq!(begin.actions.len(), 1);
    assert!(rows.set(&mut store, vec![]));
    let frame = store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let [cancel] = frame.actions.as_slice() else {
        panic!("missing row cancellation: {:?}", frame.actions)
    };
    let mut backend = MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, receipt| {
        panic!("unexpected receipt {receipt:?}")
    });
    let mut delivered = false;
    assert_eq!(
        bindings.settle_published_write(&mut backend, cancel, |ctx, intent| {
            let ui::WriteIntent::Table(ui::table::Write::Rows {
                index: 0,
                edit: ui::ItemWrite::Count(edit),
            }) = intent
            else {
                panic!()
            };
            assert!(ctx.is_cancel());
            delivered = true;
            Ok(edit.cancel_unchanged())
        }),
        SettleDispatch::Handled
    );
    assert!(delivered);
    assert!(rows.get(&store).unwrap().is_empty());
}

#[test]
fn scalar_scrubs_apply_each_preview_to_the_hosts_gesture_baselines() {
    use EditPhase::*;
    use fret_data::patch::mount_blueprint;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let total = ui::Paths::intern(&mut store).total;
    assert!(store.set_typed(total, 10));
    let mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(SOURCE).unwrap(),
        "App",
        None,
    )
    .unwrap();
    let bindings = ui::Bindings::bind_mount(&mount, &tree, &mut store).unwrap();
    for (terminal, baseline) in [(Cancel, [10_i64, 20]), (Commit, [10, 20])] {
        let mut receipts = Vec::new();
        for (phase, ratio, expected) in [
            (Begin, 1., baseline),
            (Live, 1.5, [15, 30]),
            (Live, 2., [20, 40]),
            (
                terminal,
                3.,
                if terminal == Cancel {
                    baseline
                } else {
                    [30, 60]
                },
            ),
        ] {
            let mut action = write(&tree, mount.root(), total.id(), UiValue::Null);
            let UiAction::SetPath {
                phase: current,
                mode,
                ..
            } = &mut action
            else {
                unreachable!()
            };
            *current = phase;
            *mode = EditMode::ScaleRatio(ratio);
            let mut backend =
                MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, result| {
                    receipts.push(result)
                });
            assert_eq!(
                bindings.settle_write(&mut backend, &action, |ctx, intent| {
                    let ui::WriteIntent::Total(edit) = intent else {
                        panic!()
                    };
                    let resolved = baseline.map(|value| ctx.apply_to(value).unwrap());
                    assert_eq!(resolved, expected);
                    Ok(match ctx.phase() {
                        Begin => edit.defer_until_commit(),
                        Live => edit.preview(resolved[0]),
                        Commit => edit.commit(resolved[0]),
                        Cancel => edit.restore(resolved[0]),
                    })
                }),
                SettleDispatch::Handled
            );
            assert_eq!(store.get_typed(total), Some(expected[0]));
            assert_eq!(receipts.len(), usize::from(phase == terminal));
        }
    }
}

const GESTURES: &str = r#"@fret(1)
export struct Axis { x: Number, y: Number, z: Number }
extern mixed: Number?
extern mixed_count: Int?
extern unsigned: Int
extern signed: Int
export component Inspector(inout position: Axis = state({ x: 1.0, y: 2.0, z: 3.0 })) {
    row &axis(value <=>? position.y)
}
"#;

#[test]
fn gesture_bindings() {
    let mut options = Options::default();
    options.path_types.insert("unsigned".into(), "u32".into());
    options.path_types.insert("signed".into(), "i32".into());
    let output = generate(&parse_blueprint(GESTURES).unwrap(), &options).unwrap();
    super::support::assert_fixture("gestures.rs", &output);
}

mod gestures {
    include!("../fixtures/gestures.rs");
}

#[test]
fn list_move_rolls_back_a_heterogeneous_tuple() {
    use fret_data::{ListDelta, ListDeltaError, patch::mount_blueprint};
    let source = "@fret(1)\nextern pair: (Int, String)\nexport component Main() { row }";
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("pair");
    let initial = UiValue::from(vec![UiValue::I64(1), UiValue::from("name")]);
    assert!(store.set(path, initial.clone()));
    let _mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let revision = store.revision(path);
    let delta = ListDelta::Move {
        key: true,
        to_index: 1,
    };
    assert_eq!(
        store.apply_list_delta(path, delta, |row| Some(matches!(row, UiValue::I64(_)))),
        Err(ListDeltaError::Rejected)
    );
    assert_eq!(store.revision(path), revision);
    assert_eq!(store.get(path), Some(&initial));
}

#[test]
fn normalized_vector_subtree_preserves_all_lanes_and_rejects_ambiguous_addresses() {
    use fret_data::{VectorChannel, patch::mount_blueprint};
    let source = VECTORS.replace("row &root", "row &root(value <=> transform.weight)");
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let root = vectors::Paths::intern(&mut store).transform;
    let mut model = vectors::Transform {
        position: vectors::Position {
            x: 1.,
            y: 2.,
            z: 3.,
        },
        weight: 4.,
    };
    assert!(root.set(&mut store, model.clone()));
    let mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(&source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let bindings = vectors::Bindings::bind_mount(&mount, &tree, &mut store).unwrap();
    let source = mount.named_node("root").unwrap();
    let field = mount.node_write_binding(source, "value").unwrap().path;
    let mut action = write(&tree, source, root.id(), UiValue::F64(6.));
    let UiAction::SetPath { channel, .. } = &mut action else {
        unreachable!()
    };
    *channel = Some(VectorChannel::Y);
    for packed in [false, true] {
        if packed {
            assert!(store.set_list_item(root.id(), 0, UiValue::Vec3([1., 2., 3.])));
            model = root.get(&store).unwrap();
        }
        let mut receipts = Vec::new();
        let mut backend =
            MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, outcome| {
                receipts.push(outcome)
            });
        assert_eq!(
            bindings.settle_subpath(
                &mut backend,
                &action,
                &[PathStep::Field("position")],
                |ctx, intent| {
                    let vectors::WriteIntent::Transform(edit) = intent else {
                        panic!()
                    };
                    edit.settle_commit_only(&mut model, ctx, |model| {
                        model.position.x = 12.;
                        model.position.y += 1.;
                        model.position.z = 9.;
                        model.weight = 5.;
                        Ok(())
                    })
                }
            ),
            SettleDispatch::Handled
        );
        assert_eq!(
            receipts,
            [Ok((UiValue::F64(7.), store.revision(root.id()).unwrap()))]
        );
        assert_eq!(root.get(&store), Some(model.clone()));
        assert_eq!(
            store.get(root.id()).unwrap().as_list().unwrap()[0]
                .as_vector()
                .is_some(),
            packed
        );
    }
    let conflict = write(&tree, source, field, UiValue::F64(1.));
    for proposal in [&action, &conflict] {
        let mut receipts = Vec::new();
        let mut backend =
            MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, outcome| {
                receipts.push(outcome)
            });
        assert_eq!(
            bindings.settle_subpath(
                &mut backend,
                proposal,
                &[PathStep::Field("weight")],
                |_, _| panic!("invalid channel or duplicate address")
            ),
            SettleDispatch::Handled
        );
        assert_eq!(receipts.len(), 1);
        assert!(receipts[0].is_err());
    }
}

#[test]
fn claimed_and_parameter_backed_entry_fields_resolve_only_on_their_owner() {
    use fret_core::{CommitPolicy, ValueEdit};
    use gestures::{AxisWrite, WriteIntent};
    let bundle = super::support::bundle(&parse_blueprint(GESTURES).unwrap().compile(&[]).unwrap());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = gestures::Paths::intern(&mut store).extern_paths();
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let peer = bundle
        .mount("Inspector", &mut tree, &mut store, options)
        .unwrap();
    for parameters in [vec![], vec![("position", UiValue::Vec3([1., 2., 3.]))]] {
        let mount = bundle
            .mount(
                "Inspector",
                &mut tree,
                &mut store,
                options.with_parameters(&parameters),
            )
            .unwrap();
        let bindings = gestures::Bindings::bind_mount(&mount, &tree, &mut store).unwrap();
        let port = bindings.inspector_ports().unwrap().position;
        let root = mount.entry_port_path(&tree, &store, port.id).unwrap();
        let node = mount.named_node("axis").unwrap();
        let leaf = mount.node_write_binding(node, "value").unwrap().path;
        assert_eq!(store.origin(root), Some(fret_data::PathOrigin::Host));
        assert!(tree.edit_bound_value(
            node,
            "value",
            ValueEdit {
                mode: EditMode::Absolute(UiValue::F64(8.)),
                phase: EditPhase::Commit,
                trigger: CommitPolicy::Change,
                source_kind: Default::default()
            }
        ));
        let batch = store.publish_frame(&mut tree, []).unwrap();
        let [event] = batch.actions.as_slice() else {
            panic!("missing port proposal")
        };
        let wrong =
            MountSettleContext::new(&peer, &mut tree, &mut store, |_, _, _, _| unreachable!());
        assert!(wrong.resolve_write_lens(leaf).is_none());
        assert!(wrong.resolve_published_write(event).is_none());
        let mut receipts = Vec::new();
        let mut backend =
            MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, outcome| {
                receipts.push(outcome)
            });
        assert_eq!(backend.resolve_write_lens(leaf).unwrap().0, root);
        assert_eq!(
            bindings.settle_published_write(&mut backend, event, |_, intent| {
                let WriteIntent::InspectorPosition {
                    mount,
                    edit: AxisWrite::Y(edit),
                } = intent
                else {
                    panic!()
                };
                assert_eq!(mount, port.mount);
                Ok(edit.commit_only(Ok))
            }),
            SettleDispatch::Handled
        );
        assert_eq!(
            gestures::Axis::from_ui_value(store.get(root).unwrap())
                .unwrap()
                .y,
            8.
        );
        assert_eq!(
            receipts,
            [Ok((UiValue::F64(8.), store.revision(root).unwrap()))]
        );
    }
}

#[test]
fn mixed_and_bounded_scrubs_reach_handlers_even_after_preview() {
    use EditPhase::*;
    use gestures::WriteIntent;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = fret_data::patch::mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(GESTURES).unwrap(),
        "Inspector",
        None,
    )
    .unwrap();
    let bindings = gestures::Bindings::bind_mount(&mount, &tree, &mut store).unwrap();
    let paths = &bindings.paths;
    for path in [paths.mixed.id(), paths.mixed_count.id()] {
        for (op, result) in [
            (EditMode::RelativeDelta(5.), 15),
            (EditMode::ScaleRatio(3.), 30),
        ] {
            let mut event = write(&tree, mount.root(), path, UiValue::Null);
            let UiAction::SetPath { mode, .. } = &mut event else {
                unreachable!()
            };
            *mode = op;
            let mut backend =
                MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, result| {
                    panic!("{result:?}")
                });
            assert_eq!(
                bindings.settle_write(&mut backend, &event, |ctx, intent| {
                    match intent {
                        WriteIntent::Mixed(edit) => {
                            assert_eq!(edit.copied(), None);
                            assert_eq!(ctx.apply_to(10_f64), Some(f64::from(result)));
                            Ok(edit.defer_until_commit())
                        }
                        WriteIntent::MixedCount(edit) => {
                            assert_eq!(edit.copied(), None);
                            assert_eq!(ctx.apply_to(10_i64), Some(i64::from(result)));
                            Ok(edit.defer_until_commit())
                        }
                        _ => panic!(),
                    }
                }),
                SettleDispatch::Handled
            );
        }
    }
    for path in [paths.unsigned.id(), paths.signed.id()] {
        assert!(store.set(path, UiValue::I64(100)));
        let mut receipts = Vec::new();
        for (phase, delta, expected) in [
            (Begin, 0., 100),
            (Live, -100., 0),
            (Live, -50., 50),
            (Commit, -50., 50),
        ] {
            let mut event = write(&tree, mount.root(), path, UiValue::Null);
            let UiAction::SetPath {
                mode,
                phase: status,
                ..
            } = &mut event
            else {
                unreachable!()
            };
            *mode = EditMode::RelativeDelta(delta);
            *status = phase;
            let mut backend =
                MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, result| {
                    receipts.push(result)
                });
            assert_eq!(
                bindings.settle_write(&mut backend, &event, |ctx, intent| {
                    macro_rules! settle {
                        ($edit:ident, $baseline:expr) => {{
                            let value = ctx.apply_to($baseline).unwrap();
                            Ok(match phase {
                                Begin => $edit.defer_until_commit(),
                                Live => $edit.preview(value),
                                Commit => $edit.commit(value),
                                Cancel => unreachable!(),
                            })
                        }};
                    }
                    match intent {
                        WriteIntent::Unsigned(edit) => settle!(edit, 100_u32),
                        WriteIntent::Signed(edit) => settle!(edit, 100_i32),
                        _ => panic!(),
                    }
                }),
                SettleDispatch::Handled
            );
            assert_eq!(store.get(path), Some(&UiValue::I64(expected)));
        }
        assert_eq!(
            receipts,
            [Ok((UiValue::I64(50), store.revision(path).unwrap()))]
        );
        let bad = write(&tree, mount.root(), path, UiValue::I64(i64::MAX));
        let mut backend =
            MountSettleContext::new(&mount, &mut tree, &mut store, |_, _, _, result| {
                receipts.push(result)
            });
        assert_eq!(
            bindings.settle_write(&mut backend, &bad, |_, _| panic!()),
            SettleDispatch::Handled
        );
        assert!(receipts[1].is_err());
    }
}
