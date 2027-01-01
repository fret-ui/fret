use fret_a11y::accesskit::{Invalid, Role};
use fret_base::{ControlEvent, ControlInput, WriteRejection};
use fret_core::{
    ChangeSource, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, PointerButton,
    PointerId, SeatId, UiAction, Utf16Range,
    input::{ClipboardIntent, PointerPhase},
    observe::SnapshotMode,
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::UiValue;
use fret_render::{Color, DrawCmd};
use fret_test::{Finder, FretTester};
use fret_tooling::oracle::{
    FormResetFrame, FormResetReplay, NumberFieldRepeatSample, OracleVerdict,
    inspect_form_initial_reset, inspect_number_field_hold_repeat,
    inspect_number_field_repeat_stopped,
};

use super::{
    Projection, SIZE, accept, advance, center, commit, control, focus, frame, mount, mount_at,
    node, one, part, parts, press, set,
};

const PIN_FORM: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Form } from "@fret_ui/app/core"

import { Field } from "@fret_ui/app/core"

import { PinInput } from "@fret_ui/app/core"

extern code: String

extern required_code: Bool

extern masked: Bool

extern rtl: Bool

action submit_form() = "pin.submit"

action completed(String) = "pin.complete"

export component Main() {
    col(w: 100%, h: 100%, pad: 12px, direction: rtl ? .rtl : .ltr) {
        Form(show_submit: true, label: "Verify") {
            on submit => emit submit_form()
            Field(label: "", required: required_code) {
                PinInput(value <=> code, length: 6, mask: masked) {
                    on complete(code) => emit completed(code)
                }
            }
        }
    }
}
"#;

fn setup(required: bool, masked: bool, rtl: bool) -> [(&'static str, UiValue); 4] {
    [
        ("code", "".into()),
        ("required_code", required.into()),
        ("masked", masked.into()),
        ("rtl", rtl.into()),
    ]
}

const NUMBER_REPEAT: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { NumberField } from "@fret_ui/app/core"

state count: Number? = 2

export component Main() {
    NumberField(value <=> count, min: 0, max: 5, step: 1)
}
"#;

#[test]
fn focused_input_high_contrast_selection_and_text_are_both_legible() {
    let mut ui = mount_at(
        r#"@fret(1)

import { high_contrast } from "@fret_ui/app/themes"

import { Input } from "@fret_ui/app/core"

state value: String = "Selected text"

export component Main() {
    frame(w: 100%, h: 100%) @theme(apply: high_contrast) {
        Input(value <=> value)
    }
}
"#,
        &[],
        SIZE,
        |env| env.high_contrast = true,
    );
    let input = one(&ui, Finder::Role(SemanticsRole::TextInput));
    ui.dispatch(InputEvent::WindowFocus(true));
    press(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(input));
    assert!(ui.tree.window_has_focus(ui.root()));
    assert!(ui.tree.set_text_selection_utf16(input, [0, 13]));
    frame(&mut ui);
    assert_eq!(ui.tree.copy_selection(ui.root()), Some("Selected text"));

    let frame = one(&ui, Finder::Key("input_frame"));
    let bg = ui.tree.style(frame).unwrap().background;
    assert_eq!(bg, Color::BLACK);
    let fill = ui.tree.text_style(input).unwrap().selection_color.unwrap();
    let ink = ui.tree.style(input).unwrap().text_color;
    assert!(ui.draw_list().commands().iter().any(|command| {
        matches!(command, DrawCmd::SdfQuad { fill: actual, bounds: mark, .. }
            if *actual == fill && mark.width > 0.0 && mark.height > 0.0)
    }));
    let luminance = |color: Color| color.r * 0.2126 + color.g * 0.7152 + color.b * 0.0722;
    let selected = luminance(fill) * fill.a + luminance(bg) * (1.0 - fill.a);
    let fill_contrast = (selected + 0.05) / (luminance(bg) + 0.05);
    let text_contrast = (luminance(ink) + 0.05) / (selected + 0.05);
    assert!(
        fill_contrast >= 3.0,
        "selection against input: {fill_contrast}:1"
    );
    assert!(
        text_contrast >= 4.5,
        "text against selection: {text_contrast}:1"
    );
}

fn repeat_sample(ui: &FretTester) -> NumberFieldRepeatSample {
    NumberFieldRepeatSample::capture(
        &ui.tree,
        &ui.base,
        ui.root(),
        control(ui, "drag_number").node(),
    )
}

fn hold_increase(ui: &mut FretTester) -> [f32; 2] {
    let point = center(ui, part(ui, "drag_number", "increase"));
    assert!(
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point))
            .consumed
    );
    point
}

#[test]
fn number_field_oracle_observes_repeat_deadlines_and_parks_at_maximum() {
    let mut ui = mount(NUMBER_REPEAT, &[]);
    let start = ui.tree.frame_monotonic_ns();
    let point = hold_increase(&mut ui);
    let samples = [399, 1, 60].map(|delta| {
        advance(&mut ui, delta);
        repeat_sample(&ui)
    });
    let finding = inspect_number_field_hold_repeat(start, [3.0, 4.0, 5.0], samples);
    assert_eq!(
        finding.verdict(),
        OracleVerdict::Pass,
        "{finding:?}, {samples:?}"
    );
    let mut leaking = samples;
    leaking[2] = NumberFieldRepeatSample::new(
        samples[2].at_ns(),
        samples[2].value(),
        samples[2].demand(),
        1,
    );
    assert_eq!(
        inspect_number_field_hold_repeat(start, [3.0, 4.0, 5.0], leaking).verdict(),
        OracleVerdict::Fail
    );
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    advance(&mut ui, 400);
    assert_eq!(repeat_sample(&ui).value(), samples[2].value());
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn number_field_oracle_observes_release_and_blur_before_repeat() {
    for blur in [false, true] {
        let mut ui = mount(NUMBER_REPEAT, &[]);
        let point = hold_increase(&mut ui);
        advance(&mut ui, 399);
        let before = repeat_sample(&ui);
        let event = if blur {
            InputEvent::WindowFocus(false)
        } else {
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point)
        };
        ui.dispatch(event);
        let stopped = repeat_sample(&ui);
        advance(&mut ui, 61);
        let late = repeat_sample(&ui);
        let finding = inspect_number_field_repeat_stopped(before, stopped, late);
        assert_eq!(
            finding.verdict(),
            OracleVerdict::Pass,
            "blur={blur}, {finding:?}"
        );
        assert!(ui.take_output().actions().is_empty());
    }
}

const RESET_FORM: &str = r#"@fret(1)

extern amount: Number

export component Main() {
    form(key: "reset-form") {
        field(key: "amount-field") {
            frame() @wire(headless::Field::Input) as part input {
                drag_number(value <=> amount, min: 0, max: 10) {
                    text_input(key: "amount-editor", w: 120px, h: 24px) @wire(headless::DragNumber::Input) as part input
                }
            }
        }
        field() {
            frame() @wire(headless::Field::Input) as part input {
                pin_input(default_value: "824691", length: 6, mask: true) {
                    text_input(key: "secret-editor", w: 120px, h: 24px) @wire(headless::PinInput::Input) as part input
                }
            }
        }
    }
}
"#;

#[test]
fn form_oracle_checks_initial_reset_late_receipt_idempotence_and_redaction() {
    let mut ui = mount(RESET_FORM, &[("amount", 2.0.into())]);
    let root = ui.root();
    let form_node = node(&ui, "reset-form");
    let field_node = node(&ui, "amount-field");
    let editor = node(&ui, "amount-editor");
    let secret = part(&ui, "pin_input", "input");
    let form = ui.base.control(form_node).unwrap();
    let field = ui.base.control(field_node).unwrap();
    let sample = |ui: &FretTester, actions: &[UiAction]| {
        assert_masked_without_trace(ui, secret, "824691");
        FormResetFrame::capture(
            &ui.tree,
            &[form_node, field_node, editor],
            control(ui, "drag_number").accepted_value().as_f64(),
            actions,
            secret,
        )
    };
    let initial = sample(&ui, &[]);
    let edit = ui
        .base
        .handle(
            &mut ui.tree,
            &mut ui.store,
            root,
            ControlInput::new(
                editor,
                ChangeSource::Keyboard,
                SeatId::PRIMARY,
                ControlEvent::Commit(7.0.into()),
            ),
        )
        .unwrap();
    let edit_action = commit(&mut ui, "amount", 7.0.into());
    let late_outcome = accept(&mut ui, &edit_action, 7.0.into());
    let validation = ui.base.begin_field_validation(&mut ui.tree, field).unwrap();
    assert!(ui.base.resolve_field_validation(
        &mut ui.tree,
        validation,
        Err(WriteRejection::new(
            "invalid".into(),
            "Invalid amount".into()
        ))
    ));
    let edited = sample(&ui, &[]);
    assert_eq!(edited.value(), Some(7.0));

    assert!(
        ui.base
            .reset_form_to_initial(&mut ui.tree, &mut ui.store, form)
    );
    let output = ui.take_output().into_actions();
    let reset_action = output
        .iter()
        .find(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: fret_core::EditPhase::Commit,
                    ..
                }
            )
        })
        .unwrap();
    assert!(matches!(
        reset_action,
        UiAction::SetPath {
            mode: fret_core::EditMode::Absolute(UiValue::F64(2.0)),
            ..
        }
    ));
    accept(&mut ui, reset_action, 2.0.into());
    let reset = sample(&ui, &output);
    assert_eq!(reset.commits(), 1);
    let late_receipt_accepted =
        ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, edit, late_outcome);
    frame(&mut ui);
    let output = ui.take_output().into_actions();
    let late_receipt = sample(&ui, &output);
    assert!(
        ui.base
            .reset_form_to_initial(&mut ui.tree, &mut ui.store, form)
    );
    frame(&mut ui);
    let output = ui.take_output().into_actions();
    let second_reset = sample(&ui, &output);
    assert!(output.is_empty());
    let replay = FormResetReplay::new(
        initial,
        edited,
        reset,
        late_receipt,
        second_reset,
        late_receipt_accepted,
    );
    assert_eq!(initial.value(), Some(2.0));
    let finding = inspect_form_initial_reset(&replay);
    assert_eq!(
        finding.verdict(),
        OracleVerdict::Pass,
        "{finding:?}, {replay:?}"
    );
    let broken = FormResetReplay::new(
        initial,
        edited,
        reset,
        late_receipt,
        FormResetFrame::new(
            Some(7.0),
            second_reset.dirty(),
            second_reset.invalid(),
            1,
            false,
        ),
        late_receipt_accepted,
    );
    assert_eq!(
        inspect_form_initial_reset(&broken).verdict(),
        OracleVerdict::Fail
    );
}

fn click_submit(ui: &mut FretTester) {
    let submit = part(ui, "form", "trigger");
    let point = center(ui, submit);
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        ui.dispatch(phase.at(PointerId::Mouse, point));
    }
    frame(ui);
}

fn paste(ui: &mut FretTester, editor: NodeId, text: &str) {
    let root = ui.root();
    let stroke = KeyStroke::logical(
        KeyCode::Character("v".into()),
        ui.tree.shortcut_platform().primary_modifiers(),
    );
    let event = InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    };
    let snapshot = ui.base.capture_input(&ui.tree, &event);
    assert!(
        ui.base
            .pre_dispatch(
                &mut ui.tree,
                &mut ui.store,
                root,
                &event,
                Default::default(),
                snapshot
            )
            .is_none()
    );
    let mut response = ui.base.dispatch_core_input(
        &mut ui.tree,
        &ui.store,
        root,
        event.clone().into(),
        Default::default(),
    );
    let request = response
        .clipboard
        .take()
        .expect("paste requested from the host");
    assert_eq!(request.intent(), ClipboardIntent::Paste);
    assert_eq!(request.target(), editor);
    assert!(ui.base.apply_clipboard_paste(&mut ui.tree, request, text));
    ui.base.route_host_input(
        &mut ui.tree,
        &mut ui.store,
        root,
        &event,
        snapshot,
        &mut response,
    );
    ui.dispatch(InputEvent::KeyUp { stroke });
    frame(ui);
}

fn expect_event(ui: &mut FretTester, expected: &str, payload: Option<&str>) {
    let output = ui.take_output();
    let [
        UiAction::Trigger {
            action,
            payload: actual,
            ..
        },
    ] = output.actions()
    else {
        panic!(
            "expected exactly one {expected} event, got {} actions",
            output.actions().len()
        );
    };
    assert_eq!(ui.store.action_interner().resolve(*action), Some(expected));
    assert!(actual.as_ref().and_then(UiValue::as_str) == payload);
}

fn expect_invalid(ui: &FretTester, editor: NodeId, error_code: &str) {
    assert_eq!(ui.tree.focused(), Some(editor));
    assert!(
        ui.tree
            .semantic_flags(editor)
            .contains(SemanticsFlags::INVALID)
    );
    let error = ui
        .tree
        .semantic_node(editor)
        .unwrap()
        .properties
        .unwrap()
        .error_message
        .expect("invalid editor has its error relation");
    assert!(
        ui.tree
            .node_ids()
            .any(|id| ui.tree.state_attr(id, "data-error-code") == Some(error_code))
    );
    let native = Projection::new(ui);
    assert_eq!(native.update.focus, native.id(editor));
    assert_eq!(native.node(editor).invalid(), Some(Invalid::True));
    assert_eq!(native.node(editor).error_message(), Some(native.id(error)));
}

#[test]
fn pin_form_validates_optional_and_required_empty_partial_complete_and_shortened_codes() {
    for required in [false, true] {
        let mut ui = mount(PIN_FORM, &setup(required, false, false));
        let editor = part(&ui, "pin_input", "input");
        click_submit(&mut ui);
        if required {
            assert!(ui.take_output().actions().is_empty());
            expect_invalid(&ui, editor, "valueMissing");
        } else {
            expect_event(&mut ui, "pin.submit", None);
            assert!(
                !ui.tree
                    .semantic_flags(editor)
                    .contains(SemanticsFlags::INVALID)
            );
        }

        focus(&mut ui, editor);
        assert!(ui.dispatch(InputEvent::TextCommit("12".into())).consumed);
        frame(&mut ui);
        let partial = commit(&mut ui, "code", "12".into());
        accept(&mut ui, &partial, "12".into());
        assert!(press(&mut ui, KeyCode::Enter).consumed);
        assert!(ui.take_output().actions().is_empty());
        expect_invalid(&ui, editor, "tooShort");

        paste(&mut ui, editor, "-34-56-");
        let complete = commit(&mut ui, "code", "123456".into());
        accept(&mut ui, &complete, "123456".into());
        expect_event(&mut ui, "pin.complete", Some("123456"));
        assert!(Projection::new(&ui).node(editor).error_message().is_none());
        click_submit(&mut ui);
        expect_event(&mut ui, "pin.submit", None);

        focus(&mut ui, editor);
        press(&mut ui, KeyCode::End);
        press(&mut ui, KeyCode::Backspace);
        let shorter = commit(&mut ui, "code", "12345".into());
        accept(&mut ui, &shorter, "12345".into());
        click_submit(&mut ui);
        assert!(ui.take_output().actions().is_empty());
        expect_invalid(&ui, editor, "tooShort");
    }
}

fn assert_masked_without_trace(ui: &FretTester, editor: NodeId, secret: &str) {
    assert!(
        ui.tree
            .semantic_flags(editor)
            .contains(SemanticsFlags::SECRET)
    );
    assert_eq!(
        ui.tree.text_for_range_utf16(editor, Utf16Range::new(0, 2)),
        None
    );
    let native = Projection::new(ui);
    assert!(native.node(editor).value().is_none());
    assert!(native.update.nodes.iter().all(|(_, node)| {
        [node.label(), node.value()]
            .into_iter()
            .flatten()
            .all(|text| !text.contains(secret))
    }));
    for mode in [SnapshotMode::Public, SnapshotMode::Inspector] {
        assert!(!format!("{:?}", ui.tree.snapshot(mode)).contains(secret));
    }
}

fn assert_masked(ui: &FretTester, editor: NodeId, secret: &str) {
    assert_masked_without_trace(ui, editor, secret);
    let trace = ui.tree.routing_trace().unwrap();
    assert!(!trace.entries().is_empty());
    assert!(!format!("{trace:?}").contains(secret));
}

#[test]
fn masked_pin_rtl_slot_clicks_and_delayed_receipt_keep_the_code_private() {
    const CODE: &str = "864209";
    let mut ui = mount_at(PIN_FORM, &setup(false, true, true), SIZE, |env| {
        *env = env.with_font_scale(2.0);
        env.high_contrast = true;
    });
    ui.tree.enable_routing_trace(true);
    let editor = part(&ui, "pin_input", "input");
    let slots = parts(control(&ui, "pin_input"), "slot").collect::<Vec<_>>();
    assert_eq!(slots.len(), 6);
    let pin = control(&ui, "pin_input").node();
    assert!(ui.tree.resolved_layout_direction(pin).is_rtl());
    assert!(
        slots
            .windows(2)
            .all(|pair| center(&ui, pair[0])[0] < center(&ui, pair[1])[0])
    );

    focus(&mut ui, editor);
    paste(&mut ui, editor, "8-6-4 2-0-9");
    let complete = commit(&mut ui, "code", CODE.into());
    assert!(control(&ui, "pin_input").accepted_value().as_str() == Some(""));
    press(&mut ui, KeyCode::Enter);
    advance(&mut ui, 90);
    assert!(ui.take_output().actions().is_empty());
    assert_masked(&ui, editor, CODE);

    let receipt = accept(&mut ui, &complete, CODE.into());
    expect_event(&mut ui, "pin.complete", Some(CODE));
    assert!(!ui.acknowledge_base_write(&complete, receipt));
    for slot in &slots {
        let text_node = if ui.tree.text_content(*slot).is_some() {
            *slot
        } else {
            ui.tree
                .children(*slot)
                .iter()
                .copied()
                .find(|&child| ui.tree.text_content(child).is_some())
                .expect("pin slot text leaf")
        };
        assert!(
            matches!(ui.tree.text_content(text_node), Some(fret_core::text::TextContent::Plain(text)) if text == "•")
        );
    }
    let first = ui.tree.visual_bounds(slots[0]).unwrap();
    for (slot, point, caret) in [
        (slots[0], [first.x + 1.0, first.y + first.height * 0.5], 0),
        (slots[5], center(&ui, slots[5]), 5),
    ] {
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(PointerId::Mouse, point));
        }
        frame(&mut ui);
        assert_eq!(ui.tree.focused(), Some(editor));
        assert_eq!(
            ui.tree.selected_range_utf16(editor),
            Some(Utf16Range::new(caret, caret))
        );
        assert_eq!(ui.tree.state_attr(slot, "data-active"), Some("true"));
        assert_masked(&ui, editor, CODE);
    }
    assert_eq!(
        Projection::new(&ui).node(editor).role(),
        Role::PasswordInput
    );
    press(&mut ui, KeyCode::Enter);
    expect_event(&mut ui, "pin.submit", None);
}

#[test]
fn search_clear_preserves_preedit_selection_and_accepts_the_next_ime_update() {
    let mut ui = super::mount(
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { SearchInput } from "@fret_ui/app/core"

extern query: String

export component Main() {
    SearchInput(query <=> query, w: 260px)
}
"#,
        &[("query", "png".into())],
    );
    let editor = one(&ui, Finder::Role(SemanticsRole::SearchBox));
    assert_eq!(Projection::new(&ui).node(editor).role(), Role::SearchInput);
    super::focus(&mut ui, editor);
    let key = KeyStroke::logical(KeyCode::End, Default::default());
    ui.dispatch(InputEvent::KeyDown {
        stroke: key.clone(),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { stroke: key });
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "🌿葉".into(),
            selection_utf16: Some(fret_core::Utf16Range::new(2, 3)),
        })
        .consumed
    );
    super::frame(&mut ui);
    let marked = ui.tree.marked_range_utf16(editor).unwrap();
    let selection = ui.tree.selected_range_utf16(editor).unwrap();
    let token = ui.tree.capture_ime_commit(editor).unwrap();
    let focus_rev = ui.tree.focus_revision_for_seat(fret_core::SeatId::PRIMARY);
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "png🌿葉");
    let clear = Finder::Label("Clear search");
    ui.click(&clear, true).unwrap();
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(
        ui.tree.focus_revision_for_seat(fret_core::SeatId::PRIMARY),
        focus_rev
    );
    assert_eq!(ui.tree.marked_range_utf16(editor), Some(marked));
    assert_eq!(ui.tree.selected_range_utf16(editor), Some(selection));
    assert_eq!(ui.tree.capture_ime_commit(editor), Some(token));
    assert!(ui.take_output().actions().is_empty());
    assert!(
        ui.tree
            .commit_ime_text(ui.root(), token, "葉", fret_core::ChangeSource::Keyboard,)
    );
    super::frame(&mut ui);
    super::commit(&mut ui, "query", "png葉".into());
    set(&mut ui, "query", "png葉");
    assert_eq!(ui.tree.marked_range_utf16(editor), None);
    assert_eq!(ui.tree.capture_ime_commit(editor), None);
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "png葉");
    ui.click(&clear, true).unwrap();
    super::commit(&mut ui, "query", "".into());
    assert_eq!(ui.tree.focused(), Some(editor));
}

#[test]
fn password_paste_select_copy_and_cut_keep_plaintext_inside_the_editor() {
    let mut ui = mount(
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { PasswordInput } from "@fret_ui/app/core"

export component Main() {
    state secret: String = ""
    PasswordInput(value <=> secret, w: 280px)
}
"#,
        &[],
    );
    let editor = one(&ui, Finder::Role(SemanticsRole::TextInput));
    focus(&mut ui, editor);
    let secret = "synthetic-42";
    paste(&mut ui, editor, secret);
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), secret);
    let primary = ui.tree.shortcut_platform().primary_modifiers();
    for character in ["a", "c", "x"] {
        let stroke = KeyStroke::logical(KeyCode::Character(character.into()), primary);
        let response = ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        ui.dispatch(InputEvent::KeyUp { stroke });
        frame(&mut ui);
        assert!(
            response.clipboard.is_none(),
            "clipboard request on {character}"
        );
        assert!(ui.tree.copy_selection(ui.root()).is_none());
        assert!(ui.take_output().actions().is_empty());
        assert!(!format!("{:?}", ui.snapshot()).contains(secret));
        assert!(!format!("{:?}", ui.draw_list()).contains(secret));
        let native = Projection::new(&ui);
        let field = native.node(editor);
        assert_eq!(field.role(), Role::PasswordInput);
        assert!(!field.value().unwrap_or_default().contains(secret));
    }
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), secret);
}

#[test]
fn official_text_fields_keep_a_logical_selection_through_reverse_drags_and_soft_wrap() {
    let mut ui = mount(
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Input } from "@fret_ui/app/core"

import { TextArea } from "@fret_ui/app/core"

export component Main() {
    state line: String = "alpha beta gamma"
    state notes: String = "alpha beta gamma\nsecond line\n日本語 中文 العربية English trailing words"
    col(w: 160px, gap: 12px) {
        Input(value <=> line)
        TextArea(value <=> notes, h: 184px)
    }
}
"#,
        &[],
    );
    let input = one(&ui, Finder::Role(SemanticsRole::TextInput));
    let area = one(&ui, Finder::Role(SemanticsRole::MultilineTextInput));
    let caret = |ui: &mut FretTester, editor, index| {
        let mut cache = std::mem::take(ui.text_cache());
        let bounds = ui
            .tree
            .bounds_for_range_utf16(editor, Utf16Range::new(index, index), &mut cache)
            .unwrap();
        *ui.text_cache() = cache;
        [bounds.x + 1.0, bounds.y + bounds.height * 0.5]
    };
    let click_at = |ui: &mut FretTester, point| {
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
        frame(ui);
    };
    let reverse_drag = |ui: &mut FretTester, from: [f32; 2], to: [f32; 2]| {
        let mouse = PointerId::Mouse;
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(mouse, from));
        ui.dispatch(PointerPhase::Move([to[0] - from[0], to[1] - from[1]]).at(mouse, to));
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(mouse, to));
        frame(ui);
    };
    focus(&mut ui, input);
    let beta = caret(&mut ui, input, 7);
    let alpha = caret(&mut ui, input, 2);
    click_at(&mut ui, beta);
    reverse_drag(&mut ui, beta, alpha);
    assert_eq!(ui.tree.copy_selection(ui.root()), Some("alpha beta"));

    focus(&mut ui, area);
    let second = caret(&mut ui, area, 19);
    let first = caret(&mut ui, area, 2);
    click_at(&mut ui, second);
    click_at(&mut ui, second);
    reverse_drag(&mut ui, second, first);
    assert_eq!(
        ui.tree.copy_selection(ui.root()),
        Some("alpha beta gamma\nsecond line")
    );

    let draft = ui.tree.text_edit(area).unwrap().draft().to_owned();
    let start = "alpha beta gamma\nsecond line\n".encode_utf16().count();
    assert!(ui.tree.set_text_selection_utf16(area, [start; 2]));
    frame(&mut ui);
    let first_line = caret(&mut ui, area, start);
    let last_line = caret(&mut ui, area, draft.encode_utf16().count());
    assert!(last_line[1] > first_line[1]);
    for direction in [NavDirection::Down, NavDirection::Up] {
        let down = direction == NavDirection::Down;
        let stroke = KeyStroke::logical(
            KeyCode::Arrow(direction),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert!(
            ui.dispatch(InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false
            })
            .consumed
        );
        ui.dispatch(InputEvent::KeyUp { stroke });
        frame(&mut ui);
        let range = ui.tree.selected_range_utf16(area).unwrap();
        assert_eq!(range.start, start);
        if down {
            assert!(range.end > start + "日本語 中文 ".encode_utf16().count());
            assert!(
                ui.tree
                    .copy_selection(ui.root())
                    .unwrap()
                    .starts_with("日本語 中文")
            );
        } else {
            assert_eq!(range.end, start);
        }
    }
    assert_eq!(ui.tree.text_edit(area).unwrap().draft(), draft);
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn secret_pin_has_constant_slots_and_only_a_payload_free_completion() {
    let mut ui = mount(
        r#"@fret(1)
import { SecretPinInput } from "@fret_ui/app"
action complete() = "pin.complete"
export component Main() {
    state code: String = ""
    SecretPinInput(value <=> code, length: 6) { on complete => emit complete() }
}
"#,
        &[],
    );
    let editor = part(&ui, "pin_input", "input");
    focus(&mut ui, editor);
    let slots = parts(control(&ui, "pin_input"), "slot").collect::<Vec<_>>();
    assert_eq!(slots.len(), 6);
    let geometry = slots
        .iter()
        .map(|&node| ui.tree.bounds(node))
        .collect::<Vec<_>>();
    for (piece, expected) in [("824", "824"), ("691", "824691")] {
        paste(&mut ui, editor, piece);
        assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), expected);
        assert_masked_without_trace(&ui, editor, expected);
        let path = ui.tree.secret_change_path(editor).unwrap();
        assert_eq!(ui.store.secret_str(path), Some(expected));
        assert_eq!(
            ui.mounted()
                .unwrap()
                .write_binding(editor, "value")
                .unwrap()
                .path(),
            path
        );
        assert_eq!(
            Projection::new(&ui).node(editor).role(),
            Role::PasswordInput
        );
        for (i, &slot) in slots.iter().enumerate() {
            assert_eq!(ui.tree.bounds(slot), geometry[i]);
            for attr in ["data-active", "data-caret", "data-filled"] {
                assert_eq!(ui.tree.state_attr(slot, attr), None);
            }
            assert!(ui.tree.children(slot).iter().any(|&node| matches!(ui.tree.text_content(node),Some(fret_core::text::TextContent::Plain(text)) if text=="•")));
        }
        let actions = ui.take_output().into_actions();
        if expected.len() == 6 {
            let pin = control(&ui, "pin_input").node();
            let provenance = ui
                .with_mount(|tree, store, _, mount| {
                    mount.grant_editor_submit(
                        tree,
                        store,
                        (pin, fret_core::EventKind::named("complete")),
                        (editor, path),
                        "pin.complete",
                    )
                })
                .unwrap()
                .unwrap()
                .editor_provenance()
                .unwrap();
            assert_eq!(provenance.editor().node(), editor);
            assert_eq!(
                provenance.draft_revision(),
                ui.tree.text_edit(editor).unwrap().content_revision()
            );
            assert_eq!(Some(provenance.path_revision()), ui.store.revision(path));
            assert!(
                matches!(actions.as_slice(),[UiAction::Trigger {action,payload:None,..}] if ui.store.action_interner().resolve(*action)==Some("pin.complete"))
            );
        } else {
            assert!(actions.is_empty());
        }
    }
}

#[test]
fn form_forwards_scoped_label_without_an_empty_label_part() {
    let ui = mount(
        r#"@fret(1)
import { Form } from "@fret_ui/app"
export component Main() {
    col { text &heading("Preferences",key: "heading"); Form(show_label: false, labelled_by: &heading) { text("Body") } }
}
"#,
        &[],
    );
    let form = control(&ui, "form");
    assert_eq!(
        ui.tree.semantic_node(form.node()).unwrap().labelled_by,
        Some(node(&ui, "heading"))
    );
    assert_eq!(parts(form, "label").count(), 0);
}

#[test]
fn scrolled_pin_click_uses_surface_coordinates() {
    let mut ui = mount(
        r#"@fret(1)
import { PinInput } from "@fret_ui/app"
export component Main() {
    state code: String = "123456"
    scroll_view(key: "scroll", w: 380px, h: 180px, axis: .y) {
        col(w: 100%, h: .fit) { frame(h: 120px); PinInput(value <=> code); frame(h: 200px) }
    }
}"#,
        &[],
    );
    let scroll = node(&ui, "scroll");
    assert!(ui.tree.set_scroll_offset(scroll, [0.0, 100.0]));
    frame(&mut ui);
    let slot = parts(control(&ui, "pin_input"), "slot").nth(2).unwrap();
    let point = center(&ui, slot);
    assert!(!ui.tree.bounds(slot).unwrap().contains(point[0], point[1]));
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        ui.dispatch(phase.at(PointerId::Mouse, point));
    }
    frame(&mut ui);
    assert_eq!(
        ui.tree
            .text_edit(part(&ui, "pin_input", "input"))
            .unwrap()
            .caret(),
        2
    );
}

#[test]
fn search_enter_reaches_only_a_subscribed_submit_handler_or_the_form() {
    for (subscribed, field) in [(false, false), (true, false), (false, true), (true, true)] {
        let (start, end) = if field {
            ("Field(label: \"Lookup\") {", "}")
        } else {
            ("", "")
        };
        let listener = if subscribed {
            "{ on submit => emit search() }"
        } else {
            ""
        };
        let mut ui = mount(
            &format!(
                r#"@fret(1)
import {{ Form, Field, SearchInput }} from "@fret_ui/app"
action save() = "save"
action search() = "search"
export component Main() {{
    Form(show_submit: true) {{
        on submit => emit save()
        {start} SearchInput() {listener} {end}
    }}
}}"#
            ),
            &[],
        );
        let editor = node(&ui, "search_input");
        focus(&mut ui, editor);
        press(&mut ui, KeyCode::Enter);
        let actions = ui.take_output().into_actions();
        let expected = if subscribed { "search" } else { "save" };
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger {action,..}] if ui.store.action_interner().resolve(*action) == Some(expected)),
            "{expected} {actions:?}"
        );
    }
}

#[test]
fn tag_form_validates_the_selection_and_focuses_the_combobox_editor() {
    let mut ui = mount(
        r#"@fret(1)
import { Form, TagInput } from "@fret_ui/app"
extern tags: List<RowKey>
extern issue: String
action save() = "save"
export component Main() {
    Form(show_submit: true) {
        on submit => emit save()
        TagInput(value <=> tags, error: issue, required: true, items: [{id: 1u64, label: "Design"}])
    }
}"#,
        &[("tags", UiValue::List([].into())), ("issue", "".into())],
    );
    let editor = part(&ui, "combobox", "input");
    for issue in ["", "Already used"] {
        if !issue.is_empty() {
            set(&mut ui, "tags", UiValue::List([UiValue::U64(1)].into()));
            set(&mut ui, "issue", issue);
        }
        click_submit(&mut ui);
        assert_eq!(ui.tree.focused(), Some(editor));
        assert!(ui.take_output().actions().is_empty());
        assert_eq!(
            ui.tree
                .state_attr(control(&ui, "field").node(), "data-invalid"),
            Some("true")
        );
    }
    set(&mut ui, "issue", "");
    click_submit(&mut ui);
    assert!(
        matches!(ui.take_output().actions(), [UiAction::Trigger {action,..}] if ui.store.action_interner().resolve(*action)==Some("save"))
    );
}

#[test]
fn form_uses_only_nonempty_fallback_labels_and_declarative_reset() {
    for (label, external) in [
        ("", false),
        ("fill label { text(\"Options\") }", false),
        ("fill label { text(\"Options\") }", true),
    ] {
        let relation = if external { "labelled_by: &title," } else { "" };
        let mut ui = mount(
            &format!(
                r#"@fret(1)
import {{ Form, Input }} from "@fret_ui/app"
action reset_done() = "reset.done"
export component Main() {{
    state title_value: String = "Draft"
    col {{
        text &title("Settings", key: "title")
        Form({relation} show_reset: true) {{
            on reset => emit reset_done()
            {label}
            Input(value <=> title_value)
        }}
    }}
}}"#
            ),
            &[],
        );
        let form = control(&ui, "form");
        let expected = if external {
            Some(node(&ui, "title"))
        } else if label.is_empty() {
            None
        } else {
            Some(part(&ui, "form", "label"))
        };
        assert_eq!(
            ui.tree.semantic_node(form.node()).unwrap().labelled_by,
            expected
        );
        let editor = one(&ui, Finder::Role(SemanticsRole::TextInput));
        focus(&mut ui, editor);
        ui.dispatch(InputEvent::TextCommit("!".into()));
        frame(&mut ui);
        assert_ne!(ui.tree.text_edit(editor).unwrap().draft(), "Draft");
        let reset = part(&ui, "form", "reset");
        Projection::new(&ui).invoke(&mut ui, reset);
        frame(&mut ui);
        assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "Draft");
        assert!(
            matches!(ui.take_output().actions(), [UiAction::Trigger {action,..}] if ui.store.action_interner().resolve(*action)==Some("reset.done"))
        );
    }
}

#[test]
fn declarative_reset_preserves_secret_editors_and_proposes_controlled_initial_values() {
    let mut ui = mount(
        r#"@fret(1)
import { Form, SecretPinInput } from "@fret_ui/app"
extern amount: Number
action reset_done() = "reset.done"
export component Main() {
    state code: String = ""
    Form(show_reset: true) {
        on reset => emit reset_done()
        field() {
            frame() @wire(headless::Field::Input) as part input {
                drag_number(value <=> amount, min: 0, max: 10) {
                    text_input(key: "amount-editor", w: 120px, h: 24px) @wire(headless::DragNumber::Input) as part input
                }
            }
        }
        SecretPinInput(value <=> code)
    }
}"#,
        &[("amount", 2.0.into())],
    );
    let secret = part(&ui, "pin_input", "input");
    focus(&mut ui, secret);
    paste(&mut ui, secret, "824");
    let path = ui.tree.secret_change_path(secret).unwrap();
    assert_eq!(ui.store.secret_str(path), Some("824"));
    set(&mut ui, "amount", 7.0);
    assert_eq!(
        control(&ui, "drag_number").accepted_value().as_f64(),
        Some(7.0)
    );
    let reset = part(&ui, "form", "reset");
    Projection::new(&ui).invoke(&mut ui, reset);
    frame(&mut ui);
    let actions = ui.take_output().into_actions();
    let [
        UiAction::SetPath {
            mode: fret_core::EditMode::Absolute(UiValue::F64(7.0)),
            phase: fret_core::EditPhase::Begin,
            tx: begin,
            ..
        },
        proposal @ UiAction::SetPath {
            mode: fret_core::EditMode::Absolute(UiValue::F64(2.0)),
            phase: fret_core::EditPhase::Commit,
            tx: commit,
            ..
        },
        UiAction::Trigger {
            action,
            payload: None,
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected a controlled reset transaction followed by the reset event");
    };
    assert_eq!(begin, commit);
    assert_eq!(
        ui.store.action_interner().resolve(*action),
        Some("reset.done")
    );
    accept(&mut ui, proposal, 2.0.into());
    frame(&mut ui);
    assert_eq!(
        control(&ui, "drag_number").accepted_value().as_f64(),
        Some(2.0)
    );
    assert_eq!(ui.store.secret_str(path), Some("824"));
    assert_eq!(ui.tree.text_edit(secret).unwrap().draft(), "824");
    assert_masked_without_trace(&ui, secret, "824");
}

const TAG_EDITOR: &str = r#"@fret(1)
import { TagInput } from "@fret_ui/app"
extern mounted: Bool
extern rtl: Bool
export component Main() {
    state tags: List<RowKey> = [1u64]
    col(w: 100%, h: 100%, direction: rtl ? .rtl : .ltr) {
        TagInput(value <=> tags, items: mounted ? [{id: 1u64, label: "Aster"}, {id: 2u64, label: "Birch"}] : [{id: 2u64, label: "Birch"}])
    }
}"#;

fn tag_editor(rtl: bool) -> (FretTester, NodeId, NodeId) {
    let mut ui = mount(TAG_EDITOR, &[("mounted", true.into()), ("rtl", rtl.into())]);
    let editor = part(&ui, "combobox", "input");
    let chip = part(&ui, "combobox", "chip");
    focus(&mut ui, editor);
    (ui, editor, chip)
}

#[test]
fn tag_input_chip_yields_to_text_paste_and_ime_without_replacing_the_draft() {
    for method in ["text", "paste", "ime"] {
        let (mut ui, editor, chip) = tag_editor(false);
        press(&mut ui, KeyCode::Arrow(NavDirection::Left));
        assert_eq!(ui.tree.state_attr(chip, "data-active"), Some("true"));
        if method == "ime" {
            ui.dispatch(InputEvent::ImePreedit {
                text: "ab".into(),
                selection_utf16: None,
            });
            frame(&mut ui);
            assert_eq!(ui.tree.state_attr(chip, "data-active"), None);
            assert!(ui.tree.text_commit_is_ime(editor));
        }
        if method == "paste" {
            paste(&mut ui, editor, "abc");
        } else {
            ui.dispatch(InputEvent::TextCommit("abc".into()));
        }
        frame(&mut ui);
        assert_eq!(
            ui.tree.text_edit(editor).unwrap().draft(),
            "abc",
            "{method}"
        );
        assert_eq!(ui.tree.state_attr(chip, "data-active"), None);
        assert_ne!(
            ui.tree.semantic_node(editor).unwrap().active_descendant,
            Some(chip)
        );
        let stroke = KeyStroke::logical(
            KeyCode::Character("z".into()),
            ui.tree.shortcut_platform().primary_modifiers(),
        );
        ui.dispatch(InputEvent::KeyDown {
            stroke,
            repeat: false,
        });
        frame(&mut ui);
        assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "");
    }
}

#[test]
fn tag_input_arrow_movement_cannot_also_enter_a_chip() {
    let (mut ui, editor, chip) = tag_editor(false);
    ui.dispatch(InputEvent::TextCommit("a".into()));
    frame(&mut ui);
    assert_eq!(ui.tree.text_edit(editor).unwrap().caret(), 1);
    press(&mut ui, KeyCode::Arrow(NavDirection::Left));
    assert_eq!(ui.tree.text_edit(editor).unwrap().caret(), 0);
    assert_eq!(ui.tree.state_attr(chip, "data-active"), None);
    press(&mut ui, KeyCode::Delete);
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "");
    assert_eq!(part(&ui, "combobox", "chip"), chip);
}

#[test]
fn tag_input_chip_owns_enter_and_relinquishes_popup_highlight_in_both_directions() {
    for rtl in [false, true] {
        let (mut ui, editor, chip) = tag_editor(rtl);
        let (back, forward) = if rtl {
            (NavDirection::Right, NavDirection::Left)
        } else {
            (NavDirection::Left, NavDirection::Right)
        };
        press(&mut ui, KeyCode::Arrow(NavDirection::Down));
        let birch = one(
            &ui,
            Finder::Role(SemanticsRole::Option).and(Finder::Label("Birch")),
        );
        if ui.tree.semantic_node(editor).unwrap().active_descendant != Some(birch) {
            press(&mut ui, KeyCode::Arrow(NavDirection::Down));
        }
        assert_eq!(ui.tree.state_attr(birch, "data-active"), Some("true"));
        press(&mut ui, KeyCode::Arrow(back));
        assert_eq!(
            ui.tree.semantic_node(editor).unwrap().active_descendant,
            Some(chip)
        );
        assert_ne!(ui.tree.state_attr(birch, "data-active"), Some("true"));
        press(&mut ui, KeyCode::Enter);
        assert_eq!(part(&ui, "combobox", "chip"), chip);
        assert_eq!(parts(control(&ui, "combobox"), "chip").count(), 1);
        press(&mut ui, KeyCode::Arrow(forward));
        assert_eq!(
            ui.tree.semantic_node(editor).unwrap().active_descendant,
            Some(birch)
        );
        assert_eq!(ui.tree.state_attr(birch, "data-active"), Some("true"));
        press(&mut ui, KeyCode::Arrow(back));
        assert_eq!(
            ui.tree.semantic_node(editor).unwrap().active_descendant,
            Some(chip)
        );
        set(&mut ui, "mounted", false);
        assert_eq!(parts(control(&ui, "combobox"), "chip").count(), 0);
        set(&mut ui, "mounted", true);
        let chip = part(&ui, "combobox", "chip");
        assert_eq!(ui.tree.focused(), Some(editor));
        assert_ne!(
            ui.tree.semantic_node(editor).unwrap().active_descendant,
            Some(chip)
        );
        assert_eq!(ui.tree.state_attr(chip, "data-active"), None);
    }
}

#[test]
fn validation_generation_is_invalidated_by_submit_and_reset() {
    let mut ui = mount(
        r#"@fret(1)
import { Form, Field, Input } from "@fret_ui/app"
extern generation: Int
extern response: Int
extern issue: String
action submitted()
action cleared()
export component Main() {
    state draft: String = "Mira"
    Form(show_submit: true, show_reset: true) {
        on submit => emit submitted()
        on reset => emit cleared()
        Field(label: "Name", error: response == generation ? issue : "") {
            Input(value <=> draft)
        }
    }
}"#,
        &[
            ("generation", 0_i64.into()),
            ("response", 0_i64.into()),
            ("issue", "".into()),
        ],
    );
    let editor = one(&ui, Finder::Role(SemanticsRole::TextInput));
    let submit = part(&ui, "form", "trigger");
    let reset = part(&ui, "form", "reset");
    focus(&mut ui, editor);
    focus(&mut ui, submit);
    assert_eq!(ui.tree.focused(), Some(submit));
    let blur = 1_i64;
    set(&mut ui, "generation", blur);
    Projection::new(&ui).invoke(&mut ui, submit);
    expect_event(&mut ui, "submitted", None);
    let submission = blur + 1;
    set(&mut ui, "generation", submission);
    Projection::new(&ui).invoke(&mut ui, reset);
    expect_event(&mut ui, "cleared", None);
    let reset_generation = submission + 1;
    set(&mut ui, "generation", reset_generation);
    // Reject stale responses before either half of the accepted response changes.
    let deliver = |ui: &mut FretTester, revision: i64, message: &str| {
        let generation = ui.store.path("generation");
        if ui.store.get(generation) != Some(&UiValue::I64(revision)) {
            return;
        }
        let id = ui.store.path("response");
        assert!(ui.store.set(id, revision.into()));
        set(ui, "issue", message);
        assert!(ui.take_output().actions().is_empty());
    };
    for (old, message) in [
        (submission, "Submission rejected"),
        (blur, "Name already taken"),
    ] {
        deliver(&mut ui, old, message);
        let native = Projection::new(&ui);
        assert!(native.node(editor).error_message().is_none());
        assert_ne!(native.node(editor).invalid(), Some(Invalid::True));
    }
    focus(&mut ui, editor);
    focus(&mut ui, submit);
    let current = reset_generation + 1;
    set(&mut ui, "generation", current);
    deliver(&mut ui, current, "Name unavailable");
    let native = Projection::new(&ui);
    assert_eq!(native.node(editor).invalid(), Some(Invalid::True));
    assert!(native.node(editor).error_message().is_some());
    for late in [blur, submission, reset_generation] {
        deliver(&mut ui, late, "");
        let native = Projection::new(&ui);
        assert_eq!(native.node(editor).invalid(), Some(Invalid::True));
        let error = ui
            .tree
            .semantic_node(editor)
            .unwrap()
            .properties
            .unwrap()
            .error_message
            .unwrap();
        assert_eq!(native.node(editor).error_message(), Some(native.id(error)));
        let issue = ui.store.path("issue");
        assert_eq!(
            ui.store.get(issue).and_then(UiValue::as_str),
            Some("Name unavailable")
        );
    }
    Projection::new(&ui).invoke(&mut ui, reset);
    expect_event(&mut ui, "cleared", None);
    set(&mut ui, "generation", current + 1);
    assert!(Projection::new(&ui).node(editor).error_message().is_none());
    assert!(ui.take_output().actions().is_empty());
}
