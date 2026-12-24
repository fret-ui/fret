use fret_core::{
    DirtyFlags, NodeKind,
    behaviors::{Animation, Curve, MaterialParam, MotionProperty},
};
use fret_core::{
    UiTree,
    behaviors::{KeyframeTrack, TransitionSpec},
};
use fret_data::{DataStore, PathPrivacy, ScrubTrackError, UiValue};

use fret_data::expr::CompiledExpr;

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

#[test]
fn scrub_reads_only_published_input_revisions_and_has_no_frame_demand() {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Box, Default::default());
    let mut store = DataStore::new();
    let source = store.path("source");
    let input = store.path("derived-progress");
    let unrelated = store.path("unrelated");
    assert!(store.set(source, 0.25.into()));
    store
        .replace_computed([(input, Some(CompiledExpr::Direct(source)))])
        .unwrap();
    store.flush(&mut tree);
    let mut scrub = store
        .bind_scrubbed_keyframes(&mut tree, node, input, opacity_track(), TIMING)
        .unwrap();
    assert_eq!(tree.style(node).unwrap().opacity, 0.25);
    assert!(!tree.has_active_animations());
    tree.clear_dirty();

    let last_revision = store.revision(input);
    assert!(store.set(unrelated, 7.into()));
    assert!(store.set(source, 0.75.into()));
    assert_eq!(store.revision(input), last_revision);
    let unchanged = allocation_counter::measure(|| {
        for _ in 0..256 {
            assert_eq!(scrub.refresh(&mut tree, &store), Ok(false));
        }
    });
    assert_eq!(unchanged.bytes_total, 0);
    assert!(tree.dirty_flags(node).is_empty());
    assert_eq!(tree.style(node).unwrap().opacity, 0.25);

    store.flush(&mut tree);
    assert_ne!(store.revision(input), last_revision);
    let refreshed = allocation_counter::measure(|| {
        assert_eq!(scrub.refresh(&mut tree, &store), Ok(true));
    });
    assert_eq!(refreshed.bytes_total, 0);
    assert_eq!(tree.style(node).unwrap().opacity, 0.75);
    assert_eq!(tree.dirty_flags(node), DirtyFlags::PAINT);
    assert!(!tree.tick_animations(1.0));
    assert!(tree.drain_actions().next().is_none());
    assert!(tree.drain_cues().next().is_none());

    tree.clear_dirty();
    let unchanged = allocation_counter::measure(|| {
        assert_eq!(scrub.refresh(&mut tree, &store), Ok(false));
    });
    assert_eq!(unchanged.bytes_total, 0);
    assert!(tree.dirty_flags(node).is_empty());

    assert!(store.set_privacy(source, PathPrivacy::Secret));
    assert_eq!(
        scrub.refresh(&mut tree, &store),
        Err(ScrubTrackError::InvalidInput)
    );
    assert_eq!(tree.style(node).unwrap().opacity, 1.0);
}

#[test]
fn scrub_validates_input_privacy_and_retired_occupants() {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Box, Default::default());
    let mut store = DataStore::new();
    let path = store.path("progress");
    assert!(store.set(path, false.into()));
    assert!(matches!(
        store.bind_scrubbed_keyframes(&mut tree, node, path, opacity_track(), TIMING),
        Err(ScrubTrackError::InvalidInput)
    ));
    assert!(store.set(path, 0.25.into()));
    let mut scrub = store
        .bind_scrubbed_keyframes(&mut tree, node, path, opacity_track(), TIMING)
        .unwrap();
    let mut foreign = DataStore::new();
    let foreign_path = foreign.path("progress");
    assert_eq!(foreign_path, path);
    assert!(foreign.set(foreign_path, 0.75.into()));
    assert_eq!(
        scrub.refresh(&mut tree, &foreign),
        Err(ScrubTrackError::WrongStore)
    );
    assert_eq!(tree.style(node).unwrap().opacity, 0.25);

    let mut foreign_tree = UiTree::new();
    let foreign_node = foreign_tree.spawn(NodeKind::Box, Default::default());
    assert_eq!(node, foreign_node);
    assert_eq!(
        scrub.refresh(&mut foreign_tree, &store),
        Err(ScrubTrackError::RetiredTarget)
    );
    assert!(!scrub.detach(&mut foreign_tree));
    assert_eq!(foreign_tree.style(foreign_node).unwrap().opacity, 1.0);

    assert!(store.set_privacy(path, PathPrivacy::Secret));
    assert_eq!(
        scrub.refresh(&mut tree, &store),
        Err(ScrubTrackError::InvalidInput)
    );
    assert_eq!(tree.style(node).unwrap().opacity, 1.0);
    assert!(store.set_privacy(path, PathPrivacy::Public));
    assert_eq!(scrub.refresh(&mut tree, &store), Ok(true));
    assert_eq!(tree.style(node).unwrap().opacity, 0.25);

    tree.retire_occupant(node).unwrap();
    assert!(store.set(path, 0.5.into()));
    let current = store
        .bind_scrubbed_keyframes(&mut tree, node, path, opacity_track(), TIMING)
        .unwrap();
    assert_eq!(
        scrub.refresh(&mut tree, &store),
        Err(ScrubTrackError::RetiredTarget)
    );
    assert!(!scrub.detach(&mut tree));
    assert_eq!(tree.style(node).unwrap().opacity, 0.5);
    assert!(current.detach(&mut tree));
    assert_eq!(tree.style(node).unwrap().opacity, 1.0);
}

#[test]
fn scrub_rejects_writers_in_both_orders_and_across_component_aliases() {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Box, Default::default());
    let mut store = DataStore::new();
    let path = store.path("progress");
    assert!(store.set(path, 0.5.into()));
    tree.set_transitions(node, &[(MotionProperty::Opacity, TIMING)]);
    assert!(matches!(
        store.bind_scrubbed_keyframes(&mut tree, node, path, opacity_track(), TIMING),
        Err(ScrubTrackError::WriterConflict)
    ));
    tree.set_transitions(node, &[]);

    let bind = |tree: &mut UiTree, node, property, value: UiValue| {
        let track = KeyframeTrack::new(property, vec![(0.0, value)]).unwrap();
        store.bind_scrubbed_keyframes(tree, node, path, track, TIMING)
    };
    let shadow = bind(&mut tree, node, MotionProperty::ShadowOffsetX, 8.0.into()).unwrap();
    assert!(matches!(
        bind(
            &mut tree,
            node,
            MotionProperty::ShadowOffset,
            UiValue::Vec2([2.0; 2])
        ),
        Err(ScrubTrackError::WriterConflict)
    ));
    assert!(
        bind(&mut tree, node, MotionProperty::ShadowOffsetY, 4.0.into())
            .unwrap()
            .detach(&mut tree)
    );
    tree.set_motion_sample(node, MotionProperty::ShadowOffset, Some([4.0; 4]));
    assert_eq!(
        tree.motion_sample(node, MotionProperty::ShadowOffsetX)
            .unwrap()[0],
        8.0
    );
    assert!(shadow.detach(&mut tree));

    let material = tree.spawn(
        NodeKind::custom(fret_render::MaterialId(1)),
        Default::default(),
    );
    let vector = MotionProperty::MaterialParam(MaterialParam::vec4(16).unwrap());
    let lane = MotionProperty::MaterialParam(MaterialParam::float(24).unwrap());
    let owner = bind(&mut tree, material, vector, UiValue::Vec4([1.0; 4])).unwrap();
    assert!(matches!(
        bind(&mut tree, material, lane, 0.0.into()),
        Err(ScrubTrackError::WriterConflict)
    ));
    tree.set_animation(
        material,
        Some(Animation {
            tracks: vec![KeyframeTrack::new(lane, vec![(1.0, 0.0.into())]).unwrap()],
            ..Animation::default()
        }),
    );
    assert!(!tree.animation_running(material));
    assert_eq!(tree.motion_sample(material, vector), Some([1.0; 4]));
    assert!(owner.detach(&mut tree));
    tree.set_motion_sample(material, vector, Some([1.0; 4]));
    tree.set_motion_sample(material, lane, Some([2.0, 0.0, 0.0, 0.0]));
    assert_eq!(
        tree.motion_sample(material, vector),
        Some([1.0, 1.0, 2.0, 1.0])
    );
    tree.set_motion_sample(material, lane, None);
    assert_eq!(
        tree.motion_sample(material, vector),
        Some([1.0, 1.0, 0.0, 1.0])
    );
}

#[test]
fn warmed_scrub_of_a_dirty_host_scalar_allocates_nothing() {
    let mut tree = UiTree::new();
    let node = tree.spawn(NodeKind::Box, Default::default());
    let mut store = DataStore::new();
    let path = store.path("progress");
    assert!(store.set(path, 0.25.into()));
    let mut scrub = store
        .bind_scrubbed_keyframes(&mut tree, node, path, opacity_track(), TIMING)
        .unwrap();
    let allocations = allocation_counter::measure(|| {
        for value in [0.75, 0.25].into_iter().cycle().take(256) {
            assert!(store.set(path, value.into()));
            assert_eq!(scrub.refresh(&mut tree, &store), Ok(true));
        }
    });
    assert_eq!(allocations.bytes_total, 0);
}
