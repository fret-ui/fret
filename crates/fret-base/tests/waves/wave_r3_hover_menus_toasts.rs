use std::time::Duration;

use fret_base::{BaseRuntime, EditKey, FrameClockSample, Toast, ToastId, ToastTimer, WriteOutcome};
use fret_core::input::CaptureRequest;
use fret_core::{
    InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId,
    PseudoState, SeatId, UiAction, UiTree, WakeDemand,
    behaviors::{FocusScope, Interaction, PlacementSide, PlacementTarget},
    input::{InputDeviceId, NavDirection, PointerCapture, PointerLockCursor, SafeCorridor},
    layout::{Display, LayoutDirection, LayoutPass, ViewportMetrics},
    semantics::SemanticsFlags,
};
use fret_data::{DataStore, UiValue, patch::MountedBlueprint};
use fret_render::Rect;

const MOUSE_A: InputDeviceId = InputDeviceId(41);
const MOUSE_B: InputDeviceId = InputDeviceId(42);
const SECONDARY: SeatId = SeatId(2);

struct Scene {
    base: BaseRuntime,
    tree: UiTree,
    store: DataStore,
    mount: MountedBlueprint,
}

impl Scene {
    fn new(source: &str, values: &[(&str, UiValue)]) -> Self {
        let mut store = DataStore::new();
        for (name, value) in values {
            let path = store.path(name);
            assert!(store.set(path, value.clone()));
        }
        let (base, tree, store, mount) = crate::common::mount(source, "Main", store);
        let mut scene = Self {
            base,
            tree,
            store,
            mount,
        };
        scene.layout();
        scene
    }

    fn root(&self) -> NodeId {
        self.mount.root()
    }

    fn node(&self, key: &str) -> NodeId {
        self.tree
            .find_by_key(self.root(), key)
            .unwrap_or_else(|| panic!("missing node {key}"))
    }

    fn bounds(&self, key: &str) -> Rect {
        self.tree.visual_bounds(self.node(key)).unwrap()
    }

    fn point(&self, key: &str) -> [f32; 2] {
        let bounds = self.bounds(key);
        [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ]
    }

    fn layout(&mut self) {
        let pass = || LayoutPass::new(ViewportMetrics::new([640.0, 400.0]));
        self.tree.layout(pass());
        self.base.sync_layout(&mut self.tree);
        self.tree.layout(pass());
    }

    fn set(&mut self, name: &str, value: impl Into<UiValue>) {
        let path = self.store.path(name);
        assert!(self.store.set(path, value.into()));
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.layout();
    }

    fn send(&mut self, device: InputDeviceId, event: InputEvent) -> InputResponse {
        let root = self.root();
        self.base.dispatch_for_pointer(
            &mut self.tree,
            &mut self.store,
            root,
            event,
            Default::default(),
            (Some(device), None),
        )
    }

    fn motion(&mut self, device: InputDeviceId, id: PointerId, point: [f32; 2]) -> InputResponse {
        self.send(
            device,
            InputEvent::PointerMove {
                id,
                point,
                delta: [0.0; 2],
            },
        )
    }

    fn click(&mut self, device: InputDeviceId, button: PointerButton, point: [f32; 2]) {
        self.send(
            device,
            InputEvent::PointerDown {
                id: PointerId::Mouse,
                point,
                button,
            },
        );
        self.send(
            device,
            InputEvent::PointerUp {
                id: PointerId::Mouse,
                point,
                button,
            },
        );
        self.layout();
    }

    fn key(&mut self, key: KeyCode, shift: bool) {
        let stroke = KeyStroke::logical(
            key,
            Modifiers {
                shift,
                ..Default::default()
            },
        );
        let root = self.root();
        for event in [
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
            InputEvent::KeyUp { stroke },
        ] {
            self.base.dispatch(
                &mut self.tree,
                &mut self.store,
                root,
                event,
                Default::default(),
            );
        }
    }

    fn advance(&mut self, millis: u64) {
        let elapsed = Duration::from_millis(millis);
        let _ = self.tree.tick_animations(elapsed.as_secs_f32());
        let frame = self.base.frame_counter() + 1;
        self.base
            .advance(&mut self.tree, &mut self.store, frame, elapsed);
        self.layout();
    }

    fn sample(&mut self, millis: u64) {
        self.base.sample_timer_time(&self.tree, millis * 1_000_000);
    }

    fn clock(&mut self, millis: u64) {
        let clock = FrameClockSample {
            monotonic_ns: millis * 1_000_000,
            frame_epoch: self.base.frame_counter() + 1,
            dt_seconds: 0.0,
        };
        self.base
            .advance_with_timer_clock(&mut self.tree, &mut self.store, clock);
        self.layout();
    }

    fn opening(&self, key: &str) -> Option<u64> {
        self.tree.layer_open_generation(self.node(key))
    }

    #[track_caller]
    fn request(&mut self, key: &str, value: bool) -> EditKey {
        let node = self.node(key);
        let actions: Vec<_> = self
            .store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .collect();
        let matching: Vec<_> = actions
            .iter()
            .filter_map(|action| match action {
                UiAction::Trigger {
                    source,
                    payload: Some(UiValue::Bool(value)),
                    ..
                } if *source == node => {
                    Some((*value, self.base.edit_key_for_action(action).unwrap()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "request for {key} = {value}: {actions:?}"
        );
        assert_eq!(matching[0].0, value);
        matching[0].1
    }

    fn accept(&mut self, key: EditKey, value: bool, revision: u64) {
        assert!(self.base.acknowledge_write(
            &mut self.tree,
            &mut self.store,
            key,
            WriteOutcome::Accepted {
                canonical: value.into(),
                revision,
            }
        ));
        self.layout();
    }

    fn push(&mut self, message: &str, millis: Option<u64>) -> ToastId {
        let deck = self.base.control(self.node("deck")).unwrap();
        self.base
            .push_toast(
                &mut self.tree,
                deck,
                Toast::new(message, millis.map(Duration::from_millis)),
            )
            .unwrap()
    }

    fn toasts(&self) -> impl Iterator<Item = fret_base::ToastPresentation<'_>> + '_ {
        self.base
            .toast_presentations(self.base.control(self.node("deck")).unwrap())
    }

    fn dismiss(&mut self, toast: ToastId) -> bool {
        let deck = self.base.control(self.node("deck")).unwrap();
        self.base.dismiss_toast(&mut self.tree, deck, toast)
    }
}

const MENUS: &str = r#"@fret(1)
export component Main() {
    col(w: 640px, h: 400px, pad_start: 180px) {
        menu {
            row(key: "opener", w: 120px, h: 30px) @wire(headless::Menu::Trigger) as export part trigger
            col(key: "main-panel", w: 120px, h: 110px) @wire(headless::Menu::Content) as export part content {
                menu @wire(headless::Menu::Entry) as export part entry {
                    row(key: "invoker", w: 120px, h: 60px) @wire(headless::Menu::Trigger) as export part trigger
                    row(key: "submenu", w: 100px, h: 45px) @wire(headless::Menu::Content) as export part content {
                        row(key: "leaf", w: 100px, h: 45px) @wire(headless::Menu::Item) as export part item
                    }
                }
                row(key: "sibling", w: 120px, h: 32px) @wire(headless::Menu::Item) as export part item
            }
        }
    }
}
"#;

fn open_submenu(scene: &mut Scene, from_hover: bool) {
    scene.click(MOUSE_A, PointerButton::Primary, scene.point("opener"));
    assert!(scene.opening("main-panel").is_some());
    if from_hover {
        let hit = scene.motion(MOUSE_A, PointerId::Mouse, scene.point("invoker"));
        assert_eq!(hit.target, Some(scene.node("invoker")));
        scene.advance(160);
    } else {
        scene.key(KeyCode::Arrow(NavDirection::Right), false);
        scene.layout();
    }
    assert!(scene.opening("submenu").is_some());
}

#[test]
fn a_second_mouse_cannot_close_the_hovered_submenu() {
    let mut scene = Scene::new(MENUS, &[]);
    open_submenu(&mut scene, true);
    scene.motion(MOUSE_A, PointerId::Mouse, scene.point("leaf"));
    let opening = scene.opening("submenu");
    for point in [[550.0, 320.0], scene.point("sibling")] {
        scene.motion(MOUSE_B, PointerId::Mouse, point);
        scene.advance(160);
        assert_eq!(scene.opening("submenu"), opening);
        assert!(scene.tree.pointer_hovers_for_device(
            MOUSE_A,
            PointerId::Mouse,
            scene.node("leaf")
        ));
    }
    scene.motion(MOUSE_A, PointerId::Mouse, [550.0, 320.0]);
    scene.advance(160);
    assert!(scene.opening("submenu").is_none());
    assert!(scene.opening("main-panel").is_some());
}

#[test]
fn pointer_cancel_closes_only_a_hover_opened_submenu() {
    for from_hover in [true, false] {
        let mut scene = Scene::new(MENUS, &[]);
        open_submenu(&mut scene, from_hover);
        scene.motion(MOUSE_A, PointerId::Mouse, scene.point("leaf"));
        scene.send(
            MOUSE_A,
            InputEvent::PointerCancel {
                id: PointerId::Mouse,
            },
        );
        scene.advance(159);
        assert!(scene.opening("submenu").is_some());
        scene.advance(1);
        assert_eq!(scene.opening("submenu").is_some(), !from_hover);
        assert!(scene.opening("main-panel").is_some());
    }
}

fn set_submenu_gap(scene: &mut Scene) {
    let surface = scene.root();
    let submenu = scene.node("submenu");
    let mut layer = scene
        .tree
        .surface_layers(surface)
        .find(|layer| layer.root == submenu)
        .unwrap();
    layer.placement.as_mut().unwrap().gap = 72.0;
    layer.dismiss_on_wheel = true;
    assert!(scene.tree.update_open_layer(surface, layer).unwrap());
    scene.layout();
}

fn aim_through_trapezoid(scene: &mut Scene, side: PlacementSide) -> [f32; 2] {
    let trigger = scene.bounds("invoker");
    let popup = scene.bounds("submenu");
    let (edge, near_popup, step) = if side == PlacementSide::Left {
        (trigger.x, popup.x + popup.width, 1.0)
    } else {
        (trigger.x + trigger.width, popup.x, -1.0)
    };
    let apex = [edge + step, trigger.y + trigger.height - 4.0];
    let gap = [edge + (near_popup - edge) * 0.25, trigger.y + 5.0];
    assert!(SafeCorridor::rect_poly_contains(trigger, popup, side, gap));
    assert!(!SafeCorridor::new(apex).advance(popup, Some(side), apex, gap));
    assert!(scene.tree.hit_test(scene.root(), gap).is_none());
    scene.motion(MOUSE_A, PointerId::Mouse, apex);
    let response = scene.send(
        MOUSE_A,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: gap,
            delta: [gap[0] - apex[0], gap[1] - apex[1]],
        },
    );
    assert_eq!(response.target, Some(scene.node("invoker")));
    assert!(
        scene
            .tree
            .pointer_hover_eligible_for_device(MOUSE_A, PointerId::Mouse)
    );
    gap
}

#[test]
fn wheel_preserves_the_anchor_trapezoid_outside_the_aim_triangle() {
    let mut scene = Scene::new(MENUS, &[]);
    open_submenu(&mut scene, false);
    set_submenu_gap(&mut scene);
    let gap = aim_through_trapezoid(&mut scene, PlacementSide::Right);
    let opening = scene.opening("submenu");
    scene.tree.enable_routing_trace(true);
    let wheel = scene.send(
        MOUSE_A,
        InputEvent::Wheel {
            id: PointerId::Mouse,
            point: gap,
            delta: [0.0, 26.0],
            modifiers: Modifiers::default(),
        },
    );
    assert!(wheel.consumed);
    assert_eq!(wheel.target, None);
    assert_eq!(
        scene.opening("submenu"),
        opening,
        "{:?}",
        scene.tree.routing_trace()
    );
    assert!(
        scene
            .tree
            .pointer_hovers_for_device(MOUSE_A, PointerId::Mouse, scene.node("invoker"))
    );
}

#[test]
fn live_invoker_direction_flips_the_same_submenu_and_corridor() {
    let mut scene = Scene::new(MENUS, &[]);
    open_submenu(&mut scene, false);
    set_submenu_gap(&mut scene);
    let submenu = scene.node("submenu");
    let invoker = scene.node("invoker");
    let opening = scene.opening("submenu");
    let mut old_gap = aim_through_trapezoid(&mut scene, PlacementSide::Right);
    for (direction, side) in [
        (LayoutDirection::Rtl, PlacementSide::Left),
        (LayoutDirection::Ltr, PlacementSide::Right),
    ] {
        scene
            .tree
            .node_mut(invoker)
            .unwrap()
            .edit_style(|style| style.direction = direction)
            .unwrap();
        scene.layout();
        assert_eq!(scene.opening("submenu"), opening);
        assert_eq!(scene.tree.layer_placement(submenu).unwrap().side, side);
        assert_eq!(scene.tree.style(submenu).unwrap().direction, direction);
        assert_ne!(
            scene.motion(MOUSE_A, PointerId::Mouse, old_gap).target,
            Some(invoker)
        );
        old_gap = aim_through_trapezoid(&mut scene, side);
    }
}

const CONTEXTS: &str = r#"@fret(1)
extern a_open: Bool
action request_a(Bool)
export component Main() {
    col(w: 640px, h: 400px, gap: 60px) {
        context_menu(key: "a", open: a_open) {
            on open_change(open) => emit request_a(open)
            row(key: "zone-a", w: 260px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger
            col(key: "panel-a", w: 90px, h: 40px) @wire(headless::ContextMenu::Content) as export part content {
                row(w: 90px, h: 40px) @wire(headless::ContextMenu::Item) as export part item
            }
        }
        context_menu {
            row(key: "zone-b", w: 240px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger
            col(key: "panel-b", w: 90px, h: 40px) @wire(headless::ContextMenu::Content) as export part content {
                row(w: 90px, h: 40px) @wire(headless::ContextMenu::Item) as export part item
            }
        }
    }
}
"#;

#[test]
fn context_close_receipt_replays_the_latest_invocation_of_the_same_menu() {
    let mut scene = Scene::new(CONTEXTS, &[("a_open", false.into())]);
    // Two devices can update the same seat's outstanding invocation.
    scene.tree.set_pointer_device_seat(MOUSE_A, SECONDARY);
    let [x, y] = scene.point("zone-a");
    scene.click(MOUSE_A, PointerButton::Secondary, [x, y]);
    let open = scene.request("a", true);
    scene.accept(open, true, 1);
    assert!(scene.opening("panel-a").is_some());
    scene.click(MOUSE_A, PointerButton::Secondary, scene.point("zone-b"));
    let close = scene.request("a", false);
    assert_eq!(close.seat, SECONDARY);
    assert!(scene.opening("panel-a").is_some());
    let latest = [x - 80.0, y];
    scene.tree.set_pointer_device_seat(MOUSE_B, SECONDARY);
    scene.click(MOUSE_B, PointerButton::Secondary, latest);
    scene.accept(close, false, 2);
    let reopen = scene.request("a", true);
    assert_eq!(reopen.seat, SECONDARY);
    scene.accept(reopen, true, 3);
    assert!(scene.opening("panel-b").is_none());
    let panel = scene.node("panel-a");
    let layer = scene
        .tree
        .surface_layers(scene.root())
        .find(|layer| layer.root == panel)
        .unwrap();
    assert_eq!(layer.placement_target, Some(PlacementTarget::Point(latest)));
}

#[test]
fn another_seat_cannot_retarget_or_clear_a_pending_context_switch() {
    for point in [[50.0, 20.0], [600.0, 350.0]] {
        let mut scene = Scene::new(CONTEXTS, &[("a_open", false.into())]);
        scene.tree.set_pointer_device_seat(MOUSE_B, SECONDARY);
        scene.click(MOUSE_A, PointerButton::Secondary, scene.point("zone-a"));
        let open = scene.request("a", true);
        scene.accept(open, true, 1);
        let target = scene.point("zone-b");
        scene.click(MOUSE_A, PointerButton::Secondary, target);
        let close = scene.request("a", false);
        assert_eq!(close.seat, SeatId::PRIMARY);
        scene.click(MOUSE_B, PointerButton::Secondary, point);
        scene.accept(close, false, 2);
        assert!(scene.opening("panel-a").is_none());
        assert!(scene.opening("panel-b").is_some());
        assert!(scene.tree.pending_actions().is_empty());
        let layer = scene
            .tree
            .surface_layers(scene.root())
            .find(|layer| layer.root == scene.node("panel-b"))
            .unwrap();
        assert_eq!(layer.placement_target, Some(PlacementTarget::Point(target)));
    }
}

const SEATS: &str = r#"@fret(1)
export component Main() {
    col(w: 640px, h: 400px, gap: 12px) {
        col(key: "focus-trap") {
            button(key: "primary-focus", w: 100px, h: 30px)
        }
        menu_bar {
            menu @wire(headless::MenuBar::Entry) as export part entry {
                row(key: "bar-trigger", w: 100px, h: 30px) @wire(headless::Menu::Trigger) as export part trigger
                row(key: "bar-panel", w: 100px, h: 30px) @wire(headless::Menu::Content) as export part content {
                    row(key: "bar-item", w: 100px, h: 30px) @wire(headless::Menu::Item) as export part item
                }
            }
        }
        row(h: 60px)
        context_menu {
            row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger
            row(key: "context-panel", w: 100px, h: 30px) @wire(headless::ContextMenu::Content) as export part content {
                row(key: "context-item", w: 100px, h: 30px) @wire(headless::ContextMenu::Item) as export part item
            }
        }
    }
}
"#;

#[test]
fn a_primary_only_focus_trap_allows_secondary_seat_menu_input() {
    for (trigger, panel, item, button) in [
        (
            "bar-trigger",
            "bar-panel",
            "bar-item",
            PointerButton::Primary,
        ),
        (
            "zone",
            "context-panel",
            "context-item",
            PointerButton::Secondary,
        ),
    ] {
        let mut scene = Scene::new(SEATS, &[]);
        let trap = scene.node("focus-trap");
        let primary = scene.node("primary-focus");
        let surface = scene.root();
        scene.tree.set_focus_scope(
            trap,
            Some(FocusScope {
                trap: true,
                trap_pointer: false,
                ..Default::default()
            }),
        );
        assert!(
            scene
                .tree
                .set_focus_for_seat(surface, SeatId::PRIMARY, primary)
        );
        scene.tree.set_pointer_device_seat(MOUSE_B, SECONDARY);
        assert!(!scene.tree.can_interact_for_seat(
            surface,
            SeatId::PRIMARY,
            scene.node(trigger),
            Interaction::Activate
        ));
        assert!(scene.tree.can_interact_for_seat(
            surface,
            SECONDARY,
            scene.node(trigger),
            Interaction::Activate
        ));
        let response = scene.send(
            MOUSE_B,
            InputEvent::PointerDown {
                id: PointerId::Mouse,
                point: scene.point(trigger),
                button,
            },
        );
        assert_eq!(response.seat, SECONDARY);
        assert!(scene.opening(panel).is_some());
        assert_eq!(
            scene.tree.focused_for_seat(SECONDARY),
            Some(scene.node(item))
        );
    }
}

#[test]
fn a_context_hold_cannot_release_same_target_replacement_capture() {
    let mut scene = Scene::new(SEATS, &[]);
    let device = MOUSE_B;
    let id = PointerId::Touch(1);
    let target = scene.node("zone");
    let point = scene.point("zone");
    let button = PointerButton::Primary;
    scene.send(device, InputEvent::PointerDown { id, point, button });
    let spec = scene.tree.pointer_capture_for_device(device, id).unwrap();
    assert_eq!(spec.target, target);
    scene.advance(250);
    assert!(
        scene.tree.capture_pointer(
            CaptureRequest::controller_edit(spec)
                .with_device(device)
                .with_lock_cursor(PointerLockCursor::Visible)
        )
    );
    let replacement = scene
        .tree
        .controller_capture_token_for_device(device, id)
        .unwrap();
    scene.advance(250);
    assert!(scene.opening("context-panel").is_none());
    assert_eq!(
        scene.tree.pointer_capture_for_device(device, id),
        Some(spec)
    );
    assert_eq!(
        scene.tree.controller_capture_token_for_device(device, id),
        Some(replacement)
    );

    scene.send(device, InputEvent::PointerCancel { id });
    scene.send(device, InputEvent::PointerDown { id, point, button });
    scene.advance(500);
    assert!(scene.opening("context-panel").is_some());
    assert!(scene.tree.pointer_capture_for_device(device, id).is_none());
}

#[test]
fn context_menu_and_nested_hold_button_deliver_only_the_winning_hold() {
    let source = SEATS
        .replace(
            r#"row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger"#,
            r#"row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger {
            hold_button(hold_duration: 400ms) {
                on press => emit held()
                row(key: "hold", w: 120px, h: 40px) @wire(headless::HoldButton::Trigger) as export part trigger
            }
        }"#,
        )
        .replace(
            "export component Main()",
            "action held()\nexport component Main()",
        );
    for hold_wins in [true, false] {
        let slower = source.replace("400ms", "600ms");
        let mut scene = Scene::new(if hold_wins { &source } else { &slower }, &[]);
        let surface = scene.root();
        let id = PointerId::Touch(1);
        let button = PointerButton::Primary;
        let point = scene.point("hold");
        scene.tree.set_pointer_device_seat(MOUSE_B, SECONDARY);
        let response = scene.send(MOUSE_B, InputEvent::PointerDown { id, button, point });
        assert_eq!(response.seat, SECONDARY);
        assert_eq!(response.target, Some(scene.node("hold")));
        let gesture = scene
            .tree
            .pointer_gesture_for_device(surface, MOUSE_B, id, button)
            .unwrap();
        assert_eq!(
            scene.tree.controller_capture_token_for_device(MOUSE_B, id),
            None
        );
        scene.advance(399);
        assert!(scene.opening("context-panel").is_none());
        assert!(scene.tree.pointer_capture_for_device(MOUSE_B, id).is_some());
        assert!(scene.tree.pending_actions().is_empty());

        scene.advance(302);
        assert_eq!(scene.opening("context-panel").is_some(), !hold_wins);
        scene.send(MOUSE_B, InputEvent::PointerUp { id, button, point });
        scene.advance(600);
        assert_eq!(scene.opening("context-panel").is_some(), !hold_wins);
        assert_eq!(
            scene
                .tree
                .gesture_arena()
                .winner_registration(gesture)
                .unwrap()
                .owner
                .node,
            scene.node(if hold_wins { "hold" } else { "zone" })
        );
        assert_eq!(scene.tree.pointer_captures().count(), 0);
        assert_eq!(
            scene
                .tree
                .pointer_gesture_for_device(surface, MOUSE_B, id, button),
            None
        );
        assert_eq!(scene.tree.next_gesture_deadline(), None);
        let actions: Vec<_> = scene
            .store
            .publish_frame(&mut scene.tree, [&mut scene.mount])
            .unwrap()
            .into_actions()
            .collect();
        let held: Vec<_> = actions
            .iter()
            .filter_map(|action| match action {
                UiAction::Trigger { action, seat, .. }
                    if scene.store.action_interner().resolve(*action) == Some("held") =>
                {
                    Some(*seat)
                }
                _ => None,
            })
            .collect();
        assert_eq!(held, if hold_wins { &[SECONDARY][..] } else { &[] });
    }
}

#[test]
fn context_hold_preserves_child_taps_with_or_without_timer_quota() {
    use fret_core::{ActionId, EventKind, GestureSpec, WakeReason};
    use std::sync::Arc;

    let source = SEATS.replace(
        r#"row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger"#,
        r#"row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger {
            button(key: "tap", w: 60px, h: 32px)
        }"#,
    );
    for initial_quota in [Some(0), Some(1), None] {
        let mut scene = Scene::new(&source, &[]);
        let surface = scene.root();
        let lifetime = Arc::new(());
        if let Some(quota) = initial_quota {
            scene
                .tree
                .set_mount_interaction_limits(surface, Arc::downgrade(&lifetime), 4, quota)
                .unwrap();
        }
        let zone = scene.node("zone");
        let tap = scene.node("tap");
        let point = scene.point("tap");
        let tap_action = ActionId(61);
        scene.tree.set_click_action(tap, Some(tap_action));
        scene
            .tree
            .set_event_actions(zone, &[(EventKind::Cancel, ActionId(62))]);

        let id = PointerId::Touch(1);
        let button = PointerButton::Primary;
        assert_eq!(
            scene
                .send(MOUSE_B, InputEvent::PointerDown { id, button, point })
                .target,
            Some(tap)
        );
        let gesture = scene
            .tree
            .pointer_gesture_for_device(surface, MOUSE_B, id, button)
            .unwrap();
        assert_eq!(
            scene.tree.next_gesture_deadline(),
            (initial_quota != Some(0)).then_some(500_000_000)
        );
        if initial_quota.is_none() {
            // Force an admitted timer to reschedule after its wake registration is revoked.
            let wake = scene
                .tree
                .wake_leases(surface)
                .find(|wake| wake.lease.reason == WakeReason::Controller)
                .unwrap();
            scene
                .tree
                .set_mount_interaction_limits(surface, Arc::downgrade(&lifetime), 4, 0)
                .unwrap();
            assert!(scene.tree.release_wake_lease(wake.id));
            scene.sample(10_000);
            scene.clock(10_001);
            assert_eq!(scene.tree.next_gesture_deadline(), None);
            assert!(scene.tree.pointer_capture_for_device(MOUSE_B, id).is_some());
        }
        if initial_quota != Some(1) {
            // A move after the rejected timer's deadline still leaves Tap eligible.
            let _ = scene.tree.tick_caret(0.51);
            scene.motion(MOUSE_B, id, point);
        }
        assert!(
            scene
                .send(MOUSE_B, InputEvent::PointerUp { id, button, point })
                .consumed
        );
        let winner = scene
            .tree
            .gesture_arena()
            .winner_registration(gesture)
            .unwrap();
        assert_eq!((winner.owner.node, winner.spec), (tap, GestureSpec::Tap));
        assert!(
            matches!(scene.tree.pending_actions(), [UiAction::Trigger { source, action, .. }] if (*source, *action) == (tap, tap_action))
        );
        scene.advance(600);
        assert!(scene.opening("context-panel").is_none());
        assert_eq!(scene.tree.pointer_captures().count(), 0);
        assert_eq!(scene.tree.next_gesture_deadline(), None);
    }
}

#[test]
fn releasing_a_winning_context_hold_opens_the_menu_before_base_ticks() {
    let mut scene = Scene::new(SEATS, &[]);
    let surface = scene.root();
    let zone = scene.node("zone");
    let point = scene.point("zone");
    let id = PointerId::Touch(1);
    let button = PointerButton::Primary;
    scene
        .tree
        .set_click_action(zone, Some(fret_core::ActionId(61)));
    assert!(
        scene
            .send(MOUSE_B, InputEvent::PointerDown { id, button, point })
            .consumed
    );
    let gesture = scene
        .tree
        .pointer_gesture_for_device(surface, MOUSE_B, id, button)
        .unwrap();
    let _ = scene.tree.advance_gestures(500_000_000);
    assert_eq!(
        scene
            .tree
            .gesture_arena()
            .winner_registration(gesture)
            .unwrap()
            .owner
            .node,
        zone
    );
    assert!(scene.opening("context-panel").is_none());

    assert!(
        scene
            .send(MOUSE_B, InputEvent::PointerUp { id, button, point })
            .consumed
    );
    let opening = scene.opening("context-panel").unwrap();
    assert!(scene.tree.pending_actions().is_empty());
    scene.advance(600);
    assert_eq!(scene.opening("context-panel"), Some(opening));
    assert_eq!(scene.tree.pointer_captures().count(), 0);
    assert_eq!(scene.tree.next_gesture_deadline(), None);
}

#[test]
fn moving_out_of_an_inner_hold_at_the_deadline_leaves_the_context_hold_eligible() {
    let source = SEATS
        .replace(
            r#"row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger"#,
            r#"row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger {
            hold_button(hold_duration: 400ms) {
                on press => emit held()
                row(key: "hold", w: 60px, h: 40px) @wire(headless::HoldButton::Trigger) as export part trigger
            }
        }"#,
        )
        .replace(
            "export component Main()",
            "action held()\nexport component Main()",
        );
    let mut scene = Scene::new(&source, &[]);
    let surface = scene.root();
    let zone = scene.node("zone");
    let inner = scene.node("hold");
    let bounds = scene.bounds("hold");
    let y = bounds.y + bounds.height / 2.0;
    let down = [bounds.x + bounds.width - 1.0, y];
    let outside = [down[0] + 2.0, y];
    assert_eq!(scene.tree.hit_test(surface, down), Some(inner));
    assert_eq!(scene.tree.hit_test(surface, outside), Some(zone));
    let id = PointerId::Touch(1);
    let button = PointerButton::Primary;
    assert_eq!(
        scene
            .send(
                MOUSE_B,
                InputEvent::PointerDown {
                    id,
                    button,
                    point: down
                }
            )
            .target,
        Some(inner)
    );
    let gesture = scene
        .tree
        .pointer_gesture_for_device(surface, MOUSE_B, id, button)
        .unwrap();

    let _ = scene.tree.tick_caret(0.51);
    scene.motion(MOUSE_B, id, outside);
    assert_eq!(
        scene
            .tree
            .gesture_arena()
            .winner_registration(gesture)
            .unwrap()
            .owner
            .node,
        zone
    );
    scene.advance(510);
    assert!(scene.opening("context-panel").is_some());
    scene.send(
        MOUSE_B,
        InputEvent::PointerUp {
            id,
            button,
            point: outside,
        },
    );
    assert!(scene.tree.pending_actions().is_empty());
    assert_eq!(scene.tree.pointer_captures().count(), 0);
}

#[test]
fn nested_slot_transfer_keeps_capture_and_hits_with_the_pressing_seat_and_filter() {
    let source = SEATS.replace(
        r#"row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger"#,
        r#"row(key: "zone", w: 120px, h: 40px) @wire(headless::ContextMenu::Trigger) as export part trigger {
            slot_transfer(key: "bag") {
                on transfer(from: source, to: destination) => emit moved({ from: source, to: destination })
                on cancel(key) => emit cancelled(key)
                row {
                    row(key: "from", item_key: "sword", w: 60px, h: 40px) @wire(headless::SlotTransfer::Slot) as export part slot
                    row(key: "to", item_key: "shield", w: 60px, h: 40px) @wire(headless::SlotTransfer::Slot) as export part slot
                }
            }
        }"#,
    ).replace("export component Main()", "struct Transfer { from: String; to: String }\naction moved(Transfer)\naction cancelled(String)\nexport component Main()");
    for filter_destination in [false, true] {
        let mut scene = Scene::new(&source, &[]);
        let root = scene.root();
        let trap = scene.node("focus-trap");
        let primary = scene.node("primary-focus");
        scene.tree.set_focus_scope(
            trap,
            Some(FocusScope {
                trap_pointer: true,
                ..Default::default()
            }),
        );
        assert!(scene.tree.set_focus_in(root, primary));
        scene.tree.set_pointer_device_seat(MOUSE_B, SECONDARY);
        let id = PointerId::Touch(1);
        let button = PointerButton::Primary;
        let from = scene.point("from");
        let to = scene.point("to");
        let to_node = scene.node("to");
        let bag = scene.base.control(scene.node("bag")).unwrap();
        assert_ne!(scene.tree.hit_test(root, to), Some(to_node));
        let down = scene.send(
            MOUSE_B,
            InputEvent::PointerDown {
                id,
                button,
                point: from,
            },
        );
        assert_eq!(
            (down.seat, down.target),
            (SECONDARY, Some(scene.node("from")))
        );
        assert_eq!(scene.base.slot_transfer_picked_key(bag), None);
        let travel = scene.tree.gesture_slop(id) + 1.;
        assert!(
            scene
                .send(
                    MOUSE_B,
                    InputEvent::PointerMove {
                        id,
                        point: [from[0] + travel, from[1]],
                        delta: [travel, 0.]
                    }
                )
                .consumed
        );
        assert_eq!(scene.base.slot_transfer_picked_key(bag), Some("sword"));
        let token = scene
            .tree
            .controller_capture_token_for_device(MOUSE_B, id)
            .unwrap();
        scene.advance(600);
        assert!(scene.opening("context-panel").is_none());
        assert_eq!(
            scene.tree.controller_capture_token_for_device(MOUSE_B, id),
            Some(token)
        );
        let filter = |node, _| !filter_destination || node != to_node;
        for event in [
            InputEvent::PointerMove {
                id,
                point: to,
                delta: [to[0] - from[0], to[1] - from[1]],
            },
            InputEvent::PointerUp {
                id,
                button,
                point: to,
            },
        ] {
            let response = scene.base.dispatch_for_pointer(
                &mut scene.tree,
                &mut scene.store,
                root,
                event,
                fret_core::DispatchOptions::default().with_hit_filter(&filter),
                (Some(MOUSE_B), None),
            );
            assert!(response.consumed);
            assert_eq!(response.seat, SECONDARY);
        }
        let actions: Vec<_> = scene
            .store
            .publish_frame(&mut scene.tree, [&mut scene.mount])
            .unwrap()
            .into_actions()
            .collect();
        let expected = if filter_destination {
            "cancelled"
        } else {
            "moved"
        };
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger { action, seat, .. }]
            if scene.store.action_interner().resolve(*action) == Some(expected) && *seat == SECONDARY),
            "{actions:?}"
        );
        assert_eq!(scene.base.slot_transfer_picked_key(bag), None);
        assert_eq!(scene.tree.focused(), Some(primary));
        assert!(scene.opening("context-panel").is_none());
        assert_eq!(scene.tree.pointer_captures().count(), 0);
    }
}

const TOASTS: &str = r#"@fret(1)
extern retain_slot: Bool
extern motion: Bool
extern swipe_side: String
keyframes fade {
    from {
        opacity : 1
    }
    to {
        opacity : 0
    }
}
skin FadeToast {
    @animation(track: "fade", frames: fade, duration: 180ms, curve: .linear, phase: .exit)
}
export component Main() {
    col(w: 640px, h: 400px) {
        button(key: "before", w: 110px, h: 30px)
        col(key: "wrapper") {
            ToastDeck {
                row(key: "slot-a", w: 140px, h: 40px, skin: FadeToast) @wire(headless::ToastViewport::Item) as export part item {
                    row(key: "body-a", w: 100px, h: 40px)
                    button(key: "dismiss-a", w: 40px, h: 40px) @wire(headless::ToastViewport::ToastDismiss) as export part toast_dismiss
                }
                if (retain_slot) {
                    row(key: "slot-b", w: 140px, h: 40px) @wire(headless::ToastViewport::Item) as export part item {
                        button(key: "dismiss-b", w: 40px, h: 40px) @wire(headless::ToastViewport::ToastDismiss) as export part toast_dismiss
                    }
                }
                row(key: "slot-c", w: 140px, h: 40px) @wire(headless::ToastViewport::Item) as export part item {
                    button(key: "dismiss-c", w: 40px, h: 40px) @wire(headless::ToastViewport::ToastDismiss) as export part toast_dismiss
                }
            }
        }
        button(key: "after", w: 110px, h: 30px)
    }
}
component ToastDeck() wraps headless::ToastViewport {
            col(
                key: "deck",
                w: 140px,
                default_expanded: true,
                visible_count: 3,
                gap: 16px,
                swipe_direction: swipe_side == "up" ? .up : .right,
                swipe_motion: motion,
                hit: .passthrough,
            ) {
                slot
            }
}
"#;

fn toast_scene() -> Scene {
    Scene::new(
        TOASTS,
        &[
            ("retain_slot", true.into()),
            ("motion", true.into()),
            ("swipe_side", "right".into()),
        ],
    )
}

#[test]
fn hidden_or_disabled_ancestor_preserves_and_resumes_the_toast_deadline() {
    for hidden in [true, false] {
        let mut scene = toast_scene();
        scene.sample(1000);
        let toast = scene.push("Timed", Some(1000));
        let wrapper = scene.node("wrapper");
        scene.sample(1250);
        let mut node = scene.tree.node_mut(wrapper).unwrap();
        if hidden {
            node.edit_style(|style| style.display = Display::None)
                .unwrap();
        } else {
            assert!(node.apply_property("disabled", &UiValue::Bool(true)));
        }
        scene.layout();
        let remaining = Duration::from_millis(750);
        assert_eq!(
            scene.toasts().next().unwrap().timer,
            ToastTimer::Suspended(remaining)
        );
        scene.clock(3000);
        assert_eq!(
            scene.toasts().next().unwrap().timer,
            ToastTimer::Suspended(remaining)
        );
        assert_eq!(
            scene
                .base
                .surface_timer_wake_demand(&scene.tree, scene.root(), 3_000_000_000)
                .demand,
            WakeDemand::Parked
        );

        scene.sample(4000);
        let mut node = scene.tree.node_mut(wrapper).unwrap();
        if hidden {
            node.edit_style(|style| style.display = Display::Flex)
                .unwrap();
        } else {
            assert!(node.apply_property("disabled", &UiValue::Bool(false)));
        }
        scene.layout();
        assert_eq!(
            scene.toasts().next().unwrap().timer,
            ToastTimer::Running(remaining)
        );
        scene.clock(4749);
        assert_eq!(
            scene.toasts().next().unwrap().timer,
            ToastTimer::Running(Duration::from_millis(1))
        );
        scene.clock(4750);
        assert!(scene.toasts().next().is_none());
        assert!(!scene.dismiss(toast));
    }
}

#[test]
fn accessibility_focus_pauses_at_its_clock_sample_and_resumes_on_blur() {
    let mut scene = toast_scene();
    let (surface, target, outside) = (scene.root(), scene.node("dismiss-a"), scene.node("before"));
    scene.sample(1000);
    let toast = scene.push("Timed", Some(1000));
    scene.layout();

    scene.sample(1250);
    assert!(scene.tree.set_accessibility_focus(surface, target));
    scene.clock(3000);
    assert_eq!(scene.tree.focused(), Some(target));
    assert_eq!(
        scene.toasts().next().unwrap().timer,
        ToastTimer::Paused(Duration::from_millis(750))
    );

    scene.sample(3600);
    assert!(scene.tree.set_accessibility_focus(surface, outside));
    scene.clock(4000);
    assert_eq!(
        scene.toasts().next().unwrap().timer,
        ToastTimer::Running(Duration::from_millis(350))
    );
    scene.clock(4350);
    assert!(!scene.dismiss(toast));
    assert!(scene.toasts().next().is_none());
}

#[test]
fn a_retained_exit_and_removed_slot_keep_the_logical_queue_index() {
    let mut scene = toast_scene();
    scene.sample(1000);
    let first = scene.push("A", None);
    let second = scene.push("B", Some(500));
    let third = scene.push("C", Some(500));
    let slot_a = scene.node("slot-a");
    let slot_c = scene.node("slot-c");
    scene.layout();
    assert!(scene.dismiss(first));
    assert!(
        scene
            .tree
            .pseudo_state(slot_a)
            .contains(PseudoState::EXITING)
    );
    scene.set("retain_slot", false);
    let entries: Vec<_> = scene
        .toasts()
        .map(|item| (item.id, item.node, item.depth, item.timer))
        .collect();
    let remaining = Duration::from_millis(500);
    assert_eq!(
        entries,
        [
            (second, None, None, ToastTimer::Suspended(remaining)),
            (third, Some(slot_c), Some(1), ToastTimer::Running(remaining)),
        ]
    );
    assert!(
        !scene
            .tree
            .semantic_flags(slot_c)
            .contains(SemanticsFlags::HIDDEN)
    );
    assert_eq!(scene.tree.state_attr(slot_c, "data-depth"), Some("1"));
    assert_eq!(scene.tree.state_attr(slot_c, "data-timer"), Some("running"));

    let _ = scene.tree.tick_animations(0.2);
    scene.clock(1200);
    assert_eq!(scene.toasts().next().unwrap().node, Some(slot_a));
    scene.clock(1500);
    assert_eq!(
        scene
            .toasts()
            .map(|item| (item.id, item.timer))
            .collect::<Vec<_>>(),
        [(second, ToastTimer::Running(Duration::from_millis(200))),]
    );
}

#[test]
fn two_mice_in_the_toast_gap_pause_until_the_last_contact_leaves() {
    let mut scene = toast_scene();
    scene.push("A", Some(300));
    scene.push("B", None);
    scene.layout();
    let first = scene.bounds("slot-a");
    let gap = [
        first.x + 30.0,
        (first.y + first.height).midpoint(scene.bounds("slot-b").y),
    ];
    for device in [MOUSE_A, MOUSE_B] {
        scene.motion(device, PointerId::Mouse, scene.point("slot-a"));
        let response = scene.motion(device, PointerId::Mouse, gap);
        assert_ne!(response.target, Some(scene.node("deck")));
    }
    scene.send(
        MOUSE_B,
        InputEvent::PointerLeave {
            id: PointerId::Mouse,
        },
    );
    scene.advance(450);
    let remaining = Duration::from_millis(300);
    assert_eq!(
        scene.toasts().next().unwrap().timer,
        ToastTimer::Paused(remaining)
    );
    scene.send(
        MOUSE_A,
        InputEvent::PointerLeave {
            id: PointerId::Mouse,
        },
    );
    assert_eq!(
        scene.toasts().next().unwrap().timer,
        ToastTimer::Running(remaining)
    );
    scene.advance(300);
    assert_eq!(scene.toasts().count(), 1);
    assert_eq!(scene.toasts().next().unwrap().toast.message, "B");
}

#[test]
fn a_reused_toast_slot_follows_the_queue_in_both_tab_directions() {
    let mut scene = toast_scene();
    let ids = ["A", "B", "C", "D"].map(|message| scene.push(message, None));
    assert!(scene.dismiss(ids[0]));
    scene.advance(200);
    let expected = ["slot-b", "slot-c", "slot-a"].map(|key| Some(scene.node(key)));
    assert_eq!(
        scene.toasts().map(|item| item.node).collect::<Vec<_>>(),
        expected
    );
    let surface = scene.root();
    assert!(scene.tree.set_focus_in(surface, scene.node("before")));
    for (backwards, targets) in [
        (false, ["dismiss-b", "dismiss-c", "dismiss-a", "after"]),
        (true, ["dismiss-a", "dismiss-c", "dismiss-b", "before"]),
    ] {
        for target in targets {
            scene.key(KeyCode::Tab, backwards);
            assert_eq!(scene.tree.focused(), Some(scene.node(target)));
        }
    }
}

#[test]
fn changing_swipe_direction_or_motion_retires_the_swipe_and_its_offset() {
    for (prop, value, replace_capture) in [
        ("swipe_side", UiValue::from("up"), false),
        ("motion", false.into(), false),
        ("motion", false.into(), true),
    ] {
        let mut scene = toast_scene();
        let toast = scene.push("A", None);
        scene.layout();
        let slot = scene.node("slot-a");
        let id = PointerId::Touch(1);
        let point = scene.point("body-a");
        let resting = scene.bounds("slot-a");
        let button = PointerButton::Primary;
        scene.send(MOUSE_A, InputEvent::PointerDown { id, point, button });
        scene.motion(MOUSE_A, id, [point[0] + 24.0, point[1]]);
        scene.layout();
        let capture = scene.tree.pointer_capture_for_device(MOUSE_A, id).unwrap();
        assert_eq!(capture.target, slot);
        assert_eq!(scene.tree.state_attr(slot, "data-swipe-offset"), Some("24"));
        assert_eq!(scene.bounds("slot-a").x, resting.x + 24.0);
        let other = PointerId::Touch(2);
        let replacement = PointerCapture {
            id: if replace_capture { id } else { other },
            ..capture
        };
        let replacement_device = if replace_capture { MOUSE_A } else { MOUSE_B };
        assert!(
            scene.tree.capture_pointer(
                CaptureRequest::controller_edit(replacement)
                    .with_device(replacement_device)
                    .with_lock_cursor(PointerLockCursor::Visible)
            )
        );
        let token = scene
            .tree
            .controller_capture_token_for_device(replacement_device, replacement.id)
            .unwrap();

        scene.set(prop, value);
        assert_eq!(scene.tree.state_attr(slot, "data-swipe-offset"), None);
        assert_eq!(scene.bounds("slot-a"), resting);
        assert_eq!(
            scene.tree.pointer_capture_for_device(MOUSE_A, id),
            replace_capture.then_some(replacement)
        );
        assert_eq!(
            scene
                .tree
                .controller_capture_token_for_device(replacement_device, replacement.id),
            Some(token)
        );
        scene.send(
            MOUSE_A,
            InputEvent::PointerUp {
                id,
                point: [point[0] + 100.0, point[1] - 100.0],
                button,
            },
        );
        assert_eq!(scene.toasts().next().unwrap().id, toast);
    }
}

#[test]
fn outside_click_closing_submenu_chain_emits_one_root_dismiss() {
    let source = MENUS
        .replace("@fret(1)", "@fret(1)\naction dismissed()")
        .replace(
            r#"col(key: "main-panel", w: 120px, h: 110px) @wire(headless::Menu::Content) as export part content {"#,
            r#"col(key: "main-panel", w: 120px, h: 110px) @wire(headless::Menu::Content) as export part content {
                on dismiss => emit dismissed()"#,
        );
    let mut scene = Scene::new(&source, &[]);
    open_submenu(&mut scene, false);
    scene.click(MOUSE_A, PointerButton::Primary, [18.0, 200.0]);
    assert!(scene.opening("main-panel").is_none());
    assert!(scene.opening("submenu").is_none());
    let actions = scene
        .store
        .publish_frame(&mut scene.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert_eq!(actions.iter().filter(|action| matches!(action, UiAction::Trigger { action, .. } if scene.store.action_interner().resolve(*action) == Some("dismissed"))).count(), 1);
}
