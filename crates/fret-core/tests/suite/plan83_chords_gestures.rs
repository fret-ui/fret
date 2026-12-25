use std::{sync::Arc, time::Duration};

use allocation_counter::measure;
use fret_core::{
    ActionId, AxisLockConfig, ChangeSource, ChordFeedback, ChordMissPolicy, ChordPolicy,
    CommandDescriptor, ContextKey, ContextSlotValue, EventKind, FocusMode, InputDeviceId,
    InputEvent, InputRoutingVerdict, KeyBinding, KeyChord, KeyCode, KeyStroke, LockedAxis,
    Modifiers, NodeId, NodeKind, NodeStyle, PINCH_WHEEL_RATIO, PhysicalKey, PhysicalSequenceId,
    PinchAngleUnwrapper, PinchAxis, PointerId, ScrollInputKind, ScrollPhase, ScrollSample,
    ScrollSourceId, SeatId, ShortcutCatalog, ShortcutConflictKind, ShortcutPlatform,
    ShortcutStroke, UiAction, UiTree, UiValue, WakeDemand, WheelDeltaUnit, WheelInertiaTracker,
    WheelNormalizationConfig, WhenExpr, WhenOperand,
    behaviors::{Layer, LayerKind, OpenPresentation},
    classify_wheel_input, cursor_anchored_zoom,
    input::{PointerDispatchOptions, PointerPhase},
    layout::{Display, FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    normalize_wheel_delta, pinch_magnification_factor, restrict_to_locked_axis, select_locked_axis,
    select_pinch_axis, wheel_pinch_magnification_factor,
};

fn character(ch: &str) -> KeyCode {
    KeyCode::Character(ch.into())
}

fn ctrl_stroke(ch: &str) -> KeyStroke {
    KeyStroke::logical(
        character(ch),
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
    )
}

fn ctrl_chord(keys: &[&str]) -> KeyChord {
    KeyChord::new(keys.iter().map(|ch| ShortcutStroke::from(ctrl_stroke(ch)))).unwrap()
}

fn setup_surface() -> (UiTree, NodeId, NodeId) {
    let mut tree = UiTree::new();
    tree.set_shortcut_platform(ShortcutPlatform::Control);
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let focus = tree
        .spawn_child(
            surface,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.set_focus(Some(focus));
    (tree, surface, focus)
}

fn fired_actions(tree: &mut UiTree) -> Vec<ActionId> {
    tree.drain_actions()
        .filter_map(|action| match action {
            UiAction::Trigger { action, .. } => Some(action),
            _ => None,
        })
        .collect()
}

#[test]
fn chord_consume_and_report_blocks_fallthrough_and_formats_zero_alloc_status() {
    let (mut tree, surface, focus) = setup_surface();
    let [chord_save, standalone_x, raw_keydown] = [ActionId(1), ActionId(2), ActionId(3)];
    tree.commands_mut()
        .register(CommandDescriptor::new(chord_save, "Save chord"));
    tree.commands_mut()
        .register(CommandDescriptor::new(standalone_x, "Standalone X"));
    tree.set_event_actions(focus, &[(EventKind::KeyDown, raw_keydown)]);
    assert!(tree.install_keymap(
        surface,
        vec![
            KeyBinding::new(ctrl_chord(&["k", "s"]), chord_save),
            KeyBinding::new(ctrl_chord(&["x"]), standalone_x),
        ]
    ));

    tree.sample_keymap_time(1_000_000_000);
    let rev0 = tree.pending_chord_revision();

    // First stroke arms prefix and publishes OneShotDeadline wake demand (at t + 1s).
    let first = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("k"),
            repeat: false,
        },
        Default::default(),
    );
    assert!(first.consumed);
    assert!(tree.pending_chord_revision() > rev0);
    tree.admit_anim_frame_requests(surface);
    assert_eq!(
        tree.surface_wake_demand(surface, 1_000_000_000).demand,
        WakeDemand::OneShotDeadline {
            deadline_ns: 2_000_000_000,
        }
    );
    let mut status = String::with_capacity(64);
    assert!(tree.write_chord_status(
        surface,
        SeatId::PRIMARY,
        ShortcutPlatform::Control,
        &mut status
    ));
    assert_eq!(status, "Ctrl+K ...");

    // Unmatched second stroke (Ctrl+X) MUST be consumed under default ConsumeAndReport,
    // must NOT fire standalone_x or raw_keydown, and must publish Unbound feedback.
    let miss = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("x"),
            repeat: false,
        },
        Default::default(),
    );
    assert!(miss.consumed);
    assert!(fired_actions(&mut tree).is_empty());
    assert!(tree.pending_key_chord().is_none());
    tree.admit_anim_frame_requests(surface);
    assert_eq!(
        tree.surface_wake_demand(surface, 1_000_000_000).demand,
        WakeDemand::Parked
    );

    assert!(matches!(
        tree.pending_chord_feedback(surface, SeatId::PRIMARY),
        Some(ChordFeedback::Unbound { prefix, second })
            if prefix.len() == 1 && second.matches_event(&ctrl_stroke("x"))
    ));
    let query_allocs = measure(|| {
        let _rev = tree.pending_chord_revision();
        let _fb = tree.pending_chord_feedback(surface, SeatId::PRIMARY);
        assert!(tree.write_chord_status(
            surface,
            SeatId::PRIMARY,
            ShortcutPlatform::Control,
            &mut status
        ));
    });
    assert_eq!(
        query_allocs.bytes_total, 0,
        "status query must allocate 0 B: {query_allocs:?}"
    );
    assert_eq!(status, "(Ctrl+K, Ctrl+X) is not a command");

    // Clear feedback explicitly.
    assert!(tree.clear_chord_feedback(surface, SeatId::PRIMARY));
    assert!(
        tree.pending_chord_feedback(surface, SeatId::PRIMARY)
            .is_none()
    );
}

#[test]
fn chord_flush_fallback_then_consume_fires_shorter_binding_without_leaking_second_stroke() {
    let (mut tree, surface, focus) = setup_surface();
    let mut policy = ChordPolicy::default();
    policy.miss_policy = ChordMissPolicy::FlushFallbackThenConsume;
    policy.prefix_timeout = Duration::from_millis(1500);
    policy.fallback_timeout = Duration::from_millis(500);
    tree.set_chord_policy(policy);
    let [short_k, long_ks, standalone_x, raw_key] =
        [ActionId(1), ActionId(2), ActionId(3), ActionId(4)];
    for (id, label) in [
        (short_k, "Short K"),
        (long_ks, "Long KS"),
        (standalone_x, "Standalone X"),
    ] {
        tree.commands_mut()
            .register(CommandDescriptor::new(id, label));
    }
    tree.set_event_actions(focus, &[(EventKind::KeyDown, raw_key)]);
    assert!(tree.install_keymap(
        surface,
        vec![
            KeyBinding::new(ctrl_chord(&["k"]), short_k),
            KeyBinding::new(ctrl_chord(&["k", "s"]), long_ks),
            KeyBinding::new(ctrl_chord(&["x"]), standalone_x),
        ]
    ));

    tree.sample_keymap_time(1_000_000_000);
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    // Fallback timeout is 500ms, not 1500ms.
    assert_eq!(tree.key_chord_deadline(), Some(Duration::from_millis(1500)));

    // Unmatched Ctrl+X flushes short_k and consumes Ctrl+X without invoking standalone_x or raw_key.
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("x"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    assert_eq!(fired_actions(&mut tree), [short_k]);
    assert!(tree.pending_key_chord().is_none());
}

#[test]
fn capslock_and_numlock_do_not_cancel_pending_chord() {
    let (mut tree, surface, _) = setup_surface();
    let save = ActionId(10);
    tree.commands_mut()
        .register(CommandDescriptor::new(save, "Save"));
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding::new(ctrl_chord(&["k", "s"]), save)]
    ));

    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    assert!(tree.pending_key_chord().is_some());

    // Pressing CapsLock, NumLock, or raw Modifier mid-chord must leave pending chord intact.
    for lock in [KeyCode::CapsLock, KeyCode::NumLock, KeyCode::Modifier] {
        let _ = tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(lock, Modifiers::default()),
                repeat: false,
            },
            Default::default(),
        );
        assert!(
            tree.pending_key_chord().is_some(),
            "lock/modifier key must not cancel pending chord"
        );
    }

    // Completing second stroke succeeds.
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("s"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    assert_eq!(fired_actions(&mut tree), [save]);
    assert!(tree.pending_key_chord().is_none());
}

#[test]
fn chord_steady_state_label_and_feedback_are_zero_alloc_and_parked() {
    let (mut tree, surface, _) = setup_surface();
    let save = ActionId(11);
    tree.commands_mut()
        .register(CommandDescriptor::new(save, "Save"));
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding::new(ctrl_chord(&["k", "s"]), save)]
    ));
    tree.sample_keymap_time(1_000_000_000);

    let mut buf = String::with_capacity(64);
    let k = ctrl_stroke("k");
    let s = ctrl_stroke("s");

    // Warm one cycle so action queue capacity is already established.
    let _ = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: k.clone(),
            repeat: false,
        },
        Default::default(),
    );
    let _ = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: s.clone(),
            repeat: false,
        },
        Default::default(),
    );
    let _ = tree.drain_actions().count();
    tree.admit_anim_frame_requests(surface);

    // Steady-state idle tick and wake demand check must be 0 B and Parked.
    let idle = measure(|| {
        assert!(!tree.resolve_keymap_deadlines());
        assert_eq!(
            tree.surface_wake_demand(surface, 1_000_000_000).demand,
            WakeDemand::Parked
        );
        let _ = tree.pending_chord_revision();
        let _ = tree.pending_chord_feedback(surface, SeatId::PRIMARY);
    });
    assert_eq!(idle.bytes_total, 0, "idle chord check allocated: {idle:?}");

    // Writing pending label into pre-allocated buffer must be 0 B.
    let _ = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: k,
            repeat: false,
        },
        Default::default(),
    );
    let pending_query = measure(|| {
        buf.clear();
        let pending = tree.pending_key_chord().unwrap();
        pending.write_label(&mut buf, ShortcutPlatform::Control);
        assert_eq!(buf, "Ctrl+K");
    });
    assert_eq!(
        pending_query.bytes_total, 0,
        "PendingKeyChord::write_label allocated: {pending_query:?}"
    );
    let _ = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: s,
            repeat: false,
        },
        Default::default(),
    );
    tree.admit_anim_frame_requests(surface);
    assert_eq!(
        tree.surface_wake_demand(surface, 1_000_000_000).demand,
        WakeDemand::Parked
    );
}

#[test]
fn shortcut_catalog_conflicts_detailed_classifies_exact_prefix_and_builtin_shadows() {
    let (mut tree, _, _) = setup_surface();
    let [a_short, a_long, a_dup, a_copy, a_disjoint] = [
        ActionId(1),
        ActionId(2),
        ActionId(3),
        ActionId(4),
        ActionId(5),
    ];
    for (id, name) in [
        (a_short, "Short"),
        (a_long, "Long"),
        (a_dup, "Dup"),
        (a_copy, "CustomCopy"),
        (a_disjoint, "DisjointLong"),
    ] {
        tree.commands_mut()
            .register(CommandDescriptor::new(id, name));
    }

    let mode_a = tree
        .keymap_mut()
        .compile_when(&WhenExpr::Eq(
            WhenOperand::Slot(ContextKey("mode".into())),
            WhenOperand::Value(UiValue::Str("a".into())),
        ))
        .unwrap();
    let mode_b = tree
        .keymap_mut()
        .compile_when(&WhenExpr::Eq(
            WhenOperand::Slot(ContextKey("mode".into())),
            WhenOperand::Value(UiValue::Str("b".into())),
        ))
        .unwrap();

    // Exact duplicate on Ctrl+K (both in mode_a), PrefixShadow Ctrl+K vs Ctrl+K Ctrl+S,
    // Disjoint Ctrl+K Ctrl+D (mode_b) does NOT shadow mode_a, and BuiltinShadow on Ctrl+C.
    tree.keymap_mut().bind(KeyBinding {
        when: Some(mode_a),
        ..KeyBinding::new(ctrl_chord(&["k"]), a_short)
    });
    tree.keymap_mut().bind(KeyBinding {
        when: Some(mode_a),
        ..KeyBinding::new(ctrl_chord(&["k"]), a_dup)
    });
    tree.keymap_mut().bind(KeyBinding {
        when: Some(mode_a),
        ..KeyBinding::new(ctrl_chord(&["k", "s"]), a_long)
    });
    tree.keymap_mut().bind(KeyBinding {
        when: Some(mode_b),
        ..KeyBinding::new(ctrl_chord(&["k", "d"]), a_disjoint)
    });
    tree.keymap_mut().bind(KeyBinding {
        allow_in_text_input: true,
        ..KeyBinding::new(ctrl_chord(&["c"]), a_copy)
    });

    let catalog =
        ShortcutCatalog::from_sources(ShortcutPlatform::Control, tree.keymap(), tree.commands());

    // Backwards-compatible `conflicts()` only reports same-length collisions (never prefix shadows).
    let legacy = catalog.conflicts();
    assert!(
        !legacy
            .iter()
            .any(|c| c.first().action() == Some(a_short) && c.second().action() == Some(a_long)),
        "legacy conflicts() must keep ignoring prefix shadows"
    );

    let detailed = catalog.conflicts_detailed();
    assert!(
        detailed
            .iter()
            .any(|c| c.kind() == ShortcutConflictKind::ExactDuplicate
                && c.first().action() == Some(a_short)
                && c.second().action() == Some(a_dup)),
        "missing ExactDuplicate conflict"
    );
    assert!(
        detailed
            .iter()
            .any(|c| c.kind() == ShortcutConflictKind::PrefixShadow
                && c.first().action() == Some(a_short)
                && c.second().action() == Some(a_long)
                && c.shared_prefix().len() == 1),
        "missing PrefixShadow conflict"
    );
    assert!(
        detailed
            .iter()
            .any(|c| c.kind() == ShortcutConflictKind::BuiltinShadow
                && c.second().action() == Some(a_copy)),
        "missing BuiltinShadow conflict"
    );
    assert!(
        !detailed
            .iter()
            .any(|c| c.first().action() == Some(a_short) && c.second().action() == Some(a_disjoint)),
        "disjoint WhenExpr predicates must NOT report PrefixShadow"
    );
}

#[test]
fn gesture_physics_math_invariants_and_wheel_inertia_tracker() {
    // 1. AxisLockConfig: 45-degree default vs 30-degree trackpad cone vs Pen deadzone.
    let trackpad = AxisLockConfig::trackpad_scroll();
    assert_eq!(select_locked_axis([1.5, 0.2], trackpad), None); // inside 2 dp deadzone
    assert_eq!(select_locked_axis([10.0, 9.0], trackpad), None); // ~42 deg, outside 30 deg cone
    assert_eq!(
        select_locked_axis([10.0, 5.0], trackpad),
        Some(LockedAxis::Horizontal)
    );
    assert_eq!(
        select_locked_axis([4.0, 10.0], trackpad),
        Some(LockedAxis::Vertical)
    );
    assert_eq!(
        select_locked_axis([10.0, 9.0], AxisLockConfig::default()),
        Some(LockedAxis::Horizontal)
    );
    assert_eq!(
        select_locked_axis([5.0, 0.0], AxisLockConfig::for_pointer(PointerId::Pen(1))),
        None
    );
    assert_eq!(
        select_locked_axis([9.0, 0.0], AxisLockConfig::for_pointer(PointerId::Pen(1))),
        Some(LockedAxis::Horizontal)
    );
    assert_eq!(
        restrict_to_locked_axis([10.0, 4.0], Some(LockedAxis::Horizontal)),
        [10.0, 0.0]
    );
    assert_eq!(
        restrict_to_locked_axis([10.0, 4.0], Some(LockedAxis::Vertical)),
        [0.0, 4.0]
    );

    // 2. Exponential pinch_magnification_factor: exact inverse symmetry + negative-spike safety.
    for delta in [0.05, 0.25, 0.75, 1.5, 3.0] {
        let up = pinch_magnification_factor(delta);
        let down = pinch_magnification_factor(-delta);
        assert!(
            (up * down - 1.0).abs() < 1e-12,
            "delta={delta}: {up} * {down}"
        );
    }
    let neg_spike = pinch_magnification_factor(-5.0);
    assert!(neg_spike > 0.0 && (neg_spike - (-4.0_f64).exp()).abs() < 1e-12);
    assert_eq!(pinch_magnification_factor(f64::NAN), 1.0);
    assert_eq!(
        wheel_pinch_magnification_factor(-PINCH_WHEEL_RATIO, PINCH_WHEEL_RATIO),
        1.0_f64.exp()
    );

    // 3. Cursor-anchored zoom focal invariance.
    let origin = [250.0, 140.0];
    let (new_t, new_s) = cursor_anchored_zoom(origin, [30.0, -20.0], 1.5, 2.0, 0.1, 10.0);
    assert!((new_s - 3.0).abs() < 1e-12);
    let world_before = [(origin[0] - 30.0) / 1.5, (origin[1] + 20.0) / 1.5];
    let world_after = [
        (origin[0] - new_t[0]) / new_s,
        (origin[1] - new_t[1]) / new_s,
    ];
    assert!((world_before[0] - world_after[0]).abs() < 1e-12);
    assert!((world_before[1] - world_after[1]).abs() < 1e-12);

    // 4. Pinch scale-vs-angle disambiguation & ±180 deg angle unwrapper.
    assert_eq!(select_pinch_axis(0.5, 5.0), Some(PinchAxis::Scale));
    assert_eq!(select_pinch_axis(0.1, 10.0), Some(PinchAxis::Angle));
    let mut unwrapper = PinchAngleUnwrapper::default();
    assert_eq!(unwrapper.sample(170.0), 170.0);
    assert_eq!(unwrapper.sample(-175.0), 185.0);
    assert_eq!(unwrapper.sample(-160.0), 200.0);
    assert_eq!(unwrapper.sample(175.0), 175.0);

    // 5. Wheel normalization, classification & WheelInertiaTracker.
    assert_eq!(
        normalize_wheel_delta(
            [0.0, 2.0],
            WheelDeltaUnit::Line,
            WheelNormalizationConfig::desktop()
        ),
        [0.0, 48.0]
    );
    assert_eq!(
        normalize_wheel_delta(
            [0.0, 1.0],
            WheelDeltaUnit::Page,
            WheelNormalizationConfig::default()
        ),
        [0.0, 800.0]
    );
    assert_eq!(
        classify_wheel_input(
            [0.0, 1.0],
            WheelDeltaUnit::Line,
            false,
            Modifiers::default()
        ),
        ScrollInputKind::DiscreteNotch
    );
    assert_eq!(
        classify_wheel_input(
            [0.0, 0.25],
            WheelDeltaUnit::Line,
            false,
            Modifiers::default()
        ),
        ScrollInputKind::PrecisionPan
    );
    assert_eq!(
        classify_wheel_input(
            [0.0, 1.0],
            WheelDeltaUnit::Line,
            false,
            Modifiers {
                ctrl: true,
                ..Default::default()
            }
        ),
        ScrollInputKind::SyntheticPinch
    );

    let cfg = WheelNormalizationConfig::default();
    let mut tracker = WheelInertiaTracker::default();
    let (_, tail0) = tracker.record([0.0, 20.0], 0.0, Some(ScrollPhase::Started), cfg);
    assert!(!tail0);
    let (_, tail1) = tracker.record([0.0, 16.0], 0.016, Some(ScrollPhase::Moved), cfg);
    assert!(!tail1);
    let (_, tail2) = tracker.record([0.0, 12.0], 0.032, Some(ScrollPhase::Moved), cfg);
    assert!(!tail2);
    let (vel3, tail3) = tracker.record([0.0, 8.0], 0.048, Some(ScrollPhase::Moved), cfg);
    assert!(
        tail3,
        "3 consecutive decaying samples should flag momentum tail"
    );
    assert!(vel3[1] > 0.0);
}

#[test]
fn pinch_session_locks_target_across_sibling_drift_with_zero_alloc_moves() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(400.0);
            s.height = Length::Px(200.0);
            s.flex_direction = FlexDirection::Row;
        }),
    );
    let pane_a = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(200.0);
            }),
        )
        .unwrap();
    let pane_b = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(200.0);
            }),
        )
        .unwrap();
    tree.set_event_actions(pane_a, &[(EventKind::Pinch, ActionId(1))]);
    tree.set_event_actions(pane_b, &[(EventKind::Pinch, ActionId(2))]);
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 200.0])));

    // Start pinch over pane_a.
    let start = tree.dispatch(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    assert!(start.consumed && start.target == Some(pane_a));
    assert_eq!(
        tree.active_pinch_target(root, InputDeviceId::DEFAULT, PointerId::Mouse),
        Some(pane_a)
    );
    assert_eq!(fired_actions(&mut tree), [ActionId(1)]);

    // Move cursor over pane_b while pinching: target MUST remain locked to pane_a with 0 B alloc!
    let moved_alloc = measure(|| {
        let moved = tree.dispatch(
            root,
            PointerPhase::Pinch(0.2, ScrollPhase::Moved).at(PointerId::Mouse, [300.0, 100.0]),
            Default::default(),
        );
        assert!(moved.consumed && moved.target == Some(pane_a));
    });
    assert_eq!(
        moved_alloc.bytes_total, 0,
        "Pinch(Moved) on locked session must allocate 0 B: {moved_alloc:?}"
    );
    assert_eq!(fired_actions(&mut tree), [ActionId(1)]);

    // Ended unlocks the session cleanly.
    let ended = tree.dispatch(
        root,
        PointerPhase::Pinch(0.0, ScrollPhase::Ended).at(PointerId::Mouse, [300.0, 100.0]),
        Default::default(),
    );
    assert!(ended.consumed && ended.target == Some(pane_a));
    assert_eq!(
        tree.active_pinch_target(root, InputDeviceId::DEFAULT, PointerId::Mouse),
        None
    );

    // Opening a modal cancels an active pinch lock on the background surface.
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    assert_eq!(
        tree.active_pinch_target(root, InputDeviceId::DEFAULT, PointerId::Mouse),
        Some(pane_a)
    );
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(OpenPresentation::surface(
        root,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert_eq!(
        tree.active_pinch_target(root, InputDeviceId::DEFAULT, PointerId::Mouse),
        None
    );
}

#[test]
fn nested_trackpad_scroll_respects_30deg_cone_and_2dp_deadzone() {
    let mut tree = UiTree::new();
    let outer = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(120.0);
            s.overflow_y = Overflow::Scroll;
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let tall = tree
        .spawn_child(
            outer,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(400.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let carousel = tree
        .spawn_child(
            tall,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(100.0);
                s.overflow_x = Overflow::Scroll;
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    tree.spawn_child(
        carousel,
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(500.0);
            s.height = Length::Px(100.0);
            s.flex_shrink = 0.0;
        }),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 120.0])));

    // Tiny diagonal micro-jitter inside 2.0 dp deadzone over nested horizontal/vertical containers
    // does not prematurely lock into the wrong axis.
    let jitter = tree.dispatch(
        outer,
        PointerPhase::TrackpadScroll([1.0, 1.0], Modifiers::default(), ScrollPhase::Started)
            .at(PointerId::Mouse, [50.0, 50.0]),
        Default::default(),
    );
    assert!(jitter.consumed);
    assert_eq!(tree.scroll_offset(carousel), [0.0, 0.0]);
    assert_eq!(tree.scroll_offset(outer), [0.0, 0.0]);

    // Decisive vertical motion within 30 deg cone locks vertical container and keeps carousel at 0.
    let vertical = tree.dispatch(
        outer,
        PointerPhase::TrackpadScroll([3.0, 18.0], Modifiers::default(), ScrollPhase::Moved)
            .at(PointerId::Mouse, [50.0, 50.0]),
        Default::default(),
    );
    assert!(vertical.consumed);
    assert_eq!(tree.scroll_offset(outer)[1], 18.0);
    assert_eq!(tree.scroll_offset(carousel)[0], 0.0);
}

#[test]
fn pending_chord_runs_before_text_editor_clipboard_and_builtins_with_miss_policy() {
    let mut tree = UiTree::new();
    tree.set_shortcut_platform(ShortcutPlatform::Control);
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editor = tree
        .spawn_child(
            surface,
            NodeKind::Text("hello world".into()),
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.set_focus(Some(editor));
    tree.set_text_editing(editor, true);
    // Select "hello" (0..5) via SelectAll so clipboard_key (Ctrl+X/Ctrl+C) would normally fire.
    let _ = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("a"),
            repeat: false,
        },
        Default::default(),
    );

    let [chord_copy, chord_save, fallback_k] = [ActionId(101), ActionId(102), ActionId(103)];
    for (id, name) in [
        (chord_copy, "ChordCopy"),
        (chord_save, "ChordSave"),
        (fallback_k, "FallbackK"),
    ] {
        tree.commands_mut()
            .register(CommandDescriptor::new(id, name));
    }
    assert!(tree.install_keymap(
        surface,
        vec![
            KeyBinding {
                allow_in_text_input: true,
                ..KeyBinding::new(ctrl_chord(&["k"]), fallback_k)
            },
            KeyBinding {
                allow_in_text_input: true,
                ..KeyBinding::new(ctrl_chord(&["k", "c"]), chord_copy)
            },
            KeyBinding {
                allow_in_text_input: true,
                ..KeyBinding::new(ctrl_chord(&["k", "s"]), chord_save)
            },
        ]
    ));

    // 1. Continuation matching an editor built-in (Ctrl+C) completes chord instead of copying!
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    let second_c = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("c"),
            repeat: false,
        },
        Default::default(),
    );
    assert!(second_c.consumed);
    assert!(
        second_c.clipboard.is_none(),
        "Ctrl+C continuation must not trigger editor clipboard copy"
    );
    assert_eq!(fired_actions(&mut tree), [chord_copy]);

    // 2. Default ConsumeAndReport blocks Ctrl+X cut and Backspace deletion without mutating text!
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    let miss_cut = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("x"),
            repeat: false,
        },
        Default::default(),
    );
    assert!(miss_cut.consumed);
    assert!(
        miss_cut.clipboard.is_none(),
        "ConsumeAndReport must block Ctrl+X clipboard cut"
    );
    assert!(fired_actions(&mut tree).is_empty());
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "hello world");

    // Backspace after Ctrl+K under ConsumeAndReport must NOT delete selected text.
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    let miss_bs = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Backspace, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    assert!(miss_bs.consumed);
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "hello world");

    // 3. FlushFallbackThenConsume fires fallback_k and blocks Ctrl+X cut!
    let mut policy = ChordPolicy::default();
    policy.miss_policy = ChordMissPolicy::FlushFallbackThenConsume;
    tree.set_chord_policy(policy);
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    let flush_cut = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("x"),
            repeat: false,
        },
        Default::default(),
    );
    assert!(flush_cut.consumed);
    assert!(flush_cut.clipboard.is_none());
    assert_eq!(fired_actions(&mut tree), [fallback_k]);
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "hello world");

    // 4. Replay clears pending chord and lets Ctrl+X execute editor cut exactly once!
    policy.miss_policy = ChordMissPolicy::Replay;
    tree.set_chord_policy(policy);
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    let replay_cut = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("x"),
            repeat: false,
        },
        Default::default(),
    );
    assert!(replay_cut.consumed);
    assert!(
        replay_cut.clipboard.is_some(),
        "Replay must fall through to clipboard cut once"
    );
    assert!(fired_actions(&mut tree).is_empty());

    // Replay with Backspace directly deletes the selected text once!
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    let replay_bs = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Backspace, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    assert!(replay_bs.consumed);
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "");
}

#[test]
fn shared_prefix_chord_dispatch_is_zero_alloc_for_3_and_16_candidates() {
    for count in [3usize, 16usize] {
        let (mut tree, surface, _) = setup_surface();
        let letters = [
            "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "l", "m", "n", "o", "p", "q",
        ];
        let mut bindings = Vec::with_capacity(count);
        for (i, ch) in letters.iter().take(count).enumerate() {
            let id = ActionId(200 + i as u32);
            tree.commands_mut()
                .register(CommandDescriptor::new(id, "Chord"));
            bindings.push(KeyBinding::new(ctrl_chord(&["k", ch]), id));
        }
        assert!(tree.install_keymap(surface, bindings));
        tree.sample_keymap_time(1_000_000_000);

        let k = ctrl_stroke("k");
        let a = ctrl_stroke("a");
        let z = ctrl_stroke("z");

        // Warm one complete cycle + one miss cycle so internal buffers reach steady-state capacity.
        let _ = tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: k.clone(),
                repeat: false,
            },
            Default::default(),
        );
        let _ = tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: a.clone(),
                repeat: false,
            },
            Default::default(),
        );
        let _ = tree.drain_actions().count();
        let _ = tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: k.clone(),
                repeat: false,
            },
            Default::default(),
        );
        let _ = tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: z.clone(),
                repeat: false,
            },
            Default::default(),
        );
        let _ = tree.clear_chord_feedback(surface, SeatId::PRIMARY);
        let _ = tree.drain_actions().count();
        tree.admit_anim_frame_requests(surface);

        // Measure prefix -> continuation cycle: MUST be 0 B!
        let cont_allocs = measure(|| {
            assert!(
                tree.dispatch(
                    surface,
                    InputEvent::KeyDown {
                        stroke: k.clone(),
                        repeat: false,
                    },
                    Default::default(),
                )
                .consumed
            );
            assert!(
                tree.dispatch(
                    surface,
                    InputEvent::KeyDown {
                        stroke: a.clone(),
                        repeat: false,
                    },
                    Default::default(),
                )
                .consumed
            );
            assert_eq!(tree.drain_actions().count(), 1);
        });
        assert_eq!(
            cont_allocs.bytes_total, 0,
            "count={count}: prefix->continuation allocated {cont_allocs:?}"
        );

        // Measure prefix -> miss cycle: MUST be 0 B!
        let miss_allocs = measure(|| {
            assert!(
                tree.dispatch(
                    surface,
                    InputEvent::KeyDown {
                        stroke: k.clone(),
                        repeat: false,
                    },
                    Default::default(),
                )
                .consumed
            );
            assert!(
                tree.dispatch(
                    surface,
                    InputEvent::KeyDown {
                        stroke: z.clone(),
                        repeat: false,
                    },
                    Default::default(),
                )
                .consumed
            );
            assert_eq!(tree.drain_actions().count(), 0);
        });
        assert_eq!(
            miss_allocs.bytes_total, 0,
            "count={count}: prefix->miss allocated {miss_allocs:?}"
        );

        // Measure prefix -> timeout cycle: MUST be 0 B!
        let timeout_allocs = measure(|| {
            assert!(
                tree.dispatch(
                    surface,
                    InputEvent::KeyDown {
                        stroke: k.clone(),
                        repeat: false,
                    },
                    Default::default(),
                )
                .consumed
            );
            assert!(tree.advance_keymap_clock(Duration::from_secs(5)));
            assert!(tree.pending_key_chord().is_none());
        });
        assert_eq!(
            timeout_allocs.bytes_total, 0,
            "count={count}: prefix->timeout allocated {timeout_allocs:?}"
        );
    }
}

#[test]
fn pending_chord_revision_tracks_clock_rebase_and_candidate_shrink() {
    let (mut tree, surface, inner) = setup_surface();
    let [a_outer, a_inner] = [ActionId(1), ActionId(2)];
    for id in [a_outer, a_inner] {
        tree.commands_mut()
            .register(CommandDescriptor::new(id, "Chord"));
    }
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding::new(ctrl_chord(&["k", "a"]), a_outer)]
    ));
    let owner = Arc::new(());
    assert!(tree.install_owned_keymap(
        inner,
        vec![KeyBinding::new(ctrl_chord(&["k", "b"]), a_inner)],
        Arc::downgrade(&owner)
    ));

    // Press prefix BEFORE injecting host clock -> deadline_ns is None.
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("k"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    let rev_before_clock = tree.pending_chord_revision();
    assert!(matches!(
        tree.pending_chord_feedback(surface, SeatId::PRIMARY),
        Some(ChordFeedback::Pending {
            candidate_count: 2,
            deadline_ns: None,
            ..
        })
    ));

    // First sample_keymap_time rebases deadline_ns from None -> Some and MUST bump revision!
    tree.sample_keymap_time(2_000_000_000);
    let rev_after_clock = tree.pending_chord_revision();
    assert!(
        rev_after_clock > rev_before_clock,
        "first clock rebase must bump pending_chord_revision"
    );
    assert!(matches!(
        tree.pending_chord_feedback(surface, SeatId::PRIMARY),
        Some(ChordFeedback::Pending {
            candidate_count: 2,
            deadline_ns: Some(3_000_000_000),
            ..
        })
    ));

    // Dropping inner owner shrinks live candidates from 2 -> 1; resolve_keymap_deadlines must bump revision!
    drop(owner);
    assert!(tree.resolve_keymap_deadlines());
    let rev_after_shrink = tree.pending_chord_revision();
    assert!(
        rev_after_shrink > rev_after_clock,
        "shrinking live candidate count must bump pending_chord_revision"
    );
    assert!(matches!(
        tree.pending_chord_feedback(surface, SeatId::PRIMARY),
        Some(ChordFeedback::Pending {
            candidate_count: 1,
            ..
        })
    ));
}

#[test]
fn retire_input_seat_clears_chord_feedback_and_bumps_revision() {
    let (mut tree, surface, focus) = setup_surface();
    let seat = SeatId(7);
    let kb_device = InputDeviceId(42);
    tree.set_pointer_device_seat(kb_device, seat);
    assert!(tree.set_focus_for_seat(surface, seat, focus));
    let save = ActionId(1);
    tree.commands_mut()
        .register(CommandDescriptor::new(save, "Save"));
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding::new(ctrl_chord(&["k", "s"]), save)]
    ));

    let _ = tree.dispatch_with_pointer_options(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("k"),
            repeat: false,
        },
        Default::default(),
        PointerDispatchOptions {
            device: Some(kb_device),
            ..Default::default()
        },
    );
    let _ = tree.dispatch_with_pointer_options(
        surface,
        InputEvent::KeyDown {
            stroke: ctrl_stroke("x"),
            repeat: false,
        },
        Default::default(),
        PointerDispatchOptions {
            device: Some(kb_device),
            ..Default::default()
        },
    );
    assert!(matches!(
        tree.pending_chord_feedback(surface, seat),
        Some(ChordFeedback::Unbound { .. })
    ));
    let rev_before = tree.pending_chord_revision();
    tree.retire_input_seat(seat);
    assert!(tree.pending_chord_revision() > rev_before);
    assert!(
        tree.pending_chord_feedback(surface, seat).is_none(),
        "retired seat must not leak Unbound feedback to a reused SeatId"
    );
}

#[test]
fn extending_chord_filters_dead_fallback_timeout_and_preserves_fallback_change_source() {
    // Part A: dead fallback must not shorten extended prefix timeout to fallback_timeout.
    let (mut tree, surface, inner) = setup_surface();
    let mut policy = ChordPolicy::default();
    policy.prefix_timeout = Duration::from_millis(1500);
    policy.fallback_timeout = Duration::from_millis(200);
    tree.set_chord_policy(policy);
    let [short_a, long_abc] = [ActionId(1), ActionId(2)];
    for id in [short_a, long_abc] {
        tree.commands_mut()
            .register(CommandDescriptor::new(id, "Cmd"));
    }
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding::new(ctrl_chord(&["a", "b", "c"]), long_abc)]
    ));
    let lease = Arc::new(());
    assert!(tree.install_owned_keymap(
        inner,
        vec![KeyBinding::new(ctrl_chord(&["a"]), short_a)],
        Arc::downgrade(&lease)
    ));
    tree.sample_keymap_time(1_000_000_000);
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("a"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    assert_eq!(tree.key_chord_deadline(), Some(Duration::from_millis(1200)));
    // Revoke inner mount that owned short_a, then extend with B.
    drop(lease);
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("b"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    assert_eq!(
        tree.key_chord_deadline(),
        Some(Duration::from_millis(2500)),
        "dead fallback must not shorten extended prefix deadline to fallback_timeout"
    );
    assert_eq!(tree.pending_key_chord().unwrap().fallback_action, None);

    // Part B: mixed keyboard/gamepad chord keeps the fallback's true ChangeSource (Keyboard).
    let (mut tree, surface, _) = setup_surface();
    let mut policy = ChordPolicy::default();
    policy.miss_policy = ChordMissPolicy::FlushFallbackThenConsume;
    tree.set_chord_policy(policy);
    let [short_kb, long_mixed] = [ActionId(10), ActionId(11)];
    for id in [short_kb, long_mixed] {
        tree.commands_mut()
            .register(CommandDescriptor::new(id, "Mixed"));
    }
    let mixed_chord = KeyChord::new([
        ShortcutStroke::from(ctrl_stroke("a")),
        ShortcutStroke::from(KeyStroke::logical(KeyCode::GamepadL1, Modifiers::default())),
        ShortcutStroke::from(ctrl_stroke("c")),
    ])
    .unwrap();
    assert!(tree.install_keymap(
        surface,
        vec![
            KeyBinding::new(ctrl_chord(&["a"]), short_kb),
            KeyBinding::new(mixed_chord, long_mixed),
        ]
    ));
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("a"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::GamepadL1, Modifiers::default()),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: ctrl_stroke("z"),
                repeat: false,
            },
            Default::default(),
        )
        .consumed
    );
    let triggered: Vec<_> = tree
        .drain_actions()
        .filter_map(|action| match action {
            UiAction::Trigger {
                action,
                source_kind,
                ..
            } => Some((action, source_kind)),
            _ => None,
        })
        .collect();
    assert_eq!(triggered, [(short_kb, ChangeSource::Keyboard)]);
}

#[test]
fn catalog_conflicts_detailed_handles_non_us_layouts_and_defined_3valued_sat() {
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    // 1. AZERTY: HID 0x04 produces logical 'q' — check both declaration orders & multi-key chords.
    for reversed in [false, true] {
        let (mut tree, _, _) = setup_surface();
        let [a_phys_long, a_logical_short, a_space] = [ActionId(1), ActionId(2), ActionId(3)];
        for id in [a_phys_long, a_logical_short, a_space] {
            tree.commands_mut()
                .register(CommandDescriptor::new(id, "AZERTY"));
        }
        let phys_long = KeyBinding::new(
            KeyChord::new([
                ShortcutStroke::from(KeyStroke::physical(PhysicalKey(0x04), ctrl)),
                ShortcutStroke::from(KeyStroke::logical(character("s"), ctrl)),
            ])
            .unwrap(),
            a_phys_long,
        );
        let logical_short = KeyBinding::new(
            KeyChord::single(KeyStroke::logical(character("q"), ctrl)),
            a_logical_short,
        );
        // Physical Space (0x2c) must NOT falsely collide with logical 'q'.
        let phys_space = KeyBinding::new(
            KeyChord::single(KeyStroke::physical(PhysicalKey(0x2c), ctrl)),
            a_space,
        );
        if reversed {
            tree.keymap_mut().bind(logical_short);
            tree.keymap_mut().bind(phys_long);
        } else {
            tree.keymap_mut().bind(phys_long);
            tree.keymap_mut().bind(logical_short);
        }
        tree.keymap_mut().bind(phys_space);

        let catalog = ShortcutCatalog::from_sources(
            ShortcutPlatform::Control,
            tree.keymap(),
            tree.commands(),
        );
        let detailed = catalog.conflicts_detailed();
        assert!(
            detailed.iter().any(|c| {
                c.kind() == ShortcutConflictKind::PrefixShadow
                    && ((c.first().action() == Some(a_phys_long)
                        && c.second().action() == Some(a_logical_short))
                        || (c.first().action() == Some(a_logical_short)
                            && c.second().action() == Some(a_phys_long)))
            }),
            "reversed={reversed}: conservative conflicts_detailed must catch HID 0x04 vs logical Q"
        );
        assert!(
            !detailed.iter().any(|c| {
                c.first().action() == Some(a_space) || c.second().action() == Some(a_space)
            }),
            "Space physical key (0x2c) must not collide with logical Q"
        );

        // Explicit AZERTY layout map: 'q' -> HID 0x04, 'j' -> HID 0x0d.
        let azerty_conflicts = catalog.conflicts_detailed_with_layout(|ch| match ch {
            'q' => Some(PhysicalKey(0x04)),
            'a' => Some(PhysicalKey(0x14)),
            'j' => Some(PhysicalKey(0x0d)),
            _ => None,
        });
        assert!(azerty_conflicts.iter().any(|c| {
            c.kind() == ShortcutConflictKind::PrefixShadow
                && ((c.first().action() == Some(a_phys_long)
                    && c.second().action() == Some(a_logical_short))
                    || (c.first().action() == Some(a_logical_short)
                        && c.second().action() == Some(a_phys_long)))
        }));
        // Explicit US QWERTY layout map: 'q' -> HID 0x14, so HID 0x04 does NOT collide with 'q'.
        let us_conflicts =
            catalog.conflicts_detailed_with_layout(|ch| PhysicalKey::from_ascii(ch as u8));
        assert!(!us_conflicts.iter().any(|c| {
            (c.first().action() == Some(a_phys_long)
                && c.second().action() == Some(a_logical_short))
                || (c.first().action() == Some(a_logical_short)
                    && c.second().action() == Some(a_phys_long))
        }));
    }

    // 2. Multi-stroke second key with differing modifiers must NOT collide.
    let (mut tree, _, _) = setup_surface();
    let [a1, a2] = [ActionId(10), ActionId(11)];
    tree.commands_mut()
        .register(CommandDescriptor::new(a1, "One"));
    tree.commands_mut()
        .register(CommandDescriptor::new(a2, "Two"));
    tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::new([
            ShortcutStroke::from(KeyStroke::logical(character("k"), ctrl)),
            ShortcutStroke::from(KeyStroke::physical(PhysicalKey(0x04), shift)),
        ])
        .unwrap(),
        a1,
    ));
    tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::new([
            ShortcutStroke::from(KeyStroke::logical(character("k"), ctrl)),
            ShortcutStroke::from(KeyStroke::logical(character("a"), ctrl)),
        ])
        .unwrap(),
        a2,
    ));
    let catalog =
        ShortcutCatalog::from_sources(ShortcutPlatform::Control, tree.keymap(), tree.commands());
    assert!(
        !catalog.conflicts_detailed().iter().any(|c| {
            (c.first().action() == Some(a1) && c.second().action() == Some(a2))
                || (c.first().action() == Some(a2) && c.second().action() == Some(a1))
        }),
        "different modifiers on second stroke must not conflict"
    );

    // 3. WhenExpr::Defined 3-valued SAT semantics: Not(Defined(mode)) is disjoint from mode == "edit",
    // and type-mismatched Not(count == 2u64) is disjoint from count == 2i64.
    let (mut tree, surface, focus) = setup_surface();
    let [w_not_def, w_eq_edit, w_u64_not, w_i64_eq] =
        [ActionId(20), ActionId(21), ActionId(22), ActionId(23)];
    for id in [w_not_def, w_eq_edit, w_u64_not, w_i64_eq] {
        tree.commands_mut()
            .register(CommandDescriptor::new(id, "When"));
    }
    let not_def_mode = tree
        .keymap_mut()
        .compile_when(&WhenExpr::Not(Box::new(WhenExpr::Defined(ContextKey(
            "mode".into(),
        )))))
        .unwrap();
    let eq_edit = tree
        .keymap_mut()
        .compile_when(&WhenExpr::Eq(
            WhenOperand::Slot(ContextKey("mode".into())),
            WhenOperand::Value(UiValue::Str("edit".into())),
        ))
        .unwrap();
    let not_u64 = tree
        .keymap_mut()
        .compile_when(&WhenExpr::Not(Box::new(WhenExpr::Eq(
            WhenOperand::Slot(ContextKey("count".into())),
            WhenOperand::Value(UiValue::U64(2)),
        ))))
        .unwrap();
    let eq_i64 = tree
        .keymap_mut()
        .compile_when(&WhenExpr::Eq(
            WhenOperand::Slot(ContextKey("count".into())),
            WhenOperand::Value(UiValue::I64(2)),
        ))
        .unwrap();
    tree.keymap_mut().bind(KeyBinding {
        when: Some(not_def_mode),
        ..KeyBinding::new(ctrl_chord(&["k"]), w_not_def)
    });
    tree.keymap_mut().bind(KeyBinding {
        when: Some(eq_edit),
        ..KeyBinding::new(ctrl_chord(&["k", "s"]), w_eq_edit)
    });
    tree.keymap_mut().bind(KeyBinding {
        when: Some(not_u64),
        ..KeyBinding::new(ctrl_chord(&["j"]), w_u64_not)
    });
    tree.keymap_mut().bind(KeyBinding {
        when: Some(eq_i64),
        ..KeyBinding::new(ctrl_chord(&["j", "s"]), w_i64_eq)
    });
    let catalog =
        ShortcutCatalog::from_sources(ShortcutPlatform::Control, tree.keymap(), tree.commands());
    let detailed = catalog.conflicts_detailed();
    assert!(
        !detailed.iter().any(|c| {
            c.first().action() == Some(w_not_def) && c.second().action() == Some(w_eq_edit)
        }),
        "Not(Defined(mode)) and mode == \"edit\" must be disjoint"
    );
    assert!(
        !detailed.iter().any(|c| {
            c.first().action() == Some(w_u64_not) && c.second().action() == Some(w_i64_eq)
        }),
        "type-mismatched Not(count == 2u64) and count == 2i64 must be disjoint"
    );

    // Runtime check: missing and masked slots both keep Not(Defined(mode)) false.
    tree.set_command_context_slot(
        surface,
        "mode",
        Some(ContextSlotValue::Value(UiValue::Str("edit".into()))),
    );
    tree.mask_command_context_slot(focus, "mode");
    assert!(
        !tree
            .dispatch(
                surface,
                InputEvent::KeyDown {
                    stroke: ctrl_stroke("k"),
                    repeat: false,
                },
                Default::default(),
            )
            .consumed
    );
}

#[test]
fn retired_pinch_tombstone_swallows_tail_and_blocks_rehit_on_sibling_or_modal() {
    let setup = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(400.0);
                s.height = Length::Px(200.0);
                s.flex_direction = FlexDirection::Row;
            }),
        );
        let pane_a = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(200.0);
                    s.height = Length::Px(200.0);
                }),
            )
            .unwrap();
        let pane_b = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(200.0);
                    s.height = Length::Px(200.0);
                }),
            )
            .unwrap();
        tree.set_event_actions(pane_a, &[(EventKind::Pinch, ActionId(1))]);
        tree.set_event_actions(pane_b, &[(EventKind::Pinch, ActionId(2))]);
        tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 200.0])));
        (tree, root, pane_a, pane_b)
    };

    // Case 1: hide A mid-pinch -> Moved/Ended over B MUST NOT deliver to B.
    let (mut tree, root, pane_a, pane_b) = setup();
    assert!(
        tree.dispatch(
            root,
            PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 100.0]),
            Default::default(),
        )
        .consumed
    );
    assert_eq!(fired_actions(&mut tree), [ActionId(1)]);
    tree.node_mut(pane_a)
        .unwrap()
        .edit_style(|s| s.display = Display::None)
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 200.0])));

    let moved1 = tree.dispatch(
        root,
        PointerPhase::Pinch(0.2, ScrollPhase::Moved).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    assert_eq!(moved1.verdict, InputRoutingVerdict::CleanupOnly);
    let moved2 = tree.dispatch(
        root,
        PointerPhase::Pinch(0.2, ScrollPhase::Moved).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    assert_eq!(moved2.verdict, InputRoutingVerdict::CleanupOnly);
    let ended = tree.dispatch(
        root,
        PointerPhase::Pinch(0.0, ScrollPhase::Ended).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    assert_eq!(ended.verdict, InputRoutingVerdict::CleanupOnly);
    assert!(
        fired_actions(&mut tree).is_empty(),
        "sibling B must receive zero pinch events from retired stream"
    );
    // Fresh Started over B works normally!
    let fresh = tree.dispatch(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    assert_eq!(fresh.target, Some(pane_b));
    assert_eq!(fired_actions(&mut tree), [ActionId(2)]);

    // Case 2: remove A mid-pinch -> Moved/Ended over B MUST NOT deliver to B.
    let (mut tree, root, pane_a, _pane_b) = setup();
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    let _ = fired_actions(&mut tree);
    assert!(tree.remove_subtree(pane_a));
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 200.0])));
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.2, ScrollPhase::Moved).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.0, ScrollPhase::Ended).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    assert!(
        fired_actions(&mut tree).is_empty(),
        "removing A must not leak tail pinch events to B"
    );

    // Case 3: open modal over A -> cancel_blocked_gestures counts pinch & modal receives zero tail events.
    let (mut tree, root, _pane_a, _pane_b) = setup();
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    let _ = fired_actions(&mut tree);
    let modal = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(400.0);
            s.height = Length::Px(200.0);
        }),
    );
    tree.set_event_actions(modal, &[(EventKind::Pinch, ActionId(99))]);
    tree.open_presentation(OpenPresentation::surface(
        root,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 200.0])));
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.2, ScrollPhase::Moved).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.0, ScrollPhase::Ended).at(PointerId::Mouse, [50.0, 100.0]),
        Default::default(),
    );
    assert!(
        fired_actions(&mut tree).is_empty(),
        "newly opened modal must not receive tail of background pinch"
    );
}

#[test]
fn pinch_device_seat_reassignment_escape_and_blocked_count() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(200.0);
        }),
    );
    let target = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(200.0);
                s.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_event_actions(target, &[(EventKind::Pinch, ActionId(1))]);
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])));
    let device = InputDeviceId(9);
    let seat_a = SeatId(1);
    let seat_b = SeatId(2);
    tree.set_pointer_device_seat(device, seat_a);

    // Start pinch on device in seat A.
    let _ = tree.dispatch_with_pointer_options(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 50.0]),
        Default::default(),
        PointerDispatchOptions {
            device: Some(device),
            ..Default::default()
        },
    );
    assert_eq!(
        tree.active_pinch_target(root, device, PointerId::Mouse),
        Some(target)
    );
    let _ = fired_actions(&mut tree);

    // Reassign A -> B: active_pinch_target MUST immediately be None before any new sample.
    tree.set_pointer_device_seat(device, seat_b);
    assert_eq!(
        tree.active_pinch_target(root, device, PointerId::Mouse),
        None
    );

    // Reassign B -> A: old stream MUST remain retired and NOT resume operating target.
    tree.set_pointer_device_seat(device, seat_a);
    assert_eq!(
        tree.active_pinch_target(root, device, PointerId::Mouse),
        None
    );
    let moved = tree.dispatch_with_pointer_options(
        root,
        PointerPhase::Pinch(0.2, ScrollPhase::Moved).at(PointerId::Mouse, [50.0, 50.0]),
        Default::default(),
        PointerDispatchOptions {
            device: Some(device),
            ..Default::default()
        },
    );
    assert_eq!(moved.verdict, InputRoutingVerdict::CleanupOnly);
    assert!(fired_actions(&mut tree).is_empty());

    // Escape cancels pinch and reports cancel_claimed == true (both unmounted and mounted scopes).
    assert!(tree.set_focus_in(root, target));
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 50.0]),
        Default::default(),
    );
    let popover = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(OpenPresentation::surface(
        root,
        Layer::new(popover, LayerKind::Popover),
    ))
    .unwrap();
    let esc = tree.dispatch(
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    assert!(
        esc.cancel_claimed,
        "Escape cancelling pinch must claim cancel"
    );
    assert_eq!(
        tree.active_pinch_target(root, InputDeviceId::DEFAULT, PointerId::Mouse),
        None
    );
    assert!(
        tree.surface_layers(root).any(|layer| layer.root == popover),
        "Escape cancelling pinch must not also dismiss unrelated popover in the same press"
    );
    assert!(tree.close_layer(popover));

    // Mounted scope Escape test.
    let mount_lease = Arc::new(());
    tree.set_mount_interaction_limits(target, Arc::downgrade(&mount_lease), 4, 4)
        .unwrap();
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 50.0]),
        Default::default(),
    );
    let esc_mount = tree.dispatch(
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    assert!(esc_mount.cancel_claimed);
    assert_eq!(
        tree.active_pinch_target(root, InputDeviceId::DEFAULT, PointerId::Mouse),
        None
    );

    // cancel_blocked_gestures counts newly blocked pinch streams.
    let _ = tree.dispatch(
        root,
        PointerPhase::Pinch(0.1, ScrollPhase::Started).at(PointerId::Mouse, [50.0, 50.0]),
        Default::default(),
    );
    assert_eq!(
        tree.active_pinch_target(root, InputDeviceId::DEFAULT, PointerId::Mouse),
        Some(target)
    );
    drop(mount_lease);
    assert_eq!(tree.cancel_blocked_gestures(root), 1);
    assert_eq!(tree.cancel_blocked_gestures(root), 0);
}

#[test]
fn nested_scroll_sample_axis_lock_is_symmetric_and_blocks_orthogonal_jitter() {
    let src = |seq: u64| ScrollSourceId {
        device: InputDeviceId(1),
        pointer: PointerId::Mouse,
        sequence: PhysicalSequenceId(seq),
    };

    // Direction A: horizontal child inside vertical parent inside horizontal grandparent.
    let mut tree = UiTree::new();
    let grandparent = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(120.0);
            s.overflow_x = Overflow::Scroll;
        }),
    );
    let gp_content = tree
        .spawn_child(
            grandparent,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(500.0);
                s.height = Length::Px(120.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let parent_v = tree
        .spawn_child(
            gp_content,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(120.0);
                s.overflow_y = Overflow::Scroll;
                s.flex_direction = FlexDirection::Column;
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let tall = tree
        .spawn_child(
            parent_v,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(400.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let child_h = tree
        .spawn_child(
            tall,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(100.0);
                s.overflow_x = Overflow::Scroll;
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    tree.spawn_child(
        child_h,
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(300.0);
            s.height = Length::Px(100.0);
            s.flex_shrink = 0.0;
        }),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 120.0])));

    // 1. Horizontal-dominant ScrollSample [18, 3] MUST NOT leak vertical 3.0 to parent_v!
    let r1 = tree.dispatch_scroll_sample(
        grandparent,
        ScrollSample {
            source: src(1),
            phase: ScrollPhase::Started,
            delta: [18.0, 3.0],
            point: [50.0, 50.0],
            time_ns: 1_000_000,
        },
    );
    assert!(r1.consumed);
    assert_eq!(tree.scroll_offset(child_h), [18.0, 0.0]);
    assert_eq!(
        tree.scroll_offset(parent_v),
        [0.0, 0.0],
        "horizontal child scroll must not leak vertical jitter to vertical parent"
    );
    // Reversal with orthogonal jitter stays locked to horizontal.
    let _ = tree.dispatch_scroll_sample(
        grandparent,
        ScrollSample {
            source: src(1),
            phase: ScrollPhase::Moved,
            delta: [-10.0, 2.5],
            point: [50.0, 50.0],
            time_ns: 17_000_000,
        },
    );
    assert_eq!(tree.scroll_offset(child_h), [8.0, 0.0]);
    assert_eq!(tree.scroll_offset(parent_v), [0.0, 0.0]);
    // Boundary propagation chains horizontal overflow to grandparent while still blocking vertical jitter!
    let _ = tree.dispatch_scroll_sample(
        grandparent,
        ScrollSample {
            source: src(1),
            phase: ScrollPhase::Moved,
            delta: [120.0, 3.0],
            point: [50.0, 50.0],
            time_ns: 33_000_000,
        },
    );
    assert_eq!(tree.scroll_offset(child_h), [100.0, 0.0]);
    assert!(tree.scroll_offset(grandparent)[0] > 0.0);
    assert_eq!(tree.scroll_offset(parent_v), [0.0, 0.0]);
    let _ = tree.dispatch_scroll_sample(
        grandparent,
        ScrollSample {
            source: src(1),
            phase: ScrollPhase::Ended,
            delta: [0.0, 0.0],
            point: [50.0, 50.0],
            time_ns: 49_000_000,
        },
    );

    // 2. Pure single-axis startup [-20, 0] followed by jitter [-18, 3] also locks axis!
    let _ = tree.dispatch_scroll_sample(
        grandparent,
        ScrollSample {
            source: src(2),
            phase: ScrollPhase::Started,
            delta: [-20.0, 0.0],
            point: [50.0, 50.0],
            time_ns: 100_000_000,
        },
    );
    let _ = tree.dispatch_scroll_sample(
        grandparent,
        ScrollSample {
            source: src(2),
            phase: ScrollPhase::Moved,
            delta: [-18.0, 3.0],
            point: [50.0, 50.0],
            time_ns: 116_000_000,
        },
    );
    assert_eq!(tree.scroll_offset(parent_v), [0.0, 0.0]);

    // Direction B: vertical child inside horizontal parent with [3, 18] ScrollSample.
    let mut tree_b = UiTree::new();
    let parent_h = tree_b.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(120.0);
            s.overflow_x = Overflow::Scroll;
        }),
    );
    let wide = tree_b
        .spawn_child(
            parent_h,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(500.0);
                s.height = Length::Px(120.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    let child_v = tree_b
        .spawn_child(
            wide,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(120.0);
                s.overflow_y = Overflow::Scroll;
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    tree_b
        .spawn_child(
            child_v,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(200.0);
                s.height = Length::Px(400.0);
                s.flex_shrink = 0.0;
            }),
        )
        .unwrap();
    tree_b.layout(LayoutPass::new(ViewportMetrics::new([200.0, 120.0])));
    let rb = tree_b.dispatch_scroll_sample(
        parent_h,
        ScrollSample {
            source: src(3),
            phase: ScrollPhase::Started,
            delta: [3.0, 18.0],
            point: [50.0, 50.0],
            time_ns: 1_000_000,
        },
    );
    assert!(rb.consumed);
    assert_eq!(tree_b.scroll_offset(child_v), [0.0, 18.0]);
    assert_eq!(tree_b.scroll_offset(parent_h), [0.0, 0.0]);
}

#[test]
fn pinch_angle_unwrapper_and_wheel_inertia_terminal_edge_cases() {
    // 1. PinchAngleUnwrapper: 120 -> -120 crosses +180 smoothly (+120 deg -> 240 deg).
    let mut unwrap = PinchAngleUnwrapper::default();
    assert_eq!(unwrap.sample(120.0), 120.0);
    assert_eq!(unwrap.sample(-120.0), 240.0);
    assert_eq!(unwrap.sample(f64::NAN), 240.0);
    assert_eq!(unwrap.sample(f64::INFINITY), 240.0);
    unwrap.reset();
    assert_eq!(unwrap.sample(-120.0), -120.0);
    assert_eq!(unwrap.sample(120.0), -240.0);
    unwrap.reset();
    assert_eq!(unwrap.sample(0.0), 0.0);
    assert_eq!(unwrap.sample(180.0), 180.0);
    unwrap.reset();
    assert_eq!(unwrap.sample(0.0), 0.0);
    assert_eq!(unwrap.sample(-180.0), -180.0);

    // 2. WheelInertiaTracker: orphan terminal samples & post-idle Ended never arm active stream.
    let cfg = WheelNormalizationConfig::default();
    let mut tracker = WheelInertiaTracker::default();
    let (v_orphan, tail_orphan) = tracker.record([0.0, 10.0], 1.0, Some(ScrollPhase::Ended), cfg);
    assert_eq!(v_orphan, [0.0, 0.0]);
    assert!(!tail_orphan);
    // Unphased sample 16 ms after orphan Ended must start fresh with 0 velocity (not bogus velocity).
    let (v_fresh, tail_fresh) = tracker.record([0.0, 24.0], 1.016, None, cfg);
    assert_eq!(v_fresh, [0.0, 0.0]);
    assert!(!tail_fresh);

    // Active stream then idle > 120 ms then late Ended -> must NOT re-activate tracker!
    let _ = tracker.record([0.0, 20.0], 1.032, None, cfg);
    assert!(tracker.velocity()[1] > 0.0);
    let (v_late_end, _) = tracker.record([0.0, 0.0], 1.250, Some(ScrollPhase::Ended), cfg);
    assert_eq!(v_late_end, [0.0, 0.0]);
    let (v_restart, _) = tracker.record([0.0, 15.0], 1.266, None, cfg);
    assert_eq!(
        v_restart,
        [0.0, 0.0],
        "first sample of new stream after late Ended must start fresh"
    );

    // Cancelled immediately clears velocity and decay streak.
    let _ = tracker.record([0.0, 14.0], 1.282, Some(ScrollPhase::Moved), cfg);
    let _ = tracker.record([0.0, 12.0], 1.298, Some(ScrollPhase::Moved), cfg);
    assert!(tracker.velocity()[1] > 0.0);
    let (v_cancel, tail_cancel) =
        tracker.record([0.0, 0.0], 1.306, Some(ScrollPhase::Cancelled), cfg);
    assert_eq!(v_cancel, [0.0, 0.0]);
    assert!(!tail_cancel);
    assert_eq!(tracker.velocity(), [0.0, 0.0]);
}
