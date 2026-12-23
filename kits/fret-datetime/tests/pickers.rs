use std::num::NonZeroU16;

use fret_core::{
    EditPhase, Modifiers,
    input::{KeyCode, NavDirection},
};
use fret_datetime::{
    CalendarJump, CalendarKeyAction, CalendarOptions, CalendarSelection, CalendarSelectionMode,
    CalendarState, CalendarView, Date, DateConstraint, DateFilter, DateFormatSpec, DatePickerState,
    DatePickerValidation, DatePreset, DateRange, DateTimeParseError, DateValidationError,
    HourCycle, PickerUpdate, Time, TimeFormatSpec, TimePickerError, TimePickerOptions,
    TimePickerState, TimeSegment, TimeStepPolicy,
};

fn date(day: i8) -> Date {
    Date::new(2024, 2, day).unwrap()
}

fn time(hour: i8, minute: i8, second: i8) -> Time {
    Time::new(hour, minute, second, 0).unwrap()
}

fn date_picker() -> DatePickerState {
    let mut calendar = CalendarState::new(date(20), CalendarOptions::default());
    assert!(calendar.set_selection(CalendarSelection::Single(date(20))));
    DatePickerState::new(calendar, DateFormatSpec::MDY)
}

fn phases<T: Copy>(update: PickerUpdate<T>) -> Vec<EditPhase> {
    update.edits().map(|edit| edit.phase).collect()
}

#[test]
fn range_keyboard_crosses_leap_day_and_keeps_the_two_month_page() {
    let start = date(28);
    let leap_day = date(29);
    let march = Date::new(2024, 3, 1).unwrap();
    let mut calendar = CalendarState::new(
        start,
        CalendarOptions {
            number_of_months: 2,
            selection_mode: CalendarSelectionMode::Range,
            ..Default::default()
        },
    );
    let mods = Modifiers::default();
    let next = KeyCode::Arrow(NavDirection::Right);
    calendar.handle_key(&KeyCode::Enter, mods, false);
    assert_eq!(
        calendar.handle_key(&next, mods, false),
        CalendarKeyAction::FocusMoved(leap_day)
    );
    assert_eq!(
        calendar.handle_key(&next, mods, false),
        CalendarKeyAction::FocusMoved(march)
    );
    assert_eq!(calendar.month(), start.first_of_month());
    assert_eq!(
        calendar.handle_key(&KeyCode::Enter, mods, false),
        CalendarKeyAction::SelectionChanged(CalendarSelection::Range(DateRange::new(start, march)))
    );
    calendar.handle_key(&KeyCode::Enter, mods, false);
    calendar.handle_key(&KeyCode::Enter, mods, false);
    assert_eq!(
        calendar.selection(),
        CalendarSelection::Range(DateRange::new(march, march))
    );
}

#[test]
fn calendar_month_and_year_jumps_preserve_the_pending_range() {
    let leap_day = date(29);
    let mut calendar = CalendarState::new(
        leap_day,
        CalendarOptions {
            number_of_months: 2,
            selection_mode: CalendarSelectionMode::Range,
            ..Default::default()
        },
    );
    let selection = CalendarSelection::RangePending(leap_day);
    assert!(calendar.set_selection(selection));
    let march = Date::new(2024, 3, 15).unwrap();
    calendar.focus_date(march);
    let mods = Modifiers::default();
    assert_eq!(
        calendar.toggle_jump(CalendarJump::Month),
        CalendarKeyAction::ViewChanged(CalendarView::Month)
    );
    calendar.handle_key(&KeyCode::Arrow(NavDirection::Right), mods, false);
    assert_eq!(
        calendar.handle_key(&KeyCode::Escape, mods, false),
        CalendarKeyAction::ViewChanged(CalendarView::Day)
    );
    assert_eq!(calendar.focused_date(), march);
    assert_eq!(calendar.month(), leap_day.first_of_month());
    assert_eq!(calendar.selection(), selection);

    calendar.focus_date(leap_day);
    calendar.toggle_jump(CalendarJump::Year);
    calendar.handle_key(&KeyCode::Arrow(NavDirection::Right), mods, false);
    assert_eq!(
        calendar.handle_key(&KeyCode::Enter, mods, false),
        CalendarKeyAction::ViewChanged(CalendarView::Day)
    );
    assert_eq!(calendar.focused_date(), Date::new(2025, 2, 28).unwrap());
    assert_eq!(calendar.selection(), selection);
}

#[test]
fn date_picker_presets_use_injected_today_and_the_normal_edit_path() {
    let initial = Date::new(2021, 10, 1).unwrap();
    let today = Date::new(2024, 3, 2).unwrap();
    let calendar = CalendarState::new(
        initial,
        CalendarOptions {
            selection_mode: CalendarSelectionMode::Range,
            ..Default::default()
        },
    );
    let mut picker = DatePickerState::new(calendar, DateFormatSpec::ISO);
    picker.open_calendar();
    assert!(phases(picker.apply_preset(DatePreset::Last7Days)).is_empty());
    assert_eq!(picker.value(), CalendarSelection::Empty);
    picker.set_today(Some(today));
    for (preset, start, end) in [
        (DatePreset::Today, today, today),
        (DatePreset::Last7Days, date(25), today),
        (DatePreset::Last30Days, date(2), today),
        (
            DatePreset::ThisQuarter,
            Date::new(2024, 1, 1).unwrap(),
            Date::new(2024, 3, 31).unwrap(),
        ),
    ] {
        picker.open_calendar();
        assert_eq!(
            phases(picker.apply_preset(preset)),
            [EditPhase::Begin, EditPhase::Commit]
        );
        assert_eq!(
            picker.value(),
            CalendarSelection::Range(DateRange::new(start, end))
        );
        assert!(!picker.is_open());
    }

    let constrained = CalendarState::new(
        today,
        CalendarOptions {
            today: Some(today),
            selection_mode: CalendarSelectionMode::Range,
            constraint: DateConstraint {
                exclude_disabled: true,
                filter: Some(DateFilter::Set([date(29)].into())),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let mut picker = DatePickerState::new(constrained, DateFormatSpec::ISO);
    picker.open_calendar();
    assert!(phases(picker.apply_preset(DatePreset::Last7Days)).is_empty());
    assert_eq!(picker.value(), CalendarSelection::Empty);
    assert!(picker.is_open());
}

#[test]
fn date_picker_preserves_raw_draft_during_late_punish_and_early_forgive() {
    let mut picker = date_picker();
    picker.focus();
    let first = picker.input("02/");
    assert_eq!(phases(first), [EditPhase::Begin]);
    let tx = first.edits().next().unwrap().tx;
    assert_eq!(picker.validation(), DatePickerValidation::Valid);
    assert_eq!(picker.draft(), "02/");
    assert!(phases(picker.handle_key(&KeyCode::Enter, Modifiers::default())).is_empty());
    assert!(matches!(
        picker.validation(),
        DatePickerValidation::Invalid(_)
    ));

    picker.input("02/29/2025");
    assert_eq!(
        picker.validation(),
        DatePickerValidation::Invalid(DateValidationError::InvalidFormat(
            DateTimeParseError::InvalidDate
        ))
    );
    let next = picker.input(" 2/29/2024 ");
    assert_eq!(picker.draft(), " 2/29/2024 ");
    assert_eq!(picker.validation(), DatePickerValidation::Valid);
    assert_eq!(
        next.edits().next().unwrap().value,
        CalendarSelection::Single(date(29))
    );
    assert_eq!(
        picker.calendar().selection(),
        CalendarSelection::Single(date(29))
    );

    let commit = picker.handle_key(&KeyCode::Enter, Modifiers::default());
    let terminal = commit.edits().next().unwrap();
    assert_eq!(
        (terminal.tx, terminal.phase, terminal.baseline),
        (tx, EditPhase::Commit, CalendarSelection::Single(date(20)))
    );
    assert_eq!(picker.draft(), "02/29/2024");
    assert_eq!(picker.value(), CalendarSelection::Single(date(29)));
    assert!(!picker.edit_session().is_active());
}

#[test]
fn alt_down_opens_escape_reverts_and_blur_preserves_invalid_text() {
    let mut picker = date_picker();
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    let opened = picker.handle_key(&KeyCode::Arrow(NavDirection::Down), alt);
    assert!(opened.handled);
    assert_eq!(opened.edits().count(), 0);
    assert!(picker.is_open());
    let [begin, live]: [_; 2] = picker
        .input("02/22/2024")
        .edits()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(
        (begin.phase, live.tx, live.phase),
        (EditPhase::Begin, begin.tx, EditPhase::Live)
    );
    let cancel = picker.handle_key(&KeyCode::Escape, Modifiers::default());
    let cancel = cancel.edits().next().unwrap();
    assert_eq!(
        (cancel.tx, cancel.phase, cancel.value),
        (live.tx, EditPhase::Cancel, live.baseline)
    );
    assert_eq!(picker.value(), picker.calendar().selection());
    assert_eq!(picker.draft(), "02/20/2024");
    assert!(!picker.is_open());
    assert!(!picker.revert().handled);

    picker.input("bad");
    assert_eq!(phases(picker.blur()), [EditPhase::Cancel]);
    assert_eq!(picker.draft(), "bad");
    assert!(matches!(
        picker.validation(),
        DatePickerValidation::Invalid(_)
    ));
    picker.input("2/21/2024");
    assert_eq!(phases(picker.blur()), [EditPhase::Commit]);
    assert_eq!(picker.draft(), "02/21/2024");
    picker.open_calendar();
    picker.handle_calendar_key(
        &KeyCode::Arrow(NavDirection::Right),
        Modifiers::default(),
        false,
    );
    assert_eq!(
        phases(picker.handle_calendar_key(&KeyCode::Enter, Modifiers::default(), false)),
        [EditPhase::Begin, EditPhase::Commit]
    );
    assert_eq!(picker.value(), CalendarSelection::Single(date(22)));
    assert!(!picker.is_open());
}

#[test]
fn blur_discards_only_the_preedit_before_committing_the_previous_draft() {
    let mut picker = date_picker();
    picker.input("2/23/2024");
    picker.begin_composition();
    picker.input("2/23/2024x");
    assert_eq!(phases(picker.blur()), [EditPhase::Commit]);
    assert!(!picker.is_composing());
    assert_eq!(picker.value(), CalendarSelection::Single(date(23)));
    assert!(!picker.commit_composition("2/24/2024").handled);
}

#[test]
fn paste_composition_and_authoritative_sync_preserve_local_editor_ownership() {
    let mut picker = date_picker();
    picker.begin_composition();
    assert!(phases(picker.input("２０２４")).is_empty());
    picker.cancel_composition();
    assert_eq!(picker.draft(), "02/20/2024");
    assert!(!picker.edit_session().is_active());
    assert!(phases(picker.blur()).is_empty());

    assert_eq!(
        phases(picker.paste("\u{2003}2024-02-29\n")),
        [EditPhase::Begin, EditPhase::Live]
    );
    assert_eq!(picker.draft(), "02/29/2024");
    picker.begin_composition();
    let malformed = String::from_utf16_lossy(&[0xd800]);
    let interim = format!("02/{malformed}");
    assert!(phases(picker.input(&interim)).is_empty());
    assert_eq!(picker.draft(), interim);
    assert!(!picker.commit().handled);
    let external_value = CalendarSelection::Single(date(24));
    let replacement = picker.sync_external(external_value).unwrap();
    assert_eq!(phases(replacement), [EditPhase::Cancel]);
    assert_eq!(picker.value(), external_value);
    assert_eq!(picker.calendar().selection(), external_value);
    assert_eq!(picker.draft(), interim);
    assert!(picker.is_composing());

    let composition = picker.commit_composition("2/23/2024");
    assert_eq!(phases(composition), [EditPhase::Begin, EditPhase::Live]);
    let begin = composition.edits().next().unwrap();
    assert_eq!(begin.baseline, external_value);
    assert_eq!(picker.draft(), "2/23/2024");
    assert_eq!(phases(picker.revert()), [EditPhase::Cancel]);
    assert_eq!(picker.draft(), "02/24/2024");
    assert!(!picker.commit_composition("2/22/2024").handled);

    picker.input(" 2/");
    picker.begin_composition();
    picker.input(&malformed);
    picker.cancel_composition();
    assert_eq!(picker.draft(), " 2/");
    let newest = CalendarSelection::Single(date(25));
    assert_eq!(
        phases(picker.sync_external(newest).unwrap()),
        [EditPhase::Cancel]
    );
    assert_eq!(picker.draft(), " 2/");
    assert_eq!(picker.value(), newest);
    picker.paste(" 2/🙂 ");
    assert_eq!(picker.draft(), " 2/🙂 ");
    picker.blur();
    assert_eq!(picker.draft(), " 2/🙂 ");
}

#[test]
fn date_picker_range_is_one_transaction_and_rejects_blocked_interiors() {
    let (start, end) = (date(21), date(24));
    let calendar = CalendarState::new(
        start,
        CalendarOptions {
            selection_mode: CalendarSelectionMode::Range,
            constraint: DateConstraint {
                exclude_disabled: true,
                filter: Some(DateFilter::Set([date(25)].into())),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let mut picker = DatePickerState::new(calendar, DateFormatSpec::ISO);
    let opened = picker.open_calendar();
    assert!(opened.handled);
    assert_eq!(opened.edits().count(), 0);
    let [begin, live]: [_; 2] = picker
        .click_date(end)
        .edits()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(begin.phase, EditPhase::Begin);
    assert_eq!(
        (live.tx, live.phase, live.value),
        (
            begin.tx,
            EditPhase::Live,
            CalendarSelection::RangePending(end)
        )
    );
    assert!(phases(picker.commit()).is_empty());
    assert_eq!(
        picker.validation(),
        DatePickerValidation::Invalid(DateValidationError::IncompleteRange)
    );
    assert!(phases(picker.click_date(date(26))).is_empty());
    picker.hover_date(Some(start));
    assert!(
        picker
            .calendar()
            .month_grids()
            .next()
            .unwrap()
            .cells()
            .iter()
            .flatten()
            .any(|cell| cell.date == start && cell.is_in_preview_range)
    );
    let commit = picker.click_date(start).edits().next().unwrap();
    assert_eq!((commit.tx, commit.phase), (begin.tx, EditPhase::Commit));
    assert_eq!(
        picker.value(),
        CalendarSelection::Range(DateRange::new(start, end))
    );
    assert_eq!(picker.draft(), "2024-02-21 – 2024-02-24");
    assert!(!picker.is_open());

    picker.input("2024-02-24 .. 2024-02-26");
    picker.commit();
    assert_eq!(
        picker.validation(),
        DatePickerValidation::Invalid(DateValidationError::DisabledDate)
    );
    picker.input("2024-02-23 - 2024-02-22");
    assert_eq!(picker.validation(), DatePickerValidation::Valid);
    assert_eq!(phases(picker.commit()), [EditPhase::Commit]);
    assert_eq!(picker.draft(), "2024-02-22 – 2024-02-23");
}

#[test]
fn date_picker_pastes_expanded_iso_into_a_local_format() {
    let mut picker = date_picker();
    let day = Date::new(-2024, 3, 10).unwrap();
    assert_eq!(
        phases(picker.paste("-002024-03-10")),
        [EditPhase::Begin, EditPhase::Live]
    );
    assert_eq!(picker.draft(), "03/10/-2024");
    assert_eq!(phases(picker.commit()), [EditPhase::Commit]);
    assert_eq!(picker.value(), CalendarSelection::Single(day));
}

#[test]
fn time_picker_edits_24_hour_digits_in_one_transaction_and_cancels() {
    let mut picker = TimePickerState::new(time(9, 7, 0), TimePickerOptions::default()).unwrap();
    let start = picker.handle_key(&KeyCode::Character("1".into()), Modifiers::default(), false);
    assert_eq!(phases(start), [EditPhase::Begin, EditPhase::Live]);
    let tx = start.edits().next().unwrap().tx;
    let next = picker.handle_key(&KeyCode::Numpad4, Modifiers::default(), false);
    assert_eq!(next.edits().next().unwrap().tx, tx);
    assert_eq!(picker.displayed(), time(14, 7, 0));
    assert_eq!(picker.value(), time(9, 7, 0));
    // Clock digits stay left-to-right (`HH:MM`) in RTL, so ArrowRight moves from Hour to Minute.
    picker.handle_key(
        &KeyCode::Arrow(NavDirection::Right),
        Modifiers::default(),
        true,
    );
    assert_eq!(picker.active_segment(), TimeSegment::Minute);
    picker.input_digit(5);
    picker.input_digit(8);
    assert_eq!(picker.displayed(), time(14, 58, 0));
    let cancel = picker.handle_key(&KeyCode::Escape, Modifiers::default(), false);
    let cancel = cancel.edits().next().unwrap();
    assert_eq!(
        (cancel.tx, cancel.phase, cancel.value),
        (tx, EditPhase::Cancel, time(9, 7, 0))
    );
    assert_eq!(picker.displayed(), time(9, 7, 0));
    assert!(!picker.cancel().handled);
}

#[test]
fn time_picker_12_hour_digits_and_meridiem_handle_midnight_and_noon() {
    let mut picker = TimePickerState::new(
        time(9, 5, 27),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour12,
                show_seconds: true,
            },
            ..Default::default()
        },
    )
    .unwrap();
    picker.input_digit(1);
    picker.input_digit(2);
    assert_eq!(picker.displayed(), time(0, 5, 27));
    picker.handle_key(&KeyCode::Character("p".into()), Modifiers::default(), false);
    assert_eq!(picker.displayed(), time(12, 5, 27));
    picker.set_active_segment(TimeSegment::Second);
    picker.input_digit(0);
    picker.input_digit(8);
    assert_eq!(picker.displayed(), time(12, 5, 8));
    assert_eq!(
        picker.segment_value(TimeSegment::Meridiem).unwrap().text,
        "PM"
    );
    assert_eq!(
        phases(picker.handle_key(&KeyCode::Enter, Modifiers::default(), false)),
        [EditPhase::Commit]
    );
    assert_eq!(picker.value(), time(12, 5, 8));
    picker.handle_key(&KeyCode::Character("A".into()), Modifiers::default(), false);
    assert_eq!(phases(picker.blur()), [EditPhase::Commit]);
    assert_eq!(picker.value(), time(0, 5, 8));
}

#[test]
fn bounded_hour_digit_pairs_preserve_the_other_fields_of_the_original_time() {
    for hour_cycle in [HourCycle::Hour24, HourCycle::Hour12] {
        let original = Time::new(13, 42, 37, 123).unwrap();
        let mut picker = TimePickerState::new(
            original,
            TimePickerOptions {
                format: TimeFormatSpec {
                    hour_cycle,
                    show_seconds: true,
                },
                min_time: Some(time(9, 15, 0)),
                max_time: Some(time(18, 59, 0)),
                ..Default::default()
            },
        )
        .unwrap();
        let first = if hour_cycle == HourCycle::Hour24 {
            1
        } else {
            0
        };
        picker.input_digit(first);
        picker.input_digit(if hour_cycle == HourCycle::Hour24 {
            4
        } else {
            2
        });
        assert_eq!(
            picker.displayed(),
            original.with().hour(14).build().unwrap()
        );
    }
}

#[test]
fn time_picker_steps_wrap_or_clamp_and_projects_bounded_slots() {
    let min = time(9, 12, 0);
    let max = time(10, 2, 0);
    for policy in [TimeStepPolicy::Wrap, TimeStepPolicy::Clamp] {
        let mut picker = TimePickerState::new(
            time(11, 15, 0),
            TimePickerOptions {
                min_time: Some(min),
                max_time: Some(max),
                step_minutes: 15,
                step_policy: policy,
                slot_interval_minutes: NonZeroU16::new(15),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(picker.value(), max);
        assert!(picker.set_active_segment(TimeSegment::Minute));
        picker.handle_key(
            &KeyCode::Arrow(NavDirection::Up),
            Modifiers::default(),
            false,
        );
        let wraps = policy == TimeStepPolicy::Wrap;
        assert_eq!(picker.displayed(), if wraps { min } else { max });
        picker.handle_key(
            &KeyCode::Arrow(NavDirection::Down),
            Modifiers::default(),
            false,
        );
        assert_eq!(picker.displayed(), if wraps { max } else { time(9, 47, 0) });
        assert_eq!(
            picker.slots().map(|slot| slot.time).collect::<Vec<_>>(),
            [
                time(9, 15, 0),
                time(9, 30, 0),
                time(9, 45, 0),
                time(10, 0, 0)
            ]
        );
        assert!(!picker.select_slot(time(9, 16, 0)).handled);
        assert_eq!(
            phases(picker.select_slot(time(9, 30, 0))),
            [EditPhase::Commit]
        );
        assert_eq!(picker.value(), time(9, 30, 0));
        picker.set_segment_value(TimeSegment::Hour, 5);
        assert_eq!(picker.displayed(), min);
        assert_eq!(
            phases(picker.sync_external(time(10, 59, 0))),
            [EditPhase::Cancel]
        );
        assert_eq!(picker.value(), max);
    }

    let mut midnight = TimePickerState::new(
        time(23, 59, 57),
        TimePickerOptions {
            format: TimeFormatSpec {
                show_seconds: true,
                ..Default::default()
            },
            step_seconds: 5,
            step_policy: TimeStepPolicy::Wrap,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(midnight.set_active_segment(TimeSegment::Second));
    midnight.step(true);
    assert_eq!(midnight.displayed(), time(0, 0, 2));
    midnight.step(false);
    assert_eq!(midnight.displayed(), time(23, 59, 57));

    assert!(matches!(
        TimePickerState::new(
            min,
            TimePickerOptions {
                min_time: Some(max),
                max_time: Some(min),
                ..Default::default()
            }
        ),
        Err(TimePickerError::InvertedBounds)
    ));
}

#[test]
fn default_midnight_clamps_use_the_visible_precision_and_preserve_external_values() {
    for (show_seconds, segment, ceiling) in [
        (false, TimeSegment::Minute, time(23, 59, 0)),
        (true, TimeSegment::Second, time(23, 59, 59)),
    ] {
        let options = TimePickerOptions {
            format: TimeFormatSpec {
                show_seconds,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut picker = TimePickerState::new(ceiling, options.clone()).unwrap();
        assert!(picker.set_active_segment(segment));
        picker.step(true);
        assert_eq!(picker.displayed(), ceiling);
        let with_hidden_precision = if show_seconds {
            Time::constant(23, 59, 58, 123)
        } else {
            Time::constant(23, 58, 29, 123)
        };
        let precise_ceiling = if show_seconds {
            Time::constant(23, 59, 59, 123)
        } else {
            Time::constant(23, 59, 29, 123)
        };
        picker.sync_external(with_hidden_precision);
        for _ in 0..2 {
            picker.step(true);
            assert_eq!(picker.displayed(), precise_ceiling);
        }
        picker.sync_external(Time::MAX);
        assert_eq!(picker.value(), Time::MAX);
        picker.step(true);
        assert_eq!(picker.displayed(), Time::MAX);
        picker.sync_external(Time::MIN);
        picker.step(false);
        assert_eq!(picker.displayed(), Time::MIN);

        let mut wrapping = TimePickerState::new(
            ceiling,
            TimePickerOptions {
                step_policy: TimeStepPolicy::Wrap,
                ..options.clone()
            },
        )
        .unwrap();
        assert!(wrapping.set_active_segment(segment));
        wrapping.step(true);
        assert_eq!(wrapping.displayed(), Time::MIN);
        wrapping.step(false);
        assert_eq!(wrapping.displayed(), ceiling);

        let explicit = Time::constant(23, 59, 59, 42);
        let mut bounded = TimePickerState::new(
            ceiling,
            TimePickerOptions {
                max_time: Some(explicit),
                ..options
            },
        )
        .unwrap();
        assert!(bounded.set_active_segment(segment));
        bounded.step(true);
        assert_eq!(bounded.displayed(), explicit);
    }
}

#[test]
fn blur_keeps_structured_range_errors_until_correction_or_explicit_revert() {
    let mut picker = DatePickerState::new(
        CalendarState::new(
            date(21),
            CalendarOptions {
                selection_mode: CalendarSelectionMode::Range,
                constraint: DateConstraint {
                    min_date: Some(date(20)),
                    min_span: Some(2),
                    max_span: Some(5),
                    exclude_disabled: true,
                    filter: Some(DateFilter::Set([date(25)].into())),
                    ..Default::default()
                },
                ..Default::default()
            },
        ),
        DateFormatSpec::ISO,
    );
    let accepted = CalendarSelection::Range(DateRange::new(date(21), date(23)));
    picker.sync_external(accepted).unwrap();
    for (text, error) in [
        ("2024-02-19 .. 2024-02-22", DateValidationError::OutOfRange),
        (
            "2024-02-21 .. 2024-02-22",
            DateValidationError::InvalidRangeSpan,
        ),
        (
            "2024-02-23 .. 2024-02-26",
            DateValidationError::DisabledDate,
        ),
    ] {
        picker.input(text);
        assert_eq!(phases(picker.blur()), [EditPhase::Cancel]);
        assert!(phases(picker.blur()).is_empty());
        assert_eq!(picker.draft(), text);
        assert_eq!(picker.validation(), DatePickerValidation::Invalid(error));
        assert_eq!(picker.value(), accepted);
        picker.sync_external(accepted).unwrap();
        assert_eq!(picker.draft(), text);
        assert!(picker.revert().handled);
        assert_eq!(picker.draft(), "2024-02-21 – 2024-02-23");
    }
}

#[test]
fn segmented_date_entry_validates_leap_days_and_preserves_empty_segments() {
    use fret_datetime::{
        DateFieldOptions, DateFieldState,
        DateSegment::{Day, Month, Year},
    };
    let options = DateFieldOptions {
        format: DateFormatSpec::DMY,
        wrap: true,
        ..Default::default()
    };
    let mut field = DateFieldState::new(None, date(29), options).unwrap();
    assert_eq!(field.segments(), &[Day, Month, Year]);
    assert_eq!(field.segment_value(Day).text, "dd");
    assert_eq!(phases(field.input_digit(2)), [EditPhase::Begin]);
    field.input_digit(9);
    assert_eq!(field.active_segment(), Month);
    field.input_digit(0);
    field.input_digit(2);
    assert_eq!(field.active_segment(), Year);
    for digit in [2, 0, 2, 4] {
        field.input_digit(digit);
    }
    assert_eq!(field.displayed(), Some(date(29)));
    assert_eq!(phases(field.commit()), [EditPhase::Commit]);
    assert_eq!(field.value(), Some(date(29)));
    let key = |key| (key, Modifiers::default(), false);
    let (backspace, modifiers, rtl) = key(KeyCode::Backspace);
    field.handle_key(&backspace, modifiers, rtl);
    assert_eq!(field.segment_value(Year).value, None);
    assert_eq!(field.segment_value(Year).text, "yyyy");
    assert!(phases(field.blur()).is_empty());
    assert!(field.validation().is_some());
    assert_eq!(field.value(), Some(date(29)));
    assert_eq!(phases(field.revert()), [EditPhase::Cancel]);
    field.handle_key(&KeyCode::Arrow(NavDirection::Up), modifiers, rtl);
    assert_eq!(field.displayed(), Some(Date::new(2025, 2, 28).unwrap()));
    field.set_active_segment(Day);
    field.handle_key(&KeyCode::Arrow(NavDirection::Up), modifiers, rtl);
    assert_eq!(field.segment_value(Day).value, Some(1));
    field.handle_key(&KeyCode::Arrow(NavDirection::Right), modifiers, true);
    assert_eq!(field.active_segment(), Month);
    field.handle_key(&KeyCode::Arrow(NavDirection::Left), modifiers, true);
    assert_eq!(field.active_segment(), Day);
    field.sync_external(Some(Date::MIN)).unwrap();
    field.set_active_segment(Year);
    field.handle_key(&KeyCode::Arrow(NavDirection::Down), modifiers, rtl);
    assert_eq!(field.segment_value(Year).value, Some(Date::MAX.year()));
}

#[test]
fn composite_coordinates_three_editors_in_one_civil_transaction() {
    use fret_core::ChangeReason;
    use fret_datetime::{DateFieldOptions, DateSegment, DateTimePickerState};
    let baseline = date(20).to_datetime(time(12, 34, 56));
    let mut state = DateTimePickerState::new(
        baseline,
        DateFieldOptions::default(),
        CalendarOptions::default(),
        TimePickerOptions::default(),
    )
    .unwrap();
    let mods = Modifiers::default();
    state.set_active_date_segment(DateSegment::Day);
    let edit = state.handle_date_key(&KeyCode::Arrow(NavDirection::Up), mods, false);
    let [begin, day]: [_; 2] = edit.edits().collect::<Vec<_>>().try_into().unwrap();
    assert_eq!(
        (begin.phase, day.phase, day.value),
        (
            EditPhase::Begin,
            EditPhase::Live,
            date(21).to_datetime(baseline.time())
        )
    );
    assert_eq!(
        state.calendar().selection(),
        CalendarSelection::Single(date(21))
    );
    state.set_active_time_segment(TimeSegment::Minute);
    let edit = state.handle_time_key(&KeyCode::Arrow(NavDirection::Up), mods, false);
    assert!(
        edit.edits()
            .all(|edit| edit.tx == begin.tx && edit.phase == EditPhase::Live)
    );
    let selection = state.click_date(date(29)).edits().next().unwrap();
    assert_eq!(selection.tx, begin.tx);
    assert_eq!(state.date_field().displayed(), Some(date(29)));
    assert_eq!(state.value(), baseline);
    assert!(!state.date_field().edit_session().is_active());
    assert!(!state.time_picker().edit_session().is_active());
    let commit = state.blur().edits().next().unwrap();
    assert_eq!(
        (commit.tx, commit.phase, commit.baseline),
        (begin.tx, EditPhase::Commit, baseline)
    );
    let value = date(29).to_datetime(time(12, 35, 56));
    assert_eq!(
        commit.proposal(ChangeReason::Blur).value().as_str(),
        Some("2024-02-29T12:35:56")
    );
    assert_eq!(state.value(), value);
    state.handle_date_key(&KeyCode::Backspace, mods, false);
    assert_eq!(state.displayed(), None);
    assert!(phases(state.commit()).is_empty());
    assert!(state.validation().is_some());
    assert_eq!(
        phases(state.handle_time_key(&KeyCode::Escape, mods, false)),
        [EditPhase::Cancel]
    );
    assert_eq!(state.displayed(), Some(value));
    assert_eq!(state.validation(), None);
}

#[test]
fn typing_zero_zero_on_month_or_day_stays_on_segment_and_resets_digits() {
    use fret_datetime::{DateFieldOptions, DateFieldState, DateSegment};

    let mut field = DateFieldState::new(None, date(15), DateFieldOptions::default()).unwrap();
    field.set_active_segment(DateSegment::Month);

    // Typing `0` then `0` is out of `1..=12`, so the field must keep focus on Month and reset digits.
    assert!(field.input_digit(0).handled);
    assert_eq!(field.active_segment(), DateSegment::Month);
    assert!(field.input_digit(0).handled);
    assert_eq!(
        field.active_segment(),
        DateSegment::Month,
        "invalid `00` must not silently advance away from Month"
    );
    assert_eq!(field.segment_value(DateSegment::Month).value, None);

    // Subsequent valid entry (`0` then `9`) should immediately succeed and advance to Day.
    assert!(field.input_digit(0).handled);
    assert!(field.input_digit(9).handled);
    assert_eq!(field.segment_value(DateSegment::Month).value, Some(9));
    assert_eq!(field.active_segment(), DateSegment::Day);

    // Same guard on Day (`1..=30` for September): `00` stays on Day, then `28` commits and stays on last segment.
    assert!(field.input_digit(0).handled);
    assert!(field.input_digit(0).handled);
    assert_eq!(field.active_segment(), DateSegment::Day);
    assert_eq!(field.segment_value(DateSegment::Day).value, None);
    assert!(field.input_digit(2).handled);
    assert!(field.input_digit(8).handled);
    assert_eq!(field.segment_value(DateSegment::Day).value, Some(28));
}

#[test]
fn time_picker_rtl_arrows_follow_visual_ltr_digits_with_leading_meridiem() {
    let mods = Modifiers::default();
    let left = KeyCode::Arrow(NavDirection::Left);
    let right = KeyCode::Arrow(NavDirection::Right);

    // 12-hour RTL renders visually as `AM 09:30`: [Meridiem, Hour, Minute].
    let mut clock12 = TimePickerState::new(
        time(9, 30, 0),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour12,
                show_seconds: false,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(clock12.active_segment(), TimeSegment::Hour);
    clock12.handle_key(&left, mods, true);
    assert_eq!(clock12.active_segment(), TimeSegment::Meridiem);
    clock12.handle_key(&left, mods, true);
    assert_eq!(clock12.active_segment(), TimeSegment::Meridiem);
    clock12.handle_key(&right, mods, true);
    assert_eq!(clock12.active_segment(), TimeSegment::Hour);
    clock12.handle_key(&right, mods, true);
    assert_eq!(clock12.active_segment(), TimeSegment::Minute);
    clock12.handle_key(&right, mods, true);
    assert_eq!(clock12.active_segment(), TimeSegment::Minute);

    // 24-hour RTL renders visually as `09:30:15`: [Hour, Minute, Second].
    let mut clock24 = TimePickerState::new(
        time(9, 30, 15),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour24,
                show_seconds: true,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(clock24.active_segment(), TimeSegment::Hour);
    clock24.handle_key(&right, mods, true);
    assert_eq!(clock24.active_segment(), TimeSegment::Minute);
    clock24.handle_key(&right, mods, true);
    assert_eq!(clock24.active_segment(), TimeSegment::Second);
    clock24.handle_key(&left, mods, true);
    assert_eq!(clock24.active_segment(), TimeSegment::Minute);
}

#[test]
fn time_digits_advance_in_clock_order_and_backspace_restores_partial_input() {
    let mut picker = TimePickerState::new(time(14, 47, 32), TimePickerOptions::default()).unwrap();
    let key = |picker: &mut TimePickerState, key| {
        let update = picker.handle_key(&key, Modifiers::default(), false);
        assert!(update.handled);
    };
    key(&mut picker, KeyCode::Numpad1);
    assert_eq!(picker.displayed(), time(1, 47, 32));
    key(&mut picker, KeyCode::Backspace);
    assert_eq!(picker.displayed(), time(14, 47, 32));
    for digit in [0, 9, 3, 0] {
        key(&mut picker, KeyCode::Character(digit.to_string().into()));
    }
    assert_eq!(picker.active_segment(), TimeSegment::Minute);
    assert_eq!(picker.displayed(), time(9, 30, 32));
    key(&mut picker, KeyCode::Delete);
    assert_eq!(picker.displayed(), time(9, 0, 32));
    key(&mut picker, KeyCode::Arrow(NavDirection::Left));
    key(&mut picker, KeyCode::Backspace);
    assert_eq!(picker.displayed(), time(0, 0, 32));
    key(&mut picker, KeyCode::Numpad9);
    assert_eq!(picker.active_segment(), TimeSegment::Minute);
    key(&mut picker, KeyCode::Numpad3);
    key(&mut picker, KeyCode::Delete);
    key(&mut picker, KeyCode::Numpad8);
    assert_eq!(picker.displayed(), time(9, 8, 32));
    assert_eq!(phases(picker.cancel()), [EditPhase::Cancel]);
    assert_eq!(picker.displayed(), time(14, 47, 32));
}

#[test]
fn twelve_hour_clock_accepts_localized_meridiems_and_ascii_fallbacks() {
    let mut picker = TimePickerState::new(
        time(9, 0, 0),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour12,
                show_seconds: true,
            },
            labels: fret_datetime::CalendarLocaleLabels {
                am: "Vormittag".into(),
                pm: "Nachmittag".into(),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    for (digit, segment) in [
        (0, TimeSegment::Hour),
        (9, TimeSegment::Minute),
        (6, TimeSegment::Second),
        (5, TimeSegment::Second),
        (9, TimeSegment::Meridiem),
    ] {
        assert!(picker.input_digit(digit).handled);
        assert_eq!(picker.active_segment(), segment);
    }
    for (prefix, hour) in [("n", 21), ("V", 9), ("P", 21), ("a", 9)] {
        assert!(
            picker
                .handle_key(
                    &KeyCode::Character(prefix.into()),
                    Modifiers::default(),
                    false
                )
                .handled
        );
        assert_eq!(picker.displayed(), time(hour, 6, 59));
    }
    assert!(
        !picker
            .handle_key(&KeyCode::Character("x".into()), Modifiers::default(), false)
            .handled
    );
}

#[test]
fn year_backspace_and_bounds_wait_for_segment_completion_or_blur() {
    use fret_datetime::{DateFieldOptions, DateFieldState, DateSegment};
    let mut field = DateFieldState::new(
        Some(date(29)),
        date(1),
        DateFieldOptions {
            constraint: DateConstraint {
                min_date: Some(Date::new(2020, 1, 1).unwrap()),
                max_date: Some(Date::new(2030, 12, 31).unwrap()),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    for digit in [2, 0, 2] {
        assert!(
            !field
                .input_digit(digit)
                .edits()
                .any(|edit| edit.phase == EditPhase::Live)
        );
        assert_eq!(field.validation(), None);
    }
    field.handle_key(&KeyCode::Backspace, Modifiers::default(), false);
    assert_eq!(field.segment_value(DateSegment::Year).value, Some(20));
    assert_eq!(field.segment_value(DateSegment::Day).value, Some(29));
    field.input_digit(2);
    field.input_digit(6);
    assert_eq!(field.active_segment(), DateSegment::Month);
    assert_eq!(field.displayed(), Some(Date::new(2026, 2, 28).unwrap()));
    assert_eq!(field.validation(), None);
    field.handle_key(&KeyCode::Delete, Modifiers::default(), false);
    assert_eq!(field.segment_value(DateSegment::Month).value, None);
    field.revert();
    field.set_active_segment(DateSegment::Year);
    field.input_digit(2);
    assert_eq!(field.validation(), None);
    assert!(phases(field.blur()).is_empty());
    assert_eq!(field.validation(), Some(DateValidationError::OutOfRange));
    for digit in [2, 0, 3] {
        field.input_digit(digit);
        assert_eq!(field.validation(), None);
    }
    field.input_digit(1);
    assert_eq!(field.validation(), Some(DateValidationError::OutOfRange));
}

#[test]
fn composite_clears_stale_errors_and_escape_discards_even_unchanged_prefixes() {
    use fret_datetime::{DateFieldOptions, DateSegment, DateTimePickerError, DateTimePickerState};
    let baseline = date(20).to_datetime(time(9, 30, 0));
    let mut state = DateTimePickerState::new(
        baseline,
        DateFieldOptions::default(),
        CalendarOptions::default(),
        TimePickerOptions {
            min_time: Some(time(9, 15, 0)),
            ..Default::default()
        },
    )
    .unwrap();
    let mods = Modifiers::default();
    state.handle_time_key(&KeyCode::Numpad1, mods, false);
    assert_eq!(
        state.validation(),
        Some(DateTimePickerError::TimeOutOfRange)
    );
    state.set_active_date_segment(DateSegment::Day);
    state.handle_date_key(&KeyCode::Delete, mods, false);
    assert_eq!(state.validation(), None);
    assert!(phases(state.commit()).is_empty());
    assert_eq!(
        state.validation(),
        Some(DateTimePickerError::Date(
            DateValidationError::InvalidFormat(DateTimeParseError::InvalidDate)
        ))
    );
    assert!(state.revert().handled);
    state.set_active_date_segment(DateSegment::Month);
    state.handle_date_key(&KeyCode::Numpad0, mods, false);
    assert!(state.handle_date_key(&KeyCode::Escape, mods, false).handled);
    state.handle_date_key(&KeyCode::Numpad1, mods, false);
    assert_eq!(state.date_field().active_segment(), DateSegment::Month);
    state.handle_time_key(&KeyCode::Numpad1, mods, false);
    state.handle_time_key(&KeyCode::Escape, mods, false);
    state.handle_time_key(&KeyCode::Numpad2, mods, false);
    assert_eq!(state.time_picker().displayed(), time(2, 30, 0));
}

#[test]
fn collapsing_the_calendar_keeps_the_typed_draft_and_escape_reverts_it() {
    let mut picker = date_picker();
    let typed = picker.input("02/2");
    let tx = typed.edits().next().unwrap().tx;
    picker.open_calendar();
    assert!(phases(picker.close_popup()).is_empty());
    assert!(!picker.is_open());
    assert_eq!(picker.edit_session().active_tx(), Some(tx));
    assert_eq!(picker.draft(), "02/2");
    picker.open_calendar();
    assert_eq!(
        phases(picker.handle_calendar_key(&KeyCode::Escape, Modifiers::default(), false)),
        [EditPhase::Cancel]
    );
    assert_eq!(picker.draft(), DateFormatSpec::MDY.format(date(20)));
}

#[test]
fn calendar_escape_steps_down_before_the_picker_cancels() {
    use fret_datetime::{CalendarView, mount::CalendarTarget};
    let mut picker = date_picker();
    picker.input("02/");
    picker.open_calendar();
    for view in [CalendarView::Month, CalendarView::Year] {
        assert!(CalendarTarget::DrillUp.activate_picker(&mut picker).handled);
        assert_eq!(picker.calendar().view(), view);
    }
    for view in [CalendarView::Month, CalendarView::Day] {
        let update = picker.handle_calendar_key(&KeyCode::Escape, Modifiers::default(), false);
        assert!(update.handled);
        assert!(phases(update).is_empty());
        assert_eq!(picker.calendar().view(), view);
        assert!(picker.is_open());
        assert_eq!(picker.draft(), "02/");
    }
    let cancel = picker.handle_calendar_key(&KeyCode::Escape, Modifiers::default(), false);
    assert_eq!(phases(cancel), [EditPhase::Cancel]);
    assert!(!picker.is_open());
}

#[test]
fn shared_meridiem_prefix_accepts_incremental_and_whole_labels() {
    let mut picker = TimePickerState::new(
        time(9, 15, 0),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour12,
                show_seconds: false,
            },
            labels: fret_datetime::CalendarLocaleLabels {
                am: "午前".into(),
                pm: "午後".into(),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    let type_text = |picker: &mut TimePickerState, text: &str| {
        picker
            .handle_key(
                &KeyCode::Character(text.into()),
                Modifiers::default(),
                false,
            )
            .handled
    };
    picker.set_active_segment(TimeSegment::Meridiem);
    for (text, hour) in [
        ("午", 9),
        ("後", 21),
        ("午", 21),
        ("前", 9),
        ("午後", 21),
        ("午前", 9),
    ] {
        assert!(type_text(&mut picker, text));
        assert_eq!(picker.displayed(), time(hour, 15, 0));
    }
    for finish in [
        TimePickerState::commit,
        TimePickerState::blur,
        TimePickerState::cancel,
    ] {
        assert!(type_text(&mut picker, "午"));
        assert!(finish(&mut picker).handled);
        assert!(!type_text(&mut picker, "後"));
    }
    assert!(type_text(&mut picker, "午"));
    picker.set_active_segment(TimeSegment::Hour);
    picker.set_active_segment(TimeSegment::Meridiem);
    assert!(!type_text(&mut picker, "後"));
    assert_eq!(picker.displayed(), time(9, 15, 0));
}
