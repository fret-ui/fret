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

fn check_pointer_cue(tester: &mut FretTester, label: &str, action: &str, uri: &str) -> NodeId {
    let finder = Finder::Label(label).and(Finder::Role(SemanticsRole::Button));
    let [node] = finder.find(&tester.snapshot()).try_into().unwrap();
    tester.click(&finder, true).unwrap();
    let output = tester.take_output();
    assert_trigger(tester, &output.actions, node, action);
    let [cue] = output.cues.as_slice() else {
        panic!("unexpected cues: {:?}", output.cues)
    };
    assert_eq!((cue.source, cue.trigger), (node, CueTrigger::Click));
    assert_eq!(cue.cue, CueId(uri.into()));
    assert_eq!(cue.haptic, HapticKind::Light);
    node
}

#[test]
fn official_checkbox_and_switch_parts_follow_the_shared_value() {
    use fret_core::semantics::SemanticsFlags;

    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "winner.fret",
        r#"@fret(1)

import { Checkbox, Switch, light } from "@fret_ui/app/index.fret"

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
                .path,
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
    assert_eq!(tester.tree.style(glyph).unwrap().opacity, 0.0);
    let in_flight = tester.tree.visual_bounds(thumb).unwrap().x;
    assert!(in_flight > rest_x && in_flight < checked_x);
    tester.tree.set_reduced_motion(true);
    assert_eq!(tester.tree.visual_bounds(thumb).unwrap().x, rest_x);
    assert_ne!(
        tester.tree.style(indicator).unwrap().background,
        paint("$accent.primary")
    );
    assert_eq!(
        tester.tree.style(thumb).unwrap().background,
        paint("$text.muted")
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
    let source = revision(&mut pack, "light", APP_SIZE, "@fret_ui/app/", false);
    let manifest = source
        .clone()
        .compile(&tags())
        .unwrap()
        .manifest("Fixture")
        .unwrap();
    for name in ["stop", "option", "value"] {
        assert!(
            !manifest.read_paths.iter().any(|entry| entry.name == name),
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
    let secondary = paint("$text.secondary");
    let disabled = paint("$text.disabled");
    assert!(
        luminance(ink) > luminance(secondary) && luminance(ink) < luminance(disabled),
        "caption {ink:?}, secondary {secondary:?}, disabled {disabled:?}"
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
        output.actions.is_empty(),
        "mounted local state settles without host actions: {:?}",
        output.actions
    );
    assert!(output.cues.is_empty());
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
            .map(|value| value.value),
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

import { Input, NumberField } from "@fret_ui/app/components/field.fret"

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

import { dark } from "@fret_ui/app/themes/dark.fret"
import { NumberField } from "@fret_ui/app/components/field.fret"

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

import { dark } from "@fret_ui/app/themes/dark.fret"
import { FileDropzone } from "@fret_ui/app/components/file_dropzone.fret"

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
    let actions = ui.take_output().actions;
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
