use super::*;

#[test]
fn mounted_date_segments_and_composite_drilldown_share_live_semantics_and_receipts() {
    let mut field = DateFieldState::new(
        Some(date(28)),
        date(29),
        DateFieldOptions::default().with(|opts| {
            opts.format = DateFormatSpec::DMY;
            opts.labels = ["Année".into(), "Mois".into(), "Jour".into()];
        }),
    )
    .unwrap();
    let baseline = Date::new(2024, 2, 1)
        .unwrap()
        .to_datetime(Time::new(9, 15, 0, 0).unwrap());
    let mut composite = DateTimePickerState::new(
        baseline,
        DateFieldOptions::default(),
        CalendarOptions::default().with(|opts| {
            opts.number_of_months = 2;
            opts.paged_navigation = true;
        }),
        TimePickerOptions::default(),
    )
    .unwrap();
    let labels = CalendarLocaleLabels::default();
    let mut store = DataStore::new();
    let field_path = store.path("datetime.field");
    let composite_path = store.path("datetime.composite");
    publish_date_field(&mut store, field_path, &field);
    publish_date_time_picker(&mut store, composite_path, &composite, &labels);
    let mut tester = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(SKIN, DATETIME_TAGS).unwrap(),
        "SegmentedSkin",
        (560.0, 520.0),
        DATETIME_TAGS,
        store,
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    let [mut field_mount, mut composite_mount] = tester
        .with_mount(|tree, _, _, mount| {
            ["date_field", "date_time_picker"].map(|tag| {
                let root = mount
                    .live_nodes()
                    .find(|&node| mount.tag(node) == Some(tag))
                    .unwrap();
                DateTimeMount::bind(tree, mount, root).unwrap()
            })
        })
        .unwrap();
    field_mount
        .bind_date_field_edits(&tester.tree, &mut field)
        .unwrap();
    composite_mount
        .bind_date_time_picker_edits(&tester.tree, &mut composite)
        .unwrap();
    let project = |tester: &mut FretTester,
                   field_mount: &mut DateTimeMount,
                   composite_mount: &mut DateTimeMount,
                   field: &DateFieldState,
                   composite: &DateTimePickerState| {
        publish_date_field(&mut tester.store, field_path, field);
        publish_date_time_picker(&mut tester.store, composite_path, composite, &labels);
        tester
            .with_mount(|tree, store, base, mount| {
                base.flush_with_mount_deltas(tree, store, mount, |tree, _, mount, delta| {
                    field_mount.sync(tree, mount, delta);
                    composite_mount.sync(tree, mount, delta);
                })
                .unwrap();
                assert!(field_mount.project_date_field(tree, field));
                assert!(
                    composite_mount
                        .project_date_time_picker(tree, store, mount, composite, &labels)
                );
            })
            .unwrap();
    };
    project(
        &mut tester,
        &mut field_mount,
        &mut composite_mount,
        &field,
        &composite,
    );
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let [initial]: [_; 1] = updates(&mut tester, &mut bridge).try_into().unwrap();
    let mut live = Tree::new(initial, true);

    let field_day = field_mount.date_segment_node(DateSegment::Day).unwrap();
    let group = lookup(&bridge, &live, field_mount.parts().root());
    assert_eq!(group.role(), Role::Group);
    assert_eq!(group.label().as_deref(), Some("Start date"));
    let spin = lookup(&bridge, &live, field_day);
    assert_eq!(spin.role(), Role::SpinButton);
    assert_eq!(spin.label().as_deref(), Some("Jour"));
    assert_eq!(spin.value().as_deref(), Some("28"));
    assert_eq!(spin.data().numeric_value(), Some(28.0));
    assert_eq!(spin.data().min_numeric_value(), Some(1.0));
    assert_eq!(spin.data().max_numeric_value(), Some(29.0));
    assert_eq!(spin.data().numeric_value_step(), Some(1.0));
    for action in [Action::Increment, Action::Decrement, Action::SetValue] {
        assert!(spin.data().supports_action(action));
    }
    let set = request(spin, Action::SetValue, Some(ActionData::NumericValue(29.0)));
    let set = widget(bridge.action(&mut tester.tree, set));
    let edit = atomic_commit(field_mount.date_field_action(&tester.tree, &mut field, set));
    assert_eq!(
        (edit.baseline(), edit.value()),
        (Some(date(28)), Some(date(29)))
    );
    assert!(
        field_mount
            .settle_date_field(
                &tester.tree,
                &mut field,
                edit.key().unwrap(),
                WriteOutcome::Accepted {
                    canonical: Some(date(29)),
                    revision: 1
                }
            )
            .unwrap()
    );
    assert_eq!(field.value(), Some(date(29)));

    assert!(tester.tree.set_focus_in(tester.root(), field_day));
    let stroke = KeyStroke {
        key: KeyCode::Backspace,
        modifiers: Modifiers::default(),
        physical_key: None,
    };
    let response = tester.dispatch_raw(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    assert_eq!(response.target, Some(field_day));
    field.handle_key(&stroke.key, stroke.modifiers, false);
    tester.dispatch_raw(InputEvent::KeyUp { stroke });
    assert!(field.blur().edits().next().is_none());
    project(
        &mut tester,
        &mut field_mount,
        &mut composite_mount,
        &field,
        &composite,
    );
    apply(&mut tester, &mut bridge, &mut live);
    assert_eq!(
        lookup(&bridge, &live, field_day).value().as_deref(),
        Some("dd")
    );
    assert_eq!(
        lookup(&bridge, &live, field_mount.parts().root())
            .data()
            .invalid(),
        Some(Invalid::True)
    );
    let error = field_mount.parts().part(PartId("error")).unwrap();
    let error = lookup(&bridge, &live, error);
    assert_eq!(error.role(), Role::Alert);
    let error_id = error.locate().0;
    let focused = live.state().focus().unwrap();
    assert_eq!(focused.locate(), lookup(&bridge, &live, field_day).locate());
    assert_eq!(focused.data().invalid(), Some(Invalid::True));
    assert_eq!(focused.data().error_message(), Some(error_id));

    let month = field_mount.date_segment_node(DateSegment::Month).unwrap();
    assert!(tester.tree.set_focus_in(tester.root(), month));
    assert!(field_mount.project_date_field(&mut tester.tree, &field));
    apply(&mut tester, &mut bridge, &mut live);
    let focused = live.state().focus().unwrap();
    assert_eq!(focused.locate(), lookup(&bridge, &live, month).locate());
    assert_eq!(focused.data().invalid(), Some(Invalid::True));
    assert_eq!(focused.data().error_message(), Some(error_id));
    let day = lookup(&bridge, &live, field_day);
    assert_eq!(day.data().invalid(), None);
    assert_eq!(day.data().error_message(), None);

    assert!(tester.tree.set_focus_in(tester.root(), field_day));
    let [home]: [_; 1] = segment_edge(&mut tester, field_day, KeyCode::Home, |tree, stroke| {
        field_mount.date_field_key(tree, &mut field, field_day, stroke, false)
    })
    .edits()
    .collect::<Vec<_>>()
    .try_into()
    .unwrap();
    assert_eq!(
        (home.phase(), home.value()),
        (EditPhase::Live, Some(date(1)))
    );
    assert_eq!(field.value(), Some(date(29)));
    project(
        &mut tester,
        &mut field_mount,
        &mut composite_mount,
        &field,
        &composite,
    );
    apply(&mut tester, &mut bridge, &mut live);
    for node in [field_day, month, field_mount.parts().root()] {
        let node = lookup(&bridge, &live, node);
        assert_eq!(node.data().invalid(), None);
        assert_eq!(node.data().error_message(), None);
    }
    assert!(
        live.state()
            .node_by_tree_local_id(error_id, TreeId::ROOT)
            .is_none()
    );
    let home_commit = field.commit().edits().next().unwrap();
    assert_eq!(
        (home_commit.tx(), home_commit.key(), home_commit.phase()),
        (home.tx(), home.key(), EditPhase::Commit)
    );
    assert!(
        field_mount
            .settle_date_field(
                &tester.tree,
                &mut field,
                home_commit.key().unwrap(),
                WriteOutcome::Accepted {
                    canonical: Some(date(1)),
                    revision: 2
                },
            )
            .unwrap()
    );

    for (revision, baseline, end) in [
        (2, date(1), date(29)),
        (
            4,
            Date::new(2025, 2, 1).unwrap(),
            Date::new(2025, 2, 28).unwrap(),
        ),
    ] {
        assert!(
            field_mount
                .observe_date_field(&tester.tree, &mut field, Some(baseline), revision)
                .unwrap()
        );
        let [begin, live_edit]: [_; 2] =
            segment_edge(&mut tester, field_day, KeyCode::End, |tree, stroke| {
                field_mount.date_field_key(tree, &mut field, field_day, stroke, false)
            })
            .edits()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert_eq!(
            (begin.phase(), begin.baseline()),
            (EditPhase::Begin, Some(baseline))
        );
        assert_eq!(
            (live_edit.tx(), live_edit.phase(), live_edit.value()),
            (begin.tx(), EditPhase::Live, Some(end))
        );
        assert_eq!(field.value(), Some(baseline));
        assert!(field_mount.project_date_field(&mut tester.tree, &field));
        apply(&mut tester, &mut bridge, &mut live);
        let spin = live.state().focus().unwrap();
        assert_eq!(spin.data().numeric_value(), Some(f64::from(end.day())));
        assert_eq!(spin.data().max_numeric_value(), Some(f64::from(end.day())));
        let commit = field.commit().edits().next().unwrap();
        assert_eq!(
            (commit.tx(), commit.key(), commit.phase(), commit.value()),
            (begin.tx(), begin.key(), EditPhase::Commit, Some(end))
        );
        assert!(
            field_mount
                .settle_date_field(
                    &tester.tree,
                    &mut field,
                    commit.key().unwrap(),
                    WriteOutcome::Accepted {
                        canonical: Some(end),
                        revision: revision + 1
                    },
                )
                .unwrap()
        );
        assert_eq!(field.value(), Some(end));
    }
    let accepted = field.value();
    let field_root = field_mount.parts().root();
    tester
        .tree
        .set_pseudo_state(field_root, PseudoState::READ_ONLY, true);
    assert!(field_mount.project_date_field(&mut tester.tree, &field));
    let stroke = KeyStroke::logical(KeyCode::Home, Modifiers::default());
    let response = tester.dispatch_raw(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    assert_eq!(response.target, Some(field_day));
    let update =
        field_mount.date_field_key(&mut tester.tree, &mut field, field_day, &stroke, false);
    assert!(!update.handled);
    assert_eq!(update.edits().count(), 0);
    assert_eq!(field.displayed(), accepted);
    tester.dispatch_raw(InputEvent::KeyUp { stroke });
    tester
        .tree
        .set_pseudo_state(field_root, PseudoState::READ_ONLY, false);

    let grid = composite_mount.parts().part(PartId("grid")).unwrap();
    let drill_up = composite_mount.parts().part(PartId("drill_up")).unwrap();
    let minute = composite_mount
        .time_segment_node(TimeSegment::Minute)
        .unwrap();
    let grid_node = lookup(&bridge, &live, grid);
    assert_eq!(grid_node.data().row_count(), Some(12));
    assert_eq!(grid_node.data().column_count(), Some(7));
    assert_eq!(grid_node.children().count(), 12);
    let march_cells: Vec<_> = grid_node
        .children()
        .flat_map(|row| row.children())
        .filter(|cell| cell.label().as_deref() == Some("Friday, March 1, 2024"))
        .map(|cell| cell.locate().0)
        .collect();
    assert_eq!(march_cells.len(), 1);
    assert!(tester.tree.set_focus_in(tester.root(), minute));
    let increment = request(lookup(&bridge, &live, minute), Action::Increment, None);
    let increment = widget(bridge.action(&mut tester.tree, increment));
    let update = tester
        .with_mount(|tree, store, _, mount| {
            composite_mount.date_time_picker_action(tree, store, mount, &mut composite, increment)
        })
        .unwrap();
    let begin = update.edits().next().unwrap();
    assert_eq!(begin.phase(), EditPhase::Begin);
    assert_eq!(composite.value(), baseline);
    assert_eq!(composite.displayed().unwrap().minute(), 16);

    assert!(tester.tree.set_focus_in(tester.root(), grid));
    let next = composite_mount.parts().part(PartId("next_month")).unwrap();
    let next = widget(bridge.action(
        &mut tester.tree,
        request(lookup(&bridge, &live, next), Action::Click, None),
    ));
    let page = tester
        .with_mount(|tree, store, _, mount| {
            composite_mount.date_time_picker_action(tree, store, mount, &mut composite, next)
        })
        .unwrap();
    assert!(page.handled);
    assert_eq!(page.edits().count(), 0);
    project(
        &mut tester,
        &mut field_mount,
        &mut composite_mount,
        &field,
        &composite,
    );
    apply(&mut tester, &mut bridge, &mut live);
    let page_grid = lookup(&bridge, &live, grid);
    assert_eq!(page_grid.label().as_deref(), Some("April 2024 – May 2024"));
    assert_eq!(page_grid.data().row_count(), Some(12));
    assert_eq!(
        live.state().focus().unwrap().label().as_deref(),
        Some("Monday, April 1, 2024")
    );
    assert_eq!(composite.edit_session().active_tx(), Some(begin.tx()));
    assert_eq!(
        composite_mount
            .bind_date_time_picker_edits(&tester.tree, &mut composite)
            .unwrap()
            .edits()
            .count(),
        0
    );

    let drill = request(lookup(&bridge, &live, drill_up), Action::Click, None);
    let drill = widget(bridge.action(&mut tester.tree, drill));
    tester
        .with_mount(|tree, store, _, mount| {
            assert!(
                composite_mount
                    .date_time_picker_action(tree, store, mount, &mut composite, drill)
                    .handled
            );
        })
        .unwrap();
    assert_eq!(composite.calendar().view(), CalendarView::Month);
    project(
        &mut tester,
        &mut field_mount,
        &mut composite_mount,
        &field,
        &composite,
    );
    apply(&mut tester, &mut bridge, &mut live);
    let grid_node = lookup(&bridge, &live, grid);
    assert_eq!(grid_node.data().row_count(), Some(3));
    assert_eq!(grid_node.data().column_count(), Some(4));
    assert_eq!(
        live.state().focus().unwrap().label().as_deref(),
        Some("April")
    );
    let march = grid_node
        .children()
        .next()
        .unwrap()
        .children()
        .nth(2)
        .unwrap();
    let march = widget(bridge.action(&mut tester.tree, request(march, Action::Click, None)));
    tester
        .with_mount(|tree, store, _, mount| {
            assert!(
                composite_mount
                    .date_time_picker_action(tree, store, mount, &mut composite, march)
                    .handled
            );
        })
        .unwrap();
    project(
        &mut tester,
        &mut field_mount,
        &mut composite_mount,
        &field,
        &composite,
    );
    apply(&mut tester, &mut bridge, &mut live);
    let grid_node = lookup(&bridge, &live, grid);
    let march_day = grid_node.data().active_descendant().unwrap();
    let march_day = live
        .state()
        .node_by_tree_local_id(march_day, TreeId::ROOT)
        .unwrap();
    assert_eq!(march_day.label().as_deref(), Some("Friday, March 1, 2024"));
    assert_eq!(march_day.data().column_index(), Some(4));
    let day = widget(bridge.action(&mut tester.tree, request(march_day, Action::Click, None)));
    let edit = tester
        .with_mount(|tree, store, _, mount| {
            composite_mount.date_time_picker_action(tree, store, mount, &mut composite, day)
        })
        .unwrap();
    assert_eq!(
        edit.edits()
            .map(|edit| (edit.tx(), edit.phase()))
            .collect::<Vec<_>>(),
        [(begin.tx(), EditPhase::Live)]
    );
    let commit = composite.blur().edits().next().unwrap();
    assert_eq!(commit.tx(), begin.tx());
    assert_eq!(commit.key(), begin.key());
    assert_eq!(commit.value().to_string(), "2024-03-01T09:16:00");
    assert_eq!(composite.value(), baseline);
    let key = commit.key().unwrap();
    let canonical = commit
        .value()
        .date()
        .to_datetime(Time::new(9, 20, 0, 0).unwrap());
    assert!(
        composite_mount
            .settle_date_time_picker(
                &tester.tree,
                &mut composite,
                key,
                WriteOutcome::Accepted {
                    canonical,
                    revision: 2
                }
            )
            .unwrap()
    );
    assert!(
        !composite_mount
            .settle_date_time_picker(
                &tester.tree,
                &mut composite,
                key,
                WriteOutcome::Accepted {
                    canonical: baseline,
                    revision: 3
                }
            )
            .unwrap()
    );
    assert_eq!(composite.value(), canonical);
    assert_eq!(composite.date_field().value(), Some(canonical.date()));
    assert_eq!(composite.time_picker().value(), canonical.time());
    project(
        &mut tester,
        &mut field_mount,
        &mut composite_mount,
        &field,
        &composite,
    );
    apply(&mut tester, &mut bridge, &mut live);
    assert_eq!(
        lookup(&bridge, &live, minute).data().numeric_value(),
        Some(20.0)
    );
    // Reproject the same leap day under both locale week origins.
    for (locale, expected) in [
        ("en-US", 4),
        #[cfg(feature = "locale-de-de")]
        ("de-DE", 3),
    ] {
        let options = CalendarOptions::for_locale(locale);
        let labels = CalendarLocaleLabels::for_locale(locale);
        let mut localized = DateTimePickerState::new(
            date(29).to_datetime(canonical.time()),
            DateFieldOptions::default(),
            options,
            TimePickerOptions::default(),
        )
        .unwrap();
        composite_mount
            .bind_date_time_picker_edits(&tester.tree, &mut localized)
            .unwrap();
        assert_eq!(
            localized
                .calendar()
                .month_grids()
                .next()
                .unwrap()
                .week_start()
                .weekday(),
            labels.first_day_of_week
        );
        publish_date_time_picker(&mut tester.store, composite_path, &localized, &labels);
        tester
            .with_mount(|tree, store, base, mount| {
                base.flush_with_mount_deltas(tree, store, mount, |tree, _, mount, delta| {
                    composite_mount.sync(tree, mount, delta);
                })
                .unwrap();
                assert!(
                    composite_mount
                        .project_date_time_picker(tree, store, mount, &localized, &labels)
                );
            })
            .unwrap();
        apply(&mut tester, &mut bridge, &mut live);
        let id = lookup(&bridge, &live, grid)
            .data()
            .active_descendant()
            .unwrap();
        let leap = live
            .state()
            .node_by_tree_local_id(id, TreeId::ROOT)
            .unwrap();
        assert_eq!(leap.data().column_index(), Some(expected));
        assert!(leap.label().unwrap().contains("29"));
        assert_eq!(localized.value().time(), canonical.time());
    }
    composite_mount
        .bind_date_time_picker_edits(&tester.tree, &mut composite)
        .unwrap();
    composite.set_calendar_view(CalendarView::Year);
    for view in [CalendarView::Year, CalendarView::Month, CalendarView::Day] {
        project(
            &mut tester,
            &mut field_mount,
            &mut composite_mount,
            &field,
            &composite,
        );
        apply(&mut tester, &mut bridge, &mut live);
        assert_eq!(composite.calendar().view(), view);
        assert_eq!(
            lookup(&bridge, &live, grid).data().column_count(),
            Some(view.columns())
        );
        assert_eq!(composite.time_picker().value(), canonical.time());
        assert_eq!(composite.date_field().value(), Some(canonical.date()));
        if view != CalendarView::Day {
            let escape =
                composite.handle_calendar_key(&KeyCode::Escape, Modifiers::default(), false);
            assert!(escape.handled);
            assert_eq!(escape.edits().count(), 0);
        }
    }
}

fn mounted_composite() -> (
    FretTester,
    DateTimeMount,
    DateTimePickerState,
    fret_data::PathId,
) {
    let clock = |minute| Time::new(9, minute, 0, 0).unwrap();
    let baseline = date(20).to_datetime(clock(30));
    let mut state = DateTimePickerState::new(
        baseline,
        DateFieldOptions::default(),
        CalendarOptions::default(),
        TimePickerOptions::default().with(|opts| {
            opts.min_time = Some(clock(15));
            opts.max_time = Some(clock(45));
        }),
    )
    .unwrap();
    let labels = CalendarLocaleLabels::default();
    let field = DateFieldState::new(None, date(1), DateFieldOptions::default()).unwrap();
    let mut store = DataStore::new();
    let field_path = store.path("datetime.field");
    let path = store.path("datetime.composite");
    assert!(publish_date_field(&mut store, field_path, &field));
    assert!(publish_date_time_picker(&mut store, path, &state, &labels));
    let mut tester = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(SKIN, DATETIME_TAGS).unwrap(),
        "SegmentedSkin",
        (560.0, 520.0),
        DATETIME_TAGS,
        store,
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    let mounted = tester
        .with_mount(|tree, _, _, mount| {
            let root = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("date_time_picker"))
                .unwrap();
            DateTimeMount::bind(tree, mount, root).unwrap()
        })
        .unwrap();
    assert_eq!(
        mounted
            .bind_date_time_picker_edits(&tester.tree, &mut state)
            .unwrap()
            .edits()
            .count(),
        0
    );
    tester
        .with_mount(|tree, store, _, mount| {
            assert!(mounted.project_date_time_picker(tree, store, mount, &state, &labels));
        })
        .unwrap();
    (tester, mounted, state, path)
}

#[test]
fn read_only_calendar_browses_without_staging_or_committing_a_day() {
    let (mut tester, mounted, mut state, _) = mounted_composite();
    let grid = mounted.parts().part(PartId("grid")).unwrap();
    let picker = mounted.parts().root();
    let baseline = state.value();
    tester
        .tree
        .set_pseudo_state(picker, PseudoState::READ_ONLY, true);
    assert!(tester.tree.set_focus_in(tester.root(), grid));
    let key = |tester: &mut FretTester, state: &mut DateTimePickerState, code| {
        mounted.date_time_picker_key(
            &mut tester.tree,
            state,
            grid,
            &KeyStroke::logical(code, Modifiers::default()),
            false,
        )
    };
    assert!(key(&mut tester, &mut state, KeyCode::Arrow(NavDirection::Right)).handled);
    assert_eq!(state.calendar().focused_date(), date(21));
    for code in [KeyCode::Enter, KeyCode::Space, KeyCode::NumpadEnter] {
        let update = key(&mut tester, &mut state, code);
        assert!(!update.handled);
        assert_eq!(update.edits().count(), 0);
    }
    assert_eq!(state.blur().edits().count(), 0);
    assert_eq!(state.displayed(), Some(baseline));
    assert_eq!(
        state.calendar().selection(),
        CalendarSelection::Single(date(20))
    );
    assert!(state.edit_session().active_tx().is_none());
    for code in [
        KeyCode::PageDown,
        KeyCode::PageUp,
        KeyCode::Home,
        KeyCode::End,
    ] {
        assert!(key(&mut tester, &mut state, code).handled);
    }
    for view in [CalendarView::Month, CalendarView::Year] {
        CalendarTarget::DrillUp.activate_date_time(&mut state);
        assert_eq!(state.calendar().view(), view);
    }
    for view in [CalendarView::Month, CalendarView::Day] {
        assert!(key(&mut tester, &mut state, KeyCode::Enter).handled);
        assert_eq!(state.calendar().view(), view);
    }
    assert_eq!(state.blur().edits().count(), 0);
    tester
        .tree
        .set_pseudo_state(picker, PseudoState::READ_ONLY, false);
    assert!(key(&mut tester, &mut state, KeyCode::Arrow(NavDirection::Right)).handled);
    let selected = state.calendar().focused_date();
    let update = key(&mut tester, &mut state, KeyCode::Enter);
    assert_eq!(
        update.edits().map(|edit| edit.phase()).collect::<Vec<_>>(),
        [EditPhase::Begin, EditPhase::Live]
    );
    let commit = state.blur().edits().next().unwrap();
    assert_eq!(
        (commit.phase(), commit.value().date()),
        (EditPhase::Commit, selected)
    );
}

#[test]
fn calendar_activation_uses_the_originating_seat_and_honors_global_modals() {
    use fret_core::{
        NodeKind, NodeStyle,
        behaviors::{FocusScope, OpenPresentation},
        semantics::SemanticsActions,
    };
    let (mut tester, mounted, mut state, _) = mounted_composite();
    let root = tester.root();
    let seat = SeatId(1);
    let day = tester
        .with_mount(|tree, store, _, mount| {
            mounted
                .parts()
                .nodes(PartId("day"))
                .find(|&node| {
                    mounted.calendar_target(tree, store, mount, node)
                        == Some(CalendarTarget::Day(date(21)))
                })
                .unwrap()
        })
        .unwrap();
    let request = SemanticActionRequest::new(&tester.tree, day, SemanticsActions::ACTIVATE, None);
    let scope = tester.tree.spawn(NodeKind::Box, NodeStyle::default());
    let local = tester.tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.focus_mode = fret_core::FocusMode::All),
    );
    tester.tree.append_child(root, scope).unwrap();
    tester.tree.append_child(scope, local).unwrap();
    tester.tree.set_focus_scope(
        scope,
        Some(FocusScope {
            trap: true,
            ..Default::default()
        }),
    );
    assert!(tester.tree.set_focus_for_seat(root, SeatId::PRIMARY, local));
    let activate =
        |tester: &mut FretTester, state: &mut DateTimePickerState, seat, allowed: bool| {
            tester
                .with_mount(|tree, store, _, mount| {
                    tree.with_input_origin(root, seat, |tree| {
                        let expected = allowed.then_some(CalendarTarget::Day(date(21)));
                        assert_eq!(mounted.calendar_target(tree, store, mount, day), expected);
                        assert_eq!(
                            mounted.calendar_action(tree, store, mount, request),
                            expected
                        );
                        mounted.date_time_picker_action(tree, store, mount, state, request)
                    })
                })
                .unwrap()
        };
    assert!(!activate(&mut tester, &mut state, SeatId::PRIMARY, false).handled);
    let update = activate(&mut tester, &mut state, seat, true);
    assert!(
        update
            .edits()
            .any(|edit| edit.phase() == EditPhase::Commit && edit.value().date() == date(21))
    );
    let modal = tester.tree.spawn(NodeKind::Box, NodeStyle::default());
    tester
        .tree
        .open_presentation(OpenPresentation::surface(
            root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    assert!(!activate(&mut tester, &mut state, seat, false).handled);
}

#[test]
fn mounted_composite_routes_date_and_time_errors_to_the_focused_subfield() {
    let (mut tester, mut mounted, mut state, path) = mounted_composite();
    let clock = |minute| Time::new(9, minute, 0, 0).unwrap();
    let baseline = state.value();
    let labels = CalendarLocaleLabels::default();
    let day = mounted.date_segment_node(DateSegment::Day).unwrap();
    let minute = mounted.time_segment_node(TimeSegment::Minute).unwrap();
    let project =
        |tester: &mut FretTester, mounted: &mut DateTimeMount, state: &DateTimePickerState| {
            publish_date_time_picker(&mut tester.store, path, state, &labels);
            tester
                .with_mount(|tree, store, base, mount| {
                    base.flush_with_mount_deltas(tree, store, mount, |tree, _, mount, delta| {
                        mounted.sync(tree, mount, delta);
                    })
                    .unwrap();
                    assert!(mounted.project_date_time_picker(tree, store, mount, state, &labels));
                })
                .unwrap();
        };
    project(&mut tester, &mut mounted, &state);
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let [initial]: [_; 1] = updates(&mut tester, &mut bridge).try_into().unwrap();
    let mut live = Tree::new(initial, true);
    let root = tester.root();
    let key = |tester: &mut FretTester,
               mounted: &DateTimeMount,
               state: &mut DateTimePickerState,
               node,
               key| {
        let stroke = KeyStroke::logical(key, Modifiers::default());
        let response = tester.dispatch_raw(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        assert_eq!(response.target, Some(node));
        let update = mounted.date_time_picker_key(&mut tester.tree, state, node, &stroke, false);
        assert!(update.handled);
        tester.dispatch_raw(InputEvent::KeyUp { stroke });
        update
    };
    let check = |bridge: &Accessibility,
                 live: &Tree,
                 segment,
                 error: Option<fret_a11y::accesskit::NodeId>| {
        let spin = lookup(bridge, live, segment);
        assert_eq!(spin.role(), Role::SpinButton);
        assert_eq!(spin.data().invalid(), error.map(|_| Invalid::True));
        assert_eq!(spin.data().error_message(), error);
    };

    assert!(tester.tree.set_focus_in(root, day));
    let hour = mounted.time_segment_node(TimeSegment::Hour).unwrap();
    for (from, direction, to) in [
        (day, NavDirection::Right, hour),
        (hour, NavDirection::Left, day),
    ] {
        let update = key(
            &mut tester,
            &mounted,
            &mut state,
            from,
            KeyCode::Arrow(direction),
        );
        assert_eq!(update.edits().count(), 0);
        assert_eq!(tester.tree.focused(), Some(to));
        apply(&mut tester, &mut bridge, &mut live);
        assert_eq!(
            live.state().focus().unwrap().locate(),
            lookup(&bridge, &live, to).locate()
        );
    }
    let update = key(&mut tester, &mounted, &mut state, day, KeyCode::Backspace);
    let [begin]: [_; 1] = update.edits().collect::<Vec<_>>().try_into().unwrap();
    assert_eq!(
        (begin.phase(), begin.baseline()),
        (EditPhase::Begin, baseline)
    );
    assert_eq!(
        key(&mut tester, &mounted, &mut state, day, KeyCode::Enter)
            .edits()
            .count(),
        0
    );
    assert!(matches!(
        state.validation(),
        Some(DateTimePickerError::Date(_))
    ));
    project(&mut tester, &mut mounted, &state);
    apply(&mut tester, &mut bridge, &mut live);
    let date_error = lookup(
        &bridge,
        &live,
        mounted.parts().part(PartId("date_error")).unwrap(),
    );
    assert_eq!(date_error.role(), Role::Alert);
    let date_error_id = date_error.locate().0;
    check(&bridge, &live, day, Some(date_error_id));
    check(&bridge, &live, minute, None);

    assert!(tester.tree.set_focus_in(root, minute));
    project(&mut tester, &mut mounted, &state);
    apply(&mut tester, &mut bridge, &mut live);
    check(&bridge, &live, day, None);
    check(&bridge, &live, minute, None);

    assert!(tester.tree.set_focus_in(root, day));
    let [end]: [_; 1] = segment_edge(&mut tester, day, KeyCode::End, |tree, stroke| {
        mounted.date_time_picker_key(tree, &mut state, day, stroke, false)
    })
    .edits()
    .collect::<Vec<_>>()
    .try_into()
    .unwrap();
    let leap_day = date(29).to_datetime(clock(30));
    assert_eq!(
        (end.tx(), end.phase(), end.value()),
        (begin.tx(), EditPhase::Live, leap_day)
    );
    project(&mut tester, &mut mounted, &state);
    apply(&mut tester, &mut bridge, &mut live);
    check(&bridge, &live, day, None);
    assert!(
        live.state()
            .node_by_tree_local_id(date_error_id, TreeId::ROOT)
            .is_none()
    );

    assert!(tester.tree.set_focus_in(root, minute));
    let set = request(
        lookup(&bridge, &live, minute),
        Action::SetValue,
        Some(ActionData::NumericValue(10.0)),
    );
    let set = widget(bridge.action(&mut tester.tree, set));
    let update = tester
        .with_mount(|tree, store, _, mount| {
            mounted.date_time_picker_action(tree, store, mount, &mut state, set)
        })
        .unwrap();
    assert!(update.handled);
    assert_eq!(update.edits().count(), 0);
    assert_eq!(state.displayed(), Some(date(29).to_datetime(clock(10))));
    assert_eq!(
        state.validation(),
        Some(DateTimePickerError::TimeOutOfRange)
    );
    assert_eq!(
        key(&mut tester, &mounted, &mut state, minute, KeyCode::Enter)
            .edits()
            .count(),
        0
    );
    assert_eq!(state.value(), baseline);
    project(&mut tester, &mut mounted, &state);
    apply(&mut tester, &mut bridge, &mut live);
    let projected = tester.store.get(path).unwrap().as_object().unwrap();
    assert_eq!(
        projected["time"].as_object().unwrap()["invalid"],
        UiValue::Bool(true)
    );
    let time_error = lookup(
        &bridge,
        &live,
        mounted.parts().part(PartId("time_error")).unwrap(),
    );
    assert_eq!(time_error.role(), Role::Alert);
    let time_error_id = time_error.locate().0;
    check(&bridge, &live, minute, Some(time_error_id));
    check(&bridge, &live, day, None);

    let [home]: [_; 1] = segment_edge(&mut tester, minute, KeyCode::Home, |tree, stroke| {
        mounted.date_time_picker_key(tree, &mut state, minute, stroke, false)
    })
    .edits()
    .collect::<Vec<_>>()
    .try_into()
    .unwrap();
    assert_eq!(
        (home.tx(), home.phase(), home.value()),
        (begin.tx(), EditPhase::Live, date(29).to_datetime(clock(15)))
    );
    project(&mut tester, &mut mounted, &state);
    apply(&mut tester, &mut bridge, &mut live);
    check(&bridge, &live, minute, None);
    check(&bridge, &live, day, None);
    assert!(
        live.state()
            .node_by_tree_local_id(time_error_id, TreeId::ROOT)
            .is_none()
    );
    let [commit]: [_; 1] = key(&mut tester, &mounted, &mut state, minute, KeyCode::Enter)
        .edits()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert_eq!(
        (commit.tx(), commit.key(), commit.phase(), commit.value()),
        (begin.tx(), begin.key(), EditPhase::Commit, home.value())
    );
    assert_eq!(state.value(), baseline);
    assert!(
        mounted
            .settle_date_time_picker(
                &tester.tree,
                &mut state,
                commit.key().unwrap(),
                WriteOutcome::Accepted {
                    canonical: commit.value(),
                    revision: 1
                }
            )
            .unwrap()
    );
    assert_eq!(state.value(), home.value());

    for (draft, step, bound) in [
        (50.0, Action::Increment, 45),
        (10.0, Action::Increment, 15),
        (50.0, Action::Decrement, 45),
        (10.0, Action::Decrement, 15),
    ] {
        for (action, data) in [
            (Action::SetValue, Some(ActionData::NumericValue(draft))),
            (step, None),
        ] {
            let request = request(lookup(&bridge, &live, minute), action, data);
            let request = widget(bridge.action(&mut tester.tree, request));
            let update = tester
                .with_mount(|tree, store, _, mount| {
                    mounted.date_time_picker_action(tree, store, mount, &mut state, request)
                })
                .unwrap();
            assert!(update.handled);
            if action == Action::SetValue {
                assert_eq!(
                    state.validation(),
                    Some(DateTimePickerError::TimeOutOfRange)
                );
                project(&mut tester, &mut mounted, &state);
                apply(&mut tester, &mut bridge, &mut live);
            } else {
                let expected = date(29).to_datetime(clock(bound));
                assert_eq!(state.displayed(), Some(expected));
                assert_eq!(state.validation(), None);
                assert!(update.edits().any(|edit| edit.value() == expected));
            }
        }
    }
}
