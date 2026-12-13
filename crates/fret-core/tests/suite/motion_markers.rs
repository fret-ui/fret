use std::num::NonZeroU32;

use fret_core::{
    ActionId, ChangeSource, ClockDomain, CueId, CueTrigger, EventKind, HapticKind, NodeKind,
    SeatId, UiAction, UiTree,
};
use fret_core::{
    behaviors::{Animation, AnimationDirection, AnimationIterations, AnimationMarker, MarkerEvent},
    input::CueSpec,
};

const MARKERS_PER_TICK: usize = 1024;

fn cue(name: &str) -> CueSpec {
    CueSpec {
        cue: CueId(name.into()),
        haptic: HapticKind::None,
        param: None,
    }
}

#[test]
fn cues_report_real_subframe_time_for_delayed_scaled_and_reversed_playback() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, Default::default());
    tree.set_motion_clock_domain(id, ClockDomain::Sim);
    tree.set_cue_capacity(4);
    tree.set_cue(id, CueTrigger::Click, Some(cue("immediate")));
    assert!(tree.emit_cue(
        id,
        CueTrigger::Click,
        ChangeSource::Programmatic,
        SeatId::PRIMARY,
        [0.0; 2]
    ));
    assert_eq!(tree.drain_cues().next().unwrap().subframe_offset_s, 0.0);

    let animation = Animation {
        delay: 0.125,
        duration: 0.5,
        markers: vec![
            AnimationMarker {
                offset: 0.25,
                event: MarkerEvent::Cue(cue("quarter")),
            },
            AnimationMarker {
                offset: 1.0,
                event: MarkerEvent::Cue(cue("end")),
            },
        ],
        ..Animation::default()
    };
    tree.set_animation(id, Some(animation.clone()));
    assert!(tree.set_animation_playback_rate(id, None, 2.0));
    assert!(tree.tick_animations_domains(0.25, 0.0));
    assert!(tree.drain_cues().next().is_none());
    assert!(!tree.tick_animations_domains(0.25, 0.5));
    let offsets: Vec<_> = tree.drain_cues().map(|cue| cue.subframe_offset_s).collect();
    assert_eq!(offsets, [0.0625, 0.15625]);

    tree.restart_animation_track(
        id,
        None,
        animation,
        ChangeSource::Programmatic,
        SeatId::PRIMARY,
        false,
    );
    assert!(tree.seek_animation(id, None, 0.375));
    assert!(tree.set_animation_playback_rate(id, None, -2.0));
    let _ = tree.tick_animations_domains(0.125, 0.25);
    let mut cues = tree.drain_cues();
    let cue = cues.next().unwrap();
    assert_eq!(cue.cue.0.as_str(), "quarter");
    assert_eq!(cue.subframe_offset_s, 0.0625);
    assert!(cues.next().is_none());
}

#[test]
fn a_retried_cue_uses_zero_when_its_crossing_is_in_an_earlier_frame() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, Default::default());
    tree.set_cue_capacity(1);
    tree.set_animation(
        id,
        Some(Animation {
            markers: vec![
                AnimationMarker {
                    offset: 0.25,
                    event: MarkerEvent::Cue(cue("first")),
                },
                AnimationMarker {
                    offset: 0.5,
                    event: MarkerEvent::Cue(cue("second")),
                },
            ],
            ..Animation::default()
        }),
    );
    assert!(tree.tick_animations(0.75));
    assert_eq!(tree.drain_cues().next().unwrap().subframe_offset_s, 0.25);
    assert!(tree.tick_animations(0.125));
    let retried = tree.drain_cues().next().unwrap();
    assert_eq!(retried.cue.0.as_str(), "second");
    assert_eq!(retried.subframe_offset_s, 0.0);
}

#[test]
fn invalid_subframe_offsets_use_zero() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, Default::default());
    tree.set_cue_capacity(1);
    let marker = MarkerEvent::Cue(cue("marker"));
    for offset in [f32::NAN, f32::INFINITY, -0.125] {
        assert!(tree.emit_motion_marker_at(
            id,
            (ChangeSource::Programmatic, SeatId::PRIMARY),
            &marker,
            offset,
        ));
        assert_eq!(tree.drain_cues().next().unwrap().subframe_offset_s, 0.0);
    }
}

#[test]
fn reduced_motion_delivers_only_the_last_pending_terminal_crossing() {
    use AnimationDirection::*;

    for (direction, iterations, elapsed, pending) in [
        (Normal, u32::MAX, 0.25, true),
        (Reverse, 1, 0.25, false),
        (Alternate, 2, 0.75, true),
        (Alternate, 2, 1.25, false),
        (AlternateReverse, 2, 1.25, true),
    ] {
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Box, Default::default());
        let terminal = ActionId(2);
        tree.set_animation(
            id,
            Some(Animation {
                direction,
                iterations: AnimationIterations::Count(NonZeroU32::new(iterations).unwrap()),
                markers: vec![
                    AnimationMarker {
                        offset: 0.5,
                        event: MarkerEvent::Emit(ActionId(1)),
                    },
                    AnimationMarker {
                        offset: 1.0,
                        event: MarkerEvent::Emit(terminal),
                    },
                ],
                ..Animation::default()
            }),
        );
        let _ = tree.tick_animations(elapsed);
        drop(tree.drain_actions());

        tree.set_reduced_motion(true);
        let actions = tree.drain_actions().collect::<Vec<_>>();
        assert_eq!(actions.len(), usize::from(pending), "{direction:?}");
        if pending {
            assert!(matches!(actions[0], UiAction::Trigger { action, .. } if action == terminal));
        }
        assert!(!tree.animation_running(id));
    }
}

#[test]
fn a_snap_resumes_terminal_emits_in_source_order_with_the_existing_budget() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, Default::default());
    let seat = SeatId(7);
    let end = ActionId(1);
    tree.set_event_actions(id, &[(EventKind::AnimationEnd, end)]);
    tree.set_cue_capacity(1);
    let expected = (0..2 * MARKERS_PER_TICK as u32 + 2)
        .map(|index| ActionId(index + 10))
        .collect::<Vec<_>>();
    let mut markers = expected
        .iter()
        .map(|&action| AnimationMarker {
            offset: 1.0,
            event: MarkerEvent::Emit(action),
        })
        .collect::<Vec<_>>();
    markers.insert(
        MARKERS_PER_TICK,
        AnimationMarker {
            offset: 1.0,
            event: MarkerEvent::Cue(CueSpec {
                cue: CueId("terminal".into()),
                haptic: HapticKind::Light,
                param: None,
            }),
        },
    );
    tree.set_animation_for_seat(
        id,
        Some(Animation {
            markers,
            ..Animation::default()
        }),
        ChangeSource::Gamepad,
        seat,
    );
    let delivered = |tree: &mut UiTree| {
        tree.drain_actions()
            .map(|event| match event {
                UiAction::Trigger {
                    source,
                    action,
                    payload: None,
                    source_kind: ChangeSource::Gamepad,
                    seat: origin,
                    ..
                } if source == id && origin == seat => action,
                _ => panic!("unexpected action {event:?}"),
            })
            .collect::<Vec<_>>()
    };

    assert!(tree.tick_animations(1.0));
    assert_eq!(delivered(&mut tree), expected[..MARKERS_PER_TICK]);

    tree.set_reduced_motion(true);
    let delivered_before_resume = 2 * MARKERS_PER_TICK - 1;
    assert_eq!(
        delivered(&mut tree),
        expected[MARKERS_PER_TICK..delivered_before_resume]
    );
    assert!(tree.has_active_animations());

    tree.set_reduced_motion(false);
    assert!(
        delivered(&mut tree)
            .into_iter()
            .eq(expected[delivered_before_resume..]
                .iter()
                .copied()
                .chain([end]))
    );
    assert!(tree.drain_cues().next().is_none());
    assert!(!tree.animation_running(id));
}

#[test]
fn retiring_an_occupant_discards_queued_and_pending_snap_emits() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, Default::default());
    tree.set_reduced_motion(true);
    tree.set_animation(
        id,
        Some(Animation {
            markers: vec![
                AnimationMarker {
                    offset: 1.0,
                    event: MarkerEvent::Emit(ActionId(1)),
                };
                MARKERS_PER_TICK + 1
            ],
            ..Animation::default()
        }),
    );
    assert_eq!(tree.pending_actions().len(), MARKERS_PER_TICK);
    assert!(tree.animation_running(id));

    assert!(tree.retire_occupant(id).is_some());
    let _ = tree.tick_animations(0.0);
    assert!(tree.pending_actions().is_empty());
    assert!(!tree.animation_running(id));
}

#[test]
fn large_steps_through_short_infinite_timelines_keep_marker_work_bounded() {
    for dt in [5.0, 60.0] {
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Box, Default::default());
        tree.set_animation(
            id,
            Some(Animation {
                duration: 0.000001,
                iterations: AnimationIterations::Infinite,
                direction: AnimationDirection::Alternate,
                markers: vec![AnimationMarker {
                    offset: 0.0,
                    event: MarkerEvent::Emit(ActionId(7)),
                }],
                ..Animation::default()
            }),
        );
        assert_eq!(tree.drain_actions().len(), 1);
        assert!(tree.tick_animations(dt));
        assert_eq!(tree.drain_actions().len(), MARKERS_PER_TICK);
        assert!(tree.tick_animations(0.0));
        assert_eq!(tree.drain_actions().len(), MARKERS_PER_TICK);
    }
}

#[test]
fn exhausted_budget_resumes_equal_offset_markers_before_animation_end() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, Default::default());
    let (turn, end, zero) = (ActionId(1), ActionId(2), ActionId(3));
    tree.set_event_actions(id, &[(EventKind::AnimationEnd, end)]);
    let coincident: Vec<_> = (0..MARKERS_PER_TICK as u32 + 2)
        .map(|i| ActionId(i + 10))
        .collect();
    let markers = std::iter::once((0.0, zero))
        .chain(coincident.iter().map(|&action| (0.5, action)))
        .chain(std::iter::once((1.0, turn)))
        .map(|(offset, action)| AnimationMarker {
            offset,
            event: MarkerEvent::Emit(action),
        })
        .collect();
    tree.set_animation(
        id,
        Some(Animation {
            iterations: AnimationIterations::Count(NonZeroU32::new(2).unwrap()),
            direction: AnimationDirection::Alternate,
            markers,
            ..Animation::default()
        }),
    );
    assert_eq!(tree.drain_actions().len(), 1);

    let expected = coincident
        .iter()
        .copied()
        .chain([turn])
        .chain(coincident.iter().copied())
        .chain([zero, end])
        .collect::<Vec<_>>();
    for (frame, chunk) in expected.chunks(MARKERS_PER_TICK).enumerate() {
        let _ = tree.tick_animations(if frame == 0 { 2.0 } else { 0.0 });
        let actions = tree
            .drain_actions()
            .map(|action| match action {
                UiAction::Trigger { action, .. } => action,
                _ => panic!("unexpected action {action:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(actions.len(), chunk.len());
        assert_eq!(actions, chunk);
        assert_eq!(
            tree.has_active_animations(),
            (frame + 1) * MARKERS_PER_TICK < expected.len()
        );
    }
}

#[test]
fn a_full_cue_queue_defers_timeline_markers_and_their_following_actions() {
    let mut tree = UiTree::new();
    let id = tree.spawn(NodeKind::Box, Default::default());
    let seat = SeatId(1);
    let marker_action = ActionId(1);
    let end_action = ActionId(2);
    tree.set_event_actions(id, &[(EventKind::AnimationEnd, end_action)]);
    tree.set_cue_capacity(MARKERS_PER_TICK);
    tree.set_cue(
        id,
        CueTrigger::AnimationStart,
        Some(CueSpec {
            cue: CueId("start".into()),
            haptic: HapticKind::None,
            param: None,
        }),
    );
    let markers = (0..MARKERS_PER_TICK)
        .map(|index| AnimationMarker {
            offset: 0.5,
            event: MarkerEvent::Cue(CueSpec {
                cue: CueId("marker".into()),
                haptic: HapticKind::Light,
                param: Some(index as f32),
            }),
        })
        .chain([AnimationMarker {
            offset: 0.5,
            event: MarkerEvent::Emit(marker_action),
        }])
        .collect();
    tree.set_animation_for_seat(
        id,
        Some(Animation {
            markers,
            ..Animation::default()
        }),
        ChangeSource::Gamepad,
        seat,
    );

    assert!(tree.tick_animations(1.0));
    assert!(tree.has_active_animations());
    assert!(tree.pending_actions().is_empty());
    {
        let mut cues = tree.drain_cues();
        assert_eq!(cues.len(), MARKERS_PER_TICK);
        assert_eq!(cues.next().unwrap().trigger, CueTrigger::AnimationStart);
        for (index, cue) in cues.enumerate() {
            assert_eq!(cue.trigger, CueTrigger::AnimationMarker);
            assert_eq!(cue.param, Some(index as f32));
            assert_eq!(cue.seat, seat);
        }
    }

    let _ = tree.tick_animations(0.0);
    assert!(!tree.has_active_animations());
    let [cue] = tree.drain_cues().collect::<Vec<_>>().try_into().unwrap();
    assert_eq!(cue.param, Some((MARKERS_PER_TICK - 1) as f32));
    assert_eq!(cue.seat, seat);
    let actions = tree.drain_actions().map(|action| match action {
        UiAction::Trigger { action, .. } => action,
        _ => panic!("unexpected action {action:?}"),
    });
    assert!(actions.eq([marker_action, end_action]));
}

#[test]
fn a_backlogged_infinite_timeline_yields_to_later_players() {
    let mut tree = UiTree::new();
    let infinite = tree.spawn(NodeKind::Box, Default::default());
    let later = [(ActionId(2), SeatId(1)), (ActionId(3), SeatId(2))]
        .map(|(action, seat)| (tree.spawn(NodeKind::Box, Default::default()), action, seat));
    assert!(infinite < later[0].0 && later[0].0 < later[1].0);
    tree.set_animation(
        infinite,
        Some(Animation {
            duration: 0.000001,
            iterations: AnimationIterations::Infinite,
            markers: vec![AnimationMarker {
                offset: 0.5,
                event: MarkerEvent::Emit(ActionId(1)),
            }],
            ..Animation::default()
        }),
    );
    for (id, action, seat) in later {
        tree.set_animation_for_seat(
            id,
            Some(Animation {
                markers: vec![AnimationMarker {
                    offset: 1.0,
                    event: MarkerEvent::Emit(action),
                }],
                ..Animation::default()
            }),
            ChangeSource::Gamepad,
            seat,
        );
    }

    assert!(tree.tick_animations(1.0));
    assert_eq!(tree.drain_actions().len(), MARKERS_PER_TICK);
    assert!(tree.tick_animations(0.0));
    let mut actions = tree.drain_actions();
    assert_eq!(actions.len(), MARKERS_PER_TICK);
    for (id, expected, seat) in later {
        assert!(matches!(actions.next(), Some(UiAction::Trigger {
            source, action, seat: origin, ..
        }) if source == id && action == expected && origin == seat));
    }
}
