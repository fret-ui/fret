use crate::fixture::find_by_key;

use crate::common::modified_key_down as key_down;

use fret_base::{
    BaseRuntime, CONTROL_SPECS, ControlAttachErrorKind, ControlKind, ControlState,
    UiSurfaceRuntime, WriteOutcome, WriteRejection,
};
use fret_core::{
    ChangeReason, InputDeviceId, InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NodeId,
    SeatId, UiAction, UiTree, Utf16Range,
    behaviors::Interaction,
    input::{ClipboardIntent, ClipboardRequest},
    layout::{LayoutPass, ViewportMetrics},
    paint::PaintCache,
    semantics::{SemanticsActions, SemanticsFlags, SemanticsRole},
    text::{ImePurpose, TextContent, TextLayoutCache},
};
use fret_data::{
    DataStore, PathPrivacy, UiValue,
    frame::{PublishedBatch, SettlementOutcome, SurfaceFrame},
    parse_blueprint,
    patch::MountedBlueprint,
};

const INLINE_SLOTS: &str = r#"
text_input &editor(key: "editor", a11y_label: "Verification code", w: 120px, h: 24px) @wire(headless::PinInput::Input) as export part input
text(key: "first", focusable: true) @wire(headless::PinInput::Slot) as export part slot
text(key: "second") @wire(headless::PinInput::Slot) as export part slot
text(key: "third") @wire(headless::PinInput::Slot) as export part slot
"#;

const WRAPPED_SLOTS: &str = r#"
row {
    row(key: "slot-one", focusable: true) @wire(headless::PinInput::Slot) as export part slot { text(key: "first", focusable: true) }
    row(key: "slot-two") @wire(headless::PinInput::Slot) as export part slot { row { text(key: "second") } }
}
col {
    row(key: "slot-three") @wire(headless::PinInput::Slot) as export part slot { text(key: "third") }
    text_input &editor(key: "editor", a11y_label: "Verification code", w: 120px, h: 24px) @wire(headless::PinInput::Input) as export part input
}
"#;

fn source(header: &str, props: &str, skin: &str) -> String {
    let (props, change) = props
        .split_once("\non change")
        .map_or((props, String::new()), |(props, change)| {
            (props, format!("on change{change}"))
        });
    format!(
        r#"@fret(1)
{header}
action completed(String) = "pin.complete"
component Pin() wraps headless::PinInput {{
    event complete(String)
    event change(String)
    pin_input(key: "pin", {props}) {{
        {skin}
    }}
}}
export component Main() {{
    col {{
        Pin {{
            on complete(code) => emit completed(code)
            {change}
        }}
        button(key: "next", w: 100px, h: 24px)
    }}
}}"#
    )
}

struct PinUi {
    base: BaseRuntime,
    tree: UiTree,
    store: DataStore,
    mount: MountedBlueprint,
    text: TextLayoutCache,
}

impl PinUi {
    fn new(props: &str, skin: &str) -> Self {
        Self::mount(&source("", props, skin), DataStore::new())
    }

    fn mount(source: &str, store: DataStore) -> Self {
        let (base, mut tree, store, mount) = crate::common::mount(source, "Main", store);
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([320.0, 240.0])).with_text(&mut text, 1.0),
        );
        Self {
            base,
            tree,
            store,
            mount,
            text,
        }
    }

    fn node(&self, key: &str) -> NodeId {
        find_by_key(&self.tree, &self.store, &self.mount, self.mount.root(), key).unwrap()
    }

    fn state(&self) -> &ControlState {
        self.base
            .state(self.base.control(self.node("pin")).unwrap())
            .unwrap()
    }

    fn focus(&mut self) -> NodeId {
        let editor = self.node("editor");
        assert!(self.tree.set_focus_in(self.mount.root(), editor));
        editor
    }

    fn dispatch(&mut self, event: InputEvent) -> InputResponse {
        self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        )
    }

    fn key(&mut self, key: KeyCode) -> InputResponse {
        self.dispatch(key_down(key, Modifiers::default()))
    }

    fn shortcut(&mut self, key: &str) -> InputResponse {
        self.dispatch(key_down(
            KeyCode::Character(key.into()),
            self.tree.shortcut_platform().primary_modifiers(),
        ))
    }

    fn type_text(&mut self, text: &str) -> InputResponse {
        self.dispatch(InputEvent::TextCommit(text.into()))
    }

    fn select(&mut self, range: [usize; 2]) {
        assert!(
            self.tree
                .set_text_selection_utf16(self.node("editor"), range)
        );
        self.key(KeyCode::Modifier);
    }

    fn draft(&self) -> &str {
        self.tree.text_edit(self.node("editor")).unwrap().draft()
    }

    fn slots(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.state()
            .parts()
            .iter()
            .filter(|binding| binding.owner.part.0 == "slot")
            .map(|binding| binding.node)
    }

    fn slot_text(&self) -> [&str; 3] {
        ["first", "second", "third"].map(|key| {
            match self.tree.text_content(self.node(key)).unwrap() {
                TextContent::Plain(text) => text,
                kind => panic!("expected slot text, got {kind:?}"),
            }
        })
    }

    fn slot_flags(&self, attr: &str) -> Vec<Option<&str>> {
        self.slots()
            .map(|slot| self.tree.state_attr(slot, attr))
            .collect()
    }

    fn actions(&mut self) -> Vec<UiAction> {
        self.store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>()
    }

    fn completions(&mut self) -> Vec<UiValue> {
        self.actions()
            .into_iter()
            .filter_map(|action| match action {
                UiAction::Trigger {
                    action,
                    payload: Some(value),
                    ..
                } if self.store.action_interner().resolve(action) == Some("pin.complete") => {
                    Some(value)
                }
                _ => None,
            })
            .collect()
    }

    fn flush(&mut self) {
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
    }

    fn publish(&mut self) -> PublishedBatch {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut self.tree,
                store: &mut self.store,
                text: &mut self.text,
                paint_cache: &mut PaintCache::default(),
                draw_list: &mut Default::default(),
            },
            &mut self.base,
        )
        .publish([&mut self.mount], |_, _, _, _| {})
        .unwrap()
    }

    fn paste_through_host(&mut self, text: &str) -> bool {
        self.paste(text, BaseRuntime::apply_clipboard_paste)
    }

    fn paste(
        &mut self,
        text: &str,
        apply: impl FnOnce(&BaseRuntime, &mut UiTree, ClipboardRequest, &str) -> bool,
    ) -> bool {
        let root = self.mount.root();
        let event = key_down(
            KeyCode::Character("v".into()),
            self.tree.shortcut_platform().primary_modifiers(),
        );
        let snapshot = self.base.capture_input(&self.tree, &event);
        assert!(
            self.base
                .pre_dispatch(
                    &mut self.tree,
                    &mut self.store,
                    root,
                    &event,
                    Default::default(),
                    snapshot
                )
                .is_none()
        );
        let mut response = self.base.dispatch_core_input(
            &mut self.tree,
            &self.store,
            root,
            event.clone().into(),
            Default::default(),
        );
        let request = response.clipboard.take().unwrap();
        assert_eq!(request.intent(), ClipboardIntent::Paste);
        assert_eq!(request.target(), self.node("editor"));
        let pasted = apply(&self.base, &mut self.tree, request, text);
        self.base.route_host_input(
            &mut self.tree,
            &mut self.store,
            root,
            &event,
            snapshot,
            &mut response,
        );
        pasted
    }
}

#[test]
fn compiled_skins_mount_one_labeled_editor_and_inert_decorations() {
    assert_eq!(
        CONTROL_SPECS
            .iter()
            .find(|spec| spec.tag == "pin_input")
            .unwrap()
            .kind,
        ControlKind::PinInput
    );
    for skin in [INLINE_SLOTS, WRAPPED_SLOTS] {
        let mut ui = PinUi::new("", skin);
        let editor = ui.node("editor");
        let surface = ui.mount.root();
        let semantics = ui.tree.semantic_node(editor).unwrap();
        assert_eq!(semantics.role, SemanticsRole::TextInput);
        assert_eq!(semantics.label.as_deref(), Some("Verification code"));
        assert!(semantics.actions.contains(SemanticsActions::EDIT_TEXT));
        assert_eq!(
            ui.mount
                .live_nodes()
                .filter(|&node| ui
                    .tree
                    .text_edit(node)
                    .and_then(|edit| edit.config())
                    .is_some())
                .count(),
            1
        );
        let mut decorations: Vec<_> = ui.slots().collect();
        decorations.extend(["first", "second", "third"].map(|key| ui.node(key)));
        for node in decorations {
            assert!(
                ui.tree
                    .semantic_flags(node)
                    .contains(SemanticsFlags::HIDDEN)
            );
            assert!(ui.tree.is_painted(node));
            assert!(!ui.tree.can_interact_in(surface, node, Interaction::Focus));
            assert!(!ui.tree.set_focus_in(surface, node));
        }
        ui.key(KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(editor));
        ui.key(KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(ui.node("next")));
        ui.focus();
        assert!(ui.type_text("ABCDEFG").consumed);
        assert_eq!(ui.draft(), "ABCDEF");
    }
}

#[test]
fn pin_anatomy_requires_exactly_one_input_part() {
    for (skin, expected) in [
        (
            "text(\"\") @wire(headless::PinInput::Slot) as export part slot",
            ControlAttachErrorKind::Missing {
                minimum: 1,
                actual: 0,
            },
        ),
        (
            "text_input @wire(headless::PinInput::Input) as export part input; text_input @wire(headless::PinInput::Input) as export part input",
            ControlAttachErrorKind::Duplicate {
                maximum: 1,
                actual: 2,
            },
        ),
    ] {
        let source = source("", "", skin);
        let error = parse_blueprint(&source).unwrap_err();
        assert!(
            error
                .message
                .contains("E205: invalid @wire cardinality for PinInput::Input")
        );
        let error = error.control_attachment().unwrap();
        assert_eq!(
            (error.tag, error.part, error.kind),
            ("pin_input", "input", expected)
        );
    }
}

#[test]
fn pin_applies_length_and_pattern_inside_the_authored_editor_limits() {
    for (props, expected) in [
        (r#"length: -5, pattern: .numeric"#, "1"),
        (r#"length: 3, pattern: .numeric"#, "12"),
        (r#"length: 4, pattern: .alphanumeric"#, "1A2B"),
        (r#"length: 4, pattern: .any"#, "1A🦀é"),
    ] {
        let mut ui = PinUi::new(props, INLINE_SLOTS);
        ui.focus();
        assert!(ui.type_text("1A🦀é2B").consumed);
        assert_eq!(ui.state().accepted_value().as_str(), Some(expected));
        assert_eq!(ui.draft(), expected);
    }
    let mut ui = PinUi::new("length: 10000", INLINE_SLOTS);
    ui.focus();
    assert!(ui.type_text(&"a".repeat(65)).consumed);
    assert_eq!(ui.draft(), "a".repeat(64));

    let skin = INLINE_SLOTS.replace(
        "key: \"editor\",",
        "key: \"editor\", max_length: 2, ime_purpose: .number,",
    );
    let mut ui = PinUi::new("length: 3", &skin);
    let editor = ui.focus();
    let config = ui.tree.text_edit(editor).unwrap().config().unwrap();
    assert_eq!(config.max_length, Some(2));
    assert_eq!(config.ime_purpose, ImePurpose::Number);
    ui.type_text("123");
    assert_eq!(ui.draft(), "12");
    assert!(ui.completions().is_empty());
}

#[test]
fn numeric_pin_filters_only_its_own_seats_text_input() {
    let source = source("", r#"length: 3, pattern: .numeric"#, INLINE_SLOTS).replace(
        r#"button(key: "next", w: 100px, h: 24px)"#,
        r#"text_input(key: "note", w: 100px, h: 24px)"#,
    );
    let mut ui = PinUi::mount(&source, DataStore::new());
    let pin = ui.focus();
    let note = ui.node("note");
    let root = ui.mount.root();
    let seat = SeatId(2);
    let device = InputDeviceId(42);
    ui.tree.set_pointer_device_seat(device, seat);
    assert!(ui.tree.set_focus_for_seat(root, seat, note));
    ui.tree
        .with_input_origin(root, seat, |tree| tree.set_text_editing(note, true));

    let response = ui.base.dispatch_for_pointer(
        &mut ui.tree,
        &mut ui.store,
        root,
        InputEvent::TextCommit("abcé9".into()),
        Default::default(),
        (Some(device), None),
    );
    assert!(response.consumed);
    assert_eq!(response.seat, seat);
    assert_eq!(ui.tree.focused_for_seat(seat), Some(note));
    assert_eq!(ui.tree.focused(), Some(pin));
    assert_eq!(ui.tree.text_edit(note).unwrap().draft(), "abcé9");
    assert_eq!(ui.draft(), "");

    assert!(ui.type_text("x3").consumed);
    assert_eq!(ui.draft(), "3");
    assert_eq!(ui.tree.text_edit(note).unwrap().draft(), "abcé9");
}

#[test]
fn rejected_secondary_pin_text_only_cancels_the_secondary_key_chord() {
    use fret_core::{ActionId, CommandDescriptor, InputRoutingVerdict, KeyBinding, KeyChord};

    let mut ui = PinUi::new(r#"length: 3, pattern: .numeric"#, INLINE_SLOTS);
    let root = ui.mount.root();
    let seat = SeatId(2);
    let keyboard = InputDeviceId(42);
    let editor = ui.node("editor");
    assert!(ui.tree.set_focus_in(root, ui.node("next")));
    assert!(ui.tree.set_focus_for_seat(root, seat, editor));
    ui.tree.set_pointer_device_seat(keyboard, seat);
    let action = ActionId(123);
    ui.tree
        .commands_mut()
        .register(CommandDescriptor::new(action, "Finish chord"));
    let chord = KeyChord::new(
        [2, 3].map(|n| KeyStroke::logical(KeyCode::Function(n), Default::default()).into()),
    )
    .unwrap();
    let mut binding = KeyBinding::new(chord, action);
    binding.allow_in_text_input = true;
    assert!(ui.tree.install_keymap(root, vec![binding]));
    let send = |ui: &mut PinUi, event| {
        ui.base.dispatch_for_pointer(
            &mut ui.tree,
            &mut ui.store,
            root,
            event,
            Default::default(),
            (Some(keyboard), None),
        )
    };
    assert_eq!(
        ui.key(KeyCode::Function(2)).verdict,
        InputRoutingVerdict::ChordPrefix
    );
    let prefix = send(&mut ui, key_down(KeyCode::Function(2), Default::default()));
    assert_eq!(
        (prefix.verdict, prefix.seat),
        (InputRoutingVerdict::ChordPrefix, seat)
    );
    assert_eq!(ui.tree.pending_key_chords().count(), 2);

    let rejected = send(&mut ui, InputEvent::TextCommit("abc".into()));
    assert!(rejected.consumed);
    assert_eq!(rejected.seat, seat);
    assert_eq!(ui.draft(), "");
    assert_eq!(
        ui.tree
            .pending_key_chords()
            .map(|pending| pending.seat)
            .collect::<Vec<_>>(),
        [SeatId::PRIMARY]
    );
    assert_eq!(
        ui.key(KeyCode::Function(3)).verdict,
        InputRoutingVerdict::Command
    );
    assert!(
        matches!(ui.tree.pending_actions(), [UiAction::Trigger { action: actual, seat: SeatId::PRIMARY, .. }] if *actual == action)
    );
}

#[test]
fn secondary_seat_typing_settles_the_pins_bound_value_and_completion() {
    let source = source(
        r#"state pin_code: String = """#,
        r#"length: 3, pattern: .numeric, value <=> pin_code using .change"#,
        INLINE_SLOTS,
    );
    let mut ui = PinUi::mount(&source, DataStore::new());
    let editor = ui.node("editor");
    let next = ui.node("next");
    let root = ui.mount.root();
    let seat = SeatId(2);
    let device = InputDeviceId(42);
    assert!(ui.tree.set_focus_in(root, next));
    assert!(ui.tree.set_focus_for_seat(root, seat, editor));
    ui.tree.set_pointer_device_seat(device, seat);
    let response = ui.base.dispatch_for_pointer(
        &mut ui.tree,
        &mut ui.store,
        root,
        InputEvent::TextCommit("123".into()),
        Default::default(),
        (Some(device), None),
    );
    assert!(response.consumed);
    assert_eq!(response.seat, seat);
    assert_eq!(ui.draft(), "123");
    let edit = ui.state().edit_key().unwrap();
    assert_eq!(edit.seat, seat);
    let batch = ui.publish();
    assert!(
        batch
            .settlements
            .iter()
            .any(|receipt| receipt.tx.0 == edit.tx
                && matches!(receipt.outcome, SettlementOutcome::Applied { .. }))
    );
    assert_eq!(ui.state().accepted_value().as_str(), Some("123"));
    assert_eq!(ui.tree.focused(), Some(next));
    assert_eq!(ui.tree.focused_for_seat(seat), Some(editor));
    let mut actions: Vec<_> = batch
        .actions
        .into_iter()
        .map(|action| action.action)
        .collect();
    actions.extend(ui.actions());
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { action, payload: Some(value), seat: origin, .. }]
        if *origin == seat && value.as_str() == Some("123")
            && ui.store.action_interner().resolve(*action) == Some("pin.complete")),
        "{actions:?}"
    );
    assert!(ui.publish().actions.is_empty());
}

#[test]
fn slots_follow_dom_order_selection_and_the_accepted_completion_edge() {
    for skin in [INLINE_SLOTS, WRAPPED_SLOTS] {
        let mut ui = PinUi::new(r#"length: 3, pattern: .numeric, default_value: "1""#, skin);
        let editor = ui.focus();
        assert_eq!(ui.slot_text(), ["1", "", ""]);
        assert!(ui.type_text("2").consumed);
        assert_eq!(ui.slot_text(), ["1", "2", ""]);
        assert_eq!(
            ui.slot_flags("data-filled"),
            [Some("true"), Some("true"), Some("false")]
        );
        assert_eq!(
            ui.slot_flags("data-active"),
            [Some("false"), Some("false"), Some("true")]
        );
        assert_eq!(
            ui.slot_flags("data-caret"),
            [Some("false"), Some("false"), Some("true")]
        );
        assert!(ui.completions().is_empty());
        ui.select([2, 0]);
        assert_eq!(
            ui.slot_flags("data-active"),
            [Some("true"), Some("true"), Some("false")]
        );
        assert_eq!(ui.slot_flags("data-caret"), [Some("false"); 3]);
        assert!(ui.type_text("noise").consumed);
        assert_eq!(
            ui.tree.selected_range_utf16(editor),
            Some(Utf16Range::new(0, 2))
        );
        assert_eq!(ui.draft(), "12");
        ui.type_text("4 5 6 extras");
        assert_eq!(ui.slot_text(), ["4", "5", "6"]);
        assert_eq!(ui.completions(), [UiValue::from("456")]);
        ui.select([1, 2]);
        ui.type_text("7");
        assert_eq!(ui.draft(), "476");
        assert!(ui.completions().is_empty());
        ui.key(KeyCode::Escape);
        assert_eq!(ui.state().accepted_value().as_str(), Some("476"));
        assert_eq!(ui.draft(), "476");
        assert!(ui.completions().is_empty());
        ui.select([3, 3]);
        ui.key(KeyCode::Backspace);
        assert_eq!(ui.slot_text(), ["4", "7", ""]);
        ui.type_text("8");
        assert_eq!(ui.completions(), [UiValue::from("478")]);
        ui.key(KeyCode::Tab);
        assert_eq!(ui.slot_flags("data-active"), [Some("false"); 3]);
        assert_eq!(ui.tree.focused(), Some(ui.node("next")));
    }
}

#[test]
fn ime_and_undo_use_the_same_core_document() {
    let mut ui = PinUi::new("length: 3", WRAPPED_SLOTS);
    let editor = ui.focus();
    ui.type_text("A");
    let incarnation = ui.tree.text_edit(editor).unwrap().editor_incarnation();
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "かな".into(),
            selection_utf16: Some(Utf16Range::new(0, 1))
        })
        .consumed
    );
    assert!(ui.tree.marked_range_utf16(editor).is_some());
    assert_eq!(ui.state().accepted_value().as_str(), Some("A"));
    assert!(ui.completions().is_empty());
    assert!(ui.key(KeyCode::Escape).ime_owned);
    assert_eq!(ui.draft(), "A");
    assert!(ui.tree.marked_range_utf16(editor).is_none());
    ui.dispatch(InputEvent::ImePreedit {
        text: "かな".into(),
        selection_utf16: None,
    });
    assert!(ui.type_text("🦀語").consumed);
    assert_eq!(ui.draft(), "A🦀語");
    assert_eq!(ui.tree.text_edit(editor).unwrap().caret_utf16(), 4);
    assert_eq!(ui.state().reason(), ChangeReason::ImeCommit);
    assert_eq!(ui.slot_text(), ["A", "🦀", "語"]);
    assert_eq!(ui.completions(), [UiValue::from("A🦀語")]);
    assert_eq!(
        ui.tree.text_edit(editor).unwrap().editor_incarnation(),
        incarnation
    );
    assert!(ui.shortcut("z").consumed);
    assert_eq!(ui.draft(), "A");
    assert_eq!(ui.state().accepted_value().as_str(), Some("A"));
}

#[test]
fn invalid_ime_commit_restores_the_selected_text() {
    let mut ui = PinUi::new(
        r#"length: 3, pattern: .numeric, default_value: "12""#,
        INLINE_SLOTS,
    );
    let editor = ui.focus();
    ui.select([0, 1]);
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "あ".into(),
            selection_utf16: None
        })
        .consumed
    );
    assert!(ui.tree.marked_range_utf16(editor).is_some());
    let response = ui.type_text("あ");
    assert!(response.consumed && response.ime_owned);
    assert!(ui.tree.marked_range_utf16(editor).is_none());
    assert_eq!(ui.draft(), "12");
    assert_eq!(
        ui.tree.selected_range_utf16(editor),
        Some(Utf16Range::new(0, 1))
    );
    assert!(ui.completions().is_empty());
    assert!(ui.type_text("x4").consumed);
    assert_eq!(ui.draft(), "42");
}

#[test]
fn invalid_ime_commit_owns_the_entire_confirm_key_press() {
    let skin = INLINE_SLOTS.replace(
        "@wire(headless::PinInput::Input) as export part input",
        "@wire(headless::PinInput::Input) as export part input { on submit => emit submit_pin() }",
    );
    let source = source(
        r#"action submit_pin() = "pin.submit""#,
        r#"length: 3, pattern: .numeric, default_value: "12""#,
        &skin,
    );
    let mut ui = PinUi::mount(&source, DataStore::new());
    let editor = ui.focus();
    ui.select([0, 1]);
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "あ".into(),
            selection_utf16: None,
        })
        .consumed
    );
    let commit = ui.type_text("あ");
    assert!(commit.consumed && commit.ime_owned);
    assert!(ui.tree.marked_range_utf16(editor).is_none());
    assert_eq!(ui.draft(), "12");
    assert_eq!(
        ui.tree.selected_range_utf16(editor),
        Some(Utf16Range::new(0, 1))
    );

    let stroke = KeyStroke::logical(KeyCode::Enter, Modifiers::default());
    for event in [
        InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        },
        InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: true,
        },
        InputEvent::KeyUp { stroke },
    ] {
        let response = ui.dispatch(event);
        assert!(response.consumed && response.ime_owned, "{response:?}");
        assert!(ui.actions().is_empty());
    }
    assert!(!ui.key(KeyCode::Enter).ime_owned);
    assert!(
        matches!(ui.actions().as_slice(), [UiAction::Trigger { action, source, .. }]
        if *source == editor && ui.store.action_interner().resolve(*action) == Some("pin.submit"))
    );
}

#[test]
fn publishing_focus_styles_preserves_the_pin_editor_session() {
    let skin = INLINE_SLOTS.replace("key: \"editor\",", "key: \"editor\", skin: PinEditorSkin,");
    let source = source(
        "skin PinEditorSkin { when .focused { color: #ffffff } }",
        "length: 3",
        &skin,
    );
    let mut ui = PinUi::mount(&source, DataStore::new());
    let editor = ui.focus();
    assert!(ui.type_text("A").consumed);
    let incarnation = ui.tree.text_edit(editor).unwrap().editor_incarnation();
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "か".into(),
            selection_utf16: None
        })
        .consumed
    );
    ui.flush();
    assert_eq!(
        ui.tree.text_edit(editor).unwrap().editor_incarnation(),
        incarnation
    );
    assert!(ui.tree.marked_range_utf16(editor).is_some());
    assert!(ui.type_text("語").consumed);
    assert_eq!(ui.draft(), "A語");
    assert!(ui.shortcut("z").consumed);
    assert_eq!(ui.draft(), "A");
}

#[test]
fn host_clipboard_filters_before_limiting_the_replacement() {
    let mut ui = PinUi::new(r#"length: 3, pattern: .numeric"#, INLINE_SLOTS);
    let editor = ui.focus();
    let incarnation = ui.tree.text_edit(editor).unwrap().editor_incarnation();
    assert!(ui.paste_through_host("a1b2c3"));
    assert_eq!(ui.draft(), "123");
    assert_eq!(ui.completions(), [UiValue::from("123")]);
    ui.select([1, 2]);
    assert!(ui.paste_through_host("x9y8"));
    assert_eq!(ui.draft(), "193");
    assert_eq!(
        ui.tree.selected_range_utf16(ui.node("editor")),
        Some(Utf16Range::new(2, 2))
    );
    assert!(ui.completions().is_empty());
    ui.select([0, 3]);
    let revision = ui.tree.text_edit(editor).unwrap().doc_revision();
    assert!(!ui.paste_through_host("invalid"));
    assert_eq!(ui.draft(), "193");
    assert_eq!(
        ui.tree.selected_range_utf16(ui.node("editor")),
        Some(Utf16Range::new(0, 3))
    );
    assert_eq!(ui.tree.text_edit(editor).unwrap().doc_revision(), revision);
    assert!(ui.shortcut("z").consumed);
    assert_eq!(ui.draft(), "123");
    assert_eq!(
        ui.tree.selected_range_utf16(editor),
        Some(Utf16Range::new(1, 2))
    );
    assert!(ui.shortcut("z").consumed);
    assert_eq!(ui.draft(), "");
    assert_eq!(
        ui.tree.text_edit(editor).unwrap().editor_incarnation(),
        incarnation
    );
    assert!(ui.completions().is_empty());
}

#[test]
fn core_clipboard_fallback_filters_only_the_replacement() {
    let mut ui = PinUi::new(
        r#"length: 3, pattern: .numeric, default_value: "123""#,
        WRAPPED_SLOTS,
    );
    let editor = ui.focus();
    let core_paste = |_: &BaseRuntime, tree: &mut UiTree, request, text: &str| {
        tree.apply_clipboard_paste(request, text)
    };
    ui.select([1, 2]);
    assert!(ui.paste("x9y8", core_paste));
    assert_eq!(ui.draft(), "193");
    assert_eq!(ui.state().accepted_value().as_str(), Some("193"));
    assert_eq!(ui.slot_text(), ["1", "9", "3"]);
    assert_eq!(ui.tree.text_edit(editor).unwrap().caret_utf16(), 2);

    ui.select([2, 1]);
    assert!(ui.paste("invalid", core_paste));
    assert_eq!(ui.draft(), "193");
    assert_eq!(ui.state().accepted_value().as_str(), Some("193"));
    assert_eq!(ui.tree.text_edit(editor).unwrap().caret_utf16(), 1);
    assert_eq!(
        ui.tree.selected_range_utf16(editor),
        Some(Utf16Range::new(1, 2))
    );
    assert!(ui.completions().is_empty());
}

#[test]
fn core_clipboard_path_preserves_an_ordinary_pin_paste_as_one_undo_step() {
    let skin = INLINE_SLOTS.replace("key: \"editor\",", "key: \"editor\", max_length: 3,");
    let mut ui = PinUi::new(
        r#"length: 3, pattern: .numeric, default_value: "123""#,
        &skin,
    );
    let editor = ui.focus();
    let incarnation = ui.tree.text_edit(editor).unwrap().editor_incarnation();
    ui.select([2, 1]);
    assert!(ui.paste("98", |_, tree, request, text| {
        tree.apply_clipboard_paste(request, text)
    }));
    assert_eq!(ui.draft(), "193");
    assert_eq!(ui.tree.text_edit(editor).unwrap().caret_utf16(), 2);
    assert!(ui.shortcut("z").consumed);
    assert_eq!(ui.draft(), "123");
    assert_eq!(ui.tree.text_edit(editor).unwrap().caret_utf16(), 1);
    assert_eq!(
        ui.tree.selected_range_utf16(editor),
        Some(Utf16Range::new(1, 2))
    );
    assert_eq!(
        ui.tree.text_edit(editor).unwrap().editor_incarnation(),
        incarnation
    );
    assert!(ui.completions().is_empty());
}

#[test]
fn completion_waits_for_the_current_host_receipt_and_uses_its_canonical_value() {
    let mut store = DataStore::new();
    let path = store.path("pin_code");
    assert!(store.set(path, "12".into()));
    let source = source(
        "extern pin_code: String",
        r#"length: 3, pattern: .numeric, value <=> pin_code using .change"#,
        INLINE_SLOTS,
    );
    let mut ui = PinUi::mount(&source, store);
    let editor = ui.focus();
    ui.type_text("3");
    let first = ui.state().edit_key().unwrap();
    assert_eq!(ui.state().accepted_value().as_str(), Some("12"));
    assert_eq!(
        ui.state().draft_value().and_then(UiValue::as_str),
        Some("123")
    );
    assert!(ui.tree.is_text_editing(editor));
    assert!(ui.completions().is_empty());
    assert!(ui.base.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        first,
        WriteOutcome::Rejected(WriteRejection {
            code: "invalid".into(),
            message: "Try again".into()
        })
    ));
    assert_eq!(ui.state().accepted_value().as_str(), Some("12"));
    assert_eq!(ui.draft(), "123");
    assert!(ui.completions().is_empty());
    ui.select([2, 3]);
    ui.type_text("4");
    let second = ui.state().edit_key().unwrap();
    assert_ne!(first, second);
    let canonical = UiValue::from("127");
    assert!(ui.store.set(path, canonical.clone()));
    assert!(ui.completions().is_empty());
    let revision = ui.store.revision(path).unwrap();
    assert!(!ui.base.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        second,
        WriteOutcome::Accepted {
            canonical: UiValue::from("12x"),
            revision,
        }
    ));
    assert_eq!(ui.state().edit_key(), Some(second));
    let accepted = WriteOutcome::Accepted {
        canonical: canonical.clone(),
        revision,
    };
    assert!(
        ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, second, accepted.clone())
    );
    assert_eq!(ui.state().accepted_value(), &canonical);
    assert_eq!(ui.slot_text(), ["1", "2", "7"]);
    assert_eq!(ui.completions(), [canonical]);
    assert!(
        !ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, second, accepted)
    );
    ui.flush();
    assert!(ui.completions().is_empty());
}

#[test]
fn a_matching_host_receipt_preserves_core_selection_and_undo_history() {
    let mut store = DataStore::new();
    let path = store.path("pin_code");
    assert!(store.set(path, "۱۲3".into()));
    let source = source(
        "extern pin_code: String",
        "length: 3, value <=> pin_code using .change",
        INLINE_SLOTS,
    );
    let mut ui = PinUi::mount(&source, store);
    let editor = ui.focus();
    ui.select([0, 1]);
    assert!(ui.type_text("9").consumed);
    let key = ui.state().edit_key().unwrap();
    let edit = ui.tree.text_edit(editor).unwrap();
    assert_eq!(edit.caret(), 1);
    let doc_revision = edit.doc_revision();
    let canonical = UiValue::from("9۲3");
    assert!(ui.store.set(path, canonical.clone()));
    let revision = ui.store.revision(path).unwrap();
    assert!(ui.base.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        key,
        WriteOutcome::Accepted {
            canonical,
            revision
        }
    ));
    assert_eq!(
        ui.tree.text_edit(editor).unwrap().doc_revision(),
        doc_revision
    );
    assert!(ui.shortcut("z").consumed);
    assert_eq!(ui.draft(), "۱۲3");
    assert!(ui.completions().is_empty());
}

#[test]
fn local_path_settles_before_completion_and_escape_cancels_enter_draft() {
    let source = source(
        r#"state pin_code: String = "12""#,
        "length: 3, value <=> pin_code using .enter",
        WRAPPED_SLOTS,
    );
    let mut ui = PinUi::mount(&source, DataStore::new());
    ui.focus();
    ui.type_text("3");
    assert_eq!(ui.draft(), "123");
    assert_eq!(ui.state().accepted_value().as_str(), Some("12"));
    assert!(ui.completions().is_empty());
    ui.key(KeyCode::Escape);
    assert_eq!(ui.draft(), "12");
    assert!(ui.state().edit_key().is_none());
    ui.type_text("4");
    assert!(ui.key(KeyCode::Enter).consumed);
    let key = ui.state().edit_key().unwrap();
    let batch = ui.publish();
    assert!(
        batch
            .settlements
            .iter()
            .any(|receipt| receipt.tx.0 == key.tx
                && matches!(receipt.outcome, SettlementOutcome::Applied { .. }))
    );
    assert_eq!(ui.state().accepted_value().as_str(), Some("124"));
    let mut completions: Vec<_> = batch
        .actions
        .into_iter()
        .map(|action| action.action)
        .collect();
    completions.extend(ui.actions());
    assert!(
        matches!(completions.as_slice(), [UiAction::Trigger { payload: Some(value), .. }] if value.as_str() == Some("124")),
        "{completions:?}"
    );
    assert!(ui.publish().actions.is_empty());
}

#[test]
fn controlled_readback_acknowledges_the_request_once() {
    let mut store = DataStore::new();
    let path = store.path("pin_code");
    assert!(store.set(path, "12".into()));
    let source = source(
        "extern pin_code: String\naction request(String) = \"pin.change\"",
        "length: 3, value: pin_code\non change(code) => emit request(code)",
        INLINE_SLOTS,
    );
    let mut ui = PinUi::mount(&source, store);
    ui.focus();
    ui.type_text("3");
    assert!(
        matches!(ui.actions().as_slice(), [UiAction::Trigger { action, payload: Some(value), .. }]
        if ui.store.action_interner().resolve(*action) == Some("pin.change") && value.as_str() == Some("123"))
    );
    assert!(ui.store.set(path, "123".into()));
    ui.flush();
    assert_eq!(ui.state().accepted_value().as_str(), Some("123"));
    assert_eq!(ui.completions(), [UiValue::from("123")]);
    ui.flush();
    assert!(ui.completions().is_empty());
}

#[test]
fn observing_an_external_pin_updates_the_editor_without_emitting_complete() {
    let mut store = DataStore::new();
    let path = store.path("pin_code");
    assert!(store.set(path, "x1".into()));
    let source = source(
        "extern pin_code: String",
        r#"length: 3, pattern: .numeric, value <=> pin_code using .change"#,
        WRAPPED_SLOTS,
    );
    let mut ui = PinUi::mount(&source, store);
    let editor = ui.focus();
    ui.dispatch(InputEvent::ImePreedit {
        text: "42".into(),
        selection_utf16: None,
    });
    assert!(ui.tree.marked_range_utf16(editor).is_some());
    assert_eq!(ui.state().accepted_value().as_str(), Some("1"));
    assert!(ui.store.set(path, "6x7y8z9".into()));
    ui.flush();
    assert!(ui.tree.marked_range_utf16(editor).is_none());
    assert_eq!(ui.state().accepted_value().as_str(), Some("678"));
    assert_eq!(ui.draft(), "678");
    assert_eq!(ui.slot_text(), ["6", "7", "8"]);
    assert!(ui.completions().is_empty());
}

#[test]
fn changing_bounds_normalizes_the_edited_local_pin() {
    let mut store = DataStore::new();
    let length = store.path("pin_length");
    let pattern = store.path("pin_pattern");
    assert!(store.set(length, 6_i64.into()));
    assert!(store.set(pattern, "any".into()));
    let source = source(
        "extern pin_length: Int\nextern pin_pattern: String",
        r#"length: pin_length, pattern: pin_pattern == "any" ? .any : .numeric, default_value: "0""#,
        INLINE_SLOTS,
    );
    let mut ui = PinUi::mount(&source, store);
    let editor = ui.focus();
    ui.select([0, 1]);
    assert!(ui.type_text("1a2b34").consumed);
    assert_eq!(ui.completions(), [UiValue::from("1a2b34")]);
    assert!(ui.store.set(pattern, "numeric".into()));
    ui.flush();
    assert_eq!(ui.state().accepted_value().as_str(), Some("1234"));
    assert_eq!(ui.draft(), "1234");
    assert!(ui.store.set(length, 2_i64.into()));
    ui.flush();
    assert_eq!(ui.state().accepted_value().as_str(), Some("12"));
    assert_eq!(ui.draft(), "12");
    assert_eq!(ui.slot_text(), ["1", "2", ""]);
    assert!(ui.type_text("8").consumed);
    assert_eq!(ui.draft(), "18");
    assert_eq!(ui.tree.focused(), Some(editor));
    assert!(ui.completions().is_empty());
}

#[test]
fn a_constraint_change_retires_an_incompatible_receipt_but_keeps_a_valid_one() {
    let mut store = DataStore::new();
    let code = store.path("pin_code");
    let pattern = store.path("pin_pattern");
    assert!(store.set(code, "12".into()));
    assert!(store.set(pattern, "any".into()));
    let source = source(
        "extern pin_code: String\nextern pin_pattern: String",
        "length: 3, pattern: pin_pattern == \"any\" ? .any : (pin_pattern == \"numeric\" ? .numeric : .alphanumeric), value <=> pin_code using .change",
        WRAPPED_SLOTS,
    );
    let mut ui = PinUi::mount(&source, store);
    ui.focus();
    assert!(ui.type_text("x").consumed);
    let stale = ui.state().edit_key().unwrap();
    assert!(ui.store.set(pattern, "numeric".into()));
    ui.flush();
    assert!(ui.state().edit_key().is_none());
    assert_eq!(ui.draft(), "12");
    let receipt = |ui: &PinUi, value: &str| WriteOutcome::Accepted {
        canonical: UiValue::from(value),
        revision: ui.store.revision(code).unwrap(),
    };
    let rejected = receipt(&ui, "12x");
    assert!(
        !ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, stale, rejected)
    );
    assert!(ui.completions().is_empty());

    assert!(ui.type_text("3").consumed);
    let current = ui.state().edit_key().unwrap();
    assert!(ui.store.set(pattern, "alphanumeric".into()));
    ui.flush();
    assert_eq!(ui.state().edit_key(), Some(current));
    assert_eq!(ui.draft(), "123");
    assert!(ui.completions().is_empty());
    assert!(ui.store.set(code, "123".into()));
    let accepted = receipt(&ui, "123");
    assert!(
        ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, current, accepted)
    );
    assert_eq!(ui.completions(), [UiValue::from("123")]);
}

#[test]
fn tightening_path_privacy_revokes_the_pending_pin_write() {
    let mut store = DataStore::new();
    let path = store.path("pin_code");
    assert!(store.set(path, "12".into()));
    let source = source(
        "extern pin_code: String",
        "length: 3, value <=> pin_code using .change",
        INLINE_SLOTS,
    );
    let mut ui = PinUi::mount(&source, store);
    let editor = ui.focus();
    assert!(ui.type_text("3").consumed);
    let key = ui.state().edit_key().unwrap();
    assert!(ui.store.set_privacy(path, PathPrivacy::Secret));
    ui.flush();
    assert_eq!(ui.state().accepted_value(), &UiValue::Null);
    assert!(ui.state().edit_key().is_none());
    assert_eq!(ui.draft(), "");
    assert_eq!(ui.slot_text(), ["•"; 3]);
    assert_eq!(ui.slot_flags("data-filled"), [None; 3]);
    let semantics = ui.tree.semantic_node(editor).unwrap();
    assert!(semantics.flags.contains(SemanticsFlags::SECRET));
    assert_eq!(semantics.value, None);
    let stale = WriteOutcome::Accepted {
        canonical: UiValue::from("123"),
        revision: ui.store.revision(path).unwrap(),
    };
    assert!(
        !ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, key, stale)
    );
    assert!(ui.completions().is_empty());
}

#[test]
fn reloading_the_input_part_retires_its_pending_receipt() {
    let mut store = DataStore::new();
    let path = store.path("pin_code");
    assert!(store.set(path, "12".into()));
    let source = source(
        "extern pin_code: String",
        "length: 3, value <=> pin_code using .change",
        WRAPPED_SLOTS,
    );
    let mut ui = PinUi::mount(&source, store);
    let editor = ui.focus();
    assert!(ui.type_text("3").consumed);
    let key = ui.state().edit_key().unwrap();
    let replacement = source.replace(
        "text_input &editor(key: \"editor\",",
        "text_input &other_editor(key: \"other-editor\",",
    );
    ui.base
        .reload(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.mount,
            parse_blueprint(&replacement).unwrap(),
        )
        .unwrap();
    let replacement = ui.node("other-editor");
    assert_ne!(editor, replacement);
    assert!(ui.state().edit_key().is_none());
    let receipt = WriteOutcome::Accepted {
        canonical: UiValue::from("123"),
        revision: ui.store.revision(path).unwrap(),
    };
    assert!(
        !ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, key, receipt)
    );
    assert_eq!(ui.state().accepted_value().as_str(), Some("12"));
    let input = ui
        .state()
        .parts()
        .iter()
        .find(|part| part.owner.part.0 == "input");
    assert_eq!(input.map(|part| part.node), Some(replacement));
    let edit = ui.tree.text_edit(replacement).unwrap();
    assert!(edit.config().is_some());
    assert_eq!(edit.draft(), "12", "{:?}", ui.tree.kind(replacement));
    assert_eq!(ui.slot_text(), ["1", "2", ""]);
    assert!(ui.completions().is_empty());
}

#[test]
fn mask_keeps_one_editable_core_input_and_omits_cleartext_from_the_skin() {
    let skin = WRAPPED_SLOTS.replace(
        "a11y_label: \"Verification code\",",
        "a11y_label: \"Verification code\", labelled_by: &code_label,",
    );
    let skin = format!(
        r#"text &code_label("Verification code", key: "name")
{skin}"#
    );
    let mut ui = PinUi::new("mask: true, length: 3", &skin);
    let editor = ui.focus();
    assert!(ui.type_text("xyz").consumed);
    assert_eq!(ui.slot_text(), ["•"; 3]);
    assert_eq!(ui.slot_flags("data-filled"), [Some("true"); 3]);
    assert_eq!(ui.completions(), [UiValue::from("xyz")]);
    let semantics = ui.tree.semantic_node(editor).unwrap();
    assert!(semantics.flags.contains(SemanticsFlags::SECRET));
    assert_eq!(semantics.label, None);
    assert_eq!(semantics.value, None);
    assert_eq!(semantics.labelled_by, Some(ui.node("name")));
    assert_eq!(
        ui.tree.authored_semantics(editor).unwrap().label.as_deref(),
        Some("Verification code")
    );
    ui.select([0, 3]);
    assert!(ui.tree.copy_selection(ui.mount.root()).is_none());
    assert!(ui.shortcut("c").clipboard.is_none());
    assert!(
        ui.tree
            .text_for_range_utf16(editor, Utf16Range::new(0, 3))
            .is_none()
    );
    assert!(ui.paste_through_host("abc"));
    assert_eq!(ui.draft(), "abc");
    assert_eq!(ui.slot_text(), ["•"; 3]);
}

#[test]
fn secret_editor_never_publishes_a_pin_or_derived_slot_state() {
    let skin = WRAPPED_SLOTS.replace("key: \"editor\",", "key: \"editor\", secret: true,");
    let mut ui = PinUi::new(r#"length: 3, pattern: .numeric, default_value: "1""#, &skin);
    let editor = ui.focus();
    ui.base.take_delta();
    assert_eq!(ui.draft(), "1");
    let semantic = ui.tree.semantic_node(editor);
    for text in ["x2", "3", "4"] {
        assert!(ui.type_text(text).consumed);
        assert!(ui.actions().is_empty());
        assert_eq!(ui.state().accepted_value(), &UiValue::Null);
        assert!(ui.state().draft_value().is_none());
        assert!(ui.base.take_delta().ports.is_empty());
        assert_eq!(ui.slot_text(), ["•"; 3]);
        for attr in ["data-filled", "data-active", "data-caret"] {
            assert_eq!(ui.slot_flags(attr), [None; 3]);
        }
        assert_eq!(ui.tree.semantic_node(editor), semantic);
    }
    assert_eq!(ui.draft(), "124");
    ui.select([1, 2]);
    assert!(ui.paste_through_host("x8y"));
    assert_eq!(ui.draft(), "184");
    assert_eq!(ui.slot_text(), ["•"; 3]);
    assert!(ui.actions().is_empty());
}

#[test]
fn read_only_and_disabled_pins_retain_their_accepted_value() {
    for prop in ["read_only: true", "disabled: true"] {
        let mut ui = PinUi::new(
            &format!("length: 3, default_value: \"12\", {prop}"),
            INLINE_SLOTS,
        );
        let surface = ui.mount.root();
        let editor = ui.node("editor");
        let _ = ui.tree.set_focus_in(surface, editor);
        assert!(!ui.tree.can_interact_in(surface, editor, Interaction::Edit));
        ui.type_text("3");
        ui.key(KeyCode::Backspace);
        assert_eq!(ui.draft(), "12");
        assert_eq!(ui.slot_text(), ["1", "2", ""]);
        assert!(ui.actions().is_empty());
    }
}

#[test]
fn full_clipboard_code_replaces_partial_and_full_pins_in_one_edit() {
    let mut ui = PinUi::new(r#"length: 6, pattern: .numeric"#, INLINE_SLOTS);
    ui.focus();
    ui.type_text("138");
    for text in ["654-321", "１２３４５６"] {
        assert!(ui.paste_through_host(text));
        assert_eq!(
            ui.draft(),
            if text.starts_with('6') {
                "654321"
            } else {
                "123456"
            }
        );
    }
    assert!(ui.shortcut("z").consumed);
    assert_eq!(ui.draft(), "654321");
    assert!(ui.shortcut("z").consumed);
    assert_eq!(ui.draft(), "138");
}

#[test]
fn secondary_seat_can_replace_a_pin_without_moving_primary_focus() {
    let mut ui = PinUi::new(
        r#"length: 3, pattern: .numeric, default_value: "123""#,
        INLINE_SLOTS,
    );
    let editor = ui.node("editor");
    let next = ui.node("next");
    let root = ui.mount.root();
    let seat = SeatId(2);
    let device = InputDeviceId(42);
    assert!(ui.tree.set_focus_in(root, next));
    assert!(ui.tree.set_focus_for_seat(root, seat, editor));
    ui.tree.set_pointer_device_seat(device, seat);
    let event = key_down(
        KeyCode::Character("v".into()),
        ui.tree.shortcut_platform().primary_modifiers(),
    );
    let response = ui.base.dispatch_for_pointer(
        &mut ui.tree,
        &mut ui.store,
        root,
        event,
        Default::default(),
        (Some(device), None),
    );
    let request = response.clipboard.unwrap();
    assert!(
        ui.base
            .apply_clipboard_paste(&mut ui.tree, request, "９８７")
    );
    assert_eq!(ui.draft(), "987");
    assert!(!ui.base.apply_clipboard_paste(&mut ui.tree, request, "321"));
    assert_eq!(ui.tree.focused(), Some(next));
}

#[test]
fn pending_ime_and_paste_replace_a_complete_code_atomically() {
    let mut ui = PinUi::new(r#"length: 6, pattern: .numeric"#, INLINE_SLOTS);
    let editor = ui.focus();
    for text in ["１２３４５６", ""] {
        ui.dispatch(InputEvent::ImePreedit {
            text: text.into(),
            selection_utf16: None,
        });
        assert!(ui.tree.text_commit_is_ime(editor));
    }
    assert!(ui.type_text("１２３４５６").consumed);
    assert_eq!(ui.draft(), "123456");
    ui.select([2, 4]);
    assert!(ui.paste_through_host("９８-７６５４"));
    assert_eq!(ui.draft(), "987654");
    ui.shortcut("z");
    assert_eq!(ui.draft(), "123456");
    ui.select([2, 4]);
    assert!(ui.paste_through_host("98"));
    assert_eq!(ui.draft(), "129856");
}

#[test]
fn any_pin_uses_visible_slots_across_typing_paste_ime_and_undo() {
    for g in ["é", "🇨🇳", "👩‍💻", "👍🏽", "🦀"] {
        let mut ui = PinUi::new(r#"length: 3, pattern: .any"#, INLINE_SLOTS);
        ui.focus();
        ui.type_text(g);
        assert_eq!(ui.slot_text(), [g, "", ""]);
        ui.key(KeyCode::Backspace);
        assert_eq!(ui.draft(), "");
        ui.type_text("x");
        assert!(ui.paste_through_host(&format!("Ａ{g}７extra")));
        assert_eq!(ui.slot_text(), ["A", g, "7"]);
        ui.shortcut("z");
        assert_eq!(ui.draft(), "x");
        ui.dispatch(InputEvent::ImePreedit {
            text: "あ".into(),
            selection_utf16: None,
        });
        ui.type_text(g);
        assert_eq!(ui.slot_text(), ["x", g, ""]);
        ui.select([1; 2]);
        ui.type_text("Z");
        assert_eq!(ui.draft(), "xZ");
    }
}

#[test]
fn scalar_budget_rejects_whole_pin_replacements_without_overwriting() {
    let skin = INLINE_SLOTS.replace(r#"key: "editor","#, r#"key: "editor", max_length: 2,"#);
    let mut ui = PinUi::new(r#"length: 3, pattern: .any"#, &skin);
    ui.focus();
    ui.type_text("AB");
    ui.select([0; 2]);
    ui.type_text("é");
    assert_eq!(ui.draft(), "AB");
    ui.select([0, 2]);
    ui.type_text("👩‍💻");
    assert_eq!(ui.draft(), "AB");
    ui.type_text("é");
    assert_eq!(ui.draft(), "é");
}

#[test]
fn typing_parts_of_one_cluster_preserves_the_following_slot() {
    for (first, rest) in [
        ("e", "\u{301}"),
        ("🇨", "🇳"),
        ("👍", "🏽"),
        ("👩", "\u{200d}💻"),
    ] {
        let mut ui = PinUi::new(r#"length: 3, pattern: .any"#, INLINE_SLOTS);
        ui.focus();
        ui.type_text("ABC");
        ui.select([0; 2]);
        ui.type_text(first);
        for ch in rest.chars() {
            ui.type_text(&ch.to_string());
        }
        assert_eq!(ui.draft(), format!("{first}{rest}BC"));
        ui.key(KeyCode::Backspace);
        assert_eq!(ui.draft(), "BC");
    }
}

#[test]
fn contextual_pin_splices_preserve_single_undo() {
    for (length, before, caret, input, expected) in [
        (2, "👩B", 2, "‍💻", "👩‍💻B"),
        (3, "🇨AB", 2, "🇺🇸", "🇨🇺🇸B"),
        (3, "eAB", 1, "́", "éAB"),
        (3, "👩💻B", 2, "‍", "👩‍💻B"),
        (4, "ABCD", 1, "XY", "AXYD"),
    ] {
        for paste in [false, true] {
            let mut ui = PinUi::new(
                &format!(r#"length: {length}, pattern: .any, default_value: "{before}""#),
                INLINE_SLOTS,
            );
            ui.focus();
            ui.select([caret; 2]);
            if paste {
                assert!(ui.paste_through_host(input));
            } else {
                ui.type_text(input);
            }
            assert_eq!(ui.draft(), expected);
            ui.shortcut("z");
            assert_eq!(ui.draft(), before);
        }
    }
}

#[test]
fn pin_ime_combining_and_unchanged_family_slots() {
    let mut ui = PinUi::new(
        r#"length: 3, pattern: .any, default_value: "eAB""#,
        INLINE_SLOTS,
    );
    ui.focus();
    ui.select([1; 2]);
    ui.dispatch(InputEvent::ImePreedit {
        text: "あ".into(),
        selection_utf16: None,
    });
    ui.type_text("́");
    assert_eq!(ui.draft(), "éAB");
    ui.shortcut("z");
    assert_eq!(ui.draft(), "eAB");
    ui.select([0; 2]);
    ui.type_text("👩‍👩‍👧‍👦");
    ui.key(KeyCode::Modifier);
    let stats = allocation_counter::measure(|| {
        ui.key(KeyCode::Modifier);
    });
    assert_eq!(stats.bytes_total, 0, "{stats:?}");
    assert_eq!(ui.slot_text()[0], "👩‍👩‍👧‍👦");
}
