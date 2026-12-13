use std::sync::Arc;

use fret_core::{
    UiTree,
    behaviors::{Curve, KeyframeTrack, MotionProperty, TransitionSpec},
};
use fret_data::{
    DataStore, ScrubTrackError,
    expr::EvalFault,
    patch::{BundleHostBindings, CompiledBundleOptions, CompiledModule},
};

use super::module;

const IMAGE: &[u8] = include_bytes!("fixtures/computed.fretb");
const TIMING: TransitionSpec = TransitionSpec {
    duration: 1.0,
    curve: Curve::Linear,
};

fn opacity_track() -> KeyframeTrack {
    KeyframeTrack::new(
        MotionProperty::Opacity,
        vec![(0.0, 0.0.into()), (1.0, 1.0.into())],
    )
    .unwrap()
}

fn program() -> Arc<CompiledModule> {
    module(
        IMAGE,
        CompiledBundleOptions {
            bindings: BundleHostBindings {
                externs: ["divisor", "increment", "factor", "take_product"]
                    .map(Into::into)
                    .into(),
                ..Default::default()
            },
            ..Default::default()
        },
    )
}

#[test]
fn scrub_revokes_faulted_input_even_when_the_last_good_value_is_unchanged() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let divisor = store.path("divisor");
    assert!(store.set(divisor, 2.0.into()));
    for (name, value) in [
        ("increment", 0.into()),
        ("factor", 1.0.into()),
        ("take_product", false.into()),
    ] {
        let path = store.path(name);
        assert!(store.set(path, value));
    }
    let mut mount = program()
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let node = mount.named_node("meter").unwrap();
    assert_eq!(mount.module_local_path(&store, node, "progress"), None);
    let input = mount
        .mounted_bundle()
        .unwrap()
        .public_global_path("progress")
        .unwrap();
    let mut scrub = store
        .bind_scrubbed_keyframes(&mut tree, node, input, opacity_track(), TIMING)
        .unwrap();
    let revision = store.revision(input);
    assert_eq!(tree.style(node).unwrap().opacity, 0.5);

    assert!(store.set(divisor, 0.0.into()));
    assert_eq!(scrub.refresh(&mut tree, &store), Ok(false));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.revision(input), revision);
    assert_eq!(store.path_fault(input), Some(EvalFault::ZeroDivisor));
    assert_eq!(
        scrub.refresh(&mut tree, &store),
        Err(ScrubTrackError::InvalidInput)
    );
    assert_eq!(tree.style(node).unwrap().opacity, 1.0);
    tree.clear_dirty();
    let allocations = allocation_counter::measure(|| {
        assert_eq!(
            scrub.refresh(&mut tree, &store),
            Err(ScrubTrackError::InvalidInput)
        );
    });
    assert_eq!(allocations.bytes_total, 0);
    assert!(tree.dirty_flags(node).is_empty());

    assert!(store.set(divisor, 2.0.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.revision(input), revision);
    assert_eq!(scrub.refresh(&mut tree, &store), Ok(true));
    assert_eq!(tree.style(node).unwrap().opacity, 0.5);
}

#[test]
fn computed_faults_preserve_readback_and_follow_the_evaluated_dependency_chain() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [divisor, increment, factor, take_product] =
        ["divisor", "increment", "factor", "take_product"].map(|name| store.path(name));
    for (path, value) in [
        (divisor, 2.0.into()),
        (increment, 10.into()),
        (factor, 0.25.into()),
        (take_product, true.into()),
    ] {
        assert!(store.set(path, value));
    }
    let mut mount = program()
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let bundle = mount.mounted_bundle().unwrap();
    let paths = ["counter", "product", "half", "selected"]
        .map(|name| bundle.public_global_path(name).unwrap());
    let revisions = paths.map(|path| store.revision(path));
    let values = [11.into(), 0.5.into(), 0.25.into(), 0.25.into()];
    let check = |store: &DataStore, faults| {
        for (((path, revision), value), fault) in
            paths.into_iter().zip(revisions).zip(&values).zip(faults)
        {
            assert_eq!(store.revision(path), revision);
            assert_eq!(store.get(path), Some(value));
            assert_eq!(store.path_fault(path), fault);
        }
    };
    check(&store, [None; 4]);

    assert!(store.set(increment, i64::MAX.into()));
    assert!(store.set(factor, f64::MAX.into()));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    let overflow = Some(EvalFault::IntegerOverflow);
    let nonfinite = Some(EvalFault::NonFinite);
    check(&store, [overflow, nonfinite, nonfinite, nonfinite]);

    assert!(store.set(take_product, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    check(&store, [overflow, nonfinite, nonfinite, None]);
    assert!(store.set(take_product, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    check(&store, [overflow, nonfinite, nonfinite, nonfinite]);

    assert!(store.set(increment, 10.into()));
    assert!(store.set(factor, 0.25.into()));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    check(&store, [None; 4]);
    assert!(!store.set(factor, 0.25.into()));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    check(&store, [None; 4]);
}
