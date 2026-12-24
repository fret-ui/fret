use super::*;

#[test]
fn wrapped_editor_keeps_core_preedit_and_commits_the_raw_draft() {
    let skin = r#"@fret(1)
component Editor() wraps headless::DatePicker {
    col {
        col {
            text("Start date", selectable: false)
            text_input(w: 160px, h: 24px) as part input
        }
        col as part dialog { text("Choose a date", selectable: false) }
    }
}
export component Wrapped() {
    row { Editor() }
}
"#;
    let mut calendar = CalendarState::new(date(20), CalendarOptions::default());
    calendar.set_selection(CalendarSelection::Single(date(20)));
    let mut picker = DatePickerState::new(calendar, DateFormatSpec::ISO);
    let mut tester = FretTester::mount(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Wrapped",
        (320.0, 120.0),
        DATETIME_TAGS,
    )
    .unwrap();
    let mut date_mount = tester
        .with_mount(|tree, _, _, mount| {
            let root = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("date_picker"))
                .unwrap();
            DateTimeMount::bind(tree, mount, root).unwrap()
        })
        .unwrap();
    let input = date_mount.parts().part(PartId("input")).unwrap();
    assert!(date_mount.project_date_picker(&mut tester.tree, &picker));
    tester.pump(Duration::ZERO).unwrap();
    assert!(tester.tree.set_focus_in(tester.root(), input));
    let stroke = KeyStroke {
        key: KeyCode::Arrow(NavDirection::Down),
        modifiers: Modifiers {
            alt: true,
            ..Default::default()
        },
        physical_key: None,
    };
    let open = tester.dispatch_raw(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    assert_eq!(open.target, Some(input));
    let opened = picker.handle_key(&stroke.key, stroke.modifiers);
    assert!(opened.handled);
    assert_eq!(opened.edits().count(), 0);
    assert!(picker.is_open());
    let begin = picker.input("2024-02-").edits().next().unwrap();
    assert_eq!(begin.phase, EditPhase::Begin);
    assert!(tester.tree.set_text_selection_utf16(input, [0, 10]));
    let preedit = tester.dispatch_raw(InputEvent::ImePreedit {
        text: "２０２４-2".into(),
        selection_utf16: None,
    });
    assert!(preedit.consumed);
    assert_eq!(preedit.verdict, InputRoutingVerdict::Ime);
    picker.begin_composition();
    picker.input(date_mount.editor_text(&tester.tree).unwrap());
    let marked = tester.tree.marked_range_utf16(input).unwrap();
    let revision = tester.tree.text_edit(input).unwrap().doc_revision();
    let external = CalendarSelection::Single(Date::new(2025, 2, 28).unwrap());
    let cancel = picker
        .sync_external(external)
        .unwrap()
        .edits()
        .next()
        .unwrap();
    assert_eq!((cancel.tx, cancel.phase), (begin.tx, EditPhase::Cancel));
    assert!(date_mount.project_date_picker(&mut tester.tree, &picker));
    assert_eq!(date_mount.editor_text(&tester.tree), Some("２０２４-2"));
    assert_eq!(tester.tree.marked_range_utf16(input), Some(marked));
    assert_eq!(
        tester.tree.text_edit(input).unwrap().doc_revision(),
        revision
    );
    let enter = KeyStroke {
        key: KeyCode::Enter,
        modifiers: Modifiers::default(),
        physical_key: None,
    };
    let ime_confirm = tester.dispatch_raw(InputEvent::KeyDown {
        stroke: enter.clone(),
        repeat: false,
    });
    assert!(ime_confirm.ime_owned);
    assert!(!picker.handle_key(&enter.key, enter.modifiers).handled);
    assert!(
        tester
            .dispatch_raw(InputEvent::TextCommit("2024-2-27".into()))
            .consumed
    );
    tester.dispatch_raw(InputEvent::KeyUp {
        stroke: enter.clone(),
    });
    let composition = picker.commit_composition(date_mount.editor_text(&tester.tree).unwrap());
    assert_eq!(composition.edits().next().unwrap().baseline, external);
    assert!(date_mount.project_date_picker(&mut tester.tree, &picker));
    assert_eq!(date_mount.editor_text(&tester.tree), Some("2024-2-27"));
    assert_eq!(
        tester
            .dispatch_raw(InputEvent::KeyDown {
                stroke: enter.clone(),
                repeat: false
            })
            .target,
        Some(input)
    );
    let commit = picker
        .handle_key(&enter.key, enter.modifiers)
        .edits()
        .next()
        .unwrap();
    assert_eq!(
        (commit.phase, commit.value),
        (EditPhase::Commit, CalendarSelection::Single(date(27)))
    );
    assert!(date_mount.project_date_picker(&mut tester.tree, &picker));
    assert!(tester.tree.marked_range_utf16(input).is_none());
    assert_eq!(date_mount.editor_text(&tester.tree), Some("2024-02-27"));
    let dialog = date_mount.parts().part(PartId("dialog")).unwrap();
    assert!(!tester.tree.is_available(dialog));
    date_mount.detach(&mut tester.tree);
    assert!(tester.tree.is_available(dialog));
}

#[test]
fn mounted_pickers_settle_atomic_semantic_edits_and_ignore_old_bindings() {
    let skin = r#"@fret(1)
component DateEditor() wraps headless::DatePicker {
    col { text_input(w: 160px, h: 24px) as part input }
}
component TimeEditor() wraps headless::TimePicker {
    col {
        frame(w: 40px, h: 24px) as part hour
        frame(w: 40px, h: 24px) as part minute
    }
}
export component Pickers() {
    col {
        DateEditor()
        TimeEditor()
    }
}
"#;
    let mut tester = FretTester::mount(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Pickers",
        (320.0, 120.0),
        DATETIME_TAGS,
    )
    .unwrap();
    let [date_mount, mut time_mount] = tester
        .with_mount(|tree, _, _, mount| {
            ["date_picker", "time_picker"].map(|tag| {
                let root = mount
                    .live_nodes()
                    .find(|&node| mount.tag(node) == Some(tag))
                    .unwrap();
                DateTimeMount::bind(tree, mount, root).unwrap()
            })
        })
        .unwrap();
    let input = date_mount.parts().part(PartId("input")).unwrap();
    let minute = time_mount.time_segment_node(TimeSegment::Minute).unwrap();
    let selection = |day| CalendarSelection::Single(date(day));
    let clock = |minute| Time::new(13, minute, 0, 0).unwrap();
    let mut calendar = CalendarState::new(date(20), CalendarOptions::default());
    assert!(calendar.set_selection(selection(20)));
    let mut date_picker = DatePickerState::new(calendar, DateFormatSpec::ISO);
    let mut time_picker = TimePickerState::new(clock(7), TimePickerOptions::default()).unwrap();
    assert!(
        date_mount
            .bind_date_picker_edits(&tester.tree, &mut date_picker)
            .is_some()
    );
    assert!(
        time_mount
            .bind_time_picker_edits(&tester.tree, &mut time_picker)
            .is_some()
    );
    assert!(date_mount.project_date_picker(&mut tester.tree, &date_picker));
    assert!(time_mount.project_time_picker(&mut tester.tree, &time_picker));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let [initial]: [_; 1] = updates(&mut tester, &mut bridge).try_into().unwrap();
    let mut live = Tree::new(initial, true);
    let rejection = WriteOutcome::Rejected(WriteRejection {
        code: "rejected".into(),
        message: "The host declined the change.".into(),
    });

    let set_date = |tester: &mut FretTester,
                    picker: &mut DatePickerState,
                    bridge: &Accessibility,
                    live: &Tree,
                    draft: &str| {
        let set = request(
            lookup(bridge, live, input),
            Action::SetValue,
            Some(ActionData::Value(draft.into())),
        );
        let action = widget(bridge.action(&mut tester.tree, set));
        date_mount.date_picker_action(&tester.tree, picker, action)
    };
    assert_ne!(tester.tree.focused(), Some(input));
    let invalid = set_date(&mut tester, &mut date_picker, &bridge, &live, "2025-02-29");
    assert!(invalid.handled);
    assert_eq!(invalid.edits().count(), 0);
    assert!(!date_picker.edit_session().is_active());
    assert!(date_mount.project_date_picker(&mut tester.tree, &date_picker));
    apply(&mut tester, &mut bridge, &mut live);
    let first = atomic_commit(set_date(
        &mut tester,
        &mut date_picker,
        &bridge,
        &live,
        "2024-02-22",
    ));
    assert_eq!(first.baseline, selection(20));
    assert_eq!(first.value, selection(22));
    assert_eq!(date_picker.value(), selection(20));
    assert_eq!(date_picker.draft(), "2024-02-22");
    assert!(!date_picker.edit_session().is_active());
    let root = tester.root();
    assert!(tester.tree.set_focus_in(root, input));
    assert!(date_mount.project_date_picker(&mut tester.tree, &date_picker));
    apply(&mut tester, &mut bridge, &mut live);
    let newer = set_date(&mut tester, &mut date_picker, &bridge, &live, " 2024-2-24 ");
    assert_eq!(
        newer.edits().map(|edit| edit.phase).collect::<Vec<_>>(),
        [EditPhase::Begin, EditPhase::Live]
    );
    assert!(
        date_mount
            .settle_date_picker(
                &tester.tree,
                &mut date_picker,
                first.key.unwrap(),
                rejection.clone()
            )
            .unwrap()
    );
    assert!(
        !date_mount
            .settle_date_picker(
                &tester.tree,
                &mut date_picker,
                first.key.unwrap(),
                rejection
            )
            .unwrap()
    );
    assert_eq!(date_picker.draft(), " 2024-2-24 ");
    assert!(date_picker.edit_session().is_active());
    let newer = date_picker.commit().edits().next().unwrap();
    assert!(
        date_mount
            .observe_date_picker(&tester.tree, &mut date_picker, selection(23), 2)
            .unwrap()
    );
    assert_eq!(date_picker.draft(), "2024-02-24");
    assert!(
        date_mount
            .settle_date_picker(
                &tester.tree,
                &mut date_picker,
                newer.key.unwrap(),
                WriteOutcome::Accepted {
                    canonical: selection(25),
                    revision: 3,
                }
            )
            .unwrap()
    );
    assert_eq!(date_picker.value(), selection(25));
    assert_eq!(date_picker.draft(), "2024-02-25");

    assert_ne!(tester.tree.focused(), Some(minute));
    let mut edits = Vec::new();
    for (action, data, result) in [
        (Action::Increment, None, clock(8)),
        (Action::Decrement, None, clock(7)),
        (
            Action::SetValue,
            Some(ActionData::NumericValue(24.0)),
            clock(24),
        ),
    ] {
        let request = request(lookup(&bridge, &live, minute), action, data);
        let action = widget(bridge.action(&mut tester.tree, request));
        let edit =
            atomic_commit(time_mount.time_picker_action(&tester.tree, &mut time_picker, action));
        assert_eq!(edit.value, result);
        assert_eq!(time_picker.displayed(), result);
        assert_eq!(time_picker.value(), clock(7));
        assert!(!time_picker.edit_session().is_active());
        edits.push(edit.key.unwrap());
        assert!(time_mount.project_time_picker(&mut tester.tree, &time_picker));
        apply(&mut tester, &mut bridge, &mut live);
    }
    assert!(time_mount.observe_time_picker(&tester.tree, &mut time_picker, clock(30), 12));
    assert_eq!(time_picker.displayed(), clock(24));
    assert!(time_mount.settle_time_picker(
        &tester.tree,
        &mut time_picker,
        edits[2],
        WriteOutcome::Accepted {
            canonical: clock(25),
            revision: 11,
        }
    ));
    assert!(time_mount.settle_time_picker(
        &tester.tree,
        &mut time_picker,
        edits[0],
        WriteOutcome::Conflict {
            current: clock(9),
            revision: 10,
        }
    ));
    assert_eq!(time_picker.value(), clock(30));
    assert_eq!(time_picker.displayed(), clock(30));

    time_picker.step(true);
    assert!(time_picker.edit_session().is_active());
    let reset_tx = time_picker.edit_session().active_tx().unwrap();
    tester
        .with_mount(|tree, _, _, mount| {
            let delta = MountDelta {
                sessions_reset: vec![minute],
                ..Default::default()
            };
            assert!(time_mount.sync(tree, mount, &delta));
        })
        .unwrap();
    let reject = WriteOutcome::Rejected(WriteRejection {
        code: "stale".into(),
        message: "Stale binding.".into(),
    });
    assert!(!time_mount.settle_time_picker(
        &tester.tree,
        &mut time_picker,
        edits[1],
        reject.clone()
    ));
    let cancel = time_mount
        .bind_time_picker_edits(&tester.tree, &mut time_picker)
        .unwrap();
    let cancelled = cancel.edits().next().unwrap();
    assert_eq!(
        (cancelled.tx, cancelled.phase),
        (reset_tx, EditPhase::Cancel)
    );
    assert!(!time_mount.settle_time_picker(&tester.tree, &mut time_picker, edits[1], reject));
    assert_eq!(time_picker.displayed(), clock(30));
    assert!(time_mount.observe_time_picker(&tester.tree, &mut time_picker, clock(35), 1));
    assert_eq!(time_picker.value(), clock(35));
}

#[test]
fn date_picker_browsing_preserves_pending_commit_ownership() {
    let source = r#"@fret(1)
export component Picker() wraps headless::DatePicker {
    col { text_input as part input }
}
"#;
    let mut tester = FretTester::mount(
        fret_data::blueprint::parse_blueprint_with_tags(source, DATETIME_TAGS).unwrap(),
        "Picker",
        (300.0, 160.0),
        DATETIME_TAGS,
    )
    .unwrap();
    let mounted = tester
        .with_mount(|tree, _, _, mount| {
            let node = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("date_picker"))
                .unwrap();
            DateTimeMount::bind(tree, mount, node).unwrap()
        })
        .unwrap();
    let baseline = CalendarSelection::Single(date(20));
    let pending = CalendarSelection::Single(date(22));
    let mut calendar = CalendarState::new(date(20), CalendarOptions::default());
    assert!(calendar.set_selection(baseline));
    let mut picker = DatePickerState::new(calendar, DateFormatSpec::ISO);
    assert!(
        mounted
            .bind_date_picker_edits(&tester.tree, &mut picker)
            .is_some()
    );
    assert_eq!(picker.open_calendar().edits().count(), 0);
    let commit = atomic_commit(picker.click_date(date(22)));
    assert_eq!((commit.baseline, commit.value), (baseline, pending));
    assert!(!picker.is_open());
    assert_eq!(picker.open_calendar().edits().count(), 0);
    assert_eq!(
        picker
            .handle_calendar_key(&KeyCode::PageDown, Modifiers::default(), false)
            .edits()
            .count(),
        0
    );
    let browsed = picker.calendar().month();
    assert_ne!(browsed, date(22).first_of_month());
    assert_eq!(picker.calendar().selection(), pending);
    assert!(
        mounted
            .settle_date_picker(
                &tester.tree,
                &mut picker,
                commit.key.unwrap(),
                WriteOutcome::Rejected(WriteRejection {
                    code: "rejected".into(),
                    message: "Date no longer available".into(),
                })
            )
            .unwrap()
    );
    assert_eq!(picker.calendar().month(), browsed);
    assert_eq!(picker.calendar().selection(), baseline);
    assert_eq!(picker.draft(), "2024-02-20");
    assert!(!picker.edit_session().is_active());
    assert_eq!(
        picker
            .handle_key(&KeyCode::Enter, Modifiers::default())
            .edits()
            .count(),
        0
    );
    assert_eq!(picker.blur().edits().count(), 0);
    assert_eq!(picker.value(), baseline);
}

#[test]
fn controlled_blur_retires_preedit_even_if_the_popup_stays_open() {
    let source = r#"@fret(1)
export component Picker() wraps headless::DatePicker {
    col {
        text_input(w: 100px, h: 24px) as part input
        frame(w: 120px, h: 48px) as part dialog
    }
}
"#;
    let mut tester = FretTester::mount_with_store(
        fret_data::blueprint::parse_blueprint_with_tags(source, DATETIME_TAGS).unwrap(),
        "Picker",
        (300.0, 160.0),
        DATETIME_TAGS,
        DataStore::new(),
    )
    .unwrap();
    let mounted = tester
        .with_mount(|tree, _, _, mount| {
            let node = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("date_picker"))
                .unwrap();
            DateTimeMount::bind(tree, mount, node).unwrap()
        })
        .unwrap();
    let input = mounted.parts().part(PartId("input")).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    for veto in [true, false] {
        let mut picker = DatePickerState::new(
            CalendarState::new(date(20), CalendarOptions::default()),
            DateFormatSpec::ISO,
        );
        assert!(mounted.bind_date_picker_open(&tester.tree, &mut picker));
        assert!(mounted.observe_date_picker_open(&tester.tree, &mut picker, true));
        assert!(
            tester.tree.set_focus_in(tester.root(), input) || tester.tree.focused() == Some(input)
        );
        let draft = " 2024-02-21 ";
        picker.input(draft);
        picker.begin_composition();
        picker.input("preedit");
        assert_eq!(picker.blur().edits().count(), 0);
        assert!(!picker.is_composing());
        assert_eq!(picker.draft(), draft);
        if veto {
            picker.close_popup();
        } else {
            assert!(mounted.observe_date_picker_open(&tester.tree, &mut picker, false));
            assert!(!picker.is_open());
            picker.open_calendar();
        }
        let request = picker.open_request().unwrap();
        assert_eq!(request.open(), !veto);
        mounted
            .settle_date_picker_open(&tester.tree, &mut picker, request, !veto)
            .unwrap();
        assert!(picker.is_open());
        assert!(!picker.is_composing());
        assert_eq!(picker.draft(), draft);
        let right = KeyCode::Arrow(NavDirection::Right);
        assert!(
            picker
                .handle_calendar_key(&right, Modifiers::default(), false)
                .handled
        );
        let commit = picker.handle_calendar_key(&KeyCode::Enter, Modifiers::default(), false);
        assert!(commit.edits().any(|edit| edit.phase == EditPhase::Commit
            && edit.value == CalendarSelection::Single(date(22))));
    }
}

#[test]
fn controlled_date_picker_waits_for_open_and_dismissal_receipts() {
    let source = r#"@fret(1)
extern readonly popup_open: Bool = "datetime.open"
export component Picker() wraps headless::DatePicker {
    col {
        text_input(w: 100px, h: 24px) as part input
        frame(w: 120px, h: 48px, bg: #405060, visible: popup_open) as part dialog
    }
}
"#;
    for (kind, outside_reason) in [
        (LayerKind::Popover, DismissReason::PointerDownOutside),
        (LayerKind::Modal, DismissReason::Backdrop),
    ] {
        let mut store = DataStore::new();
        let open = store.path("datetime.open");
        assert!(store.set(open, false.into()));
        let mut tester = FretTester::mount_with_store(
            fret_data::blueprint::parse_blueprint_with_tags(source, DATETIME_TAGS).unwrap(),
            "Picker",
            (300.0, 160.0),
            DATETIME_TAGS,
            store,
        )
        .unwrap();
        let mounted = tester
            .with_mount(|tree, _, _, mount| {
                let node = mount
                    .live_nodes()
                    .find(|&node| mount.tag(node) == Some("date_picker"))
                    .unwrap();
                DateTimeMount::bind(tree, mount, node).unwrap()
            })
            .unwrap();
        let input = mounted.parts().part(PartId("input")).unwrap();
        let dialog = mounted.parts().part(PartId("dialog")).unwrap();
        let mut picker = DatePickerState::new(
            CalendarState::new(date(20), CalendarOptions::default()),
            DateFormatSpec::ISO,
        );
        assert!(mounted.bind_date_picker_open(&tester.tree, &mut picker));
        let root = tester.root();
        for (reason, accepted) in [(DismissReason::Escape, false), (outside_reason, true)] {
            if !picker.is_open() {
                assert_eq!(picker.open_calendar().edits().count(), 0);
                let stale = picker.open_request().unwrap();
                assert!(stale.open());
                assert!(!picker.is_open());
                assert!(
                    mounted
                        .settle_date_picker_open(&tester.tree, &mut picker, stale, false)
                        .is_some()
                );
                assert!(!picker.is_open());
                picker.open_calendar();
                let request = picker.open_request().unwrap();
                assert!(
                    mounted
                        .settle_date_picker_open(&tester.tree, &mut picker, stale, true)
                        .is_none()
                );
                assert!(
                    mounted
                        .settle_date_picker_open(&tester.tree, &mut picker, request, true)
                        .is_some()
                );
                assert!(tester.store.set(open, true.into()));
                assert!(tester.tree.set_focus_in(root, input));
                tester.pump(Duration::ZERO).unwrap();
                tester
                    .tree
                    .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                        root,
                        Layer::new(dialog, kind).with(|layer| {
                            layer.anchor = Some(input);
                            layer.placement = Some(Placement::default());
                            layer.dismiss_on_escape = true;
                            layer.dismiss_on_backdrop = true;
                            layer.dismiss_on_blur = true;
                            layer.hide_on_close = true;
                        }),
                    ))
                    .unwrap();
                assert!(mounted.project_date_picker(&mut tester.tree, &picker));
                tester.pump(Duration::ZERO).unwrap();
            }
            let opening = tester.tree.layer_open_generation(dialog).unwrap();
            if reason == DismissReason::Escape {
                if kind == LayerKind::Popover {
                    tester.dispatch_raw(InputEvent::WindowFocus(false));
                    let [blur]: [_; 1] = tester
                        .tree
                        .drain_dismiss_attempts()
                        .collect::<Vec<_>>()
                        .try_into()
                        .unwrap();
                    assert_eq!(blur.reason, DismissReason::Blur);
                    assert!(
                        mounted
                            .settle_date_picker_dismissal(
                                &mut tester.tree,
                                &mut picker,
                                blur,
                                false
                            )
                            .is_some()
                    );
                    assert_eq!(tester.tree.layer_open_generation(dialog), Some(opening));
                    tester.dispatch_raw(InputEvent::WindowFocus(true));
                    assert!(tester.tree.set_focus_in(root, input));
                }
                let stroke = KeyStroke::logical(KeyCode::Escape, Modifiers::default());
                tester.dispatch_raw(InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false,
                });
                picker.handle_key(&stroke.key, stroke.modifiers);
                tester.dispatch_raw(InputEvent::KeyUp { stroke });
            } else {
                let id = PointerId::Mouse;
                let point = [285.0, 145.0];
                let button = PointerButton::Primary;
                tester.dispatch_raw(InputEvent::PointerDown { id, point, button });
                tester.dispatch_raw(InputEvent::PointerUp { id, point, button });
            }
            picker.blur();
            assert!(picker.is_open());
            assert_eq!(tester.tree.layer_open_generation(dialog), Some(opening));
            let [attempt]: [_; 1] = tester
                .tree
                .drain_dismiss_attempts()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            assert!(attempt.reason == reason);
            assert!(
                mounted
                    .settle_date_picker_dismissal(&mut tester.tree, &mut picker, attempt, accepted)
                    .is_some()
            );
            assert_eq!(picker.is_open(), !accepted);
            assert_eq!(
                tester.tree.layer_open_generation(dialog),
                (!accepted).then_some(opening)
            );
            assert!(
                mounted
                    .settle_date_picker_dismissal(&mut tester.tree, &mut picker, attempt, true)
                    .is_none()
            );
            if accepted {
                assert!(tester.store.set(open, false.into()));
                assert!(mounted.project_date_picker(&mut tester.tree, &picker));
                tester.pump(Duration::ZERO).unwrap();
                assert!(!tester.tree.layers().contains(dialog));
            }
        }
    }
}

#[test]
fn date_picker_leaves_layer_exit_and_reopen_to_presence() {
    let skin = r#"@fret(1)
extern readonly popup_open: Bool = "datetime.open"
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Picker() wraps headless::DatePicker {
    col &surface @portal_host(space: .local, clip: .surface, modal: .surface) {
        text_input &opener(w: 160px, h: 24px) as part input
        if popup_open {
            frame &popup(w: 120px, h: 48px, bg: #405060) as part dialog
                @portal(to: &surface)
                @anchor_to(&opener, placement: .bottom_start)
                @animation(frames: leave, duration: 120ms, curve: .linear, track: "leave", phase: .exit)
        }
    }
}
"#;
    let mut store = DataStore::new();
    let open = store.path("datetime.open");
    assert!(store.set(open, false.into()));
    let mut tester = FretTester::mount_with_store(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Picker",
        (300.0, 160.0),
        DATETIME_TAGS,
        store,
    )
    .unwrap();
    let mut mounted = tester
        .with_mount(|tree, _, _, mount| {
            let root = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("date_picker"))
                .unwrap();
            DateTimeMount::bind(tree, mount, root).unwrap()
        })
        .unwrap();
    let mut picker = DatePickerState::new(
        CalendarState::new(date(20), CalendarOptions::default()),
        DateFormatSpec::ISO,
    );
    let project =
        |tester: &mut FretTester, mounted: &mut DateTimeMount, picker: &DatePickerState| {
            let _ = tester.store.set(open, picker.is_open().into());
            tester
                .with_mount(|tree, store, base, mount| {
                    base.flush_with_mount_deltas(tree, store, mount, |tree, _, mount, delta| {
                        mounted.sync(tree, mount, delta);
                    })
                    .unwrap();
                    assert!(mounted.project_date_picker(tree, picker));
                })
                .unwrap();
            tester.pump(Duration::ZERO).unwrap();
        };

    project(&mut tester, &mut mounted, &picker);
    picker.open_calendar();
    project(&mut tester, &mut mounted, &picker);
    let dialog = mounted.parts().part(PartId("dialog")).unwrap();
    let first_open = tester.tree.layer_open_generation(dialog).unwrap();
    tester.settle(Duration::from_millis(16), 60).unwrap();
    assert_eq!(tester.tree.style(dialog).unwrap().opacity, 1.0);

    picker.handle_key(&KeyCode::Escape, Modifiers::default());
    project(&mut tester, &mut mounted, &picker);
    assert!(tester.tree.is_exiting_snapshot(dialog));
    assert!(tester.tree.layers().contains(dialog));
    assert!(!tester.tree.is_available(dialog));
    assert_eq!(tester.tree.layer_open_generation(dialog), None);
    tester.pump(Duration::from_millis(60)).unwrap();
    let fading = tester.tree.style(dialog).unwrap().opacity;
    assert!((0.0..1.0).contains(&fading) && fading > 0.0);

    picker.open_calendar();
    project(&mut tester, &mut mounted, &picker);
    assert_eq!(mounted.parts().part(PartId("dialog")), Some(dialog));
    assert!(!tester.tree.is_exiting_snapshot(dialog));
    assert!(
        tester
            .tree
            .layer_open_generation(dialog)
            .is_some_and(|generation| generation != first_open)
    );
    let reopened = tester.tree.style(dialog).unwrap().opacity;
    tester.settle(Duration::from_millis(16), 60).unwrap();
    picker.revert();
    project(&mut tester, &mut mounted, &picker);
    tester.settle(Duration::from_millis(16), 60).unwrap();
    assert!(!tester.tree.layers().contains(dialog));
    assert!(
        (reopened - fading).abs() < 0.01,
        "reopened opacity {reopened} did not resume exit opacity {fading}"
    );
}

#[test]
fn date_picker_layer_autofocus_and_non_reverting_close_follow_the_invoker() {
    let skin = r#"@fret(1)
extern readonly popup_open: Bool = "datetime.open"
export component Picker() wraps headless::DatePicker {
    col &surface @portal_host(space: .local, clip: .surface, modal: .surface) {
        text_input &input(w: 160dp, h: 32dp) as part input
        frame(w: 32dp, h: 32dp) as part trigger
        col(w: 220dp, open: popup_open, layer: .popover, dismiss_on_escape: true) as part dialog
            @portal(to: &surface) @anchor_to(&input, placement: .bottom_start, gap: 4dp) {
            frame(w: 200dp, h: 72dp, role: .grid, autofocus: true, focusable: true)
        }
    }
}
"#;
    let mut store = DataStore::new();
    let open = store.path("datetime.open");
    assert!(store.set(open, false.into()));
    let mut tester = FretTester::mount_with_store(
        fret_data::blueprint::parse_blueprint_with_tags(skin, DATETIME_TAGS).unwrap(),
        "Picker",
        (360.0, 240.0),
        DATETIME_TAGS,
        store,
    )
    .unwrap();
    let mounted = tester
        .with_mount(|tree, _, _, mount| {
            let node = mount
                .live_nodes()
                .find(|&node| mount.tag(node) == Some("date_picker"))
                .unwrap();
            DateTimeMount::bind(tree, mount, node).unwrap()
        })
        .unwrap();
    let mut picker = DatePickerState::new(
        CalendarState::new(date(14), CalendarOptions::default()),
        DateFormatSpec::ISO,
    );
    let input = mounted.parts().part(PartId("input")).unwrap();
    let trigger = mounted.parts().part(PartId("trigger")).unwrap();
    let dialog = mounted.parts().part(PartId("dialog")).unwrap();
    let project = |tester: &mut FretTester, picker: &DatePickerState| {
        let _ = tester.store.set(open, picker.is_open().into());
        tester.pump(Duration::ZERO).unwrap();
        assert!(mounted.project_date_picker(&mut tester.tree, picker));
        tester.pump(Duration::ZERO).unwrap();
    };
    project(&mut tester, &picker);
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let [initial]: [_; 1] = updates(&mut tester, &mut bridge).try_into().unwrap();
    let mut live = Tree::new(initial, true);
    picker.input("2024-02-");
    let tx = picker.edit_session().active_tx().unwrap();
    for (invoker, action) in [(trigger, Action::Click), (input, Action::Collapse)] {
        assert!(tester.tree.set_focus_in(tester.root(), invoker));
        picker.open_calendar();
        project(&mut tester, &picker);
        apply(&mut tester, &mut bridge, &mut live);
        let grid = tester.tree.focused().unwrap();
        assert_eq!(lookup(&bridge, &live, grid).role(), Role::Grid);
        assert!(tester.tree.layers().contains(dialog));
        let target = lookup(&bridge, &live, invoker);
        assert!(target.data().supports_action(action), "{action:?}");
        let close = request(target, action, None);
        let close = widget(bridge.action(&mut tester.tree, close));
        let update = mounted.date_picker_action(&tester.tree, &mut picker, close);
        assert!(update.handled);
        assert_eq!(update.edits().count(), 0);
        project(&mut tester, &picker);
        apply(&mut tester, &mut bridge, &mut live);
        assert!(!picker.is_open());
        assert_eq!(tester.tree.focused(), Some(invoker));
        assert_eq!(picker.draft(), "2024-02-");
        assert_eq!(picker.edit_session().active_tx(), Some(tx));
    }
    picker.open_calendar();
    project(&mut tester, &picker);
    let grid = tester.tree.focused().unwrap();
    assert!(tester.tree.set_focus_in(tester.root(), input));
    project(&mut tester, &picker);
    assert_eq!(tester.tree.focused(), Some(input));
    assert!(tester.tree.set_focus_in(tester.root(), grid));
    picker.click_date(date(18));
    project(&mut tester, &picker);
    assert_eq!(tester.tree.focused(), Some(input));
    assert_eq!(picker.value(), CalendarSelection::Single(date(18)));
}
