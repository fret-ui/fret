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

#[test]
fn theme_scope_and_surface_appearance_snap_color_transitions_while_preserving_hover() {
    use crate::runtime::{ThemeContextId, ThemeScopeDiff};
    use fret_render::Color;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let btn = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.background = Color::WHITE;
                s.border_color = Color::from_srgb8(220, 220, 220, 255);
            }),
        )
        .unwrap();
    let scope = tree
        .mount_theme_scope(root, ThemeContextId(1), [1 << 2, 0, 0, 0])
        .unwrap();
    let _ = tree.tick_animations(0.0);

    let spec = TransitionSpec {
        duration: 0.15,
        curve: Curve::Linear,
    };
    tree.set_transitions(
        btn,
        &[
            (MotionProperty::Background, spec),
            (MotionProperty::BorderColor, spec),
            (MotionProperty::TranslateX, spec),
        ],
    );

    // Interactive hover within the SAME theme generation must transition smoothly.
    let hover_light = Color::from_srgb8(240, 240, 240, 255);
    tree.node_mut(btn)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = hover_light;
            s.border_color = Color::from_srgb8(200, 200, 200, 255);
        }))
        .unwrap();
    assert!(
        tree.has_active_animations(),
        "hover within same theme must start a transition"
    );
    assert_eq!(tree.style(btn).unwrap().background, Color::WHITE);

    // Switching @theme scope mid-hover cancels in-flight color transition and snaps new theme colors atomically.
    let dark_bg = Color::from_srgb8(16, 16, 20, 255);
    let dark_border = Color::from_srgb8(48, 48, 56, 255);
    assert!(tree.update_theme_selection(
        scope,
        ThemeContextId(2),
        [1 << 2, 0, 0, 0],
        [0; 4],
        ThemeScopeDiff::PAINT,
    ));
    tree.node_mut(btn)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = dark_bg;
            s.border_color = dark_border;
        }))
        .unwrap();
    assert_eq!(
        tree.style(btn).unwrap().background,
        dark_bg,
        "theme switch must snap bg on frame 0 without fading from light"
    );
    assert_eq!(tree.style(btn).unwrap().border_color, dark_border);
    assert!(
        !tree.has_active_animations(),
        "theme switch must leave zero active color transitions"
    );

    // After the frame settles, hover within the new dark theme transitions smoothly again.
    let _ = tree.tick_animations(0.016);
    let dark_hover = Color::from_srgb8(42, 42, 48, 255);
    tree.node_mut(btn)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = dark_hover;
            s.border_color = dark_border;
        }))
        .unwrap();
    assert!(
        tree.has_active_animations(),
        "hover within dark theme must animate smoothly"
    );
    assert_eq!(tree.style(btn).unwrap().background, dark_bg);

    // Surface appearance change snaps color transitions without suppressing spatial transitions.
    tree.note_surface_appearance_changed(root);
    assert!(
        !tree.has_active_animations(),
        "surface appearance change must cancel in-flight hover color transition"
    );
    tree.node_mut(btn)
        .unwrap()
        .set_transform(crate::Transform2d {
            translate: [24.0, 0.0],
            ..Default::default()
        })
        .unwrap();
    assert!(
        tree.has_active_animations(),
        "appearance snap must not suppress spatial translate transitions"
    );
}

#[test]
fn display_none_to_visible_and_surface_reveal_snap_without_stale_transition() {
    use crate::{PseudoState, layout::Display};
    use fret_render::Color;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let container = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.display = Display::None;
                s.background = Color::WHITE;
            }),
        )
        .unwrap();
    let child = tree
        .spawn_child(
            container,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.background = Color::WHITE;
            }),
        )
        .unwrap();
    let spec = TransitionSpec {
        duration: 0.2,
        curve: Curve::Linear,
    };
    tree.set_transitions(container, &[(MotionProperty::Background, spec)]);
    tree.set_transitions(child, &[(MotionProperty::Background, spec)]);

    // CSS Transitions Level 1 §3: revealing container from Display::None -> Flex snaps container AND restyled child.
    let dark = Color::from_srgb8(18, 18, 22, 255);
    tree.node_mut(container)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.display = Display::Flex;
            s.background = dark;
        }))
        .unwrap();
    tree.node_mut(child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = dark;
        }))
        .unwrap();
    assert_eq!(tree.style(container).unwrap().background, dark);
    assert_eq!(tree.style(child).unwrap().background, dark);
    assert!(
        !tree.has_active_animations(),
        "Display::None -> visible reveal must not transition from stale pre-hide color"
    );

    // Explicit @starting (PseudoState::STARTING) still permits reveal transitions.
    let _ = tree.tick_animations(0.016);
    tree.node_mut(container)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.display = Display::None;
            s.background = Color::WHITE;
        }))
        .unwrap();
    tree.mark_starting(container);
    assert!(tree.pseudo_state(container).contains(PseudoState::STARTING));
    tree.node_mut(container)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.display = Display::Flex;
            s.background = dark;
        }))
        .unwrap();
    assert!(
        tree.has_active_animations(),
        "@starting reveal must still allow explicit enter transition"
    );

    // Surface reveal snap settles in-flight motion and snaps restyles until frame tick.
    tree.mark_surface_reveal_snap(root);
    assert!(!tree.has_active_animations());
    tree.node_mut(child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = Color::WHITE;
        }))
        .unwrap();
    assert_eq!(tree.style(child).unwrap().background, Color::WHITE);
    assert!(!tree.has_active_animations());
    let _ = tree.tick_animations(0.016);
    tree.node_mut(child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = dark;
        }))
        .unwrap();
    assert!(
        tree.has_active_animations(),
        "after reveal frame ticks, normal transitions resume"
    );
}
