use super::*;

const NUMBER: &str = r#"
@fret(1)
action inspect_scale() = "inspect_scale"
extern calibration: Number?
extern reading: Number
extern lower: Number
export component Orrery() {
    scroll_view &case(key: "case", axis: .y, w: 320px, h: 180px) {
        col &panel(h: 480px, w: 300px) {
            drag_number &caliper(
                key: "caliper",
                @VALUE@,
                @LIMITS@,
                drag_speed: 1,
                step: 2,
                snap_step: 5,
                w: 280px,
                h: 44px,
            ) {
                row &bracket(w: 280px, h: 44px) {
                    text_input &dial(
                        key: "dial",
                        w: 100px,
                        h: 40px,
                        a11y_label: "Caliper reading",
                    ) @wire(headless::DragNumber::Input) as export part input
                    row &knurl(key: "knurl", w: 72px, h: 40px) @wire(headless::DragNumber::Handle) as export part handle {
                        on context_menu => emit inspect_scale()
                    }
                }
            }
        }
    }
}
"#;

const BOUNDS: &str = "min: 0, max: 300, soft_min: 10, soft_max: 80";

fn number_source(value: &str, limits: &str) -> String {
    NUMBER.replace("@VALUE@", value).replace("@LIMITS@", limits)
}

#[test]
fn number_scrub_respects_soft_bounds_and_text_arithmetic_uses_hard_bounds() {
    let mut ui = Surface::new(&number_source("default_value: 20", BOUNDS), &[]);
    let start = ui.center("knurl");
    let end = [start[0] + 100.0, start[1]];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.motion(start, end));
    assert_eq!(ui.state("caliper").draft_value(), Some(&UiValue::F64(80.0)));
    assert!(ui.pointer(PointerButton::Primary, end, false));
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(80.0));
    ui.type_number("128*2");
    assert!(ui.key(KeyCode::Enter, Modifiers::default()));
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(256.0));
    ui.type_number("(2e2+1.5e2) / +1");
    assert!(ui.key(KeyCode::Enter, Modifiers::default()));
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(300.0));
    ui.type_number("12/0");
    let _ = ui.key(KeyCode::Enter, Modifiers::default());
    assert!(
        ui.tree
            .pseudo_state(ui.node("dial"))
            .contains(PseudoState::INVALID)
    );
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(300.0));
}

#[test]
fn number_modified_scrub_and_secondary_cancel_preserve_the_context_menu_contract() {
    let source = number_source("value <=> calibration", BOUNDS);
    let mut ui = Surface::new(&source, &[("calibration", UiValue::F64(20.0))]);
    let start = ui.center("knurl");
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.state("caliper").edit_key().is_none());
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    let _ = ui.key(KeyCode::Modifier, shift);
    let fine = [start[0] + 24.0, start[1]];
    assert!(ui.motion(start, fine));
    let key = ui.state("caliper").edit_key().unwrap();
    near(
        ui.state("caliper").draft_value().unwrap().as_f64().unwrap(),
        22.4,
    );
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    let _ = ui.key(KeyCode::Modifier, ctrl);
    let snapped = [fine[0] + 4.0, fine[1]];
    assert!(ui.motion(fine, snapped));
    assert_eq!(ui.state("caliper").draft_value(), Some(&UiValue::F64(25.0)));
    let actions = ui.actions();
    assert!(
        matches!(actions.as_slice(), [
        UiAction::SetPath { phase: EditPhase::Begin, tx: begin, mode: EditMode::RelativeDelta(0.0), .. },
        UiAction::SetPath { phase: EditPhase::Live, tx: fine, .. },
        UiAction::SetPath { phase: EditPhase::Live, tx: snapped, mode: EditMode::RelativeDelta(5.0), .. },
    ] if begin.0 == key.tx() && [fine, snapped].into_iter().all(|tx| tx == begin)),
        "{actions:?}"
    );
    assert!(ui.pointer(PointerButton::Secondary, snapped, true));
    let _ = ui.pointer(PointerButton::Secondary, snapped, false);
    let _ = ui.pointer(PointerButton::Primary, snapped, false);
    let actions = ui.actions();
    assert!(
        matches!(actions.as_slice(), [UiAction::SetPath { phase: EditPhase::Cancel, tx, reason: fret_core::ChangeReason::Programmatic, .. }] if tx.0 == key.tx()),
        "{actions:?}"
    );
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(20.0));
    let _ = ui.pointer(PointerButton::Secondary, start, true);
    let _ = ui.pointer(PointerButton::Secondary, start, false);
    let actions = ui.actions();
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { .. }]),
        "{actions:?}"
    );
}

#[test]
fn number_release_cancels_when_the_domain_becomes_invalid() {
    let source = number_source(
        "value <=> calibration",
        "min: lower, max: 300, log_scale: true",
    );
    let mut ui = Surface::new(
        &source,
        &[
            ("calibration", UiValue::F64(20.0)),
            ("lower", UiValue::F64(1.0)),
        ],
    );
    let start = ui.center("knurl");
    assert!(ui.pointer(PointerButton::Primary, start, true));
    let end = [start[0] + 12.0, start[1]];
    assert!(ui.motion(start, end));
    let key = ui.state("caliper").edit_key().unwrap();
    let _ = ui.actions();
    let lower = ui.store.path("lower");
    assert!(ui.store.set(lower, UiValue::F64(0.0)));
    ui.runtime
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    assert_eq!(ui.state("caliper").edit_key(), Some(key));
    assert!(ui.pointer(PointerButton::Primary, end, false));
    assert_eq!(ui.state("caliper").edit_key(), None);
    assert!(
        matches!(ui.actions().as_slice(), [UiAction::SetPath { phase: EditPhase::Cancel, tx, .. }] if tx.0 == key.tx())
    );
}

#[test]
fn split_dispatch_preserves_a_number_grab_when_a_second_mouse_releases() {
    let mut ui = Surface::new(&number_source("default_value: 20", BOUNDS), &[]);
    let root = ui.mount.root();
    let handle = ui.node("knurl");
    let start = ui.center("knurl");
    let end = [start[0] + 18.0, start[1]];
    let owner = InputDeviceId(17);
    let other = InputDeviceId::DEFAULT;
    let pointer = PointerId::Mouse;
    let owner_press = PointerSequenceKey {
        device: owner,
        pointer,
        button: PointerButton::Primary,
        sequence: PhysicalSequenceId(2),
    };
    let split = |ui: &mut Surface, press: Option<PointerSequenceKey>, event: InputEvent| {
        let device = press.map_or(other, |press| press.device);
        let before =
            ui.runtime
                .capture_input_for_device(&ui.tree, &event, InputOrigin::Real, device);
        let mut response = ui.runtime.dispatch_core_input_for_pointer(
            &mut ui.tree,
            &ui.store,
            root,
            event.clone().into(),
            Default::default(),
            (Some(other), press),
        );
        ui.runtime.route_input(
            &mut ui.tree,
            &mut ui.store,
            root,
            &event,
            before,
            &mut response,
        );
        response
    };
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    split(&mut ui, Some(owner_press), down.at(pointer, start));
    let response = split(
        &mut ui,
        Some(owner_press),
        PointerPhase::Move([18.0, 0.0]).at(pointer, end),
    );
    assert_eq!(response.verdict, InputRoutingVerdict::Capture);
    assert_eq!(response.pointer_lock, Some(true));
    assert_eq!(
        ui.tree
            .pointer_capture_for_device(owner, pointer)
            .unwrap()
            .target,
        handle,
    );
    let edit = ui.state("caliper").edit_key().unwrap();
    assert_eq!(ui.state("caliper").draft_value(), Some(&38.0.into()));

    let blank = [280.0, 100.0];
    ui.runtime.dispatch_for_pointer(
        &mut ui.tree,
        &mut ui.store,
        root,
        down.at(pointer, blank),
        Default::default(),
        (Some(other), None),
    );
    assert!(ui.tree.pointer_capture_for_device(other, pointer).is_some());
    let foreign_release = split(&mut ui, None, up.at(pointer, blank));
    assert_eq!(foreign_release.pointer_lock, None);
    assert!(ui.tree.pointer_capture_for_device(other, pointer).is_none());
    assert_eq!(ui.state("caliper").edit_key(), Some(edit));
    assert!(ui.tree.pointer_capture_for_device(owner, pointer).is_some());

    let stale = PointerSequenceKey {
        sequence: PhysicalSequenceId(1),
        ..owner_press
    };
    assert!(split(&mut ui, Some(stale), up.at(pointer, end)).suppressed);
    assert_eq!(ui.state("caliper").edit_key(), Some(edit));

    let response = split(&mut ui, Some(owner_press), up.at(pointer, end));
    assert_eq!(response.pointer_lock, Some(false));
    assert_eq!(ui.state("caliper").edit_key(), None);
    assert_eq!(ui.state("caliper").accepted_value(), &38.0.into());
    assert!(ui.tree.pointer_capture_for_device(owner, pointer).is_none());
}

#[test]
fn number_wheel_guard_preserves_scroll_even_with_focus_and_modifiers() {
    let mut ui = Surface::new(&number_source("default_value: 20", BOUNDS), &[]);
    let scroller = ui.node("case");
    let point = ui.center("knurl");
    assert!(ui.dispatch(InputEvent::TrackpadScroll {
        id: PointerId::Mouse,
        point,
        delta: [0.0, 10.0],
        modifiers: Modifiers::default(),
        phase: ScrollPhase::Started
    }));
    assert!(ui.dispatch(InputEvent::TrackpadScroll {
        id: PointerId::Mouse,
        point,
        delta: [0.0, 15.0],
        modifiers: Modifiers::default(),
        phase: ScrollPhase::Moved
    }));
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::I64(20));
    assert!(ui.tree.scroll_offset(scroller)[1] > 0.0);
    let _ = ui.dispatch(InputEvent::TrackpadScroll {
        id: PointerId::Mouse,
        point,
        delta: [0.0; 2],
        modifiers: Modifiers::default(),
        phase: ScrollPhase::Cancelled,
    });
    ui.focus("dial");
    for modifiers in [
        Modifiers::default(),
        Modifiers {
            shift: true,
            ..Default::default()
        },
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
        Modifiers {
            meta: true,
            ..Default::default()
        },
    ] {
        let _ = ui.tree.set_scroll_offset(scroller, [0.0; 2]);
        let point = ui.center("knurl");
        let consumed = ui.dispatch(InputEvent::Wheel {
            id: PointerId::Mouse,
            point,
            delta: [0.0, 20.0],
            modifiers,
        });
        assert_eq!(ui.state("caliper").accepted_value(), &UiValue::I64(20));
        if modifiers == Modifiers::default() {
            assert!(consumed);
            assert!(ui.tree.scroll_offset(scroller)[1] > 0.0);
        }
    }
}

#[test]
fn number_wheel_respects_a_latched_scroll_and_wheel_capture() {
    let source = number_source("default_value: 20, wheel_adjust: true", BOUNDS);
    let mut ui = Surface::new(&source, &[]);
    let scroller = ui.node("case");
    let modifiers = Modifiers::default();
    let pointer = PointerId::Mouse;
    let scroll = |phase, point, delta| {
        PointerPhase::TrackpadScroll([0.0, delta], modifiers, phase).at(pointer, point)
    };
    assert!(ui.dispatch(scroll(ScrollPhase::Started, [280.0, 100.0], 8.0)));
    let first = ui.tree.scroll_offset(scroller)[1];
    assert!(first > 0.0);
    assert!(ui.dispatch(scroll(ScrollPhase::Moved, ui.center("knurl"), 10.0)));
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::I64(20));
    assert!(ui.tree.scroll_offset(scroller)[1] > first);
    ui.dispatch(scroll(ScrollPhase::Cancelled, [280.0, 100.0], 0.0));

    let _ = ui.tree.set_scroll_offset(scroller, [0.0; 2]);
    ui.tree.set_capture_rules(
        scroller,
        &[CaptureRule {
            events: CaptureIntercept::WHEEL,
            action: None,
            stop: true,
        }],
    );
    let event = PointerPhase::Wheel([0.0, -20.0], modifiers).at(pointer, ui.center("knurl"));
    let response = ui.runtime.dispatch(
        &mut ui.tree,
        &mut ui.store,
        ui.mount.root(),
        event,
        Default::default(),
    );
    assert_eq!(response.verdict, InputRoutingVerdict::Capture);
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::I64(20));
    assert_eq!(ui.tree.scroll_offset(scroller), [0.0; 2]);
}

#[test]
fn native_number_wheel_keeps_its_physical_source_until_cancel() {
    let source = number_source(
        "default_value: 20, wheel_adjust: true, wheel_focus_required: false",
        BOUNDS,
    );
    let mut ui = Surface::new(&source, &[]);
    let surface = ui.mount.root();
    let scroller = ui.node("case");
    let knurl = ui.center("knurl");
    let blank = [280.0, 100.0];
    let modifiers = Modifiers::default();
    let mut time_ns = 0;
    let mut scroll = |ui: &mut Surface, device, phase, point, delta| {
        time_ns += 1_000_000;
        let pointer = PointerId::Mouse;
        let delta = [0.0, delta];
        let event = PointerPhase::TrackpadScroll(delta, modifiers, phase).at(pointer, point);
        let before = ui.runtime.capture_input(&ui.tree, &event);
        let mut response = ui.tree.dispatch_scroll_sample_with(
            surface,
            ScrollSample {
                source: ScrollSourceId {
                    device,
                    pointer,
                    sequence: PhysicalSequenceId(1),
                },
                phase,
                delta,
                point,
                time_ns,
            },
            modifiers,
            Default::default(),
            |tree, event| {
                ui.runtime.pre_dispatch(
                    tree,
                    &mut ui.store,
                    surface,
                    event,
                    Default::default(),
                    before,
                )
            },
        );
        ui.runtime.route_host_input(
            &mut ui.tree,
            &mut ui.store,
            surface,
            &event,
            before,
            &mut response,
        );
        response
    };
    let owner = InputDeviceId(17);
    let other = InputDeviceId(23);
    assert!(scroll(&mut ui, owner, ScrollPhase::Started, knurl, 8.0).consumed);
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(18.0));
    assert_eq!(ui.tree.scroll_offset(scroller), [0.0; 2]);

    assert!(scroll(&mut ui, other, ScrollPhase::Started, blank, 8.0).consumed);
    let offset = ui.tree.scroll_offset(scroller);
    assert!(offset[1] > 0.0);
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(18.0));

    assert!(scroll(&mut ui, owner, ScrollPhase::Moved, blank, 8.0).consumed);
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(16.0));
    assert_eq!(ui.tree.scroll_offset(scroller), offset);

    scroll(&mut ui, owner, ScrollPhase::Cancelled, blank, 0.0);
    scroll(&mut ui, owner, ScrollPhase::Moved, knurl, 8.0);
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(16.0));
}

#[test]
fn window_blur_cancels_an_attached_numeric_scrub_before_release() {
    let mut ui = Surface::new(
        &number_source("value <=> reading", BOUNDS)
            .replace("extern reading: Number", "extern reading: Int"),
        &[("reading", 20.into())],
    );
    let start = ui.center("knurl");
    let end = [start[0] + 18.0, start[1]];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.motion(start, end));
    assert!(ui.state("caliper").edit_key().is_some());
    let _ = ui.actions();

    ui.dispatch(InputEvent::WindowFocus(false));
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert!(ui.state("caliper").edit_key().is_none());
    ui.pointer(PointerButton::Primary, end, false);
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::I64(20));
    assert!(matches!(
        ui.actions().as_slice(),
        [UiAction::SetPath {
            phase: EditPhase::Cancel,
            ..
        }]
    ));
}

#[test]
fn rotated_number_uses_local_scrub_travel_and_holds_semantic_ownership() {
    let source = number_source("default_value: 20", BOUNDS).replace(
        "row &knurl(",
        "row(key: \"more\", w: 24px, h: 40px) @wire(headless::DragNumber::Increase) as export part increase\n                    row &knurl(",
    );
    let mut ui = Surface::new(&source, &[]);
    let handle = ui.node("knurl");
    ui.tree
        .node_mut(handle)
        .unwrap()
        .set_transform(Transform2d {
            rotation: std::f32::consts::FRAC_PI_2,
            ..Default::default()
        })
        .unwrap();
    ui.layout();
    let start = ui.center("knurl");
    let first = [start[0], start[1] + 12.0];
    let last = [start[0], start[1] + 19.0];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.motion(start, first));
    near(
        ui.state("caliper").displayed_value().as_f64().unwrap(),
        32.0,
    );
    let key = ui.state("caliper").edit_key().unwrap();
    assert!(!ui.semantic("dial", SemanticsActions::SET_VALUE, Some(200.0)));
    assert!(!ui.semantic("more", SemanticsActions::ACTIVATE, None));
    assert_eq!(ui.state("caliper").edit_key(), Some(key));
    assert!(ui.motion(first, last));
    assert!(ui.pointer(PointerButton::Primary, last, false));
    near(ui.state("caliper").accepted_value().as_f64().unwrap(), 39.0);
}

#[test]
fn number_navigation_steps_and_another_seats_blur_keeps_the_primary_draft() {
    let gamepad = |seat, direction| InputEvent::Navigate {
        seat,
        direction,
        device: ActiveInputDevice::Gamepad,
    };
    let mut ui = Surface::new(&number_source("default_value: 20", BOUNDS), &[]);
    ui.focus("dial");
    assert!(ui.dispatch(gamepad(SeatId::PRIMARY, NavDirection::Up)));
    near(ui.state("caliper").accepted_value().as_f64().unwrap(), 22.0);
    assert!(ui.dispatch(gamepad(SeatId::PRIMARY, NavDirection::Down)));
    near(ui.state("caliper").accepted_value().as_f64().unwrap(), 20.0);

    let source = number_source("value <=> reading", BOUNDS)
        .replace(
            "@wire(headless::DragNumber::Input) as export part input",
            "@wire(headless::DragNumber::Input) as export part input @focus(right: &peer)",
        )
        .replace(
            "row &knurl(",
            "text_input &peer(key: \"peer\", w: 30px, h: 40px)\n                    row &knurl(",
        );
    let mut ui = Surface::new(&source, &[("reading", UiValue::F64(20.0))]);
    ui.type_number("49");
    let key = ui.state("caliper").edit_key().unwrap();
    let seat = SeatId(1);
    let dial = ui.node("dial");
    assert!(ui.tree.set_focus_for_seat(ui.mount.root(), seat, dial));
    assert!(ui.dispatch(gamepad(seat, NavDirection::Right)));
    assert_eq!(ui.tree.focused_for_seat(seat), Some(ui.node("peer")));
    assert_eq!(ui.tree.focused(), Some(dial));
    assert_eq!(ui.state("caliper").edit_key(), Some(key));
    assert_eq!(
        ui.state("caliper").draft_phase(),
        Some(fret_base::DraftPhase::Editing)
    );
    assert!(ui.actions().iter().all(|action| !matches!(
        action,
        UiAction::SetPath {
            phase: EditPhase::Commit,
            ..
        }
    )));
    assert!(ui.key(KeyCode::Enter, Modifiers::default()));
    assert!(
        matches!(ui.actions().as_slice(), [UiAction::SetPath { phase: EditPhase::Commit, mode: EditMode::Absolute(UiValue::F64(49.0)), tx, .. }] if tx.0 == key.tx())
    );
}

#[test]
fn rejected_number_scrub_restarts_from_the_accepted_value() {
    let mut ui = Surface::new(
        &number_source("value <=> reading", BOUNDS),
        &[("reading", UiValue::F64(20.0))],
    );
    let id = ui.runtime.control(ui.node("caliper")).unwrap();
    assert!(ui.runtime.set_number_format(
        &mut ui.tree,
        id,
        fret_base::NumberFormatOptions::new(fret_base::NumberSyntax::DE_DE)
    ));
    let point = ui.center("knurl");
    for travel in [20.0, 10.0] {
        let end = [point[0] + travel, point[1]];
        assert!(ui.pointer(PointerButton::Primary, point, true));
        assert!(ui.motion(point, end));
        near(
            ui.state("caliper").displayed_value().as_f64().unwrap(),
            20.0 + f64::from(travel),
        );
        assert!(ui.pointer(PointerButton::Primary, end, false));
        let key = ui.state("caliper").edit_key().unwrap();
        assert!(
            matches!(ui.actions().last(), Some(UiAction::SetPath { phase: EditPhase::Commit, mode: EditMode::RelativeDelta(delta), tx, .. }) if *delta == f64::from(travel) && tx.0 == key.tx())
        );
        if travel == 20.0 {
            assert!(ui.runtime.acknowledge_write(
                &mut ui.tree,
                &mut ui.store,
                key,
                WriteOutcome::Rejected(WriteRejection {
                    code: "denied".into(),
                    message: "Reading is locked".into()
                }),
            ));
            assert_eq!(ui.state("caliper").draft_value(), Some(&UiValue::F64(40.0)));
            assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(20.0));
        }
    }
}

#[test]
fn number_wheel_can_be_explicitly_enabled_without_a_modifier() {
    let mut ui = Surface::new(
        &number_source(
            "default_value: 20, wheel_adjust: true, wheel_focus_required: false",
            BOUNDS,
        ),
        &[],
    );
    let point = ui.center("knurl");
    assert!(ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [0.0, -20.0],
        modifiers: Modifiers::default(),
    }));
    near(ui.state("caliper").accepted_value().as_f64().unwrap(), 22.0);
    assert_eq!(ui.tree.scroll_offset(ui.node("case")), [0.0; 2]);
}

#[test]
fn number_wheel_focus_gate_preserves_outer_scroll_until_editor_focus() {
    let mut ui = Surface::new(
        &number_source("default_value: 20, wheel_adjust: true", BOUNDS),
        &[],
    );
    let scroller = ui.node("case");
    let before = ui.state("caliper").accepted_value().clone();
    let point = ui.center("knurl");
    assert!(ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [0.0, 8.0],
        modifiers: Modifiers::default(),
    }));
    assert_eq!(ui.state("caliper").accepted_value(), &before);
    assert!(ui.tree.scroll_offset(scroller)[1] > 0.0);

    ui.focus("dial");
    let point = ui.center("knurl");
    ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [0.0, -20.0],
        modifiers: Modifiers {
            ctrl: true,
            ..Default::default()
        },
    });
    assert_eq!(ui.state("caliper").accepted_value(), &before);
    assert!(ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [0.0, -20.0],
        modifiers: Modifiers::default(),
    }));
    assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(22.0));
}

#[test]
fn number_logarithmic_scrub_is_multiplicative_and_requires_positive_bounds() {
    let mut ui = Surface::new(
        &number_source("default_value: 10", "min: 1, max: 100, log_scale: true"),
        &[],
    );
    let start = ui.center("knurl");
    let end = [start[0] + 24.75, start[1]];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.motion(start, end));
    near(
        ui.state("caliper").draft_value().unwrap().as_f64().unwrap(),
        10.0 * 100_f64.powf(0.25),
    );
    assert!(ui.pointer(PointerButton::Primary, end, false));
    ui.type_number("0");
    let _ = ui.key(KeyCode::Enter, Modifiers::default());
    assert!(
        ui.tree
            .pseudo_state(ui.node("dial"))
            .contains(PseudoState::INVALID)
    );

    for min in [-10, 0] {
        let mut ui = Surface::new(
            &number_source(
                "default_value: 10",
                &format!("min: {min}, max: 100, log_scale: true"),
            ),
            &[],
        );
        let editor = ui.node("dial");
        assert!(ui.tree.pseudo_state(editor).contains(PseudoState::INVALID));
        let semantics = ui.tree.semantic_node(editor).unwrap();
        assert!(semantics.numeric.is_none());
        assert!(!semantics.actions.contains(SemanticsActions::INCREMENT));
        assert!(!ui.semantic("dial", SemanticsActions::SET_VALUE, Some(50.0)));
        let start = ui.center("knurl");
        let _ = ui.pointer(PointerButton::Primary, start, true);
        assert!(ui.state("caliper").draft_value().is_none());
    }
}

#[test]
fn mixed_number_scrub_applies_one_delta_to_each_selected_baseline() {
    let source = number_source("value <=> calibration", BOUNDS);
    let mut ui = Surface::new(&source, &[("calibration", UiValue::Null)]);
    let start = ui.center("knurl");
    let end = [start[0] + 12.0, start[1]];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    assert!(ui.motion(start, end));
    assert!(ui.pointer(PointerButton::Primary, end, false));
    let actions = ui.actions();
    let [
        UiAction::SetPath {
            phase: EditPhase::Begin,
            tx: begin,
            ..
        },
        UiAction::SetPath {
            phase: EditPhase::Live,
            tx: live,
            mode: live_mode,
            ..
        },
        UiAction::SetPath {
            phase: EditPhase::Commit,
            tx: commit,
            mode,
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected one edit transaction, got {actions:?}");
    };
    assert_eq!(begin, commit);
    assert_eq!(live, commit);
    assert_eq!(live_mode, mode);
    assert_eq!(mode, &EditMode::RelativeDelta(12.0));
    assert_eq!(mode.apply_to(&UiValue::F64(25.0)), Some(UiValue::F64(37.0)));
    assert_eq!(mode.apply_to(&UiValue::F64(62.0)), Some(UiValue::F64(74.0)));
}

#[test]
fn number_scrub_can_use_an_absolute_host_transaction() {
    let source = number_source("value <=> calibration, relative: false", BOUNDS);
    let mut ui = Surface::new(&source, &[("calibration", UiValue::F64(20.0))]);
    let from = ui.center("knurl");
    let to = [from[0] + 12.0, from[1]];
    assert!(ui.pointer(PointerButton::Primary, from, true));
    assert!(ui.motion(from, to));
    assert!(ui.pointer(PointerButton::Primary, to, false));
    let actions = ui.actions();
    assert!(
        matches!(actions.as_slice(), [
        UiAction::SetPath { phase: EditPhase::Begin, tx: begin, mode: EditMode::Absolute(UiValue::F64(20.0)), .. },
        UiAction::SetPath { phase: EditPhase::Live, tx: live, mode: EditMode::Absolute(UiValue::F64(32.0)), .. },
        UiAction::SetPath { phase: EditPhase::Commit, tx: commit, mode: EditMode::Absolute(UiValue::F64(32.0)), .. },
    ] if begin == live && live == commit),
        "{actions:?}"
    );
}

#[test]
fn number_syntax_localizes_editor_arithmetic_and_partial_drafts() {
    use fret_base::{NumberFormatOptions, NumberParseStatus as P, NumberSyntax as S};
    for (syntax, input, expected) in [
        (S::EN_US, "1,234.50", 1234.5),
        (S::DE_DE, "1,25", 1.25),
        (S::FR_FR, "1 234,50", 1234.5),
        (S::AR_EG, "١٢٫٥", 12.5),
    ] {
        assert_eq!(syntax.parse(input, 0.0, 1500.0), P::Valid(expected));
        assert_eq!(syntax.parse(input, 0.0, 1.0), P::OutOfRange);
        let mut ui = Surface::new(
            &number_source("default_value: 20", "min: 0, max: 1500"),
            &[],
        );
        let id = ui.runtime.control(ui.node("caliper")).unwrap();
        assert!(ui.runtime.set_number_format(
            &mut ui.tree,
            id,
            NumberFormatOptions::new(syntax).with_grouping(true)
        ));
        ui.type_number(input);
        ui.key(KeyCode::Enter, Modifiers::default());
        assert_eq!(
            ui.state("caliper").accepted_value(),
            &UiValue::F64(expected)
        );
        if syntax == S::DE_DE {
            assert_eq!(syntax.parse("12.34,50", 0.0, 2000.0), P::Invalid);
            for invalid in ["e", "1e--", "1,,", "1e2e", "1+2,"] {
                assert_eq!(syntax.parse(invalid, 0.0, 2000.0), P::Invalid);
            }
            for draft in ["-", "1,", "1e-"] {
                assert_eq!(syntax.parse(draft, 0.0, 2000.0), P::Partial);
                ui.type_number(draft);
                assert_eq!(ui.state("caliper").draft_text(), Some(draft));
                assert!(ui.state("caliper").issue().is_none());
            }
            for (input, value) in [("+=1,5", 2.75), ("=2,5*4", 10.0)] {
                ui.type_number(input);
                ui.key(KeyCode::Enter, Modifiers::default());
                assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(value));
            }
        }
    }
}

#[test]
fn locale_changes_apply_after_the_current_numeric_transaction() {
    use fret_base::{NumberFormatOptions as F, NumberSyntax as S};
    for (start, end, decimal) in [(S::EN_US, S::DE_DE, "."), (S::DE_DE, S::EN_US, ",")] {
        for expression in [false, true] {
            let mut ui = Surface::new(
                &number_source("default_value: 20", r#"min: 0, max: 2000, unit: "kg""#),
                &[],
            );
            let id = ui.runtime.control(ui.node("caliper")).unwrap();
            assert!(
                ui.runtime
                    .set_number_format(&mut ui.tree, id, F::new(start))
            );
            ui.type_number("42");
            for partial in [format!("1{decimal} kg"), "1e- kg".into()] {
                ui.type_number(&partial);
                assert!(ui.state("caliper").issue().is_none());
                ui.key(
                    KeyCode::Arrow(fret_core::NavDirection::Up),
                    Modifiers::default(),
                );
                assert_eq!(ui.state("caliper").draft_text(), Some(partial.as_str()));
                assert_eq!(ui.state("caliper").accepted_value(), &UiValue::I64(20));
            }
            let literal = format!("1{decimal}234");
            if !expression {
                ui.type_number(&literal);
            }
            assert!(ui.runtime.set_number_format(&mut ui.tree, id, F::new(end)));
            if expression {
                ui.type_number(&format!("{literal} kg * 2 kg"));
            }
            ui.key(KeyCode::Enter, Modifiers::default());
            assert_eq!(
                ui.state("caliper").accepted_value(),
                &UiValue::F64(if expression { 2.468 } else { 1.234 })
            );
            ui.type_number(&literal);
            ui.key(KeyCode::Enter, Modifiers::default());
            assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(1234.0));
        }
    }
}

#[test]
fn localized_scrub_moves_have_no_warmed_allocations() {
    use fret_base::{NumberFormatOptions as F, NumberSyntax as S};
    for syntax in [S::DE_DE, S::FR_FR, S::AR_EG] {
        let mut ui = Surface::new(
            &number_source("default_value: 20", "min: 0, max: 2000, precision: 2"),
            &[],
        );
        let id = ui.runtime.control(ui.node("caliper")).unwrap();
        assert!(
            ui.runtime
                .set_number_format(&mut ui.tree, id, F::new(syntax).with_grouping(true))
        );
        let start = ui.center("knurl");
        assert!(ui.pointer(PointerButton::Primary, start, true));
        let mut from = start;
        for i in 1..=10 {
            let to = [start[0] + i as f32 * 10.0, start[1]];
            let stats = allocation_counter::measure(|| {
                assert!(ui.motion(from, to));
            });
            if i > 2 {
                assert_eq!(stats.count_total, 0, "{syntax:?} {stats:?}");
            }
            from = to;
        }
        assert!(ui.pointer(PointerButton::Primary, from, false));
        assert_eq!(ui.state("caliper").accepted_value(), &UiValue::F64(120.0));
    }
}

#[test]
fn localized_expression_allows_unit_spaces_and_locale_aliases() {
    use fret_base::{NumberFormatOptions as F, NumberSyntax as S};
    for (syntax, text, expected) in [
        (S::FR_FR, "1 234,5 kg + 2 kg", 1236.5),
        (S::FR_FR, "1 234,5 kg + 2 kg", 1236.5),
        (S::AR_EG, "\u{61c}−١٢٫٥ kg + ٢ kg", -10.5),
        (S::new(',', Some(' '), '0').unwrap(), "1 234,5 + 2", 1236.5),
    ] {
        let mut ui = Surface::new(
            &number_source("default_value: 20", r#"min: -2000, max: 2000, unit: "kg""#),
            &[],
        );
        let id = ui.runtime.control(ui.node("caliper")).unwrap();
        assert!(
            ui.runtime
                .set_number_format(&mut ui.tree, id, F::new(syntax))
        );
        ui.type_number(text);
        ui.key(KeyCode::Enter, Modifiers::default());
        assert_eq!(
            ui.state("caliper").accepted_value(),
            &UiValue::F64(expected)
        );
    }
}

#[test]
fn direct_captured_input_offers_number_wheel_without_pre_dispatch() {
    let mut ui = Surface::new(
        &number_source(
            "default_value: 20, wheel_adjust: true, wheel_focus_required: false",
            BOUNDS,
        ),
        &[],
    );
    let point = ui.center("knurl");
    let event = InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [0.0, -20.0],
        modifiers: Modifiers::default(),
    };
    let root = ui.mount.root();
    let snapshot = ui.runtime.capture_input(&ui.tree, &event);
    let mut response = ui.runtime.dispatch_captured_input(
        &mut ui.tree,
        &ui.store,
        root,
        event.clone().into(),
        Default::default(),
        snapshot,
    );
    ui.runtime.route_host_input_with_context(
        &mut ui.tree,
        &mut ui.store,
        snapshot.context(root, None),
        &event,
        snapshot,
        &mut response,
    );
    near(ui.state("caliper").accepted_value().as_f64().unwrap(), 22.0);
    assert_eq!(ui.tree.scroll_offset(ui.node("case")), [0.0; 2]);
}
