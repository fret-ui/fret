#![forbid(unsafe_code)]

use super::Ui;
use fret_base::{RowKey, SemanticDispatch, TreeRow, WriteOutcome};
use fret_core::{
    InputDeviceId, NodeId, NodeKind, NodeStyle, PseudoState, SeatId,
    behaviors::{FocusScope, Layer, LayerKind, OpenPresentation},
    semantics::{SemanticActionRequest, SemanticsActions as A},
};
use fret_data::{DataStore, UiValue, patch::MountDelta};

const PRIMARY: SeatId = SeatId::PRIMARY;
const OTHER: SeatId = SeatId(2);
const SCENE: &str = r#"@fret(1)
extern reading: Number
extern channels: List<Number>
extern binding: String
action pressed()
action revealed()
action continued()
action toggled(key: String, checked: Bool)
export component Main() {
    col {
        col(key: "scope") { button(key: "anchor", h: 24px) }
        button(key: "outside", h: 24px)
        TARGET
    }
}
"#;
const NUMBER: &str = r#"drag_number(key: "control", default_value: 10.0, min: 0, max: 100, step: 1) {
    text_input(key: "target", w: 100px, h: 24px) @wire(headless::DragNumber::Input) as export part input
}"#;
const RADIO: &str = r#"radio_group(key: "control", default_value: "a") {
    row(key: "first", item_key: "a") @wire(headless::RadioGroup::Item) as export part item
    row(key: "target", item_key: "b") @wire(headless::RadioGroup::Item) as export part item
}"#;
const TYPEWRITER: &str = r#"typewriter(key: "control", text: "Hello") {
    on complete => emit revealed()
    on advance => emit continued()
    text("Hello", selectable: false) @wire(headless::Typewriter::Text) as export part text
    row(key: "target") @wire(headless::Typewriter::Advance) as export part advance
}"#;
const TREE: &str = r#"Outline {
    on toggle(key: row, checked: checked) => emit toggled(key: row, checked: checked)
}"#;
const ROW: &str = r#"component Outline() wraps headless::TreeView {
    event toggle(key: String, checked: Bool)
    tree_view(key: "control", row_template: "Row", row_height: 24, w: 180px, h: 72px) {
        scroll_view(w: 100%, h: 100%, axis: .y) {
            host_slot(key: "content") @wire(headless::TreeView::Content) as export part content
        }
    }
}
export component Row() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row(w: 180px, h: 24px) as export part item {
        row(key: "target", w: 28px, h: 24px) @wire(headless::TreeView::Toggle) as export part toggle
    }
}"#;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Normal,
    Trapped(SeatId),
    Unfocused,
    LateFocus,
    Modal,
    Disabled,
    Hidden,
    ReadOnly,
    Retired,
    Blocked,
}

enum Effect {
    Value(UiValue),
    Trigger(&'static str),
    Hold,
    Capture,
    Complete,
    ReducedMotion,
}

fn scene(body: &str) -> Ui {
    let mut source = SCENE.replace("TARGET", body);
    if body == TREE {
        source.push_str(ROW);
    }
    let mut store = DataStore::new();
    for (path, value) in [
        ("reading", UiValue::F64(10.0)),
        (
            "channels",
            UiValue::from(vec![UiValue::F64(0.0), UiValue::F64(10.0)]),
        ),
        ("binding", "Key(E)".into()),
    ] {
        let path = store.path(path);
        assert!(store.set(path, value));
    }
    let (runtime, tree, store, mount) = crate::common::mount(&source, "Main", store);
    let mut ui = Ui {
        runtime,
        tree,
        store,
        mount,
    };
    if body == TREE {
        ui.layout();
        let id = ui.control("control");
        ui.runtime
            .set_tree_view_rows_by_key(
                &mut ui.tree,
                &mut ui.store,
                id,
                [TreeRow::new_typed(RowKey::from("item"), "Item")],
            )
            .unwrap();
        ui.layout();
    }
    ui
}

// Publish again under the new scopes so stale actions from mount cannot mask a drop.
fn reproject(ui: &mut Ui) {
    let mut delta = MountDelta::default();
    delta.props_changed.push(ui.node("control"));
    ui.runtime
        .reconcile(&mut ui.tree, &mut ui.store, &ui.mount, &delta);
}

fn dispatch(ui: &mut Ui, seat: SeatId, target: NodeId, action: A) -> SemanticDispatch {
    let request = SemanticActionRequest::new(
        &ui.tree,
        target,
        action,
        (action == A::SET_VALUE).then_some(42.0),
    );
    ui.runtime.dispatch_semantic_detailed_for_seat(
        &mut ui.tree,
        &mut ui.store,
        ui.mount.root(),
        seat,
        request,
    )
}

#[track_caller]
fn matrix(body: &str, action: A, effect: Effect) {
    for row in [
        Row::Normal,
        Row::Unfocused,
        Row::LateFocus,
        Row::Trapped(PRIMARY),
        Row::Trapped(OTHER),
        Row::Modal,
        Row::Disabled,
        Row::Hidden,
        Row::Retired,
        Row::ReadOnly,
    ] {
        if row == Row::ReadOnly && body == TYPEWRITER {
            continue;
        }
        check_row(body, action, &effect, row);
    }
}

#[track_caller]
fn prepare(ui: &mut Ui, target: NodeId, focus: NodeId, effect: &Effect, row: Row) {
    let surface = ui.mount.root();
    if matches!(effect, Effect::ReducedMotion) {
        ui.tree.set_reduced_motion(true);
    }
    if matches!(effect, Effect::Complete) {
        assert!(dispatch(ui, OTHER, target, A::ACTIVATE).handled);
    }
    ui.tree.set_focus_scope(
        ui.node("scope"),
        Some(FocusScope {
            trap: true,
            ..Default::default()
        }),
    );
    ui.tree
        .set_pointer_device_seat(InputDeviceId::DEFAULT, OTHER);
    for owner in [PRIMARY, OTHER] {
        if owner == OTHER && matches!(row, Row::Unfocused | Row::LateFocus) {
            ui.tree.clear_focus_for_seat(OTHER);
            continue;
        }
        let trapped = row == Row::Trapped(owner)
            || matches!(
                row,
                Row::Unfocused | Row::LateFocus | Row::Retired | Row::Blocked
            ) && owner == PRIMARY;
        let node = if trapped {
            ui.node("anchor")
        } else if row == Row::Blocked {
            ui.node("outside")
        } else {
            focus
        };
        assert!(
            ui.tree.set_focus_for_seat(surface, owner, node),
            "{row:?} {owner:?}"
        );
    }
    match row {
        Row::Modal => {
            let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
            ui.tree
                .open_presentation(OpenPresentation::surface(
                    surface,
                    Layer::new(modal, LayerKind::Modal),
                ))
                .unwrap();
        }
        Row::Hidden => {
            ui.tree.set_aria_hidden(target, true);
        }
        Row::Disabled => ui
            .tree
            .set_pseudo_state(target, PseudoState::DISABLED, true),
        Row::ReadOnly => ui
            .tree
            .set_pseudo_state(target, PseudoState::READ_ONLY, true),
        Row::Retired => {
            let stamp = ui.tree.seat_stamp(OTHER);
            ui.tree.retire_input_seat(OTHER);
            assert!(!ui.tree.is_seat_stamp_live(stamp));
        }
        _ => {}
    }
    reproject(ui);
    let _ = ui.actions();
}

#[track_caller]
fn check_row(body: &str, action: A, effect: &Effect, row: Row) {
    for seat in [PRIMARY, OTHER] {
        let mut ui = scene(body);
        let surface = ui.mount.root();
        let id = ui.control("control");
        let target = ui
            .tree
            .find_by_key(surface, "target")
            .unwrap_or_else(|| ui.node("control"));
        let focus = if body == TREE {
            ui.node("control")
        } else {
            target
        };
        let detail = format!("{body} {action:?} {row:?} {seat:?}");
        prepare(&mut ui, target, focus, effect, row);
        let advertised = matches!(
            row,
            Row::Normal | Row::Trapped(_) | Row::Unfocused | Row::LateFocus | Row::Retired
        );
        let allowed = match row {
            Row::Normal => true,
            Row::Trapped(owner) => seat != owner,
            Row::Unfocused | Row::LateFocus => seat == OTHER,
            _ => false,
        };
        assert_eq!(
            ui.tree.has_control_semantic_action(target, action),
            advertised,
            "{detail}"
        );
        if matches!(row, Row::Unfocused | Row::LateFocus) {
            assert_eq!(ui.tree.focused_for_seat(OTHER), None);
            if row == Row::LateFocus {
                // No reconciliation between acquiring focus and dispatch.
                assert!(ui.tree.set_focus_for_seat(surface, OTHER, focus));
            }
        }
        if row == Row::Retired && seat == OTHER {
            // Requests carry a SeatId, not a generation. A reconnected seat must
            // obey its own scope even for the text editor's built-in SET_VALUE.
            assert_eq!(ui.tree.focused_for_seat(OTHER), None);
            assert!(
                ui.tree
                    .set_focus_for_seat(surface, OTHER, ui.node("anchor"))
            );
        }
        assert_eq!(
            ui.tree
                .semantic_action_allowed_for_seat(surface, seat, target, action),
            allowed,
            "{detail}"
        );
        let before = ui.runtime.state(id).unwrap().accepted_value().clone();
        let result = dispatch(&mut ui, seat, target, action);
        assert_eq!(result.handled, allowed, "{detail}");
        let state = ui.runtime.state(id).unwrap();
        if !allowed {
            assert!(
                result.edit_key.is_none() && !result.consumed_activate,
                "{detail}"
            );
            assert_eq!(state.accepted_value(), &before, "{detail}");
            assert!(state.draft_value().is_none());
            assert!(ui.actions().is_empty(), "{detail}");
            continue;
        }
        match effect {
            Effect::Value(value) => {
                assert_eq!(result.edit_key.unwrap().seat(), seat);
                assert_eq!(state.displayed_value(), value, "{detail}");
            }
            Effect::Hold => assert_eq!(ui.tree.state_attr(target, "data-state"), Some("holding")),
            Effect::Capture => assert!(ui.runtime.input_capture_is_armed(id)),
            Effect::Trigger(_) | Effect::Complete | Effect::ReducedMotion => {
                let name = if let Effect::Trigger(name) = effect {
                    *name
                } else {
                    "continued"
                };
                let actions = ui.actions();
                assert_eq!(actions.len(), 1, "{detail}");
                assert_eq!(ui.trigger_name(&actions[0]), Some((name, seat)), "{detail}");
            }
        }
    }
}

#[test]
fn number_field_and_scrub_number() {
    let scrub = NUMBER.replace("step: 1", "step: 1, scrub_input: true");
    for (action, value) in [
        (A::INCREMENT, 11.0),
        (A::DECREMENT, 9.0),
        (A::SET_VALUE, 42.0),
    ] {
        matrix(NUMBER, action, Effect::Value(UiValue::F64(value)));
        matrix(&scrub, action, Effect::Value(UiValue::F64(value)));
    }
}

#[test]
fn pending_number_receipt_blocks_both_seats() {
    let mut ui = scene(&NUMBER.replace("default_value: 10.0", "value <=> reading"));
    let id = ui.control("control");
    let target = ui.node("target");
    let key = dispatch(&mut ui, OTHER, target, A::INCREMENT)
        .edit_key
        .unwrap();
    for action in [A::INCREMENT, A::DECREMENT, A::SET_VALUE] {
        assert!(!ui.tree.has_control_semantic_action(target, action));
        for seat in [PRIMARY, OTHER] {
            assert!(!dispatch(&mut ui, seat, target, action).handled);
            assert_eq!(ui.runtime.state(id).unwrap().edit_key(), Some(key));
        }
    }
    ui.tree.retire_input_seat(OTHER);
    assert!(!ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        key,
        WriteOutcome::Accepted {
            canonical: UiValue::F64(11.0),
            revision: 2
        }
    ));
    assert_eq!(
        ui.runtime.state(id).unwrap().accepted_value(),
        &UiValue::F64(10.0)
    );
}

#[test]
fn radio_group_and_segmented_control() {
    for source in [
        RADIO.to_owned(),
        RADIO.replace(
            "default_value",
            r#"orientation: .horizontal, default_value"#,
        ),
        RADIO
            .replace("radio_group", "toggle_group")
            .replace("RadioGroup::", "ToggleGroup::"),
    ] {
        matrix(&source, A::ACTIVATE, Effect::Value("b".into()));
    }
    check_row(
        &RADIO.replace(r#"item_key: "b""#, r#"item_key: "a""#),
        A::ACTIVATE,
        &Effect::Value("b".into()),
        Row::Blocked,
    );
}

#[test]
fn typewriter_dialog() {
    matrix(TYPEWRITER, A::ACTIVATE, Effect::Trigger("revealed"));
    matrix(TYPEWRITER, A::ACTIVATE, Effect::Complete);
    matrix(TYPEWRITER, A::ACTIVATE, Effect::ReducedMotion);
}

#[test]
fn checkbox_group_item_and_select_all() {
    let group = r#"checkbox_group(key: "control") {
        row(key: "all") @wire(headless::CheckboxGroup::Trigger) as export part trigger
        row(key: "one", item_key: "a") @wire(headless::CheckboxGroup::Item) as export part item
    }"#;
    for key in ["one", "all"] {
        matrix(
            &group.replace(key, "target"),
            A::ACTIVATE,
            Effect::Value(UiValue::from(vec![UiValue::from("a")])),
        );
    }
}

#[test]
fn buttons() {
    let button = r#"base_button(key: "control") {
        on press => emit pressed()
        row(key: "target") @wire(headless::Button::Trigger) as export part trigger
    }"#;
    matrix(button, A::ACTIVATE, Effect::Trigger("pressed"));
    matrix(
        r#"base_button(key: "control") { on press => emit pressed() }"#,
        A::ACTIVATE,
        Effect::Trigger("pressed"),
    );
    matrix(
        &button
            .replace("base_button", "hold_button")
            .replace("Button::", "HoldButton::"),
        A::ACTIVATE,
        Effect::Hold,
    );
    check_row(
        &button.replacen("key:", "loading: true, key:", 1),
        A::ACTIVATE,
        &Effect::Trigger("pressed"),
        Row::Blocked,
    );
}

#[test]
fn input_capture() {
    matrix(
        r#"input_capture(key: "control", value <=> binding) {
        row(key: "target") @wire(headless::InputCapture::Trigger) as export part trigger
    }"#,
        A::ACTIVATE,
        Effect::Capture,
    );
}

#[test]
fn tree_toggle() {
    matrix(TREE, A::ACTIVATE, Effect::Trigger("toggled"));
}

#[test]
fn single_slider() {
    let slider = r#"slider(key: "control", default_value: 10, min: 0, max: 100, step: 1) {
        row(w: 200px, h: 24px) @wire(headless::Slider::Track) as export part track {
            row(key: "target") @wire(headless::Slider::Thumb) as export part thumb
        }
    }"#;
    for (action, value) in [
        (A::INCREMENT, 11.0),
        (A::DECREMENT, 9.0),
        (A::SET_VALUE, 42.0),
    ] {
        matrix(slider, action, Effect::Value(UiValue::F64(value)));
    }
}

#[test]
fn push_slider_with_adjacent_thumbs() {
    matrix(
        r#"slider(key: "control", value <=> channels, min: 0, max: 100, step: 5, collision: .push, min_steps_between_values: 2) {
        row(w: 200px, h: 24px) @wire(headless::Slider::Track) as export part track {
            row(key: "target") @wire(headless::Slider::Thumb) as export part thumb
            row(key: "peer") @wire(headless::Slider::Thumb) as export part thumb
        }
    }"#,
        A::INCREMENT,
        Effect::Value(UiValue::from(vec![UiValue::F64(5.0), UiValue::F64(15.0)])),
    );
}
