use std::time::Duration;

use fret_a11y::accesskit::{Action, Role, Toggled};
use fret_core::{
    EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, NavDirection, PointerButton, PointerId,
    PseudoState, SeatId, UiAction, input::PointerPhase, semantics::SemanticsRole,
};
use fret_data::UiValue;
use fret_test::{Finder, ddmin};

use super::{
    INDEPENDENT, OFFICIAL, Replay, button, button_gesture_targets, focus, key, mount, part,
    payloads, pointer, set, tab, tap,
};
use crate::skins::common::{node, unique};

#[test]
fn gallery_command_palette_waits_for_the_host_after_one_dismiss_per_close() {
    let mut ui = mount(OFFICIAL, "PaletteGalleryTest");
    let panel = node(&ui, "command_palette_panel");
    let trigger = button(&ui, "Commands");
    focus(&mut ui, trigger);
    set(&mut ui, "showcase.palette_open", true);
    ui.pump_until_settled().unwrap();
    assert!(ui.tree.layers().contains(panel));

    // The first request is vetoed by leaving the accepted value open.
    for _ in 0..2 {
        ui.click(&Finder::Key("command_palette_close"), true)
            .unwrap();
        let actions = ui.take_output().into_actions();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger {
                action, source, seat: SeatId::PRIMARY, surface, payload: None,
                command_context: Some(_), ..
            }] if *source == panel
                && *surface == ui.tree.surface_origin(ui.root())
                && ui.store.action_interner().resolve(*action) == Some("showcase.palette.dismiss")),
            "{actions:?}"
        );
        ui.pump(Duration::from_millis(250)).unwrap();
        assert!(ui.tree.layers().contains(panel));
        assert!(!ui.tree.pseudo_state(panel).contains(PseudoState::EXITING));
        assert!(ui.take_output().actions().is_empty());
    }

    set(&mut ui, "showcase.palette_open", false);
    ui.pump_until_settled().unwrap();
    assert!(!ui.tree.layers().contains(panel));
    assert_eq!(ui.tree.focused(), Some(trigger));
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn command_palette_writable_close_commits_once() {
    for (template, host) in [("PaletteHostTest", true), ("PaletteLocalTest", false)] {
        for escape in [false, true] {
            let mut ui = mount(OFFICIAL, template);
            let panel = node(&ui, "command_palette_panel");
            let trigger = node(&ui, "command_palette_trigger");
            let close = node(&ui, "command_palette_close");
            focus(&mut ui, trigger);
            let path = if host {
                ui.store.find_path("test.palette_open")
            } else {
                let mount = ui.mounted().unwrap();
                mount.local_path(mount.root_instance(), "local_open")
            }
            .unwrap();
            assert!(ui.store.set(path, true.into()));
            ui.pump_until_settled().unwrap();
            assert!(ui.tree.layers().contains(panel));

            if escape {
                ui.dispatch_raw(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
                    repeat: false,
                });
            } else {
                let rect = ui.tree.visual_bounds(close).unwrap();
                let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
                for phase in [
                    PointerPhase::Down(PointerButton::Primary),
                    PointerPhase::Up(PointerButton::Primary),
                ] {
                    ui.dispatch_raw(phase.at(PointerId::Mouse, point));
                }
            }
            let is_commit = |action: &UiAction| {
                matches!(action, UiAction::SetPath {
                    path: target, mode: EditMode::Absolute(UiValue::Bool(false)),
                    phase: EditPhase::Commit, seat: SeatId::PRIMARY, channel: None, ..
                } if *target == path)
            };
            assert_eq!(
                ui.tree
                    .pending_actions()
                    .iter()
                    .filter(|a| is_commit(a))
                    .count(),
                1
            );
            let actions = ui.take_output().into_actions();
            if host {
                assert!(
                    matches!(actions.as_slice(), [action] if is_commit(action)),
                    "{actions:?}"
                );
                assert_eq!(ui.store.get(path), Some(&UiValue::Bool(true)));
                assert!(ui.tree.layers().contains(panel));
                assert!(ui.store.set(path, false.into()));
            } else {
                assert!(actions.is_empty(), "{actions:?}");
                assert_eq!(ui.store.get(path), Some(&UiValue::Bool(false)));
            }
            ui.pump_until_settled().unwrap();
            assert!(!ui.tree.layers().contains(panel));
            assert_eq!(ui.tree.focused(), Some(trigger));
            assert!(ui.take_output().actions().is_empty());
        }
    }
}

#[test]
fn controlled_null_accordion_and_disabled_button_retain_their_nodes() {
    let mut ui = mount(OFFICIAL, "ControlledTest");
    let mut native = Replay::new(&ui);
    let accordion = node(&ui, "accordion_sections");
    let alpha = part(&ui, "accordion_sections", "trigger", 1);
    set(&mut ui, "accordion_value", UiValue::Null);
    native.update(&ui);
    assert_eq!(node(&ui, "accordion_sections"), accordion);
    assert_eq!(part(&ui, "accordion_sections", "trigger", 1), alpha);
    assert_eq!(native.node(alpha).data().is_expanded(), Some(false));
    let id = ui.base.control(accordion).unwrap();
    assert_eq!(
        ui.base.state(id).unwrap().port().mode(),
        fret_base::PortMode::Controlled
    );
    focus(&mut ui, alpha);
    tap(&mut ui, KeyCode::Enter);
    assert_eq!(payloads(&mut ui, "select"), [Some(1_u64.into())]);
    native.update(&ui);
    assert_eq!(native.node(alpha).data().is_expanded(), Some(false));

    let button = button(&ui, "Save");
    for (path, value) in [
        ("blocked", true.into()),
        ("button_action", UiValue::Null),
        ("blocked", false.into()),
        ("button_action", "press".into()),
    ] {
        set(&mut ui, path, value);
        native.update(&ui);
        assert_eq!(
            unique(
                &ui,
                Finder::Role(SemanticsRole::Button).and(Finder::Label("Save"))
            ),
            button
        );
        assert!(ui.take_output().actions().is_empty());
    }
    focus(&mut ui, button);
    key(&mut ui, KeyCode::Space, false);
    assert!(ui.take_output().actions().is_empty());
    key(&mut ui, KeyCode::Space, true);
    assert_eq!(payloads(&mut ui, "press"), [Some("save".into())]);
}

#[test]
fn studio_parts_keep_activation_projection_styling_and_tab_order() {
    let mut ui = mount(OFFICIAL, "StudioTest");
    let mut native = Replay::new(&ui);
    let button = node(&ui, "icon_button");
    let wrapper = node(&ui, "icon_button_control");
    assert_eq!(ui.base.part_owner(button).unwrap().part().0, "trigger");
    assert_eq!(ui.base.part_owner(wrapper).unwrap().part().0, "item");
    focus(&mut ui, button);
    tap(&mut ui, KeyCode::Space);
    assert_eq!(payloads(&mut ui, "press"), [Some("studio".into())]);

    let before = node(&ui, "before");
    let after = node(&ui, "after");
    let selected = part(&ui, "tabs", "tab", 2);
    let dirty = part(&ui, "tabs", "dirty_indicator", 2);
    for name in ["data-dirty", "data-closable"] {
        assert_eq!(ui.tree.state_attr(dirty, name), Some("true"));
    }
    assert!(Finder::Label("Close b").find(&ui.snapshot()).is_empty());
    focus(&mut ui, selected);
    ui.pump(Duration::ZERO).unwrap();
    native.update(&ui);
    let close = part(&ui, "tabs", "close", 2);
    for name in ["data-dirty", "data-closable"] {
        assert_eq!(ui.tree.state_attr(close, name), Some("true"));
    }
    assert!(native.node(close).data().supports_action(Action::Focus));
    for backward in [false, true] {
        let (start, end) = if backward {
            (after, before)
        } else {
            (before, after)
        };
        focus(&mut ui, start);
        tab(&mut ui, backward);
        assert_eq!(ui.tree.focused(), Some(selected));
        tab(&mut ui, backward);
        assert_eq!(ui.tree.focused(), Some(end));
    }
    assert!(ui.take_output().actions().is_empty());

    let toggle = unique(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Inspector")),
    );
    let toggle_style = ui.tree.box_model(toggle).unwrap();
    let body = crate::package_fixtures::part(&ui, "content");
    assert_eq!(toggle_style.content().x - toggle_style.padding().x, 9.0);
    let body_style = ui.tree.box_model(body).unwrap();
    assert_eq!(body_style.content().y - body_style.padding().y, 13.0);
    assert_eq!(native.node(toggle).data().is_expanded(), Some(true));
    focus(&mut ui, toggle);
    tap(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree
            .semantic_flags(body)
            .contains(fret_core::semantics::SemanticsFlags::HIDDEN)
    );
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn accesskit_and_keyboard_tab_focus_do_not_activate_or_select_forwarded_headers() {
    let mut ui = mount(OFFICIAL, "AutomaticTest");
    let mut native = Replay::new(&ui);
    let first = node(&ui, "tab_a");
    let middle = node(&ui, "tab_b");
    let last = node(&ui, "tab_c");
    let destination = node(&ui, "destination");
    ui.tree.set_forward_focus(
        last,
        Some(fret_core::behaviors::NavTarget::Key("destination".into())),
    );
    assert!(native.deliver(&mut ui, last, Action::Focus));
    assert_eq!(ui.tree.focused(), Some(destination));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.take_output().actions().is_empty());
    focus(&mut ui, middle);
    tap(&mut ui, KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(destination));
    assert!(ui.take_output().actions().is_empty());

    for expected in [vec![Some(1_u64.into())], Vec::new()] {
        assert!(native.deliver(&mut ui, first, Action::Focus));
        assert_eq!(ui.tree.focused(), Some(first));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(payloads(&mut ui, "select"), expected);
        native.update(&ui);
    }
}

#[test]
fn disclosures_replay_expanded_state_and_read_only_visual_projection() {
    for source in [OFFICIAL, INDEPENDENT] {
        let mut ui = mount(source, "DisclosureTest");
        let toggle = node(&ui, "collapsible_toggle");
        let body = node(&ui, "collapsible_body");
        let mut native = Replay::new(&ui);
        assert_eq!(native.node(toggle).data().is_expanded(), Some(false));
        assert!(native.bridge.published_id(body).is_none());
        assert!(native.deliver(&mut ui, toggle, Action::Expand));
        ui.pump(Duration::ZERO).unwrap();
        native.update(&ui);
        assert_eq!(native.node(toggle).data().is_expanded(), Some(true));
        assert_eq!(
            native.node(toggle).data().controls(),
            [native.node(body).locate().0]
        );
        let root = "accordion_sections";
        let alpha = part(&ui, root, "trigger", 1);
        let gamma = part(&ui, root, "trigger", 3);
        for multiple in [true, false] {
            set(&mut ui, "multiple", multiple);
            native.update(&ui);
            for (trigger, key, open) in [(alpha, 1, true), (gamma, 3, multiple)] {
                let section = ui.tree.parent(ui.tree.parent(trigger).unwrap()).unwrap();
                let mark = if source == OFFICIAL {
                    ui.tree.find_by_key(trigger, "accordion_glyph").unwrap()
                } else {
                    ui.tree.find_by_key(section, "accordion_mark").unwrap()
                };
                let entry = native.node(trigger);
                assert_eq!(entry.role(), Role::Button);
                assert_eq!(entry.data().is_expanded(), Some(open));
                ui.pump_until_settled().unwrap();
                let angle = ui.tree.transform(mark).map_or(0.0, |t| t.rotation);
                let expected = if open { std::f32::consts::PI } else { 0.0 };
                assert!(
                    (angle - expected).abs() < 0.05,
                    "angle={angle} expected={expected}"
                );
                if open {
                    let content = part(&ui, root, "content", key);
                    assert_eq!(entry.data().controls(), [native.id(content)]);
                }
                let heading = native.node(ui.tree.parent(trigger).unwrap());
                assert_eq!(heading.role(), Role::Heading);
                assert_eq!(heading.data().level(), Some(4));
            }
        }
        focus(&mut ui, alpha);
        tap(&mut ui, KeyCode::Enter);
        native.update(&ui);
        let active = native.node(alpha);
        assert_eq!(active.data().is_expanded(), Some(true));
        assert!(!active.data().supports_action(Action::Collapse));
        assert_eq!(ui.tree.focused(), Some(alpha));
    }
}

#[test]
fn button_and_hold_skins_deliver_one_payload_after_a_valid_press() {
    for source in [OFFICIAL, INDEPENDENT] {
        let mut ui = mount(source, "ButtonsTest");
        let (button, hold, child) = button_gesture_targets(&ui, source);
        let mut native = Replay::new(&ui);
        for target in [button, hold] {
            let target = native.node(target);
            assert_eq!(target.role(), Role::Button);
            assert_eq!(target.data().toggled(), None);
            assert!(target.data().supports_action(Action::Click));
        }

        focus(&mut ui, button);
        key(&mut ui, KeyCode::Space, false);
        assert!(payloads(&mut ui, "press").is_empty());
        key(&mut ui, KeyCode::Space, true);
        assert_eq!(payloads(&mut ui, "press"), [Some("save".into())]);

        for cancel in [true, false] {
            focus(&mut ui, hold);
            pointer(&mut ui, child, PointerPhase::Down(PointerButton::Primary));
            for millis in [50, 49] {
                ui.pump(Duration::from_millis(millis)).unwrap();
            }
            assert_eq!(ui.tree.state_attr(hold, "data-state"), Some("holding"));
            assert!(payloads(&mut ui, "press").is_empty());
            if cancel {
                focus(&mut ui, button);
            }
            ui.pump(Duration::from_millis(1)).unwrap();
            pointer(&mut ui, child, PointerPhase::Up(PointerButton::Primary));
            if cancel {
                assert!(payloads(&mut ui, "press").is_empty());
            } else {
                assert_eq!(payloads(&mut ui, "press"), [Some("commit".into())]);
            }
            native.update(&ui);
        }
        assert!(native.deliver(&mut ui, hold, Action::Click));
        for _ in 0..2 {
            ui.pump(Duration::from_millis(50)).unwrap();
        }
        assert_eq!(ui.tree.state_attr(hold, "data-state"), Some("ready"));
        assert!(payloads(&mut ui, "press").is_empty());
        assert!(native.deliver(&mut ui, hold, Action::Click));
        assert_eq!(payloads(&mut ui, "press"), [Some("commit".into())]);
    }
}

#[test]
fn choices_replay_accepted_state_and_controlled_roving() {
    for source in [OFFICIAL, INDEPENDENT] {
        let mut ui = mount(source, "ChoicesTest");
        let mut native = Replay::new(&ui);
        let toggle = node(&ui, "toggle_trigger");
        let toggle_a = part(&ui, "toggle_group", "item", 1);
        let toggle_c = part(&ui, "toggle_group", "item", 3);
        let checkbox = node(&ui, "checkbox");
        let glyph = node(&ui, "checkbox_glyph");
        let all = node(&ui, "checkbox_group_all");
        let group = node(&ui, "checkbox_group");
        let switch = node(&ui, "switch");
        let thumb = node(&ui, "switch_thumb");
        for (node, role, state) in [
            (toggle, Role::Button, Toggled::False),
            (toggle_a, Role::Button, Toggled::True),
            (toggle_c, Role::Button, Toggled::False),
            (checkbox, Role::CheckBox, Toggled::Mixed),
            (all, Role::CheckBox, Toggled::Mixed),
            (switch, Role::Switch, Toggled::False),
        ] {
            let entry = native.node(node);
            assert_eq!(entry.role(), role);
            assert_eq!(entry.data().toggled(), Some(state));
        }
        assert_eq!(native.node(group).data().toggled(), None);
        assert_eq!(ui.tree.state_attr(glyph, "data-state"), Some("mixed"));
        focus(&mut ui, checkbox);
        tap(&mut ui, KeyCode::Enter);
        native.update(&ui);
        assert_eq!(native.node(checkbox).data().toggled(), Some(Toggled::Mixed));
        tap(&mut ui, KeyCode::Space);
        assert_eq!(ui.tree.state_attr(glyph, "data-state"), Some("checked"));
        for (target, on) in [
            (toggle, true),
            (toggle_c, true),
            (all, true),
            (toggle, false),
        ] {
            assert!(native.deliver(&mut ui, target, Action::Click));
            ui.pump(Duration::ZERO).unwrap();
            native.update(&ui);
            assert_eq!(
                native.node(target).data().toggled(),
                Some(if on { Toggled::True } else { Toggled::False })
            );
        }
        assert_eq!(native.node(toggle_a).data().toggled(), Some(Toggled::False));
        assert_eq!(
            native
                .node(part(&ui, "checkbox_group", "item", 2))
                .data()
                .toggled(),
            Some(Toggled::False)
        );

        for (value, checked) in [
            (true.into(), true),
            (UiValue::Null, true),
            ("mixed".into(), true),
            (false.into(), false),
        ] {
            if !matches!(value, UiValue::Bool(_)) {
                let enabled = ui.store.find_path("enabled").unwrap();
                assert!(!ui.store.set(enabled, value.clone()), "accepted {value:?}");
                assert_eq!(ui.store.get(enabled), Some(&UiValue::Bool(checked)));
            } else {
                set(&mut ui, "enabled", value);
            }
            native.update(&ui);
            assert_eq!(
                native.node(switch).data().toggled(),
                Some(if checked {
                    Toggled::True
                } else {
                    Toggled::False
                })
            );
            assert_eq!(
                ui.tree.state_attr(thumb, "data-state"),
                Some(if checked { "on" } else { "off" })
            );
        }

        let before = node(&ui, "before");
        let alpha = part(&ui, "radio_options", "item", 1);
        let gamma = part(&ui, "radio_options", "item", 3);
        let gamma_dot = ui.tree.find_by_key(gamma, "radio_dot").unwrap();
        assert_eq!(
            native.node(node(&ui, "radio_options")).role(),
            Role::RadioGroup
        );
        focus(&mut ui, before);
        tap(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(alpha));
        tap(&mut ui, KeyCode::Arrow(NavDirection::Down));
        assert_eq!(ui.tree.focused(), Some(gamma));
        tap(&mut ui, KeyCode::Enter);
        native.update(&ui);
        assert_eq!(native.node(gamma).role(), Role::RadioButton);
        assert_eq!(native.node(gamma).data().toggled(), Some(Toggled::False));
        assert_eq!(
            ui.tree.state_attr(gamma_dot, "data-state"),
            Some("unchecked")
        );
        focus(&mut ui, alpha);
        set(&mut ui, "radio_selection", 3_u64);
        focus(&mut ui, before);
        tap(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(gamma));
        native.update(&ui);
        assert_eq!(native.node(gamma).data().toggled(), Some(Toggled::True));
        assert_eq!(ui.tree.state_attr(gamma_dot, "data-state"), Some("checked"));
    }
}

#[derive(Clone, Copy, Debug)]
enum ControlOp {
    Disclosure,
    AccordionMode(bool),
    SpaceDown,
    SpaceUp,
    HoldDown,
    Tick,
    HoldUp,
    CancelHold,
    Toggle,
    SelectToggle(bool),
    Check,
    CheckAll,
    Switch(bool),
    Radio(bool),
}

fn replay_controls(source: &str, ops: &[ControlOp]) -> Result<(), &'static str> {
    use ControlOp::*;
    let mut disclosure = mount(source, "DisclosureTest");
    let mut buttons = mount(source, "ButtonsTest");
    let mut choices = mount(source, "ChoicesTest");
    let (mut disclosure_tree, mut buttons_tree, mut choices_tree) = (
        Replay::new(&disclosure),
        Replay::new(&buttons),
        Replay::new(&choices),
    );
    let (mut open, mut gamma_open, mut armed, mut hold) = (false, true, false, None);
    let (mut toggled, mut gamma, mut checked, mut all, mut switch, mut radio) =
        (false, false, Toggled::Mixed, Toggled::Mixed, false, false);
    let (button, hold_target, caption) = button_gesture_targets(&buttons, source);
    let disclosure_toggle = node(&disclosure, "collapsible_toggle");
    let alpha_fold = part(&disclosure, "accordion_sections", "trigger", 1);
    let gamma_fold = part(&disclosure, "accordion_sections", "trigger", 3);
    let toggle = node(&choices, "toggle_trigger");
    let checkbox = node(&choices, "checkbox");
    let parent = node(&choices, "checkbox_group_all");
    let switch_node = node(&choices, "switch");
    let gamma_toggle = part(&choices, "toggle_group", "item", 3);
    let alpha_radio = part(&choices, "radio_options", "item", 1);
    let gamma_radio = part(&choices, "radio_options", "item", 3);
    let before = node(&choices, "before");
    let state = |value| if value { Toggled::True } else { Toggled::False };
    for &op in ops {
        let mut expected = None;
        match op {
            Disclosure => {
                open = !open;
                let action = if open {
                    Action::Expand
                } else {
                    Action::Collapse
                };
                if !disclosure_tree.deliver(&mut disclosure, disclosure_toggle, action) {
                    return Err("could not activate disclosure through AccessKit");
                }
            }
            AccordionMode(value) => {
                gamma_open &= value;
                set(&mut disclosure, "multiple", value);
            }
            SpaceDown => {
                focus(&mut buttons, button);
                hold = None;
                key(&mut buttons, KeyCode::Space, false);
                armed = true;
            }
            SpaceUp => {
                key(&mut buttons, KeyCode::Space, true);
                expected = std::mem::take(&mut armed).then_some("save");
            }
            HoldDown if hold.is_none() => {
                focus(&mut buttons, hold_target);
                armed = false;
                pointer(
                    &mut buttons,
                    caption,
                    PointerPhase::Down(PointerButton::Primary),
                );
                hold = Some(false);
            }
            Tick => {
                for _ in 0..2 {
                    buttons.pump(Duration::from_millis(50)).unwrap();
                }
                if hold == Some(false) {
                    hold = Some(true);
                    expected = Some("commit");
                }
            }
            HoldUp => {
                pointer(
                    &mut buttons,
                    caption,
                    PointerPhase::Up(PointerButton::Primary),
                );
                hold = None;
            }
            CancelHold => {
                focus(&mut buttons, button);
                buttons.dispatch(InputEvent::PointerCancel {
                    id: PointerId::Mouse,
                });
                hold = None;
                armed = false;
            }
            Toggle | SelectToggle(_) | Check | CheckAll => {
                let target = match op {
                    Toggle => {
                        toggled = !toggled;
                        toggle
                    }
                    SelectToggle(value) => {
                        gamma = value;
                        part(
                            &choices,
                            "toggle_group",
                            "item",
                            if value { 3_u64 } else { 1_u64 },
                        )
                    }
                    Check => {
                        checked = state(checked != Toggled::True);
                        checkbox
                    }
                    _ => {
                        all = state(all != Toggled::True);
                        parent
                    }
                };
                if !choices_tree.deliver(&mut choices, target, Action::Click) {
                    return Err("could not activate choice through AccessKit");
                }
            }
            Switch(value) => {
                switch = value;
                set(&mut choices, "enabled", value);
            }
            Radio(value) => {
                radio = value;
                set(
                    &mut choices,
                    "radio_selection",
                    if value { 3_u64 } else { 1_u64 },
                );
                focus(&mut choices, before);
                tab(&mut choices, false);
                if choices.tree.focused() != Some(if radio { gamma_radio } else { alpha_radio }) {
                    return Err("radio Tab entry does not follow the selected option");
                }
            }
            HoldDown => {}
        }
        for (ui, tree) in [
            (&mut disclosure, &mut disclosure_tree),
            (&mut buttons, &mut buttons_tree),
            (&mut choices, &mut choices_tree),
        ] {
            ui.pump(Duration::ZERO).unwrap();
            tree.update(ui);
        }
        if !disclosure.take_output().actions().is_empty()
            || !choices.take_output().actions().is_empty()
        {
            return Err("a local edit emitted a host action");
        }
        if payloads(&mut buttons, "press")
            != expected
                .into_iter()
                .map(|value| Some(UiValue::from(value)))
                .collect::<Vec<_>>()
        {
            return Err("button gesture emitted the wrong actions");
        }
        for (node, expanded) in [
            (disclosure_toggle, open),
            (alpha_fold, true),
            (gamma_fold, gamma_open),
        ] {
            if disclosure_tree.node(node).data().is_expanded() != Some(expanded) {
                return Err("expanded state diverged in the incremental tree");
            }
        }
        for (node, expected) in [
            (toggle, state(toggled)),
            (gamma_toggle, state(gamma)),
            (checkbox, checked),
            (parent, all),
            (switch_node, state(switch)),
            (gamma_radio, state(radio)),
        ] {
            if choices_tree.node(node).data().toggled() != Some(expected) {
                return Err("choice state diverged in the incremental tree");
            }
        }
    }
    Ok(())
}

fn replay_shrinkable_disclosure_button_and_choice_sequences(name: &str, source: &str) {
    use ControlOp::*;
    for ops in [
        &[
            Disclosure,
            AccordionMode(false),
            SpaceDown,
            SpaceUp,
            HoldDown,
            CancelHold,
            Tick,
            Disclosure,
            HoldDown,
            Tick,
            HoldUp,
        ][..],
        &[
            Check,
            Toggle,
            SelectToggle(true),
            CheckAll,
            Switch(true),
            Radio(true),
            CheckAll,
            AccordionMode(false),
            Radio(false),
            SelectToggle(false),
            Switch(false),
            AccordionMode(true),
            Check,
            Toggle,
        ],
        &[
            HoldDown, HoldUp, Tick, SpaceDown, SpaceUp, Disclosure, CheckAll, HoldDown, Tick,
            HoldUp, SpaceUp,
        ],
    ] {
        if let Err(failure) = replay_controls(source, ops) {
            let minimal = ddmin(ops, |candidate| {
                replay_controls(source, candidate) == Err(failure)
            })
            .unwrap();
            panic!("{name}: {failure}; minimized operations: {minimal:?}");
        }
    }
}

#[test]
fn official_skin_replays_shrinkable_disclosure_button_and_choice_sequences() {
    replay_shrinkable_disclosure_button_and_choice_sequences("official", OFFICIAL);
}

#[test]
fn independent_skin_replays_shrinkable_disclosure_button_and_choice_sequences() {
    replay_shrinkable_disclosure_button_and_choice_sequences("independent", INDEPENDENT);
}
