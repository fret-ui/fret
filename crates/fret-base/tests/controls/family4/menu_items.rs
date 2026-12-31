use super::helpers::{CHECK_ITEM, SOURCE, Ui, click_at};
use fret_base::PortDelta;
use fret_core::{EditMode, EditPhase, KeyCode, PointerButton, PointerId, SeatId, UiAction};
use fret_data::UiValue;

#[test]
fn checkbox_activation_closes_only_for_enter_or_an_explicit_override() {
    for (key, override_value, closed) in [
        (Some(KeyCode::Enter), None, true),
        (Some(KeyCode::NumpadEnter), None, true),
        (Some(KeyCode::Space), None, false),
        (None, None, false),
        (Some(KeyCode::Enter), Some(false), false),
        (Some(KeyCode::Space), Some(true), true),
        (None, Some(true), true),
    ] {
        let source = override_value.map_or_else(
            || SOURCE.to_owned(),
            |value| {
                SOURCE.replace(
                    "key: \"check\",",
                    &format!("key: \"check\", close_on_select: {value},"),
                )
            },
        );
        let mut ui = Ui::new(&source);
        ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
        ui.pump(0);
        if let Some(key) = key {
            assert!(ui.tree.set_focus_in(ui.root(), ui.node("check")));
            ui.key(key);
        } else {
            click_at(&mut ui, "check", PointerId::Mouse, PointerButton::Primary);
        }
        assert_eq!(ui.value("check"), &UiValue::Bool(true));
        assert_eq!(!ui.open("first_panel"), closed);
    }
}

#[test]
fn controlled_checkbox_closes_on_acceptance_and_stays_open_on_veto() {
    let source = SOURCE.replace(
        CHECK_ITEM,
        r#"RequestedCheckbox &check(checked: first_open) @wire(headless::Menu::Entry) as export part entry = entry {
                        on change(value) => emit radio_changed(value)
                    }"#,
    );
    let mut ui = Ui::new(&source);
    ui.activate("first_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    assert!(ui.tree.set_focus_in(ui.root(), ui.node("check")));
    ui.key(KeyCode::Enter);
    let vetoed = ui.receipt("check", true);
    assert!(ui.open("first_panel"));
    assert!(ui.acknowledge(vetoed, false, 1));
    assert!(ui.open("first_panel"));
    assert_eq!(ui.value("check"), &UiValue::Bool(false));
    ui.key(KeyCode::NumpadEnter);
    let accepted = ui.receipt("check", true);
    assert!(ui.open("first_panel"));
    assert!(ui.acknowledge(accepted, true, 2));
    assert!(!ui.open("first_panel"));
    assert_eq!(ui.value("check"), &UiValue::Bool(true));
}

#[test]
fn radio_enter_on_selected_item_closes_and_group_writes_back_the_loser() {
    let source = SOURCE
        .replace("value: one", "value <=> one")
        .replace("value: two", "value <=> two");
    let mut ui = Ui::new(&source);
    ui.set("one", true);
    ui.set("two", false);
    ui.pump(0);
    ui.activate("edit_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    assert!(ui.tree.set_focus_in(ui.root(), ui.node("one")));
    ui.key(KeyCode::Enter);
    assert!(!ui.open("edit_panel"));
    ui.activate("edit_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    assert!(ui.tree.set_focus_in(ui.root(), ui.node("two")));
    ui.key(KeyCode::Space);
    let one = ui.store.path("one");
    let two = ui.store.path("two");
    let actions = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let receipt = |target, checked| {
        actions
            .iter()
            .find_map(|action| match action {
                UiAction::SetPath {
                    path,
                    phase: EditPhase::Commit,
                    mode: EditMode::Absolute(UiValue::Bool(value)),
                    ..
                } if *path == target && *value == checked => ui.base.edit_key_for_action(action),
                _ => None,
            })
            .unwrap()
    };
    let loser_key = receipt(one, false);
    let winner_key = receipt(two, true);
    assert_eq!(loser_key.tx(), winner_key.tx());
    assert!(ui.acknowledge(winner_key, true, 10));
    assert_eq!(ui.value("one"), &UiValue::Bool(true));
    assert_eq!(ui.value("two"), &UiValue::Bool(false));
    ui.set("one", false);
    assert!(ui.acknowledge(loser_key, false, 11));
    ui.set("two", true);
    assert_eq!(ui.store.get(one), Some(&UiValue::Bool(false)));
    assert_eq!(ui.store.get(two), Some(&UiValue::Bool(true)));
    assert_eq!(ui.value("one"), &UiValue::Bool(false));
    assert!(ui.open("edit_panel"));
}

#[test]
fn radio_publishes_loser_first_and_delayed_receipt_echo_cannot_reclaim_group() {
    let source = SOURCE
        .replace("value: one", "value <=> one")
        .replace("value: two", "value <=> two");
    for remove_winner in [false, true] {
        let mut ui = Ui::new(&source);
        ui.set("one", false);
        ui.set("two", false);
        ui.pump(0);
        ui.activate("edit_trigger", SeatId::PRIMARY).unwrap();
        ui.pump(0);
        ui.activate("one", SeatId::PRIMARY).unwrap();
        assert_eq!(ui.value("one"), &UiValue::Bool(false));
        let batch = ui
            .store
            .publish_frame(&mut ui.tree, [&mut ui.mount])
            .unwrap();
        let first = batch
            .actions()
            .iter()
            .find(|action| action.edit_phase() == Some(EditPhase::Commit))
            .and_then(|action| ui.base.edit_key_for_action(&action.action))
            .unwrap();
        let earlier_revision = u64::MAX - 2;
        assert!(ui.acknowledge(first, true, earlier_revision));
        ui.base.take_delta();
        let winner = ui.activate("two", SeatId::PRIMARY).unwrap();
        let old_node = ui.node("one");
        let batch = ui
            .store
            .publish_frame(&mut ui.tree, [&mut ui.mount])
            .unwrap();
        let loser = batch
            .actions()
            .iter()
            .find_map(|item| match &item.action {
                UiAction::SetPath {
                    source,
                    phase: EditPhase::Commit,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                } if *source == old_node => ui.base.edit_key_for_action(&item.action),
                _ => None,
            })
            .unwrap();
        assert_eq!(loser.tx(), winner.tx());
        assert!(ui.acknowledge(winner, true, earlier_revision + 1));
        assert!(ui.acknowledge(loser, false, earlier_revision + 1));
        let one = ui.base.control(ui.node("one")).unwrap();
        let two = ui.base.control(ui.node("two")).unwrap();
        let changes: Vec<_> = ui
            .base
            .take_delta()
            .ports
            .into_iter()
            .filter_map(|delta| match delta {
                PortDelta::ValueChanged {
                    control,
                    current: UiValue::Bool(value),
                    ..
                } => Some((control, value)),
                _ => None,
            })
            .collect();
        assert_eq!(changes, [(one, false), (two, true)]);
        if remove_winner {
            ui.set("show_two", false);
            ui.pump(0);
        }
        ui.set("one", true);
        ui.pump(0);
        assert_eq!(ui.value("one"), &UiValue::Bool(false));
        if !remove_winner {
            assert_eq!(ui.value("two"), &UiValue::Bool(true));
        }
        assert!(!ui.base.take_delta().ports.iter().any(|delta| matches!(delta,
            PortDelta::ValueChanged { control, current: UiValue::Bool(true), .. } if *control == one)));
    }
}

#[test]
fn radio_group_with_independent_authored_handlers_is_rejected_before_publication() {
    let source = [("one", "One"), ("two", "Two")].into_iter().fold(SOURCE.to_owned(), |source, (key, label)| {
        let head = format!("menu_item_radio &{key}(");
        let start = source.find(&head).unwrap();
        let end = start + source[start..].find(") @wire(headless::Menu::Entry) as export part entry").unwrap() + ") @wire(headless::Menu::Entry) as export part entry".len();
        source.replace(&source[start..end], &format!(r#"RequestedRadio &{key}(key: "{key}", checked: {key}, label: "{label}") @wire(headless::Menu::Entry) as export part entry = entry {{
            on change(checked) => emit radio_changed(checked)
        }}"#))
    });
    let mut ui = Ui::new(&source);
    ui.set("one", true);
    ui.set("two", false);
    ui.pump(0);
    ui.activate("edit_trigger", SeatId::PRIMARY).unwrap();
    ui.pump(0);
    assert!(ui.activate("two", SeatId::PRIMARY).is_none());
    let batch = ui
        .store
        .publish_frame(&mut ui.tree, [&mut ui.mount])
        .unwrap();
    assert!(batch.actions().is_empty() && batch.settlements().is_empty());
    assert_eq!(ui.value("one"), &UiValue::Bool(true));
    assert_eq!(ui.value("two"), &UiValue::Bool(false));
}
