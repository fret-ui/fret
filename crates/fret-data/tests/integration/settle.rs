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
