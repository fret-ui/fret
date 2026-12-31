use std::time::Duration;

use fret_base::{
    BaseRuntime, ControlAttachErrorKind, ControlEvent, ControlId, ControlInput,
    CrossFieldViolation, DraftPhase, FieldValidationState, WriteIssue, WriteOutcome,
    WriteRejection,
};
use fret_core::{
    ChangeSource, EditMode, EditPhase, InputEvent, InputRoutePolicy, KeyCode, KeyStroke,
    NavDirection, NodeId, PointerButton, PointerId, PseudoState, SeatId, UiAction, UiTree,
    input::{GestureSpec, InputRoutingVerdict, PointerPhase},
    layout::{LayoutPass, ViewportMetrics},
    semantics::{
        Orientation, SemanticActionRequest, SemanticsActions, SemanticsFlags, SemanticsRole,
    },
    text::TextLayoutCache,
};
use fret_data::{DataStore, UiValue, parse_blueprint, runtime::MountedBundle};

const RACK: &str = r#"
@fret(1)
action strike(String) = "strike"
extern powered: Bool
extern initial_filters: List<String>
extern route: String
action seal() = "seal"
action wrench() = "wrench"
action route_change() = "route_change"
export component SignalRack() {
    col {
        base_button {
            on press => emit strike("signal")
            row(h: 32px) {
                row &lever(key: "lever", w: 88px, h: 32px) @wire(headless::Button::Trigger) as export part trigger
            }
        }
        hold_button(hold_duration: 400ms, cancel_threshold: 6px) {
            on press => emit seal()
            row(
                key: "seal-pad",
                h: 34px,
                w: 100px,
                a11y_label: "Seal",
            ) @wire(headless::HoldButton::Trigger) as export part trigger
        }
        switch &circuit(value <=> powered) {
            row &wire(key: "wire", h: 30px, a11y_label: "Power") @wire(headless::Switch::Trigger) as export part trigger
        }
        checkbox &latch(default_value: null) {
            text &lock("Latch", key: "lock", h: 30px) @wire(headless::Checkbox::Trigger) as export part trigger
        }
        checkbox_group &filters(key: "filters", default_value: initial_filters) {
            text("All", key: "all-filters", h: 27px) @wire(headless::CheckboxGroup::Trigger) as export part trigger
            row(h: 28px) {
                text("Lime", key: "lime-chip", item_key: "lime", w: 80px) @wire(headless::CheckboxGroup::Item) as export part item
                text("Ash", key: "ash-chip", item_key: "ash", w: 80px) @wire(headless::CheckboxGroup::Item) as export part item
                text(
                    "Clay",
                    key: "clay-chip",
                    item_key: "clay",
                    w: 80px,
                    disabled: true,
                ) @wire(headless::CheckboxGroup::Item) as export part item
            }
        }
        radio_group &routes(key: "routes", orientation: .horizontal, direction: .rtl, value: route) {
            on change => emit route_change()
            row(h: 34px) {
                text("Canal", key: "canal-pad", item_key: "canal", w: 80px) @wire(headless::RadioGroup::Item) as export part item
                text("Hill", key: "hill-pad", item_key: "hill", w: 80px, disabled: true) @wire(headless::RadioGroup::Item) as export part item
                text("Harbor", key: "harbor-pad", item_key: "harbor", w: 80px) @wire(headless::RadioGroup::Item) as export part item
                text("Forest", key: "forest-pad", item_key: "forest", w: 80px) @wire(headless::RadioGroup::Item) as export part item
            }
        }
        toggle_group &marks(key: "marks", multiple: true, allow_empty: false) {
            row(h: 34px) {
                text("Pin", key: "pin-pad", item_key: "pin", w: 80px) @wire(headless::ToggleGroup::Item) as export part item
                text("Flag", key: "flag-pad", item_key: "flag", w: 80px) @wire(headless::ToggleGroup::Item) as export part item
            }
        }
        toggle_group &marker(key: "marker") {
            text("Dot", key: "dot-pad", item_key: "dot", h: 27px) @wire(headless::ToggleGroup::Item) as export part item
        }
        toolbar &bench(key: "bench", orientation: .vertical) {
            col {
                button(key: "wrench-pad", value: "Wrench", h: 30px) @wire(headless::Toolbar::Item) as export part item {
                    on click => emit wrench()
                }
                button(key: "clamp-pad", value: "Clamp", h: 30px) @wire(headless::Toolbar::Item) as export part item
                toggle &lathe(key: "lathe") @wire(headless::Toolbar::Item) as export part item {
                    text("Lathe", key: "lathe-pad", h: 30px) @wire(headless::Toggle::Trigger) as export part trigger
                }
            }
        }
        button(key: "exit-pad", value: "Exit", h: 30px)
    }
}
"#;

const LEDGER: &str = r#"
@fret(1)
action archive() = "archive"
extern frozen: Bool
extern host_error: String?
extern weight: Number
export component LedgerPage() {
    col {
        form &ledger(key: "ledger") {
            on submit => emit archive()
            col {
                fieldset &details(disabled: frozen) {
                    text &heading("Record") @wire(headless::Fieldset::Label) as export part label
                    field &origin(key: "origin", required: true, required_message: "Name the origin") {
                        col {
                            text("Origin", key: "origin-label") @wire(headless::Field::Label) as export part label
                            text_input(key: "origin-editor", h: 34px, w: 240px) @wire(headless::Field::Input) as export part input
                            text("", key: "origin-error", h: 24px) @wire(headless::Field::Error) as export part error
                        }
                    }
                    field &destination(required: true) {
                        text_input(key: "destination-editor", h: 34px, w: 240px) @wire(headless::Field::Input) as export part input
                        text("", key: "destination-error", h: 24px) @wire(headless::Field::Error) as export part error
                    }
                    field &amount(key: "amount", error: host_error) {
                        row @wire(headless::Field::Input) as export part input {
                            drag_number &weight(key: "weight", value <=> weight, min: 0, max: 100) {
                                text_input(key: "weight-editor", h: 34px, w: 240px) @wire(headless::DragNumber::Input) as export part input
                            }
                        }
                        text("", key: "weight-error", h: 24px) @wire(headless::Field::Error) as export part error
                    }
                }
                row(key: "archive-pad", h: 32px, a11y_label: "Archive") @wire(headless::Form::Trigger) as export part trigger
                row &divider(key: "divider", h: 16px)
            }
        }
    }
}
"#;

struct Harness {
    tree: UiTree,
    store: DataStore,
    runtime: BaseRuntime,
    mount: MountedBundle,
    text: TextLayoutCache,
}

impl Harness {
    fn new(source: &str, template: &str) -> Self {
        Self::with_externs(source, template, [])
    }

    fn with_externs<'a>(
        source: &str,
        template: &str,
        externs: impl IntoIterator<Item = (&'a str, UiValue)>,
    ) -> Self {
        let mut store = DataStore::new();
        for (path, value) in [
            ("powered", UiValue::Bool(false)),
            ("initial_filters", list(&["lime"])),
            ("route", UiValue::from("canal")),
            ("weight", UiValue::F64(25.0)),
            ("host_error", UiValue::Null),
            ("frozen", UiValue::Bool(false)),
            ("pending", UiValue::Bool(true)),
            ("subject", UiValue::from("")),
        ]
        .into_iter()
        .chain(externs)
        {
            let path = store.path(path);
            let _ = store.set(path, value);
        }
        let (runtime, tree, store, mount) = crate::common::mount(source, template, store);
        let mut ui = Self {
            tree,
            store,
            runtime,
            mount,
            text: TextLayoutCache::new(),
        };
        ui.layout();
        ui
    }

    fn layout(&mut self) {
        self.tree.layout(
            LayoutPass::new(ViewportMetrics::new([360.0, 640.0])).with_text(&mut self.text, 1.0),
        );
    }

    fn node(&self, key: &str) -> NodeId {
        self.mount
            .live_nodes()
            .find(|&node| {
                crate::fixture::matches_key(&self.tree, &self.store, &self.mount, node, key)
                    || self
                        .tree
                        .semantic_node(node)
                        .is_some_and(|semantics| semantics.test_id.as_deref() == Some(key))
            })
            .unwrap()
    }

    fn id(&self, key: &str) -> ControlId {
        self.runtime.control(self.node(key)).unwrap()
    }

    fn control(&self, key: &str) -> &fret_base::ControlState {
        self.runtime.state(self.id(key)).unwrap()
    }

    fn focus(&mut self, key: &str) {
        let target = self.node(key);
        assert!(self.tree.set_focus_in(self.mount.root(), target));
    }

    fn dispatch(&mut self, event: InputEvent) -> fret_core::InputResponse {
        self.runtime.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        )
    }

    fn key(&mut self, key: KeyCode) {
        let _ = self.dispatch(crate::common::key_down(key));
    }

    fn tap_space(&mut self) {
        self.key(KeyCode::Space);
        self.dispatch(InputEvent::KeyUp {
            stroke: KeyStroke::logical(KeyCode::Space, Default::default()),
        });
    }

    fn pointer(&mut self, key: &str, down: bool) -> [f32; 2] {
        let bounds = self.tree.visual_bounds(self.node(key)).unwrap();
        let point = [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ];
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let _ = self.dispatch(if down {
            InputEvent::PointerDown { id, button, point }
        } else {
            InputEvent::PointerUp { id, button, point }
        });
        point
    }

    fn advance(&mut self, frame: u64, millis: u64) {
        self.runtime.advance(
            &mut self.tree,
            &mut self.store,
            frame,
            Duration::from_millis(millis),
        );
    }

    fn action_count(&mut self, name: &str) -> usize {
        self.store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .filter(|action| match action {
                UiAction::Trigger { action, .. } => self
                    .store
                    .action_interner()
                    .resolve(*action)
                    .is_some_and(|resolved| resolved.ends_with(name)),
                _ => false,
            })
            .count()
    }

    fn attr(&self, node: &str, key: &str) -> Option<&str> {
        self.tree.state_attr(self.node(node), key)
    }

    fn semantics(&self, target: &str) -> fret_core::semantics::SemanticsNode {
        self.tree.semantic_node(self.node(target)).unwrap()
    }

    fn activate(&mut self, target: &str) -> Option<fret_base::EditKey> {
        self.send(target, ControlEvent::Activate)
    }

    fn send(&mut self, target: &str, event: ControlEvent) -> Option<fret_base::EditKey> {
        let target = self.node(target);
        self.runtime.handle(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            ControlInput {
                target,
                source: ChangeSource::Keyboard,
                seat: SeatId::PRIMARY,
                event,
            },
        )
    }

    fn set(&mut self, path: &str, value: UiValue) {
        let path = self.store.path(path);
        assert!(self.store.set(path, value));
        self.runtime
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.layout();
    }
}

fn list(keys: &[&str]) -> UiValue {
    UiValue::from(
        keys.iter()
            .map(|&key| UiValue::from(key))
            .collect::<Vec<_>>(),
    )
}

#[test]
fn trigger_uses_core_press_and_keyboard_activation_once() {
    let mut ui = Harness::new(RACK, "SignalRack");
    ui.pointer("lever", true);
    assert!(
        ui.tree
            .pseudo_state(ui.node("lever"))
            .contains(PseudoState::ACTIVE)
    );
    assert_eq!(ui.action_count("strike"), 0);
    ui.pointer("lever", false);
    assert!(
        !ui.tree
            .pseudo_state(ui.node("lever"))
            .contains(PseudoState::ACTIVE)
    );
    assert_eq!(ui.action_count("strike"), 1);
    ui.focus("lever");
    ui.key(KeyCode::Space);
    assert!(
        ui.tree
            .pseudo_state(ui.node("lever"))
            .contains(PseudoState::ACTIVE)
    );
    assert_eq!(ui.action_count("strike"), 0);
    let _ = ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::Space, Default::default()),
    });
    let mut actions = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions();
    assert!(matches!(actions.next(), Some(UiAction::Trigger {
        payload: Some(UiValue::Str(payload)), ..
    }) if payload.as_ref() == "signal"));
    assert!(actions.next().is_none());
    drop(actions);
    ui.key(KeyCode::Enter);
    assert_eq!(ui.action_count("strike"), 1);
    assert_eq!(ui.semantics("lever").role, SemanticsRole::Button);
    let mut disabled = Harness::new(
        &RACK.replace("base_button {", "base_button(disabled: true) {"),
        "SignalRack",
    );
    disabled.pointer("lever", true);
    disabled.pointer("lever", false);
    assert!(disabled.activate("lever").is_none());
    assert_eq!(disabled.action_count("strike"), 0);
    assert!(
        disabled
            .semantics("lever")
            .flags
            .contains(SemanticsFlags::DISABLED)
    );
}

#[test]
fn loading_button_keeps_focus_and_blocks_pointer_keyboard_and_semantic_activation() {
    let mut ui = Harness::new(
        r#"@fret(1)
action save() = "save"
extern pending: Bool
export component SaveButton() {
    base_button(key: "save", loading: pending, w: 100px, h: 32px) {
        on press => emit save()
    }
}"#,
        "SaveButton",
    );
    ui.set("pending", UiValue::Bool(false));
    ui.focus("save");
    ui.key(KeyCode::Space);
    ui.set("pending", UiValue::Bool(true));
    let button = ui.node("save");
    assert_eq!(ui.tree.focused(), Some(button));
    assert_eq!(ui.attr("save", "data-loading"), Some("true"));
    assert_eq!(ui.semantics("save").properties.unwrap().busy, Some(true));
    assert!(
        ui.semantics("save")
            .flags
            .contains(SemanticsFlags::DISABLED)
    );
    assert!(
        !ui.semantics("save")
            .actions
            .contains(SemanticsActions::ACTIVATE)
    );
    ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::Space, Default::default()),
    });
    ui.key(KeyCode::Enter);
    ui.pointer("save", true);
    ui.pointer("save", false);
    let request = SemanticActionRequest::new(&ui.tree, button, SemanticsActions::ACTIVATE, None);
    assert!(
        !ui.runtime
            .dispatch_semantic_detailed(
                &mut ui.tree,
                &mut ui.store,
                ui.mount.root(),
                SeatId::PRIMARY,
                request,
            )
            .handled
    );
    assert!(ui.activate("save").is_none());
    assert_eq!(ui.action_count("save"), 0);
    assert_eq!(ui.tree.focused(), Some(button));

    ui.set("pending", UiValue::Bool(false));
    assert_eq!(ui.attr("save", "data-loading"), None);
    assert_eq!(
        ui.semantics("save").properties.and_then(|props| props.busy),
        None
    );
    ui.pointer("save", true);
    ui.set("pending", UiValue::Bool(true));
    ui.set("pending", UiValue::Bool(false));
    ui.pointer("save", false);
    assert_eq!(ui.action_count("save"), 0);
    ui.pointer("save", true);
    ui.pointer("save", false);
    assert_eq!(ui.action_count("save"), 1);
}

#[test]
fn loading_button_is_tab_focusable_unless_authored_disabled() {
    let mut ui = Harness::new(
        r#"@fret(1)
action save() = "save"
export component Toolbar() {
    row(gap: 8px) {
        base_button(key: "prev", w: 60px, h: 32px)
        base_button(key: "loading", loading: true, w: 80px, h: 32px) {
            on press => emit save()
        }
        base_button(key: "disabled-loading", disabled: true, loading: true, w: 80px, h: 32px) {
            on press => emit save()
        }
        base_button(key: "next", w: 60px, h: 32px)
    }
}"#,
        "Toolbar",
    );
    ui.focus("prev");
    ui.key(KeyCode::Tab);
    assert_eq!(
        ui.tree.focused(),
        Some(ui.node("loading")),
        "loading button must remain Tab-focusable when not explicitly disabled"
    );
    assert_eq!(ui.semantics("loading").properties.unwrap().busy, Some(true));
    assert!(
        ui.semantics("loading")
            .flags
            .contains(SemanticsFlags::DISABLED)
    );
    ui.key(KeyCode::Enter);
    ui.key(KeyCode::Space);
    assert_eq!(ui.action_count("save"), 0);

    ui.key(KeyCode::Tab);
    assert_eq!(
        ui.tree.focused(),
        Some(ui.node("next")),
        "explicitly disabled loading button must remain skipped by Tab traversal"
    );

    // Dynamically toggling `disabled` on a loading button (or on an ancestor container)
    // must immediately strip Tab focus and A::FOCUS without requiring Choices re-projection.
    let loading = ui.node("loading");
    assert!(
        ui.semantics("loading")
            .actions
            .contains(SemanticsActions::FOCUS),
        "non-disabled loading button exposes FOCUS action"
    );
    ui.tree
        .set_pseudo_state(loading, fret_core::PseudoState::DISABLED, true);
    assert!(
        !ui.semantics("loading")
            .actions
            .contains(SemanticsActions::FOCUS),
        "dynamically disabled loading button must lose FOCUS action immediately"
    );
    ui.focus("prev");
    ui.key(KeyCode::Tab);
    assert_eq!(
        ui.tree.focused(),
        Some(ui.node("next")),
        "dynamically disabled loading button must be skipped by Tab traversal"
    );
    ui.tree
        .set_pseudo_state(loading, fret_core::PseudoState::DISABLED, false);
    assert!(
        ui.semantics("loading")
            .actions
            .contains(SemanticsActions::FOCUS),
        "re-enabling loading button must restore FOCUS action immediately"
    );
    ui.focus("prev");
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(loading));
}

#[test]
fn automatic_radio_continues_to_the_latest_focused_item_after_receipt() {
    for (reject, move_focus) in [(false, false), (true, false), (false, true)] {
        let mut ui = Harness::new(RACK, "SignalRack");
        ui.focus("canal-pad");
        ui.key(KeyCode::Arrow(NavDirection::Left));
        let pending = ui.control("routes").edit_key().unwrap();
        assert_eq!(ui.control("routes").draft_value(), Some(&"harbor".into()));
        ui.key(KeyCode::Arrow(NavDirection::Left));
        assert_eq!(ui.tree.focused(), Some(ui.node("forest-pad")));
        assert_eq!(ui.control("routes").edit_key(), Some(pending));
        if move_focus {
            ui.focus("wire");
            ui.focus("forest-pad");
        }
        let outcome = if reject {
            WriteOutcome::Rejected(WriteRejection {
                code: "veto".into(),
                message: "Selection vetoed".into(),
            })
        } else {
            WriteOutcome::Accepted {
                canonical: "harbor".into(),
                revision: 1,
            }
        };
        assert!(
            ui.runtime
                .acknowledge_write(&mut ui.tree, &mut ui.store, pending, outcome)
        );
        if move_focus {
            assert_eq!(ui.control("routes").edit_key(), None);
        } else {
            let next = ui.control("routes").edit_key().unwrap();
            assert_ne!(next, pending);
            assert_eq!(
                ui.control("routes").draft_phase(),
                Some(DraftPhase::Settling)
            );
            assert_eq!(ui.control("routes").draft_value(), Some(&"forest".into()));
        }
    }
}

#[test]
fn raw_gamepad_south_holds_for_its_seat_and_releases_without_confirm() {
    let mut ui = Harness::new(RACK, "SignalRack");
    let seat = SeatId(1);
    let target = ui.node("seal-pad");
    assert!(ui.tree.set_focus_for_seat(ui.mount.root(), seat, target));
    let gamepad = |seat, pressed| InputEvent::GamepadButton {
        seat,
        button: KeyCode::GamepadSouth,
        pressed,
        repeat: false,
    };
    assert!(ui.dispatch(gamepad(seat, true)).consumed);
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("holding"));
    ui.advance(1, 50);
    ui.dispatch(gamepad(seat, false));
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("idle"));
    assert_eq!(ui.action_count("seal"), 0);

    assert!(ui.dispatch(gamepad(seat, true)).consumed);
    for frame in 2..=8 {
        ui.advance(frame, 50);
    }
    assert_eq!(ui.action_count("seal"), 0);
    ui.dispatch(gamepad(SeatId::PRIMARY, false));
    ui.advance(9, 50);
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("complete"));
    let actions: Vec<_> = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions()
        .collect();
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { source_kind: ChangeSource::Gamepad, seat: origin, .. }] if *origin == seat)
    );
    ui.dispatch(gamepad(seat, false));
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("idle"));
    assert_eq!(ui.action_count("seal"), 0);
}

#[test]
fn hold_tracks_caller_time_and_cancels_early_release_escape_and_pointer_travel() {
    let mut ui = Harness::new(RACK, "SignalRack");
    ui.pointer("seal-pad", true);
    ui.advance(1, 100);
    let progress: f32 = ui
        .attr("seal-pad", "data-progress")
        .unwrap()
        .parse()
        .unwrap();
    assert!((progress - 0.125).abs() < f32::EPSILON);
    ui.pointer("seal-pad", false);
    ui.advance(2, 400);
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("idle"));
    assert_eq!(ui.action_count("seal"), 0);

    let [x, y] = ui.pointer("seal-pad", true);
    let _ = ui.dispatch(InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: [x + 8.0, y],
        delta: [8.0, 0.0],
    });
    ui.pointer("seal-pad", false);
    ui.advance(3, 400);
    assert_eq!(ui.action_count("seal"), 0);

    ui.pointer("seal-pad", true);
    let _ = ui.dispatch(InputEvent::PointerLeave {
        id: PointerId::Mouse,
    });
    ui.advance(4, 400);
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("idle"));
    assert_eq!(ui.action_count("seal"), 0);
    ui.pointer("seal-pad", false);

    ui.focus("seal-pad");
    ui.key(KeyCode::Space);
    ui.key(KeyCode::Escape);
    ui.advance(5, 400);
    assert_eq!(ui.action_count("seal"), 0);
    ui.key(KeyCode::Space);
    ui.advance(6, 399);
    assert_eq!(ui.action_count("seal"), 0);
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("holding"));
    for frame in 7..=13 {
        ui.advance(frame, 50);
    }
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("complete"));
    ui.advance(14, 400);
    let _ = ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::Space, Default::default()),
    });
    assert_eq!(ui.action_count("seal"), 1);
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("idle"));

    ui.pointer("seal-pad", true);
    for frame in 15..=22 {
        ui.advance(frame, 50);
    }
    ui.pointer("seal-pad", false);
    assert_eq!(ui.action_count("seal"), 1);
    assert_eq!(ui.attr("seal-pad", "data-state"), Some("idle"));
}

#[test]
fn keyboard_hold_release_uses_press_time_identity() {
    use fret_core::input::PhysicalKey;

    let source = RACK
        .replace(
            "action seal()",
            "extern readonly hold_binding: String\naction seal()",
        )
        .replace(
            "hold_button(hold_duration: 400ms",
            "hold_button(hold_key: hold_binding, hold_duration: 400ms",
        );
    for intercepted in [false, true] {
        let mut ui = Harness::with_externs(&source, "SignalRack", [("hold_binding", "1".into())]);
        ui.focus("seal-pad");
        let root = ui.mount.root();
        let press = KeyStroke {
            physical_key: PhysicalKey::from_ascii(b'1'),
            ..KeyStroke::logical(KeyCode::Character("1".into()), Default::default())
        };
        assert!(
            ui.dispatch(InputEvent::KeyDown {
                stroke: press.clone(),
                repeat: false
            })
            .consumed
        );
        ui.advance(1, 50);
        let release = |ui: &mut Harness, stroke| {
            if intercepted {
                ui.runtime
                    .cancel_intercepted_key_release(&mut ui.tree, root, &stroke);
            } else {
                ui.dispatch(InputEvent::KeyUp { stroke });
            }
        };
        release(
            &mut ui,
            KeyStroke {
                physical_key: PhysicalKey::from_ascii(b'2'),
                ..press.clone()
            },
        );
        assert_eq!(ui.attr("seal-pad", "data-state"), Some("holding"));
        release(
            &mut ui,
            KeyStroke {
                physical_key: press.physical_key,
                ..KeyStroke::logical(
                    KeyCode::Character("!".into()),
                    fret_core::Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                )
            },
        );
        for epoch in 2..=11 {
            ui.advance(epoch, 50);
        }
        assert_eq!(ui.attr("seal-pad", "data-state"), Some("idle"));
        assert_eq!(ui.action_count("seal"), 0);

        assert!(
            ui.dispatch(InputEvent::KeyDown {
                stroke: press.clone(),
                repeat: false
            })
            .consumed
        );
        let binding = ui.store.path("hold_binding");
        assert!(ui.store.set(binding, "2".into()));
        ui.runtime
            .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
            .unwrap();
        assert_eq!(ui.attr("seal-pad", "data-state"), Some("holding"));
        release(
            &mut ui,
            KeyStroke {
                physical_key: None,
                ..press
            },
        );
        for epoch in 12..=21 {
            ui.advance(epoch, 50);
        }
        assert_eq!(ui.attr("seal-pad", "data-state"), Some("idle"));
        assert_eq!(ui.action_count("seal"), 0);
    }
}

#[test]
fn pointer_hold_uses_the_arena_deadline_and_emits_once() {
    let mut ui = Harness::new(RACK, "SignalRack");
    ui.pointer("seal-pad", true);
    let deadline = ui.tree.next_gesture_deadline().unwrap();
    assert_eq!(deadline, 400_000_000);
    assert!(ui.tree.advance_gestures(deadline - 1).is_empty());
    ui.advance(1, 0);
    assert_eq!(ui.action_count("seal"), 0);
    let events = ui.tree.advance_gestures(deadline);
    assert!(events.iter().any(|event| {
        matches!(
            event.spec,
            GestureSpec::Hold {
                min_duration_ms: 400
            }
        )
    }));
    ui.advance(2, 0);
    assert_eq!(ui.action_count("seal"), 1);
    ui.pointer("seal-pad", false);
    ui.advance(3, 400);
    assert_eq!(ui.action_count("seal"), 0);
}

#[test]
fn secondary_press_retires_the_hold_before_context_input() {
    let mut ui = Harness::new(RACK, "SignalRack");
    let point = ui.pointer("seal-pad", true);
    let pointer = PointerId::Mouse;
    let primary = PointerButton::Primary;
    let secondary = PointerButton::Secondary;
    let deadline = ui.tree.next_gesture_deadline().unwrap();

    let cancel = ui.dispatch(PointerPhase::Down(secondary).at(pointer, point));
    assert_eq!(cancel.verdict, InputRoutingVerdict::CleanupOnly);
    assert!(cancel.consumed);
    assert!(ui.tree.pointer_capture(pointer).is_none());
    assert!(ui.tree.next_gesture_deadline().is_none());
    ui.dispatch(PointerPhase::Up(secondary).at(pointer, point));
    ui.dispatch(PointerPhase::Up(primary).at(pointer, point));
    assert!(ui.tree.advance_gestures(deadline).is_empty());
    ui.advance(1, 0);
    assert_eq!(ui.action_count("seal"), 0);

    ui.pointer("seal-pad", true);
    let deadline = ui.tree.next_gesture_deadline().unwrap();
    let _ = ui.tree.advance_gestures(deadline);
    ui.advance(2, 0);
    assert_eq!(ui.action_count("seal"), 1);
}

#[test]
fn wrapped_choices_activate_on_their_single_root_trigger() {
    let mut ui = Harness::new(
        r#"@fret(1)
action activated()
export component Checkbox() wraps headless::Checkbox {
    row(key: "check", w: 120dp, h: 32dp) @wire(headless::Checkbox::Trigger) as export part trigger {
        on click => emit activated()
        text("Check", selectable: false)
    }
}
export component Switch() wraps headless::Switch {
    row(key: "switch", w: 120dp, h: 32dp) @wire(headless::Switch::Trigger) as export part trigger {
        on click => emit activated()
        text("Switch", selectable: false)
    }
}
export component Toggle() wraps headless::Toggle {
    row(key: "toggle", w: 120dp, h: 32dp) @wire(headless::Toggle::Trigger) as export part trigger {
        on click => emit activated()
        text("Toggle", selectable: false)
    }
}
export component Page() {
    col {
        Checkbox()
        Switch()
        Toggle()
    }
}
"#,
        "Page",
    );
    for (key, role) in [
        ("check", SemanticsRole::CheckBox),
        ("switch", SemanticsRole::Switch),
        ("toggle", SemanticsRole::Button),
    ] {
        let node = ui.node(key);
        assert_eq!(ui.mount.self_part(node), Some("trigger"));
        assert_eq!(
            ui.control(key).part(fret_base::PartId("trigger")),
            Some(node)
        );
        assert_eq!(ui.semantics(key).role, role);
        assert!(
            ui.semantics(key)
                .actions
                .contains(SemanticsActions::ACTIVATE)
        );
        assert_eq!(ui.control(key).accepted_value(), &UiValue::Bool(false));

        ui.pointer(key, true);
        ui.pointer(key, false);
        assert_eq!(ui.tree.focused(), Some(node));
        assert_eq!(ui.control(key).accepted_value(), &UiValue::Bool(true));
        assert!(ui.tree.pseudo_state(node).contains(PseudoState::CHECKED));
        assert_eq!(ui.semantics(key).role, role);
        assert_eq!(ui.action_count("activated"), 1);

        ui.tap_space();
        assert_eq!(ui.control(key).accepted_value(), &UiValue::Bool(false));
        assert!(!ui.tree.pseudo_state(node).contains(PseudoState::CHECKED));
        assert_eq!(ui.semantics(key).role, role);
        assert_eq!(ui.action_count("activated"), 1);
    }
}

#[test]
fn settings_switch_writes_back_and_survives_reload() {
    let source = include_str!("../../../../examples/settings-starter/ui/settings.fret");
    let mut store = DataStore::new();
    let show_details = store.key::<bool>("settings.show_details");
    assert!(store.set_typed(show_details, false));
    let nav_path = store.path("settings.nav");
    assert!(
        store.set(
            nav_path,
            UiValue::Object(std::sync::Arc::new(
                [
                    ("entry".into(), UiValue::U64(1)),
                    ("route".into(), UiValue::U64(0)),
                    ("can_back".into(), false.into()),
                    ("pending".into(), false.into()),
                    ("pending_reason".into(), "".into()),
                ]
                .into(),
            )),
        )
    );
    let (mut runtime, mut tree, mut store, mut mount) =
        crate::common::mount(source, "SettingsPage", store);
    let surface = mount.root();
    let toggle = tree.find_by_key(surface, "details-toggle").unwrap();
    let switch = tree.parent(toggle).unwrap();
    let status = tree.find_by_key(surface, "details-status").unwrap();
    let heading = tree.find_by_key(surface, "settings-heading").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([420.0, 260.0]));
    tree.layout(layout());
    let id = runtime.control(switch).unwrap();
    assert_eq!(
        runtime
            .state(id)
            .unwrap()
            .part(fret_base::PartId("trigger")),
        Some(toggle)
    );
    assert_eq!(
        tree.text_content(status).unwrap().as_str(),
        "Details are hidden"
    );
    assert!(tree.set_focus_in(surface, toggle));
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    for event in [
        InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        },
        InputEvent::KeyUp { stroke },
    ] {
        assert!(
            runtime
                .dispatch(&mut tree, &mut store, surface, event, Default::default())
                .consumed
        );
    }
    assert_eq!(store.get_typed(show_details), Some(false));
    let actions: Vec<_> = store
        .publish_frame(&mut tree, [&mut mount])
        .unwrap()
        .into_actions()
        .collect();
    let [
        UiAction::SetPath {
            path: begin_path,
            mode: EditMode::Absolute(UiValue::Bool(false)),
            phase: EditPhase::Begin,
            tx: begin_tx,
            ..
        },
        action @ UiAction::SetPath {
            path,
            mode: EditMode::Absolute(UiValue::Bool(true)),
            phase: EditPhase::Commit,
            tx,
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected a begun and committed settings edit, got {actions:?}");
    };
    assert_eq!(begin_path, path);
    assert_eq!(begin_tx, tx);
    assert_eq!(*path, show_details.id());
    let edit = runtime.edit_key_for_action(action).unwrap();
    assert!(store.set_typed(show_details, true));
    let revision = store.revision(*path).unwrap();
    assert!(runtime.acknowledge_write(
        &mut tree,
        &mut store,
        edit,
        WriteOutcome::Accepted {
            canonical: UiValue::Bool(true),
            revision,
        }
    ));
    runtime.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        tree.text_content(status).unwrap().as_str(),
        "Connection: online"
    );

    runtime
        .reload(
            &mut tree,
            &mut store,
            &mut mount,
            parse_blueprint(&source.replace("\"Settings\"", "\"Network settings\"")).unwrap(),
        )
        .unwrap();
    tree.layout(layout());
    assert_eq!(
        tree.text_content(heading).unwrap().as_str(),
        "Network settings"
    );
    assert_eq!(tree.focused(), Some(toggle));
    assert_eq!(runtime.control(switch), Some(id));
    assert_eq!(
        runtime.state(id).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    assert_eq!(
        tree.text_content(status).unwrap().as_str(),
        "Connection: online"
    );
}

#[test]
fn verified_bundle_activates_single_root_controls() {
    use fret_base::{CONTROL_TAGS, PartId};
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
action clicked()
action held()
action switched()
component Button() wraps headless::Button {
    row(key: "button", w: 120dp, h: 32dp) @wire(headless::Button::Trigger) as part trigger {
        on press => emit clicked()
        text("Button", selectable: false)
    }
}
component HoldButton() wraps headless::HoldButton {
    row(key: "hold", w: 120dp, h: 32dp, hold_duration: 100ms) @wire(headless::HoldButton::Trigger) as part trigger {
        on press => emit held()
        text("Hold", selectable: false)
    }
}
component Switch() wraps headless::Switch {
    row(key: "switch", w: 120dp, h: 32dp) @wire(headless::Switch::Trigger) as part trigger {
        on click => emit switched()
        text("Switch", selectable: false)
    }
}
export component Page() {
    col {
        Button()
        HoldButton()
        Switch()
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut runtime = BaseRuntime::default();
    let mount = bundle
        .mount(
            "Page",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_actions(&["clicked", "held", "switched"])
                .with_tags(CONTROL_TAGS),
        )
        .unwrap();
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([160.0, 120.0])));
    let surface = mount.root();
    for (key, action, role) in [
        ("button", "clicked", SemanticsRole::Button),
        ("hold", "held", SemanticsRole::Button),
        ("switch", "switched", SemanticsRole::Switch),
    ] {
        let node = tree.find_by_key(surface, key).unwrap();
        let control = runtime.state(runtime.control(node).unwrap()).unwrap();
        assert_eq!(mount.live_self_part(node), Some("trigger"));
        assert_eq!(control.part(PartId("trigger")), Some(node));
        assert_eq!(tree.semantic_node(node).unwrap().role, role);
        let [down, up] = crate::common::click_events(crate::common::center(&tree, node));
        runtime.dispatch(&mut tree, &mut store, surface, down, Default::default());
        assert_eq!(tree.focused(), Some(node));
        if key == "hold" {
            assert_eq!(tree.state_attr(node, "data-state"), Some("holding"));
            let deadline = tree.next_gesture_deadline().unwrap();
            let _ = tree.advance_gestures(deadline);
            runtime.advance(&mut tree, &mut store, 1, Duration::ZERO);
        }
        runtime.dispatch(&mut tree, &mut store, surface, up, Default::default());
        if role == SemanticsRole::Switch {
            assert!(tree.pseudo_state(node).contains(PseudoState::CHECKED));
        }
        let actions: Vec<_> = store
            .publish_frame(&mut tree, [])
            .unwrap()
            .into_actions()
            .collect();
        assert!(
            matches!(actions.as_slice(), [UiAction::Trigger { source, action: id, .. }]
                if *source == node && store.action_interner().resolve(*id) == Some(action)),
            "{key}: {actions:?}"
        );
    }
}

#[test]
fn touch_switch_yields_vertical_pan_and_uses_inherited_direction() {
    let source = r#"@fret(1)
export component SwitchPage() {
    scroll_view &viewport(key: "viewport", direction: .@DIRECTION@, axis: .y, w: 180px, h: 150px) {
        col(w: 180px, h: 400px, pad_top: 35px) {
            switch &switch(key: "switch", default_value: false) {
                row(key: "switch-trigger", w: 180px, h: 40px) @wire(headless::Switch::Trigger) as export part trigger
            }
        }
    }
}"#;
    let pointer = PointerId::Touch(1);
    let button = PointerButton::Primary;
    for (direction, toward_on) in [("ltr", 25.0), ("rtl", -25.0)] {
        let mut ui = Harness::new(&source.replace("@DIRECTION@", direction), "SwitchPage");
        let viewport = ui.node("viewport");
        let bounds = ui.tree.visual_bounds(ui.node("switch-trigger")).unwrap();
        let start = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        let pan = [start[0], start[1] - 25.0];
        ui.dispatch(PointerPhase::Down(button).at(pointer, start));
        ui.dispatch(PointerPhase::Move([0.0, -25.0]).at(pointer, pan));
        assert_eq!(ui.tree.pointer_capture(pointer).unwrap().target, viewport);
        ui.dispatch(PointerPhase::Up(button).at(pointer, pan));
        assert_eq!(ui.control("switch").accepted_value(), &UiValue::Bool(false));
        assert!(ui.tree.set_scroll_offset(viewport, [0.0; 2]));
        ui.layout();

        for (dx, expected) in [(-toward_on, false), (toward_on, true), (-toward_on, false)] {
            let end = [start[0] + dx, start[1]];
            ui.dispatch(PointerPhase::Down(button).at(pointer, start));
            ui.dispatch(PointerPhase::Move([dx, 0.0]).at(pointer, end));
            let gesture = ui
                .tree
                .pointer_gesture(ui.mount.root(), pointer, button)
                .unwrap();
            assert!(matches!(
                ui.tree
                    .gesture_arena()
                    .winner_registration(gesture)
                    .unwrap()
                    .spec,
                GestureSpec::AxisDrag { .. }
            ));
            ui.dispatch(PointerPhase::Up(button).at(pointer, end));
            assert_eq!(
                ui.control("switch").accepted_value(),
                &UiValue::Bool(expected)
            );
            assert_eq!(ui.tree.scroll_offset(viewport), [0.0; 2]);
        }
    }
}

#[test]
fn switch_receipts_and_checkbox_group_project_only_accepted_state() {
    let mut ui = Harness::new(RACK, "SignalRack");
    assert_eq!(ui.semantics("wire").role, SemanticsRole::Switch);
    assert!(
        ui.send("wire", ControlEvent::Commit(UiValue::Null))
            .is_none()
    );
    let node = ui.node("wire");
    let request = SemanticActionRequest::new(&ui.tree, node, SemanticsActions::ACTIVATE, None);
    let write = ui
        .runtime
        .dispatch_semantic(
            &mut ui.tree,
            &mut ui.store,
            ui.mount.root(),
            SeatId::PRIMARY,
            request,
        )
        .unwrap();
    assert_eq!(ui.attr("wire", "data-state"), Some("off"));
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        write,
        WriteOutcome::Accepted {
            canonical: UiValue::Bool(true),
            revision: 2
        }
    ));
    assert_eq!(ui.attr("wire", "data-state"), Some("on"));
    let flags = ui.semantics("wire").flags;
    assert!(flags.contains(SemanticsFlags::CHECKED));
    assert!(!flags.contains(SemanticsFlags::MIXED));

    assert!(ui.semantics("lock").flags.contains(SemanticsFlags::MIXED));
    ui.activate("lock").unwrap();
    assert!(ui.semantics("lock").flags.contains(SemanticsFlags::CHECKED));
    assert!(
        ui.semantics("all-filters")
            .flags
            .contains(SemanticsFlags::MIXED)
    );
    ui.activate("all-filters").unwrap();
    assert_eq!(
        ui.control("filters").accepted_value(),
        &list(&["lime", "ash"])
    );
    assert!(
        ui.semantics("all-filters")
            .flags
            .contains(SemanticsFlags::CHECKED)
    );
    assert!(ui.activate("clay-chip").is_none());
    ui.activate("ash-chip").unwrap();
    assert!(
        ui.semantics("all-filters")
            .flags
            .contains(SemanticsFlags::MIXED)
    );
    ui.activate("all-filters").unwrap();
    ui.activate("all-filters").unwrap();
    assert_eq!(ui.control("filters").accepted_value(), &list(&[]));
}

#[test]
fn roving_groups_skip_disabled_items_and_toolbar_remembers_focus() {
    let mut ui = Harness::new(RACK, "SignalRack");
    ui.focus("canal-pad");
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(ui.node("forest-pad")));
    assert_eq!(
        ui.semantics("routes").orientation,
        Some(Orientation::Horizontal)
    );
    assert_eq!(ui.semantics("forest-pad").role, SemanticsRole::RadioButton);
    assert!(
        ui.semantics("canal-pad")
            .flags
            .contains(SemanticsFlags::CHECKED)
    );
    assert_eq!(ui.action_count("route_change"), 1);
    ui.set("route", UiValue::from("forest"));
    assert!(
        ui.semantics("forest-pad")
            .flags
            .contains(SemanticsFlags::CHECKED)
    );
    ui.focus("canal-pad");
    ui.key(KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(ui.node("harbor-pad")));
    assert_eq!(ui.action_count("route_change"), 1);
    ui.set("route", UiValue::from("harbor"));
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("pin-pad")));
    ui.tap_space();
    ui.tap_space();
    assert_eq!(ui.control("marks").accepted_value(), &list(&["pin"]));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(ui.node("flag-pad")));
    assert_eq!(ui.control("marks").accepted_value(), &list(&["pin"]));
    ui.tap_space();
    assert_eq!(
        ui.control("marks").accepted_value(),
        &list(&["pin", "flag"])
    );
    ui.focus("pin-pad");
    ui.tap_space();
    assert_eq!(ui.control("marks").accepted_value(), &list(&["flag"]));
    ui.tap_space();
    assert_eq!(
        ui.control("marks").accepted_value(),
        &list(&["pin", "flag"])
    );
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("dot-pad")));
    ui.tap_space();
    assert_eq!(ui.control("marker").accepted_value(), &UiValue::from("dot"));
    ui.tap_space();
    assert_eq!(ui.control("marker").accepted_value(), &UiValue::Null);
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("wrench-pad")));
    ui.key(KeyCode::Enter);
    assert_eq!(ui.action_count("wrench"), 1);
    ui.key(KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(ui.node("clamp-pad")));
    ui.key(KeyCode::Arrow(NavDirection::Down));
    assert_eq!(ui.tree.focused(), Some(ui.node("lathe-pad")));
    ui.tap_space();
    assert_eq!(ui.control("lathe").accepted_value(), &UiValue::Bool(true));
    ui.key(KeyCode::Arrow(NavDirection::Up));
    assert_eq!(ui.tree.focused(), Some(ui.node("clamp-pad")));
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("exit-pad")));
    ui.key(KeyCode::Tab);
    ui.focus("dot-pad");
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("clamp-pad")));
    assert_eq!(ui.semantics("bench").role, SemanticsRole::Toolbar);
}

#[test]
fn toggle_group_publishes_typed_keys_in_authored_order() {
    let source = RACK
        .replace(
            "export component SignalRack()",
            r#"action mark((u64, String))
extern selected_marks: List<String>
component MarkGroup(selected: List<String>) wraps headless::ToggleGroup {
    event change((u64, String))
    toggle_group(key: "marks", multiple: true, allow_empty: false, value: selected) { slot }
}
export component SignalRack()"#,
        )
        .replace(
            r#"toggle_group &marks(key: "marks", multiple: true, allow_empty: false) {"#,
            "MarkGroup(selected: selected_marks) { on change(value) => emit mark(value)",
        )
        .replace("item_key: \"pin\"", "item_key: 1u64")
        .replace("item_key: \"flag\"", "item_key: \"1\"");
    let initial = list(&["1"]);
    let mut ui =
        Harness::with_externs(&source, "SignalRack", [("selected_marks", initial.clone())]);
    assert_eq!(ui.control("marks").accepted_value(), &initial);
    let key = ui.activate("pin-pad").unwrap();
    let batch = ui
        .store
        .publish_frame(&mut ui.tree, [&mut ui.mount])
        .unwrap();
    let [request] = batch.actions.as_slice() else {
        panic!("expected one toggle request, got {:?}", batch.actions);
    };
    assert_eq!(request.edit_phase(), Some(EditPhase::Commit));
    assert_eq!(ui.runtime.edit_key_for_action(&request.action), Some(key));
    assert!(
        matches!(
            &request.action,
            UiAction::Trigger { action, payload: Some(selection), .. }
                if ui.store.action_interner().resolve(*action) == Some("mark")
                    && selection.as_list() == Some(&[UiValue::U64(1), "1".into()])
        ),
        "{request:?}"
    );
    assert_eq!(ui.control("marks").accepted_value(), &initial);
}

#[test]
fn disabling_or_removing_a_selected_item_recovers_within_its_roving_group() {
    for (target, fallback) in [("canal-pad", "forest-pad"), ("pin-pad", "flag-pad")] {
        for remove in [false, true] {
            let mut ui = Harness::new(RACK, "SignalRack");
            ui.focus(target);
            assert!(ui.semantics(target).flags.contains(SemanticsFlags::CHECKED));
            let selected = ui.node(target);
            if remove {
                assert!(ui.tree.remove_subtree(selected));
            } else {
                ui.tree
                    .set_pseudo_state(selected, PseudoState::DISABLED, true);
            }
            let mut remaining = vec![ui.node(fallback)];
            if target == "canal-pad" {
                remaining.push(ui.node("harbor-pad"));
            }
            assert!(
                ui.tree
                    .focused()
                    .is_some_and(|focus| remaining.contains(&focus))
            );
        }
    }
}

#[test]
fn disabled_select_all_reflects_selection_and_keeps_activation_disabled() {
    let source = RACK.replace(
        "default_value: initial_filters",
        "disabled: true, value: initial_filters",
    );
    let mut ui = Harness::new(&source, "SignalRack");
    let all = ui.semantics("all-filters");
    assert!(all.flags.contains(SemanticsFlags::MIXED));
    assert!(!all.actions.contains(SemanticsActions::ACTIVATE));
    ui.set("initial_filters", list(&["lime", "ash"]));
    let all = ui.semantics("all-filters");
    assert!(all.flags.contains(SemanticsFlags::CHECKED));
    assert!(!all.actions.contains(SemanticsActions::ACTIVATE));
}

#[test]
fn disabled_select_all_excludes_items_inside_nested_disabled_container() {
    let source = RACK
        .replace(
            "default_value: initial_filters",
            "disabled: true, value: initial_filters",
        )
        .replace(
            r#"                text(
                    "Clay",
                    key: "clay-chip",
                    item_key: "clay",
                    w: 80px,
                    disabled: true,
                ) @wire(headless::CheckboxGroup::Item) as export part item"#,
            r#"                col(disabled: true) {
                    text(
                        "Clay",
                        key: "clay-chip",
                        item_key: "clay",
                        w: 80px,
                    ) @wire(headless::CheckboxGroup::Item) as export part item
                }"#,
        );
    let mut ui = Harness::new(&source, "SignalRack");
    assert!(
        ui.semantics("all-filters")
            .flags
            .contains(SemanticsFlags::MIXED)
    );
    ui.set("initial_filters", list(&["lime", "ash"]));
    let all = ui.semantics("all-filters");
    assert!(all.flags.contains(SemanticsFlags::CHECKED));
    assert!(!all.actions.contains(SemanticsActions::ACTIVATE));
}

#[test]
fn read_only_select_all_reflects_selection_and_keeps_activation_disabled() {
    let source = RACK.replace("default_value: initial_filters", "value: initial_filters");
    let mut ui = Harness::new(&source, "SignalRack");
    assert!(
        ui.semantics("all-filters")
            .flags
            .contains(SemanticsFlags::MIXED)
    );
    ui.set("initial_filters", list(&["lime", "ash"]));
    let all = ui.semantics("all-filters");
    assert!(all.flags.contains(SemanticsFlags::CHECKED));
    assert!(!all.actions.contains(SemanticsActions::ACTIVATE));
}

#[test]
fn radio_and_segmented_items_project_set_positions_in_authored_order() {
    let ui = Harness::new(RACK, "SignalRack");
    for (target, index, count) in [
        ("canal-pad", 1, 4),
        ("hill-pad", 2, 4),
        ("forest-pad", 4, 4),
        ("pin-pad", 1, 2),
        ("flag-pad", 2, 2),
    ] {
        let node = ui.semantics(target);
        assert_eq!(
            (node.position_in_set, node.size_of_set),
            (Some(index), Some(count))
        );
    }
}

#[test]
fn choice_space_arms_on_down_and_cancels_even_when_focus_returns_before_up() {
    let source = RACK.replace("value <=> powered", "default_value: powered");
    let mut ui = Harness::new(&source, "SignalRack");
    for (target, other) in [
        ("wire", "lock"),
        ("lock", "wire"),
        ("forest-pad", "wire"),
        ("lathe-pad", "wire"),
    ] {
        ui.focus(target);
        let node = ui.node(target);
        let before = ui.semantics(target).flags;
        let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
        assert!(
            ui.dispatch(InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false
            })
            .consumed
        );
        assert!(ui.tree.pseudo_state(node).contains(PseudoState::ACTIVE));
        assert_eq!(ui.semantics(target).flags, before);
        ui.focus(other);
        assert!(!ui.tree.pseudo_state(node).contains(PseudoState::ACTIVE));
        ui.focus(target);
        ui.dispatch(InputEvent::KeyUp {
            stroke: stroke.clone(),
        });
        assert_eq!(ui.semantics(target).flags, before);
        ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: true,
        });
        assert_eq!(ui.semantics(target).flags, before);
        assert!(ui.dispatch(InputEvent::KeyUp { stroke }).consumed);
        assert!(!ui.tree.pseudo_state(node).contains(PseudoState::ACTIVE));
        if target == "forest-pad" {
            assert_eq!(ui.action_count("route_change"), 1);
        } else if target == "lathe-pad" {
            assert_eq!(ui.control("lathe").accepted_value(), &UiValue::Bool(true));
        } else {
            assert!(ui.semantics(target).flags.contains(SemanticsFlags::CHECKED));
        }
    }
}

#[test]
fn losing_edit_eligibility_retires_space_even_if_restored_before_release() {
    let mut ui = Harness::new(RACK, "SignalRack");
    let node = ui.node("lock");
    ui.focus("lock");
    ui.key(KeyCode::Space);
    assert!(ui.tree.pseudo_state(node).contains(PseudoState::ACTIVE));
    ui.tree.set_pseudo_state(node, PseudoState::READ_ONLY, true);
    assert!(!ui.tree.pseudo_state(node).contains(PseudoState::ACTIVE));
    ui.tree
        .set_pseudo_state(node, PseudoState::READ_ONLY, false);
    ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::Space, Default::default()),
    });
    assert!(ui.semantics("lock").flags.contains(SemanticsFlags::MIXED));
}

const CROSS_FIELD_FORM: &str = r#"
@fret(1)
extern frozen: Bool
action save() = "save"
export component Editor() {
    form(key: "form") {
        on submit => emit save()
        col {
            field(key: "start") {
                text_input(key: "first", w: 200px, h: 32px) @wire(headless::Field::Input) as export part input
            }
            field(key: "end") {
                text_input(key: "second", w: 200px, h: 32px) @wire(headless::Field::Input) as export part input
                text("", key: "feedback", h: 24px) @wire(headless::Field::Error) as export part error
            }
            if !frozen {
                field(key: "extra") {
                    text_input(key: "third", w: 200px, h: 32px) @wire(headless::Field::Input) as export part input
                }
            }
            row(key: "save", w: 80px, h: 32px, a11y_label: "Save") @wire(headless::Form::Trigger) as export part trigger
        }
    }
}
"#;

fn violation(field: ControlId, code: &str) -> CrossFieldViolation {
    CrossFieldViolation::new(
        field,
        WriteIssue::Rejected(WriteRejection {
            code: code.into(),
            message: "Check the related fields.".into(),
        }),
    )
}

#[test]
fn validation_dependencies_retire_transitive_results_even_in_cycles() {
    let mut ui = Harness::new(CROSS_FIELD_FORM, "Editor");
    let [form, a, b, c] = ["form", "start", "end", "extra"].map(|key| ui.id(key));
    assert!(!ui.runtime.link_field_validation_dependency(a, b, c));
    assert!(!ui.runtime.link_field_validation_dependency(form, a, form));
    assert!(!ui.runtime.link_field_validation_dependency(form, a, a));
    for (source, dependent) in [(a, b), (b, c), (b, a), (c, a)] {
        assert!(
            ui.runtime
                .link_field_validation_dependency(form, source, dependent)
        );
        assert!(
            !ui.runtime
                .link_field_validation_dependency(form, source, dependent)
        );
    }
    let pending = ui.runtime.begin_field_validation(&mut ui.tree, b).unwrap();
    let failed = ui.runtime.begin_field_validation(&mut ui.tree, c).unwrap();
    assert!(ui.runtime.resolve_field_validation(
        &mut ui.tree,
        failed,
        Err(WriteRejection {
            code: "old".into(),
            message: "Old value".into(),
        })
    ));
    assert_eq!(ui.attr("extra", "data-error-code"), Some("old"));
    ui.focus("first");
    ui.dispatch(InputEvent::TextCommit("1".into()));
    for field in [a, b, c] {
        assert_eq!(
            ui.runtime.field_validation_state(field),
            Some(&FieldValidationState::Idle)
        );
    }
    assert_eq!(ui.attr("end", "data-validating"), None);
    assert_eq!(ui.attr("extra", "data-error-code"), None);
    assert_eq!(ui.attr("form", "data-invalid"), None);
    assert!(
        !ui.runtime
            .resolve_field_validation(&mut ui.tree, pending, Ok(()))
    );
    assert!(ui.runtime.unlink_field_validation_dependency(form, b, c));
    let retained = ui.runtime.begin_field_validation(&mut ui.tree, c).unwrap();
    ui.dispatch(InputEvent::TextCommit("2".into()));
    assert!(
        ui.runtime
            .resolve_field_validation(&mut ui.tree, retained, Ok(()))
    );
    ui.runtime.clear_field_validation_dependencies(form);
    assert!(!ui.runtime.unlink_field_validation_dependency(form, a, b));
}

#[test]
fn accepted_number_updates_invalidate_dependent_validation_and_form_feedback() {
    let source = LEDGER.replace("required: true", "required: false");
    let mut ui = Harness::new(&source, "LedgerPage");
    let [form, amount, origin] = ["ledger", "amount", "origin"].map(|key| ui.id(key));
    assert!(
        ui.runtime
            .link_field_validation_dependency(form, amount, origin)
    );
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "limit",
        &[amount, origin],
        move |ctx| {
            let weight = ctx.field_value(amount)?.as_f64()?;
            (weight > 20.0 && ctx.field_is_empty(origin)?).then(|| violation(origin, "limit"))
        }
    ));
    assert!(!ui.runtime.revalidate_form(&mut ui.tree, &ui.store, form));
    assert_eq!(ui.attr("origin", "data-error-code"), Some("limit"));
    let pending = ui
        .runtime
        .begin_field_validation(&mut ui.tree, origin)
        .unwrap();
    ui.set("weight", UiValue::F64(15.0));
    assert_eq!(ui.attr("origin", "data-error-code"), None);
    assert!(
        !ui.runtime
            .resolve_field_validation(&mut ui.tree, pending, Ok(()))
    );
    assert!(ui.runtime.revalidate_form(&mut ui.tree, &ui.store, form));
}

#[test]
fn numeric_range_rule_blocks_submit_and_recovers_focus_until_fixed() {
    let mut ui = Harness::new(CROSS_FIELD_FORM, "Editor");
    let [form, start, end] = ["form", "start", "end"].map(|key| ui.id(key));
    ui.focus("first");
    ui.dispatch(InputEvent::TextCommit("10".into()));
    ui.focus("second");
    ui.dispatch(InputEvent::TextCommit("2".into()));
    ui.focus("first");
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "range",
        &[start, end],
        move |ctx| {
            let lower = ctx.field_value(start)?.as_str()?.parse::<i32>().ok()?;
            let upper = ctx.field_text(end)?.parse::<i32>().ok()?;
            (lower > upper).then(|| violation(end, "range"))
        }
    ));
    assert!(ui.activate("save").is_none());
    assert_eq!(ui.action_count("save"), 0);
    assert_eq!(ui.tree.focused(), Some(ui.node("second")));
    assert_eq!(ui.attr("end", "data-error-code"), Some("range"));
    for key in ["end", "second", "form"] {
        assert!(
            ui.tree
                .pseudo_state(ui.node(key))
                .contains(PseudoState::INVALID)
        );
    }
    ui.focus("first");
    let first = ui.node("first");
    assert!(ui.tree.set_text_selection_utf16(first, [0, 2]));
    ui.dispatch(InputEvent::TextCommit("2".into()));
    assert_eq!(ui.attr("end", "data-error"), None);
    assert!(
        !ui.tree
            .pseudo_state(ui.node("second"))
            .contains(PseudoState::INVALID)
    );
    assert!(ui.runtime.revalidate_form(&mut ui.tree, &ui.store, form));
    assert!(ui.activate("save").is_some());
    assert_eq!(ui.action_count("save"), 1);
}

#[test]
fn password_confirmation_compares_live_secret_drafts_without_disclosing_text() {
    let source = CROSS_FIELD_FORM
        .replace(
            r#"key: "first","#,
            r#"key: "first", value: "密a7", secret: true,"#,
        )
        .replace(
            r#"key: "second","#,
            r#"key: "second", value: "密b7", secret: true,"#,
        );
    let mut ui = Harness::new(&source, "Editor");
    let [form, password, confirm] = ["form", "start", "end"].map(|key| ui.id(key));
    for key in ["first", "second"] {
        assert!(
            ui.tree
                .semantic_flags(ui.node(key))
                .contains(SemanticsFlags::SECRET)
        );
    }
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "confirm",
        &[password, confirm],
        move |ctx| {
            for field in [password, confirm] {
                assert!(ctx.field_value(field).is_none());
                assert!(ctx.field_text(field).is_none());
                assert_eq!(ctx.field_is_empty(field), Some(false));
                assert_eq!(ctx.field_char_count(field), Some(3));
            }
            (!ctx.secret_fields_equal(password, confirm).unwrap())
                .then(|| violation(confirm, "mismatch"))
        }
    ));
    assert!(ui.activate("save").is_none());
    assert_eq!(ui.action_count("save"), 0);
    assert_eq!(ui.attr("end", "data-error-code"), Some("mismatch"));
    let second = ui.node("second");
    assert_eq!(ui.tree.focused(), Some(second));
    assert!(ui.tree.set_text_selection_utf16(second, [0, 3]));
    assert!(ui.dispatch(InputEvent::TextCommit("密a7".into())).consumed);
    assert_eq!(ui.attr("end", "data-error"), None);
    assert!(ui.activate("save").is_some());
    assert_eq!(ui.action_count("save"), 1);
    let public = format!(
        "{:?}",
        ui.tree.snapshot(fret_core::observe::SnapshotMode::Public)
    );
    assert!(!public.contains("密a7") && !public.contains("密b7"));
}

#[test]
fn edits_only_retire_rules_for_participants_and_transitive_dependents() {
    let mut ui = Harness::new(CROSS_FIELD_FORM, "Editor");
    let [form, a, b, c] = ["form", "start", "end", "extra"].map(|key| ui.id(key));
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "range",
        &[a, b],
        move |_| Some(violation(b, "range"))
    ));
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "extra",
        &[c],
        move |_| Some(violation(c, "extra"))
    ));
    assert!(!ui.runtime.revalidate_form(&mut ui.tree, &ui.store, form));
    assert_eq!(ui.attr("end", "data-error-code"), Some("range"));
    assert_eq!(ui.attr("extra", "data-error-code"), Some("extra"));

    ui.focus("third");
    ui.dispatch(InputEvent::TextCommit("1".into()));
    assert_eq!(ui.attr("extra", "data-error-code"), None);
    assert_eq!(ui.attr("end", "data-error-code"), Some("range"));
    ui.focus("first");
    ui.dispatch(InputEvent::TextCommit("2".into()));
    assert_eq!(ui.attr("end", "data-error-code"), None);
    assert_eq!(ui.attr("form", "data-invalid"), None);

    assert!(ui.runtime.link_field_validation_dependency(form, a, b));
    assert!(ui.runtime.link_field_validation_dependency(form, b, c));
    assert!(!ui.runtime.revalidate_form(&mut ui.tree, &ui.store, form));
    assert_eq!(ui.attr("extra", "data-error-code"), Some("extra"));
    ui.dispatch(InputEvent::TextCommit("3".into()));
    assert_eq!(ui.attr("extra", "data-error-code"), None);
}

#[test]
fn cross_field_rules_preserve_local_errors_and_replace_only_their_own_feedback() {
    let source = CROSS_FIELD_FORM.replace(
        r#"field(key: "start")"#,
        r#"field(key: "start", required: true)"#,
    );
    let mut ui = Harness::new(&source, "Editor");
    let [form, start, end] = ["form", "start", "end"].map(|key| ui.id(key));
    let key = ui
        .runtime
        .begin_field_validation(&mut ui.tree, end)
        .unwrap();
    assert!(ui.runtime.resolve_field_validation(
        &mut ui.tree,
        key,
        Err(WriteRejection {
            code: "async".into(),
            message: "Unavailable".into(),
        })
    ));
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "both",
        &[start, end],
        move |_| { [violation(end, "first"), violation(start, "second")] }
    ));
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "other",
        &[start, end],
        move |_| Some(violation(end, "other"))
    ));
    assert!(!ui.runtime.revalidate_form(&mut ui.tree, &ui.store, form));
    assert_eq!(ui.attr("start", "data-error-code"), Some("valueMissing"));
    assert_eq!(ui.attr("end", "data-error-code"), Some("async"));
    let key = ui
        .runtime
        .begin_field_validation(&mut ui.tree, end)
        .unwrap();
    assert!(
        ui.runtime
            .resolve_field_validation(&mut ui.tree, key, Ok(()))
    );
    assert_eq!(ui.attr("end", "data-error-code"), Some("first"));
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "both",
        &[start, end],
        |_| None
    ));
    assert_eq!(ui.attr("end", "data-error-code"), Some("other"));
    assert!(
        ui.runtime
            .remove_cross_field_rule(&mut ui.tree, form, "other")
    );
    assert_eq!(ui.attr("end", "data-error-code"), None);
    assert_eq!(
        ui.runtime.field_validation_state(end),
        Some(&FieldValidationState::Valid)
    );
    ui.runtime.clear_cross_field_rules(&mut ui.tree, form);
    assert!(
        !ui.runtime
            .remove_cross_field_rule(&mut ui.tree, form, "both")
    );
}

#[test]
fn form_reset_keeps_rules_and_field_retirement_removes_referencing_rules_and_edges() {
    let mut ui = Harness::new(CROSS_FIELD_FORM, "Editor");
    let [form, start, end, extra] = ["form", "start", "end", "extra"].map(|key| ui.id(key));
    assert!(
        ui.runtime
            .link_field_validation_dependency(form, start, extra)
    );
    assert!(
        ui.runtime
            .link_field_validation_dependency(form, extra, end)
    );
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "extra",
        &[end, extra],
        move |_| Some(violation(end, "extra"))
    ));
    assert!(!ui.runtime.revalidate_form(&mut ui.tree, &ui.store, form));
    assert_eq!(ui.attr("end", "data-error-code"), Some("extra"));
    assert!(ui.runtime.reset_form(&mut ui.tree, form));
    assert_eq!(ui.attr("end", "data-error-code"), None);
    assert!(ui.activate("save").is_none());
    assert_eq!(ui.attr("end", "data-error-code"), Some("extra"));
    let pending = ui
        .runtime
        .begin_field_validation(&mut ui.tree, end)
        .unwrap();
    ui.set("frozen", true.into());
    assert!(ui.runtime.state(extra).is_none());
    assert!(
        !ui.runtime
            .resolve_field_validation(&mut ui.tree, pending, Ok(()))
    );
    assert_eq!(ui.attr("end", "data-error-code"), None);
    assert!(
        !ui.runtime
            .unlink_field_validation_dependency(form, start, extra)
    );
    assert!(
        !ui.runtime
            .unlink_field_validation_dependency(form, extra, end)
    );
    assert!(
        !ui.runtime
            .remove_cross_field_rule(&mut ui.tree, form, "extra")
    );
    assert!(ui.activate("save").is_some());
    assert!(
        ui.runtime
            .link_field_validation_dependency(form, start, end)
    );
    assert!(ui.runtime.register_cross_field_rule(
        &mut ui.tree,
        form,
        "remaining",
        &[start, end],
        move |_| Some(violation(end, "remaining"))
    ));
    ui.runtime
        .unmount(&mut ui.tree, &mut ui.store, &mut ui.mount);
    assert!(
        !ui.runtime
            .unlink_field_validation_dependency(form, start, end)
    );
    assert!(
        !ui.runtime
            .remove_cross_field_rule(&mut ui.tree, form, "remaining")
    );
}

#[test]
fn field_validates_on_submit_and_tracks_focus_touch_and_fill_independently() {
    let mut ui = Harness::new(LEDGER, "LedgerPage");
    assert_eq!(ui.attr("origin", "data-invalid"), None);
    ui.focus("origin-editor");
    ui.key(KeyCode::Tab);
    assert_eq!(ui.attr("origin", "data-touched"), Some("true"));
    assert_eq!(ui.attr("origin", "data-dirty"), None);
    assert_eq!(ui.attr("origin", "data-error"), None);
    assert!(ui.activate("archive-pad").is_none());
    assert_eq!(ui.action_count("archive"), 0);
    assert_eq!(ui.tree.focused(), Some(ui.node("origin-editor")));
    assert_eq!(ui.attr("origin", "data-error-code"), Some("valueMissing"));
    assert_eq!(ui.attr("origin", "data-focused"), Some("true"));
    assert_eq!(ui.attr("ledger", "data-valid"), Some("false"));
    let input = ui.semantics("origin-editor");
    assert_eq!(input.labelled_by, Some(ui.node("origin-label")));
    assert_eq!(input.described_by, Some(ui.node("origin-error")));
    assert!(input.flags.contains(SemanticsFlags::INVALID));

    let _ = ui.dispatch(InputEvent::ImePreedit {
        text: "名".into(),
        selection_utf16: None,
    });
    assert_eq!(ui.attr("origin", "data-filled"), None);
    assert_eq!(ui.attr("origin", "data-dirty"), None);
    assert_eq!(ui.attr("origin", "data-error-code"), Some("valueMissing"));
    ui.key(KeyCode::Enter);
    assert_eq!(ui.action_count("archive"), 0);
    let _ = ui.dispatch(InputEvent::TextCommit("名".into()));
    assert_eq!(ui.attr("origin", "data-filled"), Some("true"));
    assert_eq!(ui.attr("origin", "data-dirty"), Some("true"));
    assert_eq!(ui.attr("origin", "data-valid"), Some("true"));
    assert_eq!(ui.attr("origin", "data-error"), None);
    ui.key(KeyCode::Enter);
    assert_eq!(ui.tree.focused(), Some(ui.node("destination-editor")));
    let _ = ui.dispatch(InputEvent::TextCommit("South".into()));
    ui.key(KeyCode::Enter);
    assert_eq!(ui.action_count("archive"), 1);
    assert_eq!(ui.semantics("ledger").role, SemanticsRole::Form);
}

#[test]
fn disabled_fieldset_preserves_host_errors_and_excludes_disabled_fields_from_submit() {
    let mut ui = Harness::new(LEDGER, "LedgerPage");
    ui.set("host_error", UiValue::from("Weight unavailable"));
    ui.set("frozen", UiValue::Bool(true));
    assert_eq!(ui.attr("amount", "data-disabled"), Some("true"));
    assert_eq!(ui.attr("amount", "data-error"), Some("Weight unavailable"));
    assert!(
        ui.semantics("amount")
            .flags
            .contains(SemanticsFlags::DISABLED | SemanticsFlags::INVALID)
    );
    ui.pointer("divider", true);
    ui.pointer("divider", false);
    assert_eq!(ui.action_count("archive"), 0);
    ui.activate("archive-pad").unwrap();
    assert_eq!(ui.action_count("archive"), 1);
    ui.set("frozen", UiValue::Bool(false));
    assert!(ui.activate("archive-pad").is_none());
    assert_eq!(ui.tree.focused(), Some(ui.node("origin-editor")));
}

#[test]
fn standalone_field_shows_required_error_after_user_clears_text() {
    let source = r#"
@fret(1)
export component Ticket() {
    field &subject(key: "subject", required: true) {
        text_input(key: "subject-input", w: 180px, h: 34px) @wire(headless::Field::Input) as export part input
        text("", key: "subject-error") @wire(headless::Field::Error) as export part error
    }
}
"#;
    let mut ui = Harness::new(source, "Ticket");
    ui.focus("subject-input");
    assert_eq!(ui.attr("subject", "data-valid"), None);
    let _ = ui.dispatch(InputEvent::TextCommit("X".into()));
    assert_eq!(ui.attr("subject", "data-valid"), Some("true"));
    ui.key(KeyCode::Backspace);
    assert_eq!(ui.attr("subject", "data-filled"), None);
    assert_eq!(ui.attr("subject", "data-dirty"), None);
    assert_eq!(ui.attr("subject", "data-touched"), None);
    assert_eq!(ui.attr("subject", "data-error-code"), Some("valueMissing"));
    assert!(
        ui.semantics("subject-input")
            .flags
            .contains(SemanticsFlags::INVALID)
    );
}

const TEXT_FIELD: &str = r#"
@fret(1)
action rename(String) = "rename"
extern subject: String
component SubjectField() wraps headless::Field {
    event change(String)
    field &subject(key: "subject", @PORT@, required: true) {
        text_input(key: "subject-input", w: 180px, h: 34px, select_all_on_focus: true) @wire(headless::Field::Input) as export part input
        text(key: "subject-error") @wire(headless::Field::Error) as export part error
    }
}
export component Ticket() {
    SubjectField { @HANDLER@ }
}
"#;

#[test]
fn local_and_host_text_fields_use_the_same_draft_and_commit_path() {
    for (port, local) in [
        (r#"default_value: "Initial""#, true),
        (r#"value <=> subject using .enter"#, false),
    ] {
        let mut ui = Harness::new(
            &TEXT_FIELD.replace("@PORT@", port).replace("@HANDLER@", ""),
            "Ticket",
        );
        if !local {
            ui.set("subject", "Initial".into());
        }
        ui.focus("subject-input");
        assert!(
            ui.dispatch(InputEvent::TextCommit("Proposal".into()))
                .consumed
        );
        let state = ui.control("subject");
        assert_eq!(state.accepted_value().as_str(), Some("Initial"));
        assert_eq!(
            state.draft_value().and_then(UiValue::as_str),
            Some("Proposal")
        );
        let edit = state.edit_key().unwrap();
        ui.key(KeyCode::Enter);
        let actions = ui
            .store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        if local {
            assert!(actions.is_empty());
            assert_eq!(
                ui.control("subject").accepted_value().as_str(),
                Some("Proposal")
            );
        } else {
            assert!(matches!(actions.as_slice(), [
                UiAction::SetPath { phase: EditPhase::Begin, tx, .. },
                UiAction::SetPath { phase: EditPhase::Live, tx: live_tx, mode: EditMode::Absolute(live), .. },
                commit @ UiAction::SetPath { phase: EditPhase::Commit, tx: commit_tx, mode: EditMode::Absolute(text), .. },
            ] if tx == live_tx && tx == commit_tx && live == text && text.as_str() == Some("Proposal") && ui.runtime.edit_key_for_action(commit) == Some(edit)));
            assert!(ui.runtime.acknowledge_write(
                &mut ui.tree,
                &mut ui.store,
                edit,
                WriteOutcome::Accepted {
                    canonical: "Canonical".into(),
                    revision: 9
                },
            ));
            assert!(
                matches!(ui.tree.text_content(ui.node("subject-input")), Some(fret_core::text::TextContent::Plain(text)) if text == "Canonical")
            );
            ui.set("subject", "Canonical".into());
            assert_eq!(
                ui.control("subject").change_source(),
                ChangeSource::Keyboard
            );
        }
        assert!(ui.control("subject").draft_value().is_none());
    }
}

#[test]
fn controlled_text_rejection_restores_the_submitted_draft_and_reason() {
    let source = TEXT_FIELD
        .replace("@PORT@", "value: subject")
        .replace("@HANDLER@", "on change(v) => emit rename(v)");
    let mut ui = Harness::new(&source, "Ticket");
    ui.set("subject", "Initial".into());
    ui.focus("subject-input");
    let input = ui.node("subject-input");
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "草稿".into(),
            selection_utf16: None
        })
        .consumed
    );
    ui.key(KeyCode::Enter);
    assert!(ui.tree.pending_actions().is_empty());
    assert!(ui.dispatch(InputEvent::TextCommit("草稿".into())).consumed);
    ui.key(KeyCode::Enter);
    let [begin, live, commit] = ui
        .store
        .publish_frame(&mut ui.tree, [&mut ui.mount])
        .unwrap()
        .actions
        .try_into()
        .unwrap();
    assert_eq!(begin.edit_phase(), Some(EditPhase::Begin));
    assert_eq!(live.edit_phase(), Some(EditPhase::Live));
    assert_eq!(commit.edit_phase(), Some(EditPhase::Commit));
    let edit = ui.runtime.edit_key_for_action(&commit.action).unwrap();
    assert_eq!(ui.runtime.edit_key_for_action(&begin.action), Some(edit));
    assert_eq!(ui.runtime.edit_key_for_action(&live.action), Some(edit));
    assert!(
        matches!(commit.action, UiAction::Trigger { payload: Some(value), source_kind: ChangeSource::Keyboard, .. } if value.as_str() == Some("草稿"))
    );
    ui.advance(1, 0);
    assert_eq!(ui.control("subject").edit_key(), Some(edit));
    assert_eq!(
        ui.control("subject").draft_phase(),
        Some(DraftPhase::AwaitingReceipt)
    );
    assert_eq!(ui.tree.text_edit(input).unwrap().draft(), "Initial");
    let rejection = WriteRejection {
        code: "duplicate".into(),
        message: "Title already used".into(),
    };
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        edit,
        WriteOutcome::Rejected(rejection.clone()),
    ));
    assert_eq!(
        ui.control("subject").issue(),
        Some(&WriteIssue::Rejected(rejection))
    );
    assert_eq!(ui.attr("subject", "data-error-code"), Some("duplicate"));
    assert_eq!(ui.tree.text_edit(input).unwrap().draft(), "草稿");
    assert_eq!(ui.tree.focused(), Some(input));
}

#[test]
fn candidate_confirmation_in_the_same_frame_does_not_submit_the_form() {
    let source = LEDGER.replace("required: true", "required: false");
    for (end, key) in [
        (InputEvent::TextCommit("東京".into()), KeyCode::Enter),
        (
            InputEvent::ImePreedit {
                text: "".into(),
                selection_utf16: None,
            },
            KeyCode::Escape,
        ),
    ] {
        let mut ui = Harness::new(&source, "LedgerPage");
        ui.focus("origin-editor");
        let device = ui.tree.active_input_device();
        assert!(
            ui.dispatch(InputEvent::ImePreedit {
                text: "東京".into(),
                selection_utf16: None,
            })
            .consumed
        );
        assert!(ui.dispatch(end).consumed);
        let stroke = KeyStroke::logical(key, Default::default());
        let response = ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        assert!(response.ime_owned && response.consumed);
        assert_eq!(ui.tree.active_input_device(), device);
        assert!(ui.dispatch(InputEvent::KeyUp { stroke }).ime_owned);
        assert!(
            ui.store
                .publish_frame(&mut ui.tree, [])
                .unwrap()
                .actions
                .is_empty()
        );
        assert_eq!(ui.tree.focused(), Some(ui.node("origin-editor")));
    }
}

#[test]
fn nested_write_rejection_displays_inline_without_retiring_draft_or_focus() {
    let mut ui = Harness::new(LEDGER, "LedgerPage");
    ui.focus("weight-editor");
    let draft = UiValue::F64(83.0);
    let key = ui
        .send("weight-editor", ControlEvent::Commit(draft.clone()))
        .unwrap();
    let rejection = WriteRejection {
        code: "read_only_record".into(),
        message: "This record is locked".into(),
    };
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        key,
        WriteOutcome::Rejected(rejection)
    ));
    assert_eq!(ui.control("weight").draft_value(), Some(&draft));
    assert_eq!(ui.control("weight").accepted_value(), &UiValue::F64(25.0));
    assert_eq!(ui.tree.focused(), Some(ui.node("weight-editor")));
    assert_eq!(
        ui.attr("amount", "data-error-code"),
        Some("read_only_record")
    );
    assert_eq!(
        ui.attr("amount", "data-error"),
        Some("This record is locked")
    );
    assert!(
        matches!(ui.tree.text_content(ui.node("weight-error")), Some(fret_core::text::TextContent::Plain(text)) if text == "This record is locked")
    );
}

#[test]
fn enter_confirms_the_field_before_the_form_can_submit() {
    let source = LEDGER.replace("required: true", "required: false");
    let mut ui = Harness::new(&source, "LedgerPage");
    ui.focus("weight-editor");
    let editor = ui.node("weight-editor");
    assert!(ui.tree.set_text_selection_utf16(editor, [0, 2]));
    assert!(ui.dispatch(InputEvent::TextCommit("42".into())).consumed);
    assert_eq!(
        ui.control("weight").draft_phase(),
        Some(DraftPhase::Editing)
    );
    assert!(ui.activate("archive-pad").is_none());
    ui.key(KeyCode::Enter);
    let actions = ui
        .store
        .publish_frame(&mut ui.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let [
        UiAction::SetPath {
            phase: EditPhase::Begin,
            ..
        },
        commit @ UiAction::SetPath {
            phase: EditPhase::Commit,
            mode: EditMode::Absolute(UiValue::F64(42.0)),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected only the field's write actions, got {actions:?}");
    };
    let key = ui.runtime.edit_key_for_action(commit).unwrap();
    assert!(ui.activate("archive-pad").is_none());
    ui.advance(1, 0);
    assert_eq!(
        ui.control("weight").draft_phase(),
        Some(DraftPhase::AwaitingReceipt)
    );
    ui.key(KeyCode::Enter);
    assert!(ui.activate("archive-pad").is_none());
    assert!(ui.tree.pending_actions().is_empty());
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        key,
        WriteOutcome::Accepted {
            canonical: UiValue::F64(42.0),
            revision: 2
        },
    ));
    assert_eq!(ui.control("weight").accepted_value(), &UiValue::F64(42.0));
    ui.key(KeyCode::Enter);
    assert_eq!(ui.action_count("archive"), 1);

    let source = source.replace("value <=> weight", "default_value: 25");
    let mut ui = Harness::new(&source, "LedgerPage");
    ui.focus("weight-editor");
    let editor = ui.node("weight-editor");
    assert!(ui.tree.set_text_selection_utf16(editor, [0, 2]));
    assert!(ui.dispatch(InputEvent::TextCommit("42".into())).consumed);
    ui.key(KeyCode::Enter);
    assert_eq!(ui.control("weight").accepted_value(), &UiValue::F64(42.0));
    assert_eq!(ui.action_count("archive"), 0);
}

#[test]
fn enter_reaches_the_form_only_when_core_routes_a_ui_default() {
    let mut ui = Harness::new(
        &LEDGER.replace("required: true", "required: false"),
        "LedgerPage",
    );
    ui.focus("origin-editor");
    let editor = ui.node("origin-editor");
    let enter = || InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
        repeat: false,
    };
    assert!(
        ui.tree
            .set_active_stack_scope(editor, Some(InputRoutePolicy::EngineOnly))
            .is_some()
    );
    let response = ui.dispatch(enter());
    assert_eq!(response.verdict, InputRoutingVerdict::PassToEngine);
    assert!(!response.consumed);
    assert_eq!(ui.action_count("archive"), 0);

    ui.tree.set_active_stack_scope(editor, None);
    ui.dispatch(InputEvent::WindowFocus(false));
    let response = ui.dispatch(enter());
    assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
    assert_eq!(ui.action_count("archive"), 0);

    ui.dispatch(InputEvent::WindowFocus(true));
    ui.focus("origin-editor");
    assert_eq!(
        ui.dispatch(enter()).verdict,
        InputRoutingVerdict::ControlDefault
    );
    assert_eq!(ui.action_count("archive"), 1);
}

#[test]
fn invalid_part_cardinality_rejects_the_replacement_skin_without_detaching_live_parts() {
    let mut ui = Harness::new(LEDGER, "LedgerPage");
    ui.focus("origin-editor");
    let editor = ui.node("origin-editor");
    let source = LEDGER.replace(
        r#"text_input(key: "origin-editor", h: 34px, w: 240px) @wire(headless::Field::Input) as export part input"#,
        r#"text_input(key: "origin-editor", h: 34px, w: 240px) as export part decoration"#,
    );
    let error = parse_blueprint(&source).unwrap_err();
    assert!(error.message.starts_with("E205:"), "{error}");
    let error = error.control_attachment().unwrap();
    assert_eq!(error.tag, "field");
    assert_eq!(error.part, "input");
    assert!(matches!(
        error.kind,
        ControlAttachErrorKind::Missing {
            minimum: 1,
            actual: 0
        }
    ));
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(ui.node("origin-editor"), editor);

    let source = LEDGER.replace(
        r#"text("Origin", key: "origin-label") @wire(headless::Field::Label) as export part label"#,
        r#"text("Duplicate") @wire(headless::Field::Label) as export part label
                            text("Origin", key: "origin-label") @wire(headless::Field::Label) as export part label"#,
    );
    let error = parse_blueprint(&source).unwrap_err();
    assert!(
        error
            .message
            .contains("E205: invalid @wire cardinality for Field::Label (2..2)")
    );
    let error = error.control_attachment().unwrap();
    assert_eq!(error.tag, "field");
    assert_eq!(error.part, "label");
    assert!(matches!(
        error.kind,
        ControlAttachErrorKind::Duplicate {
            maximum: 1,
            actual: 2
        }
    ));
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(ui.node("origin-editor"), editor);
}

#[test]
fn toolbar_discovers_button_triggers_and_resolves_wrapped_items() {
    for (prefix, item) in [
        ("", ""),
        ("", " @wire(headless::Toolbar::Item) as part item"),
        ("row @wire(headless::Toolbar::Item) as part item { ", " }"),
    ] {
        let source = format!(
            r#"@fret(1)
action chosen() = "chosen"
component Button(name: String, ...root: Props<Layout, Paint, A11y>) wraps headless::Button {{
    col(...root) {{
        row(key: name, w: 60px, h: 30px, a11y_label: name) @wire(headless::Button::Trigger) as part trigger {{ on press => emit chosen() }}
    }}
}}
export component Main() {{
    col {{
        button(key: "before", value: "Before")
        toolbar(key: "tools") {{ row {{
            {prefix}Button(name: "one"){item}
            {prefix}Button(name: "two"){item}
        }} }}
        button(key: "after", value: "After")
    }}
}}"#
        );
        let mut ui = Harness::new(&source, "Main");
        ui.focus("before");
        ui.key(KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(ui.node("one")));
        ui.key(KeyCode::Enter);
        assert_eq!(ui.action_count("chosen"), 1);
        ui.key(KeyCode::Arrow(NavDirection::Right));
        assert_eq!(ui.tree.focused(), Some(ui.node("two")));
        ui.tap_space();
        assert_eq!(ui.action_count("chosen"), 1);
        ui.key(KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(ui.node("after")));
    }
}

#[test]
fn link_button_activates_only_on_enter() {
    let mut ui = Harness::new(
        r#"@fret(1)
action follow() = "follow"
component Link() wraps headless::Button {
    row(key:"link", w:100px, h:30px, role:.link, a11y_label:"Docs") @wire(headless::Button::Trigger) as part trigger { on press => emit follow() }
}
export component Main() {
    scroll_view(key:"port",w:120px,h:60px,axis:.y) {
        col {
            Link()
            row(h:240px)
        }
    }
}"#,
        "Main",
    );
    ui.focus("link");
    assert_eq!(ui.semantics("link").role, SemanticsRole::Link);
    ui.tap_space();
    assert_eq!(ui.action_count("follow"), 0);
    assert!(ui.tree.scroll_offset(ui.node("port"))[1] > 0.0);
    ui.key(KeyCode::Enter);
    assert_eq!(ui.action_count("follow"), 1);
}

#[test]
fn toolbar_discovery_preserves_pointer_and_accessibility_only_modes() {
    use fret_core::FocusMode;
    let mut ui = Harness::new(
        r#"@fret(1)
export component Main() {
    col {
        button(key:"before", value:"Before")
        toolbar {
            row(key:"click", focus_mode:.click, w:30px, h:30px)
            row(key:"access", focus_mode:.accessibility, w:30px, h:30px)
            button(key:"go", value:"Go")
        }
    }
}"#,
        "Main",
    );
    assert_eq!(ui.tree.focus_mode(ui.node("click")), FocusMode::Click);
    assert_eq!(
        ui.tree.focus_mode(ui.node("access")),
        FocusMode::Accessibility
    );
    ui.focus("before");
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("go")));
}

#[test]
fn toggle_group_keeps_the_scalar_selection_when_multiple_turns_on() {
    let source = r#"@fret(1)
extern selected: String
extern many: Bool
action update(List<String>) = "update"
component Marks() wraps headless::ToggleGroup {
    event change(List<String>)
    toggle_group(key: "marks", multiple: many, value: selected, allow_empty: true) {
        text("A", key: "first", item_key: "a") @wire(headless::ToggleGroup::Item) as export part item
        text("B", key: "second", item_key: "b") @wire(headless::ToggleGroup::Item) as export part item
    }
}
export component Main() { Marks { on change(value) => emit update(value) } }
"#;
    for (target, expected) in [("second", list(&["a", "b"])), ("first", list(&[]))] {
        let mut ui = Harness::with_externs(
            source,
            "Main",
            [("selected", "a".into()), ("many", false.into())],
        );
        assert!(
            ui.semantics("first")
                .flags
                .contains(SemanticsFlags::CHECKED)
        );
        ui.set("many", true.into());
        assert!(
            ui.semantics("first")
                .flags
                .contains(SemanticsFlags::CHECKED)
        );
        assert!(
            !ui.semantics("second")
                .flags
                .contains(SemanticsFlags::CHECKED)
        );
        let key = ui.activate(target).unwrap();
        let batch = ui
            .store
            .publish_frame(&mut ui.tree, [&mut ui.mount])
            .unwrap();
        let [request] = batch.actions.as_slice() else {
            panic!("{:?}", batch.actions)
        };
        assert_eq!(ui.runtime.edit_key_for_action(&request.action), Some(key));
        assert!(
            matches!(&request.action, UiAction::Trigger { payload: Some(value), .. } if value == &expected),
            "{request:?}"
        );
        assert_eq!(ui.control("marks").accepted_value().as_str(), Some("a"));
    }
}
