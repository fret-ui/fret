use super::helpers::{SOURCE, Ui, click_at};
use fret_core::{
    ChangeReason, EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, Modifiers, PointerButton,
    PointerId, SeatId, UiAction, behaviors::DismissReason, behaviors::PlacementTarget,
    layout::LayoutPass, layout::ViewportMetrics, semantics::SemanticActionRequest,
    semantics::SemanticsActions, semantics::SemanticsRole,
};
use fret_data::UiValue;

#[test]
fn context_target_preserves_child_tab_stop_and_ignores_primary_activation() {
    let source = SOURCE.replace("a11y_label: \"Scene\",\n            ) @wire(headless::ContextMenu::Trigger) as export part trigger", "a11y_label: \"Scene\",\n            ) @wire(headless::ContextMenu::Trigger) as export part trigger {\n                button &child(key: \"child\", value: \"Child\", w: 100px, h: 45px)\n            }");
    let mut ui = Ui::new(&source);
    assert!(ui.tree.set_focus_in(ui.root(), ui.node("after")));
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("child")));
    let target = ui.node("context_trigger");
    assert_ne!(
        ui.tree.semantic_node(target).unwrap().role,
        SemanticsRole::Button
    );
    assert!(
        !ui.tree
            .semantic_node(target)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE)
    );
    for key in [KeyCode::Enter, KeyCode::Space] {
        ui.key(key);
        assert!(!ui.open("context_panel"));
    }
    for pointer in [PointerId::Mouse, PointerId::Touch(1)] {
        click_at(&mut ui, "child", pointer, PointerButton::Primary);
        assert!(!ui.open("context_panel"));
    }
    assert!(ui.tree.set_focus_in(ui.root(), ui.node("child")));
    ui.key(KeyCode::ContextMenu);
    assert!(ui.open("context_panel"));
    let panel = ui.tree.semantic_node(ui.node("context_panel")).unwrap();
    assert_eq!(panel.labelled_by, Some(target));
}

#[test]
fn context_trigger_relocates_on_secondary_click_and_dismisses_on_primary_click() {
    let mut ui = Ui::new(SOURCE);
    let [x, y] = ui.center("context_trigger");
    let first = [x + 90.0, y];
    let second = [x - 90.0, y];
    let id = PointerId::Mouse;
    for point in [first, second] {
        let button = PointerButton::Secondary;
        ui.dispatch(InputEvent::PointerDown { id, button, point });
        ui.dispatch(InputEvent::PointerUp { id, button, point });
        ui.pump(0);
        assert!(ui.open("context_panel"));
        let layer = ui.tree.surface_layers(ui.root()).next().unwrap();
        assert_eq!(layer.placement_target, Some(PlacementTarget::Point(point)));
    }

    assert!(
        ui.tree
            .visual_bounds(ui.node("context_trigger"))
            .unwrap()
            .contains(first[0], first[1])
    );
    assert!(
        !ui.tree
            .visual_bounds(ui.node("context_panel"))
            .unwrap()
            .contains(first[0], first[1])
    );
    let button = PointerButton::Primary;
    let point = first;
    ui.dispatch(InputEvent::PointerDown { id, button, point });
    assert!(ui.open("context_panel"));
    ui.dispatch(InputEvent::PointerUp { id, button, point });
    assert!(!ui.open("context_panel"));
    assert_eq!(ui.value("context"), &UiValue::Bool(false));
}

#[test]
fn anchor_only_context_menu_dismisses_without_activating_the_occluded_anchor() {
    let source = SOURCE
        .replace("context_menu &context(key: \"context\",", "context_menu &context(key: \"context\", open <=> first_open,")
        .replace(
            "action select_leaf()",
            "action anchor_click() = \"anchor_click\"\naction select_leaf()",
        )
        .replace(
            "a11y_label: \"Scene\",\n            ) @wire(headless::ContextMenu::Trigger) as export part trigger",
            "a11y_label: \"Scene\",\n            ) @wire(headless::ContextMenu::Trigger) as export part trigger { on click => emit anchor_click() }",
        );
    let mut ui = Ui::new(&source);
    let anchor = ui.node("context_trigger");
    assert!(ui.tree.set_focus_in(ui.root(), anchor));
    ui.set("first_open", true);
    ui.pump(0);
    assert!(ui.open("context_panel"));
    let menu = ui.tree.surface_layers(ui.root()).next().unwrap();
    assert_eq!(menu.anchor, Some(anchor));
    assert!(!menu.toggle_opener);
    assert!(!matches!(
        menu.placement_target,
        Some(PlacementTarget::Point(_))
    ));
    click_at(
        &mut ui,
        "context_trigger",
        PointerId::Mouse,
        PointerButton::Primary,
    );
    let actions = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let [
        UiAction::SetPath {
            phase: EditPhase::Begin,
            ..
        },
        action @ UiAction::SetPath {
            phase: EditPhase::Commit,
            reason: ChangeReason::OutsidePress,
            mode: EditMode::Absolute(UiValue::Bool(false)),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected only an outside dismissal, got {actions:?}");
    };
    let close = ui.base.edit_key_for_action(action).unwrap();
    let path = ui.store.path("first_open");
    ui.set("first_open", false);
    assert!(ui.acknowledge(close, false, ui.store.revision(path).unwrap()));
    assert!(!ui.open("context_panel"));
    assert!(
        ui.store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );
}

#[test]
fn read_only_context_menu_delegates_tab_and_shift_tab() {
    let source = SOURCE
        .replace(
            "action select_leaf()",
            "action dismiss_context() = \"dismiss_context\"\naction select_leaf()",
        )
        .replace("context_menu &context(key: \"context\",", "context_menu &context(key: \"context\", open: first_open,")
        .replace(
            "key: \"context_panel\", w: 110px, h: 32px) @wire(headless::ContextMenu::Content) as export part content {\n                row(a11y_label: \"Rename\", w: 110px, h: 32px) @wire(headless::ContextMenu::Entry) as export part entry\n            }",
            "key: \"context_panel\", w: 110px, h: 32px) @wire(headless::ContextMenu::Content) as export part content {\n                on dismiss => emit dismiss_context()\n                row(a11y_label: \"Rename\", w: 110px, h: 32px) @wire(headless::ContextMenu::Entry) as export part entry\n            }",
        );
    for shift in [false, true] {
        let mut ui = Ui::new(&source);
        ui.set("first_open", true);
        ui.pump(0);
        assert!(ui.open("context_panel"));
        let focused = ui.tree.focused();
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Tab,
                Modifiers {
                    shift,
                    ..Default::default()
                },
            ),
            repeat: false,
        });
        assert!(ui.open("context_panel"));
        assert_eq!(ui.tree.focused(), focused);
        let actions = ui
            .store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger { source, .. }] if *source == ui.node("context_panel"))
        );
    }
}

#[test]
fn a_submenu_outside_press_delegates_to_the_top_level_context_panel() {
    let mut ui = Ui::new(
        r#"
@fret(1)
extern first_open: Bool
action dismiss() = "dismiss"
export component Main() {
    row(w: 760px, h: 510px) {
        context_menu(open: first_open) {
            row(w: 100px, h: 30px) @wire(headless::ContextMenu::Trigger) as export part trigger
            row(key: "context_panel", w: 130px, h: 30px) @wire(headless::ContextMenu::Content) as export part content {
                on dismiss => emit dismiss()
                menu @wire(headless::ContextMenu::Entry) as export part entry {
                    row(key: "child_trigger", w: 130px, h: 30px) @wire(headless::Menu::Trigger) as export part trigger
                    row(key: "child_panel", w: 100px, h: 30px) @wire(headless::Menu::Content) as export part content
                }
            }
        }
    }
}
"#,
    );
    ui.set("first_open", true);
    ui.pump(0);
    assert!(ui.open("context_panel"));
    ui.activate("child_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    assert!(ui.open("child_panel"));
    let root = ui.root();
    let panel = ui.node("context_panel");
    let child = ui.node("child_panel");
    let point = [600.0, 400.0];
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    ui.dispatch(InputEvent::PointerDown { id, button, point });
    let event = InputEvent::PointerUp { id, button, point };
    let snapshot = ui.base.capture_input(&ui.tree, &event);
    let mut response = ui.tree.dispatch(root, event.clone(), Default::default());
    ui.base.route_host_input(
        &mut ui.tree,
        &mut ui.store,
        root,
        &event,
        snapshot,
        &mut response,
    );
    let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
    let [attempt] = attempts.as_slice() else {
        panic!("expected one dismissal receipt, got {attempts:?}");
    };
    assert_eq!(attempt.root, child);
    assert_eq!(attempt.reason, DismissReason::PointerDownOutside);
    assert!(
        ui.base
            .dismiss_attempt(&mut ui.tree, &mut ui.store, *attempt)
    );
    let actions = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(matches!(actions.as_slice(), [UiAction::Trigger { source, .. }] if *source == panel));
    ui.pump(0);
    assert!(ui.open("context_panel") && ui.open("child_panel"));
    ui.set("first_open", false);
    ui.pump(0);
    assert!(!ui.open("context_panel") && !ui.open("child_panel"));
}

#[test]
fn delegated_tab_resumes_from_the_invoker_only_if_focus_is_unchanged() {
    let source = r#"
@fret(1)
extern first_open: Bool
action dismiss() = "dismiss"
export component Main() {
    col(w: 760px, h: 510px) {
        button(key: "before", value: "Before", w: 80px, h: 32px)
        context_menu(open: first_open) {
            row(key: "invoker", focusable: true, w: 100px, h: 32px) @wire(headless::ContextMenu::Trigger) as export part trigger
            col(key: "panel", w: 130px, h: 80px) @wire(headless::ContextMenu::Content) as export part content {
                on dismiss => emit dismiss()
                button(key: "inside_a", value: "One", h: 32px)
                button(key: "inside_b", value: "Two", h: 32px)
            }
        }
        button(key: "after", value: "After", w: 80px, h: 32px)
    }
}
"#;
    for (backwards, override_focus, initial, expected) in [
        (false, false, "before", "after"),
        (true, false, "after", "before"),
        (false, true, "before", "before"),
    ] {
        let mut ui = Ui::new(source);
        let root = ui.root();
        assert!(ui.tree.set_focus_in(root, ui.node(initial)));
        ui.set("first_open", true);
        ui.pump(0);
        assert!(ui.open("panel"));
        let inside = ui.node("inside_a");
        assert!(ui.tree.set_focus_in(root, inside));
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Tab,
                Modifiers {
                    shift: backwards,
                    ..Default::default()
                },
            ),
            repeat: false,
        });
        assert_eq!(ui.tree.focused(), Some(inside));
        assert!(ui.open("panel"));
        let actions = ui
            .store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger { source, .. }] if *source == ui.node("panel"))
        );
        if override_focus {
            assert!(ui.tree.set_focus_in(root, ui.node("inside_b")));
            assert!(ui.tree.set_focus_in(root, inside));
        }
        ui.set("first_open", false);
        ui.pump(0);
        assert!(!ui.open("panel"));
        assert_eq!(ui.tree.focused(), Some(ui.node(expected)));
    }
}

#[test]
fn right_click_replaces_an_in_flight_context_switch_and_dismisses_on_blank_space() {
    let source = SOURCE.replace("context_menu &context(key: \"context\", w: 240px, h: 50px) {", "RequestedContext &context(open: first_open) {\n            on open_change(open) => emit open_changed(open)")
        .replace("if dial_visible {", r#"
            context_menu(h: 50px) {
                row(key: "b_zone", w: 200px, h: 50px) @wire(headless::ContextMenu::Trigger) as export part trigger
                row(key: "b_popup", w: 80px, h: 30px) @wire(headless::ContextMenu::Content) as export part content
            }
            context_menu(h: 50px) {
                row(key: "c_zone", w: 200px, h: 50px) @wire(headless::ContextMenu::Trigger) as export part trigger
                row(key: "c_popup", w: 80px, h: 30px) @wire(headless::ContextMenu::Content) as export part content
            }
            if dial_visible {"#);
    let mut ui = Ui::new(&source);
    let id = PointerId::Mouse;
    let button = PointerButton::Secondary;
    click_at(&mut ui, "context_trigger", id, button);
    let open = ui.receipt("context", true);
    assert!(ui.acknowledge(open, true, 1));
    click_at(&mut ui, "b_zone", id, button);
    let close = ui.receipt("context", false);
    click_at(&mut ui, "c_zone", id, button);
    assert!(ui.acknowledge(close, false, 2));
    assert!(ui.open("c_popup") && !ui.open("b_popup") && !ui.open("context_panel"));
    let point = [740.0, 450.0];
    ui.dispatch(InputEvent::PointerDown { id, button, point });
    assert!(!ui.open("c_popup"));
}

#[test]
fn context_keyboard_anchor_and_portaled_panel_use_the_invokers_rtl_direction() {
    let mut ui = Ui::new(&SOURCE.replace(
        "key: \"context_trigger\"",
        "key: \"context_trigger\", direction: .rtl",
    ));
    let root = ui.root();
    let trigger = ui.node("context_trigger");
    let bounds = ui.tree.visual_bounds(trigger).unwrap();
    assert!(ui.tree.set_focus_in(root, trigger));
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Function(10),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        ),
        repeat: false,
    });
    ui.pump(0);
    let panel = ui.node("context_panel");
    let layer = ui
        .tree
        .surface_layers(root)
        .find(|layer| layer.root == panel)
        .unwrap();
    assert_eq!(
        layer.placement_target,
        Some(PlacementTarget::Point([
            bounds.x + bounds.width,
            bounds.y + bounds.height
        ]))
    );
    assert_eq!(
        ui.tree.style(panel).unwrap().direction,
        fret_core::layout::LayoutDirection::Rtl
    );
    let positioned = ui.tree.visual_bounds(panel).unwrap();
    assert_eq!(positioned.x + positioned.width, bounds.x + bounds.width);
}

#[test]
fn context_menu_in_a_portal_uses_cores_visible_rtl_anchor() {
    let mut ui = Ui::new(
        r#"@fret(1)
export component Main() {
    col(w: 760px, h: 510px) {
        frame &plane(w: 180px, h: 130px)
            @portal_host(space: .local, clip: .panel, modal: .local)
        scroll_view(key: "scroll", w: 180px, h: 130px, axis: .y)
            @portal(to: &plane) {
            col(w: 180px, h: 240px) {
                row(h: 75px)
                context_menu {
                    row(key: "trigger", w: 80px, h: 40px, focusable: true, direction: .rtl)
                        @wire(headless::ContextMenu::Trigger) as export part trigger
                    row(key: "panel", w: 70px, h: 24px) @wire(headless::ContextMenu::Content) as export part content
                }
            }
        }
    }
}
"#,
    );
    let root = ui.root();
    let scroll = ui.node("scroll");
    let trigger = ui.node("trigger");
    assert!(ui.tree.set_focus_in(root, trigger));
    assert!(ui.tree.set_scroll_offset(scroll, [0.0, 95.0]));
    ui.pump(0);
    let full = ui.tree.visual_bounds(trigger).unwrap();
    let visible = ui.tree.overlay_anchor_bounds(root, trigger).unwrap();
    assert!(visible.height < full.height);
    let expected = [visible.x + visible.width, visible.y + visible.height];
    assert_eq!(
        ui.tree.resolve_context_anchor(root, trigger),
        Some(expected)
    );
    assert_eq!(ui.tree.focused(), Some(trigger));
    ui.key(KeyCode::ContextMenu);
    ui.pump(0);
    let panel = ui.node("panel");
    let opening = ui.tree.opening_id(panel).unwrap();
    assert_eq!(
        ui.tree
            .presentation_layer(opening)
            .unwrap()
            .placement_target,
        Some(PlacementTarget::Point(expected))
    );

    ui.key(KeyCode::Escape);
    ui.pump(0);
    assert!(ui.tree.set_focus_in(root, trigger));
    assert!(ui.tree.set_scroll_offset(scroll, [0.0, 110.0]));
    ui.pump(0);
    assert!(ui.tree.overlay_anchor_bounds(root, trigger).is_some());
    ui.tree
        .node_mut(trigger)
        .unwrap()
        .set_transform(fret_core::Transform2d {
            translate: [0.0, -10.0],
            ..Default::default()
        })
        .unwrap();
    ui.pump(0);
    assert_eq!(ui.tree.resolve_context_anchor(root, trigger), None);
    ui.key(KeyCode::ContextMenu);
    ui.pump(0);
    assert!(!ui.open("panel"));
}

#[test]
fn window_blur_dismisses_a_context_submenu_chain_inside_a_dialog() {
    let source = r#"
@fret(1)
export component Main() {
    row {
        dialog(default_open: true) {
            row(key: "modal", w: 360px, h: 240px) @wire(headless::Dialog::Content) as export part content {
                context_menu {
                    row(key: "context_trigger", w: 100px, h: 30px) @wire(headless::ContextMenu::Trigger) as export part trigger
                    row(key: "context_panel", w: 130px, h: 30px) @wire(headless::ContextMenu::Content) as export part content {
                        menu @wire(headless::ContextMenu::Entry) as export part entry {
                            row(key: "child_trigger", w: 130px, h: 30px) @wire(headless::Menu::Trigger) as export part trigger
                            row(key: "child_panel", w: 100px, h: 30px) @wire(headless::Menu::Content) as export part content
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut ui = Ui::new(source);
    assert!(ui.open("modal"));
    click_at(
        &mut ui,
        "context_trigger",
        PointerId::Mouse,
        PointerButton::Secondary,
    );
    ui.pump(0);
    assert!(ui.open("context_panel"));
    ui.activate("child_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    assert!(ui.open("child_panel"));
    ui.dispatch(InputEvent::WindowFocus(false));
    assert!(ui.open("modal"));
    assert!(!ui.open("context_panel") && !ui.open("child_panel"));
}

#[test]
fn point_positioned_context_menu_dismisses_when_its_anchor_is_clipped() {
    let mut ui = Ui::new(
        r#"
@fret(1)
export component Main() {
    col(w: 100%, h: 100%) {
        row(h: 130px)
        context_menu(key: "context", h: 30px) {
            row(key: "trigger", w: 100px, h: 30px) @wire(headless::ContextMenu::Trigger) as export part trigger
            row(key: "panel", w: 100px, h: 30px) @wire(headless::ContextMenu::Content) as export part content {
                row(h: 30px, a11y_label: "Item") @wire(headless::ContextMenu::Item) as export part item
            }
        }
    }
}
"#,
    );
    let root = ui.root();
    let trigger = ui.node("trigger");
    let request =
        SemanticActionRequest::new(&ui.tree, trigger, SemanticsActions::SHOW_CONTEXT_MENU, None);
    assert!(
        ui.base
            .show_context_menu(&mut ui.tree, &mut ui.store, root, SeatId::PRIMARY, request)
    );
    ui.pump(0);
    assert!(ui.open("panel"));
    assert!(matches!(
        ui.tree
            .surface_layers(root)
            .next()
            .unwrap()
            .placement_target,
        Some(PlacementTarget::Point(_))
    ));

    for height in [100.0, 510.0] {
        ui.tree
            .layout(LayoutPass::new(ViewportMetrics::new([760.0, height])));
        ui.base.sync_layout(&mut ui.tree);
        assert!(!ui.open("panel"));
        assert_eq!(ui.value("context"), &UiValue::Bool(false));
    }
}

#[test]
fn right_click_switches_context_menus_across_zones() {
    let source = SOURCE.replace(
        "if dial_visible {",
        r#"context_menu(w: 240px, h: 50px) {
            row(key: "other_trigger", w: 240px, h: 50px) @wire(headless::ContextMenu::Trigger) as export part trigger
            row(key: "other_panel", w: 110px, h: 32px) @wire(headless::ContextMenu::Content) as export part content {
                row(a11y_label: "Inspect", w: 110px, h: 32px) @wire(headless::ContextMenu::Entry) as export part entry
            }
        }
        if dial_visible {"#,
    );
    let mut ui = Ui::new(&source);
    for zone in ["context_trigger", "other_trigger", "context_trigger"] {
        let [x, y] = ui.center(zone);
        let point = [x + 95.0, y];
        let id = PointerId::Mouse;
        let button = PointerButton::Secondary;
        ui.dispatch(InputEvent::PointerDown { id, button, point });
        ui.dispatch(InputEvent::PointerUp { id, button, point });
        ui.pump(0);
        assert_eq!(ui.open("context_panel"), zone == "context_trigger");
        assert_eq!(ui.open("other_panel"), zone == "other_trigger");
    }
}

#[test]
fn touch_context_hold_cancels_on_motion_or_multitouch_and_never_selects_on_release() {
    let mut ui = Ui::new(SOURCE);
    let point = ui.center("context_trigger");
    let first = PointerId::Touch(1);
    let second = PointerId::Touch(2);
    let button = PointerButton::Primary;
    for interruption in [
        InputEvent::PointerMove {
            id: first,
            point: [point[0] + 40.0, point[1]],
            delta: [40.0, 0.0],
        },
        InputEvent::PointerDown {
            id: second,
            point,
            button,
        },
        InputEvent::PointerCancel { id: first },
    ] {
        ui.dispatch(InputEvent::PointerDown {
            id: first,
            point,
            button,
        });
        ui.pump(280);
        ui.dispatch(interruption);
        ui.pump(250);
        assert!(!ui.open("context_panel"));
        for id in [first, second] {
            ui.dispatch(InputEvent::PointerCancel { id });
        }
    }
    ui.dispatch(InputEvent::PointerDown {
        id: first,
        point,
        button,
    });
    ui.pump(499);
    assert!(!ui.open("context_panel"));
    ui.pump(1);
    assert!(ui.open("context_panel"));
    ui.dispatch(InputEvent::PointerUp {
        id: first,
        point,
        button,
    });
    assert!(ui.open("context_panel"));
}

fn outside_press_scene(kind: &str) -> Ui {
    popup_scene(kind, false)
}

fn popup_scene(kind: &str, controlled: bool) -> Ui {
    let binding = if controlled {
        ", open <=> first_open"
    } else {
        ""
    };
    let trigger = if kind == "combobox" {
        r#"text_input(key: "trigger", w:100px, h:32px) @wire(headless::Combobox::Input) as part input"#
    } else {
        r#"row(key: "trigger", w:100px, h:32px, a11y_label:"Open") @wire(headless::POPUP_TYPE::Trigger) as part trigger"#
    };
    let child = match kind {
        "menu" => {
            r#"row(w:100px, h:30px, a11y_label:"Action") @wire(headless::Menu::Entry) as part entry"#
        }
        "select" | "combobox" => {
            r#"text("Option", item_key:"one", h:30px) @wire(headless::POPUP_TYPE::Option) as part option"#
        }
        "popover" => {
            r#"frame(key:"arrow", w:8px,h:8px) @wire(headless::Popover::Arrow) as part arrow"#
        }
        _ => "",
    };
    let mut ui = Ui::new(&format!(
        r#"@fret(1)
extern first_open: Bool
export component Main() {{
    row(w:760px,h:510px) {{
        {kind}(key:"control", w:120px, h:32px{binding}) {{
            {trigger}
            col(key:"popup", w:130px,h:80px) @wire(headless::POPUP_TYPE::Content) as part content {{ {child} }}
        }}
        button(key:"other",value:"Other",w:280px,h:32px)
        context_menu(w:140px,h:40px) {{
            row(key:"zone", w:140px,h:40px,hit:.opaque) @wire(headless::ContextMenu::Trigger) as part trigger
            col(key:"context", w:110px,h:32px) @wire(headless::ContextMenu::Content) as part content {{
                row(a11y_label:"Inspect",w:110px,h:32px) @wire(headless::ContextMenu::Entry) as part entry
            }}
        }}
    }}
}}"#
    ).replace("POPUP_TYPE", match kind {"menu"=>"Menu", "select"=>"Select", "combobox"=>"Combobox", "popover"=>"Popover", "dialog"=>"Dialog", "hover_card"=>"HoverCard", _=>unreachable!("{kind}")}));
    if controlled {
        ui.set("first_open", true);
    } else {
        click_at(&mut ui, "trigger", PointerId::Mouse, PointerButton::Primary);
    }
    ui.pump(0);
    if kind == "combobox" && !ui.open("popup") {
        ui.key(KeyCode::Arrow(fret_core::NavDirection::Down));
        ui.pump(0);
    }
    assert!(ui.open("popup"), "{kind} did not open");
    ui
}

#[test]
fn managed_outside_secondary_and_middle_press_respect_modality() {
    for kind in ["menu", "select", "combobox", "popover", "dialog"] {
        for button in [PointerButton::Secondary, PointerButton::Middle] {
            let mut ui = outside_press_scene(kind);
            let id = PointerId::Mouse;
            let point = [700.0, 450.0];
            ui.dispatch(InputEvent::PointerDown { id, button, point });
            ui.dispatch(InputEvent::PointerUp { id, button, point });
            ui.pump(0);
            assert_eq!(ui.open("popup"), kind == "dialog", "{kind} {button:?}");
            assert!(!ui.open("context"));
        }
    }
}

#[test]
fn outside_secondary_switches_directly_to_the_context_target() {
    for kind in ["menu", "popover", "select", "combobox"] {
        let mut ui = outside_press_scene(kind);
        if kind == "popover" {
            let arrow = ui.node("arrow");
            let placement = ui.tree.layer_placement(ui.node("popup")).unwrap();
            assert_eq!(ui.tree.state_attr(arrow, "data-side"), Some("bottom"));
            assert_eq!(
                ui.tree.visual_bounds(arrow).unwrap().y + 4.0,
                placement.bounds.y
            );
        }
        click_at(&mut ui, "zone", PointerId::Mouse, PointerButton::Secondary);
        ui.pump(0);
        assert!(!ui.open("popup"), "{kind} remained open");
        assert!(ui.open("context"), "{kind} swallowed the context press");
    }
}

fn host_secondary(ui: &mut Ui, point: [f32; 2]) -> fret_base::DismissAttempt {
    let root = ui.root();
    let event = InputEvent::PointerDown {
        id: PointerId::Mouse,
        button: PointerButton::Secondary,
        point,
    };
    let snapshot = ui.base.capture_input(&ui.tree, &event);
    let mut response = ui.tree.dispatch(root, event.clone(), Default::default());
    ui.base.route_host_input(
        &mut ui.tree,
        &mut ui.store,
        root,
        &event,
        snapshot,
        &mut response,
    );
    let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
    let [attempt] = attempts.as_slice() else {
        panic!("expected a single outside press, got {attempts:?}")
    };
    assert_eq!(attempt.root, ui.node("popup"));
    assert_eq!(attempt.reason, DismissReason::PointerDownOutside);
    assert!(ui.open("popup") && !ui.open("context"));
    assert!(ui.tree.pending_actions().is_empty());
    *attempt
}

#[test]
fn host_secondary_veto_keeps_plain_menu_open_without_a_close_write() {
    for controlled in [false, true] {
        let mut ui = popup_scene("menu", controlled);
        let attempt = host_secondary(&mut ui, [700.0, 450.0]);
        assert!(ui.tree.resolve_dismiss_attempt(attempt, false));
        ui.pump(0);
        assert!(ui.open("popup"));
        assert!(ui.tree.pending_actions().is_empty());
    }
}

#[test]
fn host_secondary_switch_waits_for_approval_and_forgets_vetoed_targets() {
    for kind in ["menu", "select", "combobox", "popover"] {
        for accept in [false, true] {
            let mut ui = outside_press_scene(kind);
            let point = ui.center("zone");
            let attempt = host_secondary(&mut ui, point);
            if accept {
                assert!(
                    ui.base
                        .dismiss_attempt(&mut ui.tree, &mut ui.store, attempt)
                );
            } else {
                assert!(ui.tree.resolve_dismiss_attempt(attempt, false));
            }
            ui.pump(0);
            assert_eq!(ui.open("popup"), !accept, "{kind}");
            assert_eq!(ui.open("context"), accept, "{kind}");
            if !accept {
                ui.key(KeyCode::Escape);
                ui.pump(0);
                assert!(!ui.open("context"));
            }
        }
    }
}

#[test]
fn controlled_popup_switch_waits_for_close_and_revalidates_the_invocation() {
    use fret_data::frame::SettlementOutcome;
    for kind in ["select", "combobox", "popover", "menu"] {
        for case in ["approve", "inline", "reject", "replace", "focus"] {
            let mut ui = popup_scene(kind, true);
            let point = ui.center("zone");
            if case == "inline" {
                click_at(&mut ui, "zone", PointerId::Mouse, PointerButton::Secondary);
            } else {
                let attempt = host_secondary(&mut ui, point);
                assert!(
                    ui.base
                        .dismiss_attempt(&mut ui.tree, &mut ui.store, attempt)
                );
            }
            assert!(ui.open("popup") && !ui.open("context"));
            let actions: Vec<_> = ui
                .store
                .publish_frame(&mut ui.tree, [])
                .unwrap()
                .into_actions()
                .collect();
            let commits: Vec<_> = actions
                .iter()
                .filter(|a| {
                    matches!(
                        a,
                        UiAction::SetPath {
                            phase: EditPhase::Commit,
                            ..
                        }
                    )
                })
                .collect();
            let [
                action @ UiAction::SetPath {
                    source,
                    tx,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                },
            ] = commits.as_slice()
            else {
                panic!("{kind} expected one close write, got {actions:?}")
            };
            assert_eq!(*source, ui.node("control"));
            if case == "replace" {
                let _ = ui.tree.retire_occupant(ui.node("zone"));
            }
            if case == "focus" {
                if kind == "menu" {
                    continue;
                }
                assert!(ui.tree.set_focus_in(ui.root(), ui.node("other")));
            }
            let accepted = case != "reject";
            if accepted {
                ui.set("first_open", false);
            }
            let path = ui.store.path("first_open");
            let revision = ui.store.revision(path).unwrap();
            if matches!(kind, "popover" | "menu") {
                let key = ui.base.edit_key_for_action(action).unwrap();
                let outcome = if accepted {
                    fret_base::WriteOutcome::Accepted {
                        canonical: false.into(),
                        revision,
                    }
                } else {
                    fret_base::WriteOutcome::Rejected(fret_base::WriteRejection {
                        code: "veto".into(),
                        message: "Rejected".into(),
                    })
                };
                assert!(
                    ui.base
                        .acknowledge_write(&mut ui.tree, &mut ui.store, key, outcome)
                );
            } else {
                let outcome = if accepted {
                    SettlementOutcome::Applied { revision }
                } else {
                    SettlementOutcome::Rejected
                };
                assert!(ui.base.settle_collection_open_request(
                    &ui.tree,
                    ui.tree.occupant_id(*source).unwrap(),
                    *tx,
                    outcome
                ));
            }
            ui.pump(0);
            assert_eq!(ui.open("popup"), !accepted, "{kind} {case}");
            assert_eq!(
                ui.open("context"),
                matches!(case, "approve" | "inline"),
                "{kind} {case}"
            );
        }
    }
}

#[test]
fn swallowed_secondary_keeps_the_original_host_hit_filter() {
    for kind in ["select", "combobox"] {
        let mut ui = outside_press_scene(kind);
        let root = ui.root();
        let zone = ui.node("zone");
        let event = InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Secondary,
            point: ui.center("zone"),
        };
        let reject_zone = |node, _| node != zone;
        let options = fret_core::input::DispatchOptions::default().with_hit_filter(&reject_zone);
        let snapshot = ui.base.capture_input(&ui.tree, &event);
        let mut response = ui.tree.dispatch(root, event.clone(), options);
        ui.base.route_host_input_with_context(
            &mut ui.tree,
            &mut ui.store,
            snapshot.context(root, options.hit_filter),
            &event,
            snapshot,
            &mut response,
        );
        let attempt = ui.tree.drain_dismiss_attempts().next().unwrap();
        assert!(
            ui.base
                .dismiss_attempt(&mut ui.tree, &mut ui.store, attempt)
        );
        ui.pump(0);
        assert!(!ui.open("popup") && !ui.open("context"));
    }
}
