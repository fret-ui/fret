use super::helpers::{SOURCE, Ui, click_at};
use fret_core::{
    ChangeReason, ChangeSource, EditMode, EditPhase, InputEvent, KeyCode, NavDirection,
    PointerButton, PointerId, SeatId, UiAction, behaviors::PlacementTarget, layout::LayoutPass,
    layout::ViewportMetrics,
};
use fret_data::UiValue;

fn standalone_menu_source() -> String {
    SOURCE
        .replace("menu_bar &bar", "row &bar")
        .replace(
            "menu &first(key: \"first\") @wire(headless::MenuBar::Entry) as export part entry",
            "menu &first(key: \"first\")",
        )
        .replace(
            "menu &edit(key: \"edit\") @wire(headless::MenuBar::Entry) as export part entry",
            "menu &edit(key: \"edit\")",
        )
}

#[test]
fn standalone_menu_trigger_requests_one_trigger_toggle_close() {
    let source = standalone_menu_source().replace(
        "menu &first(key: \"first\")",
        "menu &first(key: \"first\", open <=> first_open)",
    );
    let mut ui = Ui::new(&source);
    ui.set("first_open", true);
    ui.pump(0);
    assert!(ui.open("first_panel"));

    click_at(
        &mut ui,
        "first_trigger",
        PointerId::Mouse,
        PointerButton::Primary,
    );
    let path = ui.store.path("first_open");
    let actions = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let commits: Vec<_> = actions
        .iter()
        .filter(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    ..
                }
            )
        })
        .collect();
    assert!(
        matches!(
            commits.as_slice(),
            [UiAction::SetPath {
                path: actual,
                mode: EditMode::Absolute(UiValue::Bool(false)),
                reason: ChangeReason::TriggerToggle,
                source_kind: ChangeSource::Mouse,
                ..
            }] if *actual == path
        ),
        "{actions:?}"
    );
    let close = ui.base.edit_key_for_action(commits[0]).unwrap();
    ui.set("first_open", false);
    assert!(ui.acknowledge(close, false, ui.store.revision(path).unwrap()));
    assert!(!ui.open("first_panel"));
    assert!(
        ui.store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );
}

#[test]
fn standalone_root_trigger_closes_the_entire_submenu_chain() {
    let mut ui = Ui::new(&standalone_menu_source());
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    click_at(&mut ui, "first_trigger", id, button);
    ui.pump(0);
    for trigger in ["second_trigger", "third_trigger"] {
        ui.activate(trigger, SeatId::PRIMARY).unwrap();
        ui.pump(0);
    }
    let panels = ["first_panel", "second_panel", "third_panel"];
    assert!(panels.iter().all(|panel| ui.open(panel)));

    click_at(&mut ui, "first_trigger", id, button);
    ui.pump(0);
    assert!(panels.iter().all(|panel| !ui.open(panel)));
}

#[test]
fn controlled_close_waits_for_all_three_receipts_and_rejects_a_stale_one() {
    let source = ["first", "second", "third"]
        .iter()
        .fold(SOURCE.to_owned(), |source, name| {
            let controller = if *name == "first" { "MenuBar" } else { "Menu" };
            source.replace(
                &format!("menu &{name}(key: \"{name}\") @wire(headless::{controller}::Entry) as export part entry {{"),
                &format!(
                    "RequestedMenu &{name}(key: \"{name}\", open: {name}_open) @wire(headless::{controller}::Entry) as export part entry = entry {{\n                    on open_change(open) => emit open_changed(open)"
                ),
            )
        });
    let mut ui = Ui::new(&source);
    for name in ["first", "second", "third"] {
        ui.activate(&format!("{name}_trigger"), SeatId::PRIMARY)
            .unwrap();
        let key = ui.receipt(name, true);
        assert!(ui.acknowledge(key, true, 1));
        ui.set(&format!("{name}_open"), true);
        ui.pump(0);
    }
    ui.activate("leaf", SeatId::PRIMARY).unwrap();
    let actions = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert_eq!(actions.iter().filter(|action| matches!(action, UiAction::Trigger { source, .. } if *source == ui.node("leaf"))).count(), 1);
    let closing = actions
        .iter()
        .find_map(|action| ui.base.edit_key_for_action(action))
        .unwrap();
    assert!(ui.acknowledge(closing, false, 2));
    ui.set("third_open", false);
    ui.pump(0);
    let rejected = ui.receipt("second", false);
    assert!(ui.acknowledge(rejected, true, 2));
    assert!(!ui.acknowledge(rejected, false, 3));
    for (name, open) in [("first", true), ("second", true), ("third", false)] {
        assert_eq!(ui.open(&format!("{name}_panel")), open);
        let path = ui.store.path(&format!("{name}_open"));
        assert_eq!(ui.store.get(path), Some(ui.value(name)));
    }
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    for (name, revision) in [("second", 3), ("first", 2)] {
        let key = ui.receipt(name, false);
        assert!(ui.acknowledge(key, false, revision));
    }
    for name in ["first", "second", "third"] {
        assert!(!ui.open(&format!("{name}_panel")));
        assert_eq!(ui.value(name), &UiValue::Bool(false));
    }
}

#[test]
fn programmatic_parent_close_retires_children_and_invalidates_old_open_requests() {
    for pending in [false, true] {
        let mut source = SOURCE.replace(
            "menu &second(key: \"second\") @wire(headless::Menu::Entry) as export part entry {",
            "menu &second(key: \"second\", open: second_open) @wire(headless::Menu::Entry) as export part entry {",
        );
        if pending {
            source = source.replace(
                "menu &third(key: \"third\") @wire(headless::Menu::Entry) as export part entry {",
                "RequestedMenu &third(key: \"third\", open: third_open) @wire(headless::Menu::Entry) as export part entry = entry {\n                    on open_change(open) => emit open_changed(open)",
            );
        }
        let mut ui = Ui::new(&source);
        ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
        ui.set("second_open", true);
        ui.pump(0);
        ui.activate("third_trigger", SeatId::PRIMARY).unwrap();
        let old_request = if pending {
            Some(ui.receipt("third", true))
        } else {
            None
        };
        ui.pump(0);
        assert_eq!(ui.open("third_panel"), !pending);
        ui.set("second_open", false);
        ui.pump(0);
        assert!(!ui.open("third_panel"));
        assert_eq!(ui.value("third"), &UiValue::Bool(false));
        ui.set("second_open", true);
        ui.pump(0);
        assert!(ui.open("second_panel"));
        if let Some(old_request) = old_request {
            assert!(!ui.acknowledge(old_request, true, 10));
        }
        assert!(!ui.open("third_panel"));
        assert_eq!(ui.value("third"), &UiValue::Bool(false));
    }
}

#[test]
fn submenu_arrows_follow_the_owning_panel_when_a_focused_item_overrides_direction() {
    for (overridden, closing_arrow) in [
        ("second_trigger", NavDirection::Left),
        ("other", NavDirection::Right),
    ] {
        let source = SOURCE
            .replace("key: \"bar\"", "key: \"bar\", direction: .rtl")
            .replace(
                &format!("key: \"{overridden}\""),
                &format!("key: \"{overridden}\", direction: .ltr"),
            );
        let mut ui = Ui::new(&source);
        ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
        ui.pump(0);
        assert_eq!(ui.tree.focused(), Some(ui.node("second_trigger")));
        ui.key(KeyCode::Arrow(NavDirection::Left));
        assert!(ui.open("second_panel"));
        assert!(ui.tree.set_focus_in(ui.root(), ui.node("other")));
        ui.key(KeyCode::Arrow(closing_arrow));
        assert!(!ui.open("second_panel"));
        assert!(ui.open("first_panel"));
    }
}

#[test]
fn an_open_top_level_menu_resyncs_its_direction_and_placement_in_place() {
    use fret_core::layout::LayoutDirection;

    let source = SOURCE
        .replace("@fret(1)", "@fret(1)\nextern rtl: Bool?")
        .replace("key: \"surface\"", "key: \"surface\", pad_start: 200px")
        .replace(
            "key: \"first_trigger\",",
            "key: \"first_trigger\", direction: (rtl ?? false) ? .rtl : .ltr,",
        );
    let mut ui = Ui::new(&source);
    let opener = ui.node("first_trigger");
    let panel = ui.node("first_panel");
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    let opening = ui.tree.layer_open_generation(panel).unwrap();
    let focus = ui.tree.focused().unwrap();
    assert_eq!(
        ui.tree.style(panel).unwrap().direction,
        LayoutDirection::Ltr
    );
    ui.set("rtl", true);
    ui.pump(0);
    ui.pump(0);
    assert_eq!(ui.tree.layer_open_generation(panel), Some(opening));
    assert_eq!(ui.tree.focused(), Some(focus));
    assert_eq!(
        ui.tree.style(panel).unwrap().direction,
        LayoutDirection::Rtl
    );
    let [anchor, popup] = [opener, panel].map(|node| ui.tree.visual_bounds(node).unwrap());
    assert_eq!(popup.x + popup.width, anchor.x + anchor.width);
}

#[test]
fn a_menu_dismisses_when_its_anchor_leaves_the_viewport() {
    let mut ui = Ui::new(
        r#"
@fret(1)
export component Main() {
    col(w: 100%, h: 100%) {
        row(h: 130px)
        menu(key: "menu", default_open: true, h: 30px) {
            row(w: 100px, h: 30px) @wire(headless::Menu::Trigger) as export part trigger
            row(key: "panel", w: 100px, h: 30px) @wire(headless::Menu::Content) as export part content {
                row(h: 30px, a11y_label: "Item") @wire(headless::Menu::Item) as export part item
            }
        }
    }
}
"#,
    );
    assert!(ui.open("panel"));
    for height in [100.0, 510.0] {
        ui.tree.layout(
            LayoutPass::new(ViewportMetrics::new([760.0, height])).with_text(&mut ui.text, 1.0),
        );
        ui.base.sync_layout(&mut ui.tree);
        assert!(!ui.open("panel"));
        assert_eq!(ui.value("menu"), &UiValue::Bool(false));
    }
}

#[test]
fn standalone_menu_drag_selects_but_an_immediate_release_keeps_it_open() {
    let source = r#"
@fret(1)
export component Main() {
    row(w: 760px, h: 510px) {
        menu(key: "menu") {
            row(key: "trigger", w: 100px, h: 30px) @wire(headless::Menu::Trigger) as export part trigger
            row(key: "panel", w: 100px, h: 30px) @wire(headless::Menu::Content) as export part content {
                menu_item_checkbox(
                    key: "item",
                    w: 100px,
                    h: 30px,
                    a11y_label: "Checked",
                ) @wire(headless::Menu::Entry) as export part entry
            }
        }
    }
}
"#;
    for (drag, return_to_origin, elapsed, selected) in [
        (false, false, 50, false),
        (false, false, 200, false),
        (true, false, 50, true),
        (false, true, 50, true),
    ] {
        let mut ui = Ui::new(source);
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let point = ui.center("trigger");
        ui.dispatch(InputEvent::PointerDown { id, button, point });
        ui.pump(0);
        assert!(ui.open("panel"));
        let point = if drag {
            ui.hover("item");
            ui.center("item")
        } else {
            // Reposition the opening under the pointer, as can happen on a placement flip.
            let surface = ui.root();
            let mut layer = ui.tree.surface_layers(surface).next().unwrap();
            layer.placement_target = Some(PlacementTarget::Point([point[0] - 8.0, point[1] - 8.0]));
            layer.placement.as_mut().unwrap().gap = 0.0;
            assert!(ui.tree.update_open_layer(surface, layer).is_ok());
            point
        };
        if return_to_origin {
            for at in [[point[0] + 120.0, point[1]], point] {
                ui.dispatch(InputEvent::PointerMove {
                    id,
                    point: at,
                    delta: [0.0; 2],
                });
            }
        }
        ui.pump(elapsed);
        assert_eq!(ui.tree.hit_test(ui.root(), point), Some(ui.node("item")));
        ui.dispatch(InputEvent::PointerUp { id, button, point });
        assert_eq!(ui.value("item"), &UiValue::Bool(selected));
        assert!(ui.open("panel"));
    }
}

#[test]
fn outside_mouse_gesture_requires_both_endpoints_to_be_outside_the_chain() {
    let mut ui = Ui::new(SOURCE);
    for trigger in ["first_trigger", "second_trigger", "third_trigger"] {
        ui.activate(trigger, SeatId::PRIMARY).unwrap();
        ui.pump(0);
    }
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let outside = [720.0, 480.0];
    ui.dispatch(InputEvent::PointerDown {
        id,
        point: outside,
        button,
    });
    assert!(ui.open("third_panel"));
    ui.dispatch(InputEvent::PointerUp {
        id,
        point: ui.center("leaf"),
        button,
    });
    assert!(ui.open("third_panel"));
    ui.dispatch(InputEvent::PointerDown {
        id,
        point: outside,
        button,
    });
    ui.dispatch(InputEvent::PointerUp {
        id,
        point: outside,
        button,
    });
    for panel in ["first_panel", "second_panel", "third_panel"] {
        assert!(!ui.open(panel), "{panel}");
    }
}
