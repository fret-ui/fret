//! Compile the bindgen fixture with the same host dependencies as the starter.
use fret_core::{
    EditMode, EditPhase, NodeKind, SurfaceOrigin, TransactionId, UiTree, layout::Length,
};
use fret_data::{
    DataStore, PathId, PathStep, SettleBackend, SettleDispatch, TargetSlot, UiAction, UiValue,
    UiValueCodec, WriteLens, WriteReceipt, WriteRejection,
};
use fret_derive::UiCodec;

#[derive(Clone, Debug, PartialEq, UiCodec)]
pub struct Domain {
    width: Length,
    lengths: Vec<Option<Length>>,
}

mod ui {
    include!("../../../kits/fret-bindgen/tests/fixtures/owned.rs");
}

#[derive(Default)]
struct Backend {
    receipt: Option<WriteReceipt>,
}
impl SettleBackend for Backend {
    fn expected_host_schema_hash(&self) -> Option<[u8; 16]> {
        Some(ui::HOST_SCHEMA_HASH)
    }
    fn write_subpath(
        &mut self,
        _: TargetSlot,
        steps: &[PathStep],
        _: UiValue,
    ) -> Result<u64, WriteRejection> {
        assert!(steps.is_empty());
        Ok(1)
    }
    fn read_subpath(&self, _: TargetSlot, _: &[PathStep]) -> Option<UiValue> {
        unreachable!()
    }
    fn acknowledge_port(&mut self, _: &UiAction, receipt: WriteReceipt) {
        assert!(self.receipt.replace(receipt).is_none());
    }
}
fn write(path: PathId, value: UiValue, phase: EditPhase) -> UiAction {
    let mut tree = UiTree::new();
    let source = tree.spawn(NodeKind::Box, Default::default());
    UiAction::SetPath {
        source,
        path,
        phase,
        mode: EditMode::Absolute(value),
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
fn domain_lengths_use_the_portable_abi_recursively() {
    for bad in [
        Length::Auto,
        Length::Px(f32::NAN),
        Length::Rem(f32::INFINITY),
        Length::Percent(f32::NEG_INFINITY),
    ] {
        for (width, nested) in [(bad, Length::Px(1.)), (Length::Px(1.), bad)] {
            assert!(
                Domain {
                    width,
                    lengths: vec![Some(nested)]
                }
                .encode()
                .is_none()
            );
            let raw = UiValue::List(
                [
                    UiValue::Length(width),
                    UiValue::List([UiValue::Length(nested)].into()),
                ]
                .into(),
            );
            assert!(Domain::decode(&raw).is_none());
        }
    }
}

#[test]
fn external_record_accepts_only_a_complete_domain_proposal() {
    let bindings = ui::Bindings::intern(&mut DataStore::new());
    let mut backend = Backend::default();
    let expected = Domain {
        width: Length::Px(8.),
        lengths: vec![None, Some(Length::Rem(1.))],
    };
    let raw = expected.clone().encode().unwrap();
    let action = write(bindings.paths.domain.id(), raw.clone(), EditPhase::Commit);
    assert_eq!(
        bindings.settle_write(&mut backend, &action, |_, intent| {
            let ui::WriteIntent::Domain(edit) = intent else {
                panic!()
            };
            let (domain, token): (Domain, _) = edit.into_parts();
            assert_eq!(domain, expected);
            Ok(token.commit_raw(domain.encode().unwrap()))
        }),
        SettleDispatch::Handled
    );
    assert_eq!(backend.receipt.take(), Some(Ok((raw, 1))));
    let leaf = write(
        bindings.paths.domain.id(),
        UiValue::Length(Length::Px(3.)),
        EditPhase::Commit,
    );
    assert_eq!(
        bindings.settle_subpath(
            &mut backend,
            &leaf,
            &[PathStep::Field("width")],
            |_, _| panic!()
        ),
        SettleDispatch::Handled
    );
    assert_eq!(
        backend.receipt.unwrap().unwrap_err().code,
        "unsupported_subpath"
    );
}

#[test]
fn full_recursive_dispatch_is_allocation_free_until_commit() {
    let bindings = ui::Bindings::intern(&mut DataStore::new());
    let mut backend = Backend::default();
    let child = ui::Node {
        label: "a long text proposal with owned storage".into(),
        tags: vec!["one".into()],
        children: vec![],
    };
    let original = ui::Node {
        children: vec![child.clone()],
        ..child
    };
    let mut target = original.clone();
    let path = bindings.paths.root.id();
    let steps = [
        PathStep::Field("children"),
        PathStep::Index(0),
        PathStep::Field("label"),
    ];
    for phase in [
        EditPhase::Begin,
        EditPhase::Live,
        EditPhase::Cancel,
        EditPhase::Commit,
    ] {
        let whole = write(path, original.clone().into_ui_value().unwrap(), phase);
        let tags = write(path, UiValue::List([UiValue::from("two")].into()), phase);
        let leaf = write(
            path,
            UiValue::from("a normalized child label with owned storage"),
            phase,
        );
        let bytes = allocation_counter::measure(|| {
            for (action, steps) in [
                (&whole, None),
                (&tags, Some(&[PathStep::Field("tags")][..])),
                (&leaf, Some(&steps[..])),
            ] {
                fn settle<'s>(
                    target: &mut ui::Node,
                    ctx: fret_data::WriteContext<'s>,
                    intent: ui::WriteIntent<'s>,
                ) -> Result<fret_data::Settled<'s>, WriteRejection> {
                    let ui::WriteIntent::Root(edit) = intent else {
                        panic!()
                    };
                    edit.settle_commit_only(target, ctx, |_| Ok(()))
                }
                let result = if let Some(steps) = steps {
                    bindings.settle_subpath(&mut backend, action, steps, |ctx, intent| {
                        settle(&mut target, ctx, intent)
                    })
                } else {
                    bindings.settle_write(&mut backend, action, |ctx, intent| {
                        settle(&mut target, ctx, intent)
                    })
                };
                assert_eq!(result, SettleDispatch::Handled);
                assert_eq!(backend.receipt.take().is_some(), phase == EditPhase::Commit);
            }
        });
        if phase != EditPhase::Commit {
            assert_eq!(bytes.bytes_total, 0, "{phase:?}");
            assert_eq!(target, original);
        }
    }
    assert_eq!(target.tags[0].as_ref(), "two");
    assert_eq!(
        target.children[0].label.as_ref(),
        "a normalized child label with owned storage"
    );
}

#[test]
fn malformed_owned_proposals_are_rejected_once_without_mutating_the_target() {
    let bindings = ui::Bindings::intern(&mut DataStore::new());
    let mut backend = Backend::default();
    let original = ui::Node {
        label: "keep".into(),
        tags: vec![],
        children: vec![],
    };
    let mut target = original.clone();
    let event = write(
        bindings.paths.root.id(),
        UiValue::Bool(false),
        EditPhase::Commit,
    );
    for steps in [&[][..], &[PathStep::Field("tags")][..]] {
        let mut invoked = false;
        let result = bindings.settle_subpath(&mut backend, &event, steps, |ctx, intent| {
            invoked = true;
            let ui::WriteIntent::Root(edit) = intent else {
                panic!()
            };
            edit.settle_commit_only(&mut target, ctx, |_| panic!())
        });
        assert!(invoked);
        assert_eq!(result, SettleDispatch::Handled);
        assert_eq!(
            backend.receipt.take().unwrap().unwrap_err().code,
            "invalid_write"
        );
        assert_eq!(target, original);
    }
}
