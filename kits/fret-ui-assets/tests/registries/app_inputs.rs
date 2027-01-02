use std::{path::PathBuf, time::Duration};

use fret_core::{
    ChangeReason, ChangeSource, CueId, CueTrigger, HapticKind, InputEvent, KeyCode, NodeId,
    PseudoState, behaviors::LayerKind, semantics::SemanticsRole,
};
use fret_data::{DataStore, UiValue};
use fret_test::{Finder, FretTester, check_a11y_invariants};

use crate::{
    craft_harness::{contrast_over, key_down as key, luminance, mount_tracked},
    fixtures::{
        ExpectedWrite, RegistryFixture, accept_write, assert_trigger, keyed,
        mount_registry_fixture, mounted_path, tags, text,
    },
    gallery::{APP_SIZE, mount_gallery, revision},
    package_fixtures,
    palette::registry_palette,
};

#[test]
fn combobox_field_blocks_submit_and_focuses_the_trigger() {
    let mut store = DataStore::new();
    let error = store.path("error");
    assert!(store.set(error, text("")));
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)
import { Combobox, Form, Input } from "@fret_ui/app/core"
extern readonly error: String
action submitted()
export component Fixture() {
    state region: RowKey? = null
    Form(label: "Deploy", show_submit: true) {
        on submit => emit submitted()
        Combobox(label: "Region", value <=> region, error: error, required: true,
            items: [{id: 1u64, label: "East"}], test_id: "region") {
            fill error { text("Check the region", key: "region_error", selectable: true) }
        }
        Input(label: "Name", required: true, value: "Atlas")
    }
}
"#
        .into(),
        (320.0, 300.0),
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let submit = Finder::Label("Submit").and(Finder::Role(SemanticsRole::Button));
    let [field] = Finder::TestId("region").find(&ui.snapshot())[..] else {
        panic!("missing Combobox Field");
    };
    let [trigger] = Finder::Label("Region")
        .and(Finder::Role(SemanticsRole::ComboBox))
        .find(&ui.snapshot())[..]
    else {
        panic!("missing Combobox trigger");
    };
    let alert = ui.tree.find_by_key(field, "field_error").unwrap();
    let assert_error = |ui: &FretTester, visible| {
        let alerts = Finder::Role(SemanticsRole::Alert).find(&ui.snapshot());
        assert_eq!(alerts, if visible { vec![alert] } else { vec![] });
        assert_eq!(
            ui.tree.style(alert).unwrap().opacity,
            if visible { 1.0 } else { 0.0 }
        );
        assert_eq!(
            ui.tree.semantic_error_message_target(trigger),
            visible.then_some(alert)
        );
        assert_eq!(
            ui.tree.semantic_node(trigger).unwrap().described_by,
            visible.then_some(alert)
        );
        check_a11y_invariants(&ui.snapshot()).unwrap();
    };
    assert_error(&ui, false);
    ui.click(&submit, true).unwrap();
    assert!(ui.take_output().actions().is_empty());
    assert_eq!(ui.tree.focused(), Some(trigger));
    assert_error(&ui, true);

    key(&mut ui, KeyCode::Arrow(fret_core::NavDirection::Down));
    ui.pump_until_settled().unwrap();
    ui.click(
        &Finder::Label("East").and(Finder::Role(SemanticsRole::Option)),
        true,
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
    assert_error(&ui, false);

    assert!(ui.store.set(error, text("Region is unavailable")));
    ui.pump(Duration::ZERO).unwrap();
    ui.click(&submit, true).unwrap();
    assert!(ui.take_output().actions().is_empty());
    assert_error(&ui, true);
    assert_eq!(ui.tree.focused(), Some(trigger));
    assert!(ui.store.set(error, text("")));
    ui.pump(Duration::ZERO).unwrap();
    assert_error(&ui, false);

    let control = ui.base.control(field).unwrap();
    let validation = ui
        .base
        .begin_field_validation(&mut ui.tree, control)
        .unwrap();
    ui.click(&submit, true).unwrap();
    assert!(ui.take_output().actions().is_empty());
    assert!(ui.base.resolve_field_validation(
        &mut ui.tree,
        validation,
        Err(fret_base::WriteRejection::new(
            "server".into(),
            "Region could not be validated".into()
        ))
    ));
    ui.pump(Duration::ZERO).unwrap();
    assert_error(&ui, true);
    let validation = ui
        .base
        .begin_field_validation(&mut ui.tree, control)
        .unwrap();
    assert!(
        ui.base
            .resolve_field_validation(&mut ui.tree, validation, Ok(()))
    );
    ui.pump(Duration::ZERO).unwrap();
    assert_error(&ui, false);
    ui.click(&submit, true).unwrap();
    let output = ui.take_output();
    let [submission] = output.actions() else {
        panic!("{output:?}");
    };
    assert!(
        matches!(submission, fret_core::UiAction::Trigger { action, .. }
        if ui.store.action_interner().resolve(*action) == Some("submitted"))
    );
}

#[test]
fn reserve_message_mode_hides_custom_errors_until_invalid() {
    let mut store = DataStore::new();
    let error = store.path("error");
    assert!(store.set(error, text("")));
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)
import { Field, FieldGroup, Form } from "@fret_ui/app/core"
extern readonly error: String
component Custom(mode: FieldMessageMode?, id: String) {
    Field(label: id, message_mode: mode, error: error, test_id: id) {
        fill error {
            col(key: "custom_reserve_error") {
                text("Fix this field", selectable: true)
                text("Review the supplied value", selectable: true)
            }
        }
        text_input(w: 100%, h: 32dp, a11y_label: id)
    }
}
import { FieldMessageMode } from "@fret_ui/app/core"
export component Fixture() {
    col(w: 100%, gap: 8dp) {
        Custom(mode: .Reserve, id: "direct")
        Form(label: "Form", show_submit: true) {
            Custom(mode: null, id: "form")
            FieldGroup(title: "Inherit") { Custom(mode: null, id: "inherited_group") }
        }
        FieldGroup(title: "Group", message_mode: .Reserve) { Custom(mode: null, id: "group") }
    }
}
"#
        .into(),
        (380.0, 640.0),
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let fields = ["direct", "form", "inherited_group", "group"]
        .map(|id| Finder::TestId(id).find(&ui.snapshot())[0]);
    let heights = fields.map(|field| ui.tree.bounds(field).unwrap().height);
    let glyphs_without_errors = ui.draw_list().glyphs().len();
    for (message, visible) in [("", false), ("Invalid", true), ("", false)] {
        let _ = ui.store.set(error, text(message));
        ui.pump(Duration::ZERO).unwrap();
        for (field, height) in fields.into_iter().zip(heights) {
            let alert = ui.tree.find_by_key(field, "field_error").unwrap();
            assert_eq!(
                ui.tree.style(alert).unwrap().opacity,
                if visible { 1.0 } else { 0.0 }
            );
            assert_eq!(ui.tree.bounds(field).unwrap().height, height);
        }
        let glyphs = ui.draw_list().glyphs().len();
        if visible {
            assert!(glyphs > glyphs_without_errors);
        } else {
            assert_eq!(glyphs, glyphs_without_errors);
        }
        assert_eq!(
            Finder::Role(SemanticsRole::Alert)
                .find(&ui.snapshot())
                .len(),
            if visible { 4 } else { 0 }
        );
        check_a11y_invariants(&ui.snapshot()).unwrap();
    }
}

fn check_pointer_cue(tester: &mut FretTester, label: &str, action: &str, uri: &str) -> NodeId {
    let finder = Finder::Label(label).and(Finder::Role(SemanticsRole::Button));
    let [node] = finder.find(&tester.snapshot()).try_into().unwrap();
    tester.click(&finder, true).unwrap();
    let output = tester.take_output();
    assert_trigger(tester, output.actions(), node, action);
    let [cue] = output.cues() else {
        panic!("unexpected cues: {:?}", output.cues())
    };
    assert_eq!((cue.source(), cue.trigger()), (node, CueTrigger::Click));
    assert_eq!(cue.cue(), &CueId(uri.into()));
    assert_eq!(cue.haptic(), HapticKind::Light);
    node
}

#[test]
fn official_checkbox_and_switch_parts_follow_the_shared_value() {
    use fret_core::semantics::SemanticsFlags;

    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "winner.fret",
        r#"@fret(1)

import { Checkbox, Switch, light } from "@fret_ui/app"

extern checkbox_value: Bool?

extern switch_value: Bool

export component Fixture() {
    col(w: 240px, h: 200px) @theme(apply: light) {
        Checkbox &check(checked <=> checkbox_value)
        Switch &sw(checked <=> switch_value)
    }
}
"#
        .into(),
    );
    let mut store = DataStore::new();
    let check_value = store.path("checkbox_value");
    let switch_value = store.path("switch_value");
    for path in [check_value, switch_value] {
        assert!(store.set(path, true.into()));
    }
    let source = pack.load("winner.fret");
    let mut tester = mount_tracked(source, "Fixture", (240., 200.), &tags(), store);
    tester.pump(Duration::ZERO).unwrap();
    let checkbox = keyed(&tester, "checkbox");
    let switch = keyed(&tester, "switch");
    let indicator = package_fixtures::part(&tester, "indicator");
    let thumb = package_fixtures::part(&tester, "thumb");
    let paint = registry_palette("app", "light");
    let rest_x = tester.tree.bounds(thumb).unwrap().x;
    let checked_x = tester.tree.visual_bounds(thumb).unwrap().x;
    assert!(checked_x > rest_x);
    assert_eq!(
        tester.tree.style(indicator).unwrap().background,
        paint("$accent.selection")
    );
    assert_eq!(
        tester.tree.style(thumb).unwrap().background,
        paint("$text.on-selection")
    );
    let glyph = tester
        .tree
        .find_by_key(indicator, "checkbox_glyph")
        .unwrap();
    assert!(matches!(
        tester.tree.kind(glyph),
        Some(fret_core::NodeKind::Icon(_))
    ));
    assert_eq!(tester.tree.style(glyph).unwrap().opacity, 1.0);
    for (control, path) in [(checkbox, check_value), (switch, switch_value)] {
        assert!(
            tester
                .tree
                .semantic_flags(control)
                .contains(SemanticsFlags::CHECKED)
        );
        assert_eq!(
            tester
                .mounted()
                .unwrap()
                .write_binding(control, "value")
                .unwrap()
                .path(),
            path
        );
    }

    tester.click(&Finder::Key("switch"), true).unwrap();
    accept_write(
        &mut tester,
        switch,
        switch_value,
        false,
        ExpectedWrite::Base(true.into()),
        (ChangeSource::Mouse, ChangeReason::TriggerToggle),
    );
    // Publish the accepted setting on the checkbox's nullable channel as well.
    let accepted = tester.store.get(switch_value).unwrap().clone();
    assert!(tester.store.set(check_value, accepted));
    tester.pump(Duration::ZERO).unwrap();
    tester.pump(Duration::from_millis(60)).unwrap();
    assert_eq!(
        tester.tree.find_by_key(indicator, "checkbox_glyph"),
        Some(glyph)
    );
    let opacity = tester.tree.style(glyph).unwrap().opacity;
    assert!(opacity > 0.0 && opacity < 1.0, "mid-fade opacity {opacity}");
    let in_flight = tester.tree.visual_bounds(thumb).unwrap().x;
    assert!(in_flight > rest_x && in_flight < checked_x);
    tester.tree.set_reduced_motion(true);
    assert_eq!(tester.tree.style(glyph).unwrap().opacity, 0.0);
    assert_eq!(tester.tree.visual_bounds(thumb).unwrap().x, rest_x);
    assert_ne!(
        tester.tree.style(indicator).unwrap().background,
        paint("$accent.primary")
    );
    assert_eq!(
        tester.tree.style(thumb).unwrap().background,
        paint("$text.on-selection")
    );
    for control in [checkbox, switch] {
        assert!(
            !tester
                .tree
                .semantic_flags(control)
                .contains(SemanticsFlags::CHECKED)
        );
    }
}

#[test]
fn app_form_publishes_edits_and_accessible_names_without_host_glue() {
    let mut pack = RegistryFixture::read("app");
    let source = revision(&mut pack, "light", APP_SIZE, false);
    let manifest = source
        .clone()
        .compile(&tags())
        .unwrap()
        .manifest("Fixture")
        .unwrap();
    for name in ["stop", "option", "value"] {
        assert!(
            !manifest
                .read_paths()
                .iter()
                .any(|entry| entry.name() == name),
            "leaked {name}"
        );
    }
    let mut tester = mount_gallery(source, APP_SIZE, false);
    check_pointer_cue(&mut tester, "Apply settings", "gallery.apply", "cues/click");
    let [publish] = Finder::Label("Publish preview")
        .and(Finder::Role(SemanticsRole::Button))
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    let fill = tester.tree.style(publish).unwrap().background;
    let [caption] = tester.tree.children(publish) else {
        panic!("missing disabled caption")
    };
    let ink = tester.tree.style(*caption).unwrap().text_color;
    assert!(contrast_over(ink, fill) >= 3.0);
    let paint = registry_palette("app", "light");
    let style = tester.tree.style(publish).unwrap();
    assert_eq!(fill, paint("$surface.raised"));
    assert!(luminance(style.border_color) > luminance(paint("$border.default")));
    assert!(
        luminance(ink) > luminance(paint("$text.secondary"))
            && luminance(ink) < luminance(paint("$text.disabled"))
    );
    let root = tester.root();
    assert!(!tester.tree.activate_semantic(root, publish));

    let field = Finder::Label("Project name").and(Finder::Role(SemanticsRole::TextInput));
    tester.click(&field, true).unwrap();
    let path = mounted_path(&tester, "project_name");
    let input = tester.tree.focused().unwrap();
    let semantic = tester.tree.semantic_node(input).unwrap();
    let label = semantic.labelled_by.expect("declarative Field label");
    assert_eq!(
        tester.tree.semantic_node(label).unwrap().label.as_deref(),
        Some("Project name")
    );
    assert!(semantic.described_by.is_some());
    tester.dispatch(InputEvent::TextCommit("X".into()));
    let output = tester.take_output();
    assert!(
        output.actions().is_empty(),
        "mounted local state settles without host actions: {:?}",
        output.actions()
    );
    assert!(output.cues().is_empty());
    assert!(
        tester
            .store
            .get(path)
            .and_then(UiValue::as_str)
            .is_some_and(|text| text.contains('X'))
    );
    tester.pump(Duration::ZERO).unwrap();

    let samples = mounted_path(&tester, "samples");
    assert_eq!(
        tester.store.get(samples).and_then(UiValue::as_f64),
        Some(8.0)
    );
    let number = Finder::Key("number_input").and(Finder::Role(SemanticsRole::SpinButton));
    let [number_node] = number.find(&tester.snapshot()).try_into().unwrap();
    let number_control = std::iter::successors(tester.tree.parent(number_node), |&node| {
        tester.tree.parent(node)
    })
    .find_map(|node| {
        let state = tester.base.state(tester.base.control(node)?)?;
        (state.spec().tag == "drag_number").then_some(state)
    })
    .expect("NumberField drag_number controller");
    assert_eq!(
        tester
            .tree
            .semantic_node(number_node)
            .unwrap()
            .numeric
            .map(|value| value.value()),
        Some(8.0),
        "NumberField accepted {:?}, port {:?}, input {:?}, samples {samples:?}",
        number_control.accepted_value(),
        number_control.port(),
        number_control.part(fret_base::PartId("input")),
    );
    tester
        .click(&Finder::Label("Increase value"), true)
        .unwrap();
    let step = tester.take_output();
    tester.pump(Duration::ZERO).unwrap();
    assert_eq!(
        tester.store.get(samples).and_then(UiValue::as_f64),
        Some(9.0),
        "number step output: {step:?}"
    );
    tester.click(&number, true).unwrap();
    let len = tester
        .tree
        .text_edit(number_node)
        .unwrap()
        .draft()
        .encode_utf16()
        .count();
    assert!(tester.tree.set_text_selection_utf16(number_node, [0, len]));
    assert!(
        tester
            .dispatch(InputEvent::TextCommit("bad".into()))
            .consumed
    );
    tester.pump(Duration::ZERO).unwrap();
    assert!(
        tester
            .tree
            .pseudo_state(number_node)
            .contains(PseudoState::INVALID)
    );
    assert_eq!(
        tester.store.get(samples).and_then(UiValue::as_f64),
        Some(9.0)
    );
    key(&mut tester, KeyCode::Escape);

    let quality = mounted_path(&tester, "quality");
    tester.click(&Finder::Key("select_trigger"), true).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    tester
        .click(
            &Finder::Label("High").and(Finder::Role(SemanticsRole::Option)),
            true,
        )
        .unwrap();
    tester.pump_until_settled().unwrap();
    assert_eq!(tester.store.get(quality).and_then(UiValue::as_u64), Some(3));
    assert!(
        !tester
            .tree
            .surface_layers(tester.root())
            .any(|layer| layer.kind == LayerKind::Menu)
    );
    check_a11y_invariants(&tester.snapshot()).unwrap();
}

#[test]
fn app_form_projects_affixes_into_one_frame_and_links_the_control() {
    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "affixes.fret",
        r#"@fret(1)

import { Input, NumberField } from "@fret_ui/app/core"

export component Fixture() {
    state name: String = "example"
    state count: Number? = 5.0
    state error: String = ""
    col(w: 320px) {
        Input &address(label: "Address", value <=> name, error: error) {
            fill prefix {
                text &protocol("https://", key: "protocol")
            }
            fill suffix {
                text &domain(".test", key: "domain")
            }
        }
        NumberField &quantity(label: "Quantity", value <=> count, description: "Units to order", min: 1, max: 10)
    }
}
"#
        .into(),
    );
    let mut tester = mount_gallery(pack.load("affixes.fret"), [320, 220], false);
    let editor = keyed(&tester, "input");
    let number = keyed(&tester, "number_input");
    let frame = tester.tree.parent(editor).unwrap();
    let mount = tester.mounted().unwrap();
    assert_eq!(mount.part(frame), Some("frame"));
    assert_eq!(
        tester.tree.parent(number),
        Some(keyed(&tester, "number_frame"))
    );
    assert_eq!(
        tester.tree.children(frame),
        &[keyed(&tester, "protocol"), editor, keyed(&tester, "domain")]
    );
    for (node, expected) in [(editor, "Address"), (number, "Quantity")] {
        let label = tester
            .tree
            .semantic_node(node)
            .unwrap()
            .labelled_by
            .unwrap();
        assert_eq!(
            tester.tree.semantic_node(label).unwrap().label.as_deref(),
            Some(expected)
        );
    }
    assert!(
        tester
            .tree
            .semantic_node(number)
            .unwrap()
            .described_by
            .is_some()
    );
    assert!(
        tester
            .tree
            .semantic_node(editor)
            .unwrap()
            .described_by
            .is_none()
    );
    let error = mounted_path(&tester, "error");
    assert!(tester.store.set(error, text("Host name is missing")));
    tester.pump(Duration::ZERO).unwrap();
    tester.click(&Finder::Key("input"), true).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    let semantic = tester.tree.semantic_node(editor).unwrap();
    let hint = tester
        .tree
        .semantic_node(semantic.described_by.unwrap())
        .unwrap();
    assert_eq!(hint.label.as_deref(), Some("Host name is missing"));
    assert!(
        tester
            .tree
            .pseudo_state(editor)
            .contains(PseudoState::INVALID)
    );
    let style = tester.tree.style(frame).unwrap();
    assert_eq!(
        style.border_color,
        registry_palette("app", "light")("$status.danger")
    );
    let decoration = style.decoration.unwrap();
    assert_eq!(decoration.ring_width, 3.0);
    assert_eq!(decoration.ring_offset, 0.0);
    assert!(decoration.shadows.is_empty());
    check_a11y_invariants(&tester.snapshot()).unwrap();
}

#[test]
fn number_field_formats_precision_and_commits_a_cleared_nullable_value() {
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)

import { dark } from "@fret_ui/app/themes"
import { NumberField } from "@fret_ui/app/core"

export component Fixture() {
    state amount: Number? = 1.5
    col(w: 260px, h: 120px) @theme(apply: dark) {
        NumberField(value <=> amount, precision: 2, allow_empty: true)
    }
}
"#
        .into(),
        (260.0, 120.0),
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let editor = keyed(&ui, "number_input");
    assert_eq!(
        ui.tree.text_content(editor).map(|text| text.as_str()),
        Some("1.50")
    );
    ui.click(&Finder::Key("number_input"), true).unwrap();
    assert!(ui.tree.set_text_selection_utf16(editor, [0, 4]));
    key(&mut ui, KeyCode::Backspace);
    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    let control = std::iter::successors(Some(editor), |&node| ui.tree.parent(node))
        .find_map(|node| ui.base.control(node))
        .expect("NumberField drag_number controller");
    assert_eq!(
        ui.base.state(control).unwrap().accepted_value(),
        &UiValue::Null
    );
}

#[test]
fn file_dropzone_keyboard_browse_and_invalid_drag_feedback_are_distinct() {
    use fret_render::BorderStyle;

    let mut store = DataStore::new();
    let disabled = store.path("disabled");
    let invalid = store.path("invalid");
    assert!(store.set(disabled, false.into()));
    assert!(store.set(invalid, false.into()));
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)

import { dark } from "@fret_ui/app/themes"
import { FileDropzone } from "@fret_ui/app/core"

extern readonly disabled: Bool

extern readonly invalid: Bool

action browse()

export component Fixture() {
    col(w: 320px, h: 220px) @theme(apply: dark) {
        FileDropzone(show_browse: true, disabled: disabled, invalid: invalid) {
            on browse => emit browse()
        }
    }
}
"#
        .into(),
        (320.0, 220.0),
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let zone = keyed(&ui, "file_dropzone");
    let [browse] = Finder::Role(SemanticsRole::Button)
        .and(Finder::Label("Browse files"))
        .find(&ui.snapshot())
        .try_into()
        .unwrap();
    let hint = keyed(&ui, "file_dropzone_keyboard_hint");
    assert_eq!(
        ui.tree.semantic_node(browse).unwrap().described_by,
        Some(hint)
    );
    key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(browse));
    key(&mut ui, KeyCode::Enter);
    let actions = ui.take_output().into_actions();
    assert_trigger(&ui, &actions, browse, "browse");

    let hover = |ui: &mut FretTester| {
        let bounds = ui.tree.bounds(zone).unwrap();
        ui.dispatch(InputEvent::ExternalFileHover {
            paths: vec![PathBuf::from("image.png")],
            point: [bounds.x + 4.0, bounds.y + 4.0],
        });
        ui.pump(Duration::from_millis(100)).unwrap();
    };
    let border = |style: &fret_core::NodeStyle| {
        style
            .decoration
            .as_ref()
            .map_or(BorderStyle::Solid, |decoration| decoration.border_style)
    };
    let resting = ui.tree.style(zone).unwrap();
    assert_eq!(border(&resting), BorderStyle::Dashed);
    hover(&mut ui);
    let dragging = ui.tree.style(zone).unwrap();
    assert_ne!(dragging.background, resting.background);
    assert_eq!(border(&dragging), BorderStyle::Solid);
    assert!(ui.store.set(invalid, true.into()));
    hover(&mut ui);
    let invalid_drag = ui.tree.style(zone).unwrap();
    assert_ne!(invalid_drag.background, dragging.background);
    assert_eq!(border(&invalid_drag), BorderStyle::Solid);
    assert!(ui.store.set(disabled, true.into()));
    hover(&mut ui);
    assert_ne!(
        ui.tree.style(zone).unwrap().background,
        invalid_drag.background
    );
    assert!(!ui.tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
}

#[test]
fn button_block_full_width_edges_and_zero_width_shift_across_states() {
    use fret_core::{PointerButton, PointerId, input::PointerPhase};

    let mut store = DataStore::new();
    let loading = store.path("loading");
    let disabled = store.path("disabled");
    assert!(store.set(loading, false.into()));
    assert!(store.set(disabled, false.into()));
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)

import { Button, light } from "@fret_ui/app"

extern readonly loading: Bool

extern readonly disabled: Bool

action press_fired()

action hold_fired()

export component Fixture() {
    col(w: 280dp, h: 260dp, pad: 16dp, gap: 8dp) @theme(apply: light) {
        Button &press_surface(
            label: "Save changes",
            block: true,
            loading: loading,
            disabled: disabled,
            test_id: "block-press",
        ) {
            on activate => emit press_fired()
        }
        Button &hold_surface(
            label: "Hold to deploy",
            hold_duration: 250ms,
            block: true,
            loading: loading,
            disabled: disabled,
            test_id: "block-hold",
        ) {
            on activate => emit hold_fired()
        }
        Button &compact_surface(label: "Compact", test_id: "compact-btn")
        Button &icon_surface(label: "+", size: .Icon, block: true, test_id: "icon-btn")
    }
}
"#
        .into(),
        (280.0, 260.0),
        store,
    );
    ui.pump(Duration::ZERO).unwrap();

    let press_trigger = Finder::TestId("block-press").find(&ui.snapshot())[0];
    let hold_trigger = Finder::TestId("block-hold").find(&ui.snapshot())[0];
    let compact_trigger = Finder::TestId("compact-btn").find(&ui.snapshot())[0];
    let icon_trigger = Finder::TestId("icon-btn").find(&ui.snapshot())[0];

    let press_parent = ui.tree.parent(press_trigger).unwrap();
    let hold_parent = ui.tree.parent(hold_trigger).unwrap();
    let compact_parent = ui.tree.parent(compact_trigger).unwrap();
    assert_eq!(
        press_parent, compact_parent,
        "Button must mount wrapper-free directly inside its parent container"
    );
    assert_eq!(
        hold_parent, compact_parent,
        "HoldButton must mount wrapper-free directly inside its parent container"
    );

    let press_rect = ui.tree.bounds(press_trigger).unwrap();
    let hold_rect = ui.tree.bounds(hold_trigger).unwrap();

    // 280dp container minus 2 * 16dp padding = 248dp full content width.
    for (name, rect) in [("press", press_rect), ("hold", hold_rect)] {
        assert!(
            (rect.width - 248.0).abs() < 0.01 && (rect.x - 16.0).abs() < 0.01,
            "{name} trigger must fill 248dp at x=16dp, got {rect:?}"
        );
    }

    // Default block: false stays content-fit, and ButtonSize::Icon stays square.
    let compact_rect = ui.tree.bounds(compact_trigger).unwrap();
    assert!(
        compact_rect.width > 40.0 && compact_rect.width < 180.0,
        "default Button must remain fit-width, got {compact_rect:?}"
    );
    let icon_rect = ui.tree.bounds(icon_trigger).unwrap();
    assert!(
        (icon_rect.width - icon_rect.height).abs() < 0.01 && (icon_rect.width - 32.0).abs() < 0.01,
        "Regular ButtonSize::Icon must be a 32dp square, got {icon_rect:?}"
    );

    // Clickable left edge (x + 4) and right edge (x + w - 4) on PressButton.
    for edge_x in [press_rect.x + 4.0, press_rect.x + press_rect.width - 4.0] {
        let point = [edge_x, press_rect.y + press_rect.height * 0.5];
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
        ui.pump(Duration::ZERO).unwrap();
        let pressed_rect = ui.tree.bounds(press_trigger).unwrap();
        assert!(
            (pressed_rect.width - press_rect.width).abs() < 0.001,
            "PressButton pressed width shift: {pressed_rect:?} vs {press_rect:?}"
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
        ui.pump(Duration::ZERO).unwrap();
        let output = ui.take_output();
        assert_trigger(&ui, output.actions(), press_trigger, "press_fired");
    }

    // Holdable left edge (x + 4) and right edge (x + w - 4) on HoldButton.
    for edge_x in [hold_rect.x + 4.0, hold_rect.x + hold_rect.width - 4.0] {
        let point = [edge_x, hold_rect.y + hold_rect.height * 0.5];
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
        ui.pump(Duration::from_millis(300)).unwrap();
        let held_rect = ui.tree.bounds(hold_trigger).unwrap();
        assert!(
            (held_rect.width - hold_rect.width).abs() < 0.001,
            "HoldButton pressed width shift: {held_rect:?} vs {hold_rect:?}"
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
        ui.pump(Duration::ZERO).unwrap();
        let output = ui.take_output();
        assert_trigger(&ui, output.actions(), hold_trigger, "hold_fired");
    }

    // Hover, loading, and disabled states must keep 0.0dp width shift.
    let hover_point = [
        press_rect.x + press_rect.width * 0.5,
        press_rect.y + press_rect.height * 0.5,
    ];
    ui.dispatch(PointerPhase::Move([1.0, 0.0]).at(PointerId::Mouse, hover_point));
    ui.pump(Duration::from_millis(100)).unwrap();
    assert!((ui.tree.bounds(press_trigger).unwrap().width - press_rect.width).abs() < 0.001);

    for (load_val, disable_val) in [(true, false), (false, true), (true, true), (false, false)] {
        let _ = ui.store.set(loading, load_val.into());
        let _ = ui.store.set(disabled, disable_val.into());
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            (ui.tree.bounds(press_trigger).unwrap().width - press_rect.width).abs() < 0.001,
            "PressButton width shifted for loading={load_val}, disabled={disable_val}"
        );
        assert!(
            (ui.tree.bounds(hold_trigger).unwrap().width - hold_rect.width).abs() < 0.001,
            "HoldButton width shifted for loading={load_val}, disabled={disable_val}"
        );
    }
    check_a11y_invariants(&ui.snapshot()).unwrap();
}

#[test]
fn field_message_mode_rhythm_unifies_errors_and_preserves_a11y_semantics() {
    use fret_base::WriteRejection;

    let mut store = DataStore::new();
    let error_msg = store.path("error_msg");
    assert!(store.set(error_msg, text("")));
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)

import { Combobox, Field, FieldMessageMode, Input, NumberField, Select, light } from "@fret_ui/app"

extern readonly error_msg: String

export component Fixture() {
    state name: String = "Atlas"
    state req_text: String = "initial"
    state amount: Number? = 4.0
    state tier: RowKey? = 1u64
    state combo: RowKey? = 1u64
    state select_open: Bool? = false
    state combo_open: Bool? = false
    col(w: 320dp, pad: 12dp, gap: 12dp) @theme(apply: light) {
        Input(
            label: "Auto input",
            description: "Helper text",
            error: error_msg,
            message_mode: .Auto,
            value <=> name,
            test_id: "auto-input",
        )
        Input(
            label: "Reserve input",
            description: "Helper text",
            error: error_msg,
            message_mode: .Reserve,
            value <=> name,
            test_id: "reserve-input",
        )
        Input(
            label: "Replace input",
            description: "Helper text",
            error: error_msg,
            message_mode: .ReplaceHint,
            value <=> name,
            test_id: "replace-input",
        )
        NumberField(
            label: "Amount",
            description: "Units",
            error: error_msg,
            message_mode: .ReplaceHint,
            value <=> amount,
            test_id: "replace-number",
        )
        Select(
            label: "Tier",
            description: "Plan tier",
            error: error_msg,
            message_mode: .Reserve,
            value <=> tier,
            open <=> select_open,
            options: [{ id: 1u64, label: "Standard" }],
            test_id: "reserve-select",
        )
        Combobox(
            label: "Region",
            description: "Deploy target",
            error: error_msg,
            message_mode: .ReplaceHint,
            value <=> combo,
            open <=> combo_open,
            items: [{ id: 1u64, label: "East" }],
            test_id: "replace-combo",
        )
        Field(
            label: "Async field",
            description: "Server validated",
            message_mode: .ReplaceHint,
            test_id: "async-field",
        ) {
            text_input(key: "async_editor", w: 100%, h: 28dp, a11y_label: "Async field")
        }
        Input(
            label: "Required field",
            description: "Must not be empty",
            required: true,
            required_message: "Name is required",
            message_mode: .ReplaceHint,
            value <=> req_text,
            test_id: "required-field",
        )
        Field(
            label: "Custom slot field",
            error: error_msg,
            message_mode: .Auto,
            test_id: "custom-field",
        ) {
            fill error {
                text("Custom slot error", key: "custom_slot_msg", selectable: true)
            }
            text_input(key: "custom_editor", w: 100%, h: 28dp, a11y_label: "Custom slot field")
        }
    }
}
"#
        .into(),
        (320.0, 960.0),
        store,
    );
    ui.pump(Duration::ZERO).unwrap();

    let field_node = |ui: &FretTester, tid: &str| Finder::TestId(tid).find(&ui.snapshot())[0];
    let alert_count = |ui: &FretTester, root: NodeId| {
        let mut count = 0usize;
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if ui
                .tree
                .semantic_node(node)
                .is_some_and(|sem| sem.role == SemanticsRole::Alert)
            {
                count += 1;
            }
            stack.extend(ui.tree.children(node).iter().copied());
        }
        count
    };

    let auto_root = field_node(&ui, "auto-input");
    let reserve_root = field_node(&ui, "reserve-input");
    let replace_root = field_node(&ui, "replace-input");
    let number_root = field_node(&ui, "replace-number");
    let select_root = field_node(&ui, "reserve-select");
    let combo_root = field_node(&ui, "replace-combo");
    let async_root = field_node(&ui, "async-field");
    let required_root = field_node(&ui, "required-field");
    let custom_root = field_node(&ui, "custom-field");

    let auto_valid_h = ui.tree.bounds(auto_root).unwrap().height;
    let reserve_valid_h = ui.tree.bounds(reserve_root).unwrap().height;
    let replace_valid_h = ui.tree.bounds(replace_root).unwrap().height;
    let select_valid_h = ui.tree.bounds(select_root).unwrap().height;
    let combo_valid_h = ui.tree.bounds(combo_root).unwrap().height;

    // 1. Valid state: Auto and ReplaceHint collapse the empty error chasm (0 blank gap),
    // while Reserve reserves ~1.375rem + gap (~26dp).
    assert!(
        (auto_valid_h - replace_valid_h).abs() < 0.01,
        "valid Auto ({auto_valid_h}) and ReplaceHint ({replace_valid_h}) should match height"
    );
    assert!(
        reserve_valid_h - auto_valid_h >= 20.0,
        "Reserve ({reserve_valid_h}) must reserve vertical error slot over Auto ({auto_valid_h})"
    );
    let auto_error = ui.tree.find_by_key(auto_root, "field_error").unwrap();
    let replace_hint = ui.tree.find_by_key(replace_root, "field_hint").unwrap();
    let custom_error = ui.tree.find_by_key(custom_root, "field_error").unwrap();
    assert!(!ui.tree.is_painted(auto_error));
    assert!(ui.tree.is_painted(replace_hint));
    assert!(!ui.tree.is_painted(custom_error));
    check_a11y_invariants(&ui.snapshot()).unwrap();

    // 2. Explicit error prop activates error across Auto, Reserve, ReplaceHint, Select, Combobox, and custom slot.
    assert!(ui.store.set(error_msg, text("Invalid entry")));
    ui.pump(Duration::ZERO).unwrap();

    let auto_invalid_h = ui.tree.bounds(auto_root).unwrap().height;
    let reserve_invalid_h = ui.tree.bounds(reserve_root).unwrap().height;
    let replace_invalid_h = ui.tree.bounds(replace_root).unwrap().height;
    let select_invalid_h = ui.tree.bounds(select_root).unwrap().height;
    let combo_invalid_h = ui.tree.bounds(combo_root).unwrap().height;

    // Auto expands to match Reserve; Reserve keeps 0.0dp vertical shift; ReplaceHint swaps hint -> error cleanly.
    assert!(
        (auto_invalid_h - reserve_invalid_h).abs() < 0.01,
        "invalid Auto ({auto_invalid_h}) and Reserve ({reserve_invalid_h}) should match"
    );
    assert!(
        (reserve_invalid_h - reserve_valid_h).abs() < 0.01,
        "Reserve must have 0.0dp vertical shift: valid={reserve_valid_h}, invalid={reserve_invalid_h}"
    );
    assert!(
        (select_invalid_h - select_valid_h).abs() < 0.01,
        "Select(Reserve) must have 0.0dp vertical shift: valid={select_valid_h}, invalid={select_invalid_h}"
    );
    assert!(
        replace_invalid_h + 15.0 < auto_invalid_h,
        "ReplaceHint ({replace_invalid_h}) must stay tighter than Auto with hint+error ({auto_invalid_h})"
    );
    assert!(
        (combo_invalid_h - combo_valid_h).abs() < 8.0,
        "Combobox(ReplaceHint) must replace hint tightly: valid={combo_valid_h}, invalid={combo_invalid_h}"
    );

    assert!(ui.tree.is_painted(auto_error));
    assert!(!ui.tree.is_painted(replace_hint));
    assert!(
        ui.tree
            .is_painted(ui.tree.find_by_key(replace_root, "field_error").unwrap())
    );
    assert!(
        !ui.tree
            .is_painted(ui.tree.find_by_key(number_root, "field_hint").unwrap())
    );
    assert!(
        !ui.tree
            .is_painted(ui.tree.find_by_key(combo_root, "field_hint").unwrap())
    );
    assert!(ui.tree.is_painted(custom_error));
    assert!(ui.tree.is_painted(keyed(&ui, "custom_slot_msg")));

    // Verify a11y relations (labelled_by, described_by, aria_errormessage) and single non-duplicating Alert role.
    for root in [
        auto_root,
        reserve_root,
        replace_root,
        number_root,
        select_root,
        combo_root,
    ] {
        assert_eq!(
            alert_count(&ui, root),
            1,
            "expected exactly 1 Alert region for {root:?}"
        );
    }
    let replace_editor = ui.tree.find_by_key(replace_root, "input").unwrap();
    let replace_sem = ui.tree.semantic_node(replace_editor).unwrap();
    let replace_error = ui.tree.find_by_key(replace_root, "field_error").unwrap();
    assert_eq!(
        replace_sem.labelled_by,
        ui.tree.find_by_key(replace_root, "field_label")
    );
    assert_eq!(replace_sem.described_by, Some(replace_error));
    assert!(
        ui.tree
            .semantic_error_message_target(replace_editor)
            .is_some()
    );
    assert!(
        ui.tree
            .pseudo_state(replace_editor)
            .contains(PseudoState::INVALID)
    );
    check_a11y_invariants(&ui.snapshot()).unwrap();

    // 3. Deferred / async server validation on ReplaceHint field with empty `error` prop.
    let async_hint = ui.tree.find_by_key(async_root, "field_hint").unwrap();
    let async_error = ui.tree.find_by_key(async_root, "field_error").unwrap();
    let async_editor = keyed(&ui, "async_editor");
    assert!(ui.tree.is_painted(async_hint));
    assert!(!ui.tree.is_painted(async_error));

    let async_control = ui.base.control(async_root).unwrap();
    let pending = ui
        .base
        .begin_field_validation(&mut ui.tree, async_control)
        .unwrap();
    assert!(ui.base.resolve_field_validation(
        &mut ui.tree,
        pending,
        Err(WriteRejection::new(
            "server".into(),
            "Server rejected value".into()
        )),
    ));
    ui.pump(Duration::ZERO).unwrap();

    assert!(!ui.tree.is_painted(async_hint));
    assert!(ui.tree.is_painted(async_error));
    assert_eq!(alert_count(&ui, async_root), 1);
    assert!(
        ui.tree
            .pseudo_state(async_editor)
            .contains(PseudoState::INVALID)
    );
    let async_err_text = ui.tree.find_by_key(async_root, "field_error_text").unwrap();
    assert_eq!(
        ui.tree.text_content(async_err_text).map(|t| t.as_str()),
        Some("Server rejected value")
    );
    assert_eq!(
        ui.tree.semantic_node(async_root).unwrap().described_by,
        Some(async_error)
    );
    assert!(
        ui.tree
            .semantic_error_message_target(async_editor)
            .is_some()
    );
    check_a11y_invariants(&ui.snapshot()).unwrap();

    // 4. Built-in `required` validation on ReplaceHint field with empty `error` prop.
    let req_hint = ui.tree.find_by_key(required_root, "field_hint").unwrap();
    let req_error = ui.tree.find_by_key(required_root, "field_error").unwrap();
    let req_editor = ui.tree.find_by_key(required_root, "input").unwrap();
    assert!(ui.tree.is_painted(req_hint));
    assert!(!ui.tree.is_painted(req_error));
    assert!(ui.tree.set_focus_in(ui.root(), req_editor));
    let len = ui.tree.text_edit(req_editor).unwrap().draft().len();
    assert!(ui.tree.set_text_selection_utf16(req_editor, [0, len]));
    key(&mut ui, KeyCode::Backspace);
    ui.pump(Duration::ZERO).unwrap();
    assert!(!ui.tree.is_painted(req_hint));
    assert!(ui.tree.is_painted(req_error));
    assert_eq!(alert_count(&ui, required_root), 1);
    let req_err_text = ui
        .tree
        .find_by_key(required_root, "field_error_text")
        .unwrap();
    assert_eq!(
        ui.tree.text_content(req_err_text).map(|t| t.as_str()),
        Some("Name is required")
    );
    assert!(ui.tree.semantic_error_message_target(req_editor).is_some());
    check_a11y_invariants(&ui.snapshot()).unwrap();
}
