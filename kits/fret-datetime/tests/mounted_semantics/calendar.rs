use super::*;

#[test]
fn calendar_publication_stays_bounded_across_civil_endpoints() {
    const MONTHS: usize = 12;
    let mut calendar = CalendarState::new(
        Date::MIN,
        CalendarOptions::default().with(|opts| {
            opts.number_of_months = usize::MAX;
        }),
    );
    assert_eq!(calendar.month_grids().len(), MONTHS);
    assert_eq!(
        CalendarState::new(
            Date::MIN,
            CalendarOptions::default().with(|opts| {
                opts.number_of_months = 0;
            })
        )
        .month_grids()
        .len(),
        1
    );

    let mut store = DataStore::new();
    let path = store.path("datetime.calendar");
    let labels = CalendarLocaleLabels::default();
    for edge in [Date::MIN, Date::MAX] {
        calendar.focus_date(edge);
        let forward = edge == Date::MAX;
        let viewport_edge = if forward {
            calendar.last_month()
        } else {
            calendar.month()
        };
        assert_eq!(viewport_edge, edge.first_of_month());
        assert!(!calendar.can_navigate_page(forward, false));
        assert_eq!(calendar.month_grids().len(), MONTHS);
        assert!(publish_calendar(&mut store, path, &calendar, &labels));
        let rows = store.get(path).unwrap().as_object().unwrap()["rows"]
            .as_list()
            .unwrap();
        assert_eq!(rows.len(), MONTHS * 6);
        let cells = rows
            .iter()
            .flat_map(|row| row.as_object().unwrap()["cells"].as_list().unwrap());
        let dates: Vec<_> = cells
            .map(|cell| {
                let value = &cell.as_object().unwrap()["date"];
                DateFormatSpec::ISO.parse(value.as_str().unwrap()).unwrap()
            })
            .collect();
        assert!(dates.len() <= MONTHS * 42);
        assert!(dates.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(
            if forward { dates.last() } else { dates.first() },
            Some(&edge)
        );
        assert_eq!(
            calendar
                .month_grids()
                .filter_map(|grid| grid.active_date())
                .collect::<Vec<_>>(),
            [edge]
        );

        let previous_start = calendar.month();
        let _ = calendar.navigate_months(if forward { -1 } else { 1 });
        assert_ne!(calendar.month(), previous_start);
        assert_eq!(calendar.month_grids().len(), MONTHS);
    }
}

#[test]
fn calendar_publication_and_semantics_share_the_same_typed_rows() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let checks = Arc::new(AtomicUsize::new(0));
    let start = date(29);
    let mut calendar = CalendarState::new(
        start,
        CalendarOptions::default().with(|opts| {
            opts.number_of_months = 2;
            opts.constraint = DateConstraint::default().with(|limits| {
                limits.min_date = Some(start.first_of_month());
                limits.max_date = Some(Date::new(2024, 3, 31).unwrap());
                limits.filter = Some(DateFilter::Predicate(Arc::new({
                    let checks = checks.clone();
                    move |_| {
                        checks.fetch_add(1, Ordering::Relaxed);
                        false
                    }
                })));
            });
        }),
    );
    let labels = CalendarLocaleLabels::default();
    let mut store = DataStore::new();
    let path = store.path("datetime.calendar");
    assert!(publish_calendar(&mut store, path, &calendar, &labels));
    let published_checks = checks.load(Ordering::Relaxed);
    assert!(published_checks > 0);

    let mut ui = FretTester::mount_with_store(
        fret_data::blueprint::parse_blueprint_with_tags(SKIN, DATETIME_TAGS).unwrap(),
        "CalendarSkin",
        (400.0, 700.0),
        DATETIME_TAGS,
        store,
    )
    .unwrap();
    let binding = ui
        .with_mount(|tree, _, _, mount| {
            let root = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("calendar"))
                .unwrap();
            DateTimeMount::bind(tree, mount, root).unwrap()
        })
        .unwrap();
    let grid = binding.parts().part(PartId("grid")).unwrap();
    let project = |ui: &mut FretTester, calendar: &CalendarState| {
        ui.with_mount(|tree, store, _, mounted| {
            assert!(binding.project_calendar(tree, store, mounted, calendar, &labels));
        })
        .unwrap();
        let active = ui
            .tree
            .semantic_node(grid)
            .unwrap()
            .active_descendant
            .unwrap();
        ui.tree.semantic_node(active).unwrap()
    };
    let focused = project(&mut ui, &calendar);
    assert_eq!(focused.label, Some(labels.date_label(start)));
    assert_eq!(checks.load(Ordering::Relaxed), published_checks);

    let view = ui.store.get(path).unwrap().as_object().unwrap();
    assert_eq!(view["mode"].as_str(), Some("day"));
    let months = view["months"].as_list().unwrap();
    assert_eq!(months.len(), 2);
    let nested_rows: Vec<_> = months
        .iter()
        .flat_map(|month| month.as_object().unwrap()["rows"].as_list().unwrap())
        .collect();
    assert!(nested_rows.into_iter().eq(view["rows"].as_list().unwrap()));
    assert!(view["rows"].as_list().unwrap().iter().all(|row| {
        !row.as_object().unwrap()["key"]
            .as_str()
            .unwrap()
            .contains('|')
    }));

    calendar.set_today(Some(start));
    assert!(publish_calendar(&mut ui.store, path, &calendar, &labels));
    let updated_checks = checks.load(Ordering::Relaxed);
    assert!(updated_checks > published_checks);
    let focused = project(&mut ui, &calendar);
    assert_eq!(
        focused.properties.unwrap().current,
        Some(fret_core::semantics::AriaCurrent::Date)
    );
    assert_eq!(checks.load(Ordering::Relaxed), updated_checks);
}

#[test]
fn mounted_calendar_reveals_keyboard_focus_once_and_names_each_page_step() {
    let labels = CalendarLocaleLabels::default();
    let mut calendar = CalendarState::new(date(1), CalendarOptions::default());
    let mut store = DataStore::new();
    let path = store.path("datetime.calendar");
    assert!(publish_calendar(&mut store, path, &calendar, &labels));
    let skin = SKIN.replacen(
        "col(described_by: len(view.weekdays) > 0 ? &weekdays : null) as part grid",
        "scroll_view(axis: .y, h: 48px) as part grid",
        1,
    );
    let mut tester = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(&skin, DATETIME_TAGS).unwrap(),
        "CalendarSkin",
        (480.0, 450.0),
        DATETIME_TAGS,
        store,
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    let mut mounted = tester
        .with_mount(|tree, _, _, mount| {
            let node = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("calendar"))
                .unwrap();
            DateTimeMount::bind(tree, mount, node).unwrap()
        })
        .unwrap();
    let grid = mounted.parts().part(PartId("grid")).unwrap();
    let prev = mounted.parts().part(PartId("previous_month")).unwrap();
    let next = mounted.parts().part(PartId("next_month")).unwrap();
    let project =
        |tester: &mut FretTester, mounted: &mut DateTimeMount, calendar: &CalendarState| {
            publish_calendar(&mut tester.store, path, calendar, &labels);
            tester
                .with_mount(|tree, store, base, mount| {
                    base.flush_with_mount_deltas(tree, store, mount, |tree, _, mount, delta| {
                        mounted.sync(tree, mount, delta);
                    })
                    .unwrap();
                    assert!(mounted.project_calendar(tree, store, mount, calendar, &labels));
                })
                .unwrap();
            tester.pump(Duration::ZERO).unwrap();
        };
    project(&mut tester, &mut mounted, &calendar);
    assert!(tester.tree.set_focus_in(tester.root(), grid));
    let active =
        |tree: &fret_core::UiTree| tree.semantic_node(grid).unwrap().active_descendant.unwrap();
    let first = active(&tester.tree);
    assert!(tester.tree.set_scroll_offset(grid, [0.0, 72.0]));
    project(&mut tester, &mut mounted, &calendar);
    assert_eq!(tester.tree.scroll_offset(grid)[1], 72.0);
    calendar.handle_key(
        &KeyCode::Arrow(NavDirection::Right),
        Modifiers::default(),
        false,
    );
    project(&mut tester, &mut mounted, &calendar);
    project(&mut tester, &mut mounted, &calendar);
    assert_ne!(active(&tester.tree), first);
    assert!(tester.tree.scroll_offset(grid)[1] < 72.0);
    assert_eq!(tester.tree.focused(), Some(grid));
    assert!(tester.tree.set_scroll_offset(grid, [0.0, 72.0]));
    project(&mut tester, &mut mounted, &calendar);
    assert_eq!(tester.tree.scroll_offset(grid)[1], 72.0);
    for (view, previous, following) in [
        (CalendarView::Day, "Previous month", "Next month"),
        (CalendarView::Month, "Previous year", "Next year"),
        (CalendarView::Year, "Previous decade", "Next decade"),
    ] {
        calendar.set_view(view);
        project(&mut tester, &mut mounted, &calendar);
        for (node, label) in [(prev, previous), (next, following)] {
            assert_eq!(
                tester.tree.semantic_node(node).unwrap().label.as_deref(),
                Some(label)
            );
        }
    }
}

#[test]
fn pending_start_stays_selected_and_active_without_accepting_a_short_end() {
    for exclude_disabled in [false, true] {
        let start = date(14);
        let mut calendar = CalendarState::new(
            start,
            CalendarOptions::default().with(|opts| {
                opts.selection_mode = CalendarSelectionMode::Range;
                opts.constraint = DateConstraint::default().with(|limits| {
                    limits.min_span = Some(2);
                    limits.exclude_disabled = exclude_disabled;
                });
            }),
        );
        calendar.click_date(start);
        let grid = calendar.month_grids().next().unwrap();
        let cell = grid
            .cells()
            .iter()
            .flatten()
            .find(|cell| cell.date() == start)
            .unwrap();
        assert!(
            cell.is_range_start() && cell.is_selected() && cell.is_focused() && !cell.is_disabled()
        );
        assert_eq!(grid.active_date(), Some(start));
        for day in [start, date(15)] {
            assert_eq!(
                calendar.click_date(day),
                fret_datetime::CalendarKeyAction::Unchanged
            );
            assert_eq!(calendar.selection(), CalendarSelection::RangePending(start));
        }
        let labels = CalendarLocaleLabels::default();
        let mut store = DataStore::new();
        let path = store.path("datetime.calendar");
        publish_calendar(&mut store, path, &calendar, &labels);
        let mut tester = FretTester::mount_with_store(
            fret_data::blueprint::parse_blueprint_with_tags(SKIN, DATETIME_TAGS).unwrap(),
            "CalendarSkin",
            (400.0, 320.0),
            DATETIME_TAGS,
            store,
        )
        .unwrap();
        let grid = tester
            .with_mount(|tree, store, _, mount| {
                let root = mount
                    .live_nodes()
                    .find(|&node| mount.tag(node) == Some("calendar"))
                    .unwrap();
                let mounted = DateTimeMount::bind(tree, mount, root).unwrap();
                assert!(mounted.project_calendar(tree, store, mount, &calendar, &labels));
                mounted.parts().part(PartId("grid")).unwrap()
            })
            .unwrap();
        let active = tester
            .tree
            .semantic_node(grid)
            .unwrap()
            .active_descendant
            .unwrap();
        let cell = tester.tree.semantic_node(active).unwrap();
        assert_eq!(cell.label, Some(labels.date_label(start)));
        assert!(
            !cell
                .flags
                .contains(fret_core::semantics::SemanticsFlags::DISABLED)
        );
        assert!(
            cell.flags
                .contains(fret_core::semantics::SemanticsFlags::SELECTED)
        );
    }
}
