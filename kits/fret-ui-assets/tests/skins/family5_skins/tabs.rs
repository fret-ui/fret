use std::time::Duration;

use fret_a11y::accesskit::{Action, Role};
use fret_base::{WriteOutcome, WriteRejection};
use fret_core::{
    EditMode, EditPhase, KeyCode, PointerButton, SeatId, UiAction, input::PointerPhase,
};
use fret_data::UiValue;
use fret_test::ddmin;

use super::{INDEPENDENT, OFFICIAL, Replay, focus, mount, part, payloads, pointer, set, tab, tap};
use crate::skins::common::node;

#[derive(Clone, Copy, Debug)]
enum UiOp {
    MiddleDown,
    Rebind,
    MiddleUp,
    FocusMiddle,
    DisableMiddle,
    RemoveMiddle,
    Traverse(bool),
}

fn tabs_replay(source: &str, ops: &[UiOp]) -> Result<(), &'static str> {
    let mut ui = mount(source, "TabsTest");
    let mut native = Replay::new(&ui);
    let first = node(&ui, "tab_a");
    let last = node(&ui, "tab_c");
    let tabs = native.node(node(&ui, "tabs"));
    let list = native.node(node(&ui, "tabs_list"));
    if tabs.role() == Role::TabList || list.role() != Role::TabList {
        return Err("only the strip is a TabList");
    }
    if ui.tree.bounds(first).unwrap().y >= ui.tree.bounds(last).unwrap().y {
        return Err("the vertical strip arranges headers along its navigation axis");
    }
    let middle = node(&ui, "tab_b");
    let middle_id = native.id(middle);
    let panel = part(&ui, "tabs", "panel", 2);
    let panel_id = native.id(panel);
    let data = native.node(panel);
    let header = native.node(middle);
    if data.role() != Role::TabPanel
        || data.data().labelled_by() != [middle_id]
        || header.role() != Role::Tab
        || header.data().controls() != [panel_id]
        || header.data().is_selected() != Some(true)
    {
        return Err("active header and panel have reciprocal native links");
    }
    let mut first_key = 1_u64;
    let mut credential = None;
    let mut blocked = false;
    let mut removed = false;
    if !native.deliver(&mut ui, last, Action::Focus) || ui.tree.focused() != Some(last) {
        return Err("an unselected manual header remains natively focusable");
    }
    for &op in ops {
        let restore = matches!(op, UiOp::RemoveMiddle) && !removed;
        match op {
            UiOp::MiddleDown => {
                pointer(&mut ui, first, PointerPhase::Down(PointerButton::Middle));
                credential = Some(first_key);
            }
            UiOp::Rebind => {
                first_key = 4;
                set(&mut ui, "first_key", first_key);
                if node(&ui, "tab_a") != first {
                    return Err("rebind must retain the pressed node");
                }
            }
            UiOp::MiddleUp => {
                pointer(&mut ui, first, PointerPhase::Up(PointerButton::Middle));
            }
            UiOp::FocusMiddle if !blocked && !removed => {
                if !native.deliver(&mut ui, middle, Action::Focus) {
                    return Err("enabled headers remain natively focusable");
                }
                tap(&mut ui, KeyCode::Delete);
            }
            UiOp::DisableMiddle => {
                blocked = true;
                set(&mut ui, "blocked", true);
            }
            UiOp::RemoveMiddle => {
                let restore = ui.tree.focused() == Some(middle);
                removed = true;
                set(&mut ui, "middle", false);
                if restore && ui.tree.focused() != Some(last) {
                    return Err("focused removal must restore the successor");
                }
            }
            UiOp::FocusMiddle => {}
            UiOp::Traverse(backward) => {
                let before = node(&ui, "before");
                let after = node(&ui, "after");
                let active_panel = if removed {
                    part(&ui, "tabs", "panel", 3)
                } else {
                    panel
                };
                let is_enabled_header = |stop| {
                    stop == Some(first)
                        || stop == Some(last)
                        || (stop == Some(middle) && !blocked && !removed)
                };
                if backward {
                    focus(&mut ui, after);
                    tab(&mut ui, true);
                    if ui.tree.focused() != Some(active_panel) {
                        return Err("backward tab traversal did not enter the active static panel");
                    }
                    tab(&mut ui, true);
                    if !is_enabled_header(ui.tree.focused()) {
                        return Err("tab traversal did not enter an enabled header");
                    }
                    tab(&mut ui, true);
                    if ui.tree.focused() != Some(before) {
                        return Err("strip has more than one sequential tab stop");
                    }
                } else {
                    focus(&mut ui, before);
                    tab(&mut ui, false);
                    if !is_enabled_header(ui.tree.focused()) {
                        return Err("tab traversal did not enter an enabled header");
                    }
                    tab(&mut ui, false);
                    if ui.tree.focused() != Some(active_panel) {
                        return Err("strip has more than one sequential tab stop");
                    }
                    tab(&mut ui, false);
                    if ui.tree.focused() != Some(after) {
                        return Err("tab traversal did not exit the active static panel");
                    }
                }
            }
        }
        let expected = match op {
            UiOp::MiddleUp => credential.take().filter(|&key| key == first_key),
            UiOp::FocusMiddle if !blocked && !removed => Some(2_u64),
            _ => None,
        };
        let requested = if restore {
            let actions = ui.take_output().into_actions();
            let expected_path = ui.store.find_path("tab_selection").unwrap();
            if !matches!(actions.as_slice(), [UiAction::SetPath {
                source, path, mode: EditMode::Absolute(value), phase: EditPhase::Commit,
                seat: SeatId::PRIMARY, surface, tx, channel: None, ..
            }] if *source == node(&ui, "tabs") && *path == expected_path && *value == UiValue::U64(3)
                && *surface == ui.tree.surface_origin(ui.root()) && tx.0 != 0)
            {
                return Err("removing the selected tab did not produce its fallback SetPath");
            }
            Vec::new()
        } else {
            payloads(&mut ui, "close")
        };
        if match expected {
            Some(key) => requested.as_slice() != [Some(UiValue::from(key))],
            None => !requested.is_empty(),
        } {
            return Err("only a current key credential or Delete requests one close");
        }
        native.update(&ui);
        if removed && native.get(middle_id).is_some() {
            return Err("removed header must retire from the native consumer");
        }
        if removed && native.node(last).data().is_selected() != Some(true) {
            return Err("removing the selected header selects its successor");
        }
        if (removed || blocked) && ui.tree.focused() == Some(middle) {
            return Err("disabled and removed headers cannot retain focus");
        }
    }
    Ok(())
}

#[test]
fn tabs_replay_shrinkable_close_credentials_and_focus_recovery() {
    for (name, source) in [("App", OFFICIAL), ("independent", INDEPENDENT)] {
        for ops in [
            [
                UiOp::MiddleDown,
                UiOp::Rebind,
                UiOp::MiddleUp,
                UiOp::MiddleDown,
                UiOp::MiddleUp,
            ]
            .as_slice(),
            &[UiOp::FocusMiddle, UiOp::RemoveMiddle],
            &[UiOp::FocusMiddle, UiOp::DisableMiddle, UiOp::FocusMiddle],
            &[
                UiOp::Traverse(false),
                UiOp::FocusMiddle,
                UiOp::Traverse(true),
                UiOp::RemoveMiddle,
                UiOp::Traverse(false),
            ],
        ] {
            if let Err(failure) = tabs_replay(source, ops) {
                let minimal = ddmin(ops, |ops| tabs_replay(source, ops) == Err(failure)).unwrap();
                panic!("{name}: {failure}; minimized operations: {minimal:?}");
            }
        }
    }
}

#[test]
fn tabs_and_dock_tab_bar_replay_host_selection_receipts() {
    for (source, template) in [
        (OFFICIAL, "TabsTest"),
        (INDEPENDENT, "TabsTest"),
        (OFFICIAL, "StudioTest"),
    ] {
        let mut ui = mount(source, template);
        let mut native = Replay::new(&ui);
        let root = node(&ui, "tabs");
        let before = node(&ui, "before");
        let current = part(&ui, "tabs", "tab", 2);
        let target = part(&ui, "tabs", "tab", 3);
        let path = ui.store.find_path("tab_selection").unwrap();

        for accept in [false, true] {
            focus(&mut ui, before);
            tab(&mut ui, false);
            assert_eq!(ui.tree.focused(), Some(current), "{template}");
            if accept {
                assert!(native.deliver(&mut ui, target, Action::Click));
            } else {
                focus(&mut ui, target);
                tap(&mut ui, KeyCode::Enter);
            }
            let actions = ui.take_output().into_actions();
            assert!(
                matches!(actions.as_slice(), [
                    UiAction::SetPath { path: begun, phase: EditPhase::Begin, tx: begin, .. },
                    UiAction::SetPath {
                        source, path: written, mode: EditMode::Absolute(value), phase: EditPhase::Commit,
                        seat: SeatId::PRIMARY, surface, tx, channel: None, ..
                    }
                ] if *source == root && *begun == path && *written == path && *value == UiValue::U64(3)
                    && *surface == ui.tree.surface_origin(ui.root()) && tx == begin && tx.0 != 0),
                "{template}: {actions:?}"
            );
            native.update(&ui);
            assert_eq!(native.node(current).data().is_selected(), Some(true));
            assert_eq!(native.node(target).data().is_selected(), Some(false));
            assert_eq!(ui.store.get(path), Some(&UiValue::U64(2)));

            let outcome = if accept {
                assert!(ui.store.set(path, 3_u64.into()));
                WriteOutcome::Accepted {
                    canonical: 3_u64.into(),
                    revision: ui.store.revision(path).unwrap(),
                }
            } else {
                WriteOutcome::Rejected(WriteRejection::new(
                    "veto".into(),
                    "Keep the current tab".into(),
                ))
            };
            assert!(
                ui.acknowledge_base_write(&actions[1], outcome),
                "{template}"
            );
            ui.pump(Duration::ZERO).unwrap();
            native.update(&ui);
            assert_eq!(native.node(current).data().is_selected(), Some(!accept));
            assert_eq!(native.node(target).data().is_selected(), Some(accept));
            focus(&mut ui, before);
            tab(&mut ui, false);
            assert_eq!(
                ui.tree.focused(),
                Some(if accept { target } else { current })
            );
            assert!(ui.take_output().actions().is_empty());
        }
    }
}
