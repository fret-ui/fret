use std::{num::NonZeroU16, time::Duration};

use accesskit_consumer::{NodeRef, Tree};
use fret_a11y::{
    Accessibility, ActionResult, GraftTarget,
    accesskit::{Action, ActionData, ActionRequest, AriaCurrent, HasPopup, Invalid, Role, TreeId},
};
use fret_base::PartId;
use fret_core::{
    EditPhase, InputEvent, KeyStroke, Modifiers, NodeId, PseudoState, SeatId, UiAction,
    input::{KeyCode, NavDirection},
    layout::{Direction, ViewportMetrics},
    semantics::{SemanticActionRequest, SemanticsRole},
};
use fret_data::DataStore;
use fret_datetime::{
    CalendarLocaleLabels, CalendarOptions, CalendarSelection, CalendarSelectionMode, CalendarState,
    Date, DateConstraint, DateFieldOptions, DateFieldState, DateFilter, DateFormatSpec,
    DatePickerState, DateRange, DateSegment, DateTimePickerError, DateTimePickerState,
    DateValidationError, HourCycle, Time, TimeFormatSpec, TimePickerOptions, TimePickerState,
    TimeSegment,
    mount::{
        CalendarTarget, DATETIME_TAGS, DateTimeMount, publish_calendar, publish_date_field,
        publish_date_picker, publish_date_time_picker, publish_time_picker,
    },
};
use fret_test::{Finder, FretTester};

use super::common::IgnoreChanges;
use crate::cpu_preview;
use crate::craft_harness::{INTER, color_contrast, mount_tracked, register_fonts};

const FRAME: Duration = Duration::from_millis(16);
const MONTH: &str = "test.month";
const DATE_PICKER: &str = "test.date";
const TIME_PICKER: &str = "test.time";

fn mount(theme: &str, rtl: bool, size: (f32, f32), body: &str, store: DataStore) -> FretTester {
    let direction = if rtl { "rtl" } else { "ltr" };
    let theme = theme.replace('-', "_");
    let source = format!(
        r#"@fret(1)
import "@fret_ui/app"
import {{ {theme} }} from "@fret_ui/app/themes"
extern readonly month: CalendarView = "{MONTH}"
extern readonly date: DatePickerView = "{DATE_PICKER}"
extern readonly time: TimePickerView = "{TIME_PICKER}"
extern readonly field: DateFieldView
extern readonly composite: DateTimePickerView
action dismiss()
action choose(String)
export component Main() {{
    col(w: 100vw, h: 100vh, bg: $AppTokens.surface.base, pad: 20px, direction: .{direction})
        @theme(apply: {theme}) {{
        {body}
    }}
}}

"#
    );
    mount_asset(
        crate::package_fixtures::fixture(&source),
        "Main",
        size,
        store,
    )
}

fn mount_asset(
    blueprint: fret_data::UiBlueprint,
    entry: &str,
    size: (f32, f32),
    store: DataStore,
) -> FretTester {
    let tags = [
        fret_base::CONTROL_TAGS,
        DATETIME_TAGS,
        &[fret_table::DATA_TABLE_TAG, fret_grid::DATA_GRID_TAG],
    ]
    .concat();
    let mut ui = mount_tracked(blueprint, entry, size, &tags, store);
    register_fonts(&mut ui, &[INTER]);
    ui
}

fn bind(ui: &mut FretTester, tag: &str) -> DateTimeMount {
    ui.with_mount(|tree, _, _, mounted| {
        let root = mounted
            .live_nodes()
            .find(|&node| mounted.tag(node) == Some(tag))
            .unwrap();
        DateTimeMount::bind(tree, mounted, root).unwrap()
    })
    .unwrap()
}

fn part(mounted: &DateTimeMount, name: &'static str) -> NodeId {
    mounted.parts().part(PartId(name)).unwrap()
}

fn flush(ui: &mut FretTester, mounts: &mut [&mut DateTimeMount]) {
    ui.with_mount(|tree, store, base, mounted| {
        base.flush_with_mount_deltas(tree, store, mounted, |tree, _, mounted, delta| {
            for parts in &mut *mounts {
                parts.sync(tree, mounted, delta);
            }
        })
        .unwrap();
    })
    .unwrap();
}

fn put_calendar(store: &mut DataStore, state: &CalendarState, labels: &CalendarLocaleLabels) {
    let path = store.path(MONTH);
    publish_calendar(store, path, state, labels);
}

fn project_calendar(
    ui: &mut FretTester,
    mount: &DateTimeMount,
    state: &CalendarState,
    labels: &CalendarLocaleLabels,
) {
    ui.with_mount(|tree, store, _, mounted| {
        assert!(mount.project_calendar(tree, store, mounted, state, labels));
    })
    .unwrap();
    ui.settle(FRAME, 60).unwrap();
}

fn center(ui: &FretTester, node: NodeId) -> [f32; 2] {
    let bounds = ui.tree.visual_bounds(node).unwrap();
    [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height / 2.0,
    ]
}

fn focus(ui: &mut FretTester, node: NodeId) {
    key(ui, KeyCode::Tab);
    assert!(
        ui.tree
            .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, node)
    );
    ui.settle(FRAME, 60).unwrap();
    assert!(
        ui.tree
            .pseudo_state(node)
            .contains(PseudoState::FOCUS_VISIBLE)
    );
}

fn key(ui: &mut FretTester, key: KeyCode) -> Option<NodeId> {
    let stroke = KeyStroke::logical(key, Modifiers::default());
    let response = ui.dispatch_raw(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    ui.dispatch_raw(InputEvent::KeyUp { stroke });
    response.target
}

struct LiveAccess {
    bridge: Accessibility,
    tree: Tree,
}

impl LiveAccess {
    fn new(ui: &mut FretTester) -> Self {
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let [initial] = Self::updates(ui, &mut bridge).try_into().unwrap();
        Self {
            bridge,
            tree: Tree::new(initial, true),
        }
    }

    fn updates(
        ui: &mut FretTester,
        bridge: &mut Accessibility,
    ) -> Vec<fret_a11y::accesskit::TreeUpdate> {
        ui.pump(Duration::ZERO).unwrap();
        let mut text = std::mem::take(ui.text_cache());
        let updates = bridge.update(
            &ui.tree,
            ui.root(),
            &mut text,
            GraftTarget {
                tree_id: TreeId::ROOT,
                scale: 1.0,
            },
        );
        *ui.text_cache() = text;
        updates
    }

    fn update(&mut self, ui: &mut FretTester) {
        for update in Self::updates(ui, &mut self.bridge) {
            self.tree
                .update_and_process_changes(update, &mut IgnoreChanges);
        }
    }

    fn node(&self, node: NodeId) -> Option<NodeRef<'_>> {
        self.tree
            .state()
            .node_by_tree_local_id(self.bridge.published_id(node)?, TreeId::ROOT)
    }

    fn action(
        &self,
        ui: &mut FretTester,
        node: NodeId,
        action: Action,
        data: Option<ActionData>,
    ) -> SemanticActionRequest {
        let (target_node, target_tree) = self.node(node).unwrap().locate();
        let request = ActionRequest {
            action,
            target_node,
            target_tree,
            data,
        };
        match self.bridge.action(&mut ui.tree, request) {
            ActionResult::Widget(request) => request,
            other => panic!("expected an action for a datetime controller, got {other:?}"),
        }
    }
}

fn feb(day: i8) -> Date {
    Date::new(2024, 2, day).unwrap()
}

#[test]
fn official_calendar_projects_keyed_days_and_mirrors_navigation() {
    let labels = CalendarLocaleLabels::default();
    for (theme, rtl, name) in [
        ("light", false, "calendar-light"),
        ("dark", false, "calendar-dark"),
        ("high-contrast", false, "calendar-high-contrast"),
        ("light", true, "calendar-rtl"),
    ] {
        let mut state = CalendarState::new(
            feb(14),
            CalendarOptions {
                today: Some(feb(14)),
                constraint: DateConstraint {
                    filter: Some(DateFilter::Set([feb(7)].into())),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(state.set_selection(CalendarSelection::Single(feb(14))));
        let mut store = DataStore::new();
        put_calendar(&mut store, &state, &labels);
        let mut ui = mount(theme, rtl, (392.0, 380.0), "Calendar(view: month)", store);
        let mut calendar = bind(&mut ui, "calendar");
        let grid = part(&calendar, "grid");
        project_calendar(&mut ui, &calendar, &state, &labels);
        focus(&mut ui, grid);
        let mut live = LiveAccess::new(&mut ui);
        let accessible_grid = live.node(grid).unwrap();
        assert_eq!(accessible_grid.role(), Role::Grid);
        assert_eq!(accessible_grid.data().column_count(), Some(7));
        let month = accessible_grid.children().next().unwrap();
        assert_eq!(month.children().count(), 7);
        let header_row = month.children().next().unwrap();
        assert!(
            header_row
                .children()
                .all(|cell| cell.role() == Role::ColumnHeader)
        );
        let today = live.tree.state().focus().unwrap();
        assert_eq!(
            today.label().as_deref(),
            Some("Wednesday, February 14, 2024")
        );
        assert_eq!(today.is_selected(), Some(true));
        assert_eq!(today.data().aria_current(), Some(AriaCurrent::Date));
        {
            let day = super::common::unique(&ui, Finder::Label("Wednesday, February 14, 2024"));
            let mark = ui.tree.find_by_key(day, "today_mark").unwrap();
            let cap = ui.tree.find_by_key(day, "calendar_cap").unwrap();
            let label = ui
                .tree
                .children(day)
                .iter()
                .copied()
                .find(|&node| ui.tree.text_content(node).is_some())
                .unwrap();
            let ink = ui.tree.style(label).unwrap().text_color;
            assert_eq!(ui.tree.style(mark).unwrap().background, ink);
            assert!(ui.tree.is_painted(mark));
            let style = ui.tree.style(cap).unwrap();
            let ring = style.decoration.unwrap();
            let contrast = |ink| color_contrast(ink, style.background);
            assert!(ring.ring_width >= 2.0 && ring.ring_color.a == 1.0);
            assert!(contrast(ring.ring_color) >= 3.0);
            assert!(contrast(ink) >= if theme == "high-contrast" { 7.0 } else { 4.5 });
        }
        let row = month.children().next().unwrap();
        let first = row.children().next().unwrap().bounding_box().unwrap();
        let last = row.children().next_back().unwrap().bounding_box().unwrap();
        assert_eq!(first.x0 > last.x0, rtl);
        let disabled = month
            .children()
            .flat_map(|row| row.children())
            .find(|day| day.is_disabled())
            .unwrap();
        assert_eq!(
            disabled.label().as_deref(),
            Some("Wednesday, February 7, 2024")
        );
        assert!(!disabled.data().supports_action(Action::Click));

        let previous = part(&calendar, "previous_month");
        let next = part(&calendar, "next_month");
        assert_eq!(
            ui.tree.bounds(previous).unwrap().x > ui.tree.bounds(next).unwrap().x,
            rtl
        );
        let right = KeyCode::Arrow(NavDirection::Right);
        assert_eq!(key(&mut ui, right.clone()), Some(grid));
        state.handle_key(&right, Modifiers::default(), rtl);
        assert_eq!(state.focused_date(), feb(if rtl { 13 } else { 15 }));
        put_calendar(&mut ui.store, &state, &labels);
        flush(&mut ui, &mut [&mut calendar]);
        project_calendar(&mut ui, &calendar, &state, &labels);
        cpu_preview::write(&ui, name);

        live.update(&mut ui);
        let request = live.action(&mut ui, next, Action::Click, None);
        let target = ui
            .with_mount(|tree, store, _, mounted| {
                calendar.calendar_action(tree, store, mounted, request)
            })
            .unwrap();
        assert_eq!(
            target,
            Some(CalendarTarget::Page {
                forward: true,
                larger: false
            })
        );
        target.unwrap().activate(&mut state);
        put_calendar(&mut ui.store, &state, &labels);
        flush(&mut ui, &mut [&mut calendar]);
        project_calendar(&mut ui, &calendar, &state, &labels);
        live.update(&mut ui);
        assert_eq!(part(&calendar, "grid"), grid);
        assert_eq!(
            live.node(grid).unwrap().label().as_deref(),
            Some("March 2024")
        );
    }
}

#[test]
fn official_calendar_renders_exact_rows_and_range_preview() {
    let labels = CalendarLocaleLabels::default();
    let mut state = CalendarState::new(
        feb(12),
        CalendarOptions {
            fixed_weeks: false,
            selection_mode: CalendarSelectionMode::Range,
            today: Some(feb(20)),
            ..Default::default()
        },
    );
    state.click_date(feb(8));
    state.hover_date(Some(feb(16)));
    let mut store = DataStore::new();
    put_calendar(&mut store, &state, &labels);
    let mut ui = mount(
        "light",
        false,
        (392.0, 492.0),
        "Calendar(view: month)",
        store,
    );
    let mut calendar = bind(&mut ui, "calendar");
    project_calendar(&mut ui, &calendar, &state, &labels);
    let mut live = LiveAccess::new(&mut ui);
    let grid = part(&calendar, "grid");
    assert_eq!(
        live.node(grid)
            .unwrap()
            .children()
            .next()
            .unwrap()
            .children()
            .count(),
        6
    );
    assert!(live.node(grid).unwrap().data().is_multiselectable());
    assert_eq!(
        calendar
            .parts()
            .nodes(PartId("day"))
            .filter(|&node| ui.tree.state_attr(node, "data-preview") == Some("true"))
            .count(),
        9
    );
    cpu_preview::write(&ui, "calendar-range-preview");

    state.click_date(feb(16));
    assert_eq!(
        state.selection(),
        CalendarSelection::Range(DateRange::new(feb(8), feb(16)))
    );
    put_calendar(&mut ui.store, &state, &labels);
    flush(&mut ui, &mut [&mut calendar]);
    project_calendar(&mut ui, &calendar, &state, &labels);
    live.update(&mut ui);
    let grid = live.node(grid).unwrap();
    assert_eq!(
        grid.children()
            .next()
            .unwrap()
            .children()
            .flat_map(|row| row.children())
            .filter(|day| day.is_selected() == Some(true))
            .count(),
        9
    );
    cpu_preview::write(&ui, "calendar-range");

    let mut viewport = ViewportMetrics::new([392.0, 492.0]);
    viewport.root_font_size *= 2.0;
    ui.set_viewport(viewport);
    ui.settle(FRAME, 60).unwrap();
    cpu_preview::write(&ui, "calendar-text-scale-2");
}

fn put_date_picker(store: &mut DataStore, picker: &DatePickerState, labels: &CalendarLocaleLabels) {
    let path = store.path(DATE_PICKER);
    publish_date_picker(store, path, picker);
    put_calendar(store, picker.calendar(), labels);
}

#[test]
fn official_date_picker_anchors_and_routes_live_accesskit_edits() {
    let labels = CalendarLocaleLabels::default();
    let mut state = CalendarState::new(feb(14), CalendarOptions::default());
    assert!(state.set_selection(CalendarSelection::Single(feb(14))));
    let mut picker = DatePickerState::new(state, DateFormatSpec::ISO);
    let mut store = DataStore::new();
    put_date_picker(&mut store, &picker, &labels);
    let mut ui = mount(
        "light",
        false,
        (432.0, 454.0),
        r#"DatePicker(view: date, calendar_view: month, label: "Visit date") {
    on dismiss => emit dismiss()
}"#,
        store,
    );
    let mut date = bind(&mut ui, "date_picker");
    let mut calendar = bind(&mut ui, "calendar");
    let input = part(&date, "input");
    let trigger = part(&date, "trigger");
    let dialog = part(&date, "dialog");
    let grid = part(&calendar, "grid");
    let project = |ui: &mut FretTester,
                   date: &mut DateTimeMount,
                   calendar: &mut DateTimeMount,
                   state: &DatePickerState| {
        put_date_picker(&mut ui.store, state, &labels);
        flush(ui, &mut [date, calendar]);
        assert!(date.project_date_picker(&mut ui.tree, state));
        project_calendar(ui, calendar, state.calendar(), &labels);
    };
    project(&mut ui, &mut date, &mut calendar, &picker);
    let mut live = LiveAccess::new(&mut ui);
    let combo = live.node(input).unwrap();
    assert_eq!(combo.role(), Role::EditableComboBox);
    assert_eq!(combo.label().as_deref(), Some("Visit date"));
    assert_eq!(combo.value().as_deref(), Some("2024-02-14"));
    assert_eq!(combo.data().has_popup(), Some(HasPopup::Dialog));
    assert_eq!(combo.data().is_expanded(), Some(false));
    assert!(live.node(dialog).is_none());

    let request = live.action(&mut ui, trigger, Action::Click, None);
    let opened = date.date_picker_action(&ui.tree, &mut picker, request);
    assert!(opened.handled);
    assert_eq!(opened.edits().count(), 0);
    assert!(picker.is_open());
    project(&mut ui, &mut date, &mut calendar, &picker);
    focus(&mut ui, grid);
    live.update(&mut ui);
    let popup = live.node(dialog).unwrap();
    assert_eq!(popup.role(), Role::Dialog);
    let (popup_id, popup_tree) = popup.locate();
    assert_eq!(live.node(input).unwrap().data().controls(), &[popup_id]);
    let field = date.bounds(&ui.tree, input).unwrap();
    let popup = date.bounds(&ui.tree, dialog).unwrap();
    assert!((popup.x - field.x).abs() <= 1.0 && popup.y >= field.y + field.height);
    cpu_preview::write(&ui, "date-picker-open");

    let choice = calendar
        .parts()
        .nodes(PartId("day"))
        .find(|&node| {
            live.node(node).unwrap().label().as_deref() == Some("Friday, February 16, 2024")
        })
        .unwrap();
    let point = center(&ui, choice);
    assert_eq!(calendar.part_at(&ui.tree, ui.root(), point), Some(choice));
    let request = live.action(&mut ui, choice, Action::Click, None);
    let target = ui
        .with_mount(|tree, store, _, mounted| {
            calendar.calendar_action(tree, store, mounted, request)
        })
        .unwrap()
        .unwrap();
    assert_eq!(target, CalendarTarget::Day(feb(16)));
    let phases: Vec<_> = target
        .activate_picker(&mut picker)
        .edits()
        .map(|edit| edit.phase)
        .collect();
    assert_eq!(phases, [EditPhase::Begin, EditPhase::Commit]);
    project(&mut ui, &mut date, &mut calendar, &picker);
    assert_eq!(picker.draft(), "2024-02-16");
    assert_eq!(date.editor_text(&ui.tree), Some("2024-02-16"));
    focus(&mut ui, input);
    assert_eq!(date.editor_text(&ui.tree), Some("2024-02-16"));
    live.update(&mut ui);
    assert!(live.node(dialog).is_none());
    assert!(
        live.tree
            .state()
            .node_by_tree_local_id(popup_id, popup_tree)
            .is_none()
    );
    assert_eq!(
        live.node(input).unwrap().value().as_deref(),
        Some("2024-02-16")
    );

    let request = live.action(
        &mut ui,
        input,
        Action::SetValue,
        Some(ActionData::Value("2025-02-29".into())),
    );
    assert!(
        date.date_picker_action(&ui.tree, &mut picker, request)
            .handled
    );
    assert_eq!(key(&mut ui, KeyCode::Enter), Some(input));
    assert!(
        picker
            .handle_key(&KeyCode::Enter, Modifiers::default())
            .handled
    );
    project(&mut ui, &mut date, &mut calendar, &picker);
    live.update(&mut ui);
    ui.store.set_system_locale(Some("de"), Direction::Ltr);
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        crate::craft_harness::find_plain_text(
            &ui.tree,
            "Geben Sie ein gültiges gregorianisches Datum ein."
        )
        .is_some()
    );
    let combo = live.node(input).unwrap();
    assert_eq!(combo.data().invalid(), Some(Invalid::True));
    assert_eq!(combo.value().as_deref(), Some("2025-02-29"));
    let error = crate::package_fixtures::part(&ui, "error");
    assert_eq!(live.node(error).unwrap().role(), Role::Alert);
    assert_eq!(
        combo.data().error_message(),
        Some(live.node(error).unwrap().locate().0)
    );
    cpu_preview::write(&ui, "date-picker-invalid");
}

fn time(hour: i8, minute: i8) -> Time {
    Time::new(hour, minute, 0, 0).unwrap()
}

#[test]
fn read_only_date_time_picker_rejects_live_and_queued_day_clicks_but_can_browse() {
    let labels = CalendarLocaleLabels::default();
    let baseline = feb(29).to_datetime(time(13, 7));
    let selected = Date::new(2024, 3, 1).unwrap().to_datetime(baseline.time());
    let mut state = DateTimePickerState::new(
        baseline,
        DateFieldOptions::default(),
        CalendarOptions::default(),
        TimePickerOptions::default(),
    )
    .unwrap();
    let mut store = DataStore::new();
    let path = store.path("composite");
    publish_date_time_picker(&mut store, path, &state, &labels);
    let mut ui = mount(
        "light",
        false,
        (480.0, 600.0),
        "DateTimePicker(view: composite)",
        store,
    );
    let picker = bind(&mut ui, "date_time_picker");
    let project = |ui: &mut FretTester, state: &DateTimePickerState| {
        ui.with_mount(|tree, store, _, mounted| {
            assert!(picker.project_date_time_picker(tree, store, mounted, state, &labels));
        })
        .unwrap();
        ui.settle(FRAME, 60).unwrap();
    };
    let dispatch = |ui: &mut FretTester, state: &mut DateTimePickerState, request| {
        ui.with_mount(|tree, store, _, mounted| {
            picker.date_time_picker_action(tree, store, mounted, state, request)
        })
        .unwrap()
    };
    project(&mut ui, &state);
    focus(&mut ui, part(&picker, "grid"));
    let mut live = LiveAccess::new(&mut ui);
    let day = super::common::unique(&ui, Finder::Label("Friday, March 1, 2024"));
    let click = live.action(&mut ui, day, Action::Click, None);
    let update = dispatch(&mut ui, &mut state, click);
    assert!(
        update
            .edits()
            .any(|edit| edit.phase == EditPhase::Live && edit.value == selected)
    );
    assert!(
        state
            .blur()
            .edits()
            .any(|edit| edit.phase == EditPhase::Commit && edit.value == selected)
    );
    assert_eq!(state.value(), selected);

    state.sync_external(baseline).unwrap();
    ui.tree
        .set_pseudo_state(picker.parts().root(), PseudoState::READ_ONLY, true);
    let queued = dispatch(&mut ui, &mut state, click);
    assert!(!queued.handled && queued.edits().count() == 0);
    project(&mut ui, &state);
    live.update(&mut ui);
    let cell = live.node(day).unwrap();
    assert!(!cell.data().supports_action(Action::Click));
    let (target_node, target_tree) = cell.locate();
    let request = ActionRequest {
        action: Action::Click,
        target_node,
        target_tree,
        data: None,
    };
    assert!(matches!(
        live.bridge.action(&mut ui.tree, request),
        ActionResult::Ignored
    ));
    assert_eq!(dispatch(&mut ui, &mut state, click).edits().count(), 0);
    assert_eq!(state.displayed(), Some(baseline));
    assert_eq!(
        state.calendar().selection(),
        CalendarSelection::Single(baseline.date())
    );
    assert_eq!(state.blur().edits().count(), 0);
    for name in ["next_month", "next_year", "drill_up"] {
        let button = part(&picker, name);
        assert!(
            live.node(button)
                .unwrap()
                .data()
                .supports_action(Action::Click)
        );
        let request = live.action(&mut ui, button, Action::Click, None);
        let update = dispatch(&mut ui, &mut state, request);
        assert!(update.handled && update.edits().count() == 0);
    }
    assert_eq!(state.calendar().month(), Date::new(2025, 3, 1).unwrap());
    assert_eq!(state.calendar().view(), fret_datetime::CalendarView::Month);
    assert_eq!(state.value(), baseline);
}

#[test]
fn official_segment_errors_follow_validation_and_clear_in_accesskit() {
    let labels = CalendarLocaleLabels::default();
    let date = feb(14);
    let options = DateFieldOptions {
        constraint: DateConstraint {
            max_date: Some(date),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut field = DateFieldState::new(Some(date), date, options.clone()).unwrap();
    let mut picker = DateTimePickerState::new(
        date.to_datetime(time(9, 30)),
        options,
        CalendarOptions::default(),
        TimePickerOptions {
            min_time: Some(time(9, 0)),
            ..Default::default()
        },
    )
    .unwrap();
    let mut store = DataStore::new();
    let field_path = store.path("field");
    let picker_path = store.path("composite");
    assert!(publish_date_field(&mut store, field_path, &field));
    assert!(publish_date_time_picker(
        &mut store,
        picker_path,
        &picker,
        &labels
    ));
    let mut ui = mount(
        "light",
        false,
        (480.0, 520.0),
        "DateField(view: field)\nDateTimePicker(view: composite)",
        store,
    );
    let mut field_mount = bind(&mut ui, "date_field");
    let mut picker_mount = bind(&mut ui, "date_time_picker");
    let field_day = part(&field_mount, "date_day");
    let picker_day = part(&picker_mount, "date_day");
    let picker_hour = part(&picker_mount, "hour");
    let project_picker =
        |ui: &mut FretTester, mount: &mut DateTimeMount, picker: &DateTimePickerState| {
            publish_date_time_picker(&mut ui.store, picker_path, picker, &labels);
            flush(ui, &mut [mount]);
            ui.with_mount(|tree, store, _, mounted| {
                assert!(mount.project_date_time_picker(tree, store, mounted, picker, &labels));
            })
            .unwrap();
        };
    assert!(field_mount.project_date_field(&mut ui.tree, &field));
    project_picker(&mut ui, &mut picker_mount, &picker);
    let mut native = LiveAccess::new(&mut ui);
    let linked = |native: &LiveAccess, segment, error| {
        let segment = native.node(segment).unwrap();
        assert_eq!(segment.data().invalid(), Some(Invalid::True));
        assert_eq!(
            segment.data().error_message(),
            Some(native.node(error).unwrap().locate().0)
        );
    };

    ui.store.set_system_locale(Some("fr"), Direction::Ltr);
    focus(&mut ui, field_day);
    assert!(field.set_segment_value(DateSegment::Day, 15).handled);
    assert_eq!(field.validation(), Some(DateValidationError::OutOfRange));
    assert!(publish_date_field(&mut ui.store, field_path, &field));
    flush(&mut ui, &mut [&mut field_mount]);
    assert!(field_mount.project_date_field(&mut ui.tree, &field));
    let field_error = part(&field_mount, "error");
    native.update(&mut ui);
    linked(&native, field_day, field_error);
    assert_eq!(
        ui.tree.text_content(field_error).unwrap().as_str(),
        "La date est hors des limites autorisées."
    );

    assert!(field.set_segment_value(DateSegment::Day, 14).handled);
    assert!(publish_date_field(&mut ui.store, field_path, &field));
    flush(&mut ui, &mut [&mut field_mount]);
    assert!(field_mount.project_date_field(&mut ui.tree, &field));
    native.update(&mut ui);
    assert_eq!(native.node(field_day).unwrap().data().error_message(), None);
    assert!(native.node(field_error).is_none());

    focus(&mut ui, picker_day);
    picker.set_active_date_segment(DateSegment::Day);
    let up = KeyCode::Arrow(NavDirection::Up);
    let down = KeyCode::Arrow(NavDirection::Down);
    assert!(
        picker
            .handle_date_key(&up, Modifiers::default(), false)
            .handled
    );
    assert_eq!(
        picker.validation(),
        Some(DateTimePickerError::Date(DateValidationError::OutOfRange))
    );
    project_picker(&mut ui, &mut picker_mount, &picker);
    let date_error = part(&picker_mount, "date_error");
    native.update(&mut ui);
    linked(&native, picker_day, date_error);
    assert_eq!(
        native.node(picker_hour).unwrap().data().error_message(),
        None
    );

    assert!(picker.set_active_time_segment(TimeSegment::Hour));
    assert!(
        picker
            .handle_time_key(&KeyCode::Character("8".into()), Modifiers::default(), false)
            .handled
    );
    assert!(
        picker
            .handle_date_key(&down, Modifiers::default(), false)
            .handled
    );
    assert_eq!(
        picker.validation(),
        Some(DateTimePickerError::TimeOutOfRange)
    );
    focus(&mut ui, picker_hour);
    project_picker(&mut ui, &mut picker_mount, &picker);
    assert!(picker_mount.parts().part(PartId("date_error")).is_none());
    let time_error = part(&picker_mount, "time_error");
    native.update(&mut ui);
    linked(&native, picker_hour, time_error);
    assert_eq!(
        ui.tree.text_content(time_error).unwrap().as_str(),
        "L’heure est hors des limites autorisées."
    );
    assert_eq!(
        native.node(picker_day).unwrap().data().error_message(),
        None
    );

    assert!(
        picker
            .handle_time_key(&up, Modifiers::default(), false)
            .handled
    );
    assert_eq!(picker.validation(), None);
    project_picker(&mut ui, &mut picker_mount, &picker);
    native.update(&mut ui);
    assert_eq!(
        native.node(picker_hour).unwrap().data().error_message(),
        None
    );
    assert!(native.node(time_error).is_none());
}

fn put_time(store: &mut DataStore, state: &TimePickerState) {
    let path = store.path(TIME_PICKER);
    publish_time_picker(store, path, state);
}

#[test]
fn narrow_time_segments_stay_inside_both_picker_viewports() {
    let labels = CalendarLocaleLabels::default();
    let value = Time::new(13, 7, 5, 0).unwrap();
    for hour_cycle in [HourCycle::Hour12, HourCycle::Hour24] {
        let options = TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle,
                show_seconds: true,
            },
            ..Default::default()
        };
        let time = TimePickerState::new(value, options.clone()).unwrap();
        let composite = DateTimePickerState::new(
            feb(29).to_datetime(value),
            DateFieldOptions::default(),
            CalendarOptions::default(),
            options,
        )
        .unwrap();
        for direction in ["ltr", "rtl"] {
            let source = format!(
                r#"@fret(1)
import "@fret_ui/app"
extern readonly time: TimePickerView = "{TIME_PICKER}"
extern readonly composite: DateTimePickerView
export component Main() {{
    col(w: 100vw, h: 100vh, direction: .{direction}, bg: $AppTokens.surface.base) {{
        TimePicker(view: time, label: "Time {direction}")
        DateTimePicker(view: composite)
    }}
}}
"#
            );
            let mut store = DataStore::new();
            put_time(&mut store, &time);
            let path = store.path("composite");
            publish_date_time_picker(&mut store, path, &composite, &labels);
            let mut ui = mount_asset(
                crate::package_fixtures::fixture(&source),
                "Main",
                (180.0, 1000.0),
                store,
            );
            let single = bind(&mut ui, "time_picker");
            let combined = bind(&mut ui, "date_time_picker");
            assert!(single.project_time_picker(&mut ui.tree, &time));
            ui.with_mount(|tree, store, _, mounted| {
                assert!(
                    combined.project_date_time_picker(tree, store, mounted, &composite, &labels)
                );
            })
            .unwrap();
            for width in [180.0, 200.0, 240.0] {
                for scale in [1.0, 2.0] {
                    let mut viewport = ViewportMetrics::new([width, 1000.0]);
                    viewport.root_font_size *= scale;
                    ui.set_viewport(viewport);
                    ui.settle(FRAME, 60).unwrap();
                    for (name, picker) in [("TimePicker", &single), ("DateTimePicker", &combined)] {
                        let mut previous = 0.0;
                        for segment in time.segments() {
                            let node = picker.time_segment_node(*segment).unwrap();
                            let rect = ui.tree.visual_bounds(node).unwrap();
                            assert!(
                                rect.x >= -0.01
                                    && rect.x + rect.width <= width + 0.01
                                    && rect.width > 0.0
                                    && rect.height > 0.0,
                                "{name} {segment:?} {hour_cycle:?} {direction} {width}dp {scale}x: {rect:?}"
                            );
                            if *segment != TimeSegment::Meridiem {
                                assert!(rect.x >= previous - 0.01, "digits must stay in LTR order");
                                previous = rect.x + rect.width;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn capture_narrow_time_picker_in_both_directions() {
    let Some(directory) = std::env::var_os("FRET_CAPTURE_P45_DATETIME_PNG_DIR") else {
        return;
    };
    let state = TimePickerState::new(
        Time::new(13, 7, 5, 0).unwrap(),
        TimePickerOptions {
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour12,
                show_seconds: true,
            },
            ..Default::default()
        },
    )
    .unwrap();
    let mut store = DataStore::new();
    put_time(&mut store, &state);
    let mut ui = mount(
        "light",
        false,
        (220.0, 340.0),
        r#"col(w: 180dp, gap: 16dp) {
        TimePicker(view: time, direction: .ltr, label: "Time LTR")
        TimePicker(view: time, direction: .rtl, label: "Time RTL")
    }"#,
        store,
    );
    let mut viewport = ViewportMetrics::new([220.0, 340.0]);
    viewport.root_font_size *= 2.0;
    ui.set_viewport(viewport);
    ui.settle(FRAME, 60).unwrap();
    fret_test::golden::CpuGoldenRenderer::default()
        .capture(&ui)
        .unwrap()
        .image
        .save_png(&std::path::PathBuf::from(directory).join("timepicker-narrow-180dp-2x.png"))
        .unwrap();
}

#[test]
fn official_time_picker_routes_segments_and_slot_selection() {
    let mut state = TimePickerState::new(
        Time::new(13, 7, 5, 0).unwrap(),
        TimePickerOptions {
            min_time: Some(time(13, 0)),
            max_time: Some(time(14, 30)),
            format: TimeFormatSpec {
                hour_cycle: HourCycle::Hour12,
                show_seconds: true,
            },
            step_minutes: 5,
            slot_interval_minutes: NonZeroU16::new(30),
            ..Default::default()
        },
    )
    .unwrap();
    let mut store = DataStore::new();
    put_time(&mut store, &state);
    let mut ui = mount(
        "light",
        false,
        (336.0, 330.0),
        r#"TimePicker(view: time, label: "Visit time", show_slots: true) {
    on select_slot(choice) => emit choose(choice)
}"#,
        store,
    );
    let mut picker = bind(&mut ui, "time_picker");
    let project = |ui: &mut FretTester, picker: &mut DateTimeMount, state: &TimePickerState| {
        put_time(&mut ui.store, state);
        flush(ui, &mut [picker]);
        assert!(picker.project_time_picker(&mut ui.tree, state));
        ui.settle(FRAME, 60).unwrap();
    };
    project(&mut ui, &mut picker, &state);
    let hour = part(&picker, "hour");
    let minute = part(&picker, "minute");
    let meridiem = part(&picker, "meridiem");
    assert!(picker.time_segment_node(TimeSegment::Second).is_some());
    let mut live = LiveAccess::new(&mut ui);
    let segment = live.node(minute).unwrap();
    assert_eq!(segment.role(), Role::SpinButton);
    assert_eq!(segment.label().as_deref(), Some("Minutes"));
    assert_eq!(segment.data().numeric_value(), Some(7.0));
    assert_eq!(segment.data().numeric_value_step(), Some(5.0));
    assert_eq!(live.node(meridiem).unwrap().value().as_deref(), Some("PM"));
    let step = live.action(&mut ui, minute, Action::Increment, None);
    assert!(
        picker
            .time_picker_action(&ui.tree, &mut state, step)
            .handled
    );
    project(&mut ui, &mut picker, &state);
    focus(&mut ui, minute);
    live.update(&mut ui);
    let (meridiem_id, meridiem_tree) = live.node(meridiem).unwrap().locate();
    assert_eq!(live.node(minute).unwrap().value().as_deref(), Some("12"));
    cpu_preview::write(&ui, "time-picker-12h");

    ui.click(&Finder::Label("01:30:00 PM"), true).unwrap();
    let output = ui.take_output();
    let [
        UiAction::Trigger {
            payload: Some(value),
            ..
        },
    ] = output.actions.as_slice()
    else {
        panic!("expected one slot selection, got {:?}", output.actions);
    };
    let selected = value.as_str().unwrap().parse().unwrap();
    assert!(state.select_slot(selected).handled);
    assert_eq!(state.value(), time(13, 30));

    let size = [336.0, 330.0];
    let mut scaled = ViewportMetrics::new(size);
    scaled.root_font_size *= 2.0;
    ui.set_viewport(scaled);
    assert!(state.set_active_segment(TimeSegment::Meridiem));
    project(&mut ui, &mut picker, &state);
    focus(&mut ui, meridiem);
    cpu_preview::write(&ui, "time-picker-12h-text-scale-2");
    ui.set_viewport(ViewportMetrics::new(size));

    let state = TimePickerState::new(time(18, 45), TimePickerOptions::default()).unwrap();
    project(&mut ui, &mut picker, &state);
    live.update(&mut ui);
    assert_eq!(part(&picker, "hour"), hour);
    assert_eq!(live.node(hour).unwrap().value().as_deref(), Some("18"));
    assert!(live.node(meridiem).is_none());
    assert!(
        live.tree
            .state()
            .node_by_tree_local_id(meridiem_id, meridiem_tree)
            .is_none()
    );
    assert!(picker.time_segment_node(TimeSegment::Second).is_none());
    focus(&mut ui, hour);
    cpu_preview::write(&ui, "time-picker-24h");

    ui.set_viewport(scaled);
    ui.settle(FRAME, 60).unwrap();
    assert!(ui.tree.bounds(hour).unwrap().width >= 60.0);
    cpu_preview::write(&ui, "time-picker-text-scale-2");
}

#[test]
fn datetime_story_routes_its_host_views_and_authored_actions() {
    let labels = CalendarLocaleLabels::default();
    let month = CalendarState::new(feb(8), CalendarOptions::default());
    let popup = CalendarState::new(Date::new(2024, 3, 10).unwrap(), CalendarOptions::default());
    let mut date = DatePickerState::new(popup, DateFormatSpec::ISO);
    let mut clock = TimePickerState::new(
        time(9, 0),
        TimePickerOptions {
            min_time: Some(time(9, 0)),
            max_time: Some(time(10, 0)),
            slot_interval_minutes: NonZeroU16::new(30),
            ..Default::default()
        },
    )
    .unwrap();
    let mut store = DataStore::new();
    let month_path = store.path("datetime.story.calendar");
    let popup_path = store.path("datetime.story.popup");
    let date_path = store.path("datetime.story.date");
    let time_path = store.path("datetime.story.time");
    publish_calendar(&mut store, month_path, &month, &labels);
    publish_calendar(&mut store, popup_path, date.calendar(), &labels);
    publish_date_picker(&mut store, date_path, &date);
    publish_time_picker(&mut store, time_path, &clock);
    let mut ui = mount_asset(
        crate::package_fixtures::load("@fret_ui/stories/src/app/datetime.fret"),
        "Story",
        (768.0, 640.0),
        store,
    );
    ui.tree.set_root_language(Direction::Rtl, None);
    let mut date_mount = bind(&mut ui, "date_picker");
    let mut time_mount = bind(&mut ui, "time_picker");
    let dialog = part(&date_mount, "dialog");
    let mut calendars = ui
        .with_mount(|tree, _, _, mounted| {
            let mut roots: Vec<_> = mounted
                .live_nodes()
                .filter(|&node| mounted.tag(node) == Some("calendar"))
                .collect();
            roots.sort_by_key(|&node| {
                std::iter::successors(Some(node), |&parent| tree.parent(parent))
                    .any(|parent| parent == dialog)
            });
            let [calendar, popup]: [_; 2] = roots.try_into().unwrap();
            [calendar, popup].map(|node| DateTimeMount::bind(tree, mounted, node).unwrap())
        })
        .unwrap();
    let [calendar, popup] = &mut calendars;
    let input = part(&date_mount, "input");
    let trigger = part(&date_mount, "trigger");
    let grid = part(popup, "grid");
    assert!(date_mount.project_date_picker(&mut ui.tree, &date));
    assert!(time_mount.project_time_picker(&mut ui.tree, &clock));
    project_calendar(&mut ui, calendar, &month, &labels);
    project_calendar(&mut ui, popup, date.calendar(), &labels);
    assert!(center(&ui, trigger)[0] < center(&ui, input)[0]);
    assert!(
        center(&ui, part(&time_mount, "hour"))[0] < center(&ui, part(&time_mount, "minute"))[0]
    );
    let live = LiveAccess::new(&mut ui);
    assert_eq!(
        live.node(part(calendar, "grid"))
            .unwrap()
            .label()
            .as_deref(),
        Some("February 2024")
    );

    let request = live.action(&mut ui, trigger, Action::Click, None);
    assert!(
        date_mount
            .date_picker_action(&ui.tree, &mut date, request)
            .handled
    );
    publish_date_picker(&mut ui.store, date_path, &date);
    flush(
        &mut ui,
        &mut [calendar, popup, &mut date_mount, &mut time_mount],
    );
    assert!(date_mount.project_date_picker(&mut ui.tree, &date));
    project_calendar(&mut ui, popup, date.calendar(), &labels);
    focus(&mut ui, grid);
    let field = date_mount.bounds(&ui.tree, input).unwrap();
    let panel = date_mount.bounds(&ui.tree, dialog).unwrap();
    assert!((panel.x + panel.width - field.x - field.width).abs() <= 1.0);
    key(&mut ui, KeyCode::Escape);
    assert!(matches!(
        ui.take_output().actions.as_slice(),
        [UiAction::Trigger { payload: None, .. }]
    ));
    let reverted = date.revert();
    assert!(reverted.handled);
    assert_eq!(reverted.edits().count(), 0);
    assert!(!date.is_open());
    publish_date_picker(&mut ui.store, date_path, &date);
    flush(
        &mut ui,
        &mut [calendar, popup, &mut date_mount, &mut time_mount],
    );
    assert!(date_mount.project_date_picker(&mut ui.tree, &date));
    ui.settle(FRAME, 60).unwrap();
    assert!(date_mount.bounds(&ui.tree, dialog).is_none());

    ui.click(
        &Finder::Label("Suggested times").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    ui.settle(FRAME, 60).unwrap();
    ui.click(&Finder::Label("09:30"), true).unwrap();
    let output = ui.take_output();
    let [
        UiAction::Trigger {
            payload: Some(value),
            ..
        },
    ] = output.actions.as_slice()
    else {
        panic!("expected the story's slot action, got {:?}", output.actions);
    };
    assert!(
        clock
            .select_slot(value.as_str().unwrap().parse().unwrap())
            .handled
    );
    assert_eq!(clock.value(), time(9, 30));
}

#[test]
fn calendar_navigation_names_follow_the_published_view() {
    let labels = CalendarLocaleLabels::default();
    let mut state = CalendarState::new(feb(12), CalendarOptions::default());
    let mut store = DataStore::new();
    put_calendar(&mut store, &state, &labels);
    let mut ui = mount(
        "light",
        false,
        (480.0, 470.0),
        r#"
Calendar(
    view: month,
    previous_month_label: "Earlier month",
    next_month_label: "Later month",
    previous_year_label: "Earlier year",
    next_year_label: "Later year",
)
"#,
        store,
    );
    let mut calendar = bind(&mut ui, "calendar");
    use fret_datetime::CalendarView;
    for (view, previous, next) in [
        (CalendarView::Day, "Earlier month", "Later month"),
        (CalendarView::Month, "Earlier year", "Later year"),
        (CalendarView::Year, "Previous decade", "Next decade"),
        (CalendarView::Day, "Earlier month", "Later month"),
    ] {
        let _ = state.set_view(view);
        put_calendar(&mut ui.store, &state, &labels);
        flush(&mut ui, &mut [&mut calendar]);
        project_calendar(&mut ui, &calendar, &state, &labels);
        for (slot, expected) in [("previous_month", previous), ("next_month", next)] {
            let node = part(&calendar, slot);
            assert_eq!(
                ui.tree.authored_semantics(node).unwrap().label.as_deref(),
                Some(expected)
            );
            assert_eq!(
                ui.tree.semantic_node(node).unwrap().label.as_deref(),
                Some(expected)
            );
        }
    }
}

#[test]
fn active_segments_and_range_interiors_contrast_against_their_own_surfaces() {
    let labels = CalendarLocaleLabels::default();
    let field = DateFieldState::new(Some(feb(14)), feb(14), DateFieldOptions::default()).unwrap();
    let clock = TimePickerState::new(time(13, 45), TimePickerOptions::default()).unwrap();
    for theme in ["light", "dark", "high-contrast"] {
        let mut state = CalendarState::new(
            feb(12),
            CalendarOptions {
                selection_mode: CalendarSelectionMode::Range,
                today: Some(feb(8)),
                ..Default::default()
            },
        );
        state.click_date(feb(8));
        state.hover_date(Some(feb(16)));
        let mut store = DataStore::new();
        let path = store.path("field");
        assert!(publish_date_field(&mut store, path, &field));
        put_time(&mut store, &clock);
        put_calendar(&mut store, &state, &labels);
        let mut ui = mount(
            theme,
            false,
            (420., 590.),
            "DateField(view: field)\nTimePicker(view: time)\nCalendar(view: month)",
            store,
        );
        let mut calendar = bind(&mut ui, "calendar");
        let date = bind(&mut ui, "date_field");
        let picker = bind(&mut ui, "time_picker");
        assert!(date.project_date_field(&mut ui.tree, &field));
        assert!(picker.project_time_picker(&mut ui.tree, &clock));
        for id in [
            part(&date, "year"),
            part(&date, "month"),
            part(&picker, "hour"),
            part(&picker, "minute"),
        ] {
            focus(&mut ui, id);
            let style = ui.tree.style(id).unwrap();
            let ring = style.decoration.unwrap();
            assert!(
                ring.ring_width >= 2. && color_contrast(ring.ring_color, style.background) >= 3.,
                "{theme} {id:?}"
            );
        }
        for preview in [true, false] {
            if !preview {
                state.click_date(feb(16));
                put_calendar(&mut ui.store, &state, &labels);
                flush(&mut ui, &mut [&mut calendar]);
            }
            project_calendar(&mut ui, &calendar, &state, &labels);
            ui.settle(FRAME, 60).unwrap();
            let day = super::common::unique(&ui, Finder::Label("Monday, February 12, 2024"));
            let label = ui
                .tree
                .children(day)
                .iter()
                .copied()
                .find(|&node| ui.tree.text_content(node).is_some())
                .unwrap();
            assert!(ui.tree.is_painted(label));
            assert!(
                color_contrast(
                    ui.tree.style(label).unwrap().text_color,
                    ui.tree.style(day).unwrap().background
                ) >= 3.
            );
            crate::craft_harness::capture_fixture(
                &mut ui,
                &format!("calendar-{theme}-{preview}.png"),
            );
        }
    }
}
