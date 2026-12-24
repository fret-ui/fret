use super::*;

#[test]
fn date_field_keeps_an_inflight_edit_when_an_auxiliary_error_part_changes() {
    let skin = r#"@fret(1)
extern readonly errors: List<String> = "datetime.errors"
export component Field() wraps headless::DateField {
    col {
        frame(w: 40px, h: 24px) as part date_day
        frame(w: 40px, h: 24px) as part month
        frame(w: 40px, h: 24px) as part year
        for message in errors key message {
            text(message, a11y_role: .alert) as part error
        }
    }
}
"#;
    let mut store = DataStore::new();
    let errors = store.path("datetime.errors");
    assert!(store.set(errors, Vec::<UiValue>::new().into()));
    let mut ui = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Field",
        (180.0, 80.0),
        DATETIME_TAGS,
        store,
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut mounted = ui
        .with_mount(|tree, _, _, mount| {
            let root = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("date_field"))
                .unwrap();
            DateTimeMount::bind(tree, mount, root).unwrap()
        })
        .unwrap();
    let today = date(20);
    let mut field = DateFieldState::new(Some(today), today, DateFieldOptions::default()).unwrap();
    mounted.bind_date_field_edits(&ui.tree, &mut field).unwrap();
    let day = mounted.parts().part(PartId("date_day")).unwrap();
    let occupant = ui.tree.occupant_id(day).unwrap();
    assert!(mounted.parts().part(PartId("error")).is_none());
    field.set_active_segment(DateSegment::Day);
    for (revision, messages) in [(1, vec!["Invalid date".into()]), (2, Vec::new())] {
        assert!(
            field
                .handle_key(
                    &KeyCode::Arrow(NavDirection::Up),
                    Modifiers::default(),
                    false
                )
                .handled
        );
        let commit = field
            .commit()
            .edits()
            .find(|edit| edit.phase == EditPhase::Commit)
            .unwrap();
        let show = !messages.is_empty();
        assert!(ui.store.set(errors, messages.into()));
        ui.with_mount(|tree, store, base, mount| {
            base.flush_with_mount_deltas(tree, store, mount, |tree, _, mount, delta| {
                mounted.sync(tree, mount, delta);
            })
            .unwrap();
        })
        .unwrap();
        assert!(occupant.is_live_in(&ui.tree));
        assert_eq!(mounted.parts().part(PartId("error")).is_some(), show);
        mounted.bind_date_field_edits(&ui.tree, &mut field).unwrap();
        assert!(
            mounted
                .settle_date_field(
                    &ui.tree,
                    &mut field,
                    commit.key.unwrap(),
                    WriteOutcome::Accepted {
                        canonical: commit.value,
                        revision
                    },
                )
                .unwrap()
        );
        assert_eq!(field.value(), commit.value);
    }
}

#[test]
fn secondary_gamepad_routes_to_the_focused_segment_and_detaching_unhides_meridiem() {
    let skin = r#"@fret(1)
export component Clock() wraps headless::TimePicker {
    row {
        frame(w: 40px, h: 24px) as part hour
        frame(w: 40px, h: 24px) as part minute
        frame(w: 40px, h: 24px) as part meridiem
    }
}
"#;
    let mut ui = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Clock",
        (200.0, 80.0),
        DATETIME_TAGS,
        DataStore::new(),
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
    )
    .unwrap();
    let mut mounted = ui
        .with_mount(|tree, _, _, mount| {
            let root = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("time_picker"))
                .unwrap();
            DateTimeMount::bind(tree, mount, root).unwrap()
        })
        .unwrap();
    let mut state = TimePickerState::new(
        Time::new(9, 30, 0, 0).unwrap(),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour24,
                show_seconds: false,
            },
            ..Default::default()
        },
    )
    .unwrap();
    mounted
        .bind_time_picker_edits(&ui.tree, &mut state)
        .unwrap();
    assert!(mounted.project_time_picker(&mut ui.tree, &state));
    let minute = mounted.time_segment_node(TimeSegment::Minute).unwrap();
    let meridiem = mounted.time_segment_node(TimeSegment::Meridiem).unwrap();
    let occupant = ui.tree.occupant_id(meridiem).unwrap();
    assert!(!ui.tree.eligibility(meridiem).is_painted());
    let seat = SeatId(4);
    assert!(ui.tree.set_focus_for_seat(ui.root(), seat, minute));
    let direction = NavDirection::Up;
    let response = ui.dispatch_raw(InputEvent::Navigate {
        direction,
        seat,
        device: ActiveInputDevice::Gamepad,
    });
    assert_eq!((response.target, response.seat), (Some(minute), seat));
    assert!(response.consumed);
    let stroke = KeyStroke::logical(KeyCode::Arrow(direction), Modifiers::default());
    assert!(
        !mounted
            .time_picker_key(&mut ui.tree, &mut state, minute, &stroke, false)
            .handled
    );
    let update = mounted.time_picker_key_for_seat(
        &mut ui.tree,
        &mut state,
        minute,
        &stroke,
        false,
        response.seat,
    );
    assert!(update.handled);
    assert_eq!(
        update.edits().last().unwrap().value,
        Time::new(9, 31, 0, 0).unwrap()
    );

    mounted.detach(&mut ui.tree);
    assert!(occupant.is_live_in(&ui.tree));
    assert!(ui.tree.eligibility(meridiem).is_painted());
}

#[test]
fn mounted_time_picker_jumps_to_segment_bounds_and_honors_edit_eligibility() {
    let clock = |minute| Time::new(9, minute, 20, 0).unwrap();
    let mut state = TimePickerState::new(
        clock(30),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour24,
                show_seconds: true,
            },
            min_time: Some(Time::new(9, 15, 5, 0).unwrap()),
            max_time: Some(Time::new(9, 45, 50, 0).unwrap()),
            step_minutes: 7,
            ..Default::default()
        },
    )
    .unwrap();
    let skin = r#"@fret(1)
export component Clock() wraps headless::TimePicker {
    row {
        frame(w: 40px, h: 24px) as part hour
        frame(w: 40px, h: 24px) as part minute
        frame(w: 40px, h: 24px) as part second
    }
}
"#;
    let mut tester = FretTester::mount(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Clock",
        (200.0, 80.0),
        DATETIME_TAGS,
    )
    .unwrap();
    let mounted = tester
        .with_mount(|tree, _, _, mount| {
            let root = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("time_picker"))
                .unwrap();
            DateTimeMount::bind(tree, mount, root).unwrap()
        })
        .unwrap();
    assert_eq!(
        mounted
            .bind_time_picker_edits(&tester.tree, &mut state)
            .unwrap()
            .edits()
            .count(),
        0
    );
    assert!(mounted.project_time_picker(&mut tester.tree, &state));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let [initial]: [_; 1] = updates(&mut tester, &mut bridge).try_into().unwrap();
    let mut live = Tree::new(initial, true);
    let minute = mounted.time_segment_node(TimeSegment::Minute).unwrap();
    let root = tester.root();
    assert!(tester.tree.set_focus_in(root, minute));
    let [begin, home]: [_; 2] = segment_edge(&mut tester, minute, KeyCode::Home, |tree, stroke| {
        mounted.time_picker_key(tree, &mut state, minute, stroke, false)
    })
    .edits()
    .collect::<Vec<_>>()
    .try_into()
    .unwrap();
    assert_eq!((begin.phase, begin.baseline), (EditPhase::Begin, clock(30)));
    assert_eq!(
        (home.tx, home.phase, home.value),
        (begin.tx, EditPhase::Live, clock(15))
    );
    let [end]: [_; 1] = segment_edge(&mut tester, minute, KeyCode::End, |tree, stroke| {
        mounted.time_picker_key(tree, &mut state, minute, stroke, false)
    })
    .edits()
    .collect::<Vec<_>>()
    .try_into()
    .unwrap();
    assert_eq!(
        (end.tx, end.phase, end.value),
        (begin.tx, EditPhase::Live, clock(45))
    );
    assert_eq!(state.value(), clock(30));
    assert!(mounted.project_time_picker(&mut tester.tree, &state));
    apply(&mut tester, &mut bridge, &mut live);
    assert_eq!(
        live.state().focus().unwrap().data().numeric_value(),
        Some(45.0)
    );

    let [commit]: [_; 1] = state
        .commit()
        .edits()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(
        (commit.tx, commit.key, commit.phase, commit.value),
        (begin.tx, begin.key, EditPhase::Commit, clock(45))
    );
    assert!(mounted.settle_time_picker(
        &tester.tree,
        &mut state,
        commit.key.unwrap(),
        WriteOutcome::Accepted {
            canonical: clock(42),
            revision: 1,
        }
    ));
    assert_eq!(state.value(), clock(42));
    assert_eq!(state.displayed(), clock(42));
    assert!(mounted.project_time_picker(&mut tester.tree, &state));
    apply(&mut tester, &mut bridge, &mut live);
    let before = lookup(&bridge, &live, minute);
    assert_eq!(before.data().numeric_value(), Some(42.0));
    let increment = request(before, Action::Increment, None);

    for (node, state_flag, retains_focus) in [
        (mounted.parts().root(), PseudoState::READ_ONLY, true),
        (minute, PseudoState::DISABLED, false),
    ] {
        assert!(tester.tree.set_focus_in(root, minute) || tester.tree.focused() == Some(minute));
        tester.tree.set_pseudo_state(node, state_flag, true);
        assert!(mounted.project_time_picker(&mut tester.tree, &state));
        apply(&mut tester, &mut bridge, &mut live);
        let segment = lookup(&bridge, &live, minute);
        assert_eq!(segment.is_disabled(), !retains_focus);
        assert!(!segment.data().supports_action(Action::Increment));
        assert_eq!(
            bridge.action(&mut tester.tree, increment.clone()),
            ActionResult::Ignored
        );
        for key in [KeyCode::Home, KeyCode::End] {
            let stroke = KeyStroke::logical(key, Modifiers::default());
            let response = tester.dispatch_raw(InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            });
            assert_eq!(response.target == Some(minute), retains_focus);
            let update =
                mounted.time_picker_key(&mut tester.tree, &mut state, minute, &stroke, false);
            assert!(!update.handled);
            assert_eq!(update.edits().count(), 0);
            tester.dispatch_raw(InputEvent::KeyUp { stroke });
        }
        assert!(!state.edit_session().is_active());
        assert_eq!(state.displayed(), clock(42));
        tester.tree.set_pseudo_state(node, state_flag, false);
    }
}

#[test]
fn mounted_arrows_and_digit_completion_move_seat_and_accesskit_focus_in_rtl() {
    let skin = r#"@fret(1)
component DateInput() wraps headless::DateField {
    row(direction: .ltr) {
        frame(w: 48dp, h: 24dp) as part year
        frame(w: 36dp, h: 24dp) as part month
        frame(w: 36dp, h: 24dp) as part date_day
    }
}
component Clock() wraps headless::TimePicker {
    row {
        row(direction: .ltr) {
            frame(w: 36dp, h: 24dp) as part hour
            frame(w: 36dp, h: 24dp) as part minute
        }
        frame(w: 36dp, h: 24dp) as part meridiem
    }
}
export component Main() {
    col(direction: .rtl) {
        DateInput()
        Clock()
    }
}
"#;
    let mut tester = FretTester::mount_with_store(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Main",
        (360.0, 180.0),
        DATETIME_TAGS,
        DataStore::new(),
    )
    .unwrap();
    let [field, clock] = tester
        .with_mount(|tree, _, _, mount| {
            ["date_field", "time_picker"].map(|tag| {
                let node = mount
                    .live_nodes()
                    .find(|&node| mount.tag(node) == Some(tag))
                    .unwrap();
                DateTimeMount::bind(tree, mount, node).unwrap()
            })
        })
        .unwrap();
    let mut date_state =
        DateFieldState::new(Some(date(14)), date(14), DateFieldOptions::default()).unwrap();
    let mut time = TimePickerState::new(
        Time::new(9, 30, 0, 0).unwrap(),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour12,
                show_seconds: false,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert!(field.project_date_field(&mut tester.tree, &date_state));
    assert!(clock.project_time_picker(&mut tester.tree, &time));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let [initial]: [_; 1] = updates(&mut tester, &mut bridge).try_into().unwrap();
    let mut live = Tree::new(initial, true);
    let year = field.date_segment_node(DateSegment::Year).unwrap();
    let month = field.date_segment_node(DateSegment::Month).unwrap();
    let root = tester.root();
    assert!(tester.tree.set_focus_in(root, year));
    for key in [
        KeyCode::Numpad2,
        KeyCode::Numpad0,
        KeyCode::Numpad2,
        KeyCode::Numpad6,
        KeyCode::Arrow(NavDirection::Up),
        KeyCode::Arrow(NavDirection::Left),
        KeyCode::Arrow(NavDirection::Right),
    ] {
        let node = tester.tree.focused().unwrap();
        let stroke = KeyStroke::logical(key, Modifiers::default());
        let update = field.date_field_key(&mut tester.tree, &mut date_state, node, &stroke, true);
        assert!(update.handled);
        assert!(field.project_date_field(&mut tester.tree, &date_state));
        if matches!(
            stroke.key,
            KeyCode::Numpad6 | KeyCode::Arrow(NavDirection::Right)
        ) {
            assert_eq!(tester.tree.focused(), Some(month));
            assert!(
                field.bounds(&tester.tree, month).unwrap().x
                    > field.bounds(&tester.tree, year).unwrap().x
            );
            apply(&mut tester, &mut bridge, &mut live);
            assert_eq!(
                live.state().focus().unwrap().locate(),
                lookup(&bridge, &live, month).locate()
            );
        }
    }
    assert_eq!(
        date_state.displayed(),
        Some(Date::new(2026, 3, 14).unwrap())
    );
    let seat = SeatId(4);
    let meridiem = clock.time_segment_node(TimeSegment::Meridiem).unwrap();
    assert!(tester.tree.set_focus_for_seat(root, seat, meridiem));
    for segment in [TimeSegment::Hour, TimeSegment::Minute] {
        let node = tester.tree.focused_for_seat(seat).unwrap();
        let next = clock.time_segment_node(segment).unwrap();
        let stroke = KeyStroke::logical(KeyCode::Arrow(NavDirection::Right), Modifiers::default());
        assert!(
            clock
                .time_picker_key_for_seat(&mut tester.tree, &mut time, node, &stroke, true, seat)
                .handled
        );
        assert_eq!(tester.tree.focused_for_seat(seat), Some(next));
        assert!(
            clock.bounds(&tester.tree, next).unwrap().x
                > clock.bounds(&tester.tree, node).unwrap().x
        );
        assert_eq!(tester.tree.focused(), Some(month));
    }
}

#[test]
fn optional_time_parts_cannot_take_focus_or_discard_completed_minutes() {
    for second in ["", "frame(w: 40dp, h: 24dp, disabled: true) as part second"] {
        let skin = r#"@fret(1)
export component Clock() wraps headless::TimePicker {
    row {
        frame(w: 40dp, h: 24dp) as part hour
        frame(w: 40dp, h: 24dp) as part minute
        SECOND
    }
}
"#
        .replace("SECOND", second);
        let mut tester = FretTester::mount(
            fret_data::blueprint::parse_blueprint_with_tags(&skin, DATETIME_TAGS).unwrap(),
            "Clock",
            (200.0, 80.0),
            DATETIME_TAGS,
        )
        .unwrap();
        let clock = tester
            .with_mount(|tree, _, _, mount| {
                let root = mount
                    .live_nodes()
                    .find(|&node| mount.tag(node) == Some("time_picker"))
                    .unwrap();
                DateTimeMount::bind(tree, mount, root).unwrap()
            })
            .unwrap();
        let mut state = TimePickerState::new(
            Time::new(9, 30, 25, 0).unwrap(),
            TimePickerOptions {
                format: TimeFormatSpec {
                    hour_cycle: HourCycle::Hour24,
                    show_seconds: true,
                },
                ..Default::default()
            },
        )
        .unwrap();
        assert!(clock.project_time_picker(&mut tester.tree, &state));
        let minute = clock.time_segment_node(TimeSegment::Minute).unwrap();
        assert!(tester.tree.set_focus_in(tester.root(), minute));
        for key in [
            KeyCode::Arrow(NavDirection::Right),
            KeyCode::Numpad4,
            KeyCode::Numpad2,
        ] {
            let stroke = KeyStroke::logical(key, Modifiers::default());
            assert!(
                clock
                    .time_picker_key(&mut tester.tree, &mut state, minute, &stroke, false)
                    .handled
            );
            assert_eq!(state.active_segment(), TimeSegment::Minute);
            assert_eq!(tester.tree.focused(), Some(minute));
        }
        assert_eq!(state.displayed(), Time::new(9, 42, 25, 0).unwrap());
    }
}
