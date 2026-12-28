use fret_core::UiValue;
use fret_editor::mounted_leaf::{EditorAffinity, EditorLeafKey, EditorPosition, EditorRange};

#[test]
fn editor_positions_and_ranges_round_trip_with_stable_ordinals() {
    let anchor = EditorPosition::new(EditorLeafKey::new(41), 13, EditorAffinity::Upstream);
    let focus = EditorPosition::new(EditorLeafKey::new(42), 27, EditorAffinity::Downstream);
    let anchor_value = UiValue::List([41_u64.into(), 13_u64.into(), 0_u64.into()].into());
    let focus_value = UiValue::List([42_u64.into(), 27_u64.into(), 1_u64.into()].into());
    let range = EditorRange::new(anchor, focus);
    let expected = UiValue::List([anchor_value.clone(), focus_value.clone()].into());

    assert_eq!(anchor.to_ui_value(), anchor_value);
    assert_eq!(focus.to_ui_value(), focus_value);
    assert_eq!(EditorPosition::from_ui_value(&anchor_value), Some(anchor));
    assert_eq!(range.to_ui_value(), expected);
    assert_eq!(EditorRange::from_ui_value(&expected), Some(range));
}

#[test]
fn editor_bindings_reject_unknown_affinity_and_shapes() {
    assert_eq!(EditorPosition::from_ui_value(&UiValue::Null), None);
    assert_eq!(
        EditorPosition::from_ui_value(&UiValue::List(
            [41_u64.into(), 13_u64.into(), 2_u64.into()].into()
        )),
        None
    );
    assert_eq!(
        EditorRange::from_ui_value(&UiValue::List([UiValue::Null].into())),
        None
    );
}
