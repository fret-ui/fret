use fret_core::{EditPhase, SeatId, TransactionId, UiAction, layout::Length};
use fret_data::{DataStore, UiValue, settle::*};
use fret_render::{Color, TextureId};
use smol_str::SmolStr;
use std::{fmt, sync::Arc};

#[test]
fn canonical_scalars_round_trip_through_the_store_codec() {
    use fret_data::UiValueCodec;
    fn check<T: IntoCanonical<T> + UiValueCodec + Clone + PartialEq + fmt::Debug>(value: T) {
        let encoded = value.clone().encode().unwrap();
        let canonical = value.into_canonical();
        assert_eq!(
            std::mem::discriminant(&encoded),
            std::mem::discriminant(&canonical)
        );
        assert_eq!(encoded, canonical);
        assert_eq!(T::decode(&canonical), Some(value));
    }
    check(());
    check(false);
    check(i32::MIN);
    check(i64::MIN);
    check(u32::MAX);
    check(u64::MAX);
    check(usize::MAX);
    check(0.125_f32);
    check(f64::MAX);
    check(String::from("owned"));
    check(SmolStr::new("small"));
    check(Arc::<str>::from("shared"));
    check(Some(Arc::<str>::from("optional")));
    check(None::<Arc<str>>);
    check(Color::WHITE);
    check(TextureId(7));
    check(Length::Px(32.0));
    check([1.0_f32; 2]);
    check([2.0_f32; 3]);
    check([3.0_f32; 4]);
}

#[test]
fn abi_lengths_require_a_finite_portable_unit() {
    use fret_data::validate_abi_length;
    for unit in [
        Length::Px,
        Length::Rem,
        Length::Percent,
        Length::Vw,
        Length::Vh,
        Length::Vmin,
        Length::Vmax,
    ] {
        assert!(validate_abi_length(unit(-1.25)));
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!validate_abi_length(unit(invalid)));
        }
    }
    for invalid in [Length::Auto, Length::MinContent, Length::MaxContent] {
        assert!(!validate_abi_length(invalid));
    }
}

struct UnusedBackend;

impl SettleBackend for UnusedBackend {
    fn expected_host_schema_hash(&self) -> Option<[u8; 16]> {
        None
    }
    fn write_subpath(
        &mut self,
        _: TargetSlot,
        _: &[PathStep],
        _: UiValue,
    ) -> Result<u64, WriteRejection> {
        unreachable!()
    }
    fn read_subpath(&self, _: TargetSlot, _: &[PathStep]) -> Option<UiValue> {
        unreachable!()
    }
    fn acknowledge_port(&mut self, _: &UiAction, _: WriteReceipt) {
        unreachable!()
    }
}

struct StringLens<'s>(SettleToken<'s>);

impl<'s> WriteLens<'s> for StringLens<'s> {
    type Target = String;

    fn into_token(self) -> SettleToken<'s> {
        self.0
    }

    fn apply_and_extract(
        self,
        _: &mut String,
    ) -> Result<(SettleToken<'s>, ExtractLeaf<String>), WriteRejection> {
        unreachable!()
    }
}

#[test]
fn commit_only_does_not_clone_or_allocate_before_commit() {
    let mut target = "domain value with heap storage".repeat(128);
    let path = DataStore::new().path("text");
    for phase in [EditPhase::Begin, EditPhase::Live, EditPhase::Cancel] {
        let ctx = WriteContext::new(
            phase,
            SeatId::default(),
            TransactionId(1),
            ValueTaint::Public,
        );
        let mut backend = UnusedBackend;
        let bytes = allocation_counter::measure(|| {
            let token = SettleToken::new(
                &mut backend,
                TargetSlot::Extern(path),
                StackPath::default(),
                ctx,
            );
            let _settled = token
                .decode_on_commit(|| Ok(Box::new(vec![target.clone()])), |_, _| unreachable!());
            let lens = StringLens(SettleToken::new(
                &mut backend,
                TargetSlot::Extern(path),
                StackPath::default(),
                ctx,
            ));
            let _settled = lens
                .settle_commit_only(std::hint::black_box(&mut target), ctx, |_| unreachable!())
                .unwrap();
        });
        assert_eq!(bytes.bytes_total, 0, "{phase:?}");
    }
}

#[test]
fn writes_existing_nested_leaf_and_rejects_stale_indices() {
    let mut store = DataStore::new();
    let path = store.path("rows");
    let row = UiValue::from(std::collections::BTreeMap::from([(
        "count".into(),
        1.into(),
    )]));
    assert!(store.set(path, UiValue::List(vec![row].into())));
    let previous = store.revision(path).unwrap();
    let steps = [PathStep::Index(0), PathStep::Field("count")];
    let revision = write_extern_subpath(&mut store, path, &steps, 2.into()).unwrap();
    assert!(revision > previous);
    assert_eq!(
        write_extern_subpath(&mut store, path, &steps, 2.into()),
        Ok(revision)
    );
    assert_eq!(read_extern_subpath(&store, path, &steps), Some(2.into()));
    assert_eq!(
        write_extern_subpath(&mut store, path, &[PathStep::Index(usize::MAX)], 8.into()),
        Err(WriteRejection {
            code: "stale_target".into(),
            message: "Write target is stale".into(),
        })
    );
    assert_eq!(store.revision(path), Some(revision));
}

#[test]
fn secret_wrappers_mask_formatting() {
    let secret = Secret::new("secret contents".to_owned());
    let borrowed = SecretStr::new(secret.expose_secret());
    assert_eq!(
        format!("{secret:?} {secret}"),
        "Secret(••••••) Secret(••••••)"
    );
    assert_eq!(
        format!("{borrowed:?} {borrowed}"),
        "Secret(••••••) Secret(••••••)"
    );
    assert!(std::ptr::eq(
        borrowed.expose_secret(),
        secret.expose_secret().as_str()
    ));
}

#[derive(Default)]
struct Document {
    committed: [i64; 2],
    baseline: Option<[i64; 2]>,
    draft: Option<(TransactionId, [i64; 2])>,
    commits: usize,
}

type Batch = (TransactionId, [i64; 2]);

impl fret_core::TransactionSink<Batch> for Document {
    type Receipt = [i64; 2];
    type Rejection = &'static str;

    fn apply(&mut self, (id, values): Batch) -> Result<Self::Receipt, Self::Rejection> {
        if self.draft.is_some_and(|(active, _)| active != id) {
            return Err("wrong transaction");
        }
        self.draft = None;
        self.baseline = None;
        if values.iter().any(|&value| value < 0) {
            return Err("negative field");
        }
        self.committed = values;
        self.commits += 1;
        Ok(values)
    }
}

impl HostTransactionSink<Batch> for Document {
    fn begin_transaction(&mut self, ctx: WriteContext<'_>) -> Result<(), Self::Rejection> {
        self.baseline = Some(self.committed);
        self.draft = Some((ctx.tx_id(), self.committed));
        Ok(())
    }
    fn preview_edit(&mut self, ctx: WriteContext<'_>, batch: Batch) -> Result<(), Self::Rejection> {
        assert_eq!(ctx.tx_id(), batch.0);
        let draft = self.draft.as_mut().ok_or("not begun")?;
        assert_eq!(draft.0, batch.0);
        *draft = batch;
        Ok(())
    }
    fn cancel_transaction(&mut self, ctx: WriteContext<'_>) -> Result<(), Self::Rejection> {
        assert_eq!(self.draft.take().unwrap().0, ctx.tx_id());
        self.baseline = None;
        Ok(())
    }
}

#[test]
fn gesture_batches_commit_once_cancel_or_reject_both_fields() {
    use EditPhase::*;
    let mut host = Document::default();
    for (id, terminal, values) in [
        (1, Commit, [3, 7]),
        (2, Cancel, [9, 10]),
        (3, Commit, [11, -1]),
    ] {
        let context = |phase| {
            WriteContext::new(
                phase,
                SeatId::default(),
                TransactionId(id),
                ValueTaint::Public,
            )
        };
        let before = host.committed;
        assert_eq!(
            context(Begin).dispatch_transaction(&mut host, |_| unreachable!()),
            Ok(None)
        );
        for preview in [[1, 2], [5, 6]] {
            assert_eq!(
                context(Live).dispatch_transaction(&mut host, |_| Ok((TransactionId(id), preview))),
                Ok(None)
            );
            assert_eq!(host.draft.unwrap().1, preview);
            assert_eq!(host.committed, before);
        }
        let receipt = context(terminal).dispatch_transaction(&mut host, |_| {
            assert_eq!(terminal, Commit);
            Ok((TransactionId(id), values))
        });
        assert_eq!(
            receipt,
            match id {
                1 => Ok(Some(values)),
                2 => Ok(None),
                _ => Err("negative field"),
            }
        );
        assert!(host.draft.is_none());
        assert_eq!(host.committed, [3, 7]);
        assert_eq!(host.commits, 1);
    }
}

fn with_edit<R>(
    phase: EditPhase,
    mode: fret_core::EditMode,
    channel: Option<fret_data::VectorChannel>,
    test: impl FnOnce(WriteContext<'_>) -> R,
) -> R {
    let mut tree = fret_core::UiTree::new();
    let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
    let surface = fret_core::SurfaceOrigin {
        tree: tree.id(),
        root,
    };
    let tx = TransactionId(42);
    let action = UiAction::SetPath {
        path: DataStore::new().path("value"),
        source: root,
        surface,
        phase,
        seat: SeatId::PRIMARY,
        mode,
        channel,
        tx,
        source_kind: Default::default(),
        reason: Default::default(),
    };
    let ctx =
        WriteContext::new(phase, SeatId::PRIMARY, tx, ValueTaint::Public).with_edit_key(&action);
    assert_eq!(ctx.surface(), Some(surface));
    test(ctx)
}

#[test]
fn checked_host_arithmetic_covers_floats_integers_and_packed_channels() {
    use fret_core::{EditMode::*, EditPhase::*};
    use fret_data::VectorChannel::Y;
    for phase in [Begin, Live, Commit, Cancel] {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for mode in [
                Absolute(UiValue::F64(bad)),
                RelativeDelta(bad),
                ScaleRatio(bad),
            ] {
                with_edit(phase, mode, None, |ctx| {
                    assert_eq!(ctx.apply_to(1_f64), None)
                });
            }
        }
        with_edit(phase, Absolute(UiValue::I64(42)), None, |ctx| {
            let value = if phase == Cancel { 2. } else { 42. };
            assert_eq!(ctx.apply_to(2_f64), Some(value));
            assert_eq!(ctx.apply_to(2_f32), Some(value as f32));
            assert_eq!(ctx.apply_to(f64::NAN), None);
        });
        with_edit(phase, RelativeDelta(4.), Some(Y), |ctx| {
            assert_eq!(
                ctx.apply_to([1_f32, 2., 3.]),
                Some([1., if phase == Cancel { 2. } else { 6. }, 3.])
            );
            assert_eq!(ctx.apply_to([f32::INFINITY, 2., 3.]), None);
        });
    }
    for mode in [RelativeDelta(1.), ScaleRatio(2.)] {
        with_edit(Commit, mode, None, |ctx| {
            assert_eq!(ctx.apply_to(i32::MAX), None);
            assert_eq!(ctx.apply_to(u32::MAX), None);
            assert_eq!(ctx.apply_to(i64::MAX), None);
            assert_eq!(ctx.apply_to(u64::MAX), None);
        });
    }
    with_edit(Live, RelativeDelta(-5.), None, |ctx| {
        assert_eq!(ctx.apply_to(0_u32), None);
        assert_eq!(ctx.apply_to(0_u64), None);
        assert_eq!(ctx.apply_to(i32::MIN), None);
        assert_eq!(ctx.apply_to(i64::MIN), None);
        assert_eq!(ctx.apply_to(0_i64), Some(-5));
    });
    with_edit(Commit, ScaleRatio(-2.), None, |ctx| {
        assert_eq!(ctx.apply_to(2_u32), None);
        assert_eq!(ctx.apply_to(2_u64), None);
        assert_eq!(ctx.apply_to(2_i32), Some(-4));
        assert_eq!(ctx.apply_to(2_i64), Some(-4));
    });
}

#[test]
fn transaction_builder_borrows_host_baselines_and_can_fail_before_mutation() {
    use fret_core::{EditMode::RelativeDelta, EditPhase::*};
    let mut host = Document {
        committed: [10, 20],
        ..Default::default()
    };
    let mut dispatch = |phase, delta| {
        with_edit(phase, RelativeDelta(delta), None, |ctx| {
            ctx.dispatch_transaction(&mut host, |doc| {
                assert!(matches!(ctx.phase(), Live | Commit));
                let [a, b] = doc.baseline.unwrap_or(doc.committed);
                Ok((
                    ctx.tx_id(),
                    [
                        ctx.apply_to(a).ok_or("overflow")?,
                        ctx.apply_to(b).ok_or("overflow")?,
                    ],
                ))
            })
        })
    };
    assert_eq!(dispatch(Begin, 0.), Ok(None));
    assert_eq!(dispatch(Live, 3.), Ok(None));
    assert_eq!(dispatch(Live, f64::MAX), Err("overflow"));
    assert_eq!(dispatch(Commit, 4.), Ok(Some([14, 24])));
    assert_eq!(dispatch(Begin, 0.), Ok(None));
    assert_eq!(dispatch(Live, 12.), Ok(None));
    assert_eq!(dispatch(Cancel, 0.), Ok(None));
    assert_eq!(dispatch(Commit, 1.), Ok(Some([15, 25])));
    assert_eq!(host.commits, 2);
    assert!(host.draft.is_none() && host.baseline.is_none());
}
