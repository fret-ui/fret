use std::sync::Arc;

use fret_a11y::accesskit::{Action, Invalid, Role};
use fret_core::{KeyCode, NodeId, SeatId, UiAction, layout::Length, semantics::SemanticsRole};
use fret_data::UiValue;
use fret_render::Color;
use fret_test::FretTester;

use super::{AccessFrame, click, keyed, labelled_role, mount, press, replace_text, tick};

const WORKBENCH: &str = r#"
import "@fret_ui/studio"
import { ColorPickerView } from "@fret_ui/studio"
extern readonly locked: Bool
extern popup_open: Bool
extern picker_view: ColorPickerView
extern hex_value: String
action color_show(RowKey?) = "color.show"
"#;

fn publish(ui: &mut FretTester, name: &str, value: impl Into<UiValue>) {
    let path = ui.store.find_path(name).unwrap();
    assert!(ui.store.set(path, value.into()), "publish {name}");
}

fn part(ui: &FretTester, parent: NodeId, name: &str) -> NodeId {
    let mount = ui.mounted().unwrap();
    mount
        .live_nodes()
        .find(|&node| {
            mount.part(node) == Some(name)
                && std::iter::successors(Some(node), |&node| ui.tree.parent(node))
                    .any(|node| node == parent)
        })
        .unwrap_or_else(|| panic!("picker part {name}"))
}

fn picker_view(invalid: Option<&str>, preview: bool) -> UiValue {
    UiValue::Object(Arc::new(
        [
            ("editors".into(), UiValue::Null),
            ("open".into(), true.into()),
            (
                "linear".into(),
                Color::from_linear(4.0, 0.5, 0.25, 1.0).into(),
            ),
            (
                "linear_rgba".into(),
                UiValue::List([4.0, 0.5, 0.25, 1.0].map(UiValue::from).into()),
            ),
            (
                "plane_color".into(),
                Color::from_linear(1.0, 0.125, 0.0625, 1.0).into(),
            ),
            ("hue".into(), 4.0.into()),
            ("saturation".into(), 0.9375.into()),
            ("tone".into(), 1.0.into()),
            ("alpha".into(), 1.0.into()),
            ("red".into(), 1.0.into()),
            ("green".into(), 0.125.into()),
            ("blue".into(), 0.0625.into()),
            ("ev".into(), 2.0.into()),
            ("ev_min".into(), (-8.0).into()),
            ("ev_max".into(), 8.0.into()),
            ("ev_step".into(), 0.25.into()),
            ("plane_x".into(), Length::Percent(93.75).into()),
            ("plane_y".into(), Length::Percent(0.0).into()),
            ("hue_x".into(), Length::Percent(1.0).into()),
            ("alpha_x".into(), Length::Percent(100.0).into()),
            ("ev_x".into(), Length::Percent(62.5).into()),
            ("plane_mode".into(), 0.0.into()),
            ("readout".into(), "hex".into()),
            ("invalid_part".into(), invalid.unwrap_or("").into()),
            ("hex".into(), "#FF8844".into()),
            ("hex_sdr_preview".into(), preview.into()),
            ("sampling".into(), false.into()),
        ]
        .into_iter()
        .collect(),
    ))
}

#[test]
fn workbench_color_default_and_custom_triggers_respect_read_only() {
    for body in [
        r##"
WorkbenchColorPicker(color: #26a, label: "Material tint", read_only: locked, row: 1u64,
    open <=> popup_open, hex <=> hex_value) {
    on open(row: key) => emit color_show(key)
}
"##,
        r##"
WorkbenchColorPicker(color: #26a, label: "Material tint", read_only: locked, row: 1u64,
    attached: false, open <=> popup_open, hex <=> hex_value) {
    on open(row: key) => emit color_show(key)
    fill trigger {
        text("Material tint", w: 150px, h: 32px, selectable: false)
    }
}
"##,
    ] {
        let mut ui = mount(
            WORKBENCH,
            body,
            &[
                ("locked", true.into()),
                ("popup_open", false.into()),
                ("hex_value", "".into()),
            ],
        );
        let trigger = labelled_role(&ui, "Material tint", Some(SemanticsRole::Button));
        assert!(AccessFrame::read(&ui).node(trigger).is_disabled());
        click(&mut ui, trigger);
        assert!(ui.take_output().actions().is_empty());
        let panel = keyed(&ui, "color-picker-panel");
        assert!(!ui.tree.layers().contains(panel));

        let path = ui.store.path("locked");
        assert!(ui.store.set(path, false.into()));
        tick(&mut ui);
        let native = AccessFrame::read(&ui);
        assert!(!native.node(trigger).is_disabled());
        click(&mut ui, trigger);
        let actions = ui.take_output().into_actions();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger { action, payload, seat: SeatId::PRIMARY, .. }]
            if ui.store.action_interner().resolve(*action) == Some("color.show")
                && payload.as_ref() == Some(&UiValue::U64(1))),
            "{actions:?}"
        );
        publish(&mut ui, "popup_open", true);
        tick(&mut ui);
        let native = AccessFrame::read(&ui);
        assert!(ui.tree.layers().contains(panel));
        assert_eq!(native.node(panel).role(), Role::Dialog);
        assert_eq!(native.node(panel).label(), Some("Material tint"));
    }
}

#[test]
fn hdr_hex_error_is_related_to_the_focused_editor_and_escape_rolls_back_the_draft() {
    let mut ui = mount(
        WORKBENCH,
        r##"WorkbenchColorPicker(color: #f84, label: "Emission", read_only: locked,
            open <=> popup_open, picker_view <=> picker_view, hex <=> hex_value)"##,
        &[
            ("locked", false.into()),
            ("popup_open", true.into()),
            ("picker_view", picker_view(None, true)),
            ("hex_value", "#FF8844".into()),
        ],
    );
    let panel = keyed(&ui, "color-picker-panel");
    let hex = part(&ui, panel, "hex");
    assert_eq!(AccessFrame::read(&ui).node(hex).value(), Some("#FF8844"));
    assert!(ui.tree.is_painted(part(&ui, panel, "exposure_track")));
    let root = ui.root();
    assert!(ui.tree.set_focus_in(root, hex));
    replace_text(&mut ui, hex, "#MISMATCH");
    // Validate the actual editor draft while open and the accepted value after dismissal.
    let validate = |ui: &mut FretTester| {
        let shown = ui.store.find_path("popup_open").unwrap();
        let value = if ui.store.get(shown) == Some(&UiValue::Bool(true)) {
            ui.tree.text_edit(hex).unwrap().draft()
        } else {
            let path = ui.store.find_path("hex_value").unwrap();
            ui.store.get(path).unwrap().as_str().unwrap()
        };
        let valid = value.strip_prefix('#').is_some_and(|digits| {
            matches!(digits.len(), 6 | 8) && digits.bytes().all(|b| b.is_ascii_hexdigit())
        });
        publish(
            ui,
            "picker_view",
            picker_view((!valid).then_some("hex"), true),
        );
    };
    validate(&mut ui);
    tick(&mut ui);
    let error = ui
        .tree
        .node_ids()
        .find(|&node| {
            ui.tree
                .text_content(node)
                .is_some_and(|text| text.as_str() == "Enter #RRGGBB or #RRGGBBAA.")
        })
        .unwrap();
    let native = AccessFrame::read(&ui);
    assert_eq!(native.update.focus, native.id(hex));
    assert_eq!(native.node(hex).invalid(), Some(Invalid::True));
    assert_eq!(native.node(hex).error_message(), Some(native.id(error)));
    assert_eq!(
        native.node(error).value(),
        Some("Enter #RRGGBB or #RRGGBBAA.")
    );
    assert_eq!(ui.tree.text_edit(hex).unwrap().draft(), "#MISMATCH");

    press(&mut ui, KeyCode::Escape);
    validate(&mut ui);
    tick(&mut ui);
    let native = AccessFrame::read(&ui);
    assert_eq!(native.node(hex).value(), Some("#FF8844"));
    assert!(native.node(hex).error_message().is_none());
    assert!(native.bridge.published_id(error).is_none());
    assert!(ui.take_output().actions().is_empty());
    let hdr = picker_view(None, true);
    let path = ui.store.path("picker_view");
    for blur in [false, true] {
        assert!(ui.tree.set_focus_in(root, hex));
        replace_text(&mut ui, hex, "#XYZ");
        validate(&mut ui);
        tick(&mut ui);
        assert!(AccessFrame::read(&ui).node(hex).error_message().is_some());
        if blur {
            ui.dispatch(fret_core::InputEvent::WindowFocus(false));
            ui.dispatch(fret_core::InputEvent::WindowFocus(true));
        } else {
            press(&mut ui, KeyCode::Tab);
            assert_ne!(ui.tree.focused(), Some(hex));
        }
        // Cancel the editor before retiring the popup. Blur alone preserves an Enter draft.
        assert!(ui.tree.set_focus_in(root, hex));
        press(&mut ui, KeyCode::Escape);
        let mut actions = ui.take_output().into_actions();
        let shown = ui.store.path("popup_open");
        let reason = if actions.is_empty() {
            // The first Escape belonged to the editor. Dismiss the layer separately.
            assert_eq!(ui.tree.text_edit(hex).unwrap().draft(), "#FF8844");
            press(&mut ui, KeyCode::Escape);
            actions = ui.take_output().into_actions();
            fret_core::ChangeReason::Escape
        } else if blur {
            fret_core::ChangeReason::Blur
        } else {
            fret_core::ChangeReason::Escape
        };
        let close = super::collections::close_transaction(
            &actions,
            shown,
            fret_core::ChangeSource::Keyboard,
            reason,
        );
        super::collections::accept_close(&mut ui, close, shown);
        assert_eq!(ui.store.get(path), Some(&picker_view(Some("hex"), true)));
        let hex_path = ui.store.path("hex_value");
        assert_eq!(
            ui.store.get(hex_path).and_then(UiValue::as_str),
            Some("#FF8844")
        );
        assert!(!ui.tree.layers().contains(panel));
        validate(&mut ui);
        ui.pump(std::time::Duration::from_millis(140)).unwrap();
        publish(&mut ui, "popup_open", true);
        ui.pump(std::time::Duration::from_millis(160)).unwrap();
        assert_eq!(ui.store.get(path), Some(&hdr));
        assert_eq!(AccessFrame::read(&ui).node(hex).value(), Some("#FF8844"));
        assert!(AccessFrame::read(&ui).node(hex).error_message().is_none());
        let actions = ui.take_output().into_actions();
        assert!(actions.is_empty(), "{blur} {actions:?}");
    }
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn sdr_picker_exposes_hex_only_after_the_host_unlocks_its_color_session() {
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
state opened: Bool = false
state picker_view: ColorPickerView = { readout: "hex" }
extern readonly locked: Bool
extern hex_value: String
"#,
        r#"
ColorPickerPopover(
    open <=> opened,
    hex <=> hex_value,
    request_open: true,
    picker_view <=> picker_view,
    read_only: locked,
    label: "Diffuse",
) {
    on open => set opened = true
    on dismiss => set opened = false
}
"#,
        &[("locked", false.into()), ("hex_value", "".into())],
    );
    let panel = keyed(&ui, "color-picker-panel");
    let trigger = labelled_role(&ui, "Diffuse", Some(SemanticsRole::Button));
    AccessFrame::read(&ui).perform(&mut ui, trigger, Action::Click);
    ui.pump_until_settled().unwrap();
    assert!(ui.tree.layers().contains(panel));
    let hex = part(&ui, panel, "hex");
    publish(&mut ui, "locked", true);
    tick(&mut ui);
    assert!(AccessFrame::read(&ui).node(hex).is_read_only());
    publish(&mut ui, "locked", false);
    publish(&mut ui, "hex_value", "#336699");
    tick(&mut ui);
    let native = AccessFrame::read(&ui);
    assert!(!native.node(hex).is_disabled());
    assert_eq!(native.node(hex).value(), Some("#336699"));
    assert!(
        crate::package_fixtures::parts(&ui, "exposure_track")
            .next()
            .is_none()
    );
    let root = ui.root();
    assert!(ui.tree.set_focus_in(root, hex));
    replace_text(&mut ui, hex, "#12345Z");
    press(&mut ui, KeyCode::Escape);
    assert_eq!(AccessFrame::read(&ui).node(hex).value(), Some("#336699"));
    press(&mut ui, KeyCode::Escape);
    ui.pump_until_settled().unwrap();
    assert!(!ui.tree.layers().contains(panel));
    assert_eq!(ui.tree.focused(), Some(trigger));
}

#[test]
fn hdr_channels_allow_rgb_above_one_and_ev_beyond_soft_range() {
    let linear_view = |ev: f64| {
        let mut fields = match picker_view(None, false) {
            UiValue::Object(map) => (*map).clone(),
            _ => unreachable!(),
        };
        fields.insert("readout".into(), "linear".into());
        fields.insert("red".into(), 0.5.into());
        fields.insert("green".into(), 0.5.into());
        fields.insert("blue".into(), 0.5.into());
        fields.insert("ev".into(), ev.into());
        fields.insert("ev_min".into(), (-8.0).into());
        fields.insert("ev_max".into(), 8.0.into());
        fields.insert("ev_step".into(), 0.1.into());
        UiValue::Object(Arc::new(fields))
    };
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
extern popup_open: Bool
extern picker_view: ColorPickerView
extern hex_value: String
struct ChannelReq { channel: ColorChannel; value: Number }
action channel_edit(ChannelReq) = "color.channel"
"#,
        r#"
ColorPickerPopover(
    open <=> popup_open,
    hex <=> hex_value,
    picker_view <=> picker_view,
    hdr: true,
    label: "Emission",
) {
    on channel_change(channel, value) => emit channel_edit({ channel: channel, value: value })
}
"#,
        &[
            ("popup_open", true.into()),
            ("picker_view", linear_view(0.0)),
            ("hex_value", "#FFFFFF".into()),
        ],
    );
    ui.pump_until_settled().unwrap();
    let submit = |ui: &mut FretTester, label: &str, text: &str| -> f64 {
        let editor = labelled_role(ui, label, Some(SemanticsRole::SpinButton));
        click(ui, editor);
        let _ = ui.take_output();
        replace_text(ui, editor, text);
        press(ui, KeyCode::Enter);
        let actions = ui.take_output().into_actions();
        actions
            .iter()
            .find_map(|action| match action {
                UiAction::Trigger {
                    action,
                    payload: Some(UiValue::Object(fields)),
                    ..
                } if ui.store.action_interner().resolve(*action) == Some("color.channel") => {
                    fields.get("value").and_then(UiValue::as_f64)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected color.channel for {label}={text}, got {actions:?}"))
    };
    assert!((submit(&mut ui, "Red", "4.25") - 4.25).abs() < 1e-6);
    assert!((submit(&mut ui, "Exposure in stops", "12.5") - 12.5).abs() < 1e-6);
    publish(&mut ui, "picker_view", linear_view(12.5));
    tick(&mut ui);
    assert!((submit(&mut ui, "Exposure in stops", "-11.0") + 11.0).abs() < 1e-6);

    // SDR mode keeps the [0.0, 1.0] hard clamp on Red.
    let mut sdr = mount(
        r#"
import "@fret_ui/studio"
extern popup_open: Bool
extern picker_view: ColorPickerView
extern hex_value: String
struct ChannelReq { channel: ColorChannel; value: Number }
action channel_edit(ChannelReq) = "color.channel"
"#,
        r#"
ColorPickerPopover(
    open <=> popup_open,
    hex <=> hex_value,
    picker_view <=> picker_view,
    hdr: false,
    label: "Albedo",
) {
    on channel_change(channel, value) => emit channel_edit({ channel: channel, value: value })
}
"#,
        &[
            ("popup_open", true.into()),
            ("picker_view", linear_view(0.0)),
            ("hex_value", "#FFFFFF".into()),
        ],
    );
    sdr.pump_until_settled().unwrap();
    let red = labelled_role(&sdr, "Red", Some(SemanticsRole::SpinButton));
    click(&mut sdr, red);
    let _ = sdr.take_output();
    replace_text(&mut sdr, red, "4.25");
    press(&mut sdr, KeyCode::Enter);
    let actions = sdr.take_output().into_actions();
    let emitted = actions.iter().find_map(|action| match action {
        UiAction::Trigger {
            action,
            payload: Some(UiValue::Object(fields)),
            ..
        } if sdr.store.action_interner().resolve(*action) == Some("color.channel") => {
            fields.get("value").and_then(UiValue::as_f64)
        }
        _ => None,
    });
    assert_eq!(emitted, Some(1.0), "{actions:?}");
}

#[test]
fn workbench_color_picker_dims_locked_mixed_label_and_emits_choose_without_commit() {
    let swatch = Color::from_srgb8(0x33, 0x88, 0xCC, 0xFF);
    let swatches = UiValue::Object(Arc::new(
        [
            (
                "saved".into(),
                UiValue::List(
                    [UiValue::Object(Arc::new(
                        [
                            ("id".into(), UiValue::U64(1)),
                            ("color".into(), swatch.into()),
                            ("display".into(), swatch.into()),
                            ("label".into(), "Sky".into()),
                        ]
                        .into_iter()
                        .collect(),
                    ))]
                    .into(),
                ),
            ),
            ("recent".into(), UiValue::List([].into())),
        ]
        .into_iter()
        .collect(),
    ));
    let mut ui = mount(
        r#"
import "@fret_ui/studio"
extern popup_open: Bool
extern picker_view: ColorPickerView
extern swatches: ColorPickerSwatches
extern hex_value: String
extern readonly is_disabled: Bool
action swatch_choose(Color) = "color.choose"
action swatch_commit(Color) = "color.commit"
"#,
        r#"
WorkbenchColorPicker(
    open <=> popup_open,
    hex <=> hex_value,
    picker_view <=> picker_view,
    swatches <=> swatches,
    disabled: is_disabled,
    mixed: true,
    has_alpha: false,
    label: "Tint",
) {
    on choose(color) => emit swatch_choose(color)
    on commit(color) => emit swatch_commit(color)
}
"#,
        &[
            ("popup_open", false.into()),
            ("picker_view", picker_view(None, false)),
            ("swatches", swatches),
            ("hex_value", "".into()),
            ("is_disabled", true.into()),
        ],
    );
    let mixed_node = ui
        .tree
        .node_ids()
        .find(|&id| {
            ui.tree
                .text_content(id)
                .is_some_and(|text| text.as_str() == "Mixed colors")
        })
        .expect("mixed label");
    let disabled_ink = ui.tree.node_foreground(mixed_node);
    publish(&mut ui, "is_disabled", false);
    publish(&mut ui, "popup_open", true);
    ui.pump_until_settled().unwrap();
    let enabled_ink = ui.tree.node_foreground(mixed_node);
    assert_ne!(disabled_ink, enabled_ink, "locked mixed text must dim");
    assert_eq!(disabled_ink, Color::from_srgb8(0x93, 0x93, 0x9C, 0xFF));

    let sky = labelled_role(&ui, "Sky", Some(SemanticsRole::Button));
    click(&mut ui, sky);
    let actions = ui.take_output().into_actions();
    let names: Vec<_> = actions
        .iter()
        .filter_map(|action| match action {
            UiAction::Trigger { action, .. } => ui.store.action_interner().resolve(*action),
            _ => None,
        })
        .collect();
    assert_eq!(names, vec!["color.choose"], "{actions:?}");
}
