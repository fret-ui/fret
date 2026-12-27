use std::{num::NonZeroU16, sync::Arc};

use fret_base::RouteHost;
use fret_core::behaviors::{ControllerGlyphFamily, Layer, LayerKind};
use fret_core::input::{ContextTag, ControlKeys, PointerPhase};
use fret_core::layout::{Edges, ViewportMetrics};
use fret_core::{
    ActionId, ActiveInputDevice, BackDisposition, FocusMode, InputEvent,
    InputRoutePolicy as CoreRoutePolicy, KeyCode, KeyStroke, NavigationIntent, NodeId, NodeKind,
    NodeStyle, PhysicalKey, PointerButton, PointerFilter, PointerId, RoutingVerdict, ScopeKind,
    SeatId, UiScalePolicy, UiTree,
};
use fret_game::chat::{ChatOverlay, ChatTiming};
use fret_game::hotbar::{CooldownFill, CooldownSlot, Hotbar};
use fret_game::hud_root::{HudAnchor, HudRoot};
use fret_game::stack::{
    ActionDispatchOutcome, ActionPropagation, ActionTrigger, ActivatableStack, CameraLookMask,
    CancelOutcome, CursorLock, InputActionBar, InputMode, InputPrompt, InputRoutePolicy,
    LayerActionBinding, LayerActionPolicy, PromptDevice, StackError,
};
use fret_render::Rect;

fn node(tree: &mut UiTree, parent: Option<NodeId>, rect: Rect) -> NodeId {
    let id = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
    );
    tree.node_mut(id).unwrap().set_bounds(rect).unwrap();
    if let Some(parent) = parent {
        tree.append_child(parent, id).unwrap();
    }
    id
}

fn unused_key() -> InputEvent {
    function_key(3)
}

#[test]
fn gamepad_cancel_closes_only_the_unmanaged_popover_before_popping_the_menu() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 120.0, 120.0);
    let surface = node(&mut tree, None, bounds);
    let hud = node(&mut tree, Some(surface), bounds);
    let menu = node(&mut tree, Some(hud), bounds);
    let popup = node(&mut tree, Some(menu), Rect::new(15.0, 10.0, 80.0, 50.0));
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    stack
        .push(&mut tree, menu, InputRoutePolicy::UI_ONLY)
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(popup, LayerKind::Popover).with(|layer| {
            layer.dismiss_on_escape = true;
            layer.anchor = Some(menu);
        }),
    ))
    .unwrap();
    assert!(tree.layer_open_generation(popup).is_some());
    assert!(tree.set_focus_in(surface, popup));
    let mut child_calls = 0;
    let mut press_b = |tree: &mut UiTree, stack: &mut ActivatableStack| {
        let (response, outcome) = stack
            .dispatch_cancel_with(
                tree,
                SeatId::PRIMARY,
                ActiveInputDevice::Gamepad,
                Default::default(),
                |_, _| {
                    child_calls += 1;
                    BackDisposition::Unhandled
                },
            )
            .unwrap();
        assert!(response.consumed);
        assert_ne!(response.verdict, RoutingVerdict::PassToEngine);
        outcome
    };
    assert_eq!(
        press_b(&mut tree, &mut stack),
        CancelOutcome::Dismissed { attempts: 0 }
    );
    assert!(tree.layer_open_generation(popup).is_none());
    assert_eq!(stack.active_node(), menu);
    assert_eq!(
        press_b(&mut tree, &mut stack),
        CancelOutcome::Popped(Some(menu))
    );
    assert_eq!(stack.active_node(), hud);
    assert_eq!(child_calls, 1);
}

fn function_key(number: u8) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Function(number), Default::default()),
        repeat: false,
    }
}

#[test]
fn stack_projects_top_intent_through_core_and_preserves_studio_routing() {
    let mut tree = UiTree::new();
    let surface = node(&mut tree, None, Rect::new(0.0, 0.0, 240.0, 120.0));
    let hud = node(&mut tree, Some(surface), Rect::new(0.0, 0.0, 120.0, 120.0));
    let pause = node(&mut tree, Some(hud), Rect::new(10.0, 0.0, 80.0, 100.0));
    let confirm = node(&mut tree, Some(hud), Rect::new(20.0, 10.0, 60.0, 60.0));
    let studio = node(
        &mut tree,
        Some(surface),
        Rect::new(120.0, 0.0, 120.0, 120.0),
    );
    let mount_lifetime = Arc::new(());
    tree.set_mount_interaction_limits(hud, Arc::downgrade(&mount_lifetime), 4, 4)
        .unwrap();

    let base = InputRoutePolicy::GAME_ONLY;
    let inventory = InputRoutePolicy {
        cursor_lock: Some(CursorLock::Confined),
        camera_look: CameraLookMask::YAW,
        ..InputRoutePolicy::GAME_AND_UI
    };
    assert_eq!(base.mode, InputMode::GameOnly);
    assert_eq!(
        base.camera_look,
        CameraLookMask::YAW | CameraLookMask::PITCH
    );
    assert_eq!(
        InputRoutePolicy::GAME_AND_UI.camera_look,
        CameraLookMask::all()
    );
    assert!(InputRoutePolicy::UI_ONLY.camera_look.is_empty());
    let mut stack = ActivatableStack::new(&mut tree, hud, base).unwrap();
    let scope = tree
        .scope_tree()
        .scope_for(hud, ScopeKind::ActiveStack)
        .unwrap();
    assert_eq!(stack.active_node(), hud);
    assert_eq!(
        tree.input_route_policy(surface, pause),
        CoreRoutePolicy::EngineOnly
    );
    tree.set_control_keys(pause, ControlKeys::F2);
    assert!(tree.set_focus_in(surface, pause));
    assert_eq!(
        tree.dispatch(surface, function_key(2), Default::default())
            .verdict,
        RoutingVerdict::PassToEngine
    );

    assert_eq!(
        stack.push(&mut tree, studio, InputRoutePolicy::UI_ONLY),
        Err(StackError::InvalidLayer)
    );
    stack.push(&mut tree, pause, inventory).unwrap();
    assert_eq!(stack.active_node(), pause);
    assert_eq!(stack.input_route_policy(), inventory);
    assert_eq!(
        tree.input_route_policy(surface, hud),
        CoreRoutePolicy::UiThenEngine
    );
    assert_eq!(
        tree.scope_record(scope).unwrap().policy.input_route_policy,
        CoreRoutePolicy::UiThenEngine
    );
    assert_eq!(
        tree.dispatch(surface, function_key(2), Default::default())
            .verdict,
        RoutingVerdict::ControlDefault
    );

    let dialog = Layer::new(confirm, LayerKind::Modal).with(|layer| layer.anchor = Some(pause));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, dialog,
    ))
    .unwrap();
    stack
        .push(&mut tree, confirm, InputRoutePolicy::UI_ONLY)
        .unwrap();
    assert_eq!(stack.active_node(), confirm);
    assert_eq!(
        tree.input_route_policy(surface, confirm),
        CoreRoutePolicy::UiOnly
    );
    assert!(tree.set_focus_in(surface, confirm));
    assert!(
        tree.dispatch(surface, unused_key(), Default::default())
            .consumed
    );
    assert_eq!(
        tree.input_route_policy(surface, studio),
        CoreRoutePolicy::UiThenEngine
    );
    assert!(tree.modal_allows(surface, studio));
    assert!(tree.set_focus_in(surface, studio));
    let studio_response = tree.dispatch(surface, unused_key(), Default::default());
    assert_eq!(studio_response.verdict, RoutingVerdict::ControlDefault);
    assert!(!studio_response.consumed);
    stack
        .set_base_policy(&mut tree, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    assert_eq!(stack.input_route_policy(), InputRoutePolicy::UI_ONLY);
    assert_eq!(
        tree.input_route_policy(surface, confirm),
        CoreRoutePolicy::UiOnly
    );

    // Reopening the same retained node produces a new Core presentation generation.
    assert!(tree.close_layer(confirm));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, dialog,
    ))
    .unwrap();
    stack.refresh(&mut tree).unwrap();
    assert_eq!(stack.active_node(), pause);
    assert_eq!(stack.input_route_policy(), inventory);
    assert!(tree.close_layer(confirm));
    assert_eq!(stack.pop(&mut tree).unwrap(), Some(pause));
    assert_eq!(stack.pop(&mut tree).unwrap(), None);
    assert_eq!(stack.input_route_policy(), InputRoutePolicy::GAME_AND_UI);
    assert_eq!(
        tree.input_route_policy(surface, hud),
        CoreRoutePolicy::UiThenEngine
    );
    stack.set_base_policy(&mut tree, base).unwrap();
    assert_eq!(stack.input_route_policy(), base);
    assert_eq!(
        tree.input_route_policy(surface, hud),
        CoreRoutePolicy::EngineOnly
    );

    stack.detach(&mut tree).unwrap();
    assert!(tree.scope_record(scope).is_none());
    assert_eq!(
        tree.input_route_policy(surface, hud),
        CoreRoutePolicy::UiThenEngine
    );
}

#[test]
fn refreshing_sibling_stacks_preserves_the_presenters_default_input_route() {
    let mut tree = UiTree::new();
    let surface = node(&mut tree, None, Rect::new(0.0, 0.0, 240.0, 120.0));
    let hud = node(&mut tree, Some(surface), Rect::new(0.0, 0.0, 120.0, 120.0));
    let studio = node(
        &mut tree,
        Some(surface),
        Rect::new(120.0, 0.0, 120.0, 120.0),
    );
    let panel = node(&mut tree, Some(hud), Rect::new(0.0, 0.0, 90.0, 90.0));
    let seat = SeatId::PRIMARY;
    let mut hud_stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    let mut studio_stack =
        ActivatableStack::new(&mut tree, studio, InputRoutePolicy::UI_ONLY).unwrap();

    assert!(tree.set_seat_default_scope(seat, Some(studio)));
    let assert_studio_dispatch = |tree: &mut UiTree| {
        assert_eq!(tree.focused_for_seat(seat), None);
        assert_eq!(tree.seat_default_scope(seat), Some(studio));
        for event in [
            unused_key(),
            InputEvent::Confirm {
                device: ActiveInputDevice::Gamepad,
                seat,
            },
        ] {
            let response = tree.dispatch(surface, event, Default::default());
            assert_eq!(response.verdict, RoutingVerdict::ControlDefault);
            assert!(response.consumed);
        }
    };
    assert_studio_dispatch(&mut tree);
    hud_stack.refresh(&mut tree).unwrap();
    assert_studio_dispatch(&mut tree);
    studio_stack.refresh(&mut tree).unwrap();
    hud_stack.refresh(&mut tree).unwrap();
    assert_studio_dispatch(&mut tree);

    hud_stack
        .push(&mut tree, panel, InputRoutePolicy::GAME_ONLY)
        .unwrap();
    assert_eq!(tree.seat_default_scope(seat), Some(panel));
    studio_stack.refresh(&mut tree).unwrap();
    assert_eq!(tree.seat_default_scope(seat), Some(panel));
    assert_eq!(
        tree.dispatch(surface, unused_key(), Default::default())
            .verdict,
        RoutingVerdict::PassToEngine
    );
    tree.retire_occupant(panel).unwrap();
    hud_stack.refresh(&mut tree).unwrap();
    assert_eq!(tree.seat_default_scope(seat), Some(hud));
    hud_stack.detach(&mut tree).unwrap();
    assert_studio_dispatch(&mut tree);
}

#[test]
fn stack_refresh_retires_reused_seat_routes_and_shared_chat() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
    let hud = node(&mut tree, None, bounds);
    let chat_root = node(&mut tree, Some(hud), bounds);
    let primary = SeatId::PRIMARY;
    let secondary = SeatId(7);
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    let mut chat = ChatOverlay::new(
        &mut tree,
        &stack,
        chat_root,
        ChatTiming {
            hold_seconds: 0.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.0,
        },
    )
    .unwrap();
    stack
        .set_base_policy_for_seat(&mut tree, secondary, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    for seat in [primary, secondary] {
        assert!(
            chat.set_open_for_seat(&mut tree, &mut stack, seat, true)
                .unwrap()
        );
        assert_eq!(tree.seat_default_scope(seat), Some(chat_root));
        assert_eq!(
            tree.input_route_policy_for_seat(hud, seat, hud),
            CoreRoutePolicy::UiOnly
        );
    }

    tree.retire_input_seat(secondary);
    assert!(tree.set_seat_default_scope(secondary, Some(hud)));
    stack.refresh(&mut tree).unwrap();
    assert_eq!(stack.active_node_for_seat(secondary), hud);
    assert_eq!(
        stack.input_route_policy_for_seat(secondary),
        InputRoutePolicy::GAME_ONLY
    );
    assert_eq!(tree.seat_default_scope(secondary), Some(hud));
    let routed = tree.dispatch(
        hud,
        InputEvent::Confirm {
            device: ActiveInputDevice::Gamepad,
            seat: secondary,
        },
        Default::default(),
    );
    assert_eq!(routed.verdict, RoutingVerdict::PassToEngine);
    assert!(!routed.consumed);
    assert_eq!(
        stack.handle_cancel(&mut tree, secondary),
        Ok(CancelOutcome::Popped(None))
    );
    assert!(!chat.project_for_seat(&stack, secondary).open);
    assert!(chat.project(&stack).open);
    assert_eq!(stack.input_route_policy(), InputRoutePolicy::UI_ONLY);
    assert_eq!(
        tree.style(chat_root).unwrap().pointer_filter,
        PointerFilter::Pass
    );
    assert!(
        chat.set_open_for_seat(&mut tree, &mut stack, secondary, true)
            .unwrap()
    );

    tree.retire_input_seat(primary);
    tree.retire_input_seat(secondary);
    stack.refresh(&mut tree).unwrap();
    assert_eq!(stack.active_node(), hud);
    assert_eq!(tree.seat_default_scope(primary), None);
    assert_eq!(tree.seat_default_scope(secondary), None);
    assert_eq!(
        tree.style(chat_root).unwrap().pointer_filter,
        PointerFilter::IgnoreTree
    );
}

#[test]
fn reused_seat_inherits_the_constructor_route_in_stack_and_dispatch() {
    for (policy, consumed) in [
        (InputRoutePolicy::UI_ONLY, true),
        (InputRoutePolicy::GAME_AND_UI, false),
    ] {
        let mut tree = UiTree::new();
        let hud = node(&mut tree, None, Rect::new(0.0, 0.0, 100.0, 100.0));
        let menu = node(&mut tree, Some(hud), Rect::new(0.0, 0.0, 50.0, 50.0));
        let seat = SeatId(7);
        let mut stack = ActivatableStack::new(&mut tree, hud, policy).unwrap();
        let dispatch = |tree: &mut UiTree| {
            tree.dispatch(
                hud,
                InputEvent::Confirm {
                    device: ActiveInputDevice::Gamepad,
                    seat,
                },
                Default::default(),
            )
        };
        assert!(tree.set_seat_default_scope(seat, Some(hud)));
        assert_eq!(stack.input_route_policy_for_seat(seat), policy);
        let response = dispatch(&mut tree);
        assert_eq!(response.verdict, RoutingVerdict::ControlDefault);
        assert_eq!(response.consumed, consumed);

        let retired = tree.seat_stamp(seat);
        stack
            .set_base_policy_for_seat(&mut tree, seat, InputRoutePolicy::GAME_ONLY)
            .unwrap();
        assert_eq!(
            stack.input_route_policy_for_seat(seat),
            InputRoutePolicy::GAME_ONLY
        );
        assert_eq!(dispatch(&mut tree).verdict, RoutingVerdict::PassToEngine);

        tree.retire_input_seat(seat);
        assert!(!tree.is_seat_stamp_live(retired));
        assert!(tree.set_seat_default_scope(seat, Some(hud)));
        stack.refresh(&mut tree).unwrap();
        assert_eq!(stack.input_route_policy_for_seat(seat), policy);
        let response = dispatch(&mut tree);
        assert_eq!(response.verdict, RoutingVerdict::ControlDefault);
        assert_eq!(response.consumed, consumed);

        stack
            .push_for_seat(&mut tree, seat, menu, InputRoutePolicy::GAME_ONLY)
            .unwrap();
        assert_eq!(dispatch(&mut tree).verdict, RoutingVerdict::PassToEngine);
        assert_eq!(stack.pop_for_seat(&mut tree, seat).unwrap(), Some(menu));
        assert_eq!(stack.input_route_policy_for_seat(seat), policy);
        assert_eq!(dispatch(&mut tree).consumed, consumed);
    }
}

#[test]
fn detaching_a_retired_stack_seat_preserves_its_replacement_scope() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
    let hud = node(&mut tree, None, bounds);
    let previous = node(&mut tree, Some(hud), bounds);
    let menu = node(&mut tree, Some(hud), bounds);
    let seat = SeatId(7);
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    assert!(tree.set_seat_default_scope(seat, Some(previous)));
    stack
        .push_for_seat(&mut tree, seat, menu, InputRoutePolicy::UI_ONLY)
        .unwrap();
    assert_eq!(tree.seat_default_scope(seat), Some(menu));

    tree.retire_input_seat(seat);
    assert!(tree.set_seat_default_scope(seat, Some(menu)));
    stack.detach(&mut tree).unwrap();
    assert_eq!(tree.seat_default_scope(seat), Some(menu));
}

#[test]
fn stack_prunes_rebound_layer_and_cannot_mutate_another_tree() {
    let mut tree = UiTree::new();
    let mut other = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
    let hud = node(&mut tree, None, bounds);
    let overlay = node(&mut tree, Some(hud), bounds);
    let other_hud = node(&mut other, None, bounds);
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    let _other_stack =
        ActivatableStack::new(&mut other, other_hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    stack
        .push(&mut tree, overlay, InputRoutePolicy::UI_ONLY)
        .unwrap();

    assert_eq!(stack.detach(&mut other), Err(StackError::HudUnavailable));
    assert_eq!(
        other.input_route_policy(other_hud, other_hud),
        CoreRoutePolicy::UiThenEngine
    );
    assert_eq!(
        tree.input_route_policy(hud, overlay),
        CoreRoutePolicy::UiOnly
    );
    tree.retire_occupant(overlay).unwrap();
    stack.refresh(&mut tree).unwrap();
    assert_eq!(stack.active_node(), hud);
    assert_eq!(
        tree.input_route_policy(hud, overlay),
        CoreRoutePolicy::EngineOnly
    );
}

fn key_binding(action: ActionId, key: KeyCode) -> LayerActionBinding {
    LayerActionBinding::new(
        action,
        ActionTrigger::Keyboard(KeyStroke::logical(key, Default::default())),
    )
}

fn gamepad_press(seat: SeatId) -> InputEvent {
    InputEvent::GamepadButton {
        seat,
        button: KeyCode::GamepadSouth,
        pressed: true,
        repeat: false,
    }
}

#[test]
fn action_bar_and_dispatch_follow_overrides_fallthrough_and_pop() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 80.0);
    let hud = node(&mut tree, None, bounds);
    let wheel = node(&mut tree, Some(hud), bounds);
    let seat = SeatId::PRIMARY;
    let device = PromptDevice::KeyboardMouse;
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    let mut bar = InputActionBar::default();
    let [jump, map, select] = [ActionId(1), ActionId(2), ActionId(3)];
    for (action, label) in [(jump, "jump"), (map, "map"), (select, "select")] {
        assert!(
            bar.bind(None, action, device, prompt(label, label))
                .is_none()
        );
    }
    stack
        .register_layer_action(&mut tree, hud, key_binding(map, KeyCode::Function(2)))
        .unwrap();
    for (layer, action) in [(hud, jump), (wheel, select)] {
        if layer == wheel {
            stack
                .push(&mut tree, wheel, InputRoutePolicy::GAME_AND_UI)
                .unwrap();
        }
        for binding in [
            key_binding(action, KeyCode::Function(1))
                .with_label("Choose")
                .with_group("main"),
            LayerActionBinding::new(action, ActionTrigger::Gamepad(KeyCode::GamepadSouth)),
        ] {
            assert!(
                stack
                    .register_layer_action(&mut tree, layer, binding)
                    .unwrap()
            );
        }
    }
    for (event, layer, action, source) in [
        (function_key(1), wheel, select, ActiveInputDevice::Keyboard),
        (
            gamepad_press(seat),
            wheel,
            select,
            ActiveInputDevice::Gamepad,
        ),
        (function_key(2), hud, map, ActiveInputDevice::Keyboard),
    ] {
        assert_eq!(
            stack.dispatch_action(&mut tree, &event),
            Ok(ActionDispatchOutcome::Matched {
                layer,
                action,
                device: source
            })
        );
    }
    let keys = stack
        .resolve_active_prompts(&mut tree, seat, device)
        .unwrap();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0].layer(), wheel);
    assert_eq!(keys[0].binding().action(), select);
    assert_eq!(keys[0].binding().label(), Some("Choose"));
    assert_eq!(keys[0].binding().group(), Some("main"));
    assert_eq!(keys[1].binding().action(), map);
    drop(keys);
    let buttons = stack
        .resolve_active_prompts(&mut tree, seat, PromptDevice::GamepadSteamDeck)
        .unwrap();
    assert_eq!(buttons.len(), 1);
    assert_eq!(buttons[0].binding().action(), select);
    drop(buttons);
    assert_eq!(bar.resolve_active(&tree, &stack, seat, jump), None);
    assert_eq!(
        bar.resolve_active(&tree, &stack, seat, select),
        Some(&prompt("select", "select"))
    );
    assert_eq!(
        bar.resolve_active(&tree, &stack, seat, map),
        Some(&prompt("map", "map"))
    );

    stack
        .set_layer_action_policy(
            &mut tree,
            wheel,
            LayerActionPolicy::new(ActionPropagation::ConsumeLayer),
        )
        .unwrap();
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(2)),
        Ok(ActionDispatchOutcome::Suppressed { by_layer: wheel })
    );
    assert_eq!(bar.resolve_active(&tree, &stack, seat, map), None);
    assert_eq!(stack.pop(&mut tree).unwrap(), Some(wheel));
    assert_eq!(
        bar.resolve_active(&tree, &stack, seat, jump),
        Some(&prompt("jump", "jump"))
    );
    assert_eq!(bar.resolve_active(&tree, &stack, seat, select), None);
    stack
        .push(&mut tree, wheel, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        Ok(ActionDispatchOutcome::Matched {
            layer: hud,
            action: jump,
            device: ActiveInputDevice::Keyboard
        })
    );
}

#[test]
fn ui_only_blocks_even_explicit_fallthrough_for_its_seat_only() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 80.0);
    let hud = node(&mut tree, None, bounds);
    let pause = node(&mut tree, Some(hud), bounds);
    let banner = node(&mut tree, Some(hud), bounds);
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    let first = SeatId::PRIMARY;
    let second = SeatId(1);
    let jump = ActionId(1);
    stack
        .register_layer_action(
            &mut tree,
            hud,
            LayerActionBinding::new(jump, ActionTrigger::Gamepad(KeyCode::GamepadSouth)),
        )
        .unwrap();
    stack
        .push(&mut tree, pause, InputRoutePolicy::UI_ONLY)
        .unwrap();
    stack
        .set_layer_action_policy(
            &mut tree,
            pause,
            LayerActionPolicy::new(ActionPropagation::FallthroughToLower),
        )
        .unwrap();
    stack
        .register_layer_action(
            &mut tree,
            pause,
            key_binding(ActionId(2), KeyCode::Function(1)),
        )
        .unwrap();
    stack
        .push(&mut tree, banner, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        Ok(ActionDispatchOutcome::Matched {
            layer: pause,
            action: ActionId(2),
            device: ActiveInputDevice::Keyboard
        })
    );
    assert_eq!(
        stack.dispatch_action_for_seat(&mut tree, first, &gamepad_press(first)),
        Ok(ActionDispatchOutcome::Suppressed { by_layer: pause })
    );
    assert_eq!(
        stack.dispatch_action_for_seat(&mut tree, second, &gamepad_press(first)),
        Ok(ActionDispatchOutcome::Unmatched)
    );
    assert_eq!(
        stack.dispatch_action(&mut tree, &gamepad_press(second)),
        Ok(ActionDispatchOutcome::Matched {
            layer: hud,
            action: jump,
            device: ActiveInputDevice::Gamepad
        })
    );
    let device = PromptDevice::GamepadXbox;
    assert!(
        stack
            .resolve_active_prompts(&mut tree, first, device)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        stack
            .resolve_active_prompts(&mut tree, second, device)
            .unwrap()[0]
            .binding()
            .action(),
        jump
    );
}

#[test]
fn modal_escape_owns_hud_repeats_until_core_receives_the_release() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 80.0);
    let hud = node(&mut tree, None, bounds);
    let modal = node(&mut tree, Some(hud), bounds);
    let seat = SeatId::PRIMARY;
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    let action = ActionId(1);
    for binding in [
        key_binding(action, KeyCode::Escape),
        LayerActionBinding::new(action, ActionTrigger::Gamepad(KeyCode::GamepadEast)),
    ] {
        stack
            .register_layer_action(&mut tree, hud, binding.with_repeat(true))
            .unwrap();
    }
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        hud,
        Layer::new(modal, LayerKind::Modal).with(|layer| layer.dismiss_on_escape = true),
    ))
    .unwrap();
    stack
        .push(&mut tree, modal, InputRoutePolicy::UI_ONLY)
        .unwrap();
    let escape = |repeat| InputEvent::KeyDown {
        stroke: KeyStroke {
            key: KeyCode::Escape,
            physical_key: Some(PhysicalKey(0x29)),
            modifiers: Default::default(),
        },
        repeat,
    };
    assert_eq!(
        stack.dispatch_action(&mut tree, &escape(false)),
        Ok(ActionDispatchOutcome::Suppressed { by_layer: modal })
    );
    let response = tree.dispatch(hud, escape(false), Default::default());
    assert!(response.consumed);
    let (_, outcome) = stack
        .settle_cancel_response(
            &mut tree,
            response,
            |tree, attempt| {
                assert!(tree.resolve_dismiss_attempt(attempt, true));
            },
            |_, _| panic!(),
        )
        .unwrap();
    assert_eq!(outcome, CancelOutcome::Dismissed { attempts: 1 });
    assert_eq!(stack.active_node(), hud);
    let cancel = InputEvent::GamepadButton {
        seat,
        button: KeyCode::GamepadEast,
        pressed: true,
        repeat: true,
    };
    for event in [escape(true), cancel] {
        assert_eq!(
            stack.dispatch_action(&mut tree, &event),
            Ok(ActionDispatchOutcome::Unmatched)
        );
    }
    assert!(matches!(
        stack.dispatch_action_for_seat(&mut tree, SeatId(2), &escape(true)),
        Ok(ActionDispatchOutcome::Matched { .. })
    ));
    let release = InputEvent::KeyUp {
        stroke: KeyStroke::physical(PhysicalKey(0x29), Default::default()),
    };
    assert_eq!(
        stack.dispatch_action(&mut tree, &release),
        Ok(ActionDispatchOutcome::Unmatched)
    );
    assert!(tree.dispatch(hud, release, Default::default()).consumed);
    for repeat in [false, true] {
        assert_eq!(
            stack.dispatch_action(&mut tree, &escape(repeat)),
            Ok(ActionDispatchOutcome::Matched {
                layer: hud,
                action,
                device: ActiveInputDevice::Keyboard,
            })
        );
    }
}

#[test]
fn action_registration_handles_repeats_disabling_and_device_mismatches() {
    let mut tree = UiTree::new();
    let hud = node(&mut tree, None, Rect::new(0.0, 0.0, 100.0, 80.0));
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    let [first, second] = [ActionId(1), ActionId(2)];
    assert!(
        !stack
            .register_layer_action(
                &mut tree,
                hud,
                LayerActionBinding::new(first, ActionTrigger::Gamepad(KeyCode::Enter))
            )
            .unwrap()
    );
    for action in [first, second] {
        stack
            .register_layer_action(
                &mut tree,
                hud,
                key_binding(action, KeyCode::Function(1)).with_repeat(action == second),
            )
            .unwrap();
    }
    let repeated = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Function(1), Default::default()),
        repeat: true,
    };
    let matched = |action| {
        Ok(ActionDispatchOutcome::Matched {
            layer: hud,
            action,
            device: ActiveInputDevice::Keyboard,
        })
    };
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        matched(first)
    );
    assert_eq!(
        stack.dispatch_action(&mut tree, &repeated),
        Ok(ActionDispatchOutcome::Unmatched)
    );
    stack
        .register_layer_action(
            &mut tree,
            hud,
            key_binding(first, KeyCode::Function(1)).with_repeat(true),
        )
        .unwrap();
    assert_eq!(stack.dispatch_action(&mut tree, &repeated), matched(first));
    assert!(stack.set_layer_action_enabled(hud, first, false));
    assert_eq!(stack.dispatch_action(&mut tree, &repeated), matched(second));
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        matched(second)
    );
    assert_eq!(
        stack
            .resolve_active_prompts(&mut tree, SeatId::PRIMARY, PromptDevice::KeyboardMouse)
            .unwrap()[0]
            .binding()
            .action(),
        second
    );
    assert!(stack.unregister_layer_action(hud, second));
    assert!(!stack.unregister_layer_action(hud, second));
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        Ok(ActionDispatchOutcome::Unmatched)
    );
    stack
        .register_layer_action(
            &mut tree,
            hud,
            LayerActionBinding::new(first, ActionTrigger::Gamepad(KeyCode::GamepadL1))
                .with_repeat(true),
        )
        .unwrap();
    let shoulder = |pressed| InputEvent::GamepadButton {
        seat: SeatId::PRIMARY,
        button: KeyCode::GamepadL1,
        pressed,
        repeat: true,
    };
    assert_eq!(
        stack.dispatch_action(&mut tree, &shoulder(true)),
        Ok(ActionDispatchOutcome::Matched {
            layer: hud,
            action: first,
            device: ActiveInputDevice::Gamepad
        })
    );
    assert_eq!(
        stack.dispatch_action(&mut tree, &shoulder(false)),
        Ok(ActionDispatchOutcome::Unmatched)
    );
    stack.clear_layer_actions(hud);
    assert_eq!(
        stack.dispatch_action(&mut tree, &shoulder(true)),
        Ok(ActionDispatchOutcome::Unmatched)
    );
}

#[test]
fn stack_consumed_presses_switch_action_bar_to_the_seats_playstation_glyphs() {
    let mut tree = UiTree::new();
    let hud = node(&mut tree, None, Rect::new(0.0, 0.0, 100.0, 80.0));
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    let mut bar = InputActionBar::default();
    let action = ActionId(1);
    let seat = SeatId(2);
    tree.set_controller_glyph_family_for_seat(seat, ControllerGlyphFamily::PlayStation);
    for (binding, device, label) in [
        (
            key_binding(action, KeyCode::Function(1)),
            PromptDevice::KeyboardMouse,
            "F1",
        ),
        (
            LayerActionBinding::new(action, ActionTrigger::Gamepad(KeyCode::GamepadSouth)),
            PromptDevice::GamepadPlayStation,
            "cross",
        ),
    ] {
        stack
            .register_layer_action(&mut tree, hud, binding)
            .unwrap();
        assert!(
            bar.bind(None, action, device, prompt(label, label))
                .is_none()
        );
    }
    for (event, label) in [
        (function_key(1), "F1"),
        (gamepad_press(seat), "cross"),
        (function_key(1), "F1"),
    ] {
        assert!(matches!(
            stack.dispatch_action_for_seat(&mut tree, seat, &event),
            Ok(ActionDispatchOutcome::Matched { .. })
        ));
        assert_eq!(
            bar.resolve_active(&tree, &stack, seat, action),
            Some(&prompt(label, label))
        );
        assert_eq!(
            PromptDevice::for_seat(&tree, SeatId::PRIMARY),
            PromptDevice::KeyboardMouse
        );
    }
}

#[test]
fn reusable_projection_and_single_lookup_agree_on_shadowed_and_alternate_triggers() {
    let mut tree = UiTree::new();
    let hud = node(&mut tree, None, Rect::new(0.0, 0.0, 100.0, 80.0));
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    let mut bar = InputActionBar::default();
    let device = PromptDevice::KeyboardMouse;
    let seat = SeatId::PRIMARY;
    let alternate = ActionId(20);
    let hidden = ActionId(21);
    for action in [alternate, hidden] {
        assert!(
            bar.bind(None, action, device, prompt("key", "key"))
                .is_none()
        );
    }
    for number in 1..=10 {
        stack
            .register_layer_action(
                &mut tree,
                hud,
                key_binding(ActionId(number.into()), KeyCode::Function(number)),
            )
            .unwrap();
    }
    for (action, number) in [(alternate, 1), (hidden, 2), (alternate, 11)] {
        stack
            .register_layer_action(
                &mut tree,
                hud,
                key_binding(action, KeyCode::Function(number)),
            )
            .unwrap();
    }
    let mut out = Vec::with_capacity(12);
    let storage = out.as_ptr();
    for current in [device, PromptDevice::GamepadXbox, device] {
        stack
            .resolve_active_prompts_into(&tree, seat, current, &mut out)
            .unwrap();
        assert_eq!(out.as_ptr(), storage);
        if current == device {
            assert_eq!(out.len(), 11);
            assert_eq!(out[10].binding().action(), alternate);
            assert!(!out.iter().any(|entry| entry.binding().action() == hidden));
        } else {
            assert!(out.is_empty());
        }
    }
    assert_eq!(bar.resolve_active(&tree, &stack, seat, hidden), None);
    assert_eq!(
        bar.resolve_active(&tree, &stack, seat, alternate),
        Some(&prompt("key", "key"))
    );
}

#[test]
fn editing_allows_function_keys_but_ime_owns_keyboard_and_gamepad_for_its_seat() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 80.0);
    let hud = node(&mut tree, None, bounds);
    let editor = tree
        .spawn_child(
            hud,
            NodeKind::Text("".into()),
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.node_mut(editor).unwrap().set_bounds(bounds).unwrap();
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    tree.set_text_input(editor, Some(Default::default()));
    assert!(tree.set_focus_in(hud, editor));
    assert!(tree.is_text_editing(editor));
    let action = ActionId(1);
    for key in [
        KeyCode::Character("e".into()),
        KeyCode::Backspace,
        KeyCode::Space,
        KeyCode::Dead(Some('^')),
    ] {
        stack
            .register_layer_action(&mut tree, hud, key_binding(action, key.clone()))
            .unwrap();
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(key, Default::default()),
            repeat: false,
        };
        assert_eq!(
            stack.dispatch_action(&mut tree, &event),
            Ok(ActionDispatchOutcome::Unmatched)
        );
        assert_eq!(
            stack.dispatch_action_for_seat(&mut tree, SeatId(2), &event),
            Ok(ActionDispatchOutcome::Matched {
                layer: hud,
                action,
                device: ActiveInputDevice::Keyboard
            })
        );
    }
    let device = PromptDevice::KeyboardMouse;
    assert!(
        stack
            .resolve_active_prompts(&mut tree, SeatId::PRIMARY, device)
            .unwrap()
            .is_empty()
    );
    let seat = SeatId::PRIMARY;
    let mut bar = InputActionBar::default();
    let physical = KeyStroke::physical(PhysicalKey(0x3a), Default::default());
    let pad = PromptDevice::GamepadXbox;
    let presses = [
        (
            LayerActionBinding::new(ActionId(2), ActionTrigger::Keyboard(physical.clone())),
            InputEvent::KeyDown {
                stroke: physical,
                repeat: false,
            },
            device,
        ),
        (
            key_binding(ActionId(3), KeyCode::Function(1)),
            function_key(1),
            device,
        ),
        (
            LayerActionBinding::new(ActionId(4), ActionTrigger::Gamepad(KeyCode::GamepadSouth)),
            gamepad_press(seat),
            pad,
        ),
    ];
    for (binding, event, family) in &presses {
        let action = binding.action();
        stack
            .register_layer_action(&mut tree, hud, binding.clone())
            .unwrap();
        assert!(
            bar.bind(None, action, *family, prompt("hint", "hint"))
                .is_none()
        );
        assert!(matches!(stack.dispatch_action(&mut tree, event),
            Ok(ActionDispatchOutcome::Matched { action: fired, .. }) if fired == action));
        assert!(
            stack
                .resolve_active_prompts(&mut tree, seat, *family)
                .unwrap()
                .iter()
                .any(|entry| entry.binding().action() == action)
        );
        assert!(bar.resolve_active(&tree, &stack, seat, action).is_some());
    }
    let _ = tree.dispatch(
        hud,
        InputEvent::ImePreedit {
            text: "你".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    assert!(tree.text_commit_is_ime(editor));
    for (binding, event, family) in &presses {
        tree.record_active_input_device(
            seat,
            if *family == pad {
                ActiveInputDevice::Gamepad
            } else {
                ActiveInputDevice::Keyboard
            },
        );
        assert_eq!(
            stack.dispatch_action(&mut tree, event),
            Ok(ActionDispatchOutcome::Unmatched)
        );
        assert!(
            stack
                .resolve_active_prompts(&mut tree, seat, *family)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            bar.resolve_active(&tree, &stack, seat, binding.action()),
            None
        );
    }
    assert!(matches!(
        stack.dispatch_action(&mut tree, &gamepad_press(SeatId(2))),
        Ok(ActionDispatchOutcome::Matched {
            action: ActionId(4),
            ..
        })
    ));
}

#[test]
fn modal_scope_blocks_by_default_and_reopening_retires_the_previous_bindings() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 80.0);
    let hud = node(&mut tree, None, bounds);
    let modal = node(&mut tree, Some(hud), bounds);
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    stack
        .register_layer_action(
            &mut tree,
            hud,
            key_binding(ActionId(1), KeyCode::Function(1)),
        )
        .unwrap();
    let open = |tree: &mut UiTree, stack: &mut ActivatableStack| {
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            hud,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
        stack
            .push(tree, modal, InputRoutePolicy::GAME_AND_UI)
            .unwrap();
    };
    open(&mut tree, &mut stack);
    stack
        .register_layer_action(
            &mut tree,
            modal,
            key_binding(ActionId(2), KeyCode::Function(2)),
        )
        .unwrap();
    let blocked = Ok(ActionDispatchOutcome::Suppressed { by_layer: modal });
    assert_eq!(stack.dispatch_action(&mut tree, &function_key(1)), blocked);
    assert!(tree.close_layer(modal));
    open(&mut tree, &mut stack);
    assert_eq!(stack.dispatch_action(&mut tree, &function_key(2)), blocked);
    assert!(tree.close_layer(modal));
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        Ok(ActionDispatchOutcome::Matched {
            layer: hud,
            action: ActionId(1),
            device: ActiveInputDevice::Keyboard
        })
    );
}

#[test]
fn shared_actions_retire_on_last_seat_exit_recycling_and_removal() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 80.0);
    let hud = node(&mut tree, None, bounds);
    let menu = node(&mut tree, Some(hud), bounds);
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    let second = SeatId(1);
    let binding = key_binding(ActionId(1), KeyCode::Function(1));
    assert_eq!(
        stack.register_layer_action(&mut tree, menu, binding.clone()),
        Err(StackError::InvalidLayer)
    );
    stack
        .push(&mut tree, menu, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    stack
        .push_for_seat(&mut tree, second, menu, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    stack
        .register_layer_action(&mut tree, menu, binding.clone())
        .unwrap();
    stack.pop(&mut tree).unwrap();
    assert!(matches!(
        stack.dispatch_action_for_seat(&mut tree, second, &function_key(1)),
        Ok(ActionDispatchOutcome::Matched { .. })
    ));
    tree.retire_input_seat(second);
    stack
        .push(&mut tree, menu, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        Ok(ActionDispatchOutcome::Unmatched)
    );
    stack
        .register_layer_action(&mut tree, menu, binding.clone())
        .unwrap();
    tree.retire_occupant(menu).unwrap();
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        Ok(ActionDispatchOutcome::Unmatched)
    );
    assert_eq!(stack.active_node(), hud);
    stack
        .push(&mut tree, menu, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    assert!(
        stack
            .resolve_active_prompts(&mut tree, SeatId::PRIMARY, PromptDevice::KeyboardMouse)
            .unwrap()
            .is_empty()
    );
    stack
        .register_layer_action(&mut tree, menu, binding)
        .unwrap();
    assert!(tree.remove_subtree(menu));
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        Ok(ActionDispatchOutcome::Unmatched)
    );
    assert!(!stack.unregister_layer_action(menu, ActionId(1)));
    stack.detach(&mut tree).unwrap();
    assert_eq!(
        stack.dispatch_action(&mut tree, &function_key(1)),
        Err(StackError::HudUnavailable)
    );
}

fn prompt(visual_id: &str, accessible_id: &str) -> InputPrompt {
    InputPrompt {
        visual_id: visual_id.into(),
        accessible_id: accessible_id.into(),
    }
}

#[test]
fn action_bar_resolves_context_and_live_device_prompt_ids() {
    let action = ActionId(1);
    let mut bar = InputActionBar::default();
    let contexts = [ContextTag("confirm".into()), ContextTag("inventory".into())];
    for (device, visual, accessible) in [
        (PromptDevice::KeyboardMouse, "key.e", "key.e.label"),
        (PromptDevice::GamepadXbox, "xbox.a", "xbox.a.label"),
        (
            PromptDevice::GamepadPlayStation,
            "ps.cross",
            "ps.cross.label",
        ),
        (PromptDevice::GamepadSwitch, "switch.b", "switch.b.label"),
        (PromptDevice::Touch, "touch.tap", "touch.tap.label"),
    ] {
        assert_eq!(
            bar.bind(None, action, device, prompt(visual, accessible)),
            None
        );
    }
    for (context, visual, accessible) in [
        (&contexts[0], "ps.square", "ps.square.label"),
        (&contexts[1], "ps.circle", "ps.circle.label"),
    ] {
        assert_eq!(
            bar.bind(
                Some(context.clone()),
                action,
                PromptDevice::GamepadPlayStation,
                prompt(visual, accessible)
            ),
            None
        );
    }

    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 80.0);
    let surface = node(&mut tree, None, bounds);
    let inventory = node(&mut tree, Some(surface), bounds);
    let confirm = node(&mut tree, Some(surface), bounds);
    let mount_lifetime = Arc::new(());
    tree.set_mount_interaction_limits(surface, Arc::downgrade(&mount_lifetime), 4, 4)
        .unwrap();
    tree.set_key_context(inventory, Some(contexts[1].clone()));
    tree.set_key_context(confirm, Some(contexts[0].clone()));
    let seat = SeatId::PRIMARY;
    let mut stack = ActivatableStack::new(&mut tree, surface, InputRoutePolicy::GAME_ONLY).unwrap();
    let resolve = |tree: &UiTree, stack: &ActivatableStack| {
        bar.resolve_active(tree, stack, seat, action).unwrap()
    };
    assert_eq!(resolve(&tree, &stack), &prompt("key.e", "key.e.label"));
    stack
        .push(&mut tree, inventory, InputRoutePolicy::GAME_AND_UI)
        .unwrap();
    for (family, visual, accessible) in [
        (ControllerGlyphFamily::Xbox, "xbox.a", "xbox.a.label"),
        (
            ControllerGlyphFamily::PlayStation,
            "ps.circle",
            "ps.circle.label",
        ),
        (
            ControllerGlyphFamily::Nintendo,
            "switch.b",
            "switch.b.label",
        ),
    ] {
        tree.set_controller_glyph_family_for_seat(seat, family);
        let _ = tree.dispatch(
            surface,
            InputEvent::Confirm {
                device: ActiveInputDevice::Gamepad,
                seat,
            },
            Default::default(),
        );
        assert_eq!(resolve(&tree, &stack), &prompt(visual, accessible));
    }
    tree.set_controller_glyph_family_for_seat(seat, ControllerGlyphFamily::PlayStation);
    let dialog = Layer::new(confirm, LayerKind::Modal).with(|layer| layer.anchor = Some(inventory));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, dialog,
    ))
    .unwrap();
    stack
        .push(&mut tree, confirm, InputRoutePolicy::UI_ONLY)
        .unwrap();
    assert_eq!(
        resolve(&tree, &stack),
        &prompt("ps.square", "ps.square.label")
    );
    assert!(tree.close_layer(confirm));
    stack.refresh(&mut tree).unwrap();
    assert_eq!(
        resolve(&tree, &stack),
        &prompt("ps.circle", "ps.circle.label")
    );
    assert_eq!(stack.pop(&mut tree).unwrap(), Some(inventory));
    assert_eq!(
        resolve(&tree, &stack),
        &prompt("ps.cross", "ps.cross.label")
    );
    let _ = tree.dispatch(
        surface,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(1), [10.0; 2]),
        Default::default(),
    );
    assert_eq!(
        resolve(&tree, &stack),
        &prompt("touch.tap", "touch.tap.label")
    );
    let _ = tree.dispatch(surface, unused_key(), Default::default());
    assert_eq!(resolve(&tree, &stack), &prompt("key.e", "key.e.label"));
    assert_eq!(
        bar.resolve(&contexts[1..], action, PromptDevice::GamepadPlayStation),
        Some(&prompt("ps.circle", "ps.circle.label"))
    );
    assert!(
        bar.resolve(&contexts, ActionId(2), PromptDevice::Touch)
            .is_none()
    );
}

#[test]
fn hud_clamps_21_by_9_and_32_by_9_and_anchors_against_the_safe_rect() {
    let hud = HudRoot::default();
    for (width, left) in [(2520.0, 300.0), (3840.0, 960.0)] {
        let viewport = Rect::new(10.0, 20.0, width, 1080.0);
        let safe = hud
            .safe_rect(
                viewport,
                Edges {
                    left: 80.0,
                    right: 20.0,
                    ..Edges::default()
                },
            )
            .unwrap();
        assert_eq!(safe, Rect::new(left + 10.0, 20.0, 1920.0, 1080.0));
        let anchored = HudAnchor::BottomRight
            .place(
                safe,
                [200.0, 50.0],
                Edges {
                    right: 32.0,
                    bottom: 24.0,
                    ..Edges::default()
                },
            )
            .unwrap();
        assert_eq!(anchored, Rect::new(safe.x + 1688.0, 1026.0, 200.0, 50.0));
    }
}

#[test]
fn hud_respects_platform_insets_and_configured_aspect_in_logical_pixels() {
    let hud = HudRoot::new(1.5).unwrap();
    let mapping = UiScalePolicy::NativeDpi.resolve(
        [5040.0, 2160.0],
        2.0,
        1.0,
        Default::default(),
        Edges {
            left: 1200.0,
            right: 40.0,
            top: 160.0,
            bottom: 0.0,
        },
    );
    let safe = hud
        .safe_rect_for_viewport(ViewportMetrics::from(mapping))
        .unwrap();
    assert_eq!(safe, Rect::new(600.0, 80.0, 1500.0, 1000.0));
    assert_eq!(
        HudAnchor::Center.place(
            safe,
            [1800.0, 100.0],
            Edges {
                left: 10.0,
                right: 20.0,
                ..Edges::default()
            }
        ),
        Some(Rect::new(610.0, 530.0, 1470.0, 100.0))
    );
    assert!(HudRoot::new(f32::NAN).is_none());
    assert!(
        hud.safe_rect(
            safe,
            Edges {
                top: safe.height,
                ..Edges::default()
            }
        )
        .is_none()
    );
}

fn slot(fill: CooldownFill, charges: u16, recharge: f32) -> CooldownSlot {
    CooldownSlot::new(fill, NonZeroU16::new(charges).unwrap(), recharge, 0.5)
}

#[test]
fn hotbar_combines_charge_recharge_global_cooldown_pulse_and_selection() {
    let mut bar = Hotbar::new(
        vec![
            slot(CooldownFill::Radial, 2, 2.0),
            slot(CooldownFill::Linear, 1, 1.0),
        ],
        0.5,
    );
    assert!(bar.select(Some(0)));
    assert!(!bar.select(Some(2)));
    assert_eq!(bar.selected(), Some(0));
    assert!(bar.try_use(0));
    assert!(!bar.try_use(1));
    bar.tick(0.25);
    let active = bar.project(0).unwrap();
    assert_eq!(active.fill, CooldownFill::Radial);
    assert_eq!(active.charges, 1);
    assert_eq!(active.recharge_progress, 0.125);
    assert_eq!(active.gcd_progress, 0.5);
    assert!(active.selected);
    assert!(!active.ready);
    let other = bar.project(1).unwrap();
    assert_eq!(other.fill, CooldownFill::Linear);
    assert_eq!(other.recharge_progress, 1.0);
    assert_eq!(other.gcd_progress, 0.5);
    assert!(!other.ready);
    assert!(!other.selected);

    bar.tick(0.25);
    assert_eq!(bar.project(0).unwrap().ready_pulse, 1.0);
    assert!(bar.try_use(0));
    bar.tick(0.5);
    assert!(!bar.try_use(0));
    assert_eq!(bar.project(0).unwrap().gcd_progress, 1.0);
    assert_eq!(bar.project(1).unwrap().ready_pulse, 1.0);
    bar.tick(1.125);
    let restored = bar.project(0).unwrap();
    assert!(restored.ready);
    assert_eq!(restored.charges, 1);
    assert_eq!(restored.recharge_progress, 0.0625);
    assert_eq!(restored.ready_pulse, 0.75);
}

#[test]
fn cooldown_catches_up_multiple_charges_and_ignores_invalid_deltas() {
    let mut whole = slot(CooldownFill::Linear, 3, 0.25);
    let mut split = slot(CooldownFill::Linear, 3, 0.25);
    for slot in [&mut whole, &mut split] {
        for _ in 0..3 {
            assert!(slot.try_use());
        }
        assert!(!slot.try_use());
    }
    whole.tick(0.625);
    for _ in 0..5 {
        split.tick(0.125);
    }
    let halfway = split.project();
    assert_eq!(whole.project(), halfway);
    assert_eq!(halfway.charges, 2);
    assert_eq!(halfway.recharge_progress, 0.5);
    assert_eq!(halfway.ready_pulse, 0.25);
    for invalid in [f32::NAN, f32::INFINITY, -1.0] {
        whole.tick(invalid);
        assert_eq!(whole.project(), halfway);
    }
    whole.tick(f32::MAX);
    assert_eq!(whole.project().charges, 3);
    assert_eq!(whole.project().recharge_progress, 1.0);
    assert_eq!(whole.project().ready_pulse, 0.0);
}

#[test]
fn cooldown_projection_separates_blocking_gcd_from_secondary_recharge() {
    let mut bar = Hotbar::new(vec![slot(CooldownFill::Linear, 2, 2.0)], 1.0);

    assert!(bar.try_use(0));
    bar.tick(0.25);
    let gcd = bar.project(0).unwrap();
    assert_eq!(gcd.charges, 1);
    assert_eq!(gcd.blocking_fraction(), 0.75);
    assert_eq!(gcd.recharge_remaining_fraction(), 0.875);

    bar.tick(0.75);
    let ready_with_recharge = bar.project(0).unwrap();
    assert!(ready_with_recharge.ready);
    assert_eq!(ready_with_recharge.blocking_fraction(), 0.0);
    assert_eq!(ready_with_recharge.recharge_remaining_fraction(), 0.5);
}

#[test]
fn cooldown_projection_uses_the_longer_zero_charge_blocker() {
    let mut bar = Hotbar::new(vec![slot(CooldownFill::Linear, 1, 2.0)], 1.0);

    assert!(bar.try_use(0));
    bar.tick(0.25);
    let projection = bar.project(0).unwrap();
    assert_eq!(projection.charges, 0);
    assert_eq!(projection.blocking_fraction(), 0.875);
    assert_eq!(projection.recharge_remaining_fraction(), 0.0);

    bar.tick(0.75);
    let still_recharging = bar.project(0).unwrap();
    assert!(!still_recharging.ready);
    assert_eq!(still_recharging.blocking_fraction(), 0.5);

    bar.tick(1.0);
    let restored = bar.project(0).unwrap();
    assert!(restored.ready);
    assert_eq!(restored.blocking_fraction(), 0.0);
}

#[test]
fn chat_fades_as_passive_and_resumes_or_closes_beneath_a_modal() {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
    let hud = node(&mut tree, None, bounds);
    let gameplay = node(&mut tree, Some(hud), bounds);
    let chat_root = node(&mut tree, Some(hud), bounds);
    let chat_message = node(&mut tree, Some(chat_root), bounds);
    let modal = node(&mut tree, None, Rect::new(50.0, 50.0, 40.0, 40.0));
    let dialog = Layer::new(modal, LayerKind::Modal);
    let modal_policy = InputRoutePolicy {
        cursor_lock: Some(CursorLock::Unlocked),
        ..InputRoutePolicy::UI_ONLY
    };
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    let mut chat = ChatOverlay::new(
        &mut tree,
        &stack,
        chat_root,
        ChatTiming {
            hold_seconds: 0.5,
            fade_in_seconds: 0.25,
            fade_out_seconds: 0.5,
        },
    )
    .unwrap();
    let point = [10.0; 2];
    assert_eq!(tree.hit_test(hud, point), Some(gameplay));
    chat.notify_message();
    chat.tick(&stack, 0.125);
    assert_eq!(chat.project(&stack).opacity, 0.5);
    chat.tick(&stack, 0.625);
    assert_eq!(chat.project(&stack).opacity, 0.5);
    assert_eq!(
        chat.project(&stack).pointer_filter,
        PointerFilter::IgnoreTree
    );
    assert_eq!(tree.hit_test(hud, point), Some(gameplay));

    assert!(chat.set_open(&mut tree, &mut stack, true).unwrap());
    assert_eq!(tree.hit_test(hud, point), Some(chat_message));
    assert_eq!(stack.input_route_policy(), InputRoutePolicy::UI_ONLY);
    chat.tick(&stack, 0.125);
    assert_eq!(chat.project(&stack).opacity, 1.0);

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(hud, dialog))
        .unwrap();
    stack.push(&mut tree, modal, modal_policy).unwrap();
    assert_eq!(stack.active_node(), modal);
    assert!(chat.project(&stack).open);
    assert_eq!(
        chat.project(&stack).pointer_filter,
        PointerFilter::IgnoreTree
    );
    assert_eq!(
        tree.style(chat_root).unwrap().pointer_filter,
        PointerFilter::IgnoreTree
    );
    assert_ne!(tree.hit_test(hud, point), Some(chat_message));
    assert!(tree.close_layer(modal));
    stack.refresh(&mut tree).unwrap();
    assert_eq!(stack.active_node(), chat_root);
    assert_eq!(tree.hit_test(hud, point), Some(chat_message));

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(hud, dialog))
        .unwrap();
    stack.push(&mut tree, modal, modal_policy).unwrap();
    assert!(chat.set_open(&mut tree, &mut stack, false).unwrap());
    assert!(!chat.project(&stack).open);
    assert_eq!(stack.active_node(), modal);
    assert_eq!(stack.input_route_policy(), modal_policy);
    chat.tick(&stack, 0.25);
    assert_eq!(chat.project(&stack).opacity, 0.5);
    assert!(tree.close_layer(modal));
    stack.refresh(&mut tree).unwrap();
    assert_eq!(stack.input_route_policy(), InputRoutePolicy::GAME_ONLY);
    assert_eq!(tree.hit_test(hud, point), Some(gameplay));
    chat.tick(&stack, 0.25);
    assert_eq!(chat.project(&stack).opacity, 0.0);
}

fn pause_inventory() -> (UiTree, ActivatableStack, NodeId, RouteHost<&'static str>) {
    let mut tree = UiTree::new();
    let bounds = Rect::new(0.0, 0.0, 120.0, 120.0);
    let hud = node(&mut tree, None, bounds);
    let pause = node(&mut tree, Some(hud), bounds);
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_AND_UI).unwrap();
    stack
        .push(&mut tree, pause, InputRoutePolicy::UI_ONLY)
        .unwrap();
    let mut routes = RouteHost::new("Inventory");
    for route in ["Sword", "Upgrade"] {
        let _ = routes
            .prepare_request(NavigationIntent::Push(route), route.len())
            .finish();
    }
    (tree, stack, pause, routes)
}

#[test]
fn back_visits_each_child_before_popping_pause() {
    let (mut tree, mut stack, pause, mut routes) = pause_inventory();
    tree.set_gamepad_engaged_for_seat(SeatId::PRIMARY, true);
    for next in [Some("Sword"), Some("Inventory"), None] {
        let (response, outcome) = stack
            .dispatch_cancel_with(
                &mut tree,
                SeatId::PRIMARY,
                ActiveInputDevice::Gamepad,
                Default::default(),
                |_, _| routes.try_back_disposition(),
            )
            .unwrap();
        assert!(response.consumed);
        assert_ne!(response.verdict, RoutingVerdict::PassToEngine);
        if let Some(next) = next {
            assert_eq!(outcome, CancelOutcome::ChildRoute(BackDisposition::Handled));
            assert_eq!(*routes.view().route(), next);
            assert_eq!(stack.active_node(), pause);
        } else {
            assert_eq!(outcome, CancelOutcome::Popped(Some(pause)));
        }
    }
}

#[test]
fn dirty_child_keeps_pause_open_while_confirmation_is_pending() {
    let (mut tree, mut stack, pause, mut routes) = pause_inventory();
    routes.update_guard(
        fret_core::LeaveGuard::dirty("upgrade"),
        fret_core::DraftRevision::new(1),
    );
    for _ in 0..2 {
        let (response, outcome) = stack
            .dispatch_cancel_with(
                &mut tree,
                SeatId::PRIMARY,
                ActiveInputDevice::Keyboard,
                Default::default(),
                |_, _| routes.try_back_disposition(),
            )
            .unwrap();
        assert!(response.consumed);
        assert_eq!(
            outcome,
            CancelOutcome::ChildRoute(BackDisposition::AwaitingConfirmation)
        );
        assert_eq!(*routes.view().route(), "Upgrade");
        assert_eq!(stack.active_node(), pause);
    }
}

#[test]
fn child_back_is_isolated_to_the_dispatching_seat() {
    let (mut tree, mut stack, pause, mut first) = pause_inventory();
    let p2 = SeatId(2);
    let mut second = RouteHost::new("Inventory").with_seat(p2);
    let _ = second
        .prepare_request(NavigationIntent::Push("Bow"), 3)
        .finish();
    stack
        .push_for_seat(&mut tree, p2, pause, InputRoutePolicy::UI_ONLY)
        .unwrap();
    let _ = stack
        .dispatch_cancel_with(
            &mut tree,
            SeatId::PRIMARY,
            ActiveInputDevice::Gamepad,
            Default::default(),
            |_, seat| {
                if seat == p2 {
                    second.try_back_disposition()
                } else {
                    first.try_back_disposition()
                }
            },
        )
        .unwrap();
    assert_eq!(*first.view().route(), "Sword");
    assert_eq!(*second.view().route(), "Bow");
    assert_eq!(stack.active_node(), pause);
    assert_eq!(stack.active_node_for_seat(p2), pause);
}

#[test]
fn composition_edit_and_capture_each_claim_one_back_before_child_routes() {
    use fret_core::{
        input::{CaptureRequest, PointerCapture},
        text::TextEditConfig,
    };
    let (mut tree, mut stack, pause, mut routes) = pause_inventory();
    let root = tree.interaction_root(pause);
    let editor = tree
        .spawn_child(
            pause,
            NodeKind::Text("initial".into()),
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.set_text_input(editor, Some(TextEditConfig::default()));
    assert!(tree.set_focus_in(root, editor));
    assert!(
        tree.dispatch(
            root,
            InputEvent::TextCommit("changed".into()),
            Default::default()
        )
        .consumed
    );
    let preedit = InputEvent::ImePreedit {
        text: "draft".into(),
        selection_utf16: None,
    };
    assert!(tree.dispatch(root, preedit, Default::default()).consumed);
    let mut cancel = |tree: &mut UiTree, stack: &mut ActivatableStack| {
        let (response, outcome) = stack
            .dispatch_cancel_with(
                tree,
                SeatId::PRIMARY,
                ActiveInputDevice::Keyboard,
                Default::default(),
                |_, _| routes.try_back_disposition(),
            )
            .unwrap();
        assert!(response.cancel_claimed);
        assert_eq!(outcome, CancelOutcome::Dismissed { attempts: 0 });
        assert_eq!(stack.active_node(), pause);
    };
    cancel(&mut tree, &mut stack);
    assert!(tree.marked_range_utf16(editor).is_none());
    assert!(tree.text_edit(editor).unwrap().draft().contains("changed"));
    cancel(&mut tree, &mut stack);
    assert!(
        tree.capture_pointer(CaptureRequest::pointer(PointerCapture {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            target: pause,
            pointer_lock: false,
            cancel_on_escape: true
        }))
    );
    cancel(&mut tree, &mut stack);
    assert!(tree.pointer_capture(PointerId::Mouse).is_none());
    assert_eq!(*routes.view().route(), "Upgrade");
}

#[test]
fn managed_dropdown_resolves_before_the_inventory_route() {
    let (mut tree, mut stack, pause, mut routes) = pause_inventory();
    let root = tree.interaction_root(pause);
    let popup = node(&mut tree, Some(pause), Rect::new(10.0, 10.0, 40.0, 40.0));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover).with(|layer| {
            layer.anchor = Some(pause);
            layer.dismiss_on_escape = true;
            layer.managed_dismissal = true;
        }),
    ))
    .unwrap();
    assert!(tree.set_focus_in(root, popup));
    let response = tree.dispatch(
        root,
        InputEvent::Cancel {
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Gamepad,
        },
        Default::default(),
    );
    let (response, outcome) = stack
        .settle_cancel_response(
            &mut tree,
            response,
            |tree, attempt| {
                assert!(tree.resolve_dismiss_attempt(attempt, true));
            },
            |_, _| routes.try_back_disposition(),
        )
        .unwrap();
    assert!(response.consumed);
    assert_eq!(outcome, CancelOutcome::Dismissed { attempts: 1 });
    assert!(tree.layer_open_generation(popup).is_none());
    assert_eq!(*routes.view().route(), "Upgrade");
    assert_eq!(stack.active_node(), pause);
}

#[test]
fn raw_escape_handoff_and_repeat_stay_with_ime() {
    let (mut tree, mut stack, pause, _) = pause_inventory();
    let root = tree.interaction_root(pause);
    let editor = tree
        .spawn_child(
            pause,
            NodeKind::Text("edit".into()),
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.set_text_input(editor, Some(fret_core::text::TextEditConfig::default()));
    assert!(tree.set_focus_in(root, editor));
    for text in ["draft", ""] {
        let _ = tree.dispatch(
            root,
            InputEvent::ImePreedit {
                text: text.into(),
                selection_utf16: None,
            },
            Default::default(),
        );
    }
    for repeat in [false, true] {
        let stroke = KeyStroke {
            key: KeyCode::Escape,
            physical_key: Some(PhysicalKey(0x29)),
            modifiers: Default::default(),
        };
        let (response, _) = stack
            .dispatch_escape_with(
                &mut tree,
                SeatId::PRIMARY,
                stroke,
                repeat,
                Default::default(),
                |_, _| panic!(),
            )
            .unwrap();
        assert!(response.ime_owned && response.cancel_claimed);
        assert_eq!(stack.active_node(), pause);
    }
}

#[test]
fn declined_managed_popover_still_owns_cancel() {
    let (mut tree, mut stack, pause, _) = pause_inventory();
    let root = tree.interaction_root(pause);
    let popup = node(&mut tree, Some(pause), Rect::new(10., 10., 40., 40.));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover).with(|l| {
            l.anchor = Some(pause);
            l.dismiss_on_escape = true;
            l.managed_dismissal = true;
        }),
    ))
    .unwrap();
    let opening = tree.opening_id(popup).unwrap();
    assert!(tree.set_focus_in(root, popup));
    let (response, _) = stack
        .dispatch_cancel_with(
            &mut tree,
            SeatId::PRIMARY,
            ActiveInputDevice::Gamepad,
            Default::default(),
            |_, _| panic!(),
        )
        .unwrap();
    assert!(response.cancel_claimed);
    let attempt = tree.queued_dismiss_attempts().next().unwrap();
    assert!(tree.resolve_dismiss_attempt(attempt, false));
    assert_eq!(tree.opening_id(popup), Some(opening));
    assert_eq!(stack.active_node(), pause);
}

#[test]
fn armed_rebind_claims_cancel_before_child_back() {
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mut base = fret_base::BaseRuntime::default();
    let binding = store.path("binding");
    assert!(store.set(binding, "Key(E)".into()));
    let mount = base
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(
                r#"@fret(1)
extern binding: String
action capture_cancelled()
export component Main() {
    row { input_capture(key: "capture", value <=> binding) {
        on cancel => emit capture_cancelled()
        button(key: "trigger", w: 100px, h: 32px) @wire(headless::InputCapture::Trigger) as export part trigger
    } }
}"#,
            )
            .unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let trigger = tree.find_unique_by_key(root, "trigger").unwrap();
    let id = base
        .control(tree.find_unique_by_key(root, "capture").unwrap())
        .unwrap();
    let mut stack = ActivatableStack::new(&mut tree, root, InputRoutePolicy::UI_ONLY).unwrap();
    assert!(tree.set_focus_in(root, trigger));
    let seat = SeatId::PRIMARY;
    let device = ActiveInputDevice::Gamepad;
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::Confirm { seat, device },
        Default::default(),
    );
    assert!(base.input_capture_is_armed(id));
    let response = base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::Cancel { seat, device },
        Default::default(),
    );
    assert!(response.cancel_claimed);
    stack
        .settle_cancel_response(&mut tree, response, |_, _| panic!(), |_, _| panic!())
        .unwrap();
    assert!(!base.input_capture_is_armed(id));
}

#[test]
fn controlled_popover_rejection_preserves_opening_and_child_history() {
    use fret_base::{WriteOutcome, WriteRejection};
    let mut store = fret_data::DataStore::new();
    let open = store.path("parent_open");
    assert!(store.set(open, true.into()));
    let mut ui = fret_test::FretTester::mount_with_store(
        fret_data::parse_blueprint(
            r#"@fret(1)
extern parent_open: Bool = "parent_open"
action request_close(Bool) = "request_close"
export component Main() {
    row {
        popover(key: "parent", open: parent_open) {
            on open_change(open) => emit request_close(open)
            button(key: "anchor", w: 80px, h: 32px) @wire(headless::Popover::Trigger) as export part trigger
            col(key: "parent-panel", w: 180px, h: 100px) @wire(headless::Popover::Content) as export part content { text("draft") }
        }
    }
}"#,
        )
        .unwrap(),
        "Main",
        (320., 240.),
        fret_base::CONTROL_TAGS,
        store,
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
    let root = ui.root();
    let anchor = ui.tree.find_unique_by_key(root, "anchor").unwrap();
    let panel = ui.tree.find_unique_by_key(root, "parent-panel").unwrap();
    let opening = ui.tree.opening_id(panel).unwrap();
    let mut stack = ActivatableStack::new(&mut ui.tree, root, InputRoutePolicy::UI_ONLY).unwrap();
    let _ = ui.tree.set_focus_in(root, anchor);
    ui.with_mount(|tree, store, base, _| {
        let response = base.dispatch(
            tree,
            store,
            root,
            InputEvent::Cancel {
                seat: SeatId::PRIMARY,
                device: ActiveInputDevice::Gamepad,
            },
            Default::default(),
        );
        let (response, _) = stack
            .settle_cancel_response(
                tree,
                response,
                |tree, attempt| {
                    assert!(base.dismiss_attempt(tree, store, attempt));
                },
                |_, _| panic!("overlay owns Back"),
            )
            .unwrap();
        assert!(response.cancel_claimed);
        let key = store
            .publish_frame(tree, [])
            .unwrap()
            .into_actions()
            .find_map(|action| base.edit_key_for_action(&action))
            .unwrap();
        assert!(base.acknowledge_write(
            tree,
            store,
            key,
            WriteOutcome::Rejected(WriteRejection {
                code: "veto".into(),
                message: "Keep draft".into()
            })
        ));
        assert_eq!(tree.opening_id(panel), Some(opening));
        assert_eq!(store.get(open), Some(&true.into()));
    })
    .unwrap();
}
