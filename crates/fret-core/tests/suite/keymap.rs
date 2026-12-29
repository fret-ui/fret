use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use fret_core::behaviors::{Layer, LayerKind};
use fret_core::input::CaptureRequest;
use fret_core::{
    ActionId, CommandAvailability, CommandDescriptor, ContextTag, EventKind, InputEvent,
    InputResponse, KeyBinding, KeyChord, KeyCode, KeyStroke, Modifiers, NodeId, NodeKind,
    NodeStyle, SeatId, ShortcutPlatform, ShortcutStroke, UiAction, UiTree,
};

#[test]
fn single_stroke_matching_distinguishes_binding_and_host_positions() {
    let position = fret_core::PhysicalKey::from_ascii(b'Q').unwrap();
    let logical = KeyStroke::logical(character("a"), Modifiers::default());
    let physical = KeyStroke::physical(position, Modifiers::default());
    let mut event = KeyStroke::logical(character("A"), Modifiers::default());
    event.modifiers.caps_lock = true;
    event.physical_key = Some(position);
    assert!(logical.matches_event(&event));
    assert!(physical.matches_event(&event));
    assert!(!physical.matches_event(&logical));
    event.modifiers.shift = true;
    assert!(!logical.matches_event(&event));
    assert!(!physical.matches_event(&event));
}

#[test]
fn platform_keycaps_preserve_strokes_and_literal_plus_keys() {
    let chord = KeyChord::from_hint("Primary+K Primary+Shift+P").unwrap();
    for (platform, label, expected) in [
        (ShortcutPlatform::MacOs, "⌘K ⇧⌘P", ["⌘", "K", "⇧", "⌘", "P"]),
        (
            ShortcutPlatform::Windows,
            "Ctrl+K Ctrl+Shift+P",
            ["Ctrl", "K", "Ctrl", "Shift", "P"],
        ),
        (
            ShortcutPlatform::Linux,
            "Ctrl+K Ctrl+Shift+P",
            ["Ctrl", "K", "Ctrl", "Shift", "P"],
        ),
    ] {
        assert_eq!(chord.label(platform), label);
        assert!(
            chord
                .keycaps(platform)
                .iter()
                .map(|cap| cap.as_str())
                .eq(expected)
        );
    }
    let stroke = KeyStroke::logical(
        character("p"),
        Modifiers {
            alt: true,
            shift: true,
            caps_lock: true,
            ..Default::default()
        },
    );
    assert_eq!(stroke.label(ShortcutPlatform::MacOs), "⌥⇧P");
    assert_eq!(
        stroke.keycaps(ShortcutPlatform::MacOs),
        KeyChord::from_hint("⌥⇧P")
            .unwrap()
            .keycaps(ShortcutPlatform::MacOs)
    );
    let plus = KeyChord::from_hint("Ctrl++").unwrap();
    assert!(
        plus.keycaps(ShortcutPlatform::Windows)
            .iter()
            .map(|cap| cap.as_str())
            .eq(["Ctrl", "+"])
    );
    assert!(KeyChord::from_hint("Use controller").is_none());
    assert!(KeyChord::from_hint("").is_none());
}

#[test]
fn catalog_reports_editor_and_navigation_collisions_with_exact_host_tokens() {
    use fret_core::{ShortcutCatalog, ShortcutOwner};
    let (mut tree, _, _) = setup();
    let mut undo = KeyBinding::new(KeyChord::from_hint("Primary+Z").unwrap(), ActionId(10));
    undo.allow_in_text_input = true;
    let token = tree.keymap_mut().bind_tracked(undo.clone());
    tree.keymap_mut()
        .bind(KeyBinding::new(shortcut(&[KeyCode::Tab]), ActionId(11)));
    tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::from_hint("Ctrl+Y").unwrap(),
        ActionId(12),
    ));
    for platform in [
        ShortcutPlatform::MacOs,
        ShortcutPlatform::Windows,
        ShortcutPlatform::Linux,
    ] {
        let catalog = ShortcutCatalog::from_sources(platform, tree.keymap(), tree.commands());
        let conflicts = catalog.conflicts();
        assert_eq!(conflicts.len(), 2);
        assert_eq!(conflicts[0].first().owner(), ShortcutOwner::BuiltinText);
        assert_eq!(conflicts[0].first().label(), "Undo");
        assert_eq!(conflicts[0].second().token(), Some(token));
        assert_eq!(conflicts[0].second().binding(), Some(&undo));
        assert_eq!(
            conflicts[0].strokes(),
            &[KeyStroke::logical(
                character("z"),
                platform.primary_modifiers()
            )]
        );
        assert_eq!(
            conflicts[1].first().owner(),
            ShortcutOwner::BuiltinNavigation
        );
        assert_eq!(conflicts[1].second().action(), Some(ActionId(11)));
        let has = |hint| {
            catalog.entries().iter().any(|entry| {
                entry.action().is_none()
                    && entry
                        .chord()
                        .is_some_and(|chord| chord.label(platform) == hint)
            })
        };
        for hint in [
            "Primary+C",
            "Primary+X",
            "Primary+V",
            "Primary+A",
            "Primary+Shift+Z",
            "Shift+Tab",
            "Escape",
            "Shift+F10",
        ] {
            assert!(has(KeyChord::from_hint(hint).unwrap().label(platform)));
        }
        assert_eq!(
            has("Ctrl+Y".to_owned()),
            platform != ShortcutPlatform::MacOs
        );
        assert_eq!(has("⌃K".to_owned()), platform == ShortcutPlatform::MacOs);
    }
}

#[test]
fn catalog_compares_full_resolved_chords_and_hint_owners_after_remapping() {
    use fret_core::input::{ShortcutCatalog, ShortcutOwner};
    let (mut tree, _, _) = setup();
    let action = ActionId(20);
    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Build"));
    tree.commands_mut()
        .register(CommandDescriptor::new(ActionId(21), "Run").with_shortcut_hint("Ctrl+K Ctrl+B"));
    tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::from_hint("Primary+K").unwrap(),
        action,
    ));
    let catalog = |tree: &UiTree, platform| {
        ShortcutCatalog::from_sources(platform, tree.keymap(), tree.commands())
    };
    assert!(
        catalog(&tree, ShortcutPlatform::Windows)
            .conflicts()
            .is_empty()
    );
    assert!(
        tree.commands_mut()
            .remap(action, KeyChord::from_hint("Primary+k Primary+b"))
    );
    let windows = catalog(&tree, ShortcutPlatform::Windows);
    let conflicts = windows.conflicts();
    let [pair] = conflicts.as_slice() else {
        unreachable!()
    };
    assert_eq!(pair.strokes().len(), 2);
    assert_eq!(pair.first().owner(), ShortcutOwner::KeymapBinding);
    assert_eq!(pair.first().action(), Some(action));
    assert_eq!(pair.second().owner(), ShortcutOwner::CommandHint);
    assert_eq!(pair.second().label(), "Run");
    assert!(
        catalog(&tree, ShortcutPlatform::MacOs)
            .conflicts()
            .is_empty()
    );
}

#[test]
fn catalog_includes_only_live_registered_mount_bindings_with_valid_conditions() {
    use fret_core::{ShortcutCatalog, ShortcutOwner, WhenExpr};
    let (mut tree, root, node) = setup();
    let action = ActionId(31);
    commands(&mut tree, &[action]);
    let chord = shortcut(&[KeyCode::Function(4)]);
    let host = tree
        .keymap_mut()
        .bind_tracked(KeyBinding::new(chord.clone(), ActionId(30)));
    let condition = WhenExpr::Defined("active".into());
    let id = tree.keymap_mut().compile_when(&condition).unwrap();
    let mut mounted = KeyBinding::new(shortcut(&[KeyCode::Function(2)]), action);
    mounted.when = Some(id);
    let unregistered = KeyBinding::new(chord.clone(), ActionId(32));
    assert!(tree.install_keymap(root, vec![mounted.clone(), unregistered]));
    let catalog = |tree: &UiTree| {
        ShortcutCatalog::from_sources(ShortcutPlatform::Linux, tree.keymap(), tree.commands())
    };
    assert!(catalog(&tree).conflicts().is_empty());
    assert!(tree.commands_mut().remap(action, Some(chord.clone())));
    let active = catalog(&tree);
    let conflicts = active.conflicts();
    let [pair] = conflicts.as_slice() else {
        unreachable!()
    };
    assert_eq!(pair.first().token(), Some(host));
    assert_eq!(pair.second().owner(), ShortcutOwner::MountedBinding(root));
    assert_eq!(pair.second().token(), None);
    assert_eq!(pair.second().binding(), Some(&mounted));
    assert_eq!(pair.second().when(), Some(&condition));
    assert_eq!(pair.second().chord(), Some(&chord));
    assert!(tree.keymap_mut().remove_when(id));
    assert!(catalog(&tree).conflicts().is_empty());

    let owner = Arc::new(());
    mounted.when = None;
    assert!(tree.install_owned_keymap(node, vec![mounted], Arc::downgrade(&owner)));
    assert_eq!(catalog(&tree).conflicts().len(), 1);
    drop(owner);
    assert!(catalog(&tree).conflicts().is_empty());
}

#[test]
fn catalog_tracks_sibling_panels_nested_documents_and_global_collisions_in_order() {
    use fret_core::ShortcutCatalog;
    let (mut tree, root, scene) = setup();
    let graph = focusable(&mut tree, root);
    let document = focusable(&mut tree, scene);
    commands(
        &mut tree,
        &[ActionId(1), ActionId(2), ActionId(3), ActionId(4)],
    );
    let save = |id| KeyBinding::new(KeyChord::from_hint("Primary+S").unwrap(), ActionId(id));
    assert!(tree.install_keymap(scene, vec![save(1)]));
    assert!(tree.install_keymap(graph, vec![save(2)]));
    let catalog =
        |tree: &UiTree| ShortcutCatalog::from_sources_with_tree(ShortcutPlatform::Control, tree);
    assert!(catalog(&tree).conflicts().is_empty());
    assert_eq!(
        ShortcutCatalog::from_sources(ShortcutPlatform::Control, tree.keymap(), tree.commands())
            .conflicts()
            .len(),
        1
    );
    assert!(tree.install_keymap(document, vec![save(3), save(4)]));
    tree.keymap_mut().bind(save(0));
    let snapshot = catalog(&tree);
    let pairs: Vec<_> = snapshot
        .conflicts()
        .iter()
        .map(|pair| {
            (
                pair.first().action().unwrap().0,
                pair.second().action().unwrap().0,
            )
        })
        .collect();
    assert_eq!(
        pairs,
        [(0, 1), (0, 2), (0, 3), (1, 3), (0, 4), (1, 4), (3, 4)]
    );
}

#[test]
fn catalog_only_excludes_explicitly_exclusive_tags_on_the_same_route() {
    use fret_core::{KeyRoutePolicy, ShortcutCatalog};
    let (mut tree, _, _) = setup();
    for (id, name) in ["scene", "graph", "scene", "graph"].into_iter().enumerate() {
        let mut binding = KeyBinding::new(
            KeyChord::from_hint("Primary+Z").unwrap(),
            ActionId(id as u32),
        );
        binding.context = Some(ContextTag(name.into()));
        if id == 3 {
            binding.route = KeyRoutePolicy::HoverThenFocus;
        }
        tree.keymap_mut().bind(binding);
    }
    let catalog = ShortcutCatalog::from_sources_with_tree(ShortcutPlatform::Control, &tree);
    assert_eq!(catalog.conflicts().len(), 6);
    let catalog =
        catalog.with_exclusive_tags([ContextTag("scene".into()), ContextTag("graph".into())]);
    assert_eq!(catalog.conflicts().len(), 4);
}

#[test]
fn catalog_excludes_only_proven_disjoint_focus_predicates() {
    use fret_core::{ShortcutCatalog, WhenExpr::*, WhenOperand::*};
    let panel = || Slot("panel".into());
    let scene = Eq(panel(), Value("scene".into()));
    let graph = Eq(panel(), Value("graph".into()));
    let editing = Defined("editing".into());
    let either = Or(Box::new(scene.clone()), Box::new(graph.clone()));
    for (left, right, expected) in [
        (scene.clone(), graph.clone(), 0),
        (scene.clone(), Ne(panel(), Value("scene".into())), 0),
        (editing.clone(), Not(Box::new(editing.clone())), 0),
        (
            And(Box::new(scene.clone()), Box::new(editing.clone())),
            And(Box::new(editing), Box::new(graph)),
            0,
        ),
        (either.clone(), Eq(panel(), Value("timeline".into())), 0),
        (either, scene.clone(), 1),
        (scene, Eq(panel(), Slot("active".into())), 1),
    ] {
        let (mut tree, _, _) = setup();
        for (id, expr) in [(1, &left), (2, &right)] {
            let mut binding =
                KeyBinding::new(KeyChord::from_hint("Primary+S").unwrap(), ActionId(id));
            binding.when = Some(tree.keymap_mut().compile_when(expr).unwrap());
            tree.keymap_mut().bind(binding);
        }
        let catalog = ShortcutCatalog::from_sources_with_tree(ShortcutPlatform::Control, &tree);
        assert_eq!(catalog.conflicts().len(), expected, "{left:?} vs {right:?}");
    }
}

#[test]
fn catalog_keeps_exclusive_conditions_on_independent_hover_and_focus_routes() {
    use fret_core::{KeyRoutePolicy, ShortcutCatalog, WhenExpr};
    let (mut tree, _, _) = setup();
    let active = WhenExpr::Defined("active".into());
    let inactive = WhenExpr::Not(Box::new(active.clone()));
    for (action, route, condition) in [
        (ActionId(1), KeyRoutePolicy::HoverThenFocus, active),
        (ActionId(2), KeyRoutePolicy::Focus, inactive.clone()),
        (ActionId(3), KeyRoutePolicy::HoverThenFocus, inactive),
    ] {
        let mut binding = KeyBinding::new(shortcut(&[KeyCode::Function(7)]), action);
        binding.route = route;
        binding.when = Some(tree.keymap_mut().compile_when(&condition).unwrap());
        tree.keymap_mut().bind(binding);
    }
    let catalog =
        ShortcutCatalog::from_sources(ShortcutPlatform::Linux, tree.keymap(), tree.commands());
    assert_eq!(catalog.conflicts().len(), 3);
}

#[test]
fn catalog_matches_physical_ascii_keypad_and_dead_key_aliases_in_either_order() {
    use fret_core::{PhysicalKey, ShortcutCatalog};
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let locked = Modifiers {
        caps_lock: true,
        ..ctrl
    };
    let physical = KeyStroke::physical(PhysicalKey::from_ascii(b'K').unwrap(), locked);
    for (left, right, expected) in [
        (
            physical.clone(),
            KeyStroke::logical(character("k"), ctrl),
            1,
        ),
        (
            physical.clone(),
            KeyStroke::logical(character("K"), ctrl),
            1,
        ),
        (
            physical.clone(),
            KeyStroke::logical(character("j"), ctrl),
            0,
        ),
        (
            physical,
            KeyStroke::logical(character("k"), Modifiers::default()),
            0,
        ),
        (
            KeyStroke::physical(PhysicalKey(0x59), ctrl),
            KeyStroke::logical(KeyCode::Numpad1, ctrl),
            1,
        ),
        (
            KeyStroke::logical(KeyCode::Dead(Some('É')), ctrl),
            KeyStroke::logical(character("é"), ctrl),
            1,
        ),
    ] {
        for strokes in [[&left, &right], [&right, &left]] {
            let (mut tree, _, _) = setup();
            for (action, stroke) in [ActionId(1), ActionId(2)].into_iter().zip(strokes) {
                tree.keymap_mut()
                    .bind(KeyBinding::new(KeyChord::single(stroke.clone()), action));
            }
            let catalog = ShortcutCatalog::from_sources(
                ShortcutPlatform::Windows,
                tree.keymap(),
                tree.commands(),
            );
            assert_eq!(catalog.conflicts().len(), expected, "{left:?} vs {right:?}");
        }
    }
}

#[test]
fn catalog_proves_exclusive_slot_conditions_but_allows_nested_tags() {
    use fret_core::{ShortcutCatalog, UiValue, WhenExpr, WhenOperand};
    let (mut tree, _, _) = setup();
    let slot = || WhenOperand::Slot("mode".into());
    let value = |number| WhenOperand::Value(UiValue::I64(number));
    let first = WhenExpr::Eq(slot(), value(1));
    let second = WhenExpr::Eq(value(2), slot());
    let conditions = [
        first.clone(),
        second.clone(),
        WhenExpr::Not(Box::new(first.clone())),
        WhenExpr::Or(Box::new(first), Box::new(second)),
        WhenExpr::And(
            Box::new(WhenExpr::Ge(slot(), value(3))),
            Box::new(WhenExpr::Defined("document".into())),
        ),
    ];
    let mut ids = Vec::new();
    for (index, condition) in conditions.iter().enumerate() {
        let mut binding =
            KeyBinding::new(shortcut(&[KeyCode::Function(7)]), ActionId(index as u32));
        let id = tree.keymap_mut().compile_when(condition).unwrap();
        binding.when = Some(id);
        binding.context = Some(ContextTag(format!("tag{index}").into()));
        tree.keymap_mut().bind(binding);
        ids.push(id);
    }
    let catalog =
        ShortcutCatalog::from_sources(ShortcutPlatform::Linux, tree.keymap(), tree.commands());
    let pairs: Vec<_> = catalog
        .conflicts()
        .iter()
        .map(|pair| {
            (
                pair.first().action().unwrap().0,
                pair.second().action().unwrap().0,
            )
        })
        .collect();
    assert_eq!(pairs, [(1, 2), (0, 3), (1, 3), (2, 3), (2, 4)]);
    assert!(tree.keymap_mut().remove_when(ids[3]));
    let catalog =
        ShortcutCatalog::from_sources(ShortcutPlatform::Linux, tree.keymap(), tree.commands());
    assert_eq!(catalog.conflicts().len(), 2);
    assert_eq!(catalog.conflicts()[0].first().when(), Some(&conditions[1]));
}

#[test]
fn another_seats_capture_or_transfer_preserves_live_chords_and_their_timeout() {
    use fret_core::input::{DragKindId, DragPayload, PointerCapture};
    use fret_core::{
        InputDeviceId, PhysicalSequenceId, PointerButton, PointerId, PointerSequenceKey,
    };

    let second = SeatId(1);
    let device = InputDeviceId(2);
    for transfer in [false, true] {
        let (mut tree, surface, primary_target) = setup();
        assert!(!tree.advance_keymap_clock(std::time::Duration::ZERO));
        let drag_target = focusable(&mut tree, surface);
        assert!(tree.set_focus_for_seat(surface, second, drag_target));
        tree.set_pointer_device_seat(device, second);
        let [fallback, complete, other] = [ActionId(1), ActionId(2), ActionId(3)];
        commands(&mut tree, &[fallback, complete, other]);
        assert!(tree.install_keymap(
            surface,
            vec![
                KeyBinding::new(shortcut(&[KeyCode::Function(2)]), fallback),
                KeyBinding::new(
                    shortcut(&[KeyCode::Function(2), KeyCode::Function(3)]),
                    complete
                ),
                KeyBinding::new(shortcut(&[KeyCode::GamepadL1, KeyCode::GamepadR1]), other),
            ],
        ));
        let gamepad = |tree: &mut UiTree, button| {
            tree.dispatch(
                surface,
                InputEvent::GamepadButton {
                    seat: second,
                    button,
                    pressed: true,
                    repeat: false,
                },
                Default::default(),
            )
        };
        assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
        assert!(gamepad(&mut tree, KeyCode::GamepadL1).consumed);
        assert_eq!(tree.pending_key_chords().count(), 2);

        let pointer = PointerId::Mouse;
        let button = PointerButton::Primary;
        if transfer {
            tree.set_drag_source(drag_target, Some(DragPayload::new(DragKindId(7), 42)));
            let key = PointerSequenceKey {
                device,
                pointer,
                button,
                sequence: PhysicalSequenceId(1),
            };
            let gesture = tree
                .begin_pointer_sequence(surface, second, key, [0.0; 2], 1)
                .unwrap();
            tree.register_transfer_drag_candidate(gesture, drag_target, 1, 6.0, false)
                .unwrap();
            assert!(tree.seal_pointer_sequence(gesture).is_empty());
            let _ = tree.advance_pointer_sequence(key, [20.0, 0.0], 2);
            assert!(tree.transfer_drag(key).is_some());
        } else {
            assert!(
                tree.capture_pointer(
                    CaptureRequest::pointer(PointerCapture {
                        id: pointer,
                        target: drag_target,
                        button,
                        pointer_lock: false,
                        cancel_on_escape: false
                    })
                    .with_device(device)
                )
            );
            assert!(tree.transfer_pointer_capture_for_device(device, pointer, primary_target));
        }

        assert_eq!(
            tree.pending_key_chords()
                .map(|chord| chord.seat)
                .collect::<Vec<_>>(),
            [SeatId::PRIMARY],
        );
        let _ = gamepad(&mut tree, KeyCode::GamepadR1);
        assert!(tree.pending_actions().is_empty());
        assert!(key(&mut tree, surface, KeyCode::Function(3)).consumed);
        assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
        assert!(tree.advance_keymap_clock(std::time::Duration::from_secs(1)));
        assert_eq!(action_ids(&mut tree), [complete, fallback]);
    }
}

fn character(name: &str) -> KeyCode {
    KeyCode::Character(name.into())
}

fn shortcut(keys: &[KeyCode]) -> KeyChord {
    KeyChord::new(
        keys.iter()
            .cloned()
            .map(|key| KeyStroke::logical(key, Modifiers::default()).into()),
    )
    .unwrap()
}

fn key(tree: &mut UiTree, surface: NodeId, code: KeyCode) -> InputResponse {
    tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(code, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    )
}

fn setup() -> (UiTree, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let node = focusable(&mut tree, surface);
    tree.set_focus(Some(node));
    (tree, surface, node)
}

fn focusable(tree: &mut UiTree, parent: NodeId) -> NodeId {
    tree.spawn_child(
        parent,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.focus_mode = fret_core::FocusMode::All;
        }),
    )
    .unwrap()
}

fn commands(tree: &mut UiTree, ids: &[ActionId]) {
    let registry = tree.commands_mut();
    for &id in ids {
        registry.register(CommandDescriptor::new(id, "Test command"));
    }
}

fn action_ids(tree: &mut UiTree) -> Vec<ActionId> {
    tree.drain_actions()
        .map(|action| match action {
            UiAction::Trigger { action, .. } => action,
            unexpected => panic!("unexpected action {unexpected:?}"),
        })
        .collect()
}

#[test]
fn longer_chords_win_and_timeout_uses_the_last_complete_prefix() {
    let (mut tree, surface, _) = setup();
    let [a, ab, abcd] = [ActionId(1), ActionId(2), ActionId(3)];
    commands(&mut tree, &[a, ab, abcd]);
    let bindings = [
        (&["a"][..], a),
        (&["a", "b"], ab),
        (&["a", "b", "c", "d"], abcd),
    ]
    .into_iter()
    .map(|(keys, action)| {
        let keys = keys.iter().map(|&key| character(key)).collect::<Vec<_>>();
        KeyBinding::new(shortcut(&keys), action)
    })
    .collect();
    assert!(tree.install_keymap(surface, bindings));

    assert!(key(&mut tree, surface, character("a")).consumed);
    assert!(tree.has_active_animations());
    let pending = tree.pending_key_chord().unwrap();
    assert_eq!(pending.surface, surface);
    assert_eq!(pending.seat, SeatId::PRIMARY);
    assert_eq!(pending.fallback_action, Some(a));
    assert_eq!(pending.label(ShortcutPlatform::Control), "A");
    assert!(tree.wants_keyboard(surface));
    assert!(tree.tick_animations(0.75));
    let repeat = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(character("a"), Modifiers::default()),
            repeat: true,
        },
        Default::default(),
    );
    assert!(repeat.consumed);
    assert_eq!(tree.pending_key_chord().unwrap().remaining_seconds, 0.25);
    for stroke in ["b", "c", "d"] {
        assert!(key(&mut tree, surface, character(stroke)).consumed);
    }
    assert!(tree.pending_key_chord().is_none());
    assert_eq!(action_ids(&mut tree), [abcd]);

    for stroke in ["a", "b", "c"] {
        assert!(key(&mut tree, surface, character(stroke)).consumed);
    }
    assert_eq!(tree.pending_key_chord().unwrap().fallback_action, Some(ab));
    assert!(tree.pending_actions().is_empty());
    assert!(tree.tick_animations(1.0));
    assert!(tree.pending_key_chord().is_none());
    assert_eq!(action_ids(&mut tree), [ab]);

    assert!(key(&mut tree, surface, character("a")).consumed);
    assert!(tree.tick_animations(1.0));
    assert_eq!(action_ids(&mut tree), [a]);
}

#[test]
fn mismatched_stroke_runs_the_normal_key_route_once() {
    let (mut tree, surface, node) = setup();
    let mut policy = fret_core::ChordPolicy::default();
    policy.miss_policy = fret_core::ChordMissPolicy::Replay;
    tree.set_chord_policy(policy);
    let [short, long, standalone, ordinary] = [ActionId(1), ActionId(2), ActionId(3), ActionId(4)];
    commands(&mut tree, &[short, long, standalone]);
    tree.set_event_actions(node, &[(EventKind::KeyDown, ordinary)]);
    assert!(tree.install_keymap(
        surface,
        vec![
            KeyBinding::new(shortcut(&[character("a")]), short),
            KeyBinding::new(
                shortcut(&[character("a"), character("b"), character("c")]),
                long
            ),
            KeyBinding::new(shortcut(&[character("s")]), standalone),
        ]
    ));

    assert!(key(&mut tree, surface, character("a")).consumed);
    assert!(key(&mut tree, surface, character("x")).consumed);
    assert_eq!(action_ids(&mut tree), [ordinary]);
    assert!(tree.pending_key_chord().is_none());
    assert!(!tree.tick_animations(1.0));

    assert!(key(&mut tree, surface, character("a")).consumed);
    assert!(key(&mut tree, surface, character("s")).consumed);
    assert_eq!(action_ids(&mut tree), [standalone]);
}

#[test]
fn timeout_rechecks_enablement_and_invalidates_the_pending_status() {
    let (mut tree, surface, _) = setup();
    let [short, long] = [ActionId(1), ActionId(2)];
    let enabled = Arc::new(AtomicBool::new(true));
    let host_state = Arc::clone(&enabled);
    tree.commands_mut().register(
        CommandDescriptor::new(short, "Short")
            .with_enablement(move |_, _, _| host_state.load(Ordering::Relaxed)),
    );
    commands(&mut tree, &[long]);
    assert!(tree.install_keymap(
        surface,
        vec![
            KeyBinding::new(shortcut(&[character("a")]), short),
            KeyBinding::new(
                shortcut(&[character("a"), character("b"), character("c")]),
                long
            ),
        ]
    ));
    assert!(key(&mut tree, surface, character("a")).consumed);
    assert_eq!(
        tree.pending_key_chord().unwrap().fallback_action,
        Some(short)
    );
    enabled.store(false, Ordering::Relaxed);
    assert!(tree.tick_animations(1.0));
    assert!(tree.pending_key_chord().is_none());
    assert!(tree.pending_actions().is_empty());
    assert!(tree.take_anim_frame_request());
    assert!(key(&mut tree, surface, character("a")).consumed);
    assert_eq!(
        tree.pending_key_chord().unwrap().fallback_action,
        Some(short)
    );
    assert!(tree.tick_animations(1.0));
    assert!(tree.pending_key_chord().is_none());
    assert_eq!(
        tree.last_shortcut_availability(),
        Some(&CommandAvailability::Disabled { reason: None })
    );
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn replacing_and_uninstalling_keymaps_are_local_to_the_mount() {
    let (mut tree, surface, first) = setup();
    let second = focusable(&mut tree, surface);
    for node in [first, second] {
        tree.set_key_context(node, Some(ContextTag("editor".into())));
    }
    let [a, b, c] = [ActionId(1), ActionId(2), ActionId(3)];
    commands(&mut tree, &[a, b, c]);
    let binding = |action, keys: &[u8]| {
        let keys = keys
            .iter()
            .copied()
            .map(KeyCode::Function)
            .collect::<Vec<_>>();
        let mut binding = KeyBinding::new(shortcut(&keys), action);
        binding.context = Some(ContextTag("editor".into()));
        binding
    };
    assert!(tree.install_keymap(first, vec![binding(a, &[2]), binding(c, &[2, 3, 5])]));
    assert!(tree.install_keymap(second, vec![binding(b, &[2])]));
    assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
    assert!(tree.pending_key_chord().is_some());
    assert!(tree.install_keymap(second, vec![binding(b, &[2])]));
    assert!(tree.pending_key_chord().is_some());
    assert!(tree.install_keymap(first, vec![binding(a, &[4])]));
    assert!(tree.pending_key_chord().is_none());
    assert!(!tree.tick_animations(1.0));
    assert!(!key(&mut tree, surface, KeyCode::Function(2)).consumed);
    assert!(key(&mut tree, surface, KeyCode::Function(4)).consumed);
    assert_eq!(action_ids(&mut tree), [a]);

    tree.set_focus(Some(second));
    assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
    assert!(!key(&mut tree, surface, KeyCode::Function(4)).consumed);
    assert_eq!(action_ids(&mut tree), [b]);
    assert!(tree.uninstall_keymap(first));
    tree.set_focus(Some(first));
    assert!(!key(&mut tree, surface, KeyCode::Function(4)).consumed);
    assert!(tree.remove_subtree(second));
    assert!(!tree.uninstall_keymap(second));
    assert!(!tree.install_keymap(second, vec![binding(b, &[2])]));
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn dropping_a_mount_owner_retires_its_chord_with_the_root_still_live() {
    let (mut tree, surface, mount) = setup();
    let [short, long] = [ActionId(1), ActionId(2)];
    commands(&mut tree, &[short, long]);
    let bindings = vec![
        KeyBinding::new(shortcut(&[KeyCode::Function(2)]), short),
        KeyBinding::new(
            shortcut(&[
                KeyCode::Function(2),
                KeyCode::Function(3),
                KeyCode::Function(4),
            ]),
            long,
        ),
    ];
    let lease = Arc::new(());
    let owner = Arc::downgrade(&lease);
    assert!(tree.install_owned_keymap(mount, bindings, owner.clone()));
    assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
    assert!(tree.pending_key_chord().is_some());
    drop(lease);
    assert!(tree.kind(mount).is_some());
    assert_eq!(tree.focused(), Some(mount));
    assert!(tree.pending_key_chord().is_none());
    assert!(!tree.tick_animations(1.0));
    assert!(!key(&mut tree, surface, KeyCode::Function(2)).consumed);
    assert!(tree.pending_actions().is_empty());

    let direct = KeyBinding::new(shortcut(&[KeyCode::Function(2)]), short);
    assert!(tree.install_keymap(mount, vec![direct]));
    assert!(!tree.install_owned_keymap(mount, Vec::new(), owner));
    assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
    assert_eq!(action_ids(&mut tree), [short]);
}

#[test]
fn dropping_an_inner_owner_preserves_a_matching_outer_chord() {
    let (mut tree, surface, inner) = setup();
    let [outer, nested] = [ActionId(1), ActionId(2)];
    commands(&mut tree, &[outer, nested]);
    let binding = |first, second, action| {
        KeyBinding::new(
            shortcut(&[KeyCode::Function(first), KeyCode::Function(second)]),
            action,
        )
    };
    assert!(tree.install_keymap(surface, vec![binding(2, 3, outer)]));
    for first in [4, 2] {
        let lease = Arc::new(());
        assert!(tree.install_owned_keymap(
            inner,
            vec![binding(first, 5, nested)],
            Arc::downgrade(&lease)
        ));
        assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
        drop(lease);
        assert!(tree.pending_key_chord().is_some());
        assert!(key(&mut tree, surface, KeyCode::Function(3)).consumed);
        assert_eq!(action_ids(&mut tree), [outer]);
    }
}

#[test]
fn a_live_outer_fallback_times_out_after_the_inner_continuation_is_revoked() {
    let (mut tree, surface, inner) = setup();
    let [outer, nested] = [ActionId(1), ActionId(2)];
    commands(&mut tree, &[outer, nested]);
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding::new(shortcut(&[KeyCode::Function(2)]), outer)]
    ));
    let lease = Arc::new(());
    assert!(tree.install_owned_keymap(
        inner,
        vec![KeyBinding::new(
            shortcut(&[KeyCode::Function(2), KeyCode::Function(5),]),
            nested
        )],
        Arc::downgrade(&lease)
    ));
    assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
    drop(lease);
    assert_eq!(
        tree.pending_key_chord().unwrap().fallback_action,
        Some(outer)
    );
    assert!(tree.tick_animations(1.0));
    assert_eq!(action_ids(&mut tree), [outer]);
}

#[test]
fn a_modal_or_active_ime_cancels_the_waiting_shortcut_without_firing_it() {
    let (mut tree, surface, focused) = setup();
    let [short, long] = [ActionId(1), ActionId(2)];
    commands(&mut tree, &[short, long]);
    tree.set_shortcut_platform(ShortcutPlatform::Control);
    let primary = ShortcutStroke {
        stroke: KeyStroke::logical(character("k"), Modifiers::default()),
        primary: true,
    };
    let long_chord = KeyChord::new([
        primary.clone(),
        KeyStroke::logical(character("x"), Modifiers::default()).into(),
        KeyStroke::logical(character("y"), Modifiers::default()).into(),
    ])
    .unwrap();
    assert!(tree.install_keymap(
        surface,
        vec![
            KeyBinding {
                allow_in_text_input: true,
                ..KeyBinding::new(KeyChord::single(primary), short)
            },
            KeyBinding {
                allow_in_text_input: true,
                ..KeyBinding::new(long_chord, long)
            },
        ]
    ));
    let prefix = |tree: &mut UiTree| {
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    character("k"),
                    ShortcutPlatform::Control.primary_modifiers(),
                ),
                repeat: false,
            },
            Default::default(),
        )
    };
    assert!(prefix(&mut tree).consumed);
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert!(tree.pending_key_chord().is_none());
    let _ = prefix(&mut tree);
    assert!(tree.pending_key_chord().is_none());
    assert!(!tree.tick_animations(1.0));
    assert!(tree.close_layer(modal));

    let editor = tree
        .spawn_child(
            surface,
            NodeKind::Text("text".into()),
            NodeStyle::default().with(|style| {
                style.focus_mode = fret_core::FocusMode::All;
            }),
        )
        .unwrap();
    tree.set_focus(Some(editor));
    tree.set_text_editing(editor, true);
    assert!(prefix(&mut tree).consumed);
    assert!(tree.pending_key_chord().is_some());
    assert!(
        tree.dispatch(
            surface,
            InputEvent::TextCommit("あ".into()),
            Default::default()
        )
        .consumed
    );
    assert!(tree.pending_key_chord().is_none());
    let _ = tree.tick_animations(1.0);
    assert!(tree.pending_actions().is_empty());

    assert!(prefix(&mut tree).consumed);
    assert!(tree.pending_key_chord().is_some());
    assert!(
        tree.dispatch(
            surface,
            InputEvent::ImePreedit {
                text: "你".into(),
                selection_utf16: None,
            },
            Default::default()
        )
        .consumed
    );
    assert!(tree.pending_key_chord().is_none());
    let _ = prefix(&mut tree);
    assert!(tree.pending_key_chord().is_none());
    assert!(
        tree.dispatch(
            surface,
            InputEvent::TextCommit("你".into()),
            Default::default()
        )
        .consumed
    );
    let _ = tree.tick_animations(1.0);
    assert!(tree.pending_actions().is_empty());
    tree.set_focus(Some(focused));
    assert!(prefix(&mut tree).consumed);
    assert!(tree.tick_animations(1.0));
    assert_eq!(action_ids(&mut tree), [short]);
}

#[test]
fn unrelated_overlays_leave_the_prefix_in_its_own_surface() {
    let (mut tree, surface, _) = setup();
    let action = ActionId(1);
    commands(&mut tree, &[action]);
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding::new(
            shortcut(&[KeyCode::Function(2), KeyCode::Function(3)]),
            action,
        )]
    ));
    let tooltip = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(tooltip, LayerKind::Tooltip),
    ))
    .unwrap();
    assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
    assert!(tree.close_layer(tooltip));
    let other_surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        other_surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert_eq!(tree.pending_key_chord().unwrap().surface, surface);
    assert!(key(&mut tree, surface, KeyCode::Function(3)).consumed);
    assert_eq!(action_ids(&mut tree), [action]);
}

#[test]
fn catalog_overlay_routes_stop_at_layer_root_and_follow_captured_opener_chain() {
    use fret_core::{ShortcutCatalog, behaviors::OpenPresentation};
    let (mut tree, surface, declared_parent) = setup();
    let focused_panel = focusable(&mut tree, surface);
    let popover = focusable(&mut tree, declared_parent);
    let nested = focusable(&mut tree, declared_parent);
    commands(
        &mut tree,
        &[ActionId(1), ActionId(2), ActionId(3), ActionId(4)],
    );
    let bind = |id| KeyBinding::new(KeyChord::from_hint("Primary+S").unwrap(), ActionId(id));
    assert!(tree.install_keymap(declared_parent, vec![bind(1)]));
    assert!(tree.install_keymap(focused_panel, vec![bind(2)]));
    assert!(tree.install_keymap(popover, vec![bind(3)]));
    assert!(tree.install_keymap(nested, vec![bind(4)]));

    // Focus panel B before opening popover (which is a DOM child of declared_parent).
    tree.set_focus(Some(focused_panel));
    tree.open_presentation(OpenPresentation::surface(
        surface,
        Layer::new(popover, LayerKind::Popover).with(|layer| layer.initial_focus = Some(popover)),
    ))
    .unwrap();
    assert_eq!(tree.focused(), Some(popover));

    // Open a nested popover from the first popover so its opener chain spans popover -> focused_panel.
    tree.open_presentation(OpenPresentation::surface(
        surface,
        Layer::new(nested, LayerKind::Popover).with(|layer| layer.initial_focus = Some(nested)),
    ))
    .unwrap();
    assert_eq!(tree.focused(), Some(nested));

    let catalog = ShortcutCatalog::from_sources_with_tree(ShortcutPlatform::Control, &tree);
    let pairs: Vec<_> = catalog
        .conflicts()
        .iter()
        .map(|pair| {
            (
                pair.first().action().unwrap().0,
                pair.second().action().unwrap().0,
            )
        })
        .collect();
    // declared_parent (1) is cut off at the overlay layer roots (3, 4);
    // focused_panel (2) is reached via the captured focus opener chain of (3) and (4);
    // (3) is reached via (4)'s captured opener.
    assert_eq!(pairs, [(2, 3), (2, 4), (3, 4)]);
}

#[test]
fn catalog_does_not_treat_gamepad_hover_then_focus_chords_as_hover_routable() {
    use fret_core::{KeyRoutePolicy, ShortcutCatalog, WhenExpr};
    let (mut tree, surface, left) = setup();
    let right = focusable(&mut tree, surface);
    commands(&mut tree, &[ActionId(1), ActionId(2)]);
    let active = WhenExpr::Defined("active".into());
    let inactive = WhenExpr::Not(Box::new(active.clone()));

    let mut pad_left = KeyBinding::new(shortcut(&[KeyCode::GamepadL1]), ActionId(1));
    pad_left.route = KeyRoutePolicy::HoverThenFocus;
    let mut pad_right = KeyBinding::new(shortcut(&[KeyCode::GamepadL1]), ActionId(2));
    pad_right.route = KeyRoutePolicy::HoverThenFocus;
    assert!(tree.install_keymap(left, vec![pad_left]));
    assert!(tree.install_keymap(right, vec![pad_right]));

    let mut host_active = KeyBinding::new(
        shortcut(&[KeyCode::GamepadL1, KeyCode::GamepadR1]),
        ActionId(10),
    );
    host_active.route = KeyRoutePolicy::HoverThenFocus;
    host_active.when = Some(tree.keymap_mut().compile_when(&active).unwrap());
    let mut host_inactive = KeyBinding::new(
        shortcut(&[KeyCode::GamepadL1, KeyCode::GamepadR1]),
        ActionId(11),
    );
    host_inactive.route = KeyRoutePolicy::HoverThenFocus;
    host_inactive.when = Some(tree.keymap_mut().compile_when(&inactive).unwrap());
    tree.keymap_mut().bind(host_active);
    tree.keymap_mut().bind(host_inactive);

    let catalog = ShortcutCatalog::from_sources_with_tree(ShortcutPlatform::Control, &tree);
    assert!(
        catalog.conflicts().is_empty(),
        "gamepad chords never route via hover: {:?}",
        catalog.conflicts()
    );
}

#[test]
fn catalog_joint_sat_proves_distributive_when_exclusion_without_false_positives() {
    use fret_core::{ShortcutCatalog, WhenExpr::*};
    let a = Box::new(Defined("a".into()));
    let b = Box::new(Defined("b".into()));
    let distributive = And(
        Box::new(Or(a.clone(), b.clone())),
        Box::new(Or(a.clone(), Box::new(Not(b)))),
    );
    let not_a = Not(a.clone());

    for (first, second, expected) in [
        (&distributive, &not_a, 0),
        (&not_a, &distributive, 0),
        (&distributive, a.as_ref(), 1),
    ] {
        let (mut tree, _, _) = setup();
        for (id, expr) in [(ActionId(1), first), (ActionId(2), second)] {
            let mut binding = KeyBinding::new(KeyChord::from_hint("Primary+S").unwrap(), id);
            binding.when = Some(tree.keymap_mut().compile_when(expr).unwrap());
            tree.keymap_mut().bind(binding);
        }
        let catalog = ShortcutCatalog::from_sources_with_tree(ShortcutPlatform::Control, &tree);
        assert_eq!(catalog.conflicts().len(), expected);
    }
}

#[test]
fn retiring_the_sampled_route_clears_axes_and_chord_even_after_focus_recovery() {
    use fret_core::{GamepadAxis, InputRoutePolicy, PseudoState, layout::Display};
    for change in ["disabled", "hidden", "modal", "engine"] {
        let (mut tree, surface, focused) = setup();
        let action = ActionId(1);
        commands(&mut tree, &[action]);
        assert!(tree.install_keymap(
            surface,
            vec![KeyBinding::new(
                shortcut(&[KeyCode::Function(2), KeyCode::Function(3)]),
                action,
            )]
        ));
        assert!(key(&mut tree, surface, KeyCode::Function(2)).consumed);
        let seat = SeatId::PRIMARY;
        let axis = GamepadAxis::LeftStickX;
        let _ = tree.dispatch(
            surface,
            InputEvent::GamepadAxis {
                seat,
                axis,
                value: 1.0,
            },
            Default::default(),
        );
        assert!(tree.pending_key_chord().is_some());
        assert_eq!(tree.gamepad_axis(seat, axis), 1.0);
        match change {
            "disabled" => tree.set_pseudo_state(focused, PseudoState::DISABLED, true),
            "hidden" => tree
                .node_mut(focused)
                .unwrap()
                .edit_style(|style| style.display = Display::None)
                .unwrap(),
            "modal" => {
                let modal = focusable(&mut tree, surface);
                tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    surface,
                    Layer::new(modal, LayerKind::Modal)
                        .with(|layer| layer.initial_focus = Some(modal)),
                ))
                .unwrap();
            }
            _ => {
                tree.set_active_stack_scope(focused, Some(InputRoutePolicy::EngineOnly));
            }
        }
        assert_eq!(tree.gamepad_axis(seat, axis), 0.0, "{change}");
        assert!(tree.pending_key_chord().is_none(), "{change}");
        let _ = tree.tick_animations(1.0);
        assert!(action_ids(&mut tree).is_empty());
    }
}
