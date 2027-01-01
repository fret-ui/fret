use super::helpers::{CHECK_ITEM, SOURCE, Ui, click_at};
use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, PointerButton,
    PointerId, PseudoState, SeatId, behaviors::LayerKind, behaviors::PlacementTarget,
    input::InputDeviceId, semantics::HasPopup, semantics::SemanticActionRequest,
    semantics::SemanticsActions, semantics::SemanticsRole,
};
use fret_data::UiValue;

fn controlled_bar_source() -> String {
    SOURCE
        .replace("menu &first(key: \"first\") @wire(headless::MenuBar::Entry) as export part entry {", "RequestedMenu &first(key: \"first\", open: first_open) @wire(headless::MenuBar::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)")
        .replace("menu &edit(key: \"edit\") @wire(headless::MenuBar::Entry) as export part entry {", "RequestedMenu &edit(key: \"edit\", open: edit_open ?? false) @wire(headless::MenuBar::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)")
}

#[test]
fn menubar_supersedes_pending_opens_and_honors_a_live_sibling_close_veto() {
    let source = controlled_bar_source();
    for newer_first in [false, true] {
        let mut ui = Ui::new(&source);
        ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
        let old = ui.receipt("first", true);
        ui.activate("edit_trigger", SeatId::PRIMARY).unwrap();
        let new = ui.receipt("edit", true);
        if newer_first {
            assert!(ui.acknowledge(new, true, 1));
            assert!(!ui.acknowledge(old, true, 1));
        } else {
            assert!(!ui.acknowledge(old, true, 1));
            assert!(ui.acknowledge(new, true, 1));
        }
        assert!(ui.open("edit_panel") && !ui.open("first_panel"));
        ui.key(KeyCode::Arrow(NavDirection::Left));
        let close = ui.receipt("edit", false);
        assert!(ui.acknowledge(close, true, 2));
        assert!(ui.open("edit_panel") && !ui.open("first_panel"));
        assert!(ui.take_receipt("first", true).is_none());
    }
}

#[test]
fn simultaneous_external_menubar_opens_admit_one_interactive_branch() {
    let mut ui = Ui::new(&controlled_bar_source());
    ui.set("first_open", true);
    ui.set("edit_open", true);
    ui.pump(0);
    assert_ne!(ui.open("first_panel"), ui.open("edit_panel"));
    let (active, candidate, active_panel, candidate_panel) = if ui.open("first_panel") {
        ("first", "edit", "first_panel", "edit_panel")
    } else {
        ("edit", "first", "edit_panel", "first_panel")
    };
    let item = ui.node(if active == "first" { "check" } else { "one" });
    assert!(ui.tree.set_focus_in(ui.root(), item));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    let close = ui.receipt(active, false);
    assert!(ui.acknowledge(close, true, 3));
    assert!(ui.open(active_panel) && !ui.open(candidate_panel));
    assert!(ui.take_receipt(candidate, true).is_none());
}

#[test]
fn readonly_open_menu_leaves_tab_escape_and_the_outside_pointer_available() {
    let source = SOURCE.replace(
        "menu &first(key: \"first\") @wire(headless::MenuBar::Entry) as export part entry {",
        "menu &first(key: \"first\", open: first_open) @wire(headless::MenuBar::Entry) as export part entry {",
    );
    let mut ui = Ui::new(&source);
    let root = ui.root();
    assert!(ui.tree.set_focus_in(root, ui.node("before")));
    ui.set("first_open", true);
    ui.pump(0);
    assert!(ui.open("first_panel"));
    assert_eq!(ui.tree.focused(), Some(ui.node("before")));
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("first_trigger")));
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("after")));
    ui.key(KeyCode::Escape);
    click_at(&mut ui, "before", PointerId::Mouse, PointerButton::Primary);
    assert_eq!(ui.tree.focused(), Some(ui.node("before")));
    assert!(ui.open("first_panel"));
}

#[test]
fn menubar_trigger_closes_on_press_and_stays_closed_on_release() {
    let mut ui = Ui::new(SOURCE);
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    click_at(&mut ui, "first_trigger", id, button);
    ui.pump(0);
    assert!(ui.open("first_panel"));

    let point = ui.center("first_trigger");
    ui.dispatch(InputEvent::PointerDown { id, button, point });
    assert!(!ui.open("first_panel"));
    ui.dispatch(InputEvent::PointerUp { id, button, point });
    ui.pump(0);
    assert!(!ui.open("first_panel"));
    assert!(ui.tree.pointer_capture(id).is_none());
}

#[test]
fn menubar_primary_press_survives_middle_cancel_and_selects_an_item() {
    let mut ui = Ui::new(SOURCE);
    let root = ui.root();
    let point = ui.center("first_trigger");
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    ui.dispatch(InputEvent::PointerDown { id, button, point });
    ui.pump(0);
    assert_eq!(
        ui.tree.pointer_capture(id).unwrap().target(),
        ui.node("first_panel")
    );
    crate::common::cancel_middle_during_primary_capture(
        &mut ui.base,
        &mut ui.tree,
        &mut ui.store,
        root,
        point,
    );
    ui.hover("check");
    ui.dispatch(InputEvent::PointerUp {
        id,
        button,
        point: ui.center("check"),
    });
    assert_eq!(ui.value("check"), &UiValue::Bool(true));
    assert!(ui.tree.pointer_capture(id).is_none());
}

#[test]
fn menubar_press_drag_switch_waits_for_slop_and_selects_in_the_new_panel() {
    let source = SOURCE
        .replace("menu_item_radio &two(", "menu_item_checkbox &two(")
        .replace("group: \"mode\",\n                                a11y_label: \"Two\",\n                                value: two,", "a11y_label: \"Two\",\n                                default_value: false,");
    let mut ui = Ui::new(&source);
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let edit = ui.tree.visual_bounds(ui.node("edit_trigger")).unwrap();
    let y = edit.y + edit.height * 0.5;
    ui.dispatch(InputEvent::PointerDown {
        id,
        button,
        point: [edit.x - 1.0, y],
    });
    ui.pump(0);
    assert!(ui.open("first_panel"));
    assert!(
        ui.tree
            .pseudo_state(ui.node("first_trigger"))
            .contains(fret_core::PseudoState::ACTIVE),
        "first MenuBar trigger must stay ACTIVE while pressed before drag slop"
    );
    ui.dispatch(InputEvent::PointerMove {
        id,
        point: [edit.x + 1.0, y],
        delta: [2.0, 0.0],
    });
    assert!(ui.open("first_panel") && !ui.open("edit_panel"));
    assert!(
        ui.tree
            .pseudo_state(ui.node("first_trigger"))
            .contains(fret_core::PseudoState::ACTIVE),
        "sub-slop jitter must preserve first MenuBar trigger ACTIVE"
    );
    ui.hover("edit_trigger");
    ui.pump(0);
    assert!(ui.open("edit_panel") && !ui.open("first_panel"));
    assert!(
        !ui.tree
            .pseudo_state(ui.node("first_trigger"))
            .contains(fret_core::PseudoState::ACTIVE),
        "crossing drag slop into another top-level menu must clear first trigger ACTIVE"
    );
    assert!(
        !ui.tree
            .pseudo_state(ui.node("edit_trigger"))
            .contains(fret_core::PseudoState::ACTIVE),
        "drag-switched target MenuBar trigger must not latch ACTIVE while dragging"
    );
    assert_eq!(
        ui.tree.pointer_capture(id).unwrap().target(),
        ui.node("edit_panel")
    );
    assert_eq!(
        ui.tree.state_attr(ui.node("edit_panel"), "data-instant"),
        Some("group")
    );
    ui.hover("two");
    ui.dispatch(InputEvent::PointerUp {
        id,
        button,
        point: ui.center("two"),
    });
    assert_eq!(ui.value("two"), &UiValue::Bool(true));
    assert!(ui.open("edit_panel"));
    assert!(
        !ui.tree
            .pseudo_state(ui.node("first_trigger"))
            .contains(fret_core::PseudoState::ACTIVE)
    );
    assert!(
        !ui.tree
            .pseudo_state(ui.node("edit_trigger"))
            .contains(fret_core::PseudoState::ACTIVE)
    );
}

#[test]
fn menubar_transfers_capture_to_the_panel_for_the_mouse_that_pressed() {
    let source = SOURCE
        .replace("menu_item_radio &two(", "menu_item_checkbox &two(")
        .replace("group: \"mode\",\n                                a11y_label: \"Two\",\n                                value: two,", "a11y_label: \"Two\",\n                                default_value: false,");
    let mut ui = Ui::new(&source);
    let root = ui.root();
    let owner = InputDeviceId(1);
    let other = InputDeviceId(2);
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let dispatch = |ui: &mut Ui, device, event| {
        ui.base.dispatch_for_pointer(
            &mut ui.tree,
            &mut ui.store,
            root,
            event,
            Default::default(),
            (Some(device), None),
        );
    };
    let trigger = ui.center("edit_trigger");
    dispatch(
        &mut ui,
        owner,
        InputEvent::PointerDown {
            id,
            button,
            point: trigger,
        },
    );
    ui.pump(0);
    let panel = ui.node("edit_panel");
    assert_eq!(
        ui.tree
            .pointer_capture_for_device(owner, id)
            .unwrap()
            .target(),
        panel
    );
    let point = ui.center("two");
    dispatch(&mut ui, other, InputEvent::PointerCancel { id });
    dispatch(&mut ui, other, InputEvent::PointerUp { id, button, point });
    assert_eq!(ui.value("two"), &UiValue::Bool(false));
    assert!(ui.tree.pointer_capture_for_device(owner, id).is_some());
    dispatch(&mut ui, owner, InputEvent::PointerUp { id, button, point });
    assert_eq!(ui.value("two"), &UiValue::Bool(true));
}

#[test]
fn disabled_root_or_trigger_is_skipped_and_invalidates_pending_open() {
    for name in ["first", "first_trigger"] {
        let mut ui = Ui::new(&controlled_bar_source());
        let trigger = ui.node("first_trigger");
        assert!(ui.tree.set_focus_in(ui.root(), trigger));
        ui.key(KeyCode::Arrow(NavDirection::Up));
        let pending = ui.receipt("first", true);
        ui.tree
            .set_pseudo_state(ui.node(name), PseudoState::DISABLED, true);
        assert!(ui.acknowledge(pending, true, 1));
        assert!(!ui.open("first_panel"));
        let edit = ui.node("edit_trigger");
        assert!(ui.tree.set_focus_in(ui.root(), edit));
        ui.key(KeyCode::Arrow(NavDirection::Right));
        assert_eq!(ui.tree.focused(), Some(edit));
    }
}

#[test]
fn initial_focus_direction_skips_disabled_endpoints_after_a_rejected_open() {
    let source = controlled_bar_source().replace(
        "a11y_label: \"Recent\"",
        "disabled: true, a11y_label: \"Recent\"",
    );
    let mut ui = Ui::new(&source);
    let trigger = ui.node("first_trigger");
    assert!(ui.tree.set_focus_in(ui.root(), trigger));
    ui.key(KeyCode::Arrow(NavDirection::Up));
    let rejected = ui.receipt("first", true);
    assert!(ui.acknowledge(rejected, false, 1));
    ui.key(KeyCode::Arrow(NavDirection::Down));
    let open = ui.receipt("first", true);
    assert!(ui.acknowledge(open, true, 2));
    assert_eq!(ui.tree.focused(), Some(ui.node("check")));
    ui.key(KeyCode::Escape);
    let close = ui.receipt("first", false);
    assert!(ui.acknowledge(close, false, 3));
    assert_eq!(ui.tree.focused(), Some(trigger));
    ui.key(KeyCode::Arrow(NavDirection::Up));
    let open = ui.receipt("first", true);
    assert!(ui.acknowledge(open, true, 4));
    assert_eq!(ui.tree.focused(), Some(ui.node("check")));
}

#[test]
fn tab_continues_past_the_bar_when_the_invoker_is_disabled_during_close() {
    let mut ui = Ui::new(&controlled_bar_source());
    assert!(ui.tree.set_focus_in(ui.root(), ui.node("before")));
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    let open = ui.receipt("first", true);
    assert!(ui.acknowledge(open, true, 1));
    ui.key(KeyCode::Tab);
    let close = ui.receipt("first", false);
    ui.tree
        .set_pseudo_state(ui.node("first_trigger"), PseudoState::DISABLED, true);
    assert!(ui.acknowledge(close, false, 2));
    assert_eq!(ui.tree.focused(), Some(ui.node("after")));
}

#[test]
fn blur_cancels_a_pending_pointer_open_receipt() {
    let mut ui = Ui::new(&controlled_bar_source());
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    ui.dispatch(InputEvent::PointerDown {
        id,
        button,
        point: ui.center("first_trigger"),
    });
    let open = ui.receipt("first", true);
    ui.dispatch(InputEvent::WindowFocus(false));
    assert!(!ui.acknowledge(open, true, 1));
    assert!(ui.tree.pointer_capture(id).is_none());
    assert!(!ui.open("first_panel"));
}

#[test]
fn rejected_new_menubar_branch_does_not_restore_the_accepted_old_branch() {
    let source = SOURCE
        .replace(
            "menu &first(key: \"first\") @wire(headless::MenuBar::Entry) as export part entry {",
            "RequestedMenu &first(key: \"first\", open: first_open) @wire(headless::MenuBar::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)",
        )
        .replace(
            "menu &edit(key: \"edit\") @wire(headless::MenuBar::Entry) as export part entry {",
            "RequestedMenu &edit(key: \"edit\", open: edit_open ?? false) @wire(headless::MenuBar::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)",
        );
    let mut ui = Ui::new(&source);
    ui.set("edit_open", false);
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    let open = ui.receipt("first", true);
    assert!(ui.acknowledge(open, true, 1));
    ui.set("first_open", true);
    ui.pump(0);
    ui.key(KeyCode::Arrow(NavDirection::Left));
    let close = ui.receipt("first", false);
    assert!(ui.acknowledge(close, false, 2));
    ui.set("first_open", false);
    let rejected = ui.receipt("edit", true);
    assert!(ui.acknowledge(rejected, false, 1));
    for (name, path) in [("first", "first_open"), ("edit", "edit_open")] {
        let path = ui.store.path(path);
        assert_eq!(ui.store.get(path), Some(ui.value(name)));
        assert!(!ui.open(&format!("{name}_panel")));
    }
}

#[test]
fn menubar_typeahead_and_tab_repair_follow_nested_trigger_replacement() {
    let source = SOURCE
        .replace(
            r#"text &first_trigger(
                        "File",
                        hit: .opaque,
                        key: "first_trigger",
                        a11y_label: "File",
                        w: 88px,
                        h: 32px,
                    ) @wire(headless::Menu::Trigger) as export part trigger"#,
            r#"
if replace_trigger ?? false {
    button &replacement(value: "New File", key: "replacement", w: 88px, h: 32px) @wire(headless::Menu::Trigger) as export part trigger
}
else {
    text &first_trigger("File", hit: .opaque, key: "first_trigger", a11y_label: "File", w: 88px, h: 32px) @wire(headless::Menu::Trigger) as export part trigger
}
"#,
        )
        .replace(
            "menu &edit(key: \"edit\") @wire(headless::MenuBar::Entry) as export part entry {",
            r#"
            row(aria_hidden: true) {
                row &hidden_item(key: "hidden_item", a11y_label: "Hidden", w: 80px, h: 32px) @wire(headless::MenuBar::Entry) as export part entry
            }
            row &bare(key: "bare", a11y_label: "Search", w: 80px, h: 32px) @wire(headless::MenuBar::Item) as export part item
            row &bare_disabled(key: "bare_disabled", a11y_label: "View", disabled: true, w: 80px, h: 32px) @wire(headless::MenuBar::Entry) as export part entry
            menu &edit(key: "edit") @wire(headless::MenuBar::Entry) as export part entry {
    "#,
        );
    let mut ui = Ui::new(&source);
    ui.key(KeyCode::Tab);
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("first_trigger")));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(ui.node("bare")));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(ui.node("bare_disabled")));
    ui.key(KeyCode::Character("s".into()));
    assert_eq!(ui.tree.focused(), Some(ui.node("bare")));
    ui.pump(900);
    ui.key(KeyCode::Character("f".into()));
    assert_eq!(ui.tree.focused(), Some(ui.node("first_trigger")));
    let root = ui.root();
    assert!(ui.tree.set_focus_in(root, ui.node("before")));
    ui.set("replace_trigger", true);
    ui.pump(0);
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("replacement")));
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("after")));
}

#[test]
fn delayed_menubar_open_cannot_capture_a_finished_press() {
    let source = SOURCE.replace(
        "menu &first(key: \"first\") @wire(headless::MenuBar::Entry) as export part entry {",
        "RequestedMenu &first(key: \"first\", open: first_open) @wire(headless::MenuBar::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)",
    );
    for finish in [0, 1, 2] {
        let mut ui = Ui::new(&source);
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let point = ui.center("first_trigger");
        ui.dispatch(InputEvent::PointerDown { id, button, point });
        let receipt = ui.receipt("first", true);
        assert!(ui.tree.pointer_capture(id).is_some());
        ui.dispatch(match finish {
            0 => InputEvent::PointerUp { id, button, point },
            1 => InputEvent::PointerLeave { id },
            _ => InputEvent::PointerCancel { id },
        });
        assert!(ui.tree.pointer_capture(id).is_none());
        assert!(ui.acknowledge(receipt, true, 1));
        assert!(ui.open("first_panel"));
        assert!(ui.tree.pointer_capture(id).is_none());
        assert_eq!(ui.value("check"), &UiValue::Bool(false));
    }
}

#[test]
fn keyboard_uses_current_rtl_panel_and_tab_leaves_the_bar() {
    let mut ui = Ui::new(&SOURCE.replace(
        "col &surface(key: \"surface\"",
        "col &surface(key: \"surface\", direction: .rtl",
    ));
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    let second = ui.node("second_trigger");
    let check = ui.node("check");
    let second_semantics = ui.tree.semantic_node(second).unwrap();
    assert_eq!(second_semantics.role, SemanticsRole::MenuItem);
    assert_eq!(second_semantics.has_popup, Some(HasPopup::Menu));
    ui.key(KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(check));
    assert!(!ui.open("second_panel"));
    ui.key(KeyCode::Character("r".into()));
    assert_eq!(ui.tree.focused(), Some(second));
    ui.key(KeyCode::Space);
    assert!(!ui.open("second_panel"));
    ui.dispatch(InputEvent::TextCommit("e".into()));
    ui.key(KeyCode::Arrow(NavDirection::Left));
    ui.pump(0);
    assert!(ui.open("second_panel"));
    ui.key(KeyCode::Arrow(NavDirection::Left));
    ui.pump(0);
    assert!(ui.open("third_panel"));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert!(!ui.open("third_panel") && ui.open("second_panel"));
    ui.key(KeyCode::Tab);
    assert!(!ui.open("second_panel") && !ui.open("first_panel"));
    assert_eq!(ui.tree.focused(), Some(ui.node("after")));
}

#[test]
fn menubar_arrows_follow_the_bar_when_the_focused_trigger_is_ltr() {
    let source = SOURCE
        .replace("key: \"bar\"", "key: \"bar\", direction: .rtl")
        .replace(
            "key: \"first_trigger\"",
            "key: \"first_trigger\", direction: .ltr",
        )
        .replace(
            "        }\n        button &after",
            r#"
            menu_item(key: "last_entry", w: 88px, h: 32px) @wire(headless::MenuBar::Entry) as export part entry
        }
        button &after"#,
        );
    let mut ui = Ui::new(&source);
    let first = ui.node("first_trigger");
    assert!(ui.tree.set_focus_in(ui.root(), first));
    ui.key(KeyCode::Arrow(NavDirection::Left));
    assert_eq!(ui.tree.focused(), Some(ui.node("edit_trigger")));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(first));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(ui.node("last_entry")));
}

#[test]
fn tab_waits_for_menu_close_receipt_and_does_not_override_new_focus() {
    let source = SOURCE.replace(
        "menu &first(key: \"first\") @wire(headless::MenuBar::Entry) as export part entry {",
        "RequestedMenu &first(key: \"first\", open: first_open) @wire(headless::MenuBar::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)",
    ).replace(
        r#"row &disabled(
                            key: "disabled",
                            a11y_label: "Recent duplicates",
                            disabled: true,
                            w: 132px,
                            h: 32px,
                        ) @wire(headless::Menu::Item) as export part item"#,
        "button &inside_a(value: \"Internal A\", key: \"inside_a\", h: 18px)\n                        button &inside_b(value: \"Internal B\", key: \"inside_b\", h: 18px)",
    );
    for seat in [SeatId::PRIMARY, SeatId(2)] {
        for (backwards, override_focus, expected) in [
            (false, false, "after"),
            (true, false, "before"),
            (false, true, "before"),
        ] {
            let mut ui = Ui::new(&source);
            let root = ui.root();
            let before = ui.node("before");
            let device = InputDeviceId(42);
            ui.tree.set_pointer_device_seat(device, seat);
            let primary_move = (seat != SeatId::PRIMARY).then(|| {
                use fret_core::{FocusMode, NodeKind, NodeStyle};
                let other_surface = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
                let [initial, next] = std::array::from_fn(|_| {
                    ui.tree
                        .spawn_child(
                            other_surface,
                            NodeKind::Box,
                            NodeStyle::default().with(|style| {
                                style.focus_mode = FocusMode::All;
                            }),
                        )
                        .unwrap()
                });
                assert!(ui.tree.set_focus_in(other_surface, initial));
                (other_surface, next)
            });
            assert!(ui.tree.set_focus_for_seat(root, seat, before));
            ui.activate("first_trigger", seat).unwrap();
            let open = ui.receipt("first", true);
            assert!(ui.acknowledge(open, true, 1));
            let inside = ui.node(if backwards { "inside_b" } else { "inside_a" });
            assert!(ui.tree.set_focus_for_seat(root, seat, inside));
            assert_eq!(send_tab(&mut ui, device, backwards).seat, seat);
            let close = ui.receipt("first", false);
            assert!(ui.open("first_panel"));
            assert_eq!(ui.tree.focused_for_seat(seat), Some(inside));
            if override_focus {
                assert!(ui.tree.set_focus_for_seat(root, seat, ui.node("inside_b")));
            }
            if let Some((surface, next)) = primary_move {
                assert!(ui.tree.set_focus_in(surface, next));
            }
            let primary_revision = ui.tree.focus_revision_for_seat(SeatId::PRIMARY);
            assert!(ui.acknowledge(close, false, 2));
            assert!(!ui.open("first_panel"));
            assert_eq!(ui.tree.focused_for_seat(seat), Some(ui.node(expected)));
            if let Some((surface, next)) = primary_move {
                assert_eq!(ui.tree.focused(), Some(next));
                assert_eq!(ui.tree.focus_surface(SeatId::PRIMARY), Some(surface));
                assert_eq!(
                    ui.tree.focus_revision_for_seat(SeatId::PRIMARY),
                    primary_revision
                );
            }
        }
    }
}

#[test]
fn immediate_menu_tab_continues_from_the_invoker_on_the_requesting_seat() {
    let seat = SeatId(2);
    let device = InputDeviceId(42);
    for (backwards, destination) in [(false, "after"), (true, "before")] {
        let mut ui = Ui::new(SOURCE);
        let root = ui.root();
        let primary = ui.node("create");
        assert!(ui.tree.set_focus_in(root, primary));
        ui.tree.set_pointer_device_seat(device, seat);
        ui.activate("first_trigger", seat).unwrap();
        assert!(ui.open("first_panel"));
        let response = send_tab(&mut ui, device, backwards);
        assert!(response.consumed);
        assert_eq!(response.seat, seat);
        assert!(!ui.open("first_panel"));
        assert_eq!(ui.tree.focused_for_seat(seat), Some(ui.node(destination)));
        assert_eq!(ui.tree.focused(), Some(primary));
    }
}

fn alt_event(pressed: bool) -> InputEvent {
    let stroke = KeyStroke::logical(
        KeyCode::Modifier,
        Modifiers {
            alt: pressed,
            ..Default::default()
        },
    );
    if pressed {
        InputEvent::KeyDown {
            stroke,
            repeat: false,
        }
    } else {
        InputEvent::KeyUp { stroke }
    }
}

#[test]
fn alt_click_drag_and_focus_round_trip_cancel_menu_entry() {
    let source = SOURCE.replace("button &after", "text_input &after");
    for gesture in ["editor", "click", "drag", "focus"] {
        let mut ui = Ui::new(&source);
        let before = ui.node("before");
        let root = ui.root();
        assert!(ui.tree.set_focus_in(root, before));
        let point = ui.center("before");
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        if gesture == "drag" {
            ui.dispatch(InputEvent::PointerDown { id, button, point });
        }
        ui.dispatch(alt_event(true));
        match gesture {
            "editor" => click_at(&mut ui, "after", id, button),
            "click" => click_at(&mut ui, "before", id, button),
            "drag" => {
                ui.dispatch(InputEvent::PointerMove {
                    id,
                    point: ui.center("after"),
                    delta: [0.0, 80.0],
                });
                ui.dispatch(InputEvent::PointerUp { id, button, point });
            }
            _ => {
                assert!(ui.tree.set_focus_in(root, ui.node("after")));
                assert!(ui.tree.set_focus_in(root, before));
            }
        }
        let expected = if gesture == "editor" {
            ui.node("after")
        } else {
            before
        };
        assert_eq!(ui.tree.focused(), Some(expected));
        ui.dispatch(alt_event(false));
        assert_eq!(ui.tree.focused(), Some(expected), "{gesture}");
    }
}

#[test]
fn mouse_press_preserves_another_seats_alt_tap() {
    let mut ui = Ui::new(SOURCE);
    let root = ui.root();
    let before = ui.node("before");
    let seat = SeatId(2);
    let keyboard = InputDeviceId(41);
    ui.tree.set_pointer_device_seat(keyboard, seat);
    assert!(ui.tree.set_focus_for_seat(root, seat, before));
    let alt = |ui: &mut Ui, pressed| {
        ui.base.dispatch_for_pointer(
            &mut ui.tree,
            &mut ui.store,
            root,
            alt_event(pressed),
            Default::default(),
            (Some(keyboard), None),
        )
    };
    alt(&mut ui, true);
    click_at(&mut ui, "after", PointerId::Mouse, PointerButton::Primary);
    assert!(alt(&mut ui, false).consumed);
    assert_eq!(
        ui.tree.focused_for_seat(seat),
        Some(ui.node("first_trigger"))
    );
    assert_eq!(ui.tree.focused(), Some(ui.node("after")));
}

#[test]
fn menubar_f10_and_alt_publish_keyboard_focus_after_mouse_input() {
    for alt in [false, true] {
        let mut ui = Ui::new(SOURCE);
        click_at(&mut ui, "before", PointerId::Mouse, PointerButton::Primary);
        assert_eq!(ui.tree.active_input_device(), ActiveInputDevice::Mouse);
        let trigger = ui.node("first_trigger");
        assert!(
            !ui.tree
                .pseudo_state(trigger)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
        if alt {
            ui.dispatch(InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    KeyCode::Modifier,
                    Modifiers {
                        alt: true,
                        ..Default::default()
                    },
                ),
                repeat: false,
            });
            ui.dispatch(InputEvent::KeyUp {
                stroke: KeyStroke::logical(KeyCode::Modifier, Modifiers::default()),
            });
        } else {
            ui.key(KeyCode::Function(10));
        }
        assert_eq!(ui.tree.active_input_device(), ActiveInputDevice::Keyboard);
        assert_eq!(ui.tree.focused(), Some(trigger));
        assert!(
            ui.tree
                .pseudo_state(trigger)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
    }
}

fn send_tab(ui: &mut Ui, device: InputDeviceId, backwards: bool) -> fret_core::InputResponse {
    let root = ui.root();
    ui.base.dispatch_for_pointer(
        &mut ui.tree,
        &mut ui.store,
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Tab,
                Modifiers {
                    shift: backwards,
                    ..Default::default()
                },
            ),
            repeat: false,
        },
        Default::default(),
        (Some(device), None),
    )
}

#[test]
fn an_authored_f10_command_or_chord_wins_over_menubar_entry() {
    use fret_core::{ActionId, CommandDescriptor, KeyBinding, KeyChord, UiAction};

    for keys in [&[10][..], &[2, 10][..]] {
        let mut ui = Ui::new(SOURCE);
        let root = ui.root();
        let focus = ui.node("before");
        assert!(ui.tree.set_focus_in(root, focus));
        let action = ActionId(123);
        ui.tree
            .commands_mut()
            .register(CommandDescriptor::new(action, "F10 command"));
        let chord = KeyChord::new(
            keys.iter()
                .map(|&n| KeyStroke::logical(KeyCode::Function(n), Default::default()).into()),
        )
        .unwrap();
        assert!(
            ui.tree
                .install_keymap(root, vec![KeyBinding::new(chord, action)])
        );
        if keys.len() > 1 {
            ui.key(KeyCode::Function(2));
            assert_eq!(ui.tree.pending_key_chord().unwrap().seat(), SeatId::PRIMARY);
        }
        ui.key(KeyCode::Function(10));
        assert!(ui.tree.pending_key_chord().is_none());
        assert_eq!(ui.tree.focused(), Some(focus));
        assert!(!ui.open("first_panel"));
        assert!(
            matches!(ui.tree.pending_actions(), [UiAction::Trigger { action: actual, seat: SeatId::PRIMARY, .. }] if *actual == action)
        );
    }
}

#[test]
fn releasing_shift_on_another_keyboard_does_not_trigger_the_held_alt() {
    let mut ui = Ui::new(SOURCE);
    let root = ui.root();
    let before = ui.node("before");
    assert!(ui.tree.set_focus_in(root, before));
    let [alt_keyboard, shift_keyboard] = [InputDeviceId(41), InputDeviceId(42)];
    let send = |ui: &mut Ui, device, event| {
        ui.base.dispatch_for_pointer(
            &mut ui.tree,
            &mut ui.store,
            root,
            event,
            Default::default(),
            (Some(device), None),
        )
    };
    let modifier = |modifiers| KeyStroke::logical(KeyCode::Modifier, modifiers);
    send(
        &mut ui,
        shift_keyboard,
        InputEvent::KeyDown {
            stroke: modifier(Modifiers {
                shift: true,
                ..Default::default()
            }),
            repeat: false,
        },
    );
    send(
        &mut ui,
        alt_keyboard,
        InputEvent::KeyDown {
            stroke: modifier(Modifiers {
                alt: true,
                ..Default::default()
            }),
            repeat: false,
        },
    );
    send(
        &mut ui,
        shift_keyboard,
        InputEvent::KeyUp {
            stroke: modifier(Modifiers::default()),
        },
    );
    assert_eq!(ui.tree.focused(), Some(before));
    assert!(
        send(
            &mut ui,
            alt_keyboard,
            InputEvent::KeyUp {
                stroke: modifier(Modifiers::default())
            }
        )
        .consumed
    );
    assert_eq!(ui.tree.focused(), Some(ui.node("first_trigger")));
    assert_eq!(ui.tree.active_input_device(), ActiveInputDevice::Keyboard);
}

#[test]
fn menubar_drag_release_does_not_pick_up_a_filtered_item() {
    for split_dispatch in [false, true] {
        assert_filtered_drag_release(split_dispatch);
    }
}

fn assert_filtered_drag_release(split_dispatch: bool) {
    let source = SOURCE.replace(
        CHECK_ITEM,
        &format!("{CHECK_ITEM} {{\n                            row &check_child(key: \"check_child\", w: 40px, h: 24px)\n                        }}"),
    );
    let mut ui = Ui::new(&source);
    let root = ui.root();
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    ui.dispatch(InputEvent::PointerDown {
        id,
        button,
        point: ui.center("first_trigger"),
    });
    ui.pump(0);
    assert_eq!(
        ui.tree.pointer_capture(id).map(|capture| capture.target()),
        Some(ui.node("first_panel"))
    );
    let check = ui.node("check");
    let point = ui.center("check_child");
    ui.hover("check");
    let filter = |node, _| node != check;
    assert_eq!(
        ui.tree.hit_test_with(root, point, Some(&filter)),
        Some(ui.node("check_child"))
    );
    let event = InputEvent::PointerUp { id, button, point };
    let options = fret_core::input::DispatchOptions::default().with_hit_filter(&filter);
    if split_dispatch {
        let snapshot = ui.base.capture_input(&ui.tree, &event);
        assert!(
            ui.base
                .pre_dispatch(&mut ui.tree, &mut ui.store, root, &event, options, snapshot)
                .is_none()
        );
        let mut response = ui.base.dispatch_captured_input(
            &mut ui.tree,
            &ui.store,
            root,
            event.clone().into(),
            options,
            snapshot,
        );
        ui.base.route_host_input_with_context(
            &mut ui.tree,
            &mut ui.store,
            snapshot.context(root, options.hit_filter),
            &event,
            snapshot,
            &mut response,
        );
    } else {
        ui.base
            .dispatch(&mut ui.tree, &mut ui.store, root, event, options);
    }
    assert_eq!(ui.value("check"), &UiValue::Bool(false));
    assert!(ui.open("first_panel"));
    assert!(ui.tree.pointer_capture(id).is_none());
}

#[test]
fn bar_press_drag_and_context_relocation_never_activate_the_wrong_item() {
    let mut ui = Ui::new(SOURCE);
    let button = PointerButton::Primary;
    let id = PointerId::Mouse;
    ui.dispatch(InputEvent::PointerDown {
        id,
        button,
        point: ui.center("first_trigger"),
    });
    ui.pump(0);
    assert!(ui.open("first_panel"));
    assert_eq!(
        ui.tree.pointer_capture(id).map(|capture| capture.target()),
        Some(ui.node("first_panel"))
    );
    ui.hover("check");
    ui.dispatch(InputEvent::PointerUp {
        id,
        button,
        point: ui.center("check"),
    });
    assert_eq!(ui.value("check"), &UiValue::Bool(true));
    ui.key(KeyCode::Escape);
    let root = ui.root();
    let target = ui.node("context_trigger");
    let request =
        SemanticActionRequest::new(&ui.tree, target, SemanticsActions::SHOW_CONTEXT_MENU, None);
    assert!(
        ui.base
            .show_context_menu(&mut ui.tree, &mut ui.store, root, SeatId::PRIMARY, request)
    );
    ui.pump(0);
    for (offset, expected) in [(-30.0, -30.0), (32.0, -30.0), (-52.0, -52.0)] {
        let [x, y] = ui.center("context_trigger");
        let point = [x + offset, y];
        ui.dispatch(InputEvent::PointerDown {
            id,
            button: PointerButton::Secondary,
            point,
        });
        ui.dispatch(InputEvent::PointerUp {
            id,
            button: PointerButton::Secondary,
            point,
        });
        ui.pump(0);
        let layer = ui
            .tree
            .surface_layers(root)
            .find(|layer| layer.kind == LayerKind::Menu)
            .unwrap();
        assert_eq!(
            layer.placement_target,
            Some(PlacementTarget::Point([x + expected, y]))
        );
    }
}
