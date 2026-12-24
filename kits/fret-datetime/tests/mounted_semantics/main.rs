#![forbid(unsafe_code)]

use std::{num::NonZeroU16, time::Duration};

use accesskit_consumer::{NodeRef, Tree};
use fret_a11y::{
    Accessibility, ActionResult, GraftTarget,
    accesskit::{
        Action, ActionData, ActionRequest, AriaCurrent, HasPopup, Invalid, Role, TreeId, TreeUpdate,
    },
};
use fret_base::{PartId, WriteOutcome, WriteRejection};
use fret_core::{
    ActiveInputDevice, EditPhase, InputEvent, KeyStroke, Modifiers, NodeId, PointerButton,
    PointerId, PseudoState, SeatId,
    behaviors::{DismissReason, Layer, LayerKind, Placement},
    input::{InputRoutingVerdict, KeyCode, NavDirection},
    semantics::SemanticActionRequest,
};
use fret_data::{
    DataStore, UiValue,
    patch::{MountDelta, MountOptions},
};
use fret_datetime::{
    CalendarLocaleLabels, CalendarOptions, CalendarSelection, CalendarSelectionMode, CalendarState,
    CalendarView, Date, DateConstraint, DateFieldOptions, DateFieldState, DateFilter,
    DateFormatSpec, DatePickerState, DateRange, DateSegment, DateTimePickerError,
    DateTimePickerState, HourCycle, PickerUpdate, Time, TimeFormatSpec, TimePickerOptions,
    TimePickerState, TimeSegment,
    mount::{
        CalendarTarget, DATETIME_TAGS, DateTimeMount, publish_calendar, publish_date_field,
        publish_date_picker, publish_date_time_picker, publish_time_picker,
    },
};
use fret_test::FretTester;

const SKIN: &str = r#"@fret(1)
struct Day {
    date: String; column: Int; day: String; label: String;
    in_current_month: Bool; is_today: Bool; is_disabled: Bool; is_selected: Bool;
    is_range_start: Bool; is_range_end: Bool; is_in_range: Bool;
    is_in_preview_range: Bool; is_focused: Bool;
    joins_before: Bool; joins_after: Bool;
}
struct Week { key: String; cells: List<Day> }
struct Weekday { short: String; full: String }
struct CalendarMonthView { month: String; label: String; rows: List<Week> }
struct CalendarView {
    month: String; label: String; weekdays: List<Weekday>; rows: List<Week>;
    mode: String; jump: String?; visible_months: Int; month_name: String; year: String;
    months: List<CalendarMonthView>;
}
struct PresetView {
    preset_today: Bool; preset_last_7_days: Bool; preset_last_30_days: Bool; preset_this_quarter: Bool;
}
struct DateView {
    open: Bool; draft: String; invalid: Bool; error: String?; value: String?;
    presets: PresetView?; range_presets: Bool;
}
struct Segment { key: String; text: String; value: Int; min: Int; max: Int; step: Int; active: Bool }
struct Slot { time: String; label: String }
struct TimeView { value: String; text: String; segments: List<Segment>; slots: List<Slot>; invalid: Bool = false }

extern readonly calendar_view: CalendarView = "datetime.calendar"
extern readonly date_view: DateView = "datetime.date"
extern readonly time_view: TimeView = "datetime.time"

skin CalendarDay(today: Bool) {
    when today { bg: #e0efff }
    when .disabled { opacity: 0.45 }
}

component OtherControl() wraps headless::Button {
    row(a11y_label: "Other control") {
        text("Other control", selectable: false, a11y: .decorative)
    }
}

component ValidationAlert(message: String, ...root: Props<A11y>) {
    frame(role: .alert, a11y_label: message, ...root) {
        text(message, selectable: false, a11y: .decorative)
    }
}

component CalendarFixture(view: CalendarView) wraps headless::Calendar {
    col {
        frame(w: 50px, h: 24px) as part previous_month {
            text("Previous", selectable: false, a11y: .decorative)
        }
        frame(w: 50px, h: 24px) as part next_month {
            text("Next", selectable: false, a11y: .decorative)
        }
        col(described_by: len(view.weekdays) > 0 ? &weekdays : null) as part grid {
            if len(view.weekdays) > 0 {
                row &weekdays(role: .row) {
                    for weekday in view.weekdays key weekday.full {
                        text(weekday.short, role: .columnheader, a11y_label: weekday.full, selectable: false)
                    }
                }
            }
            for week in view.rows key week.key {
                row(item_key: week.key) as part week {
                    for day in week.cells key day.date @bounded(max: 7) {
                        frame(w: 24px, h: 24px, item_key: day.date, skin: CalendarDay(today: day.is_today)) as part day {
                            text(day.day, selectable: false, a11y: .decorative)
                        }
                    }
                }
            }
        }
    }
}

component DatePickerFixture(view: DateView, calendar: CalendarView) wraps headless::DatePicker {
    col {
        text_input(w: 180px, h: 24px, a11y_label: "Start date") as part input
        col(a11y_label: "Choose a start date") as part dialog {
            text(calendar.label, selectable: false, a11y: .decorative)
            CalendarFixture(view: calendar)
        }
        if view.invalid {
            ValidationAlert(message: view.error ?? "")
        }
    }
}

component TimePickerFixture(view: TimeView) wraps headless::TimePicker {
    col {
        frame(w: 40px, h: 24px, a11y_label: "Start hour") as part hour
        frame(w: 40px, h: 24px) as part minute
        frame(w: 40px, h: 24px) as part second
        frame(w: 40px, h: 24px) as part meridiem
        text(view.text, selectable: false, a11y: .decorative)
    }
}

export component PickerSkin() {
    col(bg: #fff) {
        OtherControl()
        DatePickerFixture(view: date_view, calendar: calendar_view)
        TimePickerFixture(view: time_view)
    }
}

export component CalendarSkin() {
    CalendarFixture(view: calendar_view)
}

struct DateSegmentView { key: String; text: String; value: Int?; min: Int; max: Int; step: Int; active: Bool }
struct DateFieldView { value: String?; separator: String; segments: List<DateSegmentView>; invalid: Bool; error: String? }
struct DateTimePickerView { value: String; draft: String?; date: DateFieldView; time: TimeView; calendar: CalendarView; invalid: Bool; error: String? }
extern readonly field_view: DateFieldView = "datetime.field"
extern readonly composite_view: DateTimePickerView = "datetime.composite"

component DateFieldFixture(view: DateFieldView) wraps headless::DateField {
    col(a11y_label: "Start date") {
        row {
            frame(w: 40px, h: 24px) as part date_day {
                text(view.segments[0]?.text ?? "", selectable: false, a11y: .decorative)
            }
            frame(w: 40px, h: 24px) as part month
            frame(w: 40px, h: 24px) as part year
        }
        if view.invalid {
            frame(role: .alert, a11y_label: view.error ?? "") as part error {
                text(view.error ?? "", selectable: false, a11y: .decorative)
            }
        }
    }
}

component DateTimePickerFixture(view: DateTimePickerView) wraps headless::DateTimePicker {
    col {
        row {
            frame(w: 40px, h: 24px) as part year
            frame(w: 40px, h: 24px) as part month
            frame(w: 40px, h: 24px) as part date_day
            frame(w: 40px, h: 24px) as part hour
            frame(w: 40px, h: 24px) as part minute
        }
        if view.date.invalid {
            ValidationAlert(message: view.date.error ?? "") as part date_error: Skin<A11y>
        }
        if view.invalid && !view.date.invalid {
            ValidationAlert(message: view.error ?? "") as part time_error: Skin<A11y>
        }
        frame(w: 110px, h: 24px) as part drill_up {
            text(view.calendar.label, selectable: false, a11y: .decorative)
        }
        frame(w: 50px, h: 24px) as part next_month {
            text("Next", selectable: false, a11y: .decorative)
        }
        col as part grid {
            for week in view.calendar.rows key week.key {
                row(item_key: week.key) as part week {
                    for day in week.cells key day.date @bounded(max: 7) {
                        frame(w: 30px, h: 24px, item_key: day.date) as part day {
                            text(day.day, selectable: false, a11y: .decorative)
                        }
                    }
                }
            }
        }
    }
}

export component SegmentedSkin() {
    col(bg: #fff) {
        DateFieldFixture(view: field_view)
        DateTimePickerFixture(view: composite_view)
    }
}
"#;

fn date(day: i8) -> Date {
    Date::new(2024, 2, day).unwrap()
}

fn lookup<'a>(bridge: &Accessibility, live: &'a Tree, node: NodeId) -> NodeRef<'a> {
    live.state()
        .node_by_tree_local_id(bridge.published_id(node).unwrap(), TreeId::ROOT)
        .unwrap()
}

fn request(node: NodeRef<'_>, action: Action, data: Option<ActionData>) -> ActionRequest {
    let (target_node, target_tree) = node.locate();
    ActionRequest {
        action,
        target_node,
        target_tree,
        data,
    }
}

fn widget(result: ActionResult) -> SemanticActionRequest {
    match result {
        ActionResult::Widget(request) => request,
        other => panic!("expected a controller request, got {other:?}"),
    }
}

fn updates(tester: &mut FretTester, bridge: &mut Accessibility) -> Vec<TreeUpdate> {
    tester.pump(Duration::ZERO).unwrap();
    let mut text = std::mem::take(tester.text_cache());
    let updates = bridge.update(
        &tester.tree,
        tester.root(),
        &mut text,
        GraftTarget {
            tree_id: TreeId::ROOT,
            scale: 1.0,
        },
    );
    *tester.text_cache() = text;
    updates
}

fn apply(tester: &mut FretTester, bridge: &mut Accessibility, live: &mut Tree) {
    let updates = updates(tester, bridge);
    assert!(!updates.is_empty());
    for update in updates {
        live.update_and_process_changes(update, &mut IgnoreChanges);
    }
}

struct IgnoreChanges;

impl accesskit_consumer::TreeChangeHandler for IgnoreChanges {
    fn node_added(&mut self, _: &NodeRef<'_>) {}
    fn node_removed(&mut self, _: &NodeRef<'_>) {}
    fn node_updated(&mut self, _: &NodeRef<'_>, _: &NodeRef<'_>) {}
    fn focus_moved(&mut self, _: Option<&NodeRef<'_>>, _: Option<&NodeRef<'_>>) {}
}

fn atomic_commit<T: Copy + std::fmt::Debug + PartialEq>(
    update: PickerUpdate<T>,
) -> fret_datetime::PickerEdit<T> {
    assert!(update.handled);
    let [begin, commit]: [_; 2] = update.edits().collect::<Vec<_>>().try_into().unwrap();
    assert_eq!(
        (begin.phase, commit.phase),
        (EditPhase::Begin, EditPhase::Commit)
    );
    assert_eq!(begin.tx, commit.tx);
    assert_eq!(begin.key, commit.key);
    assert_eq!(begin.baseline, commit.baseline);
    commit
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

mod accessibility;
mod calendar;
mod composite;
mod pickers;
mod segments;
