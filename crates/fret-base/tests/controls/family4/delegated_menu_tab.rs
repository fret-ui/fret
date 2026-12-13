use super::helpers::Ui;
use fret_core::{EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, Modifiers, UiAction};
use fret_data::UiValue;

const DELEGATED_SUBMENU_SOURCE: &str = r#"
@fret(1)
extern first_open: Bool
extern second_open: Bool
extern show_two: Bool
extern third_open: Bool
action dismiss() = "dismiss"
export component Main() {
    col(w: 760px, h: 510px) {
        button(key: "before", value: "Before", w: 80px, h: 32px)
        if show_two { menu_item }
        menu(key: "menu", open <=> second_open) {
            row(key: "invoker", w: 100px, h: 32px) as export part trigger
            col(key: "panel", w: 130px, h: 64px) as export part content {
                if third_open {
                    menu(key: "child", open: first_open) as export part entry {
                        row(key: "submenu_trigger", w: 130px, h: 32px) as export part trigger
                        col(key: "submenu", w: 100px, h: 32px) as export part content {
                            on dismiss => emit dismiss()
                            menu_item(key: "inside", h: 32px) as export part entry
                        }
                    }
                }
            }
        }
        button(key: "after", value: "After", w: 80px, h: 32px)
    }
}
"#;

#[test]
fn accepting_submenu_only_dismissal_closes_the_writable_menu_and_continues_tab() {
    for shift in [false, true] {
        let mut ui = Ui::new(DELEGATED_SUBMENU_SOURCE);
        ui.set("show_two", false);
        ui.set("third_open", true);
        ui.set("second_open", true);
        ui.pump(0);
        ui.set("first_open", true);
        ui.pump(0);
        assert!(ui.open("panel") && ui.open("submenu"));
        let inside = ui.node("inside");
        assert!(ui.tree.set_focus_in(ui.root(), inside));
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
        assert!(ui.open("panel") && ui.open("submenu"));
        assert_eq!(ui.tree.focused(), Some(inside));
        assert!(
            matches!(ui.store.publish_frame(&mut ui.tree, []).unwrap().into_actions().collect::<Vec<_>>().as_slice(),
            [UiAction::Trigger { source, .. }] if *source == ui.node("submenu"))
        );

        ui.set("first_open", false);
        ui.pump(0);
        assert!(ui.open("panel") && !ui.open("submenu"));
        let path = ui.store.path("second_open");
        let actions = ui
            .store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        let close = actions
            .iter()
            .find(|action| {
                matches!(action,
                    UiAction::SetPath { path: target, phase: EditPhase::Commit,
                        mode: EditMode::Absolute(UiValue::Bool(false)), .. } if *target == path
                )
            })
            .unwrap_or_else(|| panic!("expected a parent close request, got {actions:?}"));
        let receipt = ui.base.edit_key_for_action(close).unwrap();
        ui.set("second_open", false);
        assert!(ui.acknowledge(receipt, false, ui.store.revision(path).unwrap()));
        ui.pump(0);
        assert!(!ui.open("panel"));
        assert_eq!(
            ui.tree.focused(),
            Some(ui.node(if shift { "before" } else { "after" }))
        );
    }
}

fn request_delegated_submenu_tab(submenu_first: bool, shift: bool) -> Ui {
    let mut ui = Ui::new(DELEGATED_SUBMENU_SOURCE);
    // Recycle an earlier control slot for the submenu to reverse the reconcile order.
    if submenu_first {
        ui.set("show_two", false);
        ui.pump(0);
    }
    ui.set("third_open", true);
    ui.pump(0);
    let parent = ui.node("menu");
    let submenu = ui.node("child");
    assert_eq!(submenu < parent, submenu_first);
    assert_eq!(
        ui.base.control(submenu).unwrap() < ui.base.control(parent).unwrap(),
        submenu_first
    );

    assert!(
        ui.tree
            .set_focus_in(ui.root(), ui.node(if shift { "after" } else { "before" }))
    );
    ui.set("show_two", false);
    ui.set("second_open", true);
    ui.pump(0);
    ui.set("first_open", true);
    ui.pump(0);
    assert!(ui.open("panel") && ui.open("submenu"));
    let inside = ui.node("inside");
    assert!(ui.tree.set_focus_in(ui.root(), inside));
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
    assert!(ui.open("panel") && ui.open("submenu"));
    assert_eq!(ui.tree.focused(), Some(inside));
    assert!(
        matches!(ui.store.publish_frame(&mut ui.tree, []).unwrap().into_actions().collect::<Vec<_>>().as_slice(),
        [UiAction::Trigger { source, .. }] if *source == ui.node("submenu"))
    );
    ui
}

fn host_closes_delegated_submenu_and_parent_before_tab_continues(submenu_first: bool, shift: bool) {
    let mut ui = request_delegated_submenu_tab(submenu_first, shift);
    ui.set("first_open", false);
    ui.set("second_open", false);
    ui.pump(0);
    assert!(!ui.open("panel") && !ui.open("submenu"));
    assert!(
        ui.store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
    assert_eq!(
        ui.tree.focused(),
        Some(ui.node(if shift { "before" } else { "after" }))
    );
}

#[test]
fn delegated_submenu_tab_continues_after_host_closes_both_parent_first() {
    host_closes_delegated_submenu_and_parent_before_tab_continues(false, false);
}

#[test]
fn delegated_submenu_shift_tab_continues_after_host_closes_both_parent_first() {
    host_closes_delegated_submenu_and_parent_before_tab_continues(false, true);
}

#[test]
fn delegated_submenu_tab_continues_after_host_closes_both_submenu_first() {
    host_closes_delegated_submenu_and_parent_before_tab_continues(true, false);
}

#[test]
fn delegated_submenu_shift_tab_continues_after_host_closes_both_submenu_first() {
    host_closes_delegated_submenu_and_parent_before_tab_continues(true, true);
}

#[test]
fn delegated_submenu_tab_respects_explicit_focus_when_host_closes_both() {
    for submenu_first in [false, true] {
        let mut ui = request_delegated_submenu_tab(submenu_first, false);
        assert!(ui.tree.set_focus_in(ui.root(), ui.node("inside")));
        ui.set("first_open", false);
        ui.set("second_open", false);
        ui.pump(0);
        assert!(!ui.open("panel") && !ui.open("submenu"));
        assert!(
            ui.store
                .publish_frame(&mut ui.tree, [])
                .unwrap()
                .actions
                .is_empty()
        );
        assert_eq!(ui.tree.focused(), Some(ui.node("before")));
    }
}

#[test]
fn delegated_submenu_tab_requires_authored_submenu_acceptance() {
    let mut ui = request_delegated_submenu_tab(false, false);
    ui.set("second_open", false);
    ui.pump(0);
    assert!(!ui.open("panel") && !ui.open("submenu"));
    assert!(
        ui.store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
    assert_eq!(ui.tree.focused(), Some(ui.node("before")));
}

#[test]
fn delegated_submenu_tab_is_stale_if_the_submenu_reopens_before_the_parent_receipt() {
    let mut ui = request_delegated_submenu_tab(false, false);
    ui.set("first_open", false);
    ui.pump(0);
    assert!(ui.open("panel") && !ui.open("submenu"));
    let path = ui.store.path("second_open");
    let actions = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(matches!(actions.as_slice(), [
        UiAction::SetPath { phase: EditPhase::Begin, .. },
        UiAction::SetPath { path: target, phase: EditPhase::Commit,
            mode: EditMode::Absolute(UiValue::Bool(false)), .. }
    ] if *target == path));
    let receipt = ui.base.edit_key_for_action(&actions[1]).unwrap();

    ui.set("first_open", true);
    ui.pump(0);
    assert!(ui.open("panel") && ui.open("submenu"));
    assert_eq!(ui.tree.focused(), Some(ui.node("inside")));

    ui.set("second_open", false);
    assert!(ui.acknowledge(receipt, false, ui.store.revision(path).unwrap()));
    assert!(!ui.open("panel") && !ui.open("submenu"));
    assert!(
        ui.store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
    assert_eq!(ui.tree.focused(), Some(ui.node("before")));
}
