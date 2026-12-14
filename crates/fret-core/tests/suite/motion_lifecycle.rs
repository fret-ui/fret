use fret_core::behaviors::{
    Animation, AnimationFill, AnimationMarker, Curve, KeyframeTrack, Layer, LayerKind, MarkerEvent,
    MotionProperty, PlacementTarget, SpringState, TransitionSpec,
};
use fret_core::input::CueSpec;
use fret_core::layout::{LayoutPass, ViewportMetrics};
use fret_core::{
    ActionId, ChangeSource, ClockDomain, CueId, CueTrigger, EventKind, HapticKind, NodeId,
    NodeKind, NodeStyle, SeatId, UiAction, UiTree, UiValue, ValueSmoother,
};

fn slide() -> Animation {
    Animation {
        tracks: vec![
            KeyframeTrack::new(
                MotionProperty::TranslateX,
                vec![(0.0, UiValue::F64(0.0)), (1.0, UiValue::F64(16.0))],
            )
            .unwrap(),
        ],
        ..Animation::default()
    }
}

fn transition_opacity(tree: &mut UiTree, id: NodeId, opacity: f32) {
    tree.set_transitions(
        id,
        &[(
            MotionProperty::Opacity,
            TransitionSpec {
                duration: 1.0,
                curve: Curve::Linear,
            },
        )],
    );
    tree.node_mut(id).unwrap().set_opacity(opacity).unwrap();
}

fn triggers(tree: &mut UiTree) -> Vec<ActionId> {
    tree.drain_actions()
        .map(|action| match action {
            UiAction::Trigger { action, .. } => action,
            _ => panic!("unexpected action {action:?}"),
        })
        .collect()
}

#[test]
fn keyframe_spring_uses_elapsed_seconds() {
    for duration in [0.25, 2.0] {
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_animation(
            id,
            Some(Animation {
                duration,
                curve: Curve::Spring {
                    response: 0.5,
                    damping: 0.65,
                },
                ..slide()
            }),
        );
        assert!(tree.tick_animations(duration * 0.25));
        let mut expected = SpringState::new(0.0, 1.0);
        expected.advance(duration * 0.25, 0.5, 0.65);
        let actual = tree.motion_sample(id, MotionProperty::TranslateX).unwrap()[0];
        assert_eq!(actual, expected.pos * 16.0, "duration={duration}");
    }
}

#[test]
fn stops_override_only_their_outgoing_segment_and_use_its_seconds() {
    let curve = Curve::Spring {
        response: 0.5,
        damping: 0.65,
    };
    let timing = TransitionSpec {
        duration: 0.5,
        curve: Curve::Linear,
    };
    let track = KeyframeTrack::new(
        MotionProperty::TranslateX,
        vec![(0.0, 0.0.into()), (0.5, 8.0.into()), (1.0, 16.0.into())],
    )
    .unwrap()
    .with_stop_curve(0.0, curve)
    .unwrap();
    let mut spring = SpringState::new(0.0, 1.0);
    spring.advance(0.125, 0.5, 0.65);
    assert_eq!(track.sample_at(0.25, timing).unwrap()[0], spring.pos * 8.0);
    assert_eq!(track.sample_at(0.5, timing).unwrap()[0], 8.0);
    assert_eq!(track.sample_at(0.75, timing).unwrap()[0], 12.0);
}

#[test]
fn frame_epochs_deduplicate_both_clocks_and_legacy_ticks_step_both() {
    let mut tree = UiTree::new();
    let real = tree.spawn(NodeKind::Box, NodeStyle::default());
    let sim = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_motion_clock_domain(sim, ClockDomain::Sim);
    for id in [real, sim] {
        assert_eq!(
            tree.motion_sample(id, MotionProperty::Opacity).unwrap()[0],
            1.0
        );
        transition_opacity(&mut tree, id, 0.0);
    }
    assert!(tree.tick_animations_domains_for_frame(4, 0.25, 0.0));
    assert!(tree.tick_animations_domains_for_frame(4, 0.5, 0.5));
    assert!(tree.tick_animations_domains_for_frame(3, 0.5, 0.5));
    assert_eq!(
        tree.motion_sample(real, MotionProperty::Opacity).unwrap()[0],
        0.75
    );
    assert_eq!(
        tree.motion_sample(sim, MotionProperty::Opacity).unwrap()[0],
        1.0
    );
    assert!(tree.tick_animations(0.25));
    assert_eq!(
        tree.motion_sample(real, MotionProperty::Opacity).unwrap()[0],
        0.5
    );
    assert_eq!(
        tree.motion_sample(sim, MotionProperty::Opacity).unwrap()[0],
        0.75
    );
}

#[test]
fn large_steps_settle_finite_timelines_and_springs_at_the_exact_target() {
    for dt in [5.0, 60.0] {
        let mut tree = UiTree::new();
        let finite = tree.spawn(NodeKind::Box, NodeStyle::default());
        let spring = tree.spawn(NodeKind::Box, NodeStyle::default());
        let (terminal, animation_end, transition_end) = (ActionId(1), ActionId(2), ActionId(3));
        tree.set_event_actions(finite, &[(EventKind::AnimationEnd, animation_end)]);
        tree.set_event_actions(spring, &[(EventKind::TransitionEnd, transition_end)]);
        tree.set_animation(
            finite,
            Some(Animation {
                fill: AnimationFill::Forwards,
                markers: vec![AnimationMarker {
                    offset: 1.0,
                    event: MarkerEvent::Emit(terminal),
                }],
                ..slide()
            }),
        );
        tree.set_transitions(
            spring,
            &[(
                MotionProperty::Opacity,
                TransitionSpec {
                    duration: 0.25,
                    curve: Curve::Spring {
                        response: 0.25,
                        damping: 0.7,
                    },
                },
            )],
        );
        tree.node_mut(spring).unwrap().set_opacity(0.25).unwrap();

        let _ = tree.tick_animations(dt);
        let actions = triggers(&mut tree);
        assert_eq!(actions.len(), 3, "dt={dt}");
        assert!(actions.contains(&transition_end));
        assert!(
            actions
                .iter()
                .copied()
                .filter(|&a| a != transition_end)
                .eq([terminal, animation_end])
        );
        assert_eq!(
            tree.motion_sample(finite, MotionProperty::TranslateX)
                .unwrap()[0],
            16.0
        );
        assert_eq!(tree.style(spring).unwrap().opacity, 0.25);
        assert!(!tree.has_active_animations());
        let _ = tree.tick_animations(dt);
        assert!(triggers(&mut tree).is_empty());
    }
}

#[test]
fn recycling_retires_ordinary_timelines_markers_and_transitions() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut animation = slide();
    let marker = ActionId(3);
    animation.markers.push(AnimationMarker {
        offset: 0.75,
        event: MarkerEvent::Emit(marker),
    });
    tree.set_event_actions(
        id,
        &[
            (EventKind::AnimationEnd, ActionId(1)),
            (EventKind::TransitionEnd, ActionId(2)),
        ],
    );
    tree.set_animation(id, Some(animation.clone()));
    transition_opacity(&mut tree, id, 0.5);
    assert!(tree.tick_animations(0.25));
    assert_eq!(tree.style(id).unwrap().opacity, 0.875);
    assert_eq!(
        tree.motion_sample(id, MotionProperty::TranslateX).unwrap()[0],
        4.0
    );
    assert!(triggers(&mut tree).is_empty());

    let old = tree.occupant_id(id).unwrap();
    assert!(tree.retire_occupant(id).is_some());
    assert!(!old.is_live_in(&tree));
    let (animation_end, transition_end) = (ActionId(4), ActionId(5));
    tree.set_event_actions(
        id,
        &[
            (EventKind::AnimationEnd, animation_end),
            (EventKind::TransitionEnd, transition_end),
        ],
    );
    assert!(!tree.animation_running(id));
    assert_eq!(tree.style(id).unwrap().opacity, 0.5);
    assert_eq!(
        tree.motion_sample(id, MotionProperty::TranslateX).unwrap()[0],
        0.0
    );
    let _ = tree.tick_animations(1.0);
    assert!(triggers(&mut tree).is_empty());

    tree.set_animation(id, Some(animation));
    tree.node_mut(id).unwrap().set_opacity(1.0).unwrap();
    assert!(tree.tick_animations(1.0));
    assert_eq!(triggers(&mut tree), [transition_end, marker, animation_end]);
}

#[test]
fn presence_exit_retains_its_epoch_and_samples_across_retirement() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, NodeStyle::default());
    let (animation_end, transition_end) = (ActionId(1), ActionId(2));
    tree.set_event_actions(
        id,
        &[
            (EventKind::AnimationEnd, animation_end),
            (EventKind::TransitionEnd, transition_end),
        ],
    );
    tree.set_exit_transition(id, true);
    tree.set_exit_animation(id, Some(slide().into()));
    assert!(tree.start_branch_exit(id));
    let exit = tree.transition_epoch(id).unwrap();
    transition_opacity(&mut tree, id, 0.0);
    tree.finish_exit_transition(id);
    assert!(tree.tick_animations(0.25));
    let opacity = tree.style(id).unwrap().opacity;
    assert_eq!(opacity, 0.75);
    assert!(tree.retire_occupant(id).is_some());
    assert_eq!(tree.transition_epoch(id), Some(exit));
    assert_eq!(tree.style(id).unwrap().opacity, opacity);
    assert!(tree.animation_running(id));
    assert!(triggers(&mut tree).is_empty());

    assert!(tree.tick_animations(0.75));
    assert_eq!(tree.finish_branch_exit(id), Some(exit));
    assert_eq!(triggers(&mut tree), [transition_end, animation_end]);
}

#[test]
fn reduced_motion_does_not_emit_terminal_markers_when_rewinding() {
    let end = ActionId(2);
    for (exit, expected) in [(false, Some(end)), (true, None)] {
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut animation = slide();
        animation.markers.push(AnimationMarker {
            offset: 1.0,
            event: MarkerEvent::Emit(ActionId(1)),
        });
        tree.set_event_actions(id, &[(EventKind::AnimationEnd, end)]);
        if exit {
            tree.set_exit_animation(id, Some(animation.into()));
            assert!(tree.start_exit(id));
        } else {
            tree.set_animation(id, Some(animation));
        }
        assert!(tree.tick_animations(0.5));
        assert!(triggers(&mut tree).is_empty());
        if exit {
            tree.cancel_exit(id);
        } else {
            assert!(tree.set_animation_playback_rate(id, None, -1.0));
        }

        tree.set_reduced_motion(true);
        assert!(triggers(&mut tree).into_iter().eq(expected));
        assert!(!tree.animation_running(id));
    }
}

#[test]
fn retirement_leaves_frozen_presence_paint_in_place() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.set_animation(id, Some(slide()));
    transition_opacity(&mut tree, id, 0.0);
    assert!(tree.tick_animations(0.25));
    tree.freeze_motion_samples(id);
    assert!(tree.retire_occupant(id).is_some());
    let _ = tree.tick_animations(1.0);
    assert_eq!(tree.style(id).unwrap().opacity, 0.75);
    assert_eq!(
        tree.motion_sample(id, MotionProperty::TranslateX).unwrap()[0],
        4.0
    );
    assert!(!tree.animation_running(id));
}

#[test]
fn closing_a_placed_menu_cancels_its_entrance_and_rearms_it_for_reopen() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let popup = tree
        .spawn_child(surface, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let layer = Layer::new(popup, LayerKind::Menu).with(|layer| {
        layer.placement_target = Some(PlacementTarget::ViewportCenter);
    });
    let (start, cancel, marker, end) = (ActionId(1), ActionId(2), ActionId(3), ActionId(4));
    tree.set_event_actions(
        popup,
        &[
            (EventKind::AnimationStart, start),
            (EventKind::AnimationCancel, cancel),
            (EventKind::AnimationEnd, end),
        ],
    );
    tree.set_cue_capacity(4);
    tree.set_cue(
        popup,
        CueTrigger::AnimationCancel,
        Some(CueSpec {
            cue: CueId("menu/cancel".into()),
            haptic: HapticKind::Light,
            param: None,
        }),
    );
    tree.park_layer(popup).unwrap();
    tree.defer_animation(
        popup,
        Animation {
            markers: vec![AnimationMarker {
                offset: 0.75,
                event: MarkerEvent::Emit(marker),
            }],
            ..Animation::default()
        },
        ChangeSource::Gamepad,
        SeatId(1),
    );
    let actions = |tree: &mut UiTree| {
        let surface = tree.surface_origin(surface);
        tree.drain_actions()
            .map(|action| match action {
                UiAction::Trigger {
                    action,
                    source,
                    source_kind: ChangeSource::Gamepad,
                    seat,
                    surface: owner,
                    ..
                } if source == popup && owner == surface => (action, seat),
                _ => panic!("unexpected action {action:?}"),
            })
            .collect::<Vec<_>>()
    };
    let viewport = ViewportMetrics::new([240.0, 100.0]);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    assert!(tree.close_layer(popup));
    assert!(actions(&mut tree).is_empty());
    assert_eq!(tree.drain_cues().len(), 0);

    tree.set_deferred_animation_origin(popup, ChangeSource::Gamepad, SeatId(1));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    assert!(actions(&mut tree).is_empty());
    tree.layout(LayoutPass::new(viewport));
    assert_eq!(actions(&mut tree), [(start, SeatId(1))]);
    assert!(tree.tick_animations(0.25));
    assert!(tree.close_layer(popup));
    assert!(!tree.animation_running(popup));
    assert_eq!(actions(&mut tree), [(cancel, SeatId(1))]);
    let [cue] = tree.drain_cues().collect::<Vec<_>>().try_into().unwrap();
    assert_eq!(cue.source, popup);
    assert_eq!(cue.trigger, CueTrigger::AnimationCancel);
    assert_eq!(cue.source_kind, ChangeSource::Gamepad);
    assert_eq!(cue.seat, SeatId(1));
    let _ = tree.tick_animations(1.0);
    assert!(actions(&mut tree).is_empty());

    for seat in [SeatId(2), SeatId(3)] {
        tree.set_deferred_animation_origin(popup, ChangeSource::Gamepad, seat);
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface, layer,
        ))
        .unwrap();
        assert!(actions(&mut tree).is_empty());
        tree.layout(LayoutPass::new(viewport));
        assert_eq!(actions(&mut tree), [(start, seat)]);
        let _ = tree.tick_animations(1.0);
        assert_eq!(actions(&mut tree), [(marker, seat), (end, seat)]);
        assert!(tree.close_layer(popup));
        assert!(actions(&mut tree).is_empty());
    }
}

#[test]
fn backwards_fill_entrance_does_not_clobber_mid_exit_reversal_before_placement() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let popup = tree
        .spawn_child(surface, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let layer = Layer::new(popup, LayerKind::Menu).with(|layer| {
        layer.placement_target = Some(PlacementTarget::ViewportCenter);
    });
    let enter = Animation {
        duration: 0.4,
        fill: AnimationFill::Backwards,
        tracks: vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, UiValue::F64(0.0)), (1.0, UiValue::F64(1.0))],
            )
            .unwrap(),
        ],
        ..Animation::default()
    };
    let exit = Animation {
        duration: 0.4,
        tracks: vec![
            KeyframeTrack::new(
                MotionProperty::Opacity,
                vec![(0.0, UiValue::F64(1.0)), (1.0, UiValue::F64(0.0))],
            )
            .unwrap(),
        ],
        ..Animation::default()
    };
    tree.park_layer(popup).unwrap();
    tree.defer_animation(popup, enter, ChangeSource::Programmatic, SeatId(0));
    tree.set_exit_animation(popup, Some(exit.into()));

    let viewport = ViewportMetrics::new([240.0, 120.0]);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    tree.layout(LayoutPass::new(viewport));
    let _ = tree.tick_animations(0.4);
    assert!((tree.style(popup).unwrap().opacity - 1.0).abs() < 1e-4);

    assert!(tree.start_exit(popup));
    assert!(tree.tick_animations(0.2));
    let mid_exit = tree.style(popup).unwrap().opacity;
    assert!(
        (mid_exit - 0.5).abs() < 0.05,
        "expected mid-exit opacity ~0.5, got {mid_exit}"
    );

    // Cancelling the exit arms deferred entrance with resume=true.
    // Backwards fill must not snap opacity back to 0.0 before placement starts the entrance.
    tree.cancel_exit(popup);
    let pre_placement = tree.style(popup).unwrap().opacity;
    assert!(
        (pre_placement - mid_exit).abs() < 1e-3,
        "backwards fill clobbered mid-exit opacity: {mid_exit} -> {pre_placement}"
    );

    tree.start_deferred_animation(popup);
    let after_start = tree.style(popup).unwrap().opacity;
    assert!(
        after_start >= mid_exit - 1e-3,
        "resumed entrance dipped below mid-exit opacity: {mid_exit} -> {after_start}"
    );
    assert!(tree.tick_animations(0.2));
    let resumed = tree.style(popup).unwrap().opacity;
    assert!(
        resumed > mid_exit && resumed <= 1.0,
        "resumed entrance failed to advance toward 1.0: mid={mid_exit}, resumed={resumed}"
    );
}

#[test]
fn smoother_retargets_without_discarding_momentum() {
    let mut smoother = ValueSmoother::new(0.0, 1.0);
    assert!(smoother.retarget(100.0));
    let value = smoother.advance(0.125);
    let velocity = smoother.velocity();
    assert!(value > 0.0 && velocity > 0.0);

    assert!(smoother.retarget(-25.0));
    assert!(!smoother.retarget(f32::NAN));
    assert_eq!(smoother.advance(0.0), value);
    assert_eq!(smoother.velocity(), velocity);
    assert!(smoother.advance(0.001) > value);
    assert_eq!(smoother.advance(4.0), -25.0);
    assert_eq!(smoother.velocity(), 0.0);
    assert!(!smoother.is_active());
}

#[test]
fn smoother_retargets_without_allocating() {
    let mut smoother = ValueSmoother::new(20.0, 0.2);
    let allocations = allocation_counter::measure(|| {
        for _ in 0..256 {
            for target in [50.0, -15.0] {
                assert!(smoother.retarget(target));
                std::hint::black_box(smoother.advance(1.0 / 240.0));
            }
        }
    });
    assert_eq!(allocations.bytes_total, 0);
}

#[test]
fn recycled_slot_cannot_complete_an_earlier_flip() {
    use fret_core::WakeDemand;
    use fret_core::layout::Length;
    use fret_render::Rect;

    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, Default::default());
    let unused = tree.spawn(NodeKind::Box, Default::default());
    let row = tree
        .spawn_child(
            surface,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(24.0);
                style.height = Length::Px(24.0);
            }),
        )
        .unwrap();
    let original = tree.occupant_id(row).unwrap();
    let layout = |tree: &mut UiTree| tree.layout(LayoutPass::new(ViewportMetrics::new([120.0; 2])));
    let move_row = |tree: &mut UiTree, x| {
        tree.node_mut(row)
            .unwrap()
            .edit_style(|style| style.inset.start = Length::Px(x))
            .unwrap();
        layout(tree);
        assert_eq!(tree.local_bounds(row), Some(Rect::new(x, 0.0, 24.0, 24.0)));
    };
    layout(&mut tree);
    tree.set_event_actions(row, &[(EventKind::TransitionEnd, ActionId(7))]);
    tree.set_layout_transition(
        row,
        Some(TransitionSpec {
            duration: 0.5,
            curve: Curve::Linear,
        }),
    );
    move_row(&mut tree, 30.0);
    assert!(tree.tick_animations(0.125));
    assert_eq!(
        tree.surface_wake_demand(surface, 0).demand,
        WakeDemand::ContinuousFrame
    );
    assert_eq!(
        tree.surface_wake_demand(unused, 0).demand,
        WakeDemand::Parked
    );

    let middle = tree.retire_occupant(row).unwrap();
    let current = tree.retire_occupant(row).unwrap();
    assert!(current.get() > middle.get() && middle.get() > original.epoch.get());
    assert!(!original.is_live_in(&tree));
    assert!(tree.flip_state(row).is_none());
    assert_eq!(
        tree.surface_wake_demand(surface, 0).demand,
        WakeDemand::Parked
    );
    assert!(!tree.tick_animations(0.5));
    assert!(tree.pending_actions().is_empty());

    move_row(&mut tree, 0.0);
    assert!(tree.tick_animations(0.5));
    assert!(
        matches!(tree.pending_actions(), [UiAction::Trigger { source, action: ActionId(7), .. }] if *source == row)
    );
}
