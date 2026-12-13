use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use fret_core::{
    ActionId, CommandAvailability, CommandDescriptor, ContextDomain, FocusMode,
    FrameDiagnosticRecord, FrameDiagnosticSink, FrameStage, InputDeviceId, InputEvent,
    InputRoutePolicy, KeyBinding, KeyChord, KeyCode, KeyStroke, NodeKind, NodeStyle,
    PointerDispatchOptions, RoutingVerdict, SeatId, ShortcutPlatform, TreeId, UiAction, UiTree,
    input::{CaptureIntercept, CaptureRule, ControlKeys},
};

#[test]
fn retiring_either_the_target_or_captured_focus_invalidates_the_context() {
    for retire_focus in [false, true] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let style = NodeStyle::default().with(|style| style.focus_mode = FocusMode::All);
        let focus = tree.spawn_child(surface, NodeKind::Box, style).unwrap();
        let target = tree
            .spawn_child(surface, NodeKind::Box, NodeStyle::default())
            .unwrap();
        assert!(tree.set_focus_in(surface, focus));
        let capture = |tree: &UiTree| {
            tree.capture_command_context(surface, SeatId::PRIMARY, Some(target))
                .unwrap()
        };
        let context = capture(&tree);
        assert_eq!(context.target(), target);
        assert_eq!(context.focus(), Some(focus));
        assert!(context.is_valid_in(&tree));

        let retired = if retire_focus { focus } else { target };
        let old = tree.occupant_id(retired).unwrap();
        assert_ne!(tree.retire_occupant(retired), Some(old.epoch));
        assert_eq!(tree.parent(retired), Some(surface));
        assert!(!context.is_valid_in(&tree));
        assert!(capture(&tree).is_valid_in(&tree));
    }
}

#[test]
fn active_stack_policy_controls_keyboard_handoff() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let stack = tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let target = tree
        .spawn_child(
            stack,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.set_control_keys(target, ControlKeys::F2);
    assert!(tree.set_focus_in(root, target));
    for (policy, key, expected, consumed) in [
        (
            InputRoutePolicy::UiOnly,
            3,
            RoutingVerdict::ControlDefault,
            true,
        ),
        (
            InputRoutePolicy::UiThenEngine,
            3,
            RoutingVerdict::ControlDefault,
            false,
        ),
        (
            InputRoutePolicy::UiThenEngine,
            2,
            RoutingVerdict::ControlDefault,
            true,
        ),
        (
            InputRoutePolicy::EngineOnly,
            2,
            RoutingVerdict::PassToEngine,
            false,
        ),
    ] {
        tree.set_active_stack_scope(stack, Some(policy)).unwrap();
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Function(key), Default::default()),
            repeat: false,
        };
        assert_eq!(
            tree.dispatch(root, event, Default::default()).consumed,
            consumed
        );
        assert_eq!(tree.last_routing_verdict(), Some(expected));
    }
}

#[test]
fn pending_chords_are_independent_by_seat_and_domain() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let [a, another_a, b] = std::array::from_fn(|_| {
        tree.spawn_child(
            surface,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap()
    });
    let domain_a = ContextDomain("a".into());
    let domain_b = ContextDomain("b".into());
    for (node, domain) in [(a, &domain_a), (another_a, &domain_a), (b, &domain_b)] {
        tree.set_command_context_domain(node, Some(domain.clone()));
    }
    let action = ActionId(1);
    let stroke = |code| KeyStroke::logical(KeyCode::Function(code), Default::default());
    let chord = KeyChord::new([stroke(2).into(), stroke(3).into()]).unwrap();
    tree.keymap_mut().bind(KeyBinding::new(chord, action));
    let [first, second] = [SeatId::PRIMARY, SeatId(1)];
    let second_keyboard = InputDeviceId(1);
    tree.set_pointer_device_seat(second_keyboard, second);
    let send = |tree: &mut UiTree, seat, target, code| {
        assert!(
            tree.set_focus_for_seat(surface, seat, target)
                || tree.focused_for_seat(seat) == Some(target)
        );
        let _ = tree.dispatch_with_pointer_options(
            surface,
            InputEvent::KeyDown {
                stroke: stroke(code),
                repeat: false,
            },
            Default::default(),
            PointerDispatchOptions {
                device: (seat == second).then_some(second_keyboard),
                ..Default::default()
            },
        );
        tree.last_routing_verdict_for(surface, seat)
    };
    for (seat, target) in [(first, a), (first, b), (second, another_a)] {
        assert_eq!(
            send(&mut tree, seat, target, 2),
            Some(RoutingVerdict::ChordPrefix)
        );
    }
    let pending: Vec<_> = tree
        .pending_key_chords()
        .map(|p| (p.seat, p.domain))
        .collect();
    assert_eq!(
        pending,
        [
            (first, Some(&domain_a)),
            (first, Some(&domain_b)),
            (second, Some(&domain_a))
        ]
    );

    // Complete a prefix from a different focused item in its original domain.
    assert_eq!(
        send(&mut tree, first, another_a, 3),
        Some(RoutingVerdict::Command)
    );
    assert_eq!(tree.pending_key_chords().count(), 2);
    assert_eq!(send(&mut tree, second, a, 3), Some(RoutingVerdict::Command));
    assert_eq!(tree.pending_key_chords().count(), 1);
    assert_eq!(send(&mut tree, first, b, 3), Some(RoutingVerdict::Command));
    assert!(tree.pending_key_chord().is_none());
    let actions: Vec<_> = tree
        .drain_actions()
        .map(|event| match event {
            UiAction::Trigger {
                action,
                seat,
                source,
                ..
            } => (action, seat, source),
            event => panic!("unexpected action {event:?}"),
        })
        .collect();
    assert_eq!(
        actions,
        [
            (action, first, a),
            (action, second, another_a),
            (action, first, b)
        ]
    );
}

#[derive(Default)]
struct VerdictLog(Mutex<Vec<FrameDiagnosticRecord>>);

impl FrameDiagnosticSink for VerdictLog {
    fn on_stage_boundary(
        &self,
        _: TreeId,
        _: u64,
        _: FrameStage,
        records: &[FrameDiagnosticRecord],
    ) {
        self.0.lock().unwrap().extend_from_slice(records);
    }
}

fn key_down(stroke: KeyStroke) -> InputEvent {
    InputEvent::KeyDown {
        stroke,
        repeat: false,
    }
}

#[test]
fn each_keyboard_event_publishes_one_verdict_from_its_winning_owner() {
    use RoutingVerdict::*;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let style = || NodeStyle::default().with(|style| style.focus_mode = FocusMode::All);
    let target = tree.spawn_child(root, NodeKind::Box, style()).unwrap();
    let editor = tree
        .spawn_child(root, NodeKind::Text("text".into()), style())
        .unwrap();
    assert!(tree.set_focus_in(root, target));
    let log = Arc::new(VerdictLog::default());
    tree.set_diagnostic_sink(Some(log.clone()));
    let send = |tree: &mut UiTree, event: InputEvent, verdict| {
        let response = tree.dispatch(root, event, Default::default());
        assert_eq!(response.verdict, verdict);
        assert_eq!(tree.last_routing_verdict(), Some(verdict));
        assert_eq!(
            tree.last_routing_verdict_for(root, SeatId::PRIMARY),
            Some(verdict)
        );
        assert_eq!(tree.last_routing_verdict_for(root, SeatId(1)), None);
        tree.flush_diagnostics(1, FrameStage::InputArbitration);
        assert_eq!(
            std::mem::take(&mut *log.0.lock().unwrap()),
            [FrameDiagnosticRecord::RoutingVerdict {
                surface_root: root,
                seat: SeatId::PRIMARY,
                verdict
            }]
        );
        response
    };

    let f2 = KeyStroke::logical(KeyCode::Function(2), Default::default());
    assert!(!send(&mut tree, key_down(f2.clone()), ControlDefault).consumed);
    tree.set_control_keys(target, ControlKeys::F2);
    assert!(send(&mut tree, key_down(f2.clone()), ControlDefault).consumed);
    assert_eq!(tree.input_control_key(), Some(target));
    tree.set_capture_rules(
        root,
        &[CaptureRule {
            events: CaptureIntercept::KEY,
            action: None,
            stop: true,
        }],
    );
    assert_eq!(send(&mut tree, key_down(f2), Capture).target, Some(root));
    tree.set_capture_rules(root, &[]);

    let platform = ShortcutPlatform::Control;
    tree.set_shortcut_platform(platform);
    let close = KeyStroke::logical(KeyCode::Character("w".into()), platform.primary_modifiers());
    let command = ActionId(1);
    tree.commands_mut()
        .register(CommandDescriptor::new(command, "Test command"));
    let live = Arc::new(AtomicBool::new(true));
    let authorized = Arc::clone(&live);
    tree.commands_mut().set_context_validator(move |_, _| {
        authorized
            .load(Ordering::Relaxed)
            .then_some(())
            .ok_or_else(|| "retired".into())
    });
    let chord = KeyChord::new([close.clone().into(), close.clone().into()]).unwrap();
    tree.keymap_mut().bind(KeyBinding::new(chord, command));
    assert!(send(&mut tree, key_down(close.clone()), ChordPrefix).consumed);
    assert!(tree.input_keymap_claimed());
    assert_eq!(tree.input_control_key(), None);
    assert!(tree.pending_actions().is_empty());

    live.store(false, Ordering::Relaxed);
    assert!(send(&mut tree, key_down(close.clone()), Command).consumed);
    assert!(tree.input_keymap_claimed());
    assert!(tree.pending_key_chord().is_none());
    assert!(tree.pending_actions().is_empty());
    live.store(true, Ordering::Relaxed);

    tree.keymap_mut().clear();
    tree.commands_mut().register(
        CommandDescriptor::new(command, "Disabled command").with_enablement(|_, _, _| false),
    );
    tree.keymap_mut()
        .bind(KeyBinding::new(KeyChord::single(close.clone()), command));
    assert!(send(&mut tree, key_down(close.clone()), Command).consumed);
    assert!(tree.input_keymap_claimed());
    assert_eq!(tree.input_control_key(), None);
    assert!(matches!(
        tree.last_shortcut_availability(),
        Some(CommandAvailability::Disabled { .. })
    ));
    assert!(tree.pending_actions().is_empty());

    assert!(tree.set_focus_in(root, editor));
    tree.set_text_editing(editor, true);
    let preedit = InputEvent::ImePreedit {
        text: "あ".into(),
        selection_utf16: None,
    };
    assert!(send(&mut tree, preedit, Ime).consumed);
    let enter = KeyStroke::logical(KeyCode::Enter, Default::default());
    assert!(send(&mut tree, key_down(enter), Ime).ime_owned);
    send(&mut tree, InputEvent::WindowFocus(false), CleanupOnly);
    assert!(!send(&mut tree, key_down(close), CleanupOnly).consumed);
}
