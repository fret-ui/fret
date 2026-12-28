use std::time::Duration;

use fret_base::{ControlEvent, ControlInput, PartId};
use fret_core::{
    ChangeSource, PointerId, PseudoState, SeatId, UiValue, behaviors::MotionProperty,
    input::PointerPhase, layout::Direction,
};
use fret_data::DataStore;
use fret_render::BorderStyle;
use fret_test::Finder;

use crate::{
    craft_harness::only as find,
    dynamic_scene::{mount_dynamic_scene, mount_dynamic_scene_with_store, mouse},
};

#[test]
fn app_tabs_keep_pending_paint_separate_from_selection() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes"
import { dark } from "@fret_ui/app/themes"

import { Tabs } from "@fret_ui/app/core"

extern selected_tab: RowKey? = "selected_tab"

action select(RowKey)

export component Scene() {
    Tabs(selected <=> selected_tab, items: [{ id: 1u64, label: "Accepted" }, { id: 2u64, label: "Pending" }]) {
        on change(key) => emit select(key)
    }
}
"#;
    let mut store = DataStore::new();
    let tab_path = store.path("selected_tab");
    assert!(store.set(tab_path, UiValue::U64(1)));
    let mut ui =
        mount_dynamic_scene_with_store(source, [320, 120], 1.0, Direction::Ltr, store, |_| {});
    let [accepted, next] = Finder::Key("tab").find(&ui.snapshot()).try_into().unwrap();
    let selected_background = ui.tree.style(accepted).unwrap().background;
    ui.hover(&Finder::Id(accepted), true).unwrap();
    ui.pump(Duration::from_millis(100)).unwrap();
    assert!(
        ui.tree
            .pseudo_state(accepted)
            .contains(PseudoState::HOVERED)
    );
    assert_eq!(
        ui.tree.style(accepted).unwrap().background,
        selected_background
    );
    let idle = ui.tree.style(next).unwrap().text_color;
    let root = ui.root();
    assert!(
        ui.base
            .handle(
                &mut ui.tree,
                &mut ui.store,
                root,
                ControlInput {
                    target: next,
                    seat: SeatId::PRIMARY,
                    source: ChangeSource::Keyboard,
                    event: ControlEvent::Preview(UiValue::U64(2)),
                }
            )
            .is_some()
    );
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.state_attr(accepted, "data-state"), Some("selected"));
    assert_eq!(ui.tree.state_attr(next, "data-state"), Some("pending"));
    let pending = ui.tree.style(next).unwrap();
    assert_ne!(pending.text_color, idle);
    assert_eq!(pending.border_color.a, 0.0);
    assert_eq!(
        pending.text_color,
        ui.tree.style(accepted).unwrap().text_color
    );
    assert_eq!(
        pending
            .decoration
            .map_or(BorderStyle::Solid, |ink| ink.border_style),
        BorderStyle::Solid
    );
}

#[test]
fn app_tooltip_reopens_from_its_in_flight_exit_opacity() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes"
import { dark } from "@fret_ui/app/themes"

import { Tooltip } from "@fret_ui/app/core"

export component Scene() {
    col(w: 100%, h: 100%, pad: $AppTokens.space.lg, bg: $AppTokens.surface.base) {
        Tooltip(message: "Inspect the source", delay: 0ms)
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [320, 200], 1.0, Direction::Ltr, |env| {
        env.reduced_motion = Some(false);
    });
    let trigger = find(&ui, Finder::Key("tooltip_trigger"));
    let controller = ui.base.control(find(&ui, Finder::Key("tooltip"))).unwrap();
    let panel = ui
        .base
        .state(controller)
        .unwrap()
        .part(PartId("content"))
        .unwrap();
    mouse(&mut ui, PointerPhase::Move([0.0; 2]), trigger);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(120)).unwrap();
    assert!(ui.tree.layers().contains(panel));
    ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [310.0, 190.0]));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(35)).unwrap();
    let exiting = ui
        .tree
        .motion_sample(panel, MotionProperty::Opacity)
        .expect("retained exit opacity")[0];
    assert!(
        (0.0..1.0).contains(&exiting) && exiting > 0.0,
        "opacity during exit: {exiting}"
    );
    mouse(&mut ui, PointerPhase::Move([0.0; 2]), trigger);
    ui.pump(Duration::ZERO).unwrap();
    let reopened = ui
        .tree
        .motion_sample(panel, MotionProperty::Opacity)
        .expect("reopen opacity")[0];
    assert!(
        (reopened - exiting).abs() < 0.01,
        "opacity snapped from {exiting} to {reopened}"
    );
    ui.pump(Duration::from_millis(120)).unwrap();
    assert!(ui.tree.layers().contains(panel));
    assert_eq!(ui.tree.style(panel).unwrap().opacity, 1.0);
}
