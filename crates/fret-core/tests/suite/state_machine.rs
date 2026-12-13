use fret_core::machine::Effects;

#[test]
fn common_transitions_keep_their_effects_inline_and_ordered() {
    let allocations = allocation_counter::measure(|| {
        let mut effects = Effects::default();
        effects.push(1);
        effects.push(2);
        assert!(effects.into_iter().eq([1, 2]));
    });
    assert_eq!(allocations.bytes_total, 0);

    let mut effects = Effects::Two(1, 2);
    effects.push(3);
    effects.push(4);
    assert!(effects.into_iter().eq([1, 2, 3, 4]));
}
