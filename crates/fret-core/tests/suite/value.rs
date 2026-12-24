use fret_core::{EditMode, UiValue};
use std::collections::HashSet;

#[test]
fn float_identity_preserves_signed_zero_and_nan_payloads() {
    let nan = UiValue::F64(f64::NAN);
    let distinct_nan = UiValue::F64(f64::from_bits(f64::NAN.to_bits() | 1));
    let values = HashSet::from([
        UiValue::F64(0.0),
        UiValue::F64(-0.0),
        nan.clone(),
        distinct_nan.clone(),
    ]);
    assert_eq!(values.len(), 4);
    assert!(values.contains(&nan));
    assert!(values.contains(&distinct_nan));
}

#[test]
fn relative_delta_unsigned_rounds_and_saturates_each_selected_baseline() {
    let apply = |base, delta| EditMode::RelativeDelta(delta).apply_to(&UiValue::U64(base));
    for (base, delta, expected) in [
        (1, 1.5, 3),
        (5, -1.5, 3),
        (0, -0.5, 0),
        (u64::MAX, f64::MAX, u64::MAX),
        (u64::MAX, -f64::MAX, 0),
    ] {
        assert_eq!(apply(base, delta), Some(UiValue::U64(expected)));
    }
    assert_eq!(
        [1, 13, u64::MAX].map(|base| apply(base, -2.1)),
        [0, 11, u64::MAX - 2].map(|v| Some(UiValue::U64(v)))
    );
    assert_eq!(apply(0, f64::NAN), None);
}
