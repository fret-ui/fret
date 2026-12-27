#![forbid(unsafe_code)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use fret_base::{BaseRuntime, ControlId};
use fret_core::{
    ActiveInputDevice, ChangeSource, EditMode, EditPhase, InputDeviceId, InputEvent, InputOrigin,
    InputResponse, InputRoutePolicy, InputRoutingVerdict, KeyCode, KeyStroke, NodeId,
    PointerButton, PointerId, PseudoState, SeatId, UiAction, UiTree,
    input::{GamepadAxis, PhysicalSequenceId, PointerSequenceKey},
    layout::{LayoutPass, ViewportMetrics},
    observe::{CoreFrameStats, UiObserver},
};
use fret_data::{DataStore, UiValue, patch::MountedBlueprint};

const PLAYER: SeatId = SeatId(2);
const FIRST_MOUSE: InputDeviceId = InputDeviceId(41);
const SECOND_MOUSE: InputDeviceId = InputDeviceId(42);
const KEYBOARD: InputDeviceId = InputDeviceId(43);
const INVENTORY: &str = r#"@fret(1)
struct Transfer { from: String; to: String }
action picked(String)
action moved(Transfer)
action cancelled(String)
export component Main() {
    slot_transfer(key: "inventory") {
        on pickup(key) => emit picked(key)
        on transfer(from: source, to: destination) => emit moved({ from: source, to: destination })
        on cancel(key) => emit cancelled(key)
        row {
            row(key: "source", item_key: "sword", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as export part slot
            row(key: "destination", item_key: "shield", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as export part slot
        }
    }
}
"#;
const BINDING: &str = r#"@fret(1)
extern binding: String
action cancelled()
export component Main() {
    col {
        input_capture(key: "capture", value <=> binding) {
            on cancel => emit cancelled()
            col {
                button(key: "trigger", w: 100px, h: 32px) @wire(headless::InputCapture::Trigger) as export part trigger
                text_input(key: "editor", w: 100px, h: 32px)
            }
        }
        button(key: "other", w: 100px, h: 32px)
    }
}
"#;
const WHEEL: &str = r#"@fret(1)
action chose(String)
export component Main() {
    radial_menu(key: "wheel", w: 200px, h: 200px, value: "") {
        on change(value) => {
            if (value != null) {
                emit chose(value ?? "")
            }
        }
        row(key: "east", item_key: "east", w: 30px, h: 30px) @wire(headless::RadialMenu::Item) as export part item
        row(key: "west", item_key: "west", w: 30px, h: 30px) @wire(headless::RadialMenu::Item) as export part item
    }
}
"#;

struct Scene {
    tree: UiTree,
    store: DataStore,
    base: BaseRuntime,
    mount: MountedBlueprint,
}

impl Scene {
    fn new(source: &str) -> Self {
        Self::with_binding(source, "Unset")
    }

    fn with_binding(source: &str, binding: &str) -> Self {
        let mut store = DataStore::new();
        if source == BINDING {
            let path = store.path("binding");
            assert!(store.set(path, UiValue::from(binding)));
        }
        let (mut base, mut tree, store, mount) = crate::common::mount(source, "Main", store);
        tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));
        base.sync_layout(&mut tree);
        tree.set_pointer_device_seat(FIRST_MOUSE, PLAYER);
        tree.set_pointer_device_seat(SECOND_MOUSE, PLAYER);
        tree.set_pointer_device_seat(KEYBOARD, PLAYER);
        Self {
            tree,
            store,
            base,
            mount,
        }
    }

    fn node(&self, key: &str) -> NodeId {
        self.tree.find_by_key(self.mount.root(), key).unwrap()
    }

    fn control(&self, key: &str) -> ControlId {
        self.base.control(self.node(key)).unwrap()
    }

    fn point(&self, key: &str) -> [f32; 2] {
        crate::common::center(&self.tree, self.node(key))
    }

    fn focus(&mut self, key: &str) {
        let node = self.node(key);
        assert!(
            self.tree
                .set_focus_for_seat(self.mount.root(), PLAYER, node)
        );
    }

    fn send(&mut self, event: InputEvent) -> InputResponse {
        self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        )
    }

    fn pointer(
        &mut self,
        device: InputDeviceId,
        sequence: Option<u64>,
        down: bool,
        key: &str,
    ) -> InputResponse {
        let point = self.point(key);
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let press = sequence.map(|sequence| PointerSequenceKey {
            device,
            pointer: id,
            button,
            sequence: PhysicalSequenceId(sequence),
        });
        let event = if down {
            InputEvent::PointerDown { id, button, point }
        } else {
            InputEvent::PointerUp { id, button, point }
        };
        self.base.dispatch_for_pointer(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
            (Some(device), press),
        )
    }

    fn send_staged(
        &mut self,
        event: InputEvent,
        pointer: (Option<InputDeviceId>, Option<PointerSequenceKey>),
    ) -> InputResponse {
        let root = self.mount.root();
        let before =
            self.base
                .capture_input_with_sequence(&self.tree, &event, InputOrigin::Real, pointer);
        if let Some(response) = self.base.pre_dispatch(
            &mut self.tree,
            &mut self.store,
            root,
            &event,
            Default::default(),
            before,
        ) {
            return response;
        }
        let mut response = self.base.dispatch_core_input_for_pointer(
            &mut self.tree,
            &self.store,
            root,
            event.clone().into(),
            Default::default(),
            pointer,
        );
        self.base.route_host_input(
            &mut self.tree,
            &mut self.store,
            root,
            &event,
            before,
            &mut response,
        );
        response
    }

    fn actions(&mut self) -> Vec<UiAction> {
        self.store
            .publish_frame(&mut self.tree, [&mut self.mount])
            .unwrap()
            .into_actions()
            .collect()
    }

    fn assert_trigger(&mut self, name: &str, source: ChangeSource) {
        let actions = self.actions();
        assert!(
            matches!(
                actions.as_slice(),
                [UiAction::Trigger { action, seat: PLAYER, source_kind, .. }]
                    if self.store.action_interner().resolve(*action) == Some(name)
                        && *source_kind == source
            ),
            "{actions:?}"
        );
    }

    fn assert_binding(&mut self, binding: &str, source: ChangeSource) {
        let actions = self.actions();
        assert_eq!(
            actions
                .iter()
                .filter(|action| matches!(
                    action,
                    UiAction::SetPath {
                        phase: EditPhase::Commit, seat: PLAYER, source_kind,
                        mode: EditMode::Absolute(UiValue::Str(value)), ..
                    } if value.as_ref() == binding && *source_kind == source
                ))
                .count(),
            1,
            "{actions:?}"
        );
    }

    fn set_game_only(&mut self, enabled: bool) {
        let root = self.mount.root();
        assert!(
            self.tree
                .set_active_stack_scope(root, Some(InputRoutePolicy::UiThenEngine))
                .is_some()
        );
        assert!(self.tree.set_active_stack_policy_for_seat(
            root,
            PLAYER,
            enabled.then_some(InputRoutePolicy::EngineOnly),
        ));
    }
}

fn confirm() -> InputEvent {
    InputEvent::Confirm {
        device: ActiveInputDevice::Gamepad,
        seat: PLAYER,
    }
}

fn gamepad_button(button: KeyCode, pressed: bool, repeat: bool) -> InputEvent {
    InputEvent::GamepadButton {
        button,
        pressed,
        repeat,
        seat: PLAYER,
    }
}

fn trigger(value: f32) -> InputEvent {
    InputEvent::GamepadAxis {
        axis: GamepadAxis::R2,
        value,
        seat: PLAYER,
    }
}

fn aim_east() -> InputEvent {
    InputEvent::GamepadAxis {
        axis: GamepadAxis::RightStickX,
        value: 0.9,
        seat: PLAYER,
    }
}

#[test]
fn raw_south_picks_and_drops_for_the_routed_seat() {
    let mut scene = Scene::new(INVENTORY);
    let control = scene.control("inventory");
    scene.focus("source");
    assert!(
        scene
            .send(gamepad_button(KeyCode::GamepadSouth, true, false))
            .consumed
    );
    assert_eq!(scene.base.slot_transfer_picked_key(control), Some("sword"));
    scene.assert_trigger("picked", ChangeSource::Gamepad);

    scene.focus("destination");
    scene.send(gamepad_button(KeyCode::GamepadSouth, true, true));
    scene.send(gamepad_button(KeyCode::GamepadSouth, false, false));
    assert!(scene.actions().is_empty());
    assert_eq!(scene.base.slot_transfer_picked_key(control), Some("sword"));
    assert!(
        scene
            .send(gamepad_button(KeyCode::GamepadSouth, true, false))
            .consumed
    );
    assert_eq!(scene.base.slot_transfer_picked_key(control), None);
    scene.assert_trigger("moved", ChangeSource::Gamepad);
}

#[test]
fn raw_south_arms_capture_and_its_release_preserves_the_session() {
    let mut scene = Scene::new(BINDING);
    let control = scene.control("capture");
    scene.focus("trigger");
    assert!(
        scene
            .send(gamepad_button(KeyCode::GamepadSouth, true, false))
            .consumed
    );
    assert!(scene.base.input_capture_is_armed(control));
    assert!(
        scene
            .send(gamepad_button(KeyCode::GamepadSouth, false, false))
            .consumed
    );
    assert!(scene.base.input_capture_is_armed(control));
    assert!(scene.actions().is_empty());
    assert!(
        scene
            .send(gamepad_button(KeyCode::GamepadNorth, true, false))
            .consumed
    );
    assert!(!scene.base.input_capture_is_armed(control));
    scene.assert_binding("Gamepad(North)", ChangeSource::Gamepad);
    assert_release_routes(
        &mut scene,
        gamepad_button(KeyCode::GamepadWest, false, false),
        gamepad_button(KeyCode::GamepadNorth, false, false),
    );
}

#[derive(Default)]
struct CoreDispatches(AtomicUsize);

impl UiObserver for CoreDispatches {
    fn on_frame(&self, stats: CoreFrameStats) {
        self.0.store(stats.input_events, Ordering::Relaxed);
    }
}

fn assert_release_routes(scene: &mut Scene, unrelated: InputEvent, captured: InputEvent) {
    let dispatches = Arc::new(CoreDispatches::default());
    scene.tree.set_observer(Some(dispatches.clone()));
    let draw = fret_render::DrawList::new();
    for (event, swallow) in [
        (unrelated, false),
        (captured.clone(), true),
        (captured, false),
    ] {
        let response = scene.send(event);
        scene.tree.observe_frame(&draw);
        assert_eq!(dispatches.0.load(Ordering::Relaxed), usize::from(!swallow));
        if swallow {
            assert_swallowed(response);
        }
    }
}

fn assert_swallowed(response: InputResponse) {
    assert!(response.consumed);
    assert_eq!(response.verdict, InputRoutingVerdict::ControlDefault);
    assert_eq!(response.target, None);
}

#[test]
fn captured_pointer_release_matches_the_device_and_physical_sequence() {
    let mut scene = Scene::new(BINDING);
    scene.focus("trigger");
    assert!(scene.send(confirm()).consumed);
    assert!(scene.pointer(FIRST_MOUSE, Some(10), true, "other").consumed);
    scene.assert_binding("Mouse(Primary)", ChangeSource::Mouse);
    for (device, sequence) in [(SECOND_MOUSE, 10), (FIRST_MOUSE, 9)] {
        let response = scene.pointer(device, Some(sequence), false, "other");
        assert_ne!(response.verdict, InputRoutingVerdict::ControlDefault);
    }
    assert_swallowed(scene.pointer(FIRST_MOUSE, Some(10), false, "other"));
    assert_ne!(
        scene.pointer(FIRST_MOUSE, Some(10), false, "other").verdict,
        InputRoutingVerdict::ControlDefault
    );
}

#[test]
fn staged_capture_swallows_only_the_matching_pointer_release_once() {
    let mut scene = Scene::new(BINDING);
    scene.focus("trigger");
    assert!(scene.send(confirm()).consumed);
    let point = scene.point("other");
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let pointer = |sequence| {
        (
            Some(InputDeviceId::DEFAULT),
            Some(PointerSequenceKey {
                device: FIRST_MOUSE,
                pointer: id,
                button,
                sequence: PhysicalSequenceId(sequence),
            }),
        )
    };
    assert!(
        scene
            .send_staged(InputEvent::PointerDown { id, button, point }, pointer(10))
            .consumed
    );
    scene.assert_binding("Mouse(Primary)", ChangeSource::Mouse);

    for (sequence, swallow) in [(9, false), (10, true), (10, false)] {
        let response = scene.send_staged(
            InputEvent::PointerUp { id, button, point },
            pointer(sequence),
        );
        assert_eq!(response.seat, PLAYER);
        if swallow {
            assert_swallowed(response);
        } else {
            assert!(
                response.suppressed,
                "Core must reject stale sequence {sequence}"
            );
            assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
            assert_eq!(response.pointer_device, FIRST_MOUSE);
        }
    }
}

#[test]
fn gamepad_cancel_keeps_a_captured_keyboard_release() {
    let mut scene = Scene::new(BINDING);
    let control = scene.control("capture");
    scene.focus("trigger");
    assert!(scene.send(confirm()).consumed);
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    let keyboard = (Some(KEYBOARD), None);
    assert!(
        scene
            .send_staged(
                InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false
                },
                keyboard
            )
            .consumed
    );
    scene.assert_binding("Space", ChangeSource::Keyboard);

    assert!(scene.send(confirm()).consumed);
    assert!(scene.base.input_capture_is_armed(control));
    assert!(
        scene
            .send(InputEvent::Cancel {
                seat: PLAYER,
                device: ActiveInputDevice::Gamepad
            })
            .consumed
    );
    scene.assert_trigger("cancelled", ChangeSource::Gamepad);
    assert!(!scene.base.input_capture_is_armed(control));

    scene.focus("other");
    let dispatches = Arc::new(CoreDispatches::default());
    scene.tree.set_observer(Some(dispatches.clone()));
    let draw = fret_render::DrawList::new();
    assert_swallowed(scene.send_staged(
        InputEvent::KeyUp {
            stroke: stroke.clone(),
        },
        keyboard,
    ));
    scene.tree.observe_frame(&draw);
    assert_eq!(dispatches.0.load(Ordering::Relaxed), 0);
    scene.send_staged(InputEvent::KeyUp { stroke }, keyboard);
    scene.tree.observe_frame(&draw);
    assert_eq!(dispatches.0.load(Ordering::Relaxed), 1);
    assert!(scene.actions().is_empty());
}

#[test]
fn armed_capture_yields_to_ime_in_its_inner_editor() {
    let mut scene = Scene::new(BINDING);
    let control = scene.control("capture");
    let keyboard = (Some(KEYBOARD), None);
    let space = KeyStroke::logical(KeyCode::Space, Default::default());
    scene.focus("trigger");
    assert!(scene.send(confirm()).consumed);
    assert!(
        scene
            .send_staged(
                InputEvent::KeyDown {
                    stroke: space.clone(),
                    repeat: false
                },
                keyboard
            )
            .consumed
    );
    scene.assert_binding("Space", ChangeSource::Keyboard);

    assert!(scene.send(confirm()).consumed);
    scene.focus("editor");
    let editor = scene.node("editor");
    let response = scene.send_staged(
        InputEvent::ImePreedit {
            text: "ni".into(),
            selection_utf16: None,
        },
        keyboard,
    );
    assert!(response.consumed);
    assert!(scene.base.input_capture_is_armed(control));
    assert!(scene.tree.marked_range_utf16(editor).is_some());

    assert_swallowed(scene.send_staged(InputEvent::KeyUp { stroke: space }, keyboard));
    let enter = KeyStroke::logical(KeyCode::Enter, Default::default());
    let response = scene.send_staged(
        InputEvent::KeyDown {
            stroke: enter.clone(),
            repeat: false,
        },
        keyboard,
    );
    assert!(response.ime_owned);
    assert_eq!(response.target, Some(editor));
    assert!(!scene.base.input_capture_is_armed(control));
    assert!(
        scene
            .send_staged(InputEvent::TextCommit("你".into()), keyboard)
            .consumed
    );
    assert!(
        scene
            .send_staged(InputEvent::KeyUp { stroke: enter }, keyboard)
            .ime_owned
    );
    assert_eq!(scene.tree.text_edit(editor).unwrap().draft(), "你");
    scene.assert_trigger("cancelled", ChangeSource::Programmatic);
}

#[test]
fn captured_key_release_survives_a_focus_change_and_matches_once() {
    let mut scene = Scene::new(BINDING);
    let trigger = scene.node("trigger");
    assert!(scene.tree.set_focus_in(scene.mount.root(), trigger));
    let stroke = |code| KeyStroke::logical(code, Default::default());
    let enter = stroke(KeyCode::Enter);
    assert!(
        scene
            .send(InputEvent::KeyDown {
                stroke: enter.clone(),
                repeat: false
            })
            .consumed
    );
    scene.send(InputEvent::KeyUp { stroke: enter });
    assert_eq!(scene.tree.state_attr(trigger, "data-active"), Some("true"));
    let binding = stroke(KeyCode::Space);
    assert!(
        scene
            .send(InputEvent::KeyDown {
                stroke: binding.clone(),
                repeat: false
            })
            .consumed
    );
    assert_eq!(scene.tree.state_attr(trigger, "data-active"), None);
    let other = scene.node("other");
    assert!(scene.tree.set_focus_in(scene.mount.root(), other));
    assert_release_routes(
        &mut scene,
        InputEvent::KeyUp {
            stroke: stroke(KeyCode::Backspace),
        },
        InputEvent::KeyUp { stroke: binding },
    );
}

#[test]
fn a_live_slot_drag_rejects_a_second_mouse_and_same_seat_confirm() {
    let mut scene = Scene::new(INVENTORY);
    let control = scene.control("inventory");
    assert!(scene.pointer(FIRST_MOUSE, Some(1), true, "source").consumed);
    assert!(scene.actions().is_empty());
    let [x, y] = scene.point("source");
    assert!(
        scene
            .send_staged(
                InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: [x + 14., y],
                    delta: [14., 0.]
                },
                (Some(FIRST_MOUSE), None)
            )
            .consumed
    );
    scene.assert_trigger("picked", ChangeSource::Mouse);

    scene.pointer(SECOND_MOUSE, Some(2), true, "destination");
    scene.pointer(SECOND_MOUSE, Some(2), false, "destination");
    scene.focus("destination");
    scene.send(confirm());
    scene.send(gamepad_button(KeyCode::GamepadSouth, true, false));
    scene.pointer(FIRST_MOUSE, Some(3), false, "destination");
    assert_eq!(scene.base.slot_transfer_picked_key(control), Some("sword"));
    assert!(scene.actions().is_empty());

    assert!(
        scene
            .pointer(FIRST_MOUSE, Some(1), false, "destination")
            .consumed
    );
    assert_eq!(scene.base.slot_transfer_picked_key(control), None);
    scene.assert_trigger("moved", ChangeSource::Mouse);
}

#[test]
fn disabling_the_keyboard_pick_source_cancels_at_confirmation_or_advance() {
    for advance in [false, true] {
        let mut scene = Scene::new(INVENTORY);
        let id = scene.control("inventory");
        let source = scene.node("source");
        let confirm = || InputEvent::Confirm {
            seat: PLAYER,
            device: ActiveInputDevice::Keyboard,
        };
        scene.focus("source");
        assert!(scene.send(confirm()).consumed);
        scene.assert_trigger("picked", ChangeSource::Keyboard);
        assert_eq!(scene.base.slot_transfer_picked_key(id), Some("sword"));

        assert!(
            scene
                .tree
                .node_mut(source)
                .unwrap()
                .apply_property("disabled", &true.into())
        );
        scene.focus("destination");
        let source_kind = if advance {
            scene
                .base
                .advance(&mut scene.tree, &mut scene.store, 1, Default::default());
            ChangeSource::Programmatic
        } else {
            assert!(scene.send(confirm()).consumed);
            ChangeSource::Keyboard
        };
        assert_eq!(scene.base.slot_transfer_picked_key(id), None);
        assert!(
            !scene
                .tree
                .pseudo_state(source)
                .contains(PseudoState::DRAGGING)
        );
        scene.assert_trigger("cancelled", source_kind);
    }
}

#[test]
fn radial_trigger_keeps_subthreshold_drift_but_rejects_handoff_and_press() {
    for (delta, press, commits) in [(1.0, false, true), (24.0, false, false), (0.0, true, false)] {
        let mut scene = Scene::new(WHEEL);
        scene.focus("wheel");
        scene.send(confirm());
        scene.send(aim_east());
        scene.send(trigger(0.9));
        assert!(
            scene
                .tree
                .pseudo_state(scene.node("east"))
                .contains(PseudoState::SELECTED)
        );

        if press {
            scene.pointer(FIRST_MOUSE, None, true, "west");
        } else {
            let point = scene.point("wheel");
            scene.base.dispatch_for_pointer(
                &mut scene.tree,
                &mut scene.store,
                scene.mount.root(),
                InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point,
                    delta: [delta, 0.0],
                },
                Default::default(),
                (Some(FIRST_MOUSE), None),
            );
        }
        assert_eq!(
            scene.tree.active_input_device_for_seat(PLAYER) == ActiveInputDevice::Gamepad,
            commits
        );
        scene.send(trigger(0.0));
        if commits {
            scene.assert_trigger("chose", ChangeSource::Gamepad);
        } else {
            assert!(scene.actions().is_empty());
        }
    }
}

#[test]
fn engine_only_routing_revokes_radial_aim_and_held_trigger() {
    let mut scene = Scene::new(WHEEL);
    scene.focus("wheel");
    scene.send(aim_east());
    scene.send(trigger(0.9));
    let east = scene.node("east");
    assert!(
        scene
            .tree
            .pseudo_state(east)
            .contains(PseudoState::SELECTED)
    );
    scene.set_game_only(true);
    assert!(!scene.send(trigger(0.0)).consumed);
    assert!(
        !scene
            .tree
            .pseudo_state(east)
            .contains(PseudoState::SELECTED)
    );
    assert!(scene.actions().is_empty());

    scene.set_game_only(false);
    scene.send(aim_east());
    scene.send(trigger(0.9));
    scene.send(trigger(0.0));
    scene.assert_trigger("chose", ChangeSource::Gamepad);
}

#[test]
fn keybind_capture_requires_a_core_verified_pointer_activation() {
    let mut scene = Scene::new(BINDING);
    let control = scene.control("capture");
    scene.pointer(FIRST_MOUSE, None, false, "trigger");
    assert!(!scene.base.input_capture_is_armed(control));
    scene.pointer(FIRST_MOUSE, None, true, "other");
    scene.pointer(FIRST_MOUSE, None, false, "trigger");
    assert!(!scene.base.input_capture_is_armed(control));
    scene.pointer(FIRST_MOUSE, None, true, "trigger");
    assert!(scene.pointer(FIRST_MOUSE, None, false, "trigger").consumed);
    assert!(scene.base.input_capture_is_armed(control));
}

#[test]
fn side_button_bindings_round_trip_and_swallow_only_their_own_release() {
    let mut saved = String::from("Unset");
    let mut bindings = std::collections::HashSet::new();
    for (code, fresh) in [(4, true), (5, true), (4, false)] {
        let mut scene = Scene::with_binding(BINDING, &saved);
        let control = scene.control("capture");
        assert_eq!(
            scene.base.state(control).unwrap().accepted_value().as_str(),
            Some(saved.as_str())
        );
        scene.focus("trigger");
        assert!(scene.send(confirm()).consumed);
        let point = scene.point("other");
        let id = PointerId::Mouse;
        let button = PointerButton::Other(code);
        scene
            .tree
            .set_pointer_device_seat(InputDeviceId::DEFAULT, PLAYER);
        assert!(
            scene
                .send(InputEvent::PointerDown { id, button, point })
                .consumed
        );
        assert_release_routes(
            &mut scene,
            InputEvent::PointerUp {
                id,
                button: PointerButton::Other(9 - code),
                point,
            },
            InputEvent::PointerUp { id, button, point },
        );
        let actions = scene.actions();
        let [
            UiAction::SetPath {
                phase: EditPhase::Begin,
                ..
            },
            UiAction::SetPath {
                phase: EditPhase::Commit,
                seat: PLAYER,
                mode: EditMode::Absolute(UiValue::Str(value)),
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("{actions:?}")
        };
        assert_eq!(value.as_ref(), format!("Mouse(Other({code}))"));
        saved = value.to_string();
        assert_eq!(bindings.insert(saved.clone()), fresh);
    }
    assert_eq!(bindings.len(), 2);
}

#[test]
fn keybind_capture_consumes_only_the_captured_mouse_release() {
    for sequence in [None, Some(1)] {
        let mut scene = Scene::new(BINDING);
        let control = scene.control("capture");
        scene.focus("trigger");
        scene.send(confirm());
        assert!(
            scene
                .pointer(FIRST_MOUSE, sequence, true, "trigger")
                .consumed
        );
        assert!(!scene.base.input_capture_is_armed(control));
        if sequence.is_some() {
            scene.pointer(FIRST_MOUSE, Some(2), false, "trigger");
        }
        scene.pointer(SECOND_MOUSE, sequence, false, "trigger");
        assert!(
            scene
                .pointer(FIRST_MOUSE, sequence, false, "trigger")
                .consumed
        );
        assert!(!scene.base.input_capture_is_armed(control));
        scene.assert_binding("Mouse(Primary)", ChangeSource::Mouse);
    }
}

#[test]
fn engine_only_routing_revokes_capture_and_passes_the_binding_input() {
    let mut scene = Scene::new(BINDING);
    let control = scene.control("capture");
    scene.focus("trigger");
    scene.send(confirm());
    assert!(scene.base.input_capture_is_armed(control));
    scene.set_game_only(true);
    assert!(
        !scene
            .send(gamepad_button(KeyCode::GamepadNorth, true, false))
            .consumed
    );
    assert!(!scene.base.input_capture_is_armed(control));
    scene.assert_trigger("cancelled", ChangeSource::Programmatic);
}
