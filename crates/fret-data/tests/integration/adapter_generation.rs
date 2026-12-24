use fret_core::{NodeKind, UiTree};
use fret_data::{
    UiValue, ValueKey,
    patch::{VirtualAdapterError, VirtualAdapterSnapshot, VirtualAdapters, VirtualRowSize},
};

#[test]
fn provider_replacement_generation_is_independent_of_a_slot_epoch() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, fret_core::NodeStyle::default());
    let first = tree.occupant_id(root).unwrap();
    let mut adapters = VirtualAdapters::default();
    let snapshot = |generation, revision| {
        VirtualAdapterSnapshot::new(
            generation,
            revision,
            vec![(ValueKey::I64(1), UiValue::I64(1))],
            0..1,
            VirtualRowSize::Fixed(18.0),
        )
        .unwrap()
    };
    adapters.insert("rows", snapshot(1, 5)).unwrap();
    tree.retire_occupant(root).unwrap();
    assert!(!first.is_live_in(&tree));
    assert_eq!(adapters.get("rows").unwrap().generation(), 1);

    assert!(adapters.remove("rows"));
    assert!(matches!(
        adapters.insert("rows", snapshot(1, 6)),
        Err(VirtualAdapterError::StaleRevision)
    ));
    let recycled = tree.occupant_id(root).unwrap();
    adapters.insert("rows", snapshot(2, 0)).unwrap();
    assert!(recycled.is_live_in(&tree));
    assert_eq!(adapters.get("rows").unwrap().generation(), 2);
}
