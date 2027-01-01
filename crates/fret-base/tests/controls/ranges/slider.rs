use super::*;

#[test]
fn slider_projects_the_canonical_receipt_before_store_readback() {
    let mut ui = Surface::new(
        &SLIDER.replace("@COLLISION@", "none"),
        &[("channels", values(&[20.0, 50.0, 80.0]))],
    );
    assert!(ui.semantic("peg-a", SemanticsActions::SET_VALUE, Some(30.0)));
    let edit = ui.state("beam").edit_key().unwrap();
    assert_eq!(
        ui.state("beam").displayed_value(),
        &values(&[30.0, 50.0, 80.0])
    );
    let canonical = values(&[25.0, 50.0, 80.0]);
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        edit,
        WriteOutcome::Accepted {
            canonical: canonical.clone(),
            revision: 7
        },
    ));
    ui.runtime.tick(&mut ui.tree, 1);
    ui.runtime
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    assert_eq!(ui.state("beam").displayed_value(), &canonical);
    assert_eq!(
        ui.tree
            .semantic_node(ui.node("peg-a"))
            .unwrap()
            .numeric
            .unwrap()
            .value(),
        25.0
    );
    let _ = ui.runtime.take_delta();
    let channels = ui.store.path("channels");
    assert!(ui.store.set(channels, canonical));
    ui.runtime
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    assert!(ui.runtime.take_delta().ports.is_empty());
    assert_eq!(ui.state("beam").revision(), 7);
}

#[test]
fn slider_collision_modes_keep_the_gap_and_one_host_transaction() {
    for (mode, expected, active) in [
        ("none", [40.0, 50.0, 80.0], "peg-a"),
        ("push", [65.0, 75.0, 85.0], "peg-a"),
        ("swap", [50.0, 65.0, 80.0], "peg-b"),
    ] {
        let initial = values(&[20.0, 50.0, 80.0]);
        let mut ui = Surface::new(
            &SLIDER.replace("@COLLISION@", mode),
            &[("channels", initial.clone())],
        );
        let first = ui
            .tree
            .semantic_node(ui.node("peg-a"))
            .unwrap()
            .numeric
            .unwrap();
        assert_eq!(
            first.max(),
            match mode {
                "none" => 40.0,
                "push" => 80.0,
                _ => 100.0,
            }
        );
        let from = ui.center("peg-a");
        let rail = ui.tree.bounds(ui.node("groove")).unwrap();
        let to = [rail.x + 6.0 + (rail.width - 12.0) * 0.65, from[1]];
        assert!(ui.pointer(PointerButton::Primary, from, true));
        let key = ui.state("beam").edit_key().unwrap();
        assert!(ui.motion(from, to));
        assert_eq!(
            ui.state("beam").draft_value(),
            Some(&values(&expected)),
            "{mode}"
        );
        assert_eq!(ui.state("beam").accepted_value(), &initial);
        assert_eq!(ui.tree.focused(), Some(ui.node("peg-a")));
        assert_eq!(
            ui.tree.pointer_capture(PointerId::Mouse).unwrap().target(),
            ui.node(active)
        );
        assert!(ui.pointer(PointerButton::Primary, to, false));
        assert_eq!(ui.tree.focused(), Some(ui.node("peg-a")));
        let actions = ui.actions();
        assert!(
            matches!(actions.as_slice(), [
            UiAction::SetPath { phase: EditPhase::Begin, tx: begin, .. },
            UiAction::SetPath { phase: EditPhase::Live, tx: live, mode: EditMode::Absolute(preview), .. },
            UiAction::SetPath { phase: EditPhase::Commit, tx: commit, mode: EditMode::Absolute(value), .. },
        ] if begin.0 == key.tx() && live == begin && commit == begin && preview == &values(&expected) && value == &values(&expected)),
            "{mode}: {actions:?}"
        );
        let canonical = values(&expected);
        assert!(
            ui.runtime.acknowledge_write(
                &mut ui.tree,
                &mut ui.store,
                key,
                WriteOutcome::Accepted {
                    canonical: canonical.clone(),
                    revision: 7,
                }
            ),
            "{mode}"
        );
        assert_eq!(ui.state("beam").accepted_value(), &canonical);
        assert_eq!(ui.tree.focused(), Some(ui.node(active)));
    }
}

#[test]
fn slider_collisions_respect_protected_peers_across_input_routes() {
    for mode in ["push", "swap", "none"] {
        for flag in [PseudoState::READ_ONLY, PseudoState::DISABLED] {
            for route in ["pointer", "keyboard", "semantic"] {
                let initial = values(&[20.0, 50.0, 80.0]);
                let mut ui = Surface::new(
                    &SLIDER.replace("@COLLISION@", mode),
                    &[("channels", initial.clone())],
                );
                ui.focus("peg-a");
                let middle = ui.node("peg-b");
                ui.tree.set_pseudo_state(middle, flag, true);
                match route {
                    "pointer" => {
                        let from = ui.center("peg-a");
                        let rail = ui.tree.bounds(ui.node("groove")).unwrap();
                        let to = [rail.x + 6.0 + (rail.width - 12.0) * 0.65, from[1]];
                        assert!(ui.pointer(PointerButton::Primary, from, true));
                        ui.motion(from, to);
                        ui.pointer(PointerButton::Primary, to, false);
                    }
                    "keyboard" => {
                        ui.key(KeyCode::End, Modifiers::default());
                    }
                    _ => {
                        ui.semantic("peg-a", SemanticsActions::SET_VALUE, Some(65.0));
                    }
                }
                let expected = if mode == "swap" {
                    initial
                } else {
                    values(&[40.0, 50.0, 80.0])
                };
                let mut committed = false;
                for action in ui.actions() {
                    if let UiAction::SetPath {
                        phase: phase @ (EditPhase::Live | EditPhase::Commit),
                        mode: EditMode::Absolute(value),
                        ..
                    } = action
                    {
                        assert_eq!(value, expected, "{mode} {route} {flag:?}");
                        committed |= phase == EditPhase::Commit;
                    }
                }
                if mode != "swap" {
                    assert!(committed, "{mode} {route} {flag:?}");
                    let numeric = ui
                        .tree
                        .semantic_node(ui.node("peg-a"))
                        .unwrap()
                        .numeric
                        .unwrap();
                    assert_eq!(numeric.max(), 40.0);
                }
                assert_eq!(ui.tree.focused(), Some(ui.node("peg-a")));
                assert_eq!(
                    ui.tree
                        .semantic_node(middle)
                        .unwrap()
                        .numeric
                        .unwrap()
                        .value(),
                    50.0
                );
            }
        }
    }
}

#[test]
fn slider_release_rechecks_a_peer_locked_after_the_last_motion() {
    let initial = values(&[20.0, 50.0, 80.0]);
    let mut ui = Surface::new(
        &SLIDER.replace("@COLLISION@", "push"),
        &[("channels", initial.clone())],
    );
    let from = ui.center("peg-a");
    let to = ui.center("peg-c");
    assert!(ui.pointer(PointerButton::Primary, from, true));
    assert!(ui.motion(from, to));
    assert_eq!(
        ui.state("beam").draft_value(),
        Some(&values(&[80.0, 90.0, 100.0]))
    );
    ui.tree
        .set_pseudo_state(ui.node("peg-b"), PseudoState::READ_ONLY, true);
    ui.pointer(PointerButton::Primary, to, false);
    assert_eq!(ui.state("beam").displayed_value(), &initial);
    assert!(!ui.actions().iter().any(|action| matches!(
        action,
        UiAction::SetPath {
            phase: EditPhase::Commit,
            ..
        }
    )));
}

#[test]
fn slider_push_stops_a_chain_at_a_protected_endpoint() {
    let mut ui = Surface::new(
        &SLIDER.replace("@COLLISION@", "push"),
        &[("channels", values(&[20.0, 50.0, 80.0]))],
    );
    ui.tree
        .set_pseudo_state(ui.node("peg-a"), PseudoState::READ_ONLY, true);
    assert!(ui.semantic("peg-c", SemanticsActions::SET_VALUE, Some(0.0)));
    assert!(
        ui.actions()
            .iter()
            .any(|action| matches!(action, UiAction::SetPath {
        phase: EditPhase::Commit, mode: EditMode::Absolute(value), ..
    } if value == &values(&[20.0, 30.0, 40.0])))
    );
}

#[test]
fn slider_stationary_release_revalidates_a_live_domain_change() {
    let source = SLIDER
        .replace("@COLLISION@", "none")
        .replace("max: 100", "max: limit");
    let mut ui = Surface::new(
        &source,
        &[
            ("channels", values(&[20.0, 50.0, 80.0])),
            ("limit", 100.0.into()),
        ],
    );
    let from = ui.center("peg-c");
    let rail = ui.tree.bounds(ui.node("groove")).unwrap();
    let to = [rail.x + 6.0 + (rail.width - 12.0) * 0.9, from[1]];
    assert!(ui.pointer(PointerButton::Primary, from, true));
    assert!(ui.motion(from, to));
    assert_eq!(
        ui.state("beam").draft_value(),
        Some(&values(&[20.0, 50.0, 90.0]))
    );

    let limit = ui.store.path("limit");
    assert!(ui.store.set(limit, 40.0.into()));
    ui.runtime
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    ui.layout();
    assert!(ui.pointer(PointerButton::Primary, to, false));
    assert!(ui.actions().into_iter().any(|action| matches!(action,
        UiAction::SetPath { phase: EditPhase::Commit, mode: EditMode::Absolute(value), .. }
            if value == values(&[20.0, 30.0, 40.0])
    )));
}

#[test]
fn slider_swap_holds_capture_at_a_repeated_snapped_boundary() {
    let source = SLIDER.replace("@COLLISION@", "swap");
    let mut ui = Surface::new(&source, &[("channels", values(&[20.0, 80.0, 100.0]))]);
    let mut from = ui.center("peg-a");
    let rail = ui.tree.bounds(ui.node("groove")).unwrap();
    assert!(ui.pointer(PointerButton::Primary, from, true));
    assert!(
        ui.tree
            .pseudo_state(ui.node("peg-a"))
            .contains(PseudoState::ACTIVE),
        "initial dragged thumb must have ACTIVE (.pressed)"
    );
    assert!(
        !ui.tree
            .pseudo_state(ui.node("peg-b"))
            .contains(PseudoState::ACTIVE),
        "unpressed sibling thumb must not have ACTIVE"
    );
    for (fraction, active, inactive, expected) in [
        (0.81, "peg-b", "peg-a", [80.0, 90.0, 100.0]),
        (0.82, "peg-b", "peg-a", [80.0, 90.0, 100.0]),
        (0.822, "peg-b", "peg-a", [80.0, 90.0, 100.0]),
        (0.75, "peg-a", "peg-b", [70.0, 80.0, 100.0]),
    ] {
        let to = [rail.x + 6.0 + (rail.width - 12.0) * fraction, from[1]];
        assert!(ui.motion(from, to));
        assert_eq!(ui.state("beam").draft_value(), Some(&values(&expected)));
        assert_eq!(
            ui.tree.pointer_capture(PointerId::Mouse).unwrap().target(),
            ui.node(active)
        );
        assert!(
            ui.tree
                .pseudo_state(ui.node(active))
                .contains(PseudoState::ACTIVE),
            "swapped active thumb {active} must receive ACTIVE (.pressed) on ownership transfer"
        );
        assert!(
            !ui.tree
                .pseudo_state(ui.node(inactive))
                .contains(PseudoState::ACTIVE),
            "previous thumb {inactive} must clear ACTIVE (.pressed) after ownership swap"
        );
        from = to;
    }
    assert!(ui.pointer(PointerButton::Primary, from, false));
    assert!(
        !ui.tree
            .pseudo_state(ui.node("peg-a"))
            .contains(PseudoState::ACTIVE)
    );
    assert!(
        !ui.tree
            .pseudo_state(ui.node("peg-b"))
            .contains(PseudoState::ACTIVE)
    );
}

#[test]
fn slider_semantic_steps_and_set_value_reach_published_off_grid_limits() {
    let source = SLIDER
        .replace("@COLLISION@", "none")
        .replace("min_steps_between_values: 2", "min_steps_between_values: 0");
    for (thumb, action, value, initial, expected) in [
        (
            "peg-a",
            SemanticsActions::INCREMENT,
            None,
            [5.0, 7.0, 100.0],
            [7.0, 7.0, 100.0],
        ),
        (
            "peg-a",
            SemanticsActions::SET_VALUE,
            Some(7.0),
            [5.0, 7.0, 100.0],
            [7.0, 7.0, 100.0],
        ),
        (
            "peg-c",
            SemanticsActions::DECREMENT,
            None,
            [0.0, 83.0, 85.0],
            [0.0, 83.0, 83.0],
        ),
        (
            "peg-c",
            SemanticsActions::SET_VALUE,
            Some(83.0),
            [0.0, 83.0, 85.0],
            [0.0, 83.0, 83.0],
        ),
    ] {
        let mut ui = Surface::new(&source, &[("channels", values(&initial))]);
        assert!(ui.semantic(thumb, action, value));
        assert_eq!(ui.state("beam").displayed_value(), &values(&expected));
    }
}

#[test]
fn semantic_slider_swap_requires_an_editable_destination_and_focus_waits_for_apply() {
    let initial = values(&[20.0, 50.0, 80.0]);
    let swapped = values(&[50.0, 65.0, 80.0]);
    let mut ui = Surface::new(
        &SLIDER.replace("@COLLISION@", "swap"),
        &[("channels", initial.clone())],
    );
    ui.focus("peg-a");
    let first = ui.node("peg-a");
    let second = ui.node("peg-b");

    ui.tree
        .set_pseudo_state(second, PseudoState::READ_ONLY, true);
    assert!(!ui.semantic("peg-a", SemanticsActions::SET_VALUE, Some(65.0)));
    assert!(ui.actions().is_empty());
    assert_eq!(ui.tree.focused(), Some(first));
    ui.tree
        .set_pseudo_state(second, PseudoState::READ_ONLY, false);

    assert!(ui.semantic("peg-a", SemanticsActions::SET_VALUE, Some(65.0)));
    let rejected = ui.state("beam").edit_key().unwrap();
    let actions = ui.actions();
    let commits: Vec<_> = actions
        .iter()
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
    assert!(
        matches!(commits.as_slice(), [UiAction::SetPath {
        mode: EditMode::Absolute(value), tx, ..
    }] if value == &swapped && tx.0 == rejected.tx()),
        "{actions:?}"
    );
    assert_eq!(ui.tree.focused(), Some(first));
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        rejected,
        WriteOutcome::Rejected(WriteRejection::new(
            "denied".into(),
            "The collars are locked".into()
        )),
    ));
    assert_eq!(ui.state("beam").draft_value(), Some(&swapped));
    assert_eq!(ui.tree.focused(), Some(first));

    ui.layout();
    let start = ui.center("peg-a");
    let travel =
        ui.tree.bounds(ui.node("groove")).unwrap().width - ui.tree.bounds(first).unwrap().width;
    let end = [start[0] + 0.45 * travel, start[1]];
    assert!(ui.pointer(PointerButton::Primary, start, true));
    let applied = ui.state("beam").edit_key().unwrap();
    assert_ne!(applied, rejected);
    assert_eq!(ui.state("beam").draft_value(), Some(&initial));
    assert!(ui.motion(start, end));
    assert!(ui.pointer(PointerButton::Primary, end, false));
    assert_eq!(ui.state("beam").draft_value(), Some(&swapped));
    assert_eq!(ui.tree.focused(), Some(first));
    assert!(ui.runtime.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        applied,
        WriteOutcome::Accepted {
            canonical: swapped,
            revision: 7,
        },
    ));
    assert_eq!(ui.tree.focused(), Some(second));
}

#[test]
fn slider_keyboard_semantics_and_cancel_share_the_authored_thumbs() {
    let source = SLIDER
        .replace("@COLLISION@", "push")
        .replace("value <=> channels,", "");
    let mut ui = Surface::new(&source, &[]);
    assert_eq!(
        ui.state("beam").accepted_value(),
        &values(&[0.0, 50.0, 100.0])
    );
    for (thumb, value) in [("peg-a", 0.0), ("peg-b", 50.0), ("peg-c", 100.0)] {
        let node = ui.tree.semantic_node(ui.node(thumb)).unwrap();
        assert_eq!(node.role, SemanticsRole::Slider);
        assert_eq!(node.numeric.unwrap().value(), value);
    }
    ui.focus("peg-b");
    assert!(ui.key(KeyCode::Arrow(NavDirection::Right), Modifiers::default()));
    assert!(ui.semantic("peg-b", SemanticsActions::INCREMENT, Some(60.0)));
    let accepted = values(&[0.0, 60.0, 100.0]);
    assert_eq!(ui.state("beam").accepted_value(), &accepted);
    let from = ui.center("peg-b");
    assert!(ui.pointer(PointerButton::Primary, from, true));
    assert!(ui.motion(from, [from[0] - 40.0, from[1]]));
    assert_ne!(ui.state("beam").draft_value(), Some(&accepted));
    assert!(ui.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse
    }));
    assert_eq!(ui.state("beam").accepted_value(), &accepted);
    assert!(ui.state("beam").draft_value().is_none());

    let from = ui.center("peg-b");
    assert!(ui.pointer(PointerButton::Primary, from, true));
    let to = [from[0] + 40.0, from[1]];
    assert!(ui.motion(from, to));
    let thumb = ui.node("peg-b");
    assert!(ui.tree.release_pointer_capture(PointerId::Mouse, thumb));
    assert!(ui.pointer(PointerButton::Primary, to, false));
    assert_eq!(ui.state("beam").accepted_value(), &accepted);
    assert!(ui.state("beam").draft_value().is_none());
}

#[test]
fn slider_requires_an_authored_thumb() {
    let source = r#"@fret(1)
export component Orrery() {
    slider { row @wire(headless::Slider::Track) as export part track }
}"#;
    let error = parse_blueprint(source).unwrap_err();
    assert!(
        error
            .message
            .contains("E205: invalid @wire cardinality for Slider::Thumb")
    );
    let error = error.control_attachment().unwrap();
    assert_eq!(error.part(), "thumb");
    assert!(matches!(
        error.kind(),
        ControlAttachErrorKind::Missing {
            minimum: 1,
            actual: 0
        }
    ));
}

#[test]
fn slider_decimal_steps_propose_the_exact_decimal_lattice_value() {
    for (min, start) in [("0", 0.2), ("-0.2", 0.2)] {
        let mut ui = Surface::new(
            &SLIDER
                .replace("@COLLISION@", "none")
                .replace("min: 0", &format!("min: {min}"))
                .replace("step: 5", "step: 0.1"),
            &[("channels", values(&[start, 1.0, 2.0]))],
        );
        ui.focus("peg-a");
        assert!(ui.key(KeyCode::Arrow(NavDirection::Right), Modifiers::default()));
        assert_eq!(
            ui.state("beam").displayed_value(),
            &values(&[0.3, 1.0, 2.0])
        );
    }
}

#[test]
fn slider_home_and_end_use_off_grid_sibling_limits_without_changing_the_sibling() {
    let source = SLIDER
        .replace("@COLLISION@", "none")
        .replace("max: 100", "max: 10")
        .replace("min_steps_between_values: 2", "min_steps_between_values: 0")
        .replace(
            r#"row(key: "peg-c", w: 12px, h: 18px, a11y_label: "Third collar") @wire(headless::Slider::Thumb) as export part thumb"#,
            "",
        );
    for (thumb, key, initial, expected) in [
        ("peg-a", KeyCode::End, [0.0, 7.0], [7.0, 7.0]),
        ("peg-b", KeyCode::Home, [3.0, 10.0], [3.0, 3.0]),
    ] {
        let mut ui = Surface::new(&source, &[("channels", values(&initial))]);
        ui.focus(thumb);
        assert!(ui.key(key, Modifiers::default()));
        assert_eq!(ui.state("beam").displayed_value(), &values(&expected));
        assert_eq!(ui.tree.focused(), Some(ui.node(thumb)));
    }
}

#[test]
fn slider_home_and_end_respect_push_and_swap_collision_modes() {
    let initial = values(&[20.0, 50.0, 80.0]);

    // Collision::Push: End on peg-a pushes peers to [80, 90, 100]; Home on peg-c pushes to [0, 10, 20].
    let mut push = Surface::new(
        &SLIDER.replace("@COLLISION@", "push"),
        &[("channels", initial.clone())],
    );
    push.focus("peg-a");
    assert!(push.key(KeyCode::End, Modifiers::default()));
    let push_end = values(&[80.0, 90.0, 100.0]);
    assert_eq!(push.state("beam").draft_value(), Some(&push_end));
    let key = push.state("beam").edit_key().unwrap();
    assert!(push.runtime.acknowledge_write(
        &mut push.tree,
        &mut push.store,
        key,
        WriteOutcome::Accepted {
            canonical: push_end,
            revision: 2,
        },
    ));
    assert_eq!(push.tree.focused(), Some(push.node("peg-a")));
    push.focus("peg-c");
    assert!(push.key(KeyCode::Home, Modifiers::default()));
    assert_eq!(
        push.state("beam").draft_value(),
        Some(&values(&[0.0, 10.0, 20.0]))
    );

    // Collision::Swap: End on peg-a jumps past peers to [50, 80, 100] and transfers focus to peg-c on settlement.
    let mut swap = Surface::new(
        &SLIDER.replace("@COLLISION@", "swap"),
        &[("channels", initial)],
    );
    swap.focus("peg-a");
    assert!(swap.key(KeyCode::End, Modifiers::default()));
    let swap_end = values(&[50.0, 80.0, 100.0]);
    assert_eq!(swap.state("beam").draft_value(), Some(&swap_end));
    assert_eq!(swap.tree.focused(), Some(swap.node("peg-a")));
    let key = swap.state("beam").edit_key().unwrap();
    assert!(swap.runtime.acknowledge_write(
        &mut swap.tree,
        &mut swap.store,
        key,
        WriteOutcome::Accepted {
            canonical: swap_end,
            revision: 3,
        },
    ));
    assert_eq!(swap.tree.focused(), Some(swap.node("peg-c")));
    assert!(swap.key(KeyCode::Home, Modifiers::default()));
    assert_eq!(
        swap.state("beam").draft_value(),
        Some(&values(&[0.0, 50.0, 80.0]))
    );
}

#[test]
fn slider_large_key_adjustments_advance_at_least_one_step() {
    for (value, value_type, upper) in [
        (UiValue::from(11.0), "Number", ""),
        (
            values(&[11.0, 70.0]),
            "List<Number>",
            r#"row(key: "upper") @wire(headless::Slider::Thumb) as export part thumb"#,
        ),
    ] {
        let source = format!(
            r#"@fret(1)
extern level: {value_type}
export component Orrery() {{
    slider(key: "level", value <=> level, min: 0, max: 100, step: 5, large_step: 1) {{
        row @wire(headless::Slider::Track) as export part track {{
            row(key: "lower") @wire(headless::Slider::Thumb) as export part thumb
            {upper}
        }}
    }}
}}"#
        );
        for (key, shift, expected) in [
            (KeyCode::PageUp, false, 15.0),
            (KeyCode::PageDown, false, 5.0),
            (KeyCode::Arrow(NavDirection::Right), true, 15.0),
            (KeyCode::Arrow(NavDirection::Left), true, 5.0),
        ] {
            let mut ui = Surface::new(&source, &[("level", value.clone())]);
            ui.focus("lower");
            assert!(ui.key(
                key,
                Modifiers {
                    shift,
                    ..Default::default()
                }
            ));
            let expected = if upper.is_empty() {
                UiValue::from(expected)
            } else {
                values(&[expected, 70.0])
            };
            assert_eq!(ui.state("level").displayed_value(), &expected);
        }
    }
}

#[test]
fn slider_page_step_with_huge_finite_step_still_reaches_the_endpoint() {
    let huge = format!("{:.1}", 1e308_f64);
    let source = SLIDER
        .replace("@COLLISION@", "none")
        .replace("max: 100", &format!("max: {huge}"))
        .replace("step: 5", &format!("step: {huge}"))
        .replace("min_steps_between_values: 2", "min_steps_between_values: 0");
    for (key, start, expected) in [
        (KeyCode::PageUp, 5e307, 1e308),
        (KeyCode::PageDown, 5e307, 0.0),
    ] {
        let mut ui = Surface::new(&source, &[("channels", values(&[start, 1e308, 1e308]))]);
        ui.focus("peg-a");
        assert!(ui.key(key, Modifiers::default()));
        assert_eq!(
            ui.state("beam").displayed_value(),
            &values(&[expected, 1e308, 1e308])
        );
    }
}

#[test]
fn controlled_slider_endpoint_keys_do_not_submit_duplicate_edits() {
    let source = r#"@fret(1)
extern reading: Number
action request(Number) = "request"
component Dial() wraps headless::Slider {
    event change(Number)
    slider(key: "beam", value: reading, min: 0, max: 100, step: 5) {
        row(w: 240px, h: 24px) @wire(headless::Slider::Track) as export part track {
            row(key: "peg", w: 12px, h: 18px) @wire(headless::Slider::Thumb) as export part thumb
        }
    }
}
export component Orrery() { Dial { on change(value) => emit request(value) } }
"#;
    for (endpoint, edge, direction) in [
        (100.0, KeyCode::End, NavDirection::Right),
        (0.0, KeyCode::Home, NavDirection::Left),
    ] {
        let mut ui = Surface::new(source, &[("reading", UiValue::F64(endpoint))]);
        ui.focus("peg");
        let _ = ui.runtime.take_delta();
        for key in [edge, KeyCode::Arrow(direction)] {
            ui.key(key, Modifiers::default());
            assert!(ui.actions().is_empty());
            assert_eq!(ui.state("beam").edit_key(), None);
            assert_eq!(ui.state("beam").draft_value(), None);
            assert_eq!(ui.state("beam").accepted_value(), &UiValue::F64(endpoint));
            let delta = ui.runtime.take_delta();
            assert!(delta.ports.is_empty() && delta.parts.is_empty() && delta.cancelled.is_empty());
        }
        assert!(ui.key(
            if endpoint == 0.0 {
                KeyCode::End
            } else {
                KeyCode::Home
            },
            Modifiers::default()
        ));
        let edit = ui.state("beam").edit_key().unwrap();
        let draft = UiValue::F64(100.0 - endpoint);
        assert_eq!(ui.state("beam").draft_value(), Some(&draft));
        ui.key(
            if endpoint == 0.0 {
                KeyCode::End
            } else {
                KeyCode::Home
            },
            Modifiers::default(),
        );
        assert_eq!(ui.state("beam").edit_key(), Some(edit));
        assert_eq!(ui.state("beam").draft_value(), Some(&draft));
        assert_eq!(ui.actions().len(), 1);
    }
}

#[test]
fn decimal_spacing_clamps_exactly_on_both_sides() {
    for (step, min, gap, upper, expected) in [
        ("0.1", "0", 0.1, 0.3, 0.2),
        ("0.01", "-1", 0.01, 0.03, 0.02),
        ("0.1", "0.1", 0.1, 0.3, 0.2),
    ] {
        let source = SLIDER
            .replace("@COLLISION@", "none")
            .replace("step: 5", &format!("step: {step}"))
            .replace("min: 0", &format!("min: {min}"))
            .replace("min_steps_between_values: 2", "min_steps_between_values: 1");
        let mut ui = Surface::new(&source, &[("channels", values(&[gap, upper, 1.0]))]);
        ui.focus("peg-a");
        assert!(ui.key(KeyCode::End, Modifiers::default()));
        assert_eq!(
            ui.state("beam").displayed_value(),
            &values(&[expected, upper, 1.0])
        );
    }
}

#[test]
fn decimal_collisions_share_pointer_key_and_semantic_limits() {
    for (mode, expected) in [
        ("none", [0.2, 0.3, 0.5]),
        ("push", [0.4, 0.5, 0.6]),
        ("swap", [0.3, 0.4, 0.5]),
    ] {
        let source = SLIDER
            .replace("@COLLISION@", mode)
            .replace("max: 100", "max: 1")
            .replace("step: 5", "step: 0.1, large_step: 0.3")
            .replace("min_steps_between_values: 2", "min_steps_between_values: 1");
        for input in 0..3 {
            let mut ui = Surface::new(&source, &[("channels", values(&[0.1, 0.3, 0.5]))]);
            ui.focus("peg-a");
            match input {
                0 => assert!(ui.key(KeyCode::PageUp, Modifiers::default())),
                1 => assert!(ui.semantic("peg-a", SemanticsActions::SET_VALUE, Some(0.4))),
                _ => {
                    let from = ui.center("peg-a");
                    let rail = ui.tree.bounds(ui.node("groove")).unwrap();
                    let to = [rail.x + 6.0 + (rail.width - 12.0) * 0.4, from[1]];
                    assert!(ui.pointer(PointerButton::Primary, from, true));
                    assert!(ui.motion(from, to));
                    assert!(ui.pointer(PointerButton::Primary, to, false));
                }
            }
            assert_eq!(
                ui.state("beam").displayed_value(),
                &values(&expected),
                "{mode} {input}"
            );
        }
    }
}

#[test]
fn large_origin_keeps_minimum_slider_spacing() {
    let origin = 1e14;
    for mode in ["push", "swap", "none"] {
        let source = SLIDER
            .replace("@COLLISION@", mode)
            .replace("min: 0,", "min: 100000000000000,")
            .replace("max: 100,", "max: 100000000000001,")
            .replace("step: 5,", "step: 0.02,")
            .replace("min_steps_between_values: 2", "min_steps_between_values: 1")
            .lines()
            .filter(|line| !line.contains("peg-c"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        let mut ui = Surface::new(&source, &[("channels", values(&[origin, origin + 0.04]))]);
        ui.focus("peg-a");
        ui.key(KeyCode::Arrow(NavDirection::Up), Modifiers::default());
        let numbers = ui.state("beam").displayed_value().as_list().unwrap();
        let [UiValue::F64(a), UiValue::F64(b)] = numbers else {
            panic!("missing thumbs")
        };
        assert!(b - a >= 0.02, "{mode}: {a} {b}");
    }
}

#[test]
fn continuous_slider_drag_updates_numeric_semantics_without_allocations() {
    assert_active_drag(
        r#"@fret(1)
export component Orrery() {
    slider(key: "slider", min: 0, max: 100, default_value: 20, step: 1, w: 280px, h: 30px) {
        row(w: 280px, h: 30px) @wire(headless::Slider::Track) {
            row(key: "peg", w: 20px, h: 20px) @wire(headless::Slider::Thumb)
        }
    }
}"#,
        "peg",
        "slider",
        [6., 0.],
        None,
    );
}

#[test]
fn branched_slider_thumb_drags_on_vertical_axis() {
    let source = r#"@fret(1)
skin VThumbSkin {
    w: 10dp
    h: 10dp
    bg: #fff
}
skin HThumbSkin {
    w: 16dp
    h: 20dp
    bg: #0f0
}
component BranchedHandle(vertical: Bool, value: Number) wraps headless::Slider {
    event change(value: Number)
    stack(
        key: "slider",
        w: 12dp,
        h: 120dp,
        value: value,
        min: 0.0,
        max: 1.0,
        step: 0.001,
        orientation: vertical ? .vertical : .horizontal,
    ) {
        on change(next) => emit self::change(next)
        stack(key: "track", w: 100%, h: 100%, hit: .opaque) @wire(headless::Slider::Track) {
            frame(w: 0px, h: 0px, hit: .none, a11y: .decorative) @wire(headless::Slider::Fill) {}
            if vertical {
                frame(key: "thumb", anchor: .center, hit_slop: 4dp, hit: .opaque, skin: VThumbSkin)
                    @wire(headless::Slider::Thumb) as export part thumb: Skin<Paint>
            } else {
                frame(key: "thumb", anchor: .center, hit_slop: 4dp, hit: .opaque, skin: HThumbSkin)
                    @wire(headless::Slider::Thumb) as export part thumb: Skin<Paint>
            }
        }
    }
}
action moved(Number) = "moved"
export component Orrery() {
    col(w: 200dp, h: 200dp) {
        BranchedHandle(vertical: true, value: 0.5) {
            on change(v) => emit moved(v)
        }
    }
}"#;
    let mut ui = Surface::tagged(source, &[]);
    let thumb = ui.node("thumb");
    let track = ui.node("track");
    let slider = ui.node("slider");
    let from = ui.center("thumb");
    let to = [from[0], from[1] - 12.0];
    let pressed = ui.pointer(PointerButton::Primary, from, true);
    let draft_after_press = ui.state("slider").draft_value().cloned();
    let moved = ui.motion(from, to);
    let draft_after_move = ui.state("slider").draft_value().cloned();
    let released = ui.pointer(PointerButton::Primary, to, false);
    let delta = ui.runtime.take_delta();
    assert!(
        matches!(draft_after_move, Some(UiValue::F64(v)) if v > 0.5 && v <= 1.0),
        "expected draft > 0.5; pressed={pressed} moved={moved} released={released} draft_press={draft_after_press:?} draft_move={draft_after_move:?} thumb={:?} track={:?} slider={:?} delta={delta:?}",
        ui.tree.bounds(thumb),
        ui.tree.bounds(track),
        ui.tree.bounds(slider),
    );
}
