use super::*;
use fret_core::{
    PointerButton,
    input::{KeyChord, PointerPhase, ScrollPhase, ShortcutPlatform},
    semantics::{SemanticActionRequest, SemanticsActions},
};
use fret_render::Rect;

fn center(rect: Rect) -> [f32; 2] {
    [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0]
}

fn semantic(ui: &mut FretTester, target: NodeId, action: SemanticsActions) {
    let value = ui.tree.semantic_node(target).unwrap();
    assert!(
        value.actions.contains(action),
        "{:?} has no {action:?}",
        value.role
    );
    assert!(
        ui.run_semantic_action(SemanticActionRequest {
            target,
            action,
            semantics_id: ui.tree.semantics_id(target),
            numeric: value
                .numeric
                .and_then(|range| range.action_value(action, None)),
        })
    );
    ui.pump(Duration::ZERO).unwrap();
}

#[test]
fn field_semantics_and_composite_keyboard_routes_follow_focus_owners() {
    const SOURCE: &str = r#"@fret(1)
import { Button, Input, NumberField, Popover, RadioGroup, Tabs } from "@fret_ui/app"
import { IconButton } from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"
action reset() = "account.reset"
export component Scene() {
    state amount: Number? = 4.0
    col(w: 100%, h: 100%, pad: 12dp, gap: 5dp) {
        Input(label: "Account", required: true, description: "Workspace address", error: "Missing account")
        IconButton(label: "Reset account", icon: $Icons.refresh) { on activate => emit reset() }
        NumberField(label: "Retries", value <=> amount, min: 0, max: 8, step: 2)
        Button(label: "Before popup")
        Popover(title: "Popup contents", attached: true, trigger_label: "Popup trigger") {
            fill trigger { Button(label: "Popup trigger") }
        }
        Button(label: "After popup")
        Tabs(items: [{ id: 1u64, label: "Design" }, { id: 2u64, label: "Preview" }])
        RadioGroup(label: "Density", items: [{ id: 1u64, label: "Standard" }, { id: 2u64, label: "Compact" }])
    }
}
"#;
    let mut ui = SceneBuilder::new(SOURCE, [460, 450]).mount();
    let named = |ui: &FretTester, name, role| only(ui, Finder::Label(name).and(Finder::Role(role)));
    let editor = keyed(&ui, "input");
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(editor));
    let semantics = ui.tree.semantic_node(editor).unwrap();
    assert_eq!(semantics.role, SemanticsRole::TextInput);
    assert_eq!(semantics.label.as_deref(), Some("Account"));
    assert!(semantics.flags.contains(SemanticsFlags::INVALID));
    assert_eq!(semantics.properties.as_ref().unwrap().required, Some(true));
    let description = required_text(&ui, "Workspace address");
    assert_eq!(semantics.described_by, Some(description));
    assert!(ui.tree.semantic_error_message_target(editor).is_some());

    let icon = named(&ui, "Reset account", SemanticsRole::Button);
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(icon));
    semantic(&mut ui, icon, SemanticsActions::ACTIVATE);
    assert_action(&mut ui, "account.reset", None);

    key_down(&mut ui, KeyCode::Tab);
    let numeric = ui.tree.focused().expect("number editor focus");
    let number = |ui: &FretTester| {
        ui.tree
            .semantic_node(numeric)
            .unwrap()
            .numeric
            .unwrap()
            .value
    };
    assert_eq!(
        ui.tree.semantic_node(numeric).unwrap().label.as_deref(),
        Some("Retries")
    );
    assert_eq!(number(&ui), 4.0);
    semantic(&mut ui, numeric, SemanticsActions::INCREMENT);
    assert_eq!(number(&ui), 6.0);
    semantic(&mut ui, numeric, SemanticsActions::DECREMENT);
    assert_eq!(number(&ui), 4.0);

    let before = named(&ui, "Before popup", SemanticsRole::Button);
    let after = named(&ui, "After popup", SemanticsRole::Button);
    assert!(ui.tree.set_focus_in(ui.root(), before));
    key_down(&mut ui, KeyCode::Tab);
    let trigger = ui.tree.focused().expect("popup trigger focus");
    let trigger_semantics = ui.tree.semantic_node(trigger).unwrap();
    assert_eq!(trigger_semantics.label.as_deref(), Some("Popup trigger"));
    assert!(trigger_semantics.has_popup.is_some());
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(after));

    for (first, next, role, arrow, state) in [
        (
            "Design",
            "Preview",
            SemanticsRole::Tab,
            NavDirection::Right,
            PseudoState::SELECTED,
        ),
        (
            "Standard",
            "Compact",
            SemanticsRole::RadioButton,
            NavDirection::Down,
            PseudoState::CHECKED,
        ),
    ] {
        let first = named(&ui, first, role);
        let next = named(&ui, next, role);
        assert!(ui.tree.set_focus_in(ui.root(), first));
        key_down(&mut ui, KeyCode::Arrow(arrow));
        assert_eq!(ui.tree.focused(), Some(next));
        assert!(ui.tree.pseudo_state(next).contains(state));
        assert!(!ui.tree.pseudo_state(first).contains(state));
    }
}

#[test]
fn edge_overlays_delegate_read_only_dismissal_and_retire_scroll_gestures() {
    const SOURCE: &str = r##"@fret(1)
import { Drawer, Sheet } from "@fret_ui/app"
extern readonly open: Bool
action ask_close() = "overlay.dismiss"
export component Scene() {
    stack(w: 100%, h: 100%) {
        scroll_view(key: "background", w: 100%, h: 100%, axis: .y) {
            frame(w: 100%, h: 1100dp, bg: #B9C9D9)
        }
        OVERLAY(open: open, title: "Review", close_label: "Close review", swipe: true) {
            on dismiss => emit ask_close()
            fill { frame(w: 100%, h: 900dp, bg: #8497AD) { text("Scrollable review") } }
        }
    }
}
"##;
    for overlay in ["Sheet", "Drawer"] {
        let mut store = DataStore::new();
        let open = store.path("open");
        assert!(store.set(open, true.into()));
        let mut ui = SceneBuilder::new(&SOURCE.replace("OVERLAY", overlay), [520, 560])
            .store(store)
            .mount();
        let panel = package_fixtures::part(&ui, "content");
        let scroll = package_fixtures::part(&ui, "body");
        let handle = package_fixtures::part(&ui, "handle");
        let background = keyed(&ui, "background");
        assert!(
            ui.tree.layers().contains(panel),
            "{overlay} refused its read-only dismiss route"
        );
        assert!(ui.tree.scroll_limit(scroll)[1] > 100.0);
        assert!(ui.tree.scroll_limit(background)[1] > 100.0);
        let panel_bounds = required_bounds(&ui, panel);
        let body_point = center(required_bounds(&ui, scroll));

        let touch = PointerId::Touch(17);
        let [point_x, point_y] = body_point;
        for (phase, point) in [
            (
                PointerPhase::Down(PointerButton::Primary),
                [point_x, point_y],
            ),
            (PointerPhase::Move([0.0, -72.0]), [point_x, point_y - 72.0]),
            (
                PointerPhase::Up(PointerButton::Primary),
                [point_x, point_y - 72.0],
            ),
        ] {
            ui.dispatch(phase.at(touch, point));
            ui.pump(Duration::from_millis(16)).unwrap();
        }
        assert!(
            ui.tree.scroll_offset(scroll)[1] > 0.0,
            "{overlay} body pan failed"
        );
        assert_eq!(required_bounds(&ui, panel), panel_bounds);
        assert!(ui.take_output().actions.is_empty());

        let trackpad = |ui: &mut FretTester, point, phase, delta| {
            ui.dispatch(InputEvent::TrackpadScroll {
                id: PointerId::Mouse,
                point,
                delta: [0.0, delta],
                modifiers: Modifiers::default(),
                phase,
            });
            ui.pump(Duration::from_millis(16)).unwrap();
        };
        let scrolled = ui.tree.scroll_offset(scroll)[1];
        trackpad(&mut ui, body_point, ScrollPhase::Started, 24.0);
        trackpad(&mut ui, body_point, ScrollPhase::Moved, 48.0);
        assert!(ui.tree.scroll_offset(scroll)[1] > scrolled);
        key_down(&mut ui, KeyCode::Escape);
        assert_action(&mut ui, "overlay.dismiss", None);
        assert!(
            ui.tree.layers().contains(panel),
            "host has not accepted dismissal"
        );
        assert!(ui.store.set(open, false.into()));
        ui.pump(Duration::ZERO).unwrap();
        assert!(!ui.tree.layers().contains(panel));
        let behind = [20.0, 100.0];
        let offset = ui.tree.scroll_offset(background);
        for phase in [ScrollPhase::Moved, ScrollPhase::Moved, ScrollPhase::Ended] {
            trackpad(&mut ui, behind, phase, 64.0);
            assert_eq!(
                ui.tree.scroll_offset(background),
                offset,
                "{overlay} leaked retired momentum"
            );
            assert!(ui.take_output().actions.is_empty());
        }
        trackpad(&mut ui, behind, ScrollPhase::Started, 24.0);
        trackpad(&mut ui, behind, ScrollPhase::Moved, 48.0);
        trackpad(&mut ui, behind, ScrollPhase::Ended, 0.0);
        assert!(ui.tree.scroll_offset(background)[1] > offset[1]);

        assert!(ui.store.set(open, true.into()));
        ui.pump(Duration::ZERO).unwrap();
        let start = center(required_bounds(&ui, handle));
        let delta = if overlay == "Sheet" {
            [152.0, 0.0]
        } else {
            [0.0, 174.0]
        };
        let end = [start[0] + delta[0], start[1] + delta[1]];
        let touch = PointerId::Touch(18);
        let before = ui.tree.scroll_offset(scroll);
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(touch, start));
        ui.dispatch(PointerPhase::Move(delta).at(touch, end));
        ui.pump(Duration::from_millis(16)).unwrap();
        assert_ne!(
            required_bounds(&ui, panel),
            panel_bounds,
            "{overlay} handle never moved its panel"
        );
        assert_eq!(ui.tree.scroll_offset(scroll), before);
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(touch, end));
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, "overlay.dismiss", None);
        assert!(ui.store.set(open, false.into()));
        ui.pump(Duration::ZERO).unwrap();
        assert!(!ui.tree.layers().contains(panel));

        assert!(ui.store.set(open, true.into()));
        ui.pump(Duration::ZERO).unwrap();
        ui.click(
            &Finder::Label("Close review").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, "overlay.dismiss", None);
    }
}
#[test]
fn editor_and_collection_routes_preserve_types_and_current_receipts() {
    use fret_core::ChangeSource;

    const SOURCE: &str = r#"@fret(1)
import { ChoiceItem, SegmentedControl, TextArea } from "@fret_ui/app"
extern draft: String
extern selection: RowKey?
action submit_notes() = "notes.submit"
const choices: List<ChoiceItem> = [
    { id: 1u64, label: "Unsigned" },
    { id: 2u64, label: "Second" },
    { id: 3u64, label: "Another" },
]
component Relay(inout draft: String, inout selected: RowKey?) {
    col(w: 100%, gap: 8dp) {
        TextArea(value <=>? draft, commit: "enter", label: "Notes") {
            on submit => emit submit_notes()
        }
        SegmentedControl(selected <=>? selected, items: choices)
    }
}
component Required(inout! draft: String, inout! selected: RowKey?) {
    Relay(draft <=> draft, selected <=> selected)
}
export component Scene() {
    col(w: 100%, h: 100%, pad: 8dp) { Required(draft <=> draft, selected <=> selection) }
}
"#;
    let mut store = DataStore::new();
    let draft = store.path("draft");
    let selection = store.path("selection");
    assert!(store.set(draft, "pending".into()));
    assert!(store.set(selection, 1u64.into()));
    let mut ui = SceneBuilder::new(SOURCE, [400, 240]).store(store).mount();
    ui.tree.set_shortcut_platform(ShortcutPlatform::Control);
    let editor = keyed(&ui, "text_area");
    let binding = ui
        .mounted()
        .unwrap()
        .write_binding(editor, "value")
        .unwrap();
    assert_eq!(
        binding.path,
        draft,
        "{}",
        ui.store.resolve_path(binding.path).unwrap()
    );
    ui.click(&Finder::Id(editor), true).unwrap();
    assert_eq!(ui.tree.focused(), Some(editor));
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "kana".into(),
            selection_utf16: None,
        })
        .consumed
    );
    ui.pump(Duration::ZERO).unwrap();
    let read = |ui: &FretTester| ui.tree.text_edit(editor).unwrap().draft().to_owned();
    assert!(read(&ui).contains("kana"));
    let epoch = ui.tree.text_ime_epoch(editor).unwrap();
    ui.tree
        .node_mut(editor)
        .unwrap()
        .set_text("host replacement")
        .unwrap();
    assert!(ui.tree.text_ime_epoch(editor).unwrap() > epoch);
    assert_eq!(ui.tree.marked_range_utf16(editor), None);
    assert!(ui.store.set(draft, "host replacement".into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        read(&ui),
        "host replacement",
        "external replacement before stale commit"
    );
    assert!(!ui.dispatch(InputEvent::TextCommit("late".into())).consumed);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(read(&ui), "host replacement");
    assert!(ui.take_output().actions.is_empty());

    key_down(&mut ui, KeyCode::End);
    key_down(&mut ui, KeyCode::Enter);
    assert_eq!(read(&ui), "host replacement\n");
    assert!(ui.take_output().actions.is_empty());
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "new line".into(),
            selection_utf16: None,
        })
        .consumed
    );
    assert!(
        ui.dispatch(InputEvent::TextCommit("new line".into()))
            .consumed
    );
    craft_harness::modified_key_down(
        &mut ui,
        KeyCode::Enter,
        ShortcutPlatform::Control.primary_modifiers(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let actions = ui.take_output().actions;
    assert_eq!(actions.iter().filter(|action| matches!(action,
        UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("notes.submit")
    )).count(), 1);
    let text = "host replacement\nnew line";
    assert_eq!(read(&ui), text);
    assert_eq!(actions.iter().filter(|action| matches!(action,
        UiAction::SetPath { path, mode: EditMode::Absolute(value), phase: EditPhase::Commit, .. }
            if *path == draft && value.as_str() == Some(text)
    )).count(), 1);
    assert!(ui.store.set(draft, text.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(read(&ui), text);

    let radio = |name| Finder::Label(name).and(Finder::Role(SemanticsRole::RadioButton));
    let [unsigned, second, another] =
        ["Unsigned", "Second", "Another"].map(|name| only(&ui, radio(name)));
    let commit = |ui: &mut FretTester, expected: UiValue, source| {
        let writes: Vec<_> = ui
            .take_output()
            .actions
            .into_iter()
            .filter(|action| {
                matches!(
                    action,
                    UiAction::SetPath {
                        phase: EditPhase::Commit,
                        ..
                    }
                )
            })
            .collect();
        let [write]: [_; 1] = writes
            .try_into()
            .expect("one commit from the controlled collection");
        assert!(
            matches!(&write,
                UiAction::SetPath { path, mode: EditMode::Absolute(value), source_kind, .. }
                    if *path == selection && value == &expected && *source_kind == source
            ),
            "{write:?}"
        );
        write
    };
    assert!(
        ui.tree
            .pseudo_state(unsigned)
            .contains(PseudoState::CHECKED)
    );
    ui.click(&Finder::Id(second), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let pointer = commit(&mut ui, 2u64.into(), ChangeSource::Mouse);
    assert_eq!(ui.store.get(selection), Some(&1u64.into()));
    assert_eq!(ui.tree.focused(), Some(second));
    assert!(
        ui.tree
            .pseudo_state(unsigned)
            .contains(PseudoState::CHECKED)
    );

    key_down(&mut ui, KeyCode::Arrow(NavDirection::Right));
    assert!(ui.take_output().actions.is_empty());
    assert!(ui.store.set(selection, 2u64.into()));
    let revision = ui.store.revision(selection).unwrap();
    assert!(ui.acknowledge_base_write(
        &pointer,
        WriteOutcome::Accepted {
            canonical: 2u64.into(),
            revision
        }
    ));
    ui.pump(Duration::ZERO).unwrap();
    let keyboard = commit(&mut ui, 3u64.into(), ChangeSource::Keyboard);
    assert_eq!(ui.tree.focused(), Some(another));
    let revision = ui.store.revision(selection).unwrap();
    assert!(!ui.acknowledge_base_write(
        &pointer,
        WriteOutcome::Accepted {
            canonical: 2u64.into(),
            revision
        }
    ));
    assert!(ui.store.set(selection, 3u64.into()));
    let revision = ui.store.revision(selection).unwrap();
    assert!(ui.acknowledge_base_write(
        &keyboard,
        WriteOutcome::Accepted {
            canonical: 3u64.into(),
            revision
        }
    ));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.pseudo_state(another).contains(PseudoState::CHECKED));

    semantic(&mut ui, second, SemanticsActions::ACTIVATE);
    let accessible = commit(&mut ui, 2u64.into(), ChangeSource::Programmatic);
    assert!(ui.store.set(selection, 2u64.into()));
    let revision = ui.store.revision(selection).unwrap();
    assert!(ui.acknowledge_base_write(
        &accessible,
        WriteOutcome::Accepted {
            canonical: 2u64.into(),
            revision
        }
    ));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.store.get(selection), Some(&2u64.into()));
    assert!(ui.tree.pseudo_state(second).contains(PseudoState::CHECKED));
    assert!(
        !ui.tree
            .pseudo_state(unsigned)
            .contains(PseudoState::CHECKED)
    );
}

#[test]
fn kbd_formats_native_chords_and_preserves_verbatim_labels() {
    const SOURCE: &str = r#"@fret(1)
import { Kbd, shortcut_name } from "@fret_ui/app"
import { primary_shortcut, format_shortcut } from "@fret_ui/studio"
export component Scene() {
    col(gap: 6dp) {
        Kbd(label: "raw + Key", accessible_label: "Custom shortcut")
        Kbd(chord: { key: "ArrowUp", primary: true, ctrl: true, alt: true, shift: true }, platform: .MacOs)
        Kbd(chord: { key: "Escape", primary: true, ctrl: true, alt: true, shift: true, meta: true })
        Kbd(label: primary_shortcut("P", true), accessible_label: shortcut_name({ chord: { key: "P", primary: true }, mac: true }))
        Kbd(label: primary_shortcut("ArrowUp", true), accessible_label: shortcut_name({ chord: { key: "ArrowUp", primary: true }, mac: true }))
        Kbd(label: primary_shortcut("Escape", false), accessible_label: shortcut_name({ chord: { key: "Escape", primary: true } }))
        Kbd(label: format_shortcut("G", false, true, true, true), accessible_label: shortcut_name({ chord: { key: "G", primary: true, alt: true, shift: true } }))
    }
}
"#;
    let ui = SceneBuilder::new(SOURCE, [380, 300])
        .direction(Direction::Rtl)
        .mount();
    let modifiers = Modifiers {
        ctrl: true,
        alt: true,
        shift: true,
        meta: true,
        ..Modifiers::default()
    };
    for (display, spoken) in [
        ("raw + Key".into(), "Custom shortcut"),
        (
            KeyChord::single(KeyStroke::logical(
                KeyCode::Arrow(NavDirection::Up),
                modifiers,
            ))
            .label(ShortcutPlatform::MacOs),
            "Control Option Shift Command Up Arrow",
        ),
        (
            KeyChord::single(KeyStroke::logical(KeyCode::Escape, modifiers))
                .label(ShortcutPlatform::Control),
            "Control Alt Shift Meta Escape",
        ),
        ("⌘P".into(), "Command P"),
        ("⌘↑".into(), "Command Up Arrow"),
        ("Ctrl+Esc".into(), "Control Escape"),
        ("Ctrl+Alt+Shift+G".into(), "Control Alt Shift G"),
    ] {
        let node = required_text(&ui, &display);
        assert_eq!(
            ui.tree.semantic_node(node).unwrap().label.as_deref(),
            Some(spoken)
        );
        assert_eq!(ui.tree.resolved_layout_direction(node), Direction::Ltr);
    }
}

#[test]
fn studio_chords_expose_spoken_labels_and_canonical_shortcuts() {
    for (control, label, display, spoken, keys) in [
        (
            r#"ToolStrip(tools: [{id: 1u64, label: "Raise", shortcut: null, checked: null}], bindings: [{chord: {key: "ArrowUp", primary: true}, mac: true}])"#,
            "Raise",
            "⌘↑",
            "Command Up Arrow",
            "Meta+ArrowUp",
        ),
        (
            r#"ContextMenu(open: true, label: "File", items: [{id: 1u64, label: "Print"}], presentations: [{binding: {chord: {key: "P", primary: true}, mac: true}}])"#,
            "Print",
            "⌘P",
            "Command P",
            "Meta+P",
        ),
    ] {
        let source = r#"@fret(1)
import { ToolStrip, ContextMenu } from "@fret_ui/studio"
export component Scene() { col(size: 100%) { CONTROL } }
"#
        .replace("CONTROL", control);
        let mut ui = SceneBuilder::new(&source, [480, 210])
            .direction(Direction::Rtl)
            .mount();
        ui.pump_until_settled().unwrap();
        let node = required_text(&ui, display);
        assert_eq!(
            ui.tree.semantic_node(node).unwrap().label.as_deref(),
            Some(spoken)
        );
        assert_eq!(ui.tree.resolved_layout_direction(node), Direction::Ltr);
        assert!(
            ui.find_all(&Finder::Label(label)).into_iter().any(|node| ui
                .tree
                .semantic_node(node)
                .unwrap()
                .properties
                .as_ref()
                .is_some_and(|p| p.keyshortcuts.as_deref() == Some(keys))),
            "{label}"
        );
    }
}
