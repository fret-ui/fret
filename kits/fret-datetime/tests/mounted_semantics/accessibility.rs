use super::*;

#[test]
fn mounted_parts_publish_and_route_actions_through_a_live_accesskit_tree() {
    let labels = CalendarLocaleLabels::default().with(|labels| {
        labels.am = "Morning".into();
        labels.pm = "Afternoon".into();
    });
    let mut calendar = CalendarState::new(
        date(29),
        CalendarOptions::default().with(|opts| {
            opts.today = Some(date(29));
            opts.constraint = DateConstraint::default().with(|limits| {
                limits.filter = Some(DateFilter::Set([date(28)].into()));
            });
        }),
    );
    assert!(calendar.set_selection(CalendarSelection::Single(date(29))));
    let mut date = DatePickerState::new(calendar, DateFormatSpec::ISO);
    let mut time = TimePickerState::new(
        Time::new(13, 7, 5, 0).unwrap(),
        TimePickerOptions::default().with(|opts| {
            opts.format = TimeFormatSpec::new(HourCycle::Hour12, true);
            opts.labels = labels.clone();
            opts.step_minutes = 5;
            opts.slot_interval_minutes = NonZeroU16::new(60);
        }),
    )
    .unwrap();
    let mut store = DataStore::new();
    let calendar_path = store.path("datetime.calendar");
    let date_path = store.path("datetime.date");
    let time_path = store.path("datetime.time");
    assert!(publish_calendar(
        &mut store,
        calendar_path,
        date.calendar(),
        &labels
    ));
    assert!(publish_date_picker(&mut store, date_path, &date));
    assert!(publish_time_picker(&mut store, time_path, &time));
    let tags: Vec<_> = fret_base::CONTROL_TAGS
        .iter()
        .chain(DATETIME_TAGS)
        .copied()
        .collect();
    let mut tester = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(SKIN, &tags).unwrap(),
        "PickerSkin",
        (480.0, 450.0),
        &tags,
        store,
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    let mut mounts = tester
        .with_mount(|tree, _, base, mount| {
            let root = |tag| {
                mount
                    .live_nodes()
                    .find(|&node| mount.tag(node) == Some(tag))
                    .unwrap()
            };
            assert!(base.control(root("base_button")).is_some());
            ["calendar", "date_picker", "time_picker"]
                .map(|tag| DateTimeMount::bind(tree, mount, root(tag)).unwrap())
        })
        .unwrap();
    let input = mounts[1].parts().part(PartId("input")).unwrap();
    let dialog = mounts[1].parts().part(PartId("dialog")).unwrap();
    let minute = mounts[2].time_segment_node(TimeSegment::Minute).unwrap();
    let meridiem = mounts[2].time_segment_node(TimeSegment::Meridiem).unwrap();
    let hour = mounts[2].time_segment_node(TimeSegment::Hour).unwrap();
    let grid = mounts[0].parts().part(PartId("grid")).unwrap();
    let next_month = mounts[0].parts().part(PartId("next_month")).unwrap();
    let project = |tester: &mut FretTester,
                   [calendar_mount, date_mount, time_mount]: &mut [DateTimeMount; 3],
                   date: &DatePickerState,
                   time: &TimePickerState| {
        publish_calendar(&mut tester.store, calendar_path, date.calendar(), &labels);
        publish_date_picker(&mut tester.store, date_path, date);
        publish_time_picker(&mut tester.store, time_path, time);
        tester
            .with_mount(|tree, store, base, mount| {
                base.flush_with_mount_deltas(tree, store, mount, |tree, _, mount, delta| {
                    calendar_mount.sync(tree, mount, delta);
                    date_mount.sync(tree, mount, delta);
                    time_mount.sync(tree, mount, delta);
                })
                .unwrap();
                assert!(calendar_mount.project_calendar(
                    tree,
                    store,
                    mount,
                    date.calendar(),
                    &labels
                ));
                assert!(date_mount.project_date_picker(tree, date));
                assert!(time_mount.project_time_picker(tree, time));
            })
            .unwrap();
    };
    project(&mut tester, &mut mounts, &date, &time);
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let [initial]: [_; 1] = updates(&mut tester, &mut bridge).try_into().unwrap();
    let mut live = Tree::new(initial, true);
    let combo = lookup(&bridge, &live, input);
    assert_eq!(combo.role(), Role::EditableComboBox);
    assert_eq!(combo.data().has_popup(), Some(HasPopup::Dialog));
    assert_eq!(combo.data().is_expanded(), Some(false));
    assert_eq!(combo.data().invalid(), None);
    assert!(mounts[1].bounds(&tester.tree, dialog).is_none());
    let expand = request(combo, Action::Expand, None);
    let action = widget(bridge.action(&mut tester.tree, expand));
    let opened = mounts[1].date_picker_action(&tester.tree, &mut date, action);
    assert!(opened.handled);
    assert_eq!(opened.edits().count(), 0);
    project(&mut tester, &mut mounts, &date, &time);
    apply(&mut tester, &mut bridge, &mut live);

    let combo = lookup(&bridge, &live, input);
    assert_eq!(combo.data().is_expanded(), Some(true));
    assert_eq!(tester.tree.focused(), Some(grid));
    let popup = lookup(&bridge, &live, dialog);
    assert_eq!(popup.role(), Role::Dialog);
    let dialog_id = popup.locate().0;
    assert_eq!(combo.data().controls(), &[dialog_id]);
    let accessible_grid = lookup(&bridge, &live, grid);
    assert_eq!(accessible_grid.role(), Role::Grid);
    assert_eq!(accessible_grid.data().row_count(), Some(7));
    assert_eq!(accessible_grid.data().column_count(), Some(7));
    assert_eq!(accessible_grid.children().count(), 7);
    let &[header] = accessible_grid.data().described_by() else {
        panic!("the date grid must reference its header row");
    };
    let header = live
        .state()
        .node_by_tree_local_id(header, TreeId::ROOT)
        .unwrap();
    assert_eq!(header.role(), Role::Row);
    assert_eq!(header.parent().unwrap().locate(), accessible_grid.locate());
    assert_eq!(header.children().count(), 7);
    assert!(
        header
            .children()
            .all(|cell| cell.role() == Role::ColumnHeader)
    );
    assert_eq!(
        header.children().nth(3).unwrap().label().as_deref(),
        Some("Thursday")
    );
    let row = accessible_grid.children().nth(5).unwrap();
    assert_eq!(row.parent().unwrap().locate(), accessible_grid.locate());
    assert_eq!(row.role(), Role::Row);
    assert_eq!(row.data().row_index(), Some(5));
    let selected = row.children().nth(3).unwrap();
    let disabled = row.children().nth(2).unwrap();
    assert_eq!(selected.role(), Role::GridCell);
    assert_eq!(
        selected.label().as_deref(),
        Some("Thursday, February 29, 2024")
    );
    assert_eq!(selected.is_selected(), Some(true));
    assert_eq!(selected.data().aria_current(), Some(AriaCurrent::Date));
    assert_eq!(
        accessible_grid.data().active_descendant(),
        Some(selected.locate().0)
    );
    assert!(disabled.is_disabled());
    assert!(!disabled.data().supports_action(Action::Click));
    let selectable = row.children().nth(1).unwrap();
    assert_ne!(selectable.is_selected(), Some(true));
    let day_click = request(selectable, Action::Click, None);

    let edit_text = request(
        combo,
        Action::SetValue,
        Some(ActionData::Value("2025-02-29".into())),
    );
    let text_action = widget(bridge.action(&mut tester.tree, edit_text));
    assert_ne!(tester.tree.focused(), Some(input));
    let invalid = mounts[1].date_picker_action(&tester.tree, &mut date, text_action);
    assert!(invalid.handled);
    let [begin]: [_; 1] = invalid.edits().collect::<Vec<_>>().try_into().unwrap();
    assert_eq!(begin.phase(), EditPhase::Begin);
    assert_eq!(date.edit_session().active_tx(), Some(begin.tx()));
    assert!(
        date.handle_key(&KeyCode::Enter, Modifiers::default())
            .edits()
            .next()
            .is_none()
    );
    project(&mut tester, &mut mounts, &date, &time);
    apply(&mut tester, &mut bridge, &mut live);
    let combo = lookup(&bridge, &live, input);
    assert_eq!(combo.data().invalid(), Some(Invalid::True));
    assert_eq!(combo.value().as_deref(), Some("2025-02-29"));

    let day_action = widget(bridge.action(&mut tester.tree, day_click.clone()));
    for root in [mounts[0].parts().root(), mounts[1].parts().root()] {
        tester
            .tree
            .set_pseudo_state(root, PseudoState::READ_ONLY, true);
        // A click queued before the permission change must already be rejected.
        tester
            .with_mount(|tree, store, _, mount| {
                assert!(
                    mounts[0]
                        .calendar_action(tree, store, mount, day_action)
                        .is_none()
                );
                assert!(
                    mounts[0]
                        .calendar_target(tree, store, mount, day_action.target())
                        .is_none()
                );
            })
            .unwrap();
        project(&mut tester, &mut mounts, &date, &time);
        apply(&mut tester, &mut bridge, &mut live);
        assert!(
            !lookup(&bridge, &live, day_action.target())
                .data()
                .supports_action(Action::Click)
        );
        assert!(matches!(
            bridge.action(&mut tester.tree, day_click.clone()),
            ActionResult::Ignored
        ));
        assert!(
            lookup(&bridge, &live, next_month)
                .data()
                .supports_action(Action::Click)
        );
        tester
            .tree
            .set_pseudo_state(root, PseudoState::READ_ONLY, false);
        project(&mut tester, &mut mounts, &date, &time);
        apply(&mut tester, &mut bridge, &mut live);
    }
    let calendar_mount = &mounts[0];
    let target = tester
        .with_mount(|tree, store, _, mount| {
            calendar_mount.calendar_action(tree, store, mount, day_action)
        })
        .unwrap()
        .unwrap();
    assert_eq!(target, CalendarTarget::Day(Date::new(2024, 2, 27).unwrap()));
    let bounds = calendar_mount
        .bounds(&tester.tree, day_action.target())
        .unwrap();
    let point = [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height / 2.0,
    ];
    assert_eq!(
        calendar_mount.part_at(&tester.tree, tester.root(), point),
        Some(day_action.target())
    );
    let commit = target.activate_picker(&mut date);
    let mut edits = commit.edits();
    let edit = edits.next().unwrap();
    assert_eq!((edit.tx(), edit.phase()), (begin.tx(), EditPhase::Commit));
    assert!(edits.next().is_none());
    project(&mut tester, &mut mounts, &date, &time);
    apply(&mut tester, &mut bridge, &mut live);
    assert_eq!(
        lookup(&bridge, &live, input).data().is_expanded(),
        Some(false)
    );
    assert_eq!(lookup(&bridge, &live, input).data().invalid(), None);
    assert!(
        live.state()
            .node_by_tree_local_id(dialog_id, TreeId::ROOT)
            .is_none()
    );

    assert_eq!(tester.tree.focused(), Some(input));
    let hour = lookup(&bridge, &live, hour);
    assert_eq!(hour.role(), Role::SpinButton);
    assert_eq!(hour.label().as_deref(), Some("Start hour"));
    assert_eq!(hour.data().min_numeric_value(), Some(1.0));
    assert_eq!(hour.data().max_numeric_value(), Some(12.0));
    let segment = lookup(&bridge, &live, minute);
    assert_eq!(segment.role(), Role::SpinButton);
    assert_eq!(segment.data().numeric_value(), Some(7.0));
    assert_eq!(segment.data().min_numeric_value(), Some(0.0));
    assert_eq!(segment.data().max_numeric_value(), Some(59.0));
    assert_eq!(segment.data().numeric_value_step(), Some(5.0));
    assert_eq!(segment.value().as_deref(), Some("07"));
    assert_eq!(
        lookup(&bridge, &live, meridiem).value().as_deref(),
        Some("Afternoon")
    );
    let increment = request(segment, Action::Increment, None);
    let step = widget(bridge.action(&mut tester.tree, increment));
    assert!(
        mounts[2]
            .time_picker_action(&tester.tree, &mut time, step)
            .handled
    );
    project(&mut tester, &mut mounts, &date, &time);
    apply(&mut tester, &mut bridge, &mut live);
    assert_eq!(
        lookup(&bridge, &live, minute).data().numeric_value(),
        Some(12.0)
    );

    date.set_today(None);
    date.handle_key(
        &KeyCode::Arrow(NavDirection::Down),
        Modifiers {
            alt: true,
            ..Default::default()
        },
    );
    project(&mut tester, &mut mounts, &date, &time);
    apply(&mut tester, &mut bridge, &mut live);
    assert_ne!(lookup(&bridge, &live, dialog).locate().0, dialog_id);
    assert!(matches!(
        bridge.action(&mut tester.tree, day_click),
        ActionResult::Ignored
    ));
    assert_eq!(
        lookup(&bridge, &live, day_action.target()).is_selected(),
        Some(true)
    );
    let accessible_grid = lookup(&bridge, &live, grid);
    assert!(
        accessible_grid
            .children()
            .flat_map(|row| row.children())
            .all(|cell| cell.data().aria_current().is_none())
    );

    assert!(tester.tree.set_focus_in(tester.root(), grid));
    let stroke = KeyStroke {
        key: KeyCode::Arrow(NavDirection::Left),
        modifiers: Modifiers::default(),
        physical_key: None,
    };
    let response = tester.dispatch_raw(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    assert_eq!(response.target, Some(grid));
    assert!(
        date.handle_calendar_key(&stroke.key, stroke.modifiers, true)
            .handled
    );
    assert_eq!(
        date.calendar().focused_date(),
        Date::new(2024, 2, 29).unwrap()
    );
    project(&mut tester, &mut mounts, &date, &time);
    apply(&mut tester, &mut bridge, &mut live);
    let focus = live.state().focus().unwrap();
    assert_eq!(focus.role(), Role::GridCell);
    assert_eq!(
        focus.label().as_deref(),
        Some("Thursday, February 29, 2024")
    );

    let button = lookup(&bridge, &live, next_month);
    assert_eq!(button.role(), Role::Button);
    let next = widget(bridge.action(&mut tester.tree, request(button, Action::Click, None)));
    let target = tester
        .with_mount(|tree, store, _, mount| mounts[0].calendar_action(tree, store, mount, next))
        .unwrap()
        .unwrap();
    assert_eq!(
        target,
        CalendarTarget::Page {
            forward: true,
            larger: false
        }
    );
    assert!(target.activate_picker(&mut date).handled);
    project(&mut tester, &mut mounts, &date, &time);
    apply(&mut tester, &mut bridge, &mut live);
    assert_eq!(
        lookup(&bridge, &live, grid).label().as_deref(),
        Some("March 2024")
    );
    assert!(
        tester
            .with_mount(
                |tree, store, _, mount| mounts[0].calendar_action(tree, store, mount, day_action)
            )
            .unwrap()
            .is_none()
    );

    let calendar = CalendarState::new(
        Date::new(2024, 1, 15).unwrap(),
        CalendarOptions::default().with(|opts| {
            opts.constraint = DateConstraint::default().with(|limits| {
                limits.min_date = Some(Date::new(2024, 3, 1).unwrap());
                limits.max_date = Some(Date::new(2024, 4, 2).unwrap());
            });
        }),
    );
    let mut bounded = DatePickerState::new(calendar, DateFormatSpec::ISO);
    bounded.open_calendar();
    let min = Date::new(2024, 3, 1).unwrap();
    assert!(!bounded.calendar().can_navigate_page(false, false));
    let max = Date::new(2024, 4, 2).unwrap();
    for (key, edge, forward) in [
        (KeyCode::PageUp, min, false),
        (KeyCode::PageDown, max, true),
        (KeyCode::PageUp, min, false),
    ] {
        let mods = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert!(bounded.handle_calendar_key(&key, mods, false).handled);
        project(&mut tester, &mut mounts, &bounded, &time);
        apply(&mut tester, &mut bridge, &mut live);
        assert!(!bounded.calendar().can_navigate_page(forward, false));
        assert_eq!(bounded.calendar().focused_date(), edge);
        let active = lookup(&bridge, &live, grid)
            .data()
            .active_descendant()
            .unwrap();
        let cell = live
            .state()
            .node_by_tree_local_id(active, TreeId::ROOT)
            .unwrap();
        assert_eq!(
            cell.label().as_deref(),
            Some(labels.date_label(edge).as_str())
        );
        assert!(!cell.is_disabled());
    }
    let confirm = bounded.handle_calendar_key(&KeyCode::Enter, Modifiers::default(), false);
    assert!(confirm.handled);
    assert_eq!(
        confirm.edits().last().unwrap().value(),
        CalendarSelection::Single(min)
    );
    assert!(!bounded.is_open());

    let anchor = self::date(27);
    let endpoint = self::date(25);
    let calendar = CalendarState::new(
        anchor,
        CalendarOptions::default().with(|opts| {
            opts.selection_mode = CalendarSelectionMode::Range;
            opts.constraint = DateConstraint::default().with(|limits| {
                limits.min_span = Some(2);
                limits.filter = Some(DateFilter::Set([self::date(29)].into()));
                limits.exclude_disabled = true;
            });
        }),
    );
    let mut range = DatePickerState::new(calendar, DateFormatSpec::ISO);
    range.open_calendar();
    range.click_date(anchor);
    project(&mut tester, &mut mounts, &range, &time);
    apply(&mut tester, &mut bridge, &mut live);
    let crossed = lookup(&bridge, &live, grid)
        .children()
        .flat_map(|row| row.children())
        .find(|cell| cell.label().as_deref() == Some("Friday, March 1, 2024"))
        .unwrap();
    assert!(crossed.is_disabled());
    assert!(!crossed.data().supports_action(Action::Click));
    let (id, tree_id) = crossed.locate();
    let mounted_target = bridge.published_node(tree_id, id).unwrap();
    assert!(
        tester
            .with_mount(|tree, store, _, mount| {
                mounts[0].calendar_target(tree, store, mount, mounted_target)
            })
            .unwrap()
            .is_none()
    );
    let crossed_request = request(crossed, Action::Click, None);
    assert!(matches!(
        bridge.action(&mut tester.tree, crossed_request),
        ActionResult::Ignored
    ));

    assert!(tester.tree.set_focus_in(tester.root(), grid));
    let dispatch_grid_key = |tester: &mut FretTester, picker: &mut DatePickerState, key| {
        let stroke = KeyStroke::logical(key, Modifiers::default());
        let response = tester.dispatch_raw(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        assert_eq!(response.target, Some(grid));
        assert!(response.consumed);
        let update = picker.handle_calendar_key(&stroke.key, stroke.modifiers, false);
        tester.dispatch_raw(InputEvent::KeyUp { stroke });
        assert!(update.handled);
        update
    };
    let moved = dispatch_grid_key(&mut tester, &mut range, KeyCode::Arrow(NavDirection::Left));
    assert_eq!(moved.edits().count(), 0);
    assert_eq!(range.calendar().focused_date(), endpoint);
    assert_eq!(
        range.calendar().selection(),
        CalendarSelection::RangePending(anchor)
    );
    project(&mut tester, &mut mounts, &range, &time);
    apply(&mut tester, &mut bridge, &mut live);

    let active = live.state().focus().unwrap();
    let (active_id, active_tree) = active.locate();
    assert_eq!(
        lookup(&bridge, &live, grid).data().active_descendant(),
        Some(active_id)
    );
    assert_eq!(active.role(), Role::GridCell);
    assert_eq!(active.label().as_deref(), Some("Sunday, February 25, 2024"));
    assert!(!active.is_disabled());
    assert!(active.data().supports_action(Action::Click));
    let active_node = bridge.published_node(active_tree, active_id).unwrap();
    assert_eq!(
        tester.tree.state_attr(active_node, "data-focused"),
        Some("true")
    );
    assert_eq!(
        tester.tree.state_attr(active_node, "data-preview"),
        Some("true")
    );

    let confirmed = dispatch_grid_key(&mut tester, &mut range, KeyCode::Enter);
    let expected = CalendarSelection::Range(DateRange::new(anchor, endpoint));
    let commit = confirmed.edits().next().unwrap();
    assert_eq!(
        (commit.phase(), commit.value()),
        (EditPhase::Commit, expected)
    );
    assert_eq!(range.value(), expected);
    assert!(!range.is_open());
}
