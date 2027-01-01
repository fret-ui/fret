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

    // Surface reveal snap settles stale pre-parked motion and snaps restyles until frame tick.
    let _ = tree.tick_animations(0.016);
    tree.node_mut(child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = Color::WHITE;
        }))
        .unwrap();
    assert!(tree.has_active_animations());
    let _ = tree.tick_animations(0.016);
    tree.mark_surface_reveal_snap(root);
    assert!(!tree.has_active_animations());
    tree.node_mut(child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = dark;
        }))
        .unwrap();
    assert_eq!(tree.style(child).unwrap().background, dark);
    assert!(!tree.has_active_animations());
    let _ = tree.tick_animations(0.016);
    tree.node_mut(child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = Color::WHITE;
        }))
        .unwrap();
    assert!(
        tree.has_active_animations(),
        "after reveal frame ticks, normal transitions resume"
    );
}

#[test]
fn set_control_hidden_preserves_in_flight_transition_targets_on_unhide() {
    use fret_render::Color;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let initial_bg = Color::from_srgb8(20, 40, 80, 255);
    let target_bg = Color::from_srgb8(220, 60, 100, 255);
    let node = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.background = initial_bg;
                s.opacity = 0.2;
            }),
        )
        .unwrap();
    let spec = TransitionSpec {
        duration: 0.4,
        curve: Curve::Linear,
    };
    tree.set_transitions(
        node,
        &[
            (MotionProperty::Background, spec),
            (MotionProperty::Opacity, spec),
        ],
    );
    tree.node_mut(node)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.background = target_bg;
            s.opacity = 1.0;
        }))
        .unwrap();
    // Advance mid-flight (25% through 400ms transition).
    let _ = tree.tick_animations(0.1);
    let mid_opacity = tree.style(node).unwrap().opacity;
    assert!(mid_opacity > 0.25 && mid_opacity < 0.9, "mid={mid_opacity}");

    // Hide via `set_control_hidden(true)` (partial edit carrying current sampled bg/opacity),
    // wait, then unhide: exact final target bg and opacity MUST be restored!
    tree.set_control_hidden(node, true);
    let _ = tree.tick_animations(0.5);
    tree.set_control_hidden(node, false);
    assert_eq!(
        tree.style(node).unwrap().background,
        target_bg,
        "set_control_hidden(true) must settle partial-edit transition to final target bg"
    );
    assert!(
        (tree.style(node).unwrap().opacity - 1.0).abs() < 1e-4,
        "set_control_hidden(true) must settle partial-edit transition to final target opacity, got {}",
        tree.style(node).unwrap().opacity
    );
}

#[test]
fn effective_display_mode_query_and_apply_property_reveal_snap_correctly() {
    use crate::layout::DisplayMode;
    use fret_render::Color;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let dark = Color::from_srgb8(18, 22, 30, 255);
    let spec = TransitionSpec {
        duration: 0.2,
        curve: Curve::Linear,
    };

    // 1. DisplayMode::None -> DisplayMode::Auto
    let mode_box = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.display_mode = DisplayMode::None;
                s.background = Color::WHITE;
            }),
        )
        .unwrap();
    let mode_child = tree
        .spawn_child(
            mode_box,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.background = Color::WHITE),
        )
        .unwrap();
    tree.set_transitions(mode_box, &[(MotionProperty::Background, spec)]);
    tree.set_transitions(mode_child, &[(MotionProperty::Background, spec)]);
    tree.node_mut(mode_box)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.display_mode = DisplayMode::Auto;
            s.background = dark;
        }))
        .unwrap();
    tree.node_mut(mode_child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| s.background = dark))
        .unwrap();
    assert_eq!(tree.style(mode_box).unwrap().background, dark);
    assert_eq!(tree.style(mode_child).unwrap().background, dark);
    assert!(!tree.has_active_animations());
    let _ = tree.tick_animations(0.016);

    // 2. publish_query_display(None -> Auto)
    tree.publish_query_display(mode_box, Some(DisplayMode::None));
    tree.publish_query_display(mode_box, Some(DisplayMode::Auto));
    tree.node_mut(mode_child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| s.background = Color::WHITE))
        .unwrap();
    assert_eq!(tree.style(mode_child).unwrap().background, Color::WHITE);
    assert!(!tree.has_active_animations());
    let _ = tree.tick_animations(0.016);

    // 3. NodeMut::apply_property("display", "none" -> "flex")
    assert!(
        tree.node_mut(mode_box)
            .unwrap()
            .apply_property("display", &"none".into())
    );
    assert!(
        tree.node_mut(mode_box)
            .unwrap()
            .apply_property("display", &"flex".into())
    );
    tree.node_mut(mode_child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| s.background = dark))
        .unwrap();
    assert_eq!(tree.style(mode_child).unwrap().background, dark);
    assert!(!tree.has_active_animations());
}

#[test]
fn fresh_starting_enter_transitions_survive_surface_and_subtree_reveal_snaps() {
    use crate::layout::Display;
    use fret_render::Color;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let spec = TransitionSpec {
        duration: 0.2,
        curve: Curve::Linear,
    };

    // 1. First-open popup with explicit @starting survives mark_surface_reveal_snap on same tick.
    let popup = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.opacity = 0.0),
        )
        .unwrap();
    tree.set_transitions(popup, &[(MotionProperty::Opacity, spec)]);
    tree.mark_starting(popup);
    tree.node_mut(popup)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| s.opacity = 1.0))
        .unwrap();
    tree.mark_surface_reveal_snap(root);
    assert!(
        tree.has_active_animations(),
        "fresh @starting enter transition on first-open popup must survive surface reveal snap"
    );
    let _ = tree.tick_animations(0.1);
    let mid = tree.style(popup).unwrap().opacity;
    assert!(
        mid > 0.2 && mid < 0.85,
        "popup @starting enter must interpolate live mid-transition, got {mid}"
    );
    let _ = tree.tick_animations(0.2);

    // 2. Rapid reopen: hide -> mark_starting -> show + reveal snap preserves fresh enter.
    tree.node_mut(popup)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.display = Display::None;
            s.opacity = 0.0;
        }))
        .unwrap();
    tree.mark_starting(popup);
    tree.node_mut(popup)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.display = Display::Flex;
            s.opacity = 1.0;
        }))
        .unwrap();
    tree.mark_surface_reveal_snap(root);
    assert!(tree.has_active_animations());
    let _ = tree.tick_animations(0.1);
    let reopen_mid = tree.style(popup).unwrap().opacity;
    assert!(
        reopen_mid > 0.2 && reopen_mid < 0.85,
        "rapid reopen @starting enter must interpolate live, got {reopen_mid}"
    );
    let _ = tree.tick_animations(0.2);

    // 3. Parent/child publish order: child publishes @starting enter BEFORE parent transitions
    //    Display::None -> Flex (note_subtree_reveal_snap) — child's enter transition survives!
    let parent = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.display = Display::None),
        )
        .unwrap();
    let child = tree
        .spawn_child(
            parent,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.opacity = 0.0;
                s.background = Color::WHITE;
            }),
        )
        .unwrap();
    tree.set_transitions(child, &[(MotionProperty::Opacity, spec)]);
    tree.mark_starting(child);
    tree.node_mut(child)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.opacity = 1.0;
            s.background = Color::WHITE;
        }))
        .unwrap();
    // Parent now reveals from Display::None -> Flex: must NOT kill child's fresh @starting enter!
    tree.node_mut(parent)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| s.display = Display::Flex))
        .unwrap();
    assert!(
        tree.has_active_animations(),
        "parent Display::None -> Flex reveal must preserve child's fresh @starting enter"
    );
    let _ = tree.tick_animations(0.1);
    let child_mid = tree.style(child).unwrap().opacity;
    assert!(
        child_mid > 0.2 && child_mid < 0.85,
        "child @starting enter after parent reveal must interpolate live, got {child_mid}"
    );
}

#[test]
fn unmounting_theme_scope_snaps_lexical_portal_and_reparented_slot_descendants() {
    use crate::{
        SeatId,
        behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal},
        runtime::ThemeContextId,
    };
    use fret_render::Color;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let theme_host = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let panel = tree
        .spawn_child(theme_host, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let portal = tree
        .spawn_child(
            panel,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.background = Color::WHITE),
        )
        .unwrap();
    // Reparented slot mounted outside `theme_host` physically, linked lexically via set_node_theme_parent.
    let slot_child = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.background = Color::WHITE),
        )
        .unwrap();
    assert!(tree.set_node_theme_parent(slot_child, Some(theme_host)));

    let scope = tree
        .mount_theme_scope(theme_host, ThemeContextId(1), [1 << 2, 0, 0, 0])
        .unwrap();
    let _ = scope;
    let _ = tree.tick_animations(0.016);

    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let host = tree
        .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let opening = tree
        .open_presentation(OpenPresentation::portal_panel(
            host,
            Layer::new(portal, LayerKind::Popover),
            seat,
        ))
        .unwrap();

    let spec = TransitionSpec {
        duration: 0.2,
        curve: Curve::Linear,
    };
    tree.set_transitions(portal, &[(MotionProperty::Background, spec)]);
    tree.set_transitions(slot_child, &[(MotionProperty::Background, spec)]);

    // Start in-flight hover transitions on both portal and reparented slot before unmounting theme scope.
    let hover = Color::from_srgb8(100, 120, 140, 255);
    for id in [portal, slot_child] {
        tree.node_mut(id)
            .unwrap()
            .set_style(NodeStyle::default().with(|s| s.background = hover))
            .unwrap();
    }
    assert!(tree.has_active_animations());

    // Unmounting theme scope MUST settle active appearance transitions and snap new theme writes
    // on BOTH the live portal AND the lexically-linked reparented slot!
    assert!(tree.unmount_theme_scope(theme_host));
    assert!(
        !tree.has_active_animations(),
        "unmounting theme scope must settle in-flight appearance transitions on lexical portals & slots"
    );
    let fallback_bg = Color::from_srgb8(24, 28, 36, 255);
    for id in [portal, slot_child] {
        tree.node_mut(id)
            .unwrap()
            .set_style(NodeStyle::default().with(|s| s.background = fallback_bg))
            .unwrap();
        assert_eq!(
            tree.style(id).unwrap().background,
            fallback_bg,
            "node {id:?} must snap immediately after theme scope unmount"
        );
    }
    assert!(!tree.has_active_animations());
    assert!(tree.close_presentation(opening));
}

#[test]
fn settle_active_transitions_reuses_motion_scratch_with_zero_warmed_allocations() {
    use fret_render::Color;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let spec = TransitionSpec {
        duration: 0.3,
        curve: Curve::Linear,
    };
    let mut nodes = Vec::with_capacity(16);
    for _ in 0..16 {
        let id = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.background = Color::WHITE),
            )
            .unwrap();
        tree.set_transitions(
            id,
            &[
                (MotionProperty::Background, spec),
                (MotionProperty::BorderColor, spec),
                (MotionProperty::TextColor, spec),
                (MotionProperty::Tint, spec),
                (MotionProperty::Opacity, spec),
            ],
        );
        nodes.push(id);
    }

    let start_batch = |tree: &mut UiTree, bg: Color| {
        for &id in &nodes {
            tree.node_mut(id)
                .unwrap()
                .set_style(NodeStyle::default().with(|s| {
                    s.background = bg;
                    s.border_color = bg;
                    s.text_color = bg;
                    s.tint = bg;
                    s.opacity = 0.5;
                }))
                .unwrap();
        }
    };

    // Warm the scratch buffers with 16 active nodes x 5 channels.
    start_batch(&mut tree, Color::BLACK);
    tree.note_surface_appearance_changed(root);
    let _ = tree.tick_animations(0.016);
    start_batch(&mut tree, Color::WHITE);
    tree.note_surface_appearance_changed(root);
    let _ = tree.tick_animations(0.016);

    // Now start 16 active transitions and verify `note_surface_appearance_changed` allocates 0 bytes!
    start_batch(&mut tree, Color::BLACK);
    assert!(tree.has_active_animations());
    let info = allocation_counter::measure(|| {
        tree.note_surface_appearance_changed(root);
    });
    assert_eq!(
        info.count_total, 0,
        "warmed settle_active_transitions with 16 active nodes must allocate 0 bytes: {info:?}"
    );
}

#[test]
fn parked_closed_layer_descendants_snap_on_surface_appearance_and_reveal() {
    use crate::OpenPresentation;
    use crate::behaviors::{Layer, LayerKind};
    use fret_render::Color;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let layer = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let btn = tree
        .spawn_child(layer, NodeKind::Box, NodeStyle::default())
        .unwrap();
    // Register `layer` as a closed/parked overlay (e.g. closed PopoverContent).
    let opening = tree
        .open_presentation(OpenPresentation::surface(
            root,
            Layer::new(layer, LayerKind::Popover),
        ))
        .unwrap();
    assert!(tree.close_presentation(opening));
    assert!(tree.layers().is_layer_root(layer));
    assert_eq!(tree.interaction_root(btn), layer);

    let spec = TransitionSpec {
        duration: 0.15,
        curve: Curve::Linear,
    };
    tree.set_transitions(
        btn,
        &[
            (MotionProperty::BorderColor, spec),
            (MotionProperty::Opacity, spec),
        ],
    );
    let light_border = Color::from_srgb8(228, 228, 231, 255);
    let dark_border = Color::from_srgb8(39, 39, 42, 255);
    tree.node_mut(btn)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.border_color = light_border;
            s.opacity = 1.0;
        }))
        .unwrap();
    let _ = tree.tick_animations(0.2);
    assert!(!tree.has_active_animations());

    // 1. Surface appearance change snaps border color on parked-layer descendants immediately.
    tree.with_style_reconciliation(|tree| {
        tree.note_surface_appearance_changed(root);
        tree.node_mut(btn)
            .unwrap()
            .set_style(NodeStyle::default().with(|s| {
                s.border_color = dark_border;
                s.opacity = 1.0;
            }))
            .unwrap();
    });
    assert_eq!(tree.style(btn).unwrap().border_color, dark_border);
    assert!(
        !tree.has_active_animations(),
        "appearance snap on owning surface must snap descendants inside closed layers"
    );

    // 2. Surface reveal snap snaps even non-appearance transitions (opacity) inside closed layers.
    tree.begin_style_reconciliation();
    tree.mark_surface_reveal_snap(root);
    tree.node_mut(btn)
        .unwrap()
        .set_style(NodeStyle::default().with(|s| {
            s.border_color = light_border;
            s.opacity = 0.25;
        }))
        .unwrap();
    tree.end_frame_style_reconciliation(root);
    assert_eq!(tree.style(btn).unwrap().border_color, light_border);
    assert!((tree.style(btn).unwrap().opacity - 0.25).abs() < 1e-5);
    assert!(
        !tree.has_active_animations(),
        "reveal snap on owning surface must snap descendants inside closed layers"
    );
}

#[test]
fn explicit_and_branch_exits_share_fifo_and_revoke_old_generations() {
    let mut tree = UiTree::new();
    assert!(tree.reserve_exit_snapshots(2));
    let [first, branch, third, last] =
        std::array::from_fn(|_| tree.spawn(NodeKind::Box, Default::default()));
    let child = tree
        .spawn_child(branch, NodeKind::Box, Default::default())
        .unwrap();
    let animation = std::sync::Arc::new(Animation {
        markers: vec![AnimationMarker {
            offset: 0.8,
            event: MarkerEvent::Emit(ActionId(44)),
        }],
        tracks: vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0., 1.0.into()), (1., 0.0.into())],
            )
            .unwrap(),
        ],
        ..Default::default()
    });
    tree.set_exit_animation(child, Some(animation));
    let old = tree.begin_exit_snapshot(first, 2).unwrap();
    assert!(tree.begin_pop_layout_branch_exit(branch, &[child], false));
    let active = tree.begin_exit_snapshot(third, 1).unwrap();
    assert!(tree.kind(first).is_none());
    assert!(!tree.cancel_exit_snapshot(old));
    assert!(tree.animation_running(child));
    let new = tree.begin_exit_snapshot(last, 1).unwrap();
    assert!(!tree.animation_running(child));
    assert!(!tree.is_exiting_snapshot(branch));
    assert_eq!(tree.style(child).unwrap().opacity, 0.);
    assert_eq!(tree.drain_actions().count(), 1);
    assert!(tree.cancel_exit_snapshot(active));
    assert!(tree.set_exit_snapshot_remaining_tracks(new, 0));
    tree.begin_frame();
    assert!(tree.kind(last).is_none());
    assert!(tree.kind(third).is_some());
    tree.cancel_exit(child);
    tree.cancel_exit(branch);
    assert!(tree.is_available(branch));
    let _ = tree.tick_animations(2.);
    assert_eq!(tree.drain_actions().count(), 0);
    assert!(!tree.set_exit_snapshot_remaining_tracks(new, 0));
}

#[test]
fn zero_and_reduced_exit_budgets_do_not_retain_leases() {
    for limit in [0, 1] {
        let mut tree = UiTree::new();
        assert!(tree.reserve_exit_snapshots(limit));
        let node = tree.spawn(NodeKind::Box, Default::default());
        let ticket = tree.begin_exit_snapshot(node, 1);
        assert_eq!(ticket.is_some(), limit > 0);
        tree.set_reduced_motion(true);
        assert!(tree.kind(node).is_none());
        if let Some(id) = ticket {
            assert!(!tree.cancel_exit_snapshot(id));
        }
        let next = tree.spawn(NodeKind::Box, Default::default());
        assert!(tree.begin_exit_snapshot(next, 1).is_none());
        assert!(tree.kind(next).is_none());
    }
}

#[test]
fn displaced_terminal_actions_resume_once_with_the_next_marker_budget() {
    use crate::{ChangeSource, SeatId, UiAction};
    for cancel in [false, true] {
        let mut tree = UiTree::new();
        assert!(tree.reserve_exit_snapshots(1));
        let [root, other] = std::array::from_fn(|_| tree.spawn(NodeKind::Box, Default::default()));
        tree.set_exit_animation(
            root,
            Some(std::sync::Arc::new(Animation {
                duration: 1.0,
                markers: (1..=3)
                    .map(|n| AnimationMarker {
                        offset: 1.,
                        event: MarkerEvent::Emit(ActionId(n)),
                    })
                    .collect(),
                ..Default::default()
            })),
        );
        let _ = tree.catch_up_animations(0., 0.);
        assert!(tree.start_branch_exit(root));
        for _ in 0..1023 {
            assert!(tree.emit_motion_marker(
                other,
                (ChangeSource::Programmatic, SeatId::PRIMARY),
                &MarkerEvent::Emit(ActionId(99))
            ));
        }
        assert_eq!(tree.drain_actions().count(), 1023);
        assert!(tree.begin_exit_snapshot(other, 1).is_some());
        assert!(tree.exit_awaiting_reap(root));
        assert!(!tree.animation_running(root));
        let drain = |tree: &mut UiTree| {
            tree.drain_actions()
                .filter_map(|a| match a {
                    UiAction::Trigger { action, .. } => Some(action),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(drain(&mut tree), [ActionId(1)]);
        if cancel {
            tree.cancel_exit(root);
        }
        let _ = tree.tick_animations(0.0);
        assert!(drain(&mut tree).is_empty());
        let _ = tree.tick_animations(0.0);
        assert_eq!(
            drain(&mut tree),
            if cancel {
                vec![]
            } else {
                vec![ActionId(2), ActionId(3)]
            }
        );
        let _ = tree.tick_animations(2.0);
        assert!(drain(&mut tree).is_empty());
    }
}

#[test]
fn forced_exit_settles_underlying_transition_and_removes_absent_shadow() {
    use crate::UiValue;
    let mut tree = UiTree::new();
    assert!(tree.reserve_exit_snapshots(1));
    let [node, other] = std::array::from_fn(|_| tree.spawn(NodeKind::Box, Default::default()));
    assert!(
        tree.node_mut(node)
            .unwrap()
            .apply_property("box-shadow", &UiValue::Str("0 6px 8px #00000080".into()))
    );
    let spec = TransitionSpec {
        duration: 1.0,
        curve: Curve::Linear,
    };
    tree.set_transitions(
        node,
        &[
            (MotionProperty::Opacity, spec),
            (MotionProperty::ShadowOffsetY, spec),
        ],
    );
    tree.set_exit_animation(
        node,
        Some(std::sync::Arc::new(Animation {
            duration: 1.,
            tracks: vec![
                KeyframeTrack::new(
                    MotionProperty::Opacity,
                    vec![(0., 1.0.into()), (1., 0.0.into())],
                )
                .unwrap(),
            ],
            ..Default::default()
        })),
    );
    tree.node_mut(node)
        .unwrap()
        .edit_style(|s| s.opacity = 0.6)
        .unwrap();
    assert!(
        tree.node_mut(node)
            .unwrap()
            .apply_property("box-shadow", &UiValue::Str("none".into()))
    );
    assert!(tree.start_branch_exit(node));
    let _ = tree.tick_animations(0.2);
    assert!(tree.begin_exit_snapshot(other, 1).is_some());
    assert!(
        tree.style(node)
            .unwrap()
            .decoration
            .is_none_or(|d| d.shadows.is_empty())
    );
    tree.cancel_exit(node);
    let _ = tree.tick_animations(2.0);
    assert!((tree.style(node).unwrap().opacity - 0.6).abs() < 0.001);
    assert!(!tree.animation_running(node));
}
