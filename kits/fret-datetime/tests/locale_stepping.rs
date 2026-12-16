use fret_base::{WriteOutcome, WriteRejection};
use fret_core::{EditPhase, InputEvent, KeyStroke, Modifiers, NodeId, input::KeyCode};
use fret_datetime::{
    mount::{DATETIME_TAGS, DateTimeMount},
    *,
};
use fret_test::FretTester;

#[test]
fn territory_extension_and_override_drive_rows_and_week_edges() {
    use Weekday::*;
    let anchor = Date::new(2026, 12, 16).unwrap();
    for (tag, day) in [
        ("en-US", Sunday),
        ("en-GB", Monday),
        ("en-AU", Monday),
        ("ar-EG", Saturday),
        ("zh-CN", Monday),
        ("ja-JP", Sunday),
        ("en-US-u-fw-mon", Monday),
        ("en-GB-u-fw-sun", Sunday),
        ("en_US_u_ca_gregory_fw_TUE", Tuesday),
        ("zh-Hant-TW", Sunday),
        ("en-MV", Friday),
        ("en-US-x-u-fw-mon", Sunday),
        ("en-GB-u-fw-bad", Monday),
        ("en-u-fw-wed", Wednesday),
        ("en-u-fw-thu", Thursday),
        ("en-u-fw-fri", Friday),
        ("en-u-fw-sat", Saturday),
    ] {
        let options = CalendarOptions::for_locale(tag);
        assert_eq!(options.week_start, WeekStart(day), "{tag}");
        let mut state = CalendarState::new(anchor, options);
        let grid = state.month_grids().next().unwrap();
        let row = grid
            .rows()
            .find(|row| row.iter().flatten().any(|c| c.date == anchor))
            .unwrap();
        let week = DateRange::new(row[0].unwrap().date, row[6].unwrap().date);
        assert_eq!(week.span(), 6);
        assert_eq!(week.start().weekday(), day);
        for (key, date) in [(KeyCode::Home, week.start()), (KeyCode::End, week.end())] {
            state.handle_key(&key, Modifiers::default(), false);
            assert_eq!(state.focused_date(), date);
        }
    }
    let state = CalendarState::new(
        anchor,
        CalendarOptions {
            week_start: WeekStart(Thursday),
            ..CalendarOptions::for_locale("en-GB-u-fw-sun")
        },
    );
    assert_eq!(
        state.month_grids().next().unwrap().cells()[0]
            .unwrap()
            .date
            .weekday(),
        Thursday
    );
}

#[test]
fn date_and_clock_pages_share_the_combined_draft() {
    let mods = Modifiers::default();
    let start = DateTime::new(2024, 5, 12, 9, 20, 20, 0).unwrap();
    let mut state = DateTimePickerState::new(
        start,
        Default::default(),
        Default::default(),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour12,
                show_seconds: true,
            },
            ..Default::default()
        },
    )
    .unwrap();
    for (segment, y, m, d) in [
        (DateSegment::Year, 2029, 5, 12),
        (DateSegment::Month, 2024, 7, 12),
        (DateSegment::Day, 2024, 5, 19),
    ] {
        state.set_active_date_segment(segment);
        assert!(state.handle_date_key(&KeyCode::PageUp, mods, true).handled);
        assert_eq!(
            state.displayed().unwrap().date(),
            Date::new(y, m, d).unwrap()
        );
        assert!(
            state
                .handle_date_key(&KeyCode::PageDown, mods, true)
                .handled
        );
        assert_eq!(state.date_field().active_segment(), segment);
        assert_eq!(state.displayed(), Some(start));
    }
    for (segment, h, m, s) in [
        (TimeSegment::Hour, 11, 20, 20),
        (TimeSegment::Minute, 9, 35, 20),
        (TimeSegment::Second, 9, 20, 35),
        (TimeSegment::Meridiem, 21, 20, 20),
    ] {
        assert!(state.set_active_time_segment(segment));
        assert!(state.handle_time_key(&KeyCode::PageUp, mods, false).handled);
        assert_eq!(
            state.displayed().unwrap().time(),
            Time::new(h, m, s, 0).unwrap()
        );
        assert!(
            state
                .handle_time_key(&KeyCode::PageDown, mods, false)
                .handled
        );
        assert_eq!(state.time_picker().active_segment(), segment);
        assert_eq!(state.displayed(), Some(start));
    }
}

#[test]
fn civil_edges_pending_digits_and_validation() {
    let start = Date::new(2024, 2, 29).unwrap();
    let mods = Modifiers::default();
    for (wrap, day) in [(true, 1), (false, 29)] {
        let mut state = DateFieldState::new(
            Some(start),
            start,
            DateFieldOptions {
                wrap,
                ..Default::default()
            },
        )
        .unwrap();
        state.set_active_segment(DateSegment::Day);
        assert!(state.handle_key(&KeyCode::PageUp, mods, false).handled);
        assert_eq!(state.displayed().unwrap().day(), day);
        state.input_digit(1);
        state.handle_key(&KeyCode::PageUp, mods, false);
        assert_eq!(state.displayed().unwrap().day(), 8);
        state.input_digit(2);
        assert_eq!(state.displayed().unwrap().day(), 2);
    }
    let mut state = DateFieldState::new(
        Some(start),
        start,
        DateFieldOptions {
            constraint: DateConstraint {
                max_date: Some(start),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    state.set_active_segment(DateSegment::Year);
    assert!(state.handle_key(&KeyCode::PageUp, mods, false).handled);
    assert_eq!(state.displayed(), Some(Date::new(2029, 2, 28).unwrap()));
    assert!(state.validation().is_some());
    assert_eq!(state.commit().edits().count(), 0);
    state.handle_key(&KeyCode::Escape, mods, false);
    assert_eq!(state.displayed(), Some(start));
    for (step_policy, m) in [(TimeStepPolicy::Wrap, 10), (TimeStepPolicy::Clamp, 40)] {
        let at = |m| Time::new(10, m, 0, 0).unwrap();
        let mut clock = TimePickerState::new(
            at(35),
            TimePickerOptions {
                min_time: Some(at(10)),
                max_time: Some(at(40)),
                step_policy,
                ..Default::default()
            },
        )
        .unwrap();
        clock.set_active_segment(TimeSegment::Minute);
        assert!(clock.handle_key(&KeyCode::PageUp, mods, false).handled);
        assert_eq!(clock.displayed(), at(m));
    }
}

fn segment_edge<T: Copy>(
    tester: &mut FretTester,
    segment: NodeId,
    key: KeyCode,
    edit: impl FnOnce(&mut fret_core::UiTree, &KeyStroke) -> PickerUpdate<T>,
) -> PickerUpdate<T> {
    assert_eq!(tester.tree.focused(), Some(segment));
    let stroke = KeyStroke::logical(key, Modifiers::default());
    let response = tester.dispatch_raw(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    assert_eq!(response.target, Some(segment));
    assert!(response.consumed);
    assert_eq!(tester.tree.input_control_key(), Some(segment));
    let update = edit(&mut tester.tree, &stroke);
    assert!(update.handled);
    tester.dispatch_raw(InputEvent::KeyUp { stroke });
    assert_eq!(tester.tree.focused(), Some(segment));
    update
}

#[test]
fn focused_page_consumes_scroll_and_can_be_vetoed() {
    let initial = Time::new(9, 30, 0, 0).unwrap();
    let mut state = TimePickerState::new(
        initial,
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour24,
                show_seconds: true,
            },
            ..Default::default()
        },
    )
    .unwrap();
    let skin = r#"@fret(1)
export component Form() {
    scroll_view(w: 200px, h: 80px, axis: .y) {
        col {
            Clock()
            Field()
            frame(w: 120px, h: 300px)
        }
    }
}
component Field() wraps headless::DateField {
    row {
        frame(w: 40px, h: 24px) as part date_day
        frame(w: 40px, h: 24px) as part month
        frame(w: 40px, h: 24px) as part year
    }
}
component Clock() wraps headless::TimePicker {
    row {
        frame(w: 40px, h: 24px) as part hour
        frame(w: 40px, h: 24px) as part minute
        frame(w: 40px, h: 24px) as part second
    }
}
"#;
    let mut tester = FretTester::mount(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Form",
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

    let minute = mounted.time_segment_node(TimeSegment::Minute).unwrap();
    let root = tester.root();
    assert!(tester.tree.set_focus_in(root, minute));
    state.set_active_segment(TimeSegment::Minute);
    state.input_digit(2);
    for (key, value) in [(KeyCode::PageUp, 17), (KeyCode::PageDown, 2)] {
        segment_edge(&mut tester, minute, key, |tree, stroke| {
            mounted.time_picker_key(tree, &mut state, minute, stroke, false)
        });
        assert_eq!(state.displayed().minute(), value);
    }
    state.input_digit(3);
    assert_eq!(state.displayed().minute(), 3);
    let commit = state.commit().edits().last().unwrap();
    assert_eq!(commit.phase, EditPhase::Commit);
    assert!(mounted.settle_time_picker(
        &tester.tree,
        &mut state,
        commit.key.unwrap(),
        WriteOutcome::Rejected(WriteRejection {
            code: "test".into(),
            message: "Rejected".into()
        })
    ));
    assert_eq!(state.displayed(), initial);

    let field = tester
        .with_mount(|tree, _, _, mount| {
            let root = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("date_field"))
                .unwrap();
            DateTimeMount::bind(tree, mount, root).unwrap()
        })
        .unwrap();
    let date = Date::new(2026, 12, 18).unwrap();
    let mut state = DateFieldState::new(Some(date), date, Default::default()).unwrap();
    field
        .bind_date_field_edits(&tester.tree, &mut state)
        .unwrap();
    assert!(field.project_date_field(&mut tester.tree, &state));
    let day = field.date_segment_node(DateSegment::Day).unwrap();
    assert!(tester.tree.set_focus_in(root, day));
    let live = segment_edge(&mut tester, day, KeyCode::PageDown, |tree, stroke| {
        field.date_field_key(tree, &mut state, day, stroke, false)
    });
    assert_eq!(state.displayed().unwrap().day(), 11);
    let commit = state.commit().edits().last().unwrap();
    assert_eq!(commit.phase, EditPhase::Commit);
    assert_eq!(commit.tx, live.edits().last().unwrap().tx);
    assert!(
        field
            .settle_date_field(
                &tester.tree,
                &mut state,
                commit.key.unwrap(),
                WriteOutcome::Rejected(WriteRejection {
                    code: "veto".into(),
                    message: "Rejected".into()
                })
            )
            .unwrap()
    );
    assert_eq!(state.displayed(), Some(date));
    assert_eq!(tester.tree.focused(), Some(day));
}
