use std::time::Duration;

use fret_a11y::accesskit::Role;
use fret_data::DataStore;
use fret_datetime::{
    CalendarLocaleLabels, CalendarOptions, CalendarState, Date, mount::publish_calendar,
};
use fret_render::BorderStyle;
use fret_test::FretTester;

use super::{LiveAccess, bind_date, click, date_part, mount, present};

#[test]
fn calendar_accesskit_numbers_each_month_header_and_its_actual_weeks() {
    let labels = CalendarLocaleLabels::default();
    // With a Monday start, February 2021 has exactly four weeks and March has five.
    for (fixed_weeks, weeks) in [(true, &[6][..]), (true, &[6, 6]), (false, &[4, 5])] {
        let number_of_months = weeks.len();
        let calendar = CalendarState::new(
            Date::new(2021, 2, 15).unwrap(),
            CalendarOptions::default().with(|opts| {
                opts.number_of_months = number_of_months;
                opts.fixed_weeks = fixed_weeks;
            }),
        );
        let mut store = DataStore::new();
        let path = store.path("month");
        assert!(publish_calendar(&mut store, path, &calendar, &labels));
        let mut ui = crate::fixtures::mount_registry_fixture(
            "app",
            "Main",
            r#"@fret(1)
import { AppTokens, Calendar, CalendarView } from "@fret_ui/app"
extern readonly month: CalendarView
export component Main() {
    col(size: 100%, pad: 12dp, bg: $AppTokens.surface.base) {
        Calendar(view: month)
    }
}
"#
            .into(),
            (720.0, 420.0),
            store,
        );
        present(&mut ui);
        let binding = bind_date(&mut ui, "calendar");
        ui.with_mount(|tree, store, _, mounted| {
            assert!(binding.project_calendar(tree, store, mounted, &calendar, &labels));
        })
        .unwrap();
        present(&mut ui);
        crate::craft_harness::capture_fixture(
            &mut ui,
            &format!("calendar-{number_of_months}-{fixed_weeks}.png"),
        );
        let live = LiveAccess::new(&ui);
        let grid = live.node(date_part(&binding, "grid"));
        let total = number_of_months + weeks.iter().sum::<usize>();
        assert_eq!(grid.data().row_count(), Some(total));
        assert_eq!(grid.children().count(), number_of_months);
        let mut index = 0;
        for (month, &count) in grid.children().zip(weeks) {
            let rows = month.children().filter(|node| node.role() == Role::Row);
            let start = index;
            for row in rows {
                assert_eq!(row.data().row_index(), Some(index));
                if index == start {
                    assert_eq!(row.children().count(), 7);
                    assert!(row.children().all(|cell| cell.role() == Role::ColumnHeader));
                } else {
                    assert!(row.children().all(|cell| cell.role() == Role::GridCell));
                }
                index += 1;
            }
            assert_eq!(index, start + count + 1);
        }
        assert_eq!(index, total);
    }
}

#[test]
fn calendar_navigation_has_a_dashed_edge_at_the_range_limit_in_high_contrast() {
    let start = Date::new(Date::MAX.year(), 11, 14).unwrap();
    let mut calendar = CalendarState::new(start, CalendarOptions::default());
    let labels = CalendarLocaleLabels::default();
    let mut store = DataStore::new();
    let path = store.path("month");
    assert!(publish_calendar(&mut store, path, &calendar, &labels));
    let mut ui = mount(
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { high_contrast } from "@fret_ui/app/themes"

import { Calendar, CalendarView } from "@fret_ui/app"

extern readonly month: CalendarView

export component Main() {
    Calendar(view: month)
}
"#,
        store,
        true,
    );
    present(&mut ui);
    let mut binding = bind_date(&mut ui, "calendar");
    let next = date_part(&binding, "next_month");
    let mut project = |ui: &mut FretTester, calendar: &CalendarState| {
        ui.pump_with_mount_deltas(Duration::ZERO, |tree, _, mount, delta| {
            binding.sync(tree, mount, delta);
        })
        .unwrap();
        ui.with_mount(|tree, store, _, mounted| {
            assert!(binding.project_calendar(tree, store, mounted, calendar, &labels));
        })
        .unwrap();
        present(ui);
    };
    project(&mut ui, &calendar);
    let enabled = ui.tree.style(next).unwrap();
    let mut live = LiveAccess::new(&ui);
    assert!(!live.node(next).data().is_disabled());
    assert_eq!(click(&mut ui, next), Some(next));
    calendar.navigate_page(true, false);
    assert!(publish_calendar(&mut ui.store, path, &calendar, &labels));
    project(&mut ui, &calendar);
    let disabled = ui.tree.style(next).unwrap();
    assert_eq!(enabled.opacity, disabled.opacity);
    assert_ne!(
        enabled.decoration.map(|paint| paint.border_style),
        Some(BorderStyle::Dashed)
    );
    assert_eq!(
        disabled.decoration.unwrap().border_style,
        BorderStyle::Dashed
    );
    assert!(disabled.border_width > 0.0 && disabled.border_color.a > 0.0);
    live.replay(&ui);
    assert!(live.node(next).data().is_disabled());
    assert_eq!(click(&mut ui, next), None);
}
