//! Regression tests for exit scheduling, curve inversion and retained node cleanup.

use crate::{
    ActionId, NodeKind, NodeStyle, UiTree,
    behaviors::{AnimationMarker, MarkerEvent},
};

use super::{Animation, Curve, KeyframeTrack, MotionProperty, TransitionSpec};

#[test]
fn transparent_exits_with_own_markers_skip_the_active_ancestor_pass() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let animation = std::sync::Arc::new(Animation {
        tracks: vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, 1.0.into()), (0.1, 0.0.into())],
            )
            .unwrap(),
        ],
        markers: vec![AnimationMarker {
            offset: 0.9,
            event: MarkerEvent::Emit(ActionId(51)),
        }],
        ..Animation::default()
    });
    let nodes: Vec<_> = (0..256)
        .map(|_| {
            let node = tree
                .spawn_child(root, NodeKind::Box, Default::default())
                .unwrap();
            tree.set_exit_animation(node, Some(animation.clone()));
            assert!(tree.start_exit(node));
            node
        })
        .collect();
    assert!(tree.tick_animations(0.25));
    assert_eq!(tree.motion.exit_ancestors.capacity(), 0);
    assert_eq!(tree.motion.exit_blockers.capacity(), 0);
    assert!(
        nodes
            .into_iter()
            .all(|id| tree.styles.flags[id].opacity == 0.0 && tree.animation_running(id))
    );
    let _ = tree.tick_animations(0.75);
    assert_eq!(tree.drain_actions().count(), 256);
}

#[test]
fn newton_and_bisection_select_the_same_dyadic_samples() {
    use super::easing::{cubic_parameter, cubic_value};

    for x1 in [-1.0_f32, 0.0, 0.0001, 0.25, 0.42, 0.9, 0.9999, 1.0, 2.0] {
        for x2 in [-1.0_f32, 0.0, 0.0001, 0.25, 0.58, 0.9, 0.9999, 1.0, 2.0] {
            let [a, b] = [x1, x2].map(|x| x.clamp(0.0, 1.0));
            for sample in 1..4096 {
                let progress = sample as f32 / 4096.0;
                let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
                for _ in 0..16 {
                    let t = lo.midpoint(hi);
                    if cubic_value(t, a, b) < progress {
                        lo = t;
                    } else {
                        hi = t;
                    }
                }
                assert_eq!(cubic_parameter(progress, x1, x2), lo.midpoint(hi));
            }
        }
    }
}

#[test]
fn finished_or_cleared_motion_does_not_retain_empty_node_records() {
    let mut tree = UiTree::new();
    let finished = tree.spawn(NodeKind::Box, NodeStyle::default());
    let cleared = tree.spawn(NodeKind::Box, NodeStyle::default());
    let animation = Animation::default();
    tree.set_animation(finished, Some(animation.clone()));
    tree.set_animation(cleared, Some(animation));
    tree.set_animation(cleared, None);
    tree.set_transitions(
        cleared,
        &[(
            MotionProperty::Opacity,
            TransitionSpec {
                duration: 0.0,
                curve: Curve::Linear,
            },
        )],
    );
    assert!(!tree.motion.nodes.contains_key(&cleared));
    assert!(!tree.motion.active.contains(&cleared));
    assert!(tree.has_active_animations());
    let _ = tree.tick_animations(1.0);
    assert!(tree.motion.nodes.is_empty());
    assert!(tree.motion.active.is_empty());
}
