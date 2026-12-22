use std::time::Duration;

use fret_base::RowKey;
use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, Modifiers, PointerId, PseudoState,
    RoutingVerdict, SeatId, UiAction,
    behaviors::{DismissReason, LayerKind},
    semantics::SemanticsRole,
    text::TextContent,
};
use fret_data::{DataStore, UiValue, patch::MountOptions};
use fret_game::{
    chat::{CHAT_INPUT_KEY, CHAT_JUMP_LATEST_KEY, CHAT_LOG_KEY, ChatOverlay, ChatTiming},
    prompts::{GamepadGlyphStyle, SeatBindingMap, UnifiedBinding},
    stack::{
        ActionDispatchOutcome, ActionTrigger, ActivatableStack, CancelOutcome, InputRoutePolicy,
        LayerActionBinding, modal_input,
    },
};
use fret_test::{Finder, FretTester};

use super::{assert_action, craft_harness, keyed, only, package_fixtures, required_bounds};

fn mount_builtin_story(uri: &str, size: (f32, f32), input_roles: &[(&str, SeatId)]) -> FretTester {
    let mut ui = FretTester::mount_with_options(
        package_fixtures::load(uri),
        "Story",
        size,
        package_fixtures::standard_tags(),
        DataStore::new(),
        MountOptions {
            input_roles: input_roles
                .iter()
                .map(|&(name, seat)| (name.into(), seat))
                .collect(),
            ..MountOptions::default()
        },
    )
    .unwrap_or_else(|error| panic!("{uri}: {error}"));
    ui.pump_until_settled().unwrap();
    ui
}

fn live_modal_count(ui: &FretTester) -> usize {
    ui.tree
        .surface_layers(ui.root())
        .filter(|layer| layer.kind == LayerKind::Modal)
        .count()
}

fn chat_messages(range: std::ops::RangeInclusive<u64>) -> UiValue {
    UiValue::List(
        range
            .map(|id| {
                craft_harness::record([
                    ("id", id.into()),
                    (
                        "author",
                        UiValue::from(if id % 2 == 0 { "Iris" } else { "Moss" }),
                    ),
                    (
                        "body",
                        UiValue::from(format!("Message #{id}: holding relay sector {id}.")),
                    ),
                ])
            })
            .collect(),
    )
}

fn has_plain_text(ui: &FretTester, subtree: fret_core::NodeId, expected: &str) -> bool {
    let mut stack = vec![subtree];
    while let Some(id) = stack.pop() {
        if ui.tree.eligibility(id).is_painted()
            && matches!(ui.tree.text_content(id), Some(TextContent::Plain(text)) if text == expected)
        {
            return true;
        }
        stack.extend_from_slice(ui.tree.children(id));
    }
    false
}

#[test]
fn game_menu_reorder_preserves_focus_selection_and_exact_row_key_actions() {
    const RESUME: u64 = (1_u64 << 53) + 1;
    const SETTINGS: u64 = RESUME + 1;
    let item = |id: u64, label: &str| {
        craft_harness::record([("id", id.into()), ("caption", UiValue::from(label))])
    };
    let resume = item(RESUME, "Resume patrol");
    let settings = item(SETTINGS, "Controller settings");
    let mut store = DataStore::new();
    let items = store.path("menu.items");
    let selected = store.path("menu.selected");
    assert!(store.set(items, vec![resume.clone(), settings.clone()].into()));
    assert!(store.set(selected, RESUME.into()));
    let mut ui =
        craft_harness::SceneBuilder::new(include_str!("../fixtures/team_game.fret"), [420, 300])
            .store(store)
            .mount();
    let resume_button = Finder::Label("Resume patrol");
    let settings_button = Finder::Label("Controller settings");
    let a = only(&ui, &resume_button);
    let b = only(&ui, &settings_button);
    let occupant = ui.tree.occupant_id(a).unwrap();
    assert!(ui.tree.set_focus_in(ui.root(), a));

    for (before, rows) in [
        (true, vec![resume.clone(), settings.clone()]),
        (false, vec![settings, resume]),
    ] {
        let _ = ui.store.set(items, rows.into());
        ui.pump_until_settled().unwrap();
        assert_eq!(only(&ui, &resume_button), a);
        assert_eq!(only(&ui, &settings_button), b);
        assert_eq!(ui.tree.occupant_id(a), Some(occupant));
        assert_eq!(ui.tree.focused(), Some(a));
        assert_eq!(
            required_bounds(&ui, a).y < required_bounds(&ui, b).y,
            before
        );
        assert!(ui.tree.pseudo_state(a).contains(PseudoState::SELECTED));
        assert!(!ui.tree.pseudo_state(b).contains(PseudoState::SELECTED));
        let stroke = KeyStroke::logical(KeyCode::Enter, Modifiers::default());
        ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        ui.dispatch(InputEvent::KeyUp { stroke });
        ui.pump_until_settled().unwrap();
        assert_action(&mut ui, "menu.pick", Some(RESUME.into()));
    }
    ui.click(&settings_button, true).unwrap();
    ui.pump_until_settled().unwrap();
    assert_action(&mut ui, "menu.pick", Some(SETTINGS.into()));
}

#[test]
fn pause_menu_story_dismisses_on_escape_and_gamepad_cancel_to_zero_overlays() {
    let mut ui = mount_builtin_story(
        "@fret_ui/stories/src/game/pause_menu.fret",
        (960.0, 360.0),
        &[],
    );
    assert_eq!(live_modal_count(&ui), 1);

    // Escape closes the pause dialog cleanly to 0 live overlays.
    let esc_resp = ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
        repeat: false,
    });
    assert!(esc_resp.consumed);
    assert_ne!(esc_resp.verdict, RoutingVerdict::PassToEngine);
    let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].reason, DismissReason::Escape);
    assert_eq!(attempts[0].seat, SeatId::PRIMARY);
    assert!(ui.tree.resolve_dismiss_attempt(attempts[0], true));
    ui.pump_until_settled().unwrap();
    assert_eq!(live_modal_count(&ui), 0);
    assert!(ui.tree.find_by_key(ui.root(), "game-pause").is_none());

    // Reopen and dismiss via GamepadEast (Cancel).
    ui.click(&Finder::Key("pause-open"), true).unwrap();
    ui.pump_until_settled().unwrap();
    assert_eq!(live_modal_count(&ui), 1);

    let pad_resp = ui.dispatch(modal_input(InputEvent::GamepadButton {
        seat: SeatId::PRIMARY,
        button: KeyCode::GamepadEast,
        pressed: true,
        repeat: false,
    }));
    assert!(pad_resp.consumed);
    assert_ne!(pad_resp.verdict, RoutingVerdict::PassToEngine);
    let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].seat, SeatId::PRIMARY);
    assert!(ui.tree.resolve_dismiss_attempt(attempts[0], true));
    ui.pump_until_settled().unwrap();
    assert_eq!(live_modal_count(&ui), 0);
}

#[test]
fn hud_kit_suite_seat_two_pause_dismisses_only_on_seat_two_cancel() {
    let seat2 = SeatId(1);
    let mut ui = mount_builtin_story(
        "@fret_ui/stories/src/game/hud_kit_suite.fret",
        (1024.0, 816.0),
        &[("player_two", seat2)],
    );
    assert_eq!(live_modal_count(&ui), 0);

    // Open Seat-2's pause modal using Seat-2's own input while Seat 1 stays focused in Seat-1 HUD.
    let root = ui.root();
    let seat1_btn = only(
        &ui,
        Finder::Label("Dash").and(Finder::Role(SemanticsRole::Button)),
    );
    assert!(ui.tree.set_focus_for_seat(root, SeatId::PRIMARY, seat1_btn));
    let pause_btn = keyed(&ui, "hud-story-pause");
    assert!(ui.tree.set_focus_for_seat(root, seat2, pause_btn));
    let _ = ui.dispatch(InputEvent::Confirm {
        seat: seat2,
        device: ActiveInputDevice::Gamepad,
    });
    ui.pump_until_settled().unwrap();
    assert_eq!(live_modal_count(&ui), 1);

    // Seat-1 Escape must NOT close Seat-2's modal.
    let _ = ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree.drain_dismiss_attempts().next().is_none(),
        "Seat 1 Escape must not dismiss Seat 2's modal"
    );
    assert_eq!(live_modal_count(&ui), 1);

    // Seat-2 GamepadEast dismisses Seat-2's modal cleanly to 0 live overlays.
    let resp = ui.dispatch(modal_input(InputEvent::GamepadButton {
        seat: seat2,
        button: KeyCode::GamepadEast,
        pressed: true,
        repeat: false,
    }));
    assert!(resp.consumed);
    assert_ne!(resp.verdict, RoutingVerdict::PassToEngine);
    let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].seat, seat2);
    assert_eq!(attempts[0].reason, DismissReason::Escape);
    assert!(ui.tree.resolve_dismiss_attempt(attempts[0], true));
    ui.pump_until_settled().unwrap();
    assert_eq!(live_modal_count(&ui), 0);
}

#[test]
fn multi_seat_pause_menu_shell_dismisses_only_initiating_seat_without_gameplay_leak() {
    let source = r#"@fret(1)
import { GameTokens, HudButton, PauseMenuShell } from "@fret_ui/game"

action gameplay_action(Int) = "game.combat.dodge"

export component Scene() {
    state p1_paused: Bool = true
    state p2_paused: Bool = true
    row &hud(key: "hud-root", w: 100%, h: 100%, bg: $GameTokens.curtain) {
        stack(key: "seat1-pane", w: 50%, h: 100%, bg: $GameTokens.band) {
            PauseMenuShell(open: p1_paused, title: "P1 Paused") {
                on dismiss => set p1_paused = false
                fill content {
                    col(pad: 12dp, gap: 8dp) {
                        HudButton(key: "p1-open", label: "Pause P1") {
                            on press => set p1_paused = true
                        }
                        HudButton(key: "p1-dodge", label: "P1 Dodge") {
                            on press => emit gameplay_action(1)
                        }
                    }
                }
                fill actions {
                    HudButton(key: "p1-resume", label: "Resume P1") {
                        on press => set p1_paused = false
                    }
                }
            }
        }
        stack(key: "seat2-pane", w: 50%, h: 100%, bg: $GameTokens.panel)
            @input_seat(.player_two) {
            PauseMenuShell(open: p2_paused, title: "P2 Paused") {
                on dismiss => set p2_paused = false
                fill content {
                    col(pad: 12dp, gap: 8dp) {
                        HudButton(key: "p2-open", label: "Pause P2") {
                            on press => set p2_paused = true
                        }
                        HudButton(key: "p2-dodge", label: "P2 Dodge") {
                            on press => emit gameplay_action(2)
                        }
                    }
                }
                fill actions {
                    HudButton(key: "p2-resume", label: "Resume P2") {
                        on press => set p2_paused = false
                    }
                }
            }
        }
    }
}
"#;
    let p1 = SeatId::PRIMARY;
    let p2 = SeatId(1);
    let mut ui = FretTester::mount_with_options(
        package_fixtures::fixture(source),
        "Scene",
        (960.0, 360.0),
        package_fixtures::standard_tags(),
        DataStore::new(),
        MountOptions {
            input_roles: vec![("player_two".into(), p2)],
            ..MountOptions::default()
        },
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
    assert_eq!(live_modal_count(&ui), 2);

    // Attach an ActivatableStack with a gameplay action bound to BOTH Escape and GamepadEast
    // to prove the dismissing cancel input never leaks into combat on the same frame!
    let root = ui.root();
    let seat1_pane = keyed(&ui, "seat1-pane");
    let seat2_pane = keyed(&ui, "seat2-pane");
    let p1_modal = ui.tree.find_by_key(seat1_pane, "game-pause").unwrap();
    let p2_modal = ui.tree.find_by_key(seat2_pane, "game-pause").unwrap();
    let p1_resume = keyed(&ui, "p1-resume");
    let p2_resume = keyed(&ui, "p2-resume");
    assert!(ui.tree.set_focus_for_seat(root, p1, p1_resume));
    assert!(ui.tree.set_focus_for_seat(root, p2, p2_resume));
    let mut stack =
        ActivatableStack::new(&mut ui.tree, root, InputRoutePolicy::GAME_AND_UI).unwrap();
    let dodge_action = fret_core::ActionId(99);
    for binding in [
        LayerActionBinding::new(
            dodge_action,
            ActionTrigger::Keyboard(KeyStroke::logical(KeyCode::Escape, Modifiers::default())),
        )
        .with_repeat(true),
        LayerActionBinding::new(dodge_action, ActionTrigger::Gamepad(KeyCode::GamepadEast))
            .with_repeat(true),
    ] {
        stack
            .register_layer_action(&mut ui.tree, root, binding)
            .unwrap();
    }
    stack
        .push_for_seat(&mut ui.tree, p1, p1_modal, InputRoutePolicy::UI_ONLY)
        .unwrap();
    stack
        .push_for_seat(&mut ui.tree, p2, p2_modal, InputRoutePolicy::UI_ONLY)
        .unwrap();

    // Seat 2 presses GamepadEast: gameplay action is suppressed, modal consumes cancel,
    // ONLY Seat 2 closes to 0 overlays while Seat 1 stays paused!
    let p2_east = InputEvent::GamepadButton {
        seat: p2,
        button: KeyCode::GamepadEast,
        pressed: true,
        repeat: false,
    };
    assert_eq!(
        stack.dispatch_action_for_seat(&mut ui.tree, p2, &p2_east),
        Ok(ActionDispatchOutcome::Suppressed { by_layer: p2_modal })
    );
    let cancel_resp = ui.dispatch(InputEvent::Cancel {
        seat: p2,
        device: ActiveInputDevice::Gamepad,
    });
    let (resp, outcome) = stack
        .settle_cancel_response(
            &mut ui.tree,
            cancel_resp,
            |tree, attempt| {
                assert!(tree.resolve_dismiss_attempt(attempt, true));
            },
            |_, _| fret_core::BackDisposition::Unhandled,
        )
        .unwrap();
    assert!(resp.consumed);
    assert_ne!(resp.verdict, RoutingVerdict::PassToEngine);
    assert_eq!(outcome, CancelOutcome::Dismissed { attempts: 1 });
    ui.pump_until_settled().unwrap();

    assert_eq!(live_modal_count(&ui), 1);
    assert!(ui.tree.find_by_key(seat2_pane, "game-pause").is_none());
    assert!(ui.tree.find_by_key(seat1_pane, "game-pause").is_some());
    assert!(
        ui.take_output().actions.is_empty(),
        "dismissing Seat 2 pause must not leak gameplay actions"
    );

    // Seat 1 presses Escape: gameplay dodge action is suppressed, Escape closes Seat 1 to 0 overlays,
    // and repeat Escape before key release still does NOT leak into gameplay!
    let p1_esc = InputEvent::KeyDown {
        stroke: KeyStroke {
            key: KeyCode::Escape,
            physical_key: Some(fret_core::PhysicalKey(0x29)),
            modifiers: Modifiers::default(),
        },
        repeat: false,
    };
    assert_eq!(
        stack.dispatch_action_for_seat(&mut ui.tree, p1, &p1_esc),
        Ok(ActionDispatchOutcome::Suppressed { by_layer: p1_modal })
    );
    let esc_resp = ui.dispatch(p1_esc);
    let (esc_resp, outcome) = stack
        .settle_cancel_response(
            &mut ui.tree,
            esc_resp,
            |tree, attempt| {
                assert!(tree.resolve_dismiss_attempt(attempt, true));
            },
            |_, _| fret_core::BackDisposition::Unhandled,
        )
        .unwrap();
    assert!(esc_resp.consumed);
    assert_ne!(esc_resp.verdict, RoutingVerdict::PassToEngine);
    assert_eq!(outcome, CancelOutcome::Dismissed { attempts: 1 });
    ui.pump_until_settled().unwrap();
    assert_eq!(live_modal_count(&ui), 0);
    assert!(ui.tree.find_by_key(seat1_pane, "game-pause").is_none());
    assert!(
        ui.take_output().actions.is_empty(),
        "dismissing Seat 1 pause must not leak gameplay actions"
    );

    // Repeat Escape before release is reserved and must not leak into combat.
    let p1_esc_repeat = InputEvent::KeyDown {
        stroke: KeyStroke {
            key: KeyCode::Escape,
            physical_key: Some(fret_core::PhysicalKey(0x29)),
            modifiers: Modifiers::default(),
        },
        repeat: true,
    };
    assert_eq!(
        stack.dispatch_action_for_seat(&mut ui.tree, p1, &p1_esc_repeat),
        Ok(ActionDispatchOutcome::Unmatched)
    );
}

#[test]
fn chat_overlay_reaches_ten_messages_auto_follows_and_preserves_id_anchor_with_unread_pill() {
    let source = r#"@fret(1)
import { ChatMessage, ChatOverlay } from "@fret_ui/hud_recipes"

extern readonly open: Bool = "chat.open"
extern readonly messages: List<ChatMessage> = "chat.messages"
extern readonly pinned: Bool = "chat.pinned"
extern readonly anchor: RowKey? = "chat.anchor"
extern readonly unread_count: Int = "chat.unread_count"
extern readonly unread_label: String? = "chat.unread_label"
extern draft: String = "chat.draft"

action chat_send(String) = "chat.send"
action chat_jump() = "chat.jump"

export component Scene() {
    col(key: "hud-root", size: .fill, pad: 12dp) {
        ChatOverlay(
            key: "chat-root",
            messages: messages,
            draft <=> draft,
            open: open,
            pinned_to_bottom: pinned,
            anchor_message_id: anchor,
            unread_count: unread_count,
            unread_label: unread_label,
        ) {
            on send(msg) => emit chat_send(msg)
            on jump_to_latest => emit chat_jump()
        }
    }
}
"#;
    let mut store = DataStore::new();
    let open_path = store.path("chat.open");
    let messages_path = store.path("chat.messages");
    let pinned_path = store.path("chat.pinned");
    let anchor_path = store.path("chat.anchor");
    let unread_count_path = store.path("chat.unread_count");
    let unread_label_path = store.path("chat.unread_label");
    let draft_path = store.path("chat.draft");

    assert!(store.set(open_path, false.into()));
    assert!(store.set(messages_path, chat_messages(1..=10)));
    assert!(store.set(pinned_path, true.into()));
    let _ = store.set(anchor_path, UiValue::Null);
    assert!(store.set(unread_count_path, 0_i64.into()));
    let _ = store.set(unread_label_path, UiValue::Null);
    assert!(store.set(draft_path, "".into()));

    let mut ui = craft_harness::SceneBuilder::new(source, [480, 320])
        .store(store)
        .mount();
    let root = ui.root();
    let chat_root = keyed(&ui, "chat-root");
    let mut stack =
        ActivatableStack::new(&mut ui.tree, root, InputRoutePolicy::GAME_AND_UI).unwrap();
    let mut chat = ChatOverlay::new(
        &mut ui.tree,
        &stack,
        chat_root,
        ChatTiming {
            hold_seconds: 5.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.5,
        },
    )
    .unwrap();

    // 1) All 10 messages (8+) exist as accessible ListItems and passive mode auto-scrolls to newest (#10).
    let items = Finder::Role(SemanticsRole::ListItem).find(&ui.snapshot());
    assert_eq!(items.len(), 10);
    let log = keyed(&ui, CHAT_LOG_KEY);
    let limit_10 = ui.tree.scroll_limit(log)[1];
    assert!(
        limit_10 > 0.0,
        "10 chat messages must overflow the 132dp log"
    );
    let row_10 = keyed(&ui, &RowKey::Uint(10).focus_key());
    let view = ui.tree.visual_bounds(log).unwrap();
    let row_10_rect = ui.tree.visual_bounds(row_10).unwrap();
    assert!(
        row_10_rect.y + row_10_rect.height <= view.y + view.height + 1.0,
        "passive ChatOverlay must auto-scroll newest message #10 into view: {row_10_rect:?} vs {view:?}"
    );

    // 2) Passive incoming arrival (#11) auto-follows to newest.
    assert!(ui.store.set(messages_path, chat_messages(1..=11)));
    chat.notify_incoming_message(&ui.tree, &stack, RowKey::Uint(11));
    ui.pump(Duration::ZERO).unwrap();
    let _ = chat.reconcile_scroll(&mut ui.tree, &stack);
    ui.pump(Duration::ZERO).unwrap();
    assert!((ui.tree.scroll_offset(log)[1] - ui.tree.scroll_limit(log)[1]).abs() < 1.0);

    // 3) Open interactive chat while pinned at bottom; incoming #12 auto-follows.
    assert!(chat.set_open(&mut ui.tree, &mut stack, true).unwrap());
    assert!(ui.store.set(open_path, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.store.set(messages_path, chat_messages(1..=12)));
    chat.notify_incoming_message(&ui.tree, &stack, RowKey::Uint(12));
    ui.pump(Duration::ZERO).unwrap();
    let _ = chat.reconcile_scroll(&mut ui.tree, &stack);
    chat.project_scroll(&stack).publish_to_store(
        &mut ui.store,
        pinned_path,
        Some(anchor_path),
        unread_count_path,
    );
    ui.pump(Duration::ZERO).unwrap();
    assert!((ui.tree.scroll_offset(log)[1] - ui.tree.scroll_limit(log)[1]).abs() < 1.0);
    assert!(
        ui.tree
            .find_by_key(chat_root, CHAT_JUMP_LATEST_KEY)
            .is_none()
    );

    // 4) User scrolls up via wheel to read history -> anchor ID captured, new messages preserve anchor
    //    and surface interactive "2 new messages" pill.
    let log_view = ui.tree.visual_bounds(log).unwrap();
    ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [log_view.x + 12.0, log_view.y + 12.0],
        delta: [0.0, -ui.tree.scroll_limit(log)[1]],
        modifiers: Modifiers::default(),
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree.scroll_offset(log)[1] < 2.0,
        "wheel scroll up must reach message #1"
    );
    chat.observe_scroll(&ui.tree, &stack);
    let scrolled = chat.project_scroll(&stack);
    assert!(!scrolled.pinned_to_bottom());
    let anchor_id = scrolled.anchor_message_id().cloned().expect("anchor ID");
    assert_eq!(anchor_id, RowKey::Uint(1));
    let anchor_node = keyed(&ui, &anchor_id.focus_key());
    let anchor_y_before = ui.tree.visual_bounds(anchor_node).unwrap().y;

    // Two incoming messages arrive (13, 14) while scrolled up reading message #1.
    assert!(ui.store.set(messages_path, chat_messages(1..=14)));
    chat.notify_incoming_message(&ui.tree, &stack, RowKey::Uint(13));
    chat.notify_incoming_message(&ui.tree, &stack, RowKey::Uint(14));
    let unread_proj = chat.project_scroll(&stack);
    unread_proj.publish_to_store(
        &mut ui.store,
        pinned_path,
        Some(anchor_path),
        unread_count_path,
    );
    ui.pump(Duration::ZERO).unwrap();
    let _ = chat.reconcile_scroll(&mut ui.tree, &stack);
    ui.pump(Duration::ZERO).unwrap();

    let anchor_y_after = ui.tree.visual_bounds(anchor_node).unwrap().y;
    assert!(
        (anchor_y_after - anchor_y_before).abs() < 1.0,
        "scroll-up anchor message must stay locked when new messages arrive: {anchor_y_before} -> {anchor_y_after}"
    );
    let pill = keyed(&ui, CHAT_JUMP_LATEST_KEY);
    assert!(ui.tree.eligibility(pill).is_painted());
    assert_eq!(
        ui.tree.semantic_node(pill).and_then(|n| n.label),
        Some("2 new messages".into())
    );

    // Host-customizable unread label override works seamlessly.
    assert!(ui.store.set(unread_label_path, "Jump to 2 unread".into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        ui.tree.semantic_node(pill).and_then(|n| n.label),
        Some("Jump to 2 unread".into())
    );
    assert!(ui.store.set(unread_label_path, UiValue::Null));
    ui.pump(Duration::ZERO).unwrap();

    // 5) Clicking the unread pill emits `jump_to_latest`, snaps back to newest (#14), and clears unread count.
    ui.click(&Finder::Key(CHAT_JUMP_LATEST_KEY), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_action(&mut ui, "chat.jump", None);
    chat.jump_to_latest();
    chat.project_scroll(&stack).publish_to_store(
        &mut ui.store,
        pinned_path,
        Some(anchor_path),
        unread_count_path,
    );
    ui.pump(Duration::ZERO).unwrap();
    let _ = chat.reconcile_scroll(&mut ui.tree, &stack);
    ui.pump(Duration::ZERO).unwrap();
    assert!((ui.tree.scroll_offset(log)[1] - ui.tree.scroll_limit(log)[1]).abs() < 1.0);
    assert!(
        ui.tree
            .find_by_key(chat_root, CHAT_JUMP_LATEST_KEY)
            .is_none()
    );

    // 6) Scroll up again, then self-send message #15: self-send auto-scrolls to newest!
    assert!(ui.tree.set_scroll_offset(log, [0.0, 0.0]));
    chat.observe_scroll(&ui.tree, &stack);
    assert!(!chat.project_scroll(&stack).pinned_to_bottom());
    let input = keyed(&ui, CHAT_INPUT_KEY);
    assert!(ui.tree.set_focus_in(ui.root(), input));
    assert!(
        ui.dispatch(InputEvent::TextCommit("On my way".into()))
            .consumed
    );
    ui.pump(Duration::ZERO).unwrap();
    for action in ui.take_output().actions {
        if let UiAction::SetPath {
            path,
            mode: fret_core::EditMode::Absolute(value),
            ..
        } = action
        {
            let _ = ui.store.set(path, value);
        }
    }
    ui.pump(Duration::ZERO).unwrap();
    let enter = KeyStroke::logical(KeyCode::Enter, Modifiers::default());
    let _ = ui.dispatch(InputEvent::KeyDown {
        stroke: enter.clone(),
        repeat: false,
    });
    let _ = ui.dispatch(InputEvent::KeyUp { stroke: enter });
    ui.pump(Duration::ZERO).unwrap();
    assert_action(&mut ui, "chat.send", Some("On my way".into()));

    assert!(ui.store.set(draft_path, "".into()));
    assert!(ui.store.set(messages_path, chat_messages(1..=15)));
    chat.notify_self_send(RowKey::Uint(15));
    chat.project_scroll(&stack).publish_to_store(
        &mut ui.store,
        pinned_path,
        Some(anchor_path),
        unread_count_path,
    );
    ui.pump(Duration::ZERO).unwrap();
    let _ = chat.reconcile_scroll(&mut ui.tree, &stack);
    ui.pump(Duration::ZERO).unwrap();
    assert!((ui.tree.scroll_offset(log)[1] - ui.tree.scroll_limit(log)[1]).abs() < 1.0);
    assert!(
        ui.tree
            .find_by_key(chat_root, CHAT_JUMP_LATEST_KEY)
            .is_none()
    );
}

#[test]
fn chat_overlay_ime_preedit_blocks_enter_submit_and_rejected_send_preserves_draft() {
    let source = r#"@fret(1)
import { ChatMessage, ChatOverlay } from "@fret_ui/hud_recipes"

extern draft: String = "chat.draft"
action chat_send(String) = "chat.send"

export component Scene() {
    ChatOverlay(
        key: "chat-root",
        open: true,
        messages: [{ id: 1u64, author: "Iris", body: "Ready?" }],
        draft <=> draft,
    ) {
        on send(msg) => emit chat_send(msg)
    }
}
"#;
    let mut store = DataStore::new();
    let draft_path = store.path("chat.draft");
    assert!(store.set(draft_path, "".into()));
    let mut ui = craft_harness::SceneBuilder::new(source, [440, 260])
        .store(store)
        .mount();
    let input = keyed(&ui, CHAT_INPUT_KEY);
    assert!(ui.tree.set_focus_in(ui.root(), input));

    // Active IME preedit: pressing Enter MUST NOT submit the chat message.
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "你好".into(),
            selection_utf16: None,
        })
        .consumed
    );
    ui.pump(Duration::ZERO).unwrap();
    let enter = KeyStroke::logical(KeyCode::Enter, Modifiers::default());
    let _ = ui.dispatch(InputEvent::KeyDown {
        stroke: enter.clone(),
        repeat: false,
    });
    let _ = ui.dispatch(InputEvent::KeyUp {
        stroke: enter.clone(),
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.take_output().actions.is_empty(),
        "Enter during active IME preedit must not submit chat message"
    );

    // Commit IME text, settle host-bound draft edit, then Enter submits cleanly.
    assert!(ui.dispatch(InputEvent::TextCommit("你好".into())).consumed);
    ui.pump(Duration::ZERO).unwrap();
    let mut settled = false;
    for action in ui.take_output().actions {
        if let UiAction::SetPath {
            path,
            mode: fret_core::EditMode::Absolute(value),
            ..
        } = action
            && path == draft_path
        {
            assert!(ui.store.set(path, value));
            settled = true;
        }
    }
    assert!(settled, "IME TextCommit must emit SetPath for bound draft");
    ui.pump(Duration::ZERO).unwrap();
    let _ = ui.dispatch(InputEvent::KeyDown {
        stroke: enter.clone(),
        repeat: false,
    });
    let _ = ui.dispatch(InputEvent::KeyUp { stroke: enter });
    ui.pump(Duration::ZERO).unwrap();
    assert_action(&mut ui, "chat.send", Some("你好".into()));

    // Host rejects the send (does NOT clear `draft`): draft stays intact in store & editor!
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.store.get(draft_path), Some(&UiValue::from("你好")));
    assert_eq!(
        ui.tree.text_content(input).map(TextContent::as_str),
        Some("你好")
    );
}

#[test]
fn per_seat_unified_prompts_update_hotbar_and_prompt_legend_atomically() {
    let source = r#"@fret(1)
import { GameTokens, PromptBinding, PromptDevice, PromptLegend } from "@fret_ui/game"
import { Hotbar, HotbarSlot } from "@fret_ui/hud_recipes"

extern readonly p1_device: PromptDevice = "p1.device"
extern readonly p1_slots: List<HotbarSlot> = "p1.slots"
extern readonly p1_prompts: List<PromptBinding> = "p1.prompts"
extern readonly p2_device: PromptDevice = "p2.device"
extern readonly p2_slots: List<HotbarSlot> = "p2.slots"
extern readonly p2_prompts: List<PromptBinding> = "p2.prompts"

export component Scene() {
    row(w: 100%, h: 100%, pad: 12dp, gap: 16dp, bg: $GameTokens.curtain) {
        col(key: "p1-hud", w: 1fr, gap: 8dp) {
            Hotbar(key: "p1-hotbar", slots: p1_slots, current: 1u64, w: .fill)
            PromptLegend(key: "p1-legend", prompts: p1_prompts, device: p1_device)
        }
        col(key: "p2-hud", w: 1fr, gap: 8dp) @input_seat(.player_two) {
            Hotbar(key: "p2-hotbar", slots: p2_slots, current: 1u64, w: .fill)
            PromptLegend(key: "p2-legend", prompts: p2_prompts, device: p2_device)
        }
    }
}
"#;
    let p1 = SeatId::PRIMARY;
    let p2 = SeatId(1);
    let mut bindings = SeatBindingMap::new();
    bindings.set_bindings([
        UnifiedBinding::hotbar_slot(1u64, "Slash", "1", "Y"),
        UnifiedBinding::hotbar_slot(2u64, "Shield", "2", "X"),
        UnifiedBinding::hotbar_slot(3u64, "Roll", "3", "B"),
        UnifiedBinding::new(4u64, "Map", "M", "LT"),
    ]);

    let mut store = DataStore::new();
    let p1_device = store.path("p1.device");
    let p1_slots = store.path("p1.slots");
    let p1_prompts = store.path("p1.prompts");
    let p2_device = store.path("p2.device");
    let p2_slots = store.path("p2.slots");
    let p2_prompts = store.path("p2.prompts");

    let mut bootstrap_tree = fret_core::UiTree::new();
    bindings.project_seat(&bootstrap_tree, p1).publish_to_store(
        &mut store,
        p1_device,
        Some(p1_slots),
        Some(p1_prompts),
    );
    bindings.project_seat(&bootstrap_tree, p2).publish_to_store(
        &mut store,
        p2_device,
        Some(p2_slots),
        Some(p2_prompts),
    );
    let _ = &mut bootstrap_tree;

    let mut ui = FretTester::mount_with_options(
        package_fixtures::fixture(source),
        "Scene",
        (960.0, 320.0),
        package_fixtures::standard_tags(),
        store,
        MountOptions {
            input_roles: vec![("player_two".into(), p2)],
            ..MountOptions::default()
        },
    )
    .unwrap();
    ui.pump_until_settled().unwrap();

    bindings.set_seat_gamepad_style(&mut ui.tree, p1, GamepadGlyphStyle::PlayStation);
    bindings.set_seat_gamepad_style(&mut ui.tree, p2, GamepadGlyphStyle::Generic);

    let p1_hotbar = keyed(&ui, "p1-hotbar");
    let p1_legend = keyed(&ui, "p1-legend");
    let p2_hotbar = keyed(&ui, "p2-hotbar");
    let p2_legend = keyed(&ui, "p2-legend");

    // Initially both seats render keyboard glyphs in both Hotbar and PromptLegend.
    for (hotbar, legend) in [(p1_hotbar, p1_legend), (p2_hotbar, p2_legend)] {
        assert!(has_plain_text(&ui, hotbar, "1"));
        assert!(has_plain_text(&ui, hotbar, "2"));
        assert!(has_plain_text(&ui, legend, "1"));
        assert!(has_plain_text(&ui, legend, "M"));
    }

    // Switch ONLY Seat 1 to Gamepad (PlayStation): both Hotbar and PromptLegend update atomically in ONE tick!
    ui.dispatch(InputEvent::GamepadButton {
        seat: p1,
        button: KeyCode::GamepadSouth,
        pressed: true,
        repeat: false,
    });
    bindings.project_seat(&ui.tree, p1).publish_to_store(
        &mut ui.store,
        p1_device,
        Some(p1_slots),
        Some(p1_prompts),
    );
    bindings.project_seat(&ui.tree, p2).publish_to_store(
        &mut ui.store,
        p2_device,
        Some(p2_slots),
        Some(p2_prompts),
    );
    ui.pump(Duration::ZERO).unwrap();

    assert!(has_plain_text(&ui, p1_hotbar, "△"));
    assert!(has_plain_text(&ui, p1_hotbar, "□"));
    assert!(has_plain_text(&ui, p1_hotbar, "○"));
    assert!(!has_plain_text(&ui, p1_hotbar, "1"));
    assert!(has_plain_text(&ui, p1_legend, "△"));
    assert!(has_plain_text(&ui, p1_legend, "L2"));
    // Seat 2 stays completely untouched on Keyboard!
    assert!(has_plain_text(&ui, p2_hotbar, "1"));
    assert!(has_plain_text(&ui, p2_legend, "M"));
    assert!(!has_plain_text(&ui, p2_hotbar, "△"));

    // Switch ONLY Seat 2 to Gamepad (Generic): Seat 2 updates atomically while Seat 1 stays PlayStation!
    ui.dispatch(InputEvent::GamepadButton {
        seat: p2,
        button: KeyCode::GamepadSouth,
        pressed: true,
        repeat: false,
    });
    bindings.project_seat(&ui.tree, p1).publish_to_store(
        &mut ui.store,
        p1_device,
        Some(p1_slots),
        Some(p1_prompts),
    );
    bindings.project_seat(&ui.tree, p2).publish_to_store(
        &mut ui.store,
        p2_device,
        Some(p2_slots),
        Some(p2_prompts),
    );
    ui.pump(Duration::ZERO).unwrap();

    assert!(has_plain_text(&ui, p2_hotbar, "North"));
    assert!(has_plain_text(&ui, p2_hotbar, "West"));
    assert!(has_plain_text(&ui, p2_hotbar, "East"));
    assert!(has_plain_text(&ui, p2_legend, "North"));
    assert!(has_plain_text(&ui, p2_legend, "Left"));
    assert!(has_plain_text(&ui, p1_hotbar, "△"));
    assert!(has_plain_text(&ui, p1_legend, "L2"));

    // Switch Seat 1 back to Keyboard via KeyDown -> Seat 1 switches back atomically while Seat 2 stays Generic!
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Character("1".into()), Modifiers::default()),
        repeat: false,
    });
    bindings.project_seat(&ui.tree, p1).publish_to_store(
        &mut ui.store,
        p1_device,
        Some(p1_slots),
        Some(p1_prompts),
    );
    ui.pump(Duration::ZERO).unwrap();

    assert!(has_plain_text(&ui, p1_hotbar, "1"));
    assert!(has_plain_text(&ui, p1_legend, "M"));
    assert!(!has_plain_text(&ui, p1_hotbar, "△"));
    assert!(has_plain_text(&ui, p2_hotbar, "North"));
    assert!(has_plain_text(&ui, p2_legend, "Left"));
    assert!(ui.check_layout_anomalies().is_empty());

    // Ensure no unexpected actions fired during prompt switches.
    assert!(
        !ui.take_output()
            .actions
            .iter()
            .any(|action| matches!(action, UiAction::Trigger { .. }))
    );
}
