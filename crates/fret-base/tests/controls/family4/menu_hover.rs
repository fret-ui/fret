use super::helpers::{SOURCE, Ui};
use fret_base::BaseRuntime;
use fret_core::{
    InputEvent, KeyCode, Modifiers, NavDirection, PointerId, SeatId, layout::ViewportMetrics,
};
use fret_data::UiValue;

#[test]
fn pointer_leave_times_out_hover_submenus_and_preserves_keyboard_submenus() {
    for from_hover in [false, true] {
        let mut ui = Ui::new(SOURCE);
        ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
        ui.pump(0);
        if from_hover {
            ui.hover("second_trigger");
            ui.pump(200);
        } else {
            ui.key(KeyCode::Arrow(NavDirection::Right));
            ui.pump(0);
        }
        assert!(ui.open("second_panel"));
        ui.dispatch(InputEvent::PointerLeave {
            id: PointerId::Mouse,
        });
        ui.pump(75);
        assert!(ui.open("second_panel"));
        ui.hover("third_trigger");
        ui.pump(100);
        assert!(ui.open("second_panel"));
        ui.dispatch(InputEvent::PointerLeave {
            id: PointerId::Mouse,
        });
        ui.pump(200);
        assert_eq!(ui.open("second_panel"), !from_hover);
        assert!(ui.open("first_panel"));
    }
}

#[test]
fn controlled_submenu_siblings_share_the_parent_presentation_intent() {
    let source = SOURCE.replace("menu &second(key: \"second\") @wire(headless::Menu::Entry) as export part entry {", "RequestedMenu &second(key: \"second\", open: second_open) @wire(headless::Menu::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)")
        .replace("menu_item_checkbox &check(", r#"
            RequestedMenu &alternate(key: "alternate", open: edit_open ?? false) @wire(headless::Menu::Entry) as export part entry = entry {
                on open_change(open) => emit open_changed(open)
                row(key: "alternate_trigger", w: 132px, h: 32px) @wire(headless::Menu::Trigger) as export part trigger
                row(key: "alternate_panel", w: 132px, h: 32px) @wire(headless::Menu::Content) as export part content
            }
            menu_item_checkbox &check("#);
    let mut ui = Ui::new(&source);
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    ui.activate("second_trigger", SeatId::PRIMARY).unwrap();
    let earlier = ui.receipt("second", true);
    ui.activate("alternate_trigger", SeatId::PRIMARY).unwrap();
    let latest = ui.receipt("alternate", true);
    assert!(ui.acknowledge(latest, true, 1));
    assert!(!ui.acknowledge(earlier, true, 1));
    assert!(ui.open("alternate_panel") && !ui.open("second_panel"));
    ui.hover("second_trigger");
    ui.pump(200);
    let close = ui.receipt("alternate", false);
    assert!(ui.acknowledge(close, true, 2));
    assert!(ui.open("alternate_panel") && !ui.open("second_panel"));
    assert!(ui.take_receipt("second", true).is_none());
}

#[test]
fn filtered_submenu_hover_cannot_open_on_a_timer_or_a_late_receipt() {
    let source = SOURCE.replace("menu &second(key: \"second\") @wire(headless::Menu::Entry) as export part entry {", "RequestedMenu &second(key: \"second\", open: second_open) @wire(headless::Menu::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)");
    let mut ui = Ui::new(&source);
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    let surface = ui.root();
    let trigger = ui.node("second_trigger");
    let event = InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: ui.center("second_trigger"),
        delta: [0.0; 2],
    };
    let filter = |node, _| node != trigger;
    let options = fret_core::input::DispatchOptions::default().with_hit_filter(&filter);
    ui.base
        .dispatch(&mut ui.tree, &mut ui.store, surface, event.clone(), options);
    ui.pump(200);
    assert!(ui.take_receipt("second", true).is_none());
    ui.dispatch(event.clone());
    ui.pump(200);
    let pending = ui.receipt("second", true);
    ui.base
        .dispatch(&mut ui.tree, &mut ui.store, surface, event, options);
    assert!(!ui.acknowledge(pending, true, 1));
    assert!(!ui.open("second_panel"));
}

const SCROLLING_MENU: &str = r#"
@fret(1)
export component Main() {
    row {
        menu {
            row(key: "trigger", w: 120px, h: 32px) @wire(headless::Menu::Trigger) as export part trigger
            row(key: "panel", w: 120px, h: 65px) @wire(headless::Menu::Content) as export part content {
                scroll_view(key: "scroller", w: 120px, h: 65px, axis: .y) {
                    col(w: 120px, h: 128px) {
                        menu_item(key: "one", w: 120px, h: 32px) @wire(headless::Menu::Entry) as export part entry
                        menu_item(key: "two", w: 120px, h: 32px) @wire(headless::Menu::Entry) as export part entry
                        menu_item(key: "three", w: 120px, h: 32px) @wire(headless::Menu::Entry) as export part entry
                        menu_item(key: "four", w: 120px, h: 32px) @wire(headless::Menu::Entry) as export part entry
                    }
                }
            }
        }
    }
}
"#;

#[test]
fn stationary_scroll_reconciles_mouse_highlight_without_claiming_keyboard_focus() {
    let mut ui = Ui::new(SCROLLING_MENU);
    ui.activate("trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    ui.hover("one");
    assert_eq!(ui.tree.focused(), Some(ui.node("one")));
    let point = ui.center("one");
    assert_eq!(
        ui.tree.pointer_hit_in(ui.root(), PointerId::Mouse),
        Some(ui.node("one"))
    );
    let wheel = |delta| InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [0.0, delta],
        modifiers: Modifiers::default(),
    };
    ui.dispatch(wheel(32.0));
    ui.pump(450);
    assert_eq!(ui.tree.scroll_offset(ui.node("scroller")), [0.0, 32.0]);
    assert_eq!(
        ui.tree.pointer_hit_in(ui.root(), PointerId::Mouse),
        Some(ui.node("two"))
    );
    assert_eq!(ui.tree.focused(), Some(ui.node("two")));
    ui.key(KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(ui.node("three")));
    ui.dispatch(wheel(-32.0));
    ui.pump(450);
    assert_eq!(ui.tree.focused(), Some(ui.node("three")));
}

#[test]
fn final_hover_retargets_pointer_focus_on_an_additional_menu_controller() {
    use fret_base::UiSurfaceRuntime;
    use fret_data::frame::{SurfaceFrame, SurfaceFrameInput};

    let mut ui = Ui::new(SCROLLING_MENU);
    ui.activate("trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    ui.hover("one");
    let (one, two, scroller) = (ui.node("one"), ui.node("two"), ui.node("scroller"));
    let root = ui.root();
    let pointer = PointerId::Mouse;
    assert_eq!(ui.tree.focused(), Some(one));
    assert_eq!(ui.tree.pointer_hit_in(root, pointer), Some(one));

    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([760.0, 510.0]), 1.0, 0.0);
    let mut primary = BaseRuntime::default();
    UiSurfaceRuntime::new(
        SurfaceFrame {
            tree: &mut ui.tree,
            store: &mut ui.store,
            text: &mut ui.text,
            paint_cache: &mut Default::default(),
            draw_list: &mut Default::default(),
        },
        &mut primary,
    )
    .layout_for_input_with_feedback(
        input,
        &mut (&mut ui.mount, &mut ui.base),
        |_, input, tree, text| {
            input.layout(tree, text);
            let _ = tree.set_scroll_offset(scroller, [0.0, 32.0]);
            assert_eq!(tree.scroll_offset(scroller), [0.0, 32.0]);
            assert_eq!(tree.pointer_hit_in(root, pointer), Some(one));
        },
        |(mount, controls), runtime| {
            let effects = runtime.publish_with_controller_mount([], (mount, controls))?;
            assert_eq!(effects.id().0, 0);
            Ok::<_, fret_data::BlueprintError>(())
        },
    )
    .unwrap();
    assert_eq!(ui.tree.pointer_hit_in(root, pointer), Some(two));
    assert_eq!(ui.tree.focused(), Some(two));
}

#[test]
fn mouse_hover_opens_three_levels_and_wheel_still_scrolls_the_deep_panel() {
    let mut ui = Ui::new(SOURCE);
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    for (trigger, panel) in [
        ("second_trigger", "second_panel"),
        ("third_trigger", "third_panel"),
    ] {
        ui.hover(trigger);
        ui.pump(100);
        assert!(!ui.open(panel));
        ui.pump(100);
        assert!(ui.open(panel), "{panel}");
    }
    ui.hover("leaf");
    for panel in ["first_panel", "second_panel"] {
        assert!(ui.tree.layers().active_descendant_lock(ui.node(panel)));
    }
    let scroll = ui.node("scroll");
    ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: ui.center("leaf"),
        delta: [0.0, 42.0],
        modifiers: Modifiers::default(),
    });
    ui.pump(450);
    assert_ne!(ui.tree.scroll_offset(scroll), [0.0; 2]);
    assert!(ui.open("first_panel") && ui.open("second_panel") && ui.open("third_panel"));
    ui.key(KeyCode::Escape);
    assert!(ui.open("second_panel") && !ui.open("third_panel"));
    assert_eq!(ui.tree.focused(), Some(ui.node("third_trigger")));
}

#[test]
fn hovering_parent_siblings_closes_export_without_activating_them() {
    let source = SOURCE
        .replace(
            "key: \"first_panel\", w: 132px, h: 100px",
            "key: \"first_panel\", w: 132px, h: 160px",
        )
        .replace(
            "menu_item_checkbox &check(",
            r#"
                    menu_item &plain_sibling(key: "plain_sibling", a11y_label: "Preview", w: 132px, h: 32px) @wire(headless::Menu::Entry) as export part entry {
                        on select => emit select_leaf()
                    }
                    menu_item_radio &radio_sibling(key: "radio_sibling", a11y_label: "Vector", w: 132px, h: 32px) @wire(headless::Menu::Entry) as export part entry
                    menu_item_checkbox &check("#,
        )
        .replace("Remember files", "Include grid")
        .replace("Recent duplicates", "Unavailable")
        .replace("Recent\"", "Export\"")
        .replace("Projects\"", "PNG\"");
    for target in ["check", "plain_sibling", "radio_sibling", "disabled"] {
        let mut ui = Ui::new(&source);
        let panel = ui.node("second_panel");
        assert_eq!(ui.tree.state_attr(panel, "data-state"), Some("closed"));
        for key in ["first_trigger", "second_trigger"] {
            ui.activate(key, SeatId::PRIMARY).unwrap();
            ui.pump(0);
        }
        assert_eq!(ui.tree.state_attr(panel, "data-state"), Some("open"));
        assert_eq!(ui.tree.focused(), Some(ui.node("third_trigger")));
        assert!(
            ui.tree
                .layers()
                .active_descendant_lock(ui.node("first_panel"))
        );
        drop(ui.store.publish_frame(&mut ui.tree, []).unwrap());
        ui.hover(target);
        ui.pump(200);
        assert!(ui.open("first_panel"));
        assert!(!ui.open("second_panel"), "{target}");
        assert_eq!(ui.tree.state_attr(panel, "data-state"), Some("closed"));
        assert_eq!(ui.tree.focused(), Some(ui.node(target)), "{target}");
        assert_eq!(ui.value("check"), &UiValue::Bool(false));
        assert_eq!(ui.value("radio_sibling"), &UiValue::Bool(false));
        assert!(
            ui.store
                .publish_frame(&mut ui.tree, [])
                .unwrap()
                .actions()
                .is_empty()
        );
        if target == "check" {
            ui.key(KeyCode::Space);
            assert_eq!(ui.value("check"), &UiValue::Bool(true));
            assert!(ui.open("first_panel"));
        }
        ui.activate("second_trigger", SeatId::PRIMARY).unwrap();
        ui.pump(0);
        assert_eq!(ui.tree.state_attr(panel, "data-state"), Some("open"));
    }
}

#[test]
fn diagonal_travel_to_export_keeps_the_submenu_open() {
    let source = SOURCE.replace(
        "a11y_label: \"Recent\",\n                                w: 132px",
        "a11y_label: \"Export\",\n                                w: 80px",
    );
    let mut ui = Ui::new(&source);
    for trigger in ["first_trigger", "second_trigger"] {
        ui.activate(trigger, SeatId::PRIMARY).unwrap();
        ui.pump(0);
    }
    let anchor = ui.node("second_trigger");
    let panel = ui.node("second_panel");
    let start = ui.tree.visual_bounds(anchor).unwrap();
    let child = ui.tree.visual_bounds(panel).unwrap();
    let from = [start.x + start.width - 8.0, start.y + start.height - 2.0];
    let across = [child.x - 0.5, start.y + start.height + 2.0];
    assert_eq!(ui.tree.hit_test(ui.root(), across), Some(ui.node("check")));
    for point in [from, across] {
        ui.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point,
            delta: [0.0; 2],
        });
    }
    assert!(ui.tree.pointer_hovers(PointerId::Mouse, anchor));
    ui.pump(200);
    assert!(ui.open("second_panel"));
    ui.hover("third_trigger");
    assert!(ui.open("second_panel"));
    assert_eq!(ui.value("check"), &UiValue::Bool(false));
}

#[test]
fn keyboard_focus_transfer_survives_pointer_rest_expiration() {
    let source = SOURCE.replace(
        "a11y_label: \"Recent\",\n                                w: 132px",
        "a11y_label: \"Export\",\n                                w: 80px",
    );
    let mut ui = Ui::new(&source);
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    ui.hover("second_trigger");
    ui.pump(200);
    let root = ui.root();
    let anchor = ui.node("second_trigger");
    let submenu = ui.node("second_panel");
    let opening = ui.tree.opening_id(submenu).unwrap();
    let trigger = ui.tree.visual_bounds(anchor).unwrap();
    let popup = ui.tree.visual_bounds(submenu).unwrap();
    let from = [
        trigger.x + trigger.width - 8.0,
        trigger.y + trigger.height - 2.0,
    ];
    let across = [popup.x - 0.5, trigger.y + trigger.height + 2.0];
    assert_eq!(ui.tree.hit_test(root, across), Some(ui.node("check")));
    for point in [from, across] {
        ui.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point,
            delta: [0.0; 2],
        });
    }
    let contact = (fret_core::InputDeviceId::DEFAULT, PointerId::Mouse);
    assert!(ui.tree.floating_hover_held(opening, contact));
    assert_eq!(ui.tree.focused(), Some(ui.node("third_trigger")));
    ui.key(KeyCode::Arrow(NavDirection::Down));
    let focused = ui.tree.focused().unwrap();
    assert_eq!(focused, ui.node("other"));
    assert!(ui.tree.opening_contains(opening, focused));
    ui.pump(400);
    ui.pump(400);
    assert!(!ui.tree.floating_hover_held(opening, contact));
    assert_eq!(ui.tree.opening_id(submenu), Some(opening));
    assert_eq!(ui.tree.focused(), Some(focused));
}

#[test]
fn arrow_navigation_takes_over_all_hover_opened_menu_ancestors() {
    deep_hover_branch_survives_keyboard_takeover(crate::common::key_down(KeyCode::Arrow(
        NavDirection::Down,
    )));
}

#[test]
fn typeahead_takes_over_all_hover_opened_menu_ancestors() {
    deep_hover_branch_survives_keyboard_takeover(InputEvent::TextCommit("Open a".into()));
}

fn deep_hover_branch_survives_keyboard_takeover(event: InputEvent) {
    let mut ui = Ui::new(SOURCE);
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    for (trigger, panel) in [
        ("second_trigger", "second_panel"),
        ("third_trigger", "third_panel"),
    ] {
        ui.hover(trigger);
        ui.pump(200);
        assert!(ui.open(panel), "{panel}");
    }
    ui.hover("leaf");
    assert_eq!(ui.tree.focused(), Some(ui.node("leaf")));
    let panels = ["first_panel", "second_panel", "third_panel"].map(|key| ui.node(key));
    let openings = panels.map(|panel| ui.tree.opening_id(panel).unwrap());

    ui.dispatch(event);
    let focused = Some(ui.node("plain"));
    assert_eq!(ui.tree.focused(), focused);
    ui.dispatch(InputEvent::PointerLeave {
        id: PointerId::Mouse,
    });
    ui.pump(400);
    ui.pump(400);
    assert_eq!(
        panels.map(|panel| ui.tree.opening_id(panel)),
        openings.map(Some)
    );
    assert_eq!(ui.tree.focused(), focused);
}

#[test]
fn hover_close_respects_the_controlled_receipt_and_current_pointer() {
    let source = SOURCE.replace(
        "menu &second(key: \"second\") @wire(headless::Menu::Entry) as export part entry {",
        "RequestedMenu &second(key: \"second\", open: second_open) @wire(headless::Menu::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)",
    );
    for (veto, leave) in [(true, false), (false, false), (false, true)] {
        let mut ui = Ui::new(&source);
        ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
        ui.pump(0);
        ui.activate("second_trigger", SeatId::PRIMARY).unwrap();
        let open = ui.receipt("second", true);
        assert!(ui.acknowledge(open, true, 1));
        ui.set("second_open", true);
        ui.pump(0);
        ui.hover("check");
        ui.pump(200);
        let close = ui.receipt("second", false);
        assert!(ui.open("second_panel"));
        assert_eq!(ui.tree.focused(), Some(ui.node("third_trigger")));
        if leave {
            ui.dispatch(InputEvent::PointerLeave {
                id: PointerId::Mouse,
            });
        }
        assert!(ui.acknowledge(close, veto, 2));
        assert!(ui.open("first_panel"));
        assert_eq!(ui.open("second_panel"), veto);
        let focused = if veto {
            "third_trigger"
        } else if leave {
            "second_trigger"
        } else {
            "check"
        };
        assert_eq!(ui.tree.focused(), Some(ui.node(focused)));
        assert_eq!(ui.value("check"), &UiValue::Bool(false));
    }
}

#[test]
fn sibling_hover_switches_a_locked_third_level() {
    let mut ui = Ui::new(&SOURCE.replace(
        "row &other(key: \"other\", a11y_label: \"Old\", h: 32px) @wire(headless::Menu::Item) as export part item",
        r#"
menu &sibling(key: "sibling") @wire(headless::Menu::Entry) as export part entry {
    row &sibling_trigger(key: "sibling_trigger", a11y_label: "Archive", w: 132px, h: 32px) @wire(headless::Menu::Trigger) as export part trigger
    row &sibling_panel(key: "sibling_panel", w: 132px, h: 32px) @wire(headless::Menu::Content) as export part content {
        menu_item(a11y_label: "Browse", w: 132px, h: 32px) @wire(headless::Menu::Entry) as export part entry
    }
}
"#,
    ));
    for name in ["first", "second", "third"] {
        ui.activate(&format!("{name}_trigger"), SeatId::PRIMARY)
            .unwrap();
        ui.pump(0);
    }
    ui.hover("leaf");
    assert!(
        ui.tree
            .layers()
            .active_descendant_lock(ui.node("second_panel"))
    );
    assert_eq!(
        ui.tree.hit_test(ui.root(), ui.center("sibling_trigger")),
        Some(ui.node("sibling_trigger"))
    );
    ui.hover("sibling_trigger");
    ui.pump(200);
    assert!(!ui.open("third_panel"));
    assert!(ui.open("sibling_panel"));
}

#[test]
fn controlled_hover_receipt_after_pointer_exit_cannot_open_or_take_focus() {
    let mut ui = Ui::new(&SOURCE.replace(
        "menu &third(key: \"third\") @wire(headless::Menu::Entry) as export part entry {",
        "RequestedMenu &third(key: \"third\", open: third_open) @wire(headless::Menu::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)",
    ));
    for name in ["first", "second"] {
        ui.activate(&format!("{name}_trigger"), SeatId::PRIMARY)
            .unwrap();
        ui.pump(0);
    }
    ui.hover("third_trigger");
    ui.pump(200);
    let key = ui.receipt("third", true);
    ui.dispatch(InputEvent::PointerLeave {
        id: PointerId::Mouse,
    });
    let focus = ui.tree.focused();
    assert!(!ui.acknowledge(key, true, 1));
    assert_eq!(ui.tree.focused(), focus);
    assert!(!ui.open("third_panel"));
    assert_eq!(ui.value("third"), &UiValue::Bool(false));
}
