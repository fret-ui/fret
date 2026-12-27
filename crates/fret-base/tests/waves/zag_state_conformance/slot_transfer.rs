use std::{collections::BTreeMap, sync::Arc};

use fret_base::{ControlId, RowKey, SlotTransferCopy};
use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, NavDirection, NodeId, PointerButton, PointerId,
    PseudoState, SeatId, UiAction,
    input::PointerPhase,
    semantics::{LiveRegion, SemanticActionRequest, SemanticsActions},
};
use fret_data::UiValue;

use super::Scene;

const SECONDARY: SeatId = SeatId(2);
const INVENTORY: &str = r#"@fret(1)
extern item: ItemKey?
extern refused_preview: Bool
extern refused_drop: Bool
struct Transfer { from: SourceKey; to: DestinationKey }
action picked(SourceKey)
action previewed(Transfer)
action moved(Transfer)
action cancelled(SourceKey)
component Inventory() wraps headless::SlotTransfer {
    event pickup(key: SourceKey)
    event preview(from: SourceKey, to: DestinationKey)
    event transfer(from: SourceKey, to: DestinationKey)
    event cancel(key: SourceKey)
    row(key: "inventory", preview_rejected: refused_preview, drop_rejected: refused_drop) {
        row {
            row(key: "source", item_key: item, w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as export part slot
            row(key: "text", item_key: "7", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as export part slot
        }
    }
}
export component Main() {
    Inventory {
        on pickup(key: key) => emit picked(key)
        on preview(from: source, to: destination) => emit previewed({ from: source, to: destination })
        on transfer(from: source, to: destination) => emit moved({ from: source, to: destination })
        on cancel(key: key) => emit cancelled(key)
    }
}
"#;

fn inventory(item: UiValue, starts_on_text: bool) -> Scene {
    let item_type = match item {
        UiValue::I64(_) => "Int",
        UiValue::U64(_) => "u64",
        _ => panic!("expected a numeric inventory key"),
    };
    Scene::new(
        &inventory_source(item_type, starts_on_text),
        &[
            ("item", item),
            ("refused_preview", UiValue::Bool(false)),
            ("refused_drop", UiValue::Bool(false)),
        ],
    )
}

fn inventory_source(item_type: &str, starts_on_text: bool) -> String {
    let (source, destination) = if starts_on_text {
        ("String", item_type)
    } else {
        (item_type, "String")
    };
    INVENTORY
        .replace("ItemKey", item_type)
        .replace("SourceKey", source)
        .replace("DestinationKey", destination)
}

fn reload_inventory(scene: &mut Scene, source: &str) {
    scene
        .base
        .reload(
            &mut scene.tree,
            &mut scene.store,
            &mut scene.mount,
            fret_data::parse_blueprint(source).unwrap(),
        )
        .unwrap();
    scene.layout();
}

fn control(scene: &Scene) -> ControlId {
    scene.base.control(scene.node("inventory")).unwrap()
}

fn focus(scene: &mut Scene, seat: SeatId, node: NodeId) {
    assert!(
        scene
            .tree
            .set_focus_for_seat(scene.mount.root(), seat, node)
    );
}

fn confirm(seat: SeatId) -> InputEvent {
    InputEvent::Confirm {
        device: ActiveInputDevice::Gamepad,
        seat,
    }
}

fn navigate_right(seat: SeatId) -> InputEvent {
    InputEvent::Navigate {
        direction: NavDirection::Right,
        device: ActiveInputDevice::Gamepad,
        seat,
    }
}

fn cancel(seat: SeatId) -> InputEvent {
    InputEvent::Cancel {
        device: ActiveInputDevice::Gamepad,
        seat,
    }
}

fn update(scene: &mut Scene, name: &str, value: UiValue) {
    let path = scene.store.path(name);
    assert!(scene.store.set(path, value));
    scene
        .base
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    scene.layout();
}

fn publish(scene: &mut Scene) -> Vec<UiAction> {
    scene
        .store
        .publish_frame(&mut scene.tree, [&mut scene.mount])
        .unwrap()
        .into_actions()
        .collect()
}

fn assert_trigger(scene: &mut Scene, name: &str, owner: SeatId, expected: UiValue) {
    let actions = publish(scene);
    let [
        UiAction::Trigger {
            action,
            payload: Some(payload),
            seat,
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected one {name} trigger, got {actions:?}");
    };
    assert_eq!(scene.store.action_interner().resolve(*action), Some(name));
    assert_eq!(*seat, owner);
    assert_eq!(payload, &expected);
}

fn transfer(from: UiValue, to: UiValue) -> UiValue {
    UiValue::Object(Arc::new(BTreeMap::from([
        ("from".into(), from),
        ("to".into(), to),
    ])))
}

#[test]
fn slot_transfer_gamepad_pick_preview_drop_and_cancel_preserve_typed_keys() {
    let seat = SeatId::PRIMARY;
    let mut scene = inventory(UiValue::I64(7), false);
    let source = scene.node("source");
    let text = scene.node("text");
    let id = control(&scene);

    let mut announcements = scene.tree.subscribe_a11y_announcements(scene.mount.root());
    focus(&mut scene, seat, source);
    assert!(scene.send(confirm(seat)).consumed);
    assert_eq!(
        scene.base.slot_transfer_picked_row_key(id),
        Some(&RowKey::Int(7))
    );
    assert_eq!(scene.base.slot_transfer_picked_key(id), None);
    let picked = scene.tree.semantic_node(source).unwrap();
    assert_eq!(picked.pressed, Some(true));
    assert_eq!(picked.description.as_deref(), Some("Picked up"));
    assert_eq!(announcements.pull(&scene.tree)[0].text, "Item picked up");
    assert_eq!(scene.tree.state_attr(source, "data-picked"), Some("true"));
    assert_trigger(&mut scene, "picked", seat, UiValue::I64(7));

    assert!(scene.send(navigate_right(seat)).consumed);
    assert_eq!(scene.tree.focused_for_seat(seat), Some(text));
    assert_eq!(
        scene.tree.state_attr(text, "data-drop-target"),
        Some("true")
    );
    let payload = transfer(UiValue::I64(7), "7".into());
    assert_trigger(&mut scene, "previewed", seat, payload.clone());

    assert!(scene.send(confirm(seat)).consumed);
    assert_trigger(&mut scene, "moved", seat, payload);
    assert_eq!(announcements.pull(&scene.tree)[0].text, "Item dropped");
    let after = scene.tree.semantic_node(source).unwrap();
    assert_eq!(after.pressed, Some(false));
    assert_eq!(after.description, None);
    assert_eq!(scene.base.slot_transfer_picked_row_key(id), None);
    assert_eq!(scene.tree.state_attr(text, "data-drop-target"), None);

    let instance = scene.mount.root_instance();
    let text_occupant = scene.tree.occupant_id(text).unwrap();
    let source_occupant = scene.tree.occupant_id(source).unwrap();
    // The wrapped event's wire type follows the key type at its source.
    reload_inventory(&mut scene, &inventory_source("Int", true));
    assert_eq!(scene.mount.root_instance(), instance);
    assert_eq!(control(&scene), id);
    assert!(source_occupant.is_live_in(&scene.tree));
    assert!(text_occupant.is_live_in(&scene.tree));
    assert_eq!(scene.tree.focused_for_seat(seat), Some(text));
    assert!(scene.send(confirm(seat)).consumed);
    assert_eq!(scene.base.slot_transfer_picked_key(id), Some("7"));
    assert_trigger(&mut scene, "picked", seat, "7".into());
    assert!(scene.send(confirm(seat)).consumed);
    assert_trigger(&mut scene, "cancelled", seat, "7".into());
    assert!(publish(&mut scene).is_empty());
}

#[test]
fn slot_transfer_localizes_live_messages_and_refreshes_the_active_description() {
    let seat = SeatId::PRIMARY;
    let mut scene = inventory(UiValue::I64(7), false);
    let root = scene.mount.root();
    let source = scene.node("source");
    let id = control(&scene);
    let mut cursor = scene.tree.subscribe_a11y_announcements(root);
    let mut copy = SlotTransferCopy::default();
    copy.picked = "Objet pris".into();
    copy.held = "En main".into();
    copy.cancelled = "Transfert annulé".into();
    copy.rejected = "Dépôt refusé".into();
    copy.dropped = "Objet déposé".into();
    assert!(
        scene
            .base
            .set_slot_transfer_copy(&mut scene.tree, id, copy.clone())
    );

    focus(&mut scene, seat, source);
    assert!(scene.send(confirm(seat)).consumed);
    assert_eq!(
        scene
            .tree
            .semantic_node(source)
            .unwrap()
            .description
            .as_deref(),
        Some("En main")
    );
    copy.held = "Aufgenommen".into();
    assert!(
        scene
            .base
            .set_slot_transfer_copy(&mut scene.tree, id, copy.clone())
    );
    assert_eq!(
        scene
            .tree
            .semantic_node(source)
            .unwrap()
            .description
            .as_deref(),
        Some("Aufgenommen")
    );
    let picked = cursor.pull(&scene.tree);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].text, "Objet pris");
    assert_eq!(picked[0].priority, LiveRegion::Polite);
    assert!(scene.send(cancel(seat)).consumed);
    let cancelled = cursor.pull(&scene.tree);
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0].text, "Transfert annulé");

    for (rejected, expected) in [(true, "Dépôt refusé"), (false, "Objet déposé")] {
        focus(&mut scene, seat, source);
        assert!(scene.send(confirm(seat)).consumed);
        assert!(scene.send(navigate_right(seat)).consumed);
        if rejected {
            update(&mut scene, "refused_drop", true.into());
            assert_eq!(
                scene
                    .tree
                    .semantic_node(source)
                    .unwrap()
                    .description
                    .as_deref(),
                Some(expected)
            );
        }
        assert!(scene.send(confirm(seat)).consumed);
        let messages = cursor.pull(&scene.tree);
        assert_eq!(
            messages
                .iter()
                .map(|msg| msg.text.as_str())
                .collect::<Vec<_>>(),
            ["Objet pris", expected]
        );
        assert!(
            scene
                .tree
                .semantic_node(source)
                .unwrap()
                .description
                .is_none()
        );
        if rejected {
            update(&mut scene, "refused_drop", false.into());
        }
    }

    let mut other_tree = fret_core::UiTree::new();
    assert!(!scene.base.set_slot_transfer_copy(&mut other_tree, id, copy));
    assert!(
        scene
            .base
            .set_slot_transfer_copy(&mut scene.tree, id, SlotTransferCopy::default())
    );
    focus(&mut scene, seat, source);
    assert!(scene.send(confirm(seat)).consumed);
    assert_eq!(cursor.pull(&scene.tree)[0].text, "Item picked up");
}

#[test]
fn slot_transfer_pointer_preview_preserves_unsigned_keys_and_deduplicates_hover() {
    let seat = SeatId::PRIMARY;
    let mut scene = inventory(UiValue::U64(7), true);
    let source = scene.center("source");
    let text = scene.center("text");
    assert!(
        scene
            .send(InputEvent::PointerDown {
                id: PointerId::Mouse,
                point: text,
                button: PointerButton::Primary,
            })
            .consumed
    );
    assert_eq!(
        scene.base.slot_transfer_picked_row_key(control(&scene)),
        None
    );
    assert!(publish(&mut scene).is_empty());
    assert!(
        scene
            .send(InputEvent::PointerMove {
                id: PointerId::Mouse,
                point: [text[0] - 16., text[1]],
                delta: [-16., 0.]
            })
            .consumed
    );
    assert_trigger(&mut scene, "picked", seat, "7".into());
    assert!(scene.tree.pointer_capture(PointerId::Mouse).is_some());
    assert!(
        scene
            .tree
            .pseudo_state(scene.node("text"))
            .contains(PseudoState::DRAGGING)
    );

    let preview = InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: source,
        delta: [source[0] - text[0], source[1] - text[1]],
    };
    assert!(scene.send(preview).consumed);
    assert!(
        scene
            .tree
            .pseudo_state(scene.node("source"))
            .contains(PseudoState::DRAG_OVER)
    );
    let payload = transfer("7".into(), UiValue::U64(7));
    assert_trigger(&mut scene, "previewed", seat, payload.clone());
    assert!(
        scene
            .send(InputEvent::PointerMove {
                id: PointerId::Mouse,
                point: source,
                delta: [0.0, 0.0],
            })
            .consumed
    );
    assert!(publish(&mut scene).is_empty());

    assert!(
        scene
            .send(InputEvent::PointerUp {
                id: PointerId::Mouse,
                point: source,
                button: PointerButton::Primary,
            })
            .consumed
    );
    assert_trigger(&mut scene, "moved", seat, payload);
    assert_eq!(scene.tree.pointer_capture(PointerId::Mouse), None);
    assert_eq!(
        scene.base.slot_transfer_picked_row_key(control(&scene)),
        None
    );
}

#[test]
fn slot_transfer_releases_drag_capture_and_projection_on_escape_and_rekey() {
    for rekey in [false, true] {
        let mut scene = inventory(UiValue::I64(7), false);
        let source = scene.node("source");
        let target = scene.node("text");
        let mut announcements = scene.tree.subscribe_a11y_announcements(scene.mount.root());
        scene.pointer("source", PointerPhase::Down(PointerButton::Primary));
        assert_eq!(
            scene
                .tree
                .pointer_capture(PointerId::Mouse)
                .map(|capture| capture.target),
            Some(source)
        );
        let [x, y] = scene.center("source");
        assert!(
            scene
                .send(InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point: [x + 16., y],
                    delta: [16., 0.]
                })
                .consumed
        );
        assert_trigger(&mut scene, "picked", SeatId::PRIMARY, 7_i64.into());
        scene.pointer("text", PointerPhase::Move([80.0, 0.0]));
        assert_trigger(
            &mut scene,
            "previewed",
            SeatId::PRIMARY,
            transfer(7_i64.into(), "7".into()),
        );
        assert!(
            scene
                .tree
                .pseudo_state(target)
                .contains(PseudoState::DRAG_OVER)
        );
        if rekey {
            update(&mut scene, "item", 8_i64.into());
        } else {
            assert!(scene.key(KeyCode::Escape).consumed);
        }
        assert_trigger(&mut scene, "cancelled", SeatId::PRIMARY, 7_i64.into());
        let after = scene.tree.semantic_node(source).unwrap();
        assert_eq!(after.pressed, Some(false));
        assert_eq!(after.description, None);
        assert_eq!(
            announcements.pull(&scene.tree).last().unwrap().text,
            "Transfer cancelled"
        );
        assert_eq!(scene.tree.pointer_capture(PointerId::Mouse), None);
        assert_eq!(
            scene.base.slot_transfer_picked_row_key(control(&scene)),
            None
        );
        assert!(
            !scene
                .tree
                .pseudo_state(source)
                .contains(PseudoState::DRAGGING)
        );
        assert!(
            !scene
                .tree
                .pseudo_state(target)
                .contains(PseudoState::DRAG_OVER)
        );
        scene.pointer("text", PointerPhase::Up(PointerButton::Primary));
        assert!(publish(&mut scene).is_empty());
    }
}

#[test]
fn slot_transfer_rekeying_the_source_cancels_the_original_pick_once() {
    let seat = SeatId::PRIMARY;
    let mut scene = inventory(UiValue::I64(7), false);
    let source = scene.node("source");
    let text = scene.node("text");
    let id = control(&scene);
    let occupant = scene.tree.occupant_id(source).unwrap();
    focus(&mut scene, seat, source);
    assert!(scene.send(confirm(seat)).consumed);
    assert_trigger(&mut scene, "picked", seat, UiValue::I64(7));

    let unsigned = scene.store.path("unsigned_item");
    assert!(scene.store.set(unsigned, UiValue::U64(7)));
    let unsigned_source = inventory_source("Int", false)
        .replace(
            "extern item: Int?",
            "extern item: Int?\nextern readonly unsigned_item: u64",
        )
        .replace("item_key: item", "item_key: unsigned_item");
    reload_inventory(&mut scene, &unsigned_source);
    assert_eq!(scene.node("source"), source);
    assert_eq!(scene.tree.occupant_id(source), Some(occupant));
    assert_eq!(control(&scene), id);
    assert_eq!(
        scene.mount.active_prop(&scene.store, source, "item-key"),
        Some(UiValue::U64(7))
    );
    assert_eq!(scene.base.slot_transfer_picked_row_key(id), None);
    assert_eq!(scene.tree.state_attr(source, "data-picked"), None);
    assert_trigger(&mut scene, "cancelled", seat, UiValue::I64(7));

    reload_inventory(&mut scene, &inventory_source("Int", true));
    assert_eq!(scene.tree.occupant_id(source), Some(occupant));
    assert_eq!(
        scene.mount.active_prop(&scene.store, source, "item-key"),
        Some(UiValue::I64(7))
    );
    assert!(publish(&mut scene).is_empty());
    focus(&mut scene, seat, text);
    assert!(scene.send(confirm(seat)).consumed);
    assert_trigger(&mut scene, "picked", seat, "7".into());
}

#[test]
fn slot_transfer_semantic_drop_cancels_a_recycled_source_with_the_same_node_and_key() {
    let seat = SeatId::PRIMARY;
    let mut scene = inventory(UiValue::I64(7), false);
    let source = scene.node("source");
    let text = scene.node("text");
    focus(&mut scene, seat, source);
    assert!(scene.send(confirm(seat)).consumed);
    assert_trigger(&mut scene, "picked", seat, UiValue::I64(7));

    let occupant = scene.tree.occupant_id(source).unwrap();
    assert!(scene.tree.retire_occupant(source).is_some());
    assert_eq!(scene.node("source"), source);
    assert!(!occupant.is_live_in(&scene.tree));
    let request = SemanticActionRequest {
        semantics_id: scene.tree.semantics_id(text),
        target: text,
        action: SemanticsActions::ACTIVATE,
        numeric: None,
    };
    let result = scene.base.dispatch_semantic_detailed(
        &mut scene.tree,
        &mut scene.store,
        scene.mount.root(),
        seat,
        request,
    );
    assert!(result.handled && result.consumed_activate);
    assert_eq!(
        scene.base.slot_transfer_picked_row_key(control(&scene)),
        None
    );
    assert_trigger(&mut scene, "cancelled", seat, UiValue::I64(7));
    assert!(publish(&mut scene).is_empty());
}

#[test]
fn slot_transfer_cancels_through_its_mounted_owner_after_source_deletion() {
    let seat = SeatId::PRIMARY;
    let mut scene = inventory(UiValue::I64(7), false);
    let source = scene.node("source");
    let text = scene.node("text");
    focus(&mut scene, seat, source);
    assert!(scene.send(confirm(seat)).consumed);
    assert_trigger(&mut scene, "picked", seat, UiValue::I64(7));

    assert!(scene.tree.remove_subtree(source));
    focus(&mut scene, seat, text);
    assert!(scene.send(confirm(seat)).consumed);
    assert_eq!(
        scene.base.slot_transfer_picked_row_key(control(&scene)),
        None
    );
    assert_trigger(&mut scene, "cancelled", seat, UiValue::I64(7));
    assert!(publish(&mut scene).is_empty());
}

#[test]
fn slot_transfer_preview_and_terminal_actions_are_isolated_by_seat() {
    let mut scene = inventory(UiValue::I64(7), false);
    let source = scene.node("source");
    let text = scene.node("text");
    focus(&mut scene, SeatId::PRIMARY, source);
    focus(&mut scene, SECONDARY, source);
    assert!(scene.send(confirm(SECONDARY)).consumed);
    assert_trigger(&mut scene, "picked", SECONDARY, UiValue::I64(7));

    assert!(scene.send(navigate_right(SeatId::PRIMARY)).consumed);
    assert_eq!(scene.tree.focused_for_seat(SeatId::PRIMARY), Some(text));
    assert_eq!(scene.tree.focused_for_seat(SECONDARY), Some(source));
    assert_eq!(scene.tree.state_attr(text, "data-drop-target"), None);
    let _ = scene.send(confirm(SeatId::PRIMARY));
    let _ = scene.send(cancel(SeatId::PRIMARY));
    assert!(publish(&mut scene).is_empty());
    assert_eq!(
        scene.base.slot_transfer_picked_row_key(control(&scene)),
        Some(&RowKey::Int(7))
    );

    assert!(scene.send(navigate_right(SECONDARY)).consumed);
    let payload = transfer(UiValue::I64(7), "7".into());
    assert_trigger(&mut scene, "previewed", SECONDARY, payload.clone());
    assert!(scene.send(confirm(SECONDARY)).consumed);
    assert_trigger(&mut scene, "moved", SECONDARY, payload);
}

#[test]
fn slot_transfer_projects_host_refusal_and_can_retry_after_it_clears() {
    let seat = SeatId::PRIMARY;
    let mut scene = inventory(UiValue::I64(7), false);
    let source = scene.node("source");
    let text = scene.node("text");
    let root = scene.node("inventory");
    let payload = transfer(UiValue::I64(7), "7".into());

    for (property, attr) in [
        ("refused_preview", "data-preview-rejected"),
        ("refused_drop", "data-drop-rejected"),
    ] {
        focus(&mut scene, seat, source);
        assert!(scene.send(confirm(seat)).consumed);
        assert_trigger(&mut scene, "picked", seat, UiValue::I64(7));
        assert!(scene.send(navigate_right(seat)).consumed);
        assert_trigger(&mut scene, "previewed", seat, payload.clone());
        assert_eq!(
            scene.tree.state_attr(text, "data-drop-target"),
            Some("true")
        );

        update(&mut scene, property, UiValue::Bool(true));
        assert_eq!(scene.tree.state_attr(root, attr), Some("true"));
        assert_eq!(scene.tree.state_attr(text, attr), Some("true"));
        assert!(
            scene
                .tree
                .pseudo_state(text)
                .contains(PseudoState::INVALID | PseudoState::DRAG_OVER)
        );
        assert_eq!(scene.tree.state_attr(text, "data-drop-target"), None);
        assert_eq!(scene.tree.state_attr(source, "data-picked"), Some("true"));
        let mut announcements = scene.tree.subscribe_a11y_announcements(scene.mount.root());
        assert_eq!(
            scene
                .tree
                .semantic_node(source)
                .unwrap()
                .description
                .as_deref(),
            Some("Drop rejected")
        );
        assert!(scene.send(confirm(seat)).consumed);
        assert_trigger(&mut scene, "cancelled", seat, UiValue::I64(7));
        assert_eq!(
            announcements.pull(&scene.tree).last().unwrap().text,
            "Drop rejected"
        );
        assert_eq!(
            scene.tree.semantic_node(source).unwrap().pressed,
            Some(false)
        );
        assert_eq!(scene.tree.state_attr(root, attr), Some("true"));
        assert_eq!(scene.tree.state_attr(text, attr), None);

        update(&mut scene, property, UiValue::Bool(false));
        assert_eq!(scene.tree.state_attr(root, attr), None);
        assert!(publish(&mut scene).is_empty());
    }

    focus(&mut scene, seat, source);
    assert!(scene.send(confirm(seat)).consumed);
    assert_trigger(&mut scene, "picked", seat, UiValue::I64(7));
    assert!(scene.send(navigate_right(seat)).consumed);
    assert_trigger(&mut scene, "previewed", seat, payload.clone());
    assert_eq!(
        scene.tree.state_attr(text, "data-drop-target"),
        Some("true")
    );
    assert!(scene.send(confirm(seat)).consumed);
    assert_trigger(&mut scene, "moved", seat, payload);
}

#[test]
fn slot_transfer_blur_clears_accessible_pickup_state() {
    let mut scene = inventory(UiValue::I64(7), false);
    let source = scene.node("source");
    focus(&mut scene, SeatId::PRIMARY, source);
    assert!(scene.send(confirm(SeatId::PRIMARY)).consumed);
    assert_eq!(
        scene.tree.semantic_node(source).unwrap().pressed,
        Some(true)
    );
    let mut announcements = scene.tree.subscribe_a11y_announcements(scene.mount.root());
    let _ = scene.send(InputEvent::WindowFocus(false));
    let after = scene.tree.semantic_node(source).unwrap();
    assert_eq!(after.pressed, Some(false));
    assert_eq!(after.description, None);
    assert_eq!(
        announcements.pull(&scene.tree).last().unwrap().text,
        "Transfer cancelled"
    );
}

#[test]
fn tap_picks_once_after_release_and_a_second_tap_drops() {
    let mut scene = inventory(UiValue::I64(7), false);
    let mut messages = scene.tree.subscribe_a11y_announcements(scene.mount.root());
    let [x, y] = scene.center("source");
    let jitter = scene.tree.gesture_slop(PointerId::Mouse) * 0.5;
    scene.pointer("source", PointerPhase::Down(PointerButton::Primary));
    assert!(
        scene
            .send(InputEvent::PointerMove {
                id: PointerId::Mouse,
                point: [x + jitter, y],
                delta: [jitter, 0.]
            })
            .consumed
    );
    assert!(publish(&mut scene).is_empty());
    assert!(messages.pull(&scene.tree).is_empty());
    assert!(
        !scene
            .tree
            .pseudo_state(scene.node("source"))
            .contains(PseudoState::DRAGGING)
    );
    scene.pointer("source", PointerPhase::Up(PointerButton::Primary));
    assert_trigger(&mut scene, "picked", SeatId::PRIMARY, 7_i64.into());
    assert_eq!(
        messages
            .pull(&scene.tree)
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["Item picked up"]
    );
    scene.pointer("text", PointerPhase::Down(PointerButton::Primary));
    assert_trigger(
        &mut scene,
        "previewed",
        SeatId::PRIMARY,
        transfer(7_i64.into(), "7".into()),
    );
    scene.pointer("text", PointerPhase::Up(PointerButton::Primary));
    assert_trigger(
        &mut scene,
        "moved",
        SeatId::PRIMARY,
        transfer(7_i64.into(), "7".into()),
    );
    assert_eq!(
        scene.base.slot_transfer_picked_row_key(control(&scene)),
        None
    );
}

#[test]
fn vertical_navigation_preserves_column_across_rows_and_wraps() {
    let mut scene = Scene::new(
        r#"@fret(1)
export component Main() {
    slot_transfer(key: "inventory") {
        col {
            row {
                frame(key: "a", item_key: "a", w: 64px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
                frame(key: "b", item_key: "b", w: 64px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
            }
            row {
                frame(key: "c", item_key: "c", w: 64px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
                frame(key: "d", item_key: "d", w: 64px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
            }
        }
    }
}"#,
        &[],
    );
    let b = scene.node("b");
    let d = scene.node("d");
    focus(&mut scene, SeatId::PRIMARY, b);
    assert!(scene.key(KeyCode::Arrow(NavDirection::Down)).consumed);
    assert_eq!(scene.tree.focused(), Some(d));
    for (direction, target) in [
        (NavDirection::Up, b),
        (NavDirection::Up, d),
        (NavDirection::Down, b),
    ] {
        assert!(
            scene
                .send(InputEvent::Navigate {
                    direction,
                    seat: SeatId::PRIMARY,
                    device: ActiveInputDevice::Gamepad
                })
                .consumed
        );
        assert_eq!(scene.tree.focused(), Some(target));
    }
}

#[test]
fn captured_second_tap_cannot_drop_in_empty_space_or_on_a_different_occupant() {
    for recycle in [false, true] {
        let mut scene = inventory(UiValue::I64(7), false);
        scene.pointer("source", PointerPhase::Down(PointerButton::Primary));
        scene.pointer("source", PointerPhase::Up(PointerButton::Primary));
        assert_trigger(&mut scene, "picked", SeatId::PRIMARY, 7_i64.into());
        scene.pointer("text", PointerPhase::Down(PointerButton::Primary));
        assert_trigger(
            &mut scene,
            "previewed",
            SeatId::PRIMARY,
            transfer(7_i64.into(), "7".into()),
        );
        let target = scene.node("text");
        assert!(scene.tree.pointer_capture(PointerId::Mouse).is_some());
        let point = if recycle {
            scene.tree.retire_occupant(target).unwrap();
            scene.center("text")
        } else {
            [-10., -10.]
        };
        scene.send(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
        assert_trigger(&mut scene, "cancelled", SeatId::PRIMARY, 7_i64.into());
        assert_eq!(scene.tree.pointer_capture(PointerId::Mouse), None);
    }
}

#[test]
fn keyboard_refusal_is_scoped_to_the_previewed_occupants() {
    for rejection in ["refused_preview", "refused_drop"] {
        let source = inventory_source("Int", false);
        let source = source.replace(
            "item_key: \"7\", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as export part slot",
            r#"item_key: "7", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as export part slot
            row(key: "other", item_key: "C", w: 80px, h: 32px) @wire(headless::SlotTransfer::Slot) as export part slot"#,
        );
        let mut scene = Scene::new(
            &source,
            &[
                ("item", 7_i64.into()),
                ("refused_preview", false.into()),
                ("refused_drop", false.into()),
            ],
        );
        scene.pointer("source", PointerPhase::Down(PointerButton::Primary));
        scene.pointer("source", PointerPhase::Up(PointerButton::Primary));
        assert_trigger(&mut scene, "picked", SeatId::PRIMARY, 7_i64.into());
        assert!(scene.key(KeyCode::Arrow(NavDirection::Right)).consumed);
        assert_trigger(
            &mut scene,
            "previewed",
            SeatId::PRIMARY,
            transfer(7_i64.into(), "7".into()),
        );
        update(&mut scene, rejection, true.into());
        assert!(
            scene
                .tree
                .pseudo_state(scene.node("text"))
                .contains(PseudoState::INVALID)
        );
        scene.pointer("other", PointerPhase::Down(PointerButton::Primary));
        let proposal = transfer(7_i64.into(), "C".into());
        assert_trigger(&mut scene, "previewed", SeatId::PRIMARY, proposal.clone());
        assert!(
            !scene
                .tree
                .pseudo_state(scene.node("other"))
                .contains(PseudoState::INVALID)
        );
        scene.pointer("other", PointerPhase::Up(PointerButton::Primary));
        assert_trigger(&mut scene, "moved", SeatId::PRIMARY, proposal);
    }
}

#[test]
fn vertical_navigation_groups_uneven_rows_before_measuring_columns() {
    for dir in ["ltr", "rtl"] {
        let mut scene = Scene::new(
            &format!(
                r#"@fret(1)
export component Main() {{
    slot_transfer(direction: .{dir}) {{
        col {{
            row {{
                frame(key: "a", item_key: "a", w: 64px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
                frame(key: "b", item_key: "b", w: 64px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
            }}
            row(align_y: .center) {{
                frame(item_key: "c", w: 64px, h: 88px) @wire(headless::SlotTransfer::Slot) as part slot
                frame(key: "d", item_key: "d", w: 64px, h: 32px) @wire(headless::SlotTransfer::Slot) as part slot
            }}
            row {{
                frame(key: "e", item_key: "e", w: 64px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
                frame(item_key: "f", w: 64px, h: 48px, display: .none) @wire(headless::SlotTransfer::Slot) as part slot
            }}
        }}
    }}
}}"#
            ),
            &[],
        );
        let start = scene.node("b");
        focus(&mut scene, SeatId::PRIMARY, start);
        for (direction, expected) in [
            (NavDirection::Down, "d"),
            (NavDirection::Up, "b"),
            (NavDirection::Up, "e"),
            (NavDirection::Down, "a"),
        ] {
            assert!(scene.key(KeyCode::Arrow(direction)).consumed);
            assert_eq!(scene.tree.focused(), Some(scene.node(expected)), "{dir}");
        }
    }
}
