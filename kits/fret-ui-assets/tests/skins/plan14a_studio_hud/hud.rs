use fret_core::text::RevealLimit;
use std::time::Duration;

use fret_a11y::accesskit;
use fret_core::{
    ActiveInputDevice, InputEvent, NodeId, PointerButton, PointerId, SeatId, UiAction, UiValue,
    input::PointerPhase, semantics::SemanticsRole,
};
use fret_data::{DataStore, SurfaceEnvironment};
use fret_game::mount::HoldProgressMount;
use fret_inspector::ModelInspectorParts;
use fret_test::{Finder, FretTester};

use super::{
    A11y, LiveChanges, click, compile_with_cues, labelled, mount, mount_compiled, point, pump,
    rows, store, tags, triggers,
};
use crate::{
    craft_harness::record,
    package_fixtures::part,
    skins::common::{node, unique},
};

fn hud_item(component: &str, id: u64, text_key: &str, label: &str) -> UiValue {
    match component {
        "activate" => {
            use fret_game::prompts::{SeatBindingMap, UnifiedBinding};
            let mut bindings = SeatBindingMap::new();
            bindings.set_bindings([UnifiedBinding::hotbar_slot(id, label, "", "")]);
            bindings
                .project_seat(&fret_core::UiTree::new(), SeatId::PRIMARY)
                .hotbar_bindings()[0]
                .to_hotbar_slot_value()
        }
        "choose" => record([
            ("id", id.into()),
            ("label", label.into()),
            ("disabled", false.into()),
        ]),
        "track" => record([
            ("id", id.into()),
            ("label", label.into()),
            ("collapsed", false.into()),
            ("tracked", false.into()),
            ("objectives", rows([])),
        ]),
        "select" | "aim" => radial_item(text_key, label),
        _ => panic!("unexpected HUD event {component}"),
    }
}

fn radial_item(id: &str, label: &str) -> UiValue {
    record([
        ("id", id.into()),
        ("label", label.into()),
        ("disabled", false.into()),
    ])
}

const HUD_IMPORTS: &str = r#"

import "@fret_ui/hud_recipes" as hud
"#;

#[test]
fn dialog_reveal_uses_supplied_progress_and_respects_reduced_motion() {
    let mut ui = mount(
        HUD_IMPORTS,
        r#"hud::DialogBox(speaker: speaker, line: "Take the stairs.", reveal_progress: progress)"#,
        store([("progress", 0.25.into()), ("speaker", "Guide".into())]),
        (360.0, 240.0),
    );
    let line = part(&ui, "line");
    let status = part(&ui, "announcement");
    let reveal = |ui: &FretTester| ui.tree.text_style(line).unwrap().reveal;
    let mut a11y = A11y::new(&ui);
    assert_eq!(reveal(&ui), RevealLimit::Ratio(0.25));
    assert_eq!(a11y.node(status).role(), accesskit::Role::Status);
    assert_eq!(
        a11y.node(status).label().as_deref(),
        Some("Guide: Take the stairs.")
    );
    let mut changes = LiveChanges::default();
    let progress = ui.store.path("progress");
    assert!(ui.store.set(progress, 0.5.into()));
    pump(&mut ui);
    assert_eq!(reveal(&ui), RevealLimit::Ratio(0.5));
    a11y.update_with(&ui, &mut changes);
    assert!(changes.0.is_empty());
    let speaker = ui.store.path("speaker");
    assert!(ui.store.set(speaker, "Scout".into()));
    pump(&mut ui);
    a11y.update_with(&ui, &mut changes);
    assert_eq!(changes.0, ["Scout: Take the stairs."]);
    assert_eq!(part(&ui, "announcement"), status);
    changes.0.clear();
    assert!(ui.store.set(speaker, "".into()));
    pump(&mut ui);
    a11y.update_with(&ui, &mut changes);
    assert_eq!(changes.0, ["Take the stairs."]);
    assert_eq!(part(&ui, "announcement"), status);
    ui.tree.set_reduced_motion(true);
    pump(&mut ui);
    assert_eq!(reveal(&ui), RevealLimit::Ratio(1.0));
}

#[test]
fn collapsed_quest_completion_announces_once_and_progress_is_silent() {
    let quest = |collapsed, completed, progress: f64| {
        rows([record([
            ("id", 1_u64.into()),
            ("tracked", false.into()),
            ("label", "Explore".into()),
            ("collapsed", UiValue::Bool(collapsed)),
            (
                "objectives",
                rows([record([
                    ("id", 2_u64.into()),
                    ("label", "Find the map".into()),
                    ("completed", UiValue::Bool(completed)),
                    ("progress", progress.into()),
                ])]),
            ),
        ])])
    };
    let mut ui = mount(
        &format!("{HUD_IMPORTS}\nextern readonly quests: List<hud::Quest>"),
        r#"hud::QuestTracker(quests: quests, completion_announcement: announcement)"#,
        store([
            ("quests", quest(false, false, 0.1)),
            ("announcement", "".into()),
        ]),
        (360.0, 240.0),
    );
    let mut a11y = A11y::new(&ui);
    let mut changes = LiveChanges::default();
    let quests = ui.store.path("quests");
    let announcement = ui.store.path("announcement");
    let status = unique(&ui, Finder::Role(SemanticsRole::Status));
    let objectives = Finder::Role(SemanticsRole::ListItem);
    assert_eq!(objectives.find(&ui.snapshot()).len(), 1);
    assert!(ui.store.set(quests, quest(false, false, 0.8)));
    pump(&mut ui);
    a11y.update_with(&ui, &mut changes);
    assert!(changes.0.is_empty());
    assert!(ui.store.set(quests, quest(true, false, 0.8)));
    pump(&mut ui);
    assert!(objectives.find(&ui.snapshot()).is_empty());
    assert!(ui.store.set(quests, quest(true, true, 1.0)));
    assert!(ui.store.set(announcement, "Find the map complete".into()));
    pump(&mut ui);
    a11y.update_with(&ui, &mut changes);
    assert_eq!(changes.0, ["Find the map complete"]);
    changes.0.clear();
    assert!(ui.store.set(quests, quest(false, true, 1.0)));
    pump(&mut ui);
    a11y.update_with(&ui, &mut changes);
    assert!(changes.0.is_empty());
    assert_eq!(unique(&ui, Finder::Role(SemanticsRole::Status)), status);
    assert_eq!(objectives.find(&ui.snapshot()).len(), 1);
}

fn assert_hud_pointer_and_gamepad_agree(
    item_type: &str,
    official: &str,
    minimal: &str,
    target: &str,
    action: &str,
    payload: Option<UiValue>,
) {
    let imports = format!("{HUD_IMPORTS}\nextern readonly options: List<hud::{item_type}>");
    for (imports, body) in [(imports.as_str(), official), ("", minimal)] {
        let module = compile_with_cues(imports, body, None);
        let make_ui = || {
            mount_compiled(
                &module,
                store([("options", rows([hud_item(action, 1, "first", "First")]))]),
                (400.0, 460.0),
            )
        };
        let mut ui = make_ui();
        let binding = if target == "Action wheel" {
            radial_wheel(&ui, "Action wheel")
        } else {
            labelled(&ui, target)
        };
        let other = node(&ui, "other");
        let second_seat = SeatId(3);
        assert!(ui.tree.set_focus_for_seat(ui.root(), second_seat, other));
        let a11y = A11y::new(&ui);
        if target == "Action wheel" {
            let [x, y] = point(&ui, binding);
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                ui.dispatch(phase.at(PointerId::Mouse, [x + 65.0, y]));
            }
            pump(&mut ui);
        } else {
            assert_eq!(a11y.node(binding).role(), accesskit::Role::Button);
            click(&mut ui, binding);
        }
        let pointer = triggers(&mut ui);
        assert_eq!(ui.tree.focused_for_seat(second_seat), Some(other));
        let mut ui = make_ui();
        let binding = if target == "Action wheel" {
            radial_wheel(&ui, "Action wheel")
        } else {
            labelled(&ui, target)
        };
        let other = node(&ui, "other");
        assert!(ui.tree.set_focus_for_seat(ui.root(), second_seat, other));
        assert!(
            ui.tree
                .set_focus_for_seat(ui.root(), SeatId::PRIMARY, binding)
        );
        if target == "Action wheel" {
            let control = ui.base.control(binding).unwrap();
            let root = ui.root();
            assert!(
                ui.base
                    .aim_radial_menu(
                        &mut ui.tree,
                        root,
                        SeatId::PRIMARY,
                        control,
                        [1.0, 0.0],
                        0.0
                    )
                    .is_some()
            );
        }
        ui.dispatch(InputEvent::Confirm {
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        });
        pump(&mut ui);
        let gamepad = triggers(&mut ui);
        assert_eq!(
            pointer,
            [(action.into(), payload.clone(), SeatId::PRIMARY)],
            "{target}"
        );
        assert_eq!(pointer, gamepad, "{target}");
        assert_eq!(ui.tree.focused_for_seat(second_seat), Some(other));
    }
}

#[test]
fn hotbar_pointer_and_gamepad_agree_without_stealing_the_other_seat() {
    assert_hud_pointer_and_gamepad_agree(
        "HotbarSlot",
        r#"hud::Hotbar(slots: options, current: 1u64) {
    on activate(id) => emit activate(id)
}"#,
        r#"
frame(role: .group) {
    button(a11y_label: "First", w: 64px, h: 40px, selected: true) {
        on click => emit activate(1u64)
    }
}
"#,
        "First",
        "activate",
        Some(1_u64.into()),
    );
}

#[test]
fn dialog_box_pointer_and_gamepad_agree_without_stealing_the_other_seat() {
    assert_hud_pointer_and_gamepad_agree(
        "DialogChoice",
        r#"hud::DialogBox(speaker: "Guide", line: "Keep going.", choices: options) {
    on choose(id) => emit choose(id)
}"#,
        r#"
frame(role: .group) {
    button(a11y_label: "First", w: 64px, h: 40px) {
        on click => emit choose(1u64)
    }
}
"#,
        "First",
        "choose",
        Some(1_u64.into()),
    );
}

#[test]
fn quest_tracker_pointer_and_gamepad_agree_without_stealing_the_other_seat() {
    assert_hud_pointer_and_gamepad_agree(
        "Quest",
        r#"hud::QuestTracker(quests: options, show_track: true) {
    on track(id) => emit track(id)
}"#,
        r#"
frame(role: .group) {
    button(a11y_label: "Track: First", w: 100px, h: 40px) {
        on click => emit track(1u64)
    }
}
"#,
        "Track: First",
        "track",
        Some(1_u64.into()),
    );
}

#[test]
fn radial_wheel_pointer_and_gamepad_agree_without_stealing_the_other_seat() {
    assert_hud_pointer_and_gamepad_agree(
        "RadialItem",
        r#"hud::RadialWheel(items: options) {
    on select(id) => emit aim(id)
}"#,
        r#"
radial_menu &wheel(key: "wheel", a11y_label: "Action wheel", w: 264px, h: 264px, value: null) {
    on change(value) => emit aim(value)
    frame(a11y_label: "First", item_key: "first", w: 64px, h: 40px) @wire(headless::RadialMenu::Item) as part item
}
"#,
        "Action wheel",
        "aim",
        Some("first".into()),
    );
}

fn radial_options() -> UiValue {
    rows([
        radial_item("east", "East"),
        radial_item("south", "South"),
        radial_item("west", "West"),
        radial_item("north", "North"),
    ])
}

#[test]
fn default_radial_wheels_keep_visible_labels_apart() {
    let imports = format!("{HUD_IMPORTS}\nextern readonly options: List<hud::RadialItem>");
    for (count, angle) in [(4, 45), (6, 0), (8, 22)] {
        let mut ui = mount(
            &imports,
            &format!("hud::RadialWheel(items: options, start_angle: {angle})"),
            store([(
                "options",
                rows((0..count).map(|index| {
                    let label = format!("Action {index}");
                    radial_item(&index.to_string(), &label)
                })),
            )]),
            (380.0, 380.0),
        );
        ui.pump_until_settled().unwrap();
        let wheel = radial_wheel(&ui, "Action wheel");
        let [x, y] = point(&ui, wheel);
        let radius = ui.tree.visual_bounds(wheel).unwrap().width / 2.0;
        let labels: Vec<_> = (0..count)
            .map(|index| {
                let node = labelled(&ui, &format!("Action {index}"));
                let bounds = ui.tree.visual_bounds(node).unwrap();
                let frame = ui.tree.parent(node).unwrap();
                assert!(
                    bounds.width >= 60.0 && bounds.height >= 28.0,
                    "label {index} in {count}-item wheel (radius {radius}): {bounds:?}, frame {:?} with {:?} width",
                    ui.tree.bounds(frame),
                    ui.tree.style(frame).unwrap().w,
                );
                for dx in [bounds.x - x, bounds.x + bounds.width - x] {
                    for dy in [bounds.y - y, bounds.y + bounds.height - y] {
                        assert!(
                            dx.hypot(dy) < radius,
                            "label {index} crosses the wheel edge"
                        );
                    }
                }
                bounds
            })
            .collect();
        for (index, label) in labels.iter().enumerate() {
            for other in &labels[index + 1..] {
                assert!(
                    label.x + label.width <= other.x
                        || other.x + other.width <= label.x
                        || label.y + label.height <= other.y
                        || other.y + other.height <= label.y,
                    "overlapping labels at {count} items and {angle} degrees: {label:?} and {other:?}"
                );
            }
        }
    }
}

#[test]
fn default_hold_action_shows_progress_and_only_confirms_on_press() {
    let mut ui = mount(
        HUD_IMPORTS,
        r#"hud::HoldAction(hold_duration: 200ms) { on press => emit browse() }"#,
        DataStore::new(),
        (280.0, 150.0),
    );
    let trigger = labelled(&ui, "Hold to Confirm");
    let track = part(&ui, "progress");
    let fill = ui.tree.children(track)[0];
    let hold = ui.tree.parent(trigger).unwrap();
    let projection = HoldProgressMount::attach(&ui.tree, ui.mounted().unwrap(), hold).unwrap();
    let caption = ui
        .tree
        .node_ids()
        .find(|&node| {
            ui.tree
                .text_content(node)
                .is_some_and(|text| text.as_str() == "Confirmed")
        })
        .and_then(|text| ui.tree.parent(text))
        .unwrap();
    let fraction = |ui: &FretTester| {
        ui.tree.visual_bounds(fill).map_or(0.0, |box_| box_.width)
            / ui.tree.bounds(track).unwrap().width
    };
    let confirmation = |ui: &FretTester| ui.tree.style(caption).unwrap().opacity;
    let mut a11y = A11y::new(&ui);
    let mut changes = LiveChanges::default();
    let status = unique(&ui, Finder::Role(SemanticsRole::Status));
    assert_eq!(a11y.node(status).live(), accesskit::Live::Polite);
    assert_eq!(fraction(&ui), 0.0);
    assert_eq!(confirmation(&ui), 0.0);
    let point = point(&ui, trigger);
    let start = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
    let release = PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point);
    ui.dispatch(start.clone());
    for _ in 0..4 {
        ui.pump(Duration::from_millis(32)).unwrap();
        let native = ui
            .tree
            .state_attr(trigger, "data-progress")
            .unwrap()
            .parse::<f32>()
            .unwrap();
        assert!((fraction(&ui) - native).abs() < 0.001);
        assert!(projection.project(&mut ui.tree));
    }
    assert!((0.3..0.8).contains(&fraction(&ui)), "{}", fraction(&ui));
    assert_eq!(confirmation(&ui), 0.0);
    ui.dispatch(release.clone());
    ui.pump(Duration::from_millis(16)).unwrap();
    assert!(projection.project(&mut ui.tree));
    let decaying = ui
        .tree
        .state_attr(trigger, "data-progress")
        .unwrap()
        .parse::<f32>()
        .unwrap();
    assert!(decaying > 0.0 && decaying < 0.8);
    assert!(
        (fraction(&ui) - decaying).abs() < 0.01,
        "fill {} vs {decaying}",
        fraction(&ui)
    );
    for _ in 0..8 {
        ui.pump(Duration::from_millis(32)).unwrap();
        assert!(projection.project(&mut ui.tree));
        assert_eq!(confirmation(&ui), 0.0);
    }
    assert_eq!(fraction(&ui), 0.0);
    assert!(triggers(&mut ui).is_empty());

    a11y.update_with(&ui, &mut changes);
    assert!(changes.0.is_empty());
    ui.dispatch(start.clone());
    for _ in 0..8 {
        ui.pump(Duration::from_millis(32)).unwrap();
        assert!(projection.project(&mut ui.tree));
    }
    assert_eq!(fraction(&ui), 1.0);
    assert_eq!(confirmation(&ui), 1.0);
    a11y.update_with(&ui, &mut changes);
    assert_eq!(changes.0, ["Hold to Confirm. Confirmed"]);
    ui.dispatch(release.clone());
    assert_eq!(
        triggers(&mut ui),
        [("browse".into(), None, SeatId::PRIMARY)]
    );
    ui.pump_until_settled().unwrap();
    assert!(projection.project(&mut ui.tree));
    assert_eq!(fraction(&ui), 0.0);
    assert_eq!(confirmation(&ui), 0.0);
    changes.0.clear();
    ui.dispatch(start);
    for _ in 0..8 {
        ui.pump(Duration::from_millis(32)).unwrap();
        assert!(projection.project(&mut ui.tree));
        a11y.update_with(&ui, &mut changes);
    }
    assert_eq!(changes.0, ["Hold to Confirm. Confirmed 2 times"]);
    ui.dispatch(release);
}

#[test]
fn hold_action_mirrors_progress_and_retires_the_binding_when_controlled() {
    let mut ui = mount(
        &format!("{HUD_IMPORTS}\nextern readonly controlled: Bool"),
        r#"hud::HoldAction(direction: .rtl, hold_duration: 200ms, progress: controlled ? 0.75 : null) {
            on press => emit browse()
        }"#,
        store([("controlled", false.into())]),
        (280.0, 150.0),
    );
    let trigger = labelled(&ui, "Hold to Confirm");
    let hold = ui.tree.parent(trigger).unwrap();
    let bind = |ui: &FretTester| HoldProgressMount::attach(&ui.tree, ui.mounted().unwrap(), hold);
    let projection = bind(&ui).unwrap();
    let down = PointerPhase::Down(PointerButton::Primary);
    ui.dispatch(down.at(PointerId::Mouse, point(&ui, trigger)));
    ui.pump(Duration::from_millis(50)).unwrap();
    assert!(projection.project(&mut ui.tree));
    let check = |ui: &FretTester, fraction: f32| {
        let track = part(ui, "progress");
        let bounds = ui.tree.bounds(track).unwrap();
        let fill = ui.tree.visual_bounds(ui.tree.children(track)[0]).unwrap();
        assert!(
            (fill.width / bounds.width - fraction).abs() < 0.001,
            "{fill:?}"
        );
        assert!((fill.x + fill.width - bounds.x - bounds.width).abs() < 0.01);
    };
    check(&ui, 0.25);
    let controlled = ui.store.path("controlled");
    assert!(ui.store.set(controlled, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(!projection.project(&mut ui.tree));
    assert!(bind(&ui).is_none());
    check(&ui, 0.75);
    assert!(ui.store.set(controlled, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(bind(&ui).unwrap().project(&mut ui.tree));
    check(&ui, 0.25);
}

#[test]
fn hold_prompt_tracks_discrete_confirmation_independently_of_progress() {
    let size = (280.0, 150.0);
    let module = compile_with_cues(
        &format!("{HUD_IMPORTS}\nextern readonly external: Bool\nextern readonly ready: Bool"),
        r#"hud::HoldAction(label: "Seal", hold_duration: 200ms, progress: external ? 0.75 : null, ready: ready) {
            on press => emit browse()
        }"#,
        None,
    );
    for external in [false, true] {
        for ready in [false, true] {
            for reduced in [false, true] {
                let mut ui = mount_compiled(
                    &module,
                    store([("external", external.into()), ("ready", ready.into())]),
                    size,
                );
                let root = ui.root();
                let mut env = SurfaceEnvironment::new(
                    fret_core::layout::ViewportMetrics::new(size.into()),
                    96.0,
                    1.0,
                );
                env.reduced_motion = Some(reduced);
                ui.store.set_surface_metrics(&ui.tree, root, env);
                ui.tree.set_reduced_motion(reduced);
                let trigger = labelled(&ui, if ready { "Confirm again. Seal" } else { "Seal" });
                assert!(ui.tree.set_focus_in(root, trigger));
                let mut a11y = A11y::new(&ui);
                let mut check = |ui: &FretTester, checked: bool| {
                    let again = ready || checked;
                    let case = format!(
                        "external={external} ready={ready} reduced={reduced} checked={checked}"
                    );
                    assert_eq!(
                        ui.tree.state_attr(trigger, "data-state") == Some("ready"),
                        checked,
                        "{case}"
                    );
                    let prompts: Vec<_> = ui
                        .tree
                        .node_ids()
                        .filter_map(|id| {
                            let text = ui.tree.text_content(id)?.as_str();
                            (matches!(text, "Seal" | "Confirm again")
                                && ui.tree.is_painted(id)
                                && ui.tree.style(id)?.opacity > 0.0)
                                .then_some(text)
                        })
                        .collect();
                    assert_eq!(
                        prompts,
                        [if again { "Confirm again" } else { "Seal" }],
                        "{case}"
                    );
                    a11y.update(ui);
                    assert_eq!(
                        a11y.node(trigger).label().as_deref(),
                        Some(if again { "Confirm again. Seal" } else { "Seal" }),
                        "{case}"
                    );
                };
                let confirm = InputEvent::Confirm {
                    device: ActiveInputDevice::Gamepad,
                    seat: SeatId::PRIMARY,
                };
                check(&ui, false);
                for cancel in [true, false] {
                    ui.dispatch(confirm.clone());
                    for _ in 0..8 {
                        ui.pump(Duration::from_millis(32)).unwrap();
                    }
                    check(&ui, true);
                    assert!(triggers(&mut ui).is_empty());
                    if cancel {
                        ui.dispatch(InputEvent::Cancel {
                            device: ActiveInputDevice::Gamepad,
                            seat: SeatId::PRIMARY,
                        });
                        ui.pump(Duration::ZERO).unwrap();
                        assert!(triggers(&mut ui).is_empty());
                    } else {
                        ui.dispatch(confirm.clone());
                        ui.pump(Duration::from_millis(32)).unwrap();
                        assert_eq!(
                            triggers(&mut ui),
                            [("browse".into(), None, SeatId::PRIMARY)]
                        );
                        if !ready {
                            let caption = ui
                                .tree
                                .node_ids()
                                .find(|&id| {
                                    ui.tree
                                        .text_content(id)
                                        .is_some_and(|s| s.as_str() == "Confirmed")
                                })
                                .unwrap();
                            assert_eq!(
                                ui.tree
                                    .style(ui.tree.parent(caption).unwrap())
                                    .unwrap()
                                    .opacity,
                                1.0
                            );
                        } else {
                            assert!(
                                !ui.tree.node_ids().any(|id| {
                                    ui.tree
                                        .text_content(id)
                                        .is_some_and(|s| s.as_str() == "Confirmed")
                                }),
                                "host-owned ready holds must not start an unrequested confirmation flash"
                            );
                        }
                        ui.pump_until_settled().unwrap();
                    }
                    check(&ui, false);
                }
            }
        }
    }
}

#[test]
fn reduced_motion_hold_waits_for_a_second_discrete_confirmation() {
    let size = (280.0, 150.0);
    let mut ui = mount(
        HUD_IMPORTS,
        r#"hud::HoldAction(hold_duration: 200ms) { on press => emit browse() }"#,
        DataStore::new(),
        size,
    );
    let root = ui.root();
    let mut env = SurfaceEnvironment::new(
        fret_core::layout::ViewportMetrics::new(size.into()),
        96.0,
        1.0,
    );
    env.reduced_motion = Some(true);
    ui.store.set_surface_metrics(&ui.tree, root, env);
    ui.tree.set_reduced_motion(true);
    let trigger = labelled(&ui, "Hold to Confirm");
    let track = part(&ui, "progress");
    let fill = ui.tree.children(track)[0];
    let hold = ui.tree.parent(trigger).unwrap();
    let projection = HoldProgressMount::attach(&ui.tree, ui.mounted().unwrap(), hold).unwrap();
    let caption = ui
        .tree
        .node_ids()
        .find(|&node| {
            ui.tree
                .text_content(node)
                .is_some_and(|text| text.as_str() == "Confirmed")
        })
        .and_then(|text| ui.tree.parent(text))
        .unwrap();
    let opacity = |ui: &FretTester| ui.tree.style(caption).unwrap().opacity;
    assert!(ui.tree.set_focus_in(root, trigger));
    let confirm = InputEvent::Confirm {
        device: ActiveInputDevice::Gamepad,
        seat: SeatId::PRIMARY,
    };
    ui.dispatch(confirm.clone());
    ui.pump(Duration::from_millis(32)).unwrap();
    assert!(projection.project(&mut ui.tree));
    let active_width = ui.tree.visual_bounds(fill).unwrap().width;
    assert_eq!(active_width, ui.tree.bounds(track).unwrap().width);
    assert_eq!(opacity(&ui), 0.0);
    for _ in 0..8 {
        ui.pump(Duration::from_millis(32)).unwrap();
        assert!(projection.project(&mut ui.tree));
        assert_eq!(opacity(&ui), 0.0);
        assert_eq!(ui.tree.visual_bounds(fill).unwrap().width, active_width);
    }
    assert_eq!(ui.tree.state_attr(trigger, "data-state"), Some("ready"));
    assert_eq!(
        ui.tree.semantic_node(trigger).unwrap().label.as_deref(),
        Some("Confirm again. Hold to Confirm")
    );
    assert!(ui.tree.node_ids().any(|id| {
        ui.tree.eligibility(id).is_painted()
            && ui
                .tree
                .text_content(id)
                .is_some_and(|t| t.as_str() == "Confirm again")
    }));
    assert!(triggers(&mut ui).is_empty());
    ui.dispatch(confirm);
    ui.pump(Duration::from_millis(32)).unwrap();
    assert_eq!(opacity(&ui), 1.0);
    assert_eq!(
        triggers(&mut ui),
        [("browse".into(), None, SeatId::PRIMARY)]
    );
}

fn radial_wheel(ui: &FretTester, label: &str) -> NodeId {
    unique(
        ui,
        Finder::Role(SemanticsRole::Menu).and(Finder::Label(label)),
    )
}

fn radial_click(ui: &mut FretTester, wheel: NodeId, offset: [f32; 2]) {
    let [center_x, center_y] = point(ui, wheel);
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        let location = [center_x + offset[0], center_y + offset[1]];
        let reply = ui.dispatch(phase.at(PointerId::Mouse, location));
        assert!(reply.consumed, "{phase:?} at {location:?}: {reply:?}");
    }
    pump(ui);
}

fn radial_confirm(ui: &mut FretTester, wheel: NodeId, seat: SeatId, direction: [f32; 2]) {
    let root = ui.root();
    assert!(ui.tree.set_focus_for_seat(root, seat, wheel));
    let control = ui.base.control(wheel).unwrap();
    assert!(
        ui.base
            .aim_radial_menu(&mut ui.tree, root, seat, control, direction, 0.0)
            .is_some()
    );
    ui.dispatch(InputEvent::Confirm {
        device: ActiveInputDevice::Gamepad,
        seat,
    });
    pump(ui);
}

#[test]
fn radial_pointer_uses_deadzone_and_angle_even_over_labels() {
    let imports = format!(
        "{HUD_IMPORTS}\nextern readonly options: List<hud::RadialItem>\nextern readonly selection: String"
    );
    let mut ui = mount(
        &imports,
        r#"hud::RadialWheel(items: options, value: selection, size: 180, deadzone: 22) {
    on select(id) => emit choose_radial(id)
}"#,
        store([("options", radial_options()), ("selection", "west".into())]),
        (360.0, 270.0),
    );
    let wheel = radial_wheel(&ui, "Action wheel");
    let east = labelled(&ui, "East");
    assert_eq!(ui.tree.hit_test(ui.root(), point(&ui, east)), Some(wheel));
    // Both probes stay inside the Euclidean deadzone (r < 22); the second also exceeds a
    // Manhattan radius (17 + 12 > 22) to prove circular deadzone geometry.
    radial_click(&mut ui, wheel, [18.0, 0.0]);
    assert!(triggers(&mut ui).is_empty());
    assert!(17.0_f32.hypot(12.0) < 22.0 && 17.0 + 12.0 > 22.0);
    radial_click(&mut ui, wheel, [17.0, 12.0]);
    assert!(triggers(&mut ui).is_empty());
    // Also verify a South-sector probe inside the circular deadzone (angle ~54.8 deg, r ~20.81 < 22).
    assert!(12.0_f32.hypot(17.0) < 22.0 && 12.0 + 17.0 > 22.0);
    radial_click(&mut ui, wheel, [12.0, 17.0]);
    assert!(triggers(&mut ui).is_empty());
    radial_click(&mut ui, wheel, [37.0, 38.0]);
    assert_eq!(
        triggers(&mut ui),
        [(
            "choose_radial".into(),
            Some("south".into()),
            SeatId::PRIMARY
        )]
    );
    let mut ui = mount(
        &imports,
        r#"hud::RadialWheel(items: options, value: selection, size: 180, deadzone: 22) {
    on select(id) => emit choose_radial(id)
}"#,
        store([("options", radial_options()), ("selection", "west".into())]),
        (360.0, 270.0),
    );
    let wheel = radial_wheel(&ui, "Action wheel");
    radial_confirm(&mut ui, wheel, SeatId::PRIMARY, [0.37, 0.38]);
    assert_eq!(
        triggers(&mut ui),
        [(
            "choose_radial".into(),
            Some("south".into()),
            SeatId::PRIMARY
        )]
    );
}

#[test]
fn two_radial_instances_in_one_mount_confirm_while_the_first_receipt_is_pending() {
    let imports = format!(
        "{HUD_IMPORTS}\nextern readonly options: List<hud::RadialItem>\nextern seat0: String\nextern seat1: String"
    );
    let mut ui = mount(
        &imports,
        r#"
row(gap: 16px) {
    frame {
        hud::RadialWheel(items: options, value: seat0, label: "Primary wheel", size: 180) {
            on select(id) => emit choose_radial(id)
        }
    }
    frame {
        hud::RadialWheel(items: options, value: seat1, label: "Secondary wheel", size: 180) {
            on select(id) => emit choose_radial(id)
        }
    }
}
"#,
        store([
            ("options", radial_options()),
            ("seat0", "east".into()),
            ("seat1", "east".into()),
        ]),
        (480.0, 270.0),
    );
    let wheels = ["Primary wheel", "Secondary wheel"].map(|label| radial_wheel(&ui, label));
    let paths = ["seat0", "seat1"].map(|name| ui.store.path(name));
    let capture = |ui: &mut FretTester, seat, wheel, selection| {
        let [write] = ui.take_output().into_actions().try_into().unwrap();
        assert!(
            matches!(&write, UiAction::Trigger { payload: Some(value), source, seat: actual_seat, .. }
            if *source == wheel && *actual_seat == seat && value.as_str() == Some(selection))
        );
        write
    };
    radial_confirm(&mut ui, wheels[0], SeatId(0), [0.0, 1.0]);
    let first = capture(&mut ui, SeatId(0), wheels[0], "south");
    assert!(ui.base.edit_key_for_action(&first).is_some());
    radial_confirm(&mut ui, wheels[1], SeatId(1), [-1.0, 0.0]);
    let second = capture(&mut ui, SeatId(1), wheels[1], "west");
    assert!(ui.base.edit_key_for_action(&first).is_some());
    for (write, path, selection) in [(second, paths[1], "west"), (first, paths[0], "south")] {
        let canonical = UiValue::from(selection);
        assert!(ui.store.set(path, canonical.clone()));
        let revision = ui.store.revision(path).unwrap();
        assert!(ui.acknowledge_base_write(
            &write,
            fret_base::WriteOutcome::Accepted {
                canonical,
                revision
            }
        ));
    }
    assert_eq!(
        ui.store.get(paths[0]).and_then(UiValue::as_str),
        Some("south")
    );
    assert_eq!(
        ui.store.get(paths[1]).and_then(UiValue::as_str),
        Some("west")
    );
}

fn assert_hud_cue_profile(item_type: &str, call: &str, event: &str, label: &str) {
    const CUE: &str = "menu_select.wav";
    const CUE_ID: &str = "menu_select";
    let imports = format!(
        "{HUD_IMPORTS}\nextern readonly options: List<hud::{item_type}>\nextern selection: String"
    );
    for configured in [false, true] {
        let radial = label == "Action wheel";
        let config = if configured {
            format!(r#", feedback: {{ asset: "{CUE}", haptic: .light }}"#)
        } else {
            String::new()
        };
        let module = compile_with_cues(
            &imports,
            &format!(
                "{call}{config}) {{ on {event}(id) => emit {action}(id) }}",
                action = if radial { "choose_radial" } else { "choose" }
            ),
            configured.then_some(CUE),
        );
        for gamepad in [false, true] {
            let mut ui = mount_compiled(
                &module,
                store([
                    ("options", rows([hud_item(event, 1, "east", "East")])),
                    ("selection", "old".into()),
                ]),
                (400.0, 420.0),
            );
            let target = if radial {
                radial_wheel(&ui, "Action wheel")
            } else {
                labelled(&ui, label)
            };
            if item_type == "Quest" {
                assert_eq!(ui.tree.semantic_node(target).unwrap().pressed, Some(false));
            }
            let seat = if gamepad { SeatId(1) } else { SeatId::PRIMARY };
            if gamepad && radial {
                radial_confirm(&mut ui, target, seat, [1.0, 0.0]);
            } else if gamepad {
                assert!(ui.tree.set_focus_for_seat(ui.root(), seat, target));
                ui.dispatch(InputEvent::Confirm {
                    device: ActiveInputDevice::Gamepad,
                    seat,
                });
            } else if radial {
                radial_click(&mut ui, target, [45.0, 0.0]);
            } else {
                click(&mut ui, target);
            }
            let (actions, mut cues, _) = ui.take_output().into_parts();
            if radial {
                let write = actions
                    .iter()
                    .find(|action| matches!(action, UiAction::Trigger { .. }))
                    .unwrap();
                let canonical = "east".into();
                let path = ui.store.path("selection");
                assert!(ui.store.set(path, UiValue::clone(&canonical)));
                let revision = ui.store.revision(path).unwrap();
                assert!(ui.acknowledge_base_write(
                    write,
                    fret_base::WriteOutcome::Accepted {
                        canonical,
                        revision
                    }
                ));
                cues.extend(ui.take_output().into_cues());
            }
            if configured {
                let [cue] = cues.as_slice() else {
                    panic!("{label} gamepad={gamepad}: {:?}", cues);
                };
                assert_eq!(cue.cue().0.as_str(), CUE_ID);
                assert_eq!(cue.haptic(), fret_core::input::HapticKind::Light);
                assert_eq!(cue.seat(), seat);
                assert_eq!(
                    cue.trigger(),
                    if radial {
                        fret_core::CueTrigger::ValueChange
                    } else {
                        fret_core::CueTrigger::Click
                    }
                );
            } else {
                assert!(cues.is_empty());
            }
        }
    }
}

#[test]
fn hotbar_cue_profile_keeps_haptics_and_seat_on_activation() {
    assert_hud_cue_profile(
        "HotbarSlot",
        "hud::Hotbar(slots: options",
        "activate",
        "East",
    );
}

#[test]
fn dialog_box_cue_profile_keeps_haptics_and_seat_on_activation() {
    assert_hud_cue_profile(
        "DialogChoice",
        "hud::DialogBox(choices: options",
        "choose",
        "East",
    );
}

#[test]
fn quest_tracker_cue_profile_keeps_haptics_and_seat_on_activation() {
    assert_hud_cue_profile(
        "Quest",
        "hud::QuestTracker(quests: options, show_track: true",
        "track",
        "Track: East",
    );
}

#[test]
fn radial_wheel_cue_profile_keeps_haptics_and_seat_on_activation() {
    assert_hud_cue_profile(
        "RadialItem",
        "hud::RadialWheel(items: options, value: selection, size: 180",
        "select",
        "Action wheel",
    );
}

#[test]
fn builtin_provider_loads_hud_index_directly() {
    let blueprint = crate::package_fixtures::load("@fret_ui/hud_recipes/src/index.fret");
    let manifest = blueprint
        .extract_manifest_with_tags(&tags(ModelInspectorParts::TAG_SPEC))
        .unwrap();
    let exported: Vec<&str> = manifest
        .templates()
        .iter()
        .map(|entry| entry.name().as_str())
        .collect();
    for expected in ["Hotbar", "RadialWheel", "DialogBox", "QuestTracker"] {
        assert!(
            exported.contains(&expected),
            "missing built-in HUD template {expected}; got {exported:?}"
        );
    }
}
