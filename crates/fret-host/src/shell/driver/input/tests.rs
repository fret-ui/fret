use super::*;
use fret_core::input::CaptureRequest;

#[test]
fn overflow_keyboard_visits_visible_members_and_reveals_clipped_rows() {
    use crate::session::driver::native_shutdown::NoWindows;
    use dockspace::{DockLayout, DockNode, TabKey};
    use fret_core::{KeyCode, KeyStroke, NavDirection, NodeKind, NodeStyle};

    let surface = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let ids = (SurfaceId::ROOT.0..SurfaceId::ROOT.0 + 16)
        .map(|id| ItemId::try_new(id).unwrap())
        .collect::<Vec<_>>();
    let mut session = crate::session::HostSession::new_with_fonts(
        Default::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    for item in &ids[1..] {
        assert!(session.add_tab(
            SurfaceId(item.get()),
            surface(),
            fret_core::behaviors::KeepLifecycle::Keep
        ));
    }
    session
        .set_dockspace(
            DockLayout::single(DockNode::tabs(ids.iter().copied())).with_hidden_items([ids[1]]),
        )
        .unwrap();
    let mut driver = Driver::new(session, ());
    let mapping = SurfaceCoordinates::new([280, 194], 1., 1.).mapping();
    let present = |driver: &mut Driver<()>| {
        let dock = driver.session.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&(), &mut driver.session.text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
    };
    present(&mut driver);
    let dock = driver.session.dock.as_mut().unwrap();
    let node = dock.dock.item_location(ids[0]).unwrap().node;
    let anchor = dock
        .presented
        .as_ref()
        .unwrap()
        .surface
        .strip(node)
        .unwrap()
        .overflow_menu
        .unwrap();
    dock.chrome.open_popup(node, anchor);
    present(&mut driver);
    let key = |driver: &mut Driver<()>, key| {
        assert!(driver.handle_dock_popup_key(
            &NoWindows,
            &InputEvent::KeyDown {
                stroke: KeyStroke::logical(key, Modifiers::default()),
                repeat: false,
            }
        ));
        present(driver);
    };
    let popup = |driver: &Driver<()>| {
        let dock = driver.session.dock.as_ref().unwrap();
        let menu = &dock
            .presented
            .as_ref()
            .unwrap()
            .surface
            .popup()
            .unwrap()
            .menu;
        let selected = dock.popup_highlight.unwrap();
        let row = menu.rows.iter().find(|row| row.key == selected).unwrap();
        assert_eq!(row.visible_bounds, Some(row.bounds));
        assert!(dock.dock.item_location(ids[0]).unwrap().active);
        (selected, menu.scroll_offset, menu.max_scroll_offset)
    };
    key(&mut driver, KeyCode::Home);
    assert_eq!(popup(&driver).0, TabKey::Item(ids[0]));
    key(&mut driver, KeyCode::Arrow(NavDirection::Down));
    assert_eq!(popup(&driver).0, TabKey::Item(ids[2]));

    let dock = driver.session.dock.as_ref().unwrap();
    let menu = &dock
        .presented
        .as_ref()
        .unwrap()
        .surface
        .popup()
        .unwrap()
        .menu;
    let partial = menu
        .rows
        .iter()
        .find(|row| {
            row.visible_bounds
                .is_some_and(|bounds| bounds != row.bounds)
        })
        .unwrap();
    let partial_key = partial.key;
    let ordinal = partial.row_index;
    for _ in 1..ordinal {
        key(&mut driver, KeyCode::Arrow(NavDirection::Down));
    }
    let (highlight, offset, max) = popup(&driver);
    assert_eq!(highlight, partial_key);
    assert!(0. < offset && offset < max);

    key(&mut driver, KeyCode::End);
    let last = TabKey::Item(*ids.last().unwrap());
    assert_eq!(popup(&driver), (last, max, max));
    key(&mut driver, KeyCode::Arrow(NavDirection::Down));
    assert_eq!(popup(&driver), (TabKey::Item(ids[0]), 0., max));
    key(&mut driver, KeyCode::Arrow(NavDirection::Up));
    assert_eq!(popup(&driver), (last, max, max));
    key(&mut driver, KeyCode::Home);
    assert_eq!(popup(&driver), (TabKey::Item(ids[0]), 0., max));
}

#[test]
fn empty_preedit_fence_cannot_end_a_replacement_editor_composition() {
    use fret_core::{FocusMode, NodeKind, NodeStyle};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let [first, replacement] = ["first", "replacement"].map(|label| {
        let editor = tree
            .spawn_child(
                root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
            )
            .unwrap();
        tree.set_text_input(editor, Some(Default::default()));
        editor
    });
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut clear = InputEvent::ImePreedit {
        text: Default::default(),
        selection_utf16: None,
    };
    let stamp = InputStamp::Unstamped;
    assert!(ui.tree.set_focus_in(root, first));
    let fence = InputFence::capture(&ui, &clear, stamp).unwrap();
    assert!(degrade_for_cleanup(&mut clear, stamp));
    assert!(fence.matches_tree(&ui, &clear, stamp));

    assert!(ui.tree.set_focus_in(root, replacement));
    dispatch_stamped_input(
        &mut ui,
        &InputEvent::ImePreedit {
            text: "draft".into(),
            selection_utf16: None,
        },
        InputOrigin::Real,
        stamp,
        |_| None,
    );
    let marked = ui.tree.marked_range_utf16(replacement).unwrap();
    assert!(!fence.matches_tree(&ui, &clear, stamp));
    assert_eq!(ui.tree.marked_range_utf16(replacement), Some(marked));
}

#[test]
fn injected_surface_dispatch_clock_uses_controlled_virtual_deltas() {
    use std::time::Duration;

    use fret_core::{ActionId, KeyBinding, KeyChord, KeyCode, KeyStroke, NodeKind, NodeStyle};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let prefix = KeyStroke::logical(KeyCode::Function(2), Default::default());
    let suffix = KeyStroke::logical(KeyCode::Function(3), Default::default());
    let mut single = KeyBinding::new(KeyChord::single(prefix.clone()), ActionId(1));
    single.args = Some("timeout".into());
    tree.keymap_mut().bind(single);
    tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::new([prefix.clone().into(), suffix.clone().into()]).unwrap(),
        ActionId(2),
    ));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let start = ui.clock.instant_at(Duration::from_secs(10)).unwrap();
    assert!(!ui.advance_shortcut_clock(start));
    assert!(
        surface_dispatch::dispatch_stamped_input(
            &mut ui,
            &InputEvent::KeyDown {
                stroke: prefix,
                repeat: false,
            },
            InputOrigin::Real,
            InputStamp::Unstamped,
            start,
            |_| None,
        )
        .consumed
    );
    assert_eq!(ui.shortcut_deadline(), Some(start + Duration::from_secs(1)));
    assert!(!ui.advance_shortcut_clock(start + Duration::from_millis(999)));
    assert!(ui.advance_shortcut_clock(start + Duration::from_secs(2)));
    assert_eq!(ui.shortcut_deadline(), None);
    assert!(matches!(
        ui.tree.pending_actions(),
        [fret_core::UiAction::Trigger {
            action: ActionId(1),
            payload: Some(payload),
            ..
        }] if payload.as_str() == Some("timeout")
    ));
}

#[test]
fn injected_dispatch_time_sets_the_control_timer_deadline() {
    use fret_base::{BaseRuntime, Toast};
    use fret_data::{DataStore, parse_blueprint};
    use std::time::Duration;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let blueprint = parse_blueprint(
        r#"@fret(1)
        export component Main() {
            toast_viewport(key: "deck", default_expanded: true) {
                frame(w: 100dp, h: 20dp) @wire(headless::ToastViewport::Item) as part item {
                    text("") @wire(headless::ToastViewport::Message) as part message
                }
            }
        }
    "#,
    )
    .unwrap();
    let mount = controls
        .mount(&mut tree, &mut store, blueprint, "Main", Default::default())
        .unwrap();
    let root = mount.root();
    let deck = controls
        .control(tree.find_by_key(root, "deck").unwrap())
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let now = ui.clock.instant_at(Duration::from_secs(60)).unwrap();
    surface_dispatch::dispatch_stamped_input(
        &mut ui,
        &InputEvent::WindowFocus(true),
        InputOrigin::Real,
        InputStamp::Unstamped,
        now,
        |_| None,
    );
    let timeout = Duration::from_secs(1);
    ui.controls
        .push_toast(
            &mut ui.tree,
            deck,
            Toast::new("Saved").with_timeout(timeout),
        )
        .unwrap();
    assert_eq!(ui.control_timer_deadline(now), Some(now + timeout));
}

fn dock_scroll_session(config: crate::session::HostConfig) -> crate::session::HostSession {
    use dockspace::{DockLayout, DockNode};
    use fret_core::{NodeKind, NodeStyle};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let item = ItemId::try_new(SurfaceId::ROOT.0).unwrap();
    let mut session =
        crate::session::HostSession::new_with_fonts(config, ui, crate::FontPolicy::BundledOnly);
    session
        .set_dockspace(DockLayout::single(DockNode::pane(item)))
        .unwrap();
    session
}

fn seed_dock_scroll(driver: &mut Driver<()>) {
    let dock = driver.session.dock.as_mut().unwrap();
    let placement = fret_dockspace::PanePlacement {
        surface: DOCK_SURFACE,
        item: dock.bound_item(SurfaceId::ROOT).unwrap(),
        layout_bounds: Default::default(),
        clip: Default::default(),
    };
    let source = ScrollSourceId {
        device: InputDeviceId::DEFAULT,
        pointer: PointerId::Mouse,
        sequence: fret_core::PhysicalSequenceId(1),
    };
    dock.scroll.sequences.insert(
        (source.device, source.pointer),
        DockScrollStream {
            source,
            receiver: ScrollReceiver::Pane(PaneCapture {
                placement,
                local: [10.0; 2],
            }),
            await_until_ns: None,
        },
    );
}

#[test]
fn dock_scroll_cancel_uses_injected_time_for_retirement() {
    use crate::session::driver::native_shutdown::NoWindows;
    use std::time::Duration;

    let mut driver = Driver::new(dock_scroll_session(Default::default()), ());
    seed_dock_scroll(&mut driver);
    let surface = SurfaceId::ROOT;
    let now = driver.session.surfaces[&surface]
        .0
        .clock
        .instant_at(Duration::from_secs(60))
        .unwrap();
    driver.cancel_dock_scroll_at(&NoWindows, Some(surface), now);
    assert_eq!(driver.session.drag.native.instant_at(0), Some(now));
    let dock = driver.session.dock.as_ref().unwrap();
    let stream = &dock.scroll.sequences[&(InputDeviceId::DEFAULT, PointerId::Mouse)];
    assert!(matches!(stream.receiver, ScrollReceiver::Blocked));
}

#[cfg(feature = "backend-cpu")]
fn native_dock_scroll_cancel_uses_injected_time(
    events: &dyn ActiveEventLoop,
    proxy: &crate::session::HostEventProxy,
) {
    use crate::session::{HostBackend, HostConfig};
    use std::time::Duration;

    let session = dock_scroll_session(HostConfig {
        backend: HostBackend::Cpu,
        ..HostConfig::new("Dock scroll clock", 800, 600)
    });
    let mut driver = Driver::open_native_test_window(session, (), events, proxy);
    let id = HostWindowId::PRIMARY;
    let surface = SurfaceId::ROOT;
    driver.native_test_event(events, id, WindowEvent::RedrawRequested);
    let start = driver.session.surfaces[&surface]
        .0
        .clock
        .instant_at(Duration::from_secs(60))
        .unwrap();
    driver.dispatch_surface_input_at(
        events,
        id,
        surface,
        InputEvent::WindowFocus(true).into(),
        InputStamp::Unstamped,
        start,
    );
    let ui = &driver.session.surfaces[&surface].0;
    assert_eq!(ui.tree.frame_monotonic_ns(), ui.control_clock_ns(start));
    seed_dock_scroll(&mut driver);
    let cancel_at = start + Duration::from_millis(250);
    driver.cancel_dock_scroll_at(events, Some(surface), cancel_at);
    let ui = &driver.session.surfaces[&surface].0;
    assert_eq!(ui.tree.frame_monotonic_ns(), ui.control_clock_ns(cancel_at));
}

#[cfg(feature = "backend-cpu")]
impl Driver<()> {
    pub(in crate::session) fn native_input_cleanup_fence(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        use crate::session::{UiSurfaceRuntime, driver::publication_fixture::queue_edit};
        use fret_core::layout::Length;
        use fret_core::{
            ActionId, EditMode, EditPhase, KeyCode, KeyStroke, NodeKind, NodeStyle,
            PhysicalSequenceId,
        };

        native_dock_scroll_cancel_uses_injected_time(events, proxy);
        native_dock_gesture_replacement_and_modal_fence_cancel_old_pane(events, proxy);

        #[derive(Default)]
        struct App {
            fail: bool,
            replacements: Option<NodeId>,
            interceptions: usize,
            errors: usize,
            clicks: usize,
        }
        impl HostApp for App {
            fn flush_surface_mounts(
                &mut self,
                _: SurfaceId,
                _: &mut UiSurfaceRuntime<'_>,
            ) -> Result<(), fret_data::BlueprintError> {
                if self.fail {
                    return Err(fret_data::BlueprintError::new(
                        Default::default(),
                        "input mount failure",
                    ));
                }
                Ok(())
            }
            fn intercept_input(
                &mut self,
                _: SurfaceId,
                ui: &mut HostedSurface,
                _: &InputEvent,
            ) -> bool {
                self.interceptions += 1;
                if let Some(node) = self.replacements.take() {
                    assert!(ui.tree.set_focus_in(ui.root, node));
                    dispatch_stamped_input(
                        ui,
                        &InputEvent::ImePreedit {
                            text: "new marked text".into(),
                            selection_utf16: None,
                        },
                        InputOrigin::Real,
                        InputStamp::Unstamped,
                        |_| None,
                    );
                }
                false
            }
            fn on_error(&mut self, _: HostWindowId, _: &str) {
                self.errors += 1;
            }
            fn unhandled_action(&mut self, _: SurfaceId, action: fret_core::UiAction) {
                self.clicks += usize::from(matches!(
                    action,
                    fret_core::UiAction::Trigger {
                        action: ActionId(7),
                        ..
                    }
                ));
            }
        }

        let id = HostWindowId::PRIMARY;
        let surface = SurfaceId::ROOT;
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.height = Length::Percent(100.0);
            }),
        );
        tree.set_click_action(root, Some(ActionId(7)));
        let editors = ["first", "replacement"].map(|label| {
            let editor = tree
                .spawn_child(
                    root,
                    NodeKind::Text(label.into()),
                    NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
                )
                .unwrap();
            tree.set_text_input(editor, Some(Default::default()));
            editor
        });
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let path = ui.store.path("value");
        assert!(ui.store.set(path, 0.into()));
        let session = Driver::<App>::native_test_session(ui);
        let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
        driver.native_test_event(events, id, WindowEvent::RedrawRequested);
        driver.native_test_event(events, id, WindowEvent::Focused(true));

        for (index, pending) in [false, true].into_iter().enumerate() {
            let point = [150.0, 70.0];
            let press = PhysicalPress {
                sequence: PhysicalSequenceId(index as u64 + 1),
                device: InputDeviceId::DEFAULT,
                pointer: PointerId::Mouse,
                button: PointerButton::Primary,
            };
            let stamp = InputStamp::for_press(Some(press));
            let down = InputEvent::PointerDown {
                id: press.pointer,
                point,
                button: press.button,
            };
            let up = InputEvent::PointerUp {
                id: press.pointer,
                point,
                button: press.button,
            };
            driver.dispatch_to(events, id, None, down.clone().into(), stamp);
            assert!(
                driver.session.surfaces[&surface]
                    .0
                    .tree
                    .pointer_capture_for_device(press.device, press.pointer)
                    .is_some()
            );
            if pending {
                queue_edit(
                    &mut driver.session.surfaces.get_mut(&surface).unwrap().0,
                    root,
                    path,
                    1.into(),
                );
            }
            let interceptions = driver.app.interceptions;
            let errors = driver.app.errors;
            driver.app.fail = true;
            let response = driver.dispatch_to(events, id, None, up.clone().into(), stamp);
            assert!(response.suppressed && response.consumed);
            assert_eq!(driver.app.errors, errors + 1);
            assert_eq!(driver.app.interceptions, interceptions);
            assert!(
                driver.session.surfaces[&surface]
                    .0
                    .tree
                    .pointer_capture_for_device(press.device, press.pointer)
                    .is_none()
            );

            driver.app.fail = false;
            driver.actions_for_surface(events, id, surface, None, InputResponse::default());
            let newer = PhysicalPress {
                sequence: PhysicalSequenceId(10 + index as u64),
                ..press
            };
            let replacement = InputStamp::for_press(Some(newer));
            driver.dispatch_to(events, id, None, down.into(), replacement);
            driver.app.fail = true;
            let replay = driver.dispatch_to(events, id, None, up.into(), stamp);
            assert!(replay.suppressed && !replay.consumed);
            assert!(
                driver.session.surfaces[&surface]
                    .0
                    .tree
                    .pointer_capture_for_device(press.device, press.pointer)
                    .is_some()
            );
            driver.app.fail = false;
            driver.dispatch_to(
                events,
                id,
                None,
                InputEvent::PointerCancel { id: press.pointer }.into(),
                replacement,
            );
        }
        assert_eq!(driver.app.clicks, 0);

        let ui = &mut driver.session.surfaces.get_mut(&surface).unwrap().0;
        ui.tree.emit_path_edit(
            root,
            path,
            EditMode::RelativeDelta(0.0),
            EditPhase::Begin,
            fret_core::ChangeSource::Mouse,
        );
        assert!(
            !driver
                .actions_for_surface(events, id, surface, None, InputResponse::default())
                .suppressed
        );
        assert!(
            !driver.session.surfaces[&surface]
                .0
                .delivered_edits
                .is_empty()
        );
        driver.app.fail = true;
        let interceptions = driver.app.interceptions;
        let response = driver.dispatch(
            events,
            id,
            InputEvent::KeyDown {
                stroke: KeyStroke {
                    key: KeyCode::Escape,
                    physical_key: None,
                    modifiers: Default::default(),
                },
                repeat: false,
            },
        );
        assert!(response.suppressed);
        assert_eq!(driver.app.interceptions, interceptions);
        assert!(
            driver.session.surfaces[&surface]
                .0
                .delivered_edits
                .is_empty()
        );

        driver.app.fail = false;
        let ui = &mut driver.session.surfaces.get_mut(&surface).unwrap().0;
        assert!(ui.tree.set_focus_in(root, editors[0]));
        driver.app.replacements = Some(editors[1]);
        let clear = InputEvent::ImePreedit {
            text: Default::default(),
            selection_utf16: None,
        };
        let interceptions = driver.app.interceptions;
        let errors = driver.app.errors;
        assert!(driver.dispatch(events, id, clear.clone()).suppressed);
        assert_eq!(driver.app.interceptions, interceptions + 1);
        assert_eq!(driver.app.errors, errors);
        assert!(
            driver.session.surfaces[&surface]
                .0
                .tree
                .marked_range_utf16(editors[1])
                .is_some()
        );
        driver.app.fail = true;
        assert!(driver.dispatch(events, id, clear).suppressed);
        assert_eq!(driver.app.interceptions, interceptions + 1);
        assert!(
            driver.session.surfaces[&surface]
                .0
                .tree
                .marked_range_utf16(editors[1])
                .is_none()
        );
    }
}

#[test]
fn blocked_native_popup_touch_end_cancels_its_original_capture() {
    use super::super::ModalInputLock;
    use crate::session::input::TouchPositions;
    use fret_core::{ActionId, NodeKind, NodeStyle};
    use fret_render::Rect;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 80.0, 40.0))
        .unwrap();
    tree.set_click_action(root, Some(ActionId(1)));
    let mut popup = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut touches = TouchPositions::default();
    let mut native = super::super::super::input::NativeInput::default();
    let device = native.device(None);
    let now = Instant::now();
    let mapping = SurfaceCoordinates::new([80, 40], 1.0, 1.0).mapping();
    let location = PhysicalPosition::new(20.0, 10.0);
    let contact = |id, phase| TouchSample {
        id,
        phase,
        location,
        device_id: None,
    };
    let id = 7;
    let (start, press) = touches
        .route(
            &mut native,
            device,
            mapping,
            contact(id, ContactPhase::Started),
            now,
        )
        .unwrap();
    let pointer = press.pointer;
    let stamp = InputStamp::Pointer(device, Some(press));
    dispatch_stamped_input(&mut popup, &start, InputOrigin::Real, stamp, |_| None);
    assert_eq!(popup.active_touches, [pointer]);
    assert_eq!(
        popup
            .tree
            .pointer_capture_for_device(device, pointer)
            .unwrap()
            .target,
        root,
    );
    assert!(popup.tree.window_has_focus(root));

    let primary = HostWindowId::PRIMARY;
    let popup_window = HostWindowId(2);
    let lock = ModalInputLock {
        window: primary,
        pane: Some(SurfaceId(3)),
    };
    assert!(lock.blocks_window(popup_window, |window| {
        (window == popup_window).then_some((primary, SurfaceId::ROOT))
    }));
    for phase in [ContactPhase::Started, ContactPhase::Moved] {
        assert!(!modal_touch_cleanup(&mut contact(id, phase)));
    }
    let mut end = contact(id, ContactPhase::Ended);
    assert!(modal_touch_cleanup(&mut end));
    let (mut event, ended_press) = touches
        .route(&mut native, device, mapping, end, now)
        .unwrap();
    assert_eq!(ended_press, press);
    assert!(matches!(event, InputEvent::PointerCancel { id } if id == pointer));
    assert!(stamp.modal_cleanup(&mut event));
    dispatch_stamped_input(&mut popup, &event, InputOrigin::Real, stamp, |_| None);
    assert!(popup.active_touches.is_empty());
    assert!(
        popup
            .tree
            .pointer_capture_for_device(device, pointer)
            .is_none()
    );
    assert!(popup.tree.pending_actions().is_empty());
    assert!(popup.tree.window_has_focus(root));
    assert!(
        touches
            .route(
                &mut native,
                device,
                mapping,
                contact(id, ContactPhase::Moved),
                now
            )
            .is_none()
    );
    assert!(
        touches
            .route(
                &mut native,
                device,
                mapping,
                contact(id + 1, ContactPhase::Cancelled),
                now
            )
            .is_none()
    );
}

#[test]
fn a_blocked_trackpad_end_cleans_up_without_applying_its_final_delta() {
    let mut end = Mouse::TrackpadScroll([0.0, 3.0], Modifiers::default(), ScrollPhase::Ended)
        .at(PointerId::Mouse, [12.0, 20.0]);
    assert!(modal_cleanup(&mut end));
    assert!(matches!(
        end,
        InputEvent::TrackpadScroll {
            delta: [0.0, 0.0],
            phase: ScrollPhase::Cancelled,
            ..
        }
    ));

    let mut update = Mouse::TrackpadScroll([0.0, 3.0], Modifiers::default(), ScrollPhase::Moved)
        .at(PointerId::Mouse, [12.0, 20.0]);
    assert!(!modal_cleanup(&mut update));
    assert!(modal_cleanup(&mut InputEvent::PointerCancel {
        id: PointerId::Touch(7)
    }));
}

#[test]
fn raw_release_reconciliation_waits_for_queue_drain_and_bounds_lost_releases() {
    let observed = Instant::now();
    let press = super::super::super::input::NativePress::new(
        PhysicalPress {
            device: InputDeviceId::DEFAULT,
            pointer: PointerId::Mouse,
            button: PointerButton::Primary,
            sequence: fret_core::input::PhysicalSequenceId(1),
        },
        HostWindowId::PRIMARY,
        None,
    );

    // 1. Out-of-window / unfocused / blocked releases reconcile immediately (0ms).
    let mut outside = PendingRawRelease {
        press,
        observed_at: observed,
        deferred_after_redraw: false,
    };
    assert_eq!(
        decide_raw_release(&mut outside, observed, true, false),
        RawReleaseDecision::ReconcileNow
    );

    // 2. RedrawRequested interrupting PeekMessageW requests exactly one Poll drain pass.
    let mut entry = PendingRawRelease {
        press,
        observed_at: observed,
        deferred_after_redraw: false,
    };
    assert_eq!(
        decide_raw_release(&mut entry, observed, true, true),
        RawReleaseDecision::Defer(RawReleaseWait::Poll)
    );
    assert!(entry.deferred_after_redraw);

    // 3. A second consecutive redraw-interrupted turn does not busy-spin Poll; it sleeps until grace deadline.
    let deadline = observed + RAW_RELEASE_RECONCILE_GRACE;
    assert_eq!(
        decide_raw_release(
            &mut entry,
            observed + std::time::Duration::from_millis(1),
            true,
            true
        ),
        RawReleaseDecision::Defer(RawReleaseWait::Until(deadline))
    );

    // 4. An uninterrupted empty queue still grants the bounded cross-stream grace window.
    assert_eq!(
        decide_raw_release(
            &mut entry,
            observed + std::time::Duration::from_millis(8),
            false,
            true
        ),
        RawReleaseDecision::Defer(RawReleaseWait::Until(deadline))
    );

    // 5. Once the bounded grace window elapses without WindowEvent::PointerButton, reconcile cleanly.
    assert_eq!(
        decide_raw_release(&mut entry, deadline, false, true),
        RawReleaseDecision::ReconcileNow
    );
}

#[test]
fn precise_wheel_preserves_native_phases_and_logical_distance() {
    let coordinates = SurfaceCoordinates::new([800, 400], 2.0, 1.25);
    for (native, logical) in [
        (TouchPhase::Started, ScrollPhase::Started),
        (TouchPhase::Moved, ScrollPhase::Moved),
        (TouchPhase::Ended, ScrollPhase::Ended),
        (TouchPhase::Cancelled, ScrollPhase::Cancelled),
    ] {
        let delta = MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(10.0, -5.0));
        assert!(matches!(
            wheel_phase(delta, native, ScrollSource::Unknown, coordinates.mapping(), Modifiers::default()),
            Some(Mouse::TrackpadScroll([-4.0, 2.0], _, phase)) if phase == logical
        ));
    }
    assert!(matches!(
        wheel_phase(
            MouseScrollDelta::LineDelta(0.0, 1.0),
            TouchPhase::Moved,
            ScrollSource::Unknown,
            coordinates.mapping(),
            Modifiers::default()
        ),
        Some(Mouse::Wheel([0.0, -24.0], _))
    ));
}

#[test]
fn retired_overlay_keeps_native_momentum_off_the_page_after_escape_or_click() {
    use std::time::Duration;

    use fret_core::behaviors::{Layer, LayerKind};
    use fret_core::layout::{LayoutPass, Length, Overflow, ViewportMetrics};
    use fret_core::{ActionId, KeyCode, KeyStroke, NodeKind, NodeStyle, UiAction};

    use crate::driver_core::TrackpadStream;

    let now = Instant::now();
    let box_style = |width, height| {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(width);
            style.height = Length::Px(height);
            style.flex_shrink = 0.0;
        })
    };
    let scroller =
        |width, height| box_style(width, height).with(|style| style.overflow_y = Overflow::Scroll);
    for overflow in [false, true] {
        for escape in [false, true] {
            for gap in [119, 120] {
                let mut tree = UiTree::new();
                tree.set_reduced_motion(true);
                let root = tree.spawn(NodeKind::Box, scroller(120.0, 100.0));
                tree.spawn_child(root, NodeKind::Box, box_style(120.0, 240.0))
                    .unwrap();
                let popup = tree.spawn(NodeKind::Box, scroller(90.0, 60.0));
                if overflow {
                    tree.spawn_child(popup, NodeKind::Box, box_style(90.0, 180.0))
                        .unwrap();
                }
                tree.set_click_action(popup, Some(ActionId(1)));
                tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    root,
                    Layer::new(popup, LayerKind::Popover)
                        .with(|layer| layer.dismiss_on_escape = true),
                ))
                .unwrap();
                tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 100.0])));
                let rect = tree.visual_bounds(popup).unwrap();
                let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
                let mut handoff = TrackpadStream::default();
                let send =
                    |tree: &mut UiTree, handoff: &mut TrackpadStream, phase, delta, millis| {
                        let delta = [0.0, delta];
                        let phase = handoff
                            .phase(
                                phase,
                                delta,
                                point,
                                Some(SurfaceId::ROOT),
                                now + Duration::from_millis(millis),
                                |_| tree.has_retired_wheel_gesture(root, PointerId::Mouse),
                            )
                            .phase;
                        tree.dispatch(
                            root,
                            Mouse::TrackpadScroll(delta, Modifiers::default(), phase)
                                .at(PointerId::Mouse, point),
                            Default::default(),
                        )
                    };
                assert!(send(&mut tree, &mut handoff, ScrollPhase::Started, 7.0, 0).consumed);
                assert_eq!(
                    tree.scroll_offset(popup)[1],
                    if overflow { 7.0 } else { 0.0 }
                );
                send(&mut tree, &mut handoff, ScrollPhase::Ended, 0.0, 1);
                handoff.interrupt();
                if escape {
                    let response = tree.dispatch(
                        root,
                        InputEvent::KeyDown {
                            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
                            repeat: false,
                        },
                        Default::default(),
                    );
                    assert!(response.consumed);
                } else {
                    for phase in [
                        Mouse::Down(PointerButton::Primary),
                        Mouse::Up(PointerButton::Primary),
                    ] {
                        let _ = tree.dispatch(
                            root,
                            phase.at(PointerId::Mouse, point),
                            Default::default(),
                        );
                    }
                    assert!(matches!(
                        tree.drain_actions().next(),
                        Some(UiAction::Trigger {
                            action: ActionId(1),
                            ..
                        })
                    ));
                    assert!(tree.retire_layer(popup));
                }
                assert!(tree.has_retired_wheel_gesture(root, PointerId::Mouse));
                let _ = tree.tick_caret(gap as f32 / 1000.0);
                send(&mut tree, &mut handoff, ScrollPhase::Started, 0.0, 1 + gap);
                assert!(send(&mut tree, &mut handoff, ScrollPhase::Moved, 9.0, 1 + gap).consumed);
                assert_eq!(
                    tree.scroll_offset(root)[1],
                    if gap == 119 { 0.0 } else { 9.0 }
                );
                send(&mut tree, &mut handoff, ScrollPhase::Ended, 0.0, 2 + gap);
                let _ = tree.tick_caret(0.121);
                assert!(
                    send(
                        &mut tree,
                        &mut handoff,
                        ScrollPhase::Started,
                        11.0,
                        123 + gap
                    )
                    .consumed
                );
                assert_eq!(
                    tree.scroll_offset(root)[1],
                    if gap == 119 { 11.0 } else { 20.0 }
                );
            }
        }
    }

    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let root = tree.spawn(NodeKind::Box, box_style(120.0, 100.0));
    let popup = tree.spawn(NodeKind::Box, scroller(90.0, 60.0));
    tree.spawn_child(popup, NodeKind::Box, box_style(90.0, 180.0))
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(popup, LayerKind::Popover).with(|layer| layer.dismiss_on_blur = true),
    ))
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 100.0])));
    let rect = tree.visual_bounds(popup).unwrap();
    let origin = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
    let moved = [origin[0] + 30.0, origin[1]];

    let mut handoff = TrackpadStream::default();
    let pane_a = Some(SurfaceId::ROOT);
    let pane_b = Some(SurfaceId(2));
    let mut dock = DockScroll::default();
    let key = (InputDeviceId(1), PointerId::Mouse);
    let pane_a_item = ItemId::const_new::<7>();
    dock.sequences.insert(
        key,
        DockScrollStream {
            source: ScrollSourceId {
                device: key.0,
                pointer: key.1,
                sequence: fret_core::PhysicalSequenceId(1),
            },
            await_until_ns: None,
            receiver: ScrollReceiver::Pane(PaneCapture {
                placement: fret_dockspace::PanePlacement {
                    surface: DOCK_SURFACE,
                    item: pane_a_item,
                    layout_bounds: Default::default(),
                    clip: Default::default(),
                },
                local: origin,
            }),
        },
    );
    assert_eq!(
        handoff
            .phase(
                ScrollPhase::Started,
                [0.0, 6.0],
                origin,
                pane_a,
                now,
                |_| false
            )
            .phase,
        ScrollPhase::Started
    );
    let end_owner = dock.ended_surface(key, pane_b, |item| {
        assert_eq!(item, pane_a_item);
        SurfaceId::ROOT
    });
    assert_eq!(end_owner, pane_a);
    for (phase, delta) in [
        (ScrollPhase::Started, [0.0, 6.0]),
        (ScrollPhase::Ended, [0.0; 2]),
    ] {
        let _ = tree.dispatch(
            root,
            Mouse::TrackpadScroll(delta, Modifiers::default(), phase).at(PointerId::Mouse, origin),
            Default::default(),
        );
    }
    handoff.phase(ScrollPhase::Ended, [0.0; 2], origin, end_owner, now, |_| {
        false
    });
    handoff.cursor_moved(
        PhysicalPosition::new(f64::from(moved[0]), f64::from(moved[1])),
        SurfaceCoordinates::new([120, 100], 1.0, 1.0).mapping(),
    );
    handoff.interrupt();
    handoff.pane_switched(SurfaceId::ROOT, SurfaceId(2));
    let _ = tree.dispatch(root, InputEvent::WindowFocus(false), Default::default());
    assert!(!tree.surface_layers(root).any(|layer| layer.root == popup));
    assert!(tree.has_retired_wheel_gesture(root, PointerId::Mouse));
    let outcome = handoff.phase(
        ScrollPhase::Started,
        [0.0, 8.0],
        moved,
        pane_b,
        now + Duration::from_millis(20),
        |surface| surface == pane_a && tree.has_retired_wheel_gesture(root, PointerId::Mouse),
    );
    assert!(outcome.swallow);
    assert!(
        handoff
            .phase(
                ScrollPhase::Moved,
                [0.0, 5.0],
                moved,
                pane_b,
                now + Duration::from_millis(30),
                |_| false
            )
            .swallow
    );
    assert!(
        handoff
            .phase(
                ScrollPhase::Ended,
                [0.0; 2],
                moved,
                pane_b,
                now + Duration::from_millis(40),
                |_| false
            )
            .swallow
    );
    let fresh = handoff.phase(
        ScrollPhase::Started,
        [0.0, 7.0],
        moved,
        pane_b,
        now + Duration::from_millis(60),
        |_| false,
    );
    assert!(!fresh.swallow);
    assert_eq!(fresh.phase, ScrollPhase::Started);
}

#[test]
fn fractional_wheel_tail_records_a_panel_modal_with_no_backdrop_hit_node() {
    use fret_core::behaviors::{Layer, LayerKind, PortalClip, PortalModal};
    use fret_core::layout::{LayoutPass, Length, RootSizing, ViewportMetrics};
    use fret_core::{NodeKind, NodeStyle, SeatId};

    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let mut sized_box = |width, height| {
        tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(width);
                style.height = Length::Px(height);
            }),
        )
    };
    let root = sized_box(240.0, 200.0);
    let panel = sized_box(84.0, 70.0);
    let modal = sized_box(20.0, 10.0);
    tree.append_child(root, panel).unwrap();
    tree.append_child(root, modal).unwrap();
    let layout =
        LayoutPass::new(ViewportMetrics::new([240.0, 200.0])).for_root(root, RootSizing::Surface);
    tree.layout(layout);
    let host = tree
        .capture_portal_host(root, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap();
    tree.open_presentation(fret_core::behaviors::OpenPresentation::portal_panel(
        host,
        Layer::new(modal, LayerKind::Modal),
        tree.capture_presentation_seat(SeatId::PRIMARY),
    ))
    .unwrap();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([240.0, 200.0])).for_root(root, RootSizing::Surface),
    );
    let backdrop = [45.0, 32.0];
    assert_eq!(tree.hit_test(root, backdrop), None);
    assert!(tree.active_modal_for(root, root).is_none());
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let overlay = fractional_wheel_overlay(SurfaceId::ROOT, &ui, backdrop).unwrap();
    assert_eq!(overlay.root, modal);
    assert!(fractional_wheel_overlay(SurfaceId::ROOT, &ui, [180.0, 160.0]).is_none());
}

#[test]
fn touchpad_translation_preserves_phase_delta_and_distinct_taps() {
    let device_id = None;
    let pointer = PointerId::Mouse;
    let position = [25.0, 90.0];
    for (phase, expected) in [
        (TouchPhase::Started, ScrollPhase::Started),
        (TouchPhase::Moved, ScrollPhase::Moved),
        (TouchPhase::Ended, ScrollPhase::Ended),
        (TouchPhase::Cancelled, ScrollPhase::Cancelled),
    ] {
        let pinch = WindowEvent::PinchGesture {
            device_id,
            delta: 0.25,
            phase,
        };
        assert_eq!(
            touchpad_gesture(&pinch).unwrap().at(pointer, position),
            InputEvent::Pinch {
                pointer,
                position,
                delta: 0.25,
                phase: expected
            }
        );
        let rotation = WindowEvent::RotationGesture {
            device_id,
            delta: -20.0,
            phase,
        };
        assert_eq!(
            touchpad_gesture(&rotation).unwrap().at(pointer, position),
            InputEvent::Rotate {
                pointer,
                position,
                delta: -20.0,
                phase: expected
            }
        );
    }
    let double = WindowEvent::DoubleTapGesture { device_id };
    assert_eq!(
        touchpad_gesture(&double).unwrap().at(pointer, position),
        InputEvent::DoubleTap { pointer, position }
    );
}

#[test]
fn app_requested_mouse_lock_hides_cursor_without_a_locking_capture() {
    use crate::SurfaceId;
    use crate::session::{ClipboardService, HostCommand, HostedSurface};
    use fret_core::input::{PointerCapture, PointerLockCursor};
    use fret_core::{NodeKind, PointerButton};

    struct App;
    impl HostApp for App {
        fn on_actions(
            &mut self,
            _: SurfaceId,
            _: &mut HostedSurface,
            _: Option<&InputEvent>,
            response: &mut InputResponse,
            _: &mut ClipboardService,
            _: &mut TextLayoutCache,
        ) -> Vec<HostCommand> {
            response.pointer_lock = Some(true);
            Vec::new()
        }
    }

    for (capture_locks, hide_cursor) in [(None, true), (Some(false), true), (Some(true), false)] {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        if let Some(pointer_lock) = capture_locks {
            assert!(
                tree.capture_pointer(
                    CaptureRequest::controller_edit(PointerCapture {
                        id: PointerId::Mouse,
                        button: PointerButton::Primary,
                        target: root,
                        pointer_lock,
                        cancel_on_escape: true,
                    })
                    .with_lock_cursor(PointerLockCursor::Visible)
                )
            );
        }
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut response = InputResponse::default();
        drain_actions(
            &mut App,
            &mut ClipboardService::default(),
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            &mut ui,
            None,
            &mut response,
            &mut TextLayoutCache::new(),
        );
        assert_eq!(response.pointer_lock, Some(true));
        let applied = apply_input_lock(
            &ui.tree,
            response.pointer_lock,
            None,
            |lock, hide, fallback| {
                assert!(lock);
                assert_eq!(hide, hide_cursor);
                assert_eq!(
                    fallback == PointerCaptureFallback::Retain,
                    capture_locks == Some(true)
                );
                fallback == PointerCaptureFallback::Retain
            },
        );
        assert_eq!(applied, capture_locks == Some(true));
    }
}

#[test]
fn disabling_a_scrubber_in_the_admitted_batch_releases_its_native_lock() {
    use fret_base::CONTROL_TAGS;
    use fret_core::UiValue;
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    use fret_data::{DataStore, parse_blueprint};
    use fret_data::{patch::MountOptions, runtime::MountedBundle};

    use super::super::super::window::{CursorGrab, apply_cursor_lock};
    use crate::session::ClipboardService;

    struct App(MountedBundle);

    impl HostApp for App {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
            std::iter::once(&mut self.0)
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let disabled = store.path("disabled");
    assert!(store.set(disabled, UiValue::Bool(false)));
    let amount = store.path("amount");
    assert!(store.set(amount, UiValue::from(20.0)));
    let mount = parse_blueprint(
        r#"
        @fret(1)

        extern amount: Number
        extern readonly disabled: Bool

        export component Scrubber() {
            drag_number(value <=> amount, min: 0, max: 100, w: 120dp, h: 32dp, disabled: disabled, hide_scrub_cursor: false) {
                row {
                    frame(w: 60dp, h: 32dp) @wire(headless::DragNumber::Handle) as part handle
                    text_input(w: 60dp, h: 32dp) @wire(headless::DragNumber::Input) as part input
                }
            }
        }
        "#,
    )
    .unwrap()
    .compile(CONTROL_TAGS)
    .unwrap()
    .mount(
        &mut tree,
        &mut store,
        "Scrubber",
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    let root = mount.root();
    let mut ui = HostedSurface::new(tree, store, Default::default(), root);
    ui.controls
        .attach(&mut ui.tree, &mut ui.store, &mount)
        .unwrap();
    let mut app = App(mount);
    let mut text = TextLayoutCache::new();
    ui.flush_mounts_with_app(SurfaceId::ROOT, None, &mut text, &mut app)
        .unwrap();
    ui.tree
        .layout(LayoutPass::new(ViewportMetrics::new([120.0, 32.0])));
    let device = InputDeviceId(3);
    let press = PhysicalPress {
        device,
        pointer: PointerId::Mouse,
        button: PointerButton::Primary,
        sequence: fret_core::PhysicalSequenceId(1),
    };
    let stamp = InputStamp::for_press(Some(press));
    let _ = dispatch_stamped_input(
        &mut ui,
        &Mouse::Down(press.button).at(press.pointer, [10.0, 10.0]),
        InputOrigin::Real,
        stamp,
        |_| None,
    );
    let mut response = dispatch_stamped_input(
        &mut ui,
        &Mouse::Move([8.0, 0.0]).at(press.pointer, [18.0, 10.0]),
        InputOrigin::Real,
        stamp,
        |_| None,
    );
    assert_eq!(response.pointer_lock, Some(true));
    assert!(apply_input_lock(
        &ui.tree,
        response.pointer_lock,
        Some(press),
        |lock, hide, fallback| lock && !hide && fallback == PointerCaptureFallback::Retain,
    ));
    assert!(ui.store.set(disabled, UiValue::Bool(true)));
    drain_actions(
        &mut app,
        &mut ClipboardService::default(),
        (HostWindowId::PRIMARY, SurfaceId::ROOT),
        &mut ui,
        None,
        &mut response,
        &mut text,
    );
    let mut lock_owner = LockOwner::FretWidget;
    let mut visible = false;
    let applied = apply_input_lock(
        &ui.tree,
        response.pointer_lock,
        Some(press),
        |lock, hide_cursor, _| {
            assert!(!lock);
            apply_cursor_lock(
                &mut lock_owner,
                LockOwner::None,
                hide_cursor,
                |mode| mode == CursorGrab::Release,
                |show| visible = show,
            )
        },
    );
    assert!(applied && visible);
    assert_eq!(lock_owner, LockOwner::None);
    assert_eq!(response.pointer_lock, Some(false));
    assert!(
        ui.tree
            .pointer_capture_for_device(device, press.pointer)
            .is_none()
    );
    assert_eq!(ui.tree.take_pointer_lock_request(), None);
}

#[test]
fn locked_motion_without_a_native_cursor_still_delivers_fps_delta() {
    let coordinates = SurfaceCoordinates::new([800, 400], 2.0, 1.25);
    assert!(
        locked_motion(
            LockOwner::None,
            None,
            coordinates.mapping(),
            None,
            [10.0, -5.0]
        )
        .is_none()
    );
    let expected = if cfg!(target_os = "macos") {
        [8.0, -4.0]
    } else {
        [4.0, -2.0]
    };
    assert!(matches!(
        locked_motion(LockOwner::EngineFpsLook, None, coordinates.mapping(), None, [10.0, -5.0]),
        Some(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [160.0, 80.0],
            delta,
        }) if delta == expected
    ));
}

#[test]
fn raw_device_motion_maps_to_anonymous_window_press_without_breaking_multidevice() {
    use std::collections::HashSet;

    let mut native = crate::driver_core::PointerSequences::<[f64; 2]>::default();
    let hw_a = native.device(Some(101));
    let hw_b = native.device(Some(202));

    // Without any active press, raw hardware device IDs remain distinct.
    assert_eq!(resolve_raw_mouse_device(&native, None, hw_a), hw_a);

    // Win32 sends WindowEvent::PointerButton with device_id: None (DEFAULT) while raw
    // DeviceEvent::PointerMotion carries the physical mouse handle. Resolve to DEFAULT so
    // locked scrubs and raw releases match the active press.
    native.begin_press(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        PointerButton::Primary,
        HostWindowId::PRIMARY,
    );
    assert_eq!(
        resolve_raw_mouse_device(&native, None, hw_a),
        InputDeviceId::DEFAULT
    );
    native.end_press(
        InputDeviceId::DEFAULT,
        PointerId::Mouse,
        PointerButton::Primary,
    );

    // Same for dock chrome presses recorded under DEFAULT on Win32.
    let dock_presses = HashSet::from([(InputDeviceId::DEFAULT, PointerId::Mouse)]);
    assert_eq!(
        resolve_raw_mouse_device(&native, Some(&dock_presses), hw_a),
        InputDeviceId::DEFAULT
    );

    // When WindowEvent reports a concrete hardware device ID, another mouse must NOT alias it.
    native.begin_press(
        hw_a,
        PointerId::Mouse,
        PointerButton::Primary,
        HostWindowId::PRIMARY,
    );
    assert_eq!(resolve_raw_mouse_device(&native, None, hw_a), hw_a);
    assert_eq!(resolve_raw_mouse_device(&native, None, hw_b), hw_b);
}

#[test]
fn locked_relative_motion_matches_absolute_motion_under_reference_scaling() {
    use fret_core::{UiScalePolicy, UiScaleSnap};

    let coordinates = SurfaceCoordinates::new([800, 400], 2.0, 1.5).with_policy(
        UiScalePolicy::MatchReference {
            reference: [200.0, 100.0],
            match_height: 0.0,
        },
        UiScaleSnap::Continuous,
    );
    assert_eq!(coordinates.scale(), 6.0);
    let physical = [24.0, -12.0];
    let native = if cfg!(target_os = "macos") {
        physical.map(|pixels| pixels / coordinates.dpi())
    } else {
        physical
    };
    assert_eq!(coordinates.logical_delta(physical), [4.0, -2.0]);
    let resized = SurfaceCoordinates::new([800, 400], 1.0, 1.0);
    assert!(matches!(
        locked_motion(
            LockOwner::FretWidget,
            None,
            resized.mapping(),
            Some(coordinates.mapping()),
            native
        ),
        Some(InputEvent::PointerMove {
            point: [400.0, 200.0],
            delta: [4.0, -2.0],
            ..
        })
    ));
}

#[test]
fn locked_relative_burst_coalesces_without_counting_absolute_cursor_events() {
    let id = HostWindowId::PRIMARY;
    let mut batch = MouseMotionBatch::default();
    let mut cursor = None;
    let owner = LockOwner::FretWidget;
    for index in 1..=10 {
        let step = f64::from(index);
        batch.push_with_generation(id, InputDeviceId(1), (owner, 1), [1.25, -2.5]);
        batch.cursor_moved_with_generation(
            id,
            InputDeviceId(1),
            (owner, 1),
            &mut cursor,
            PhysicalPosition::new(25.0 * step, 12.5 * step),
        );
    }
    let motion = batch.take().unwrap();
    assert_eq!(motion.delta(), [12.5, -25.0]);
    let expected = if cfg!(target_os = "macos") {
        [10.0, -20.0]
    } else {
        [5.0, -10.0]
    };
    let coordinates = SurfaceCoordinates::new([800, 400], 2.0, 1.25);
    assert!(matches!(
        locked_motion(motion.owner(), cursor, coordinates.mapping(), None, motion.delta()),
        Some(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: [100.0, 50.0],
            delta,
        }) if delta == expected
    ));
    assert!(batch.take().is_none());
}

#[test]
fn dock_release_prefers_the_desktop_sample_even_outside_the_client() {
    use dockspace::{LogicalRect, PhysicalPoint, PhysicalRect, ScaleFactor, ViewportSnapshot};

    let desktop = DesktopDragInput {
        cursor: PhysicalPoint::new(-220.0, 150.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: Vec::new(),
        viewports: vec![ViewportSnapshot::from_element_bounds(
            DOCK_SURFACE,
            PhysicalRect::new(-208.0, 60.0, 416.0, 248.0).unwrap(),
            PhysicalRect::new(-200.0, 100.0, 400.0, 200.0).unwrap(),
            LogicalRect::new(0.0, 0.0, 200.0, 100.0).unwrap(),
            ScaleFactor::new(2.0).unwrap(),
            ScaleFactor::new(1.0).unwrap(),
            true,
        )],
    };
    let up = Mouse::Up(PointerButton::Primary);
    let release = LogicalPoint::new(-10.0, 25.0).unwrap();
    assert_eq!(
        dock_pointer_position(up, [5.0, 5.0], Some(&desktop)),
        Some(release)
    );
    assert_eq!(
        dock_pointer_position(up, [f32::NAN; 2], Some(&desktop)),
        Some(release)
    );
    assert_eq!(
        dock_pointer_position(up, [-10.0, 25.0], None),
        Some(release)
    );
    assert_eq!(dock_pointer_position(up, [f32::NAN; 2], None), None);
}

#[test]
fn changing_dpi_retires_mouse_and_touch_captures_before_the_scaled_tail() {
    use super::super::super::input::{NativeInput, TouchPositions};
    use fret_core::{ActionId, NodeKind, NodeStyle};
    use winit::dpi::PhysicalSize;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(fret_render::Rect::new(0.0, 0.0, 80.0, 40.0))
        .unwrap();
    tree.set_click_action(root, Some(ActionId(1)));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let id = HostWindowId::PRIMARY;
    let other = HostWindowId(2);
    let mut native = NativeInput::default();
    let mut touches = TouchPositions::default();
    let mouse = native.device(None);
    let finger = native.device(Some(1));
    let other_mouse = native.device(Some(2));
    let button = PointerButton::Primary;
    let pointer = PointerId::Mouse;
    let mouse_press = native.begin_press(mouse, pointer, button, id);
    let other_press = native.begin_press(other_mouse, pointer, button, other);
    native.note_primary_release(mouse);

    let mut coordinates = SurfaceCoordinates::new([80, 40], 1.0, 1.0);
    let now = Instant::now();
    let touch = |phase| TouchSample {
        id: 7,
        phase,
        location: PhysicalPosition::new(44.0, 24.0),
        device_id: None,
    };
    let (touch_down, touch_press) = touches
        .route(
            &mut native,
            finger,
            coordinates.mapping(),
            touch(ContactPhase::Started),
            now,
        )
        .unwrap();
    let mouse_down = Mouse::Down(button).at(pointer, [20.0, 10.0]);
    for (event, press) in [(mouse_down, mouse_press.id), (touch_down, touch_press)] {
        dispatch_stamped_input(
            &mut ui,
            &event,
            InputOrigin::Real,
            InputStamp::for_press(Some(press)),
            |_| None,
        );
        assert_eq!(
            ui.tree
                .pointer_capture_for_device(press.device, press.pointer)
                .unwrap()
                .target,
            root
        );
    }

    let _ = coordinates.change_dpi(2.0, PhysicalSize::new(80, 40), None);
    assert_eq!(coordinates.logical([44.0, 24.0]), [22.0, 12.0]);
    let retired = retire_window_presses(id, &mut native, &mut touches);
    assert_eq!(retired, [mouse_press.id, touch_press]);
    for press in retired {
        dispatch_stamped_input(
            &mut ui,
            &InputEvent::PointerCancel { id: press.pointer },
            InputOrigin::Real,
            InputStamp::for_press(Some(press)),
            |_| None,
        );
        assert!(
            ui.tree
                .pointer_capture_for_device(press.device, press.pointer)
                .is_none()
        );
    }
    assert!(ui.active_touches.is_empty());
    assert!(ui.tree.pending_actions().is_empty());
    assert!(native.end_press(mouse, pointer, button).is_none());
    assert_eq!(
        native.primary_press(other_mouse).unwrap().id,
        other_press.id
    );
    let release = native.take_releases().pop().unwrap();
    assert!(native.reconcile_release(release).is_none());
    for phase in [ContactPhase::Moved, ContactPhase::Ended] {
        assert!(
            touches
                .route(
                    &mut native,
                    finger,
                    coordinates.mapping(),
                    touch(phase),
                    now
                )
                .is_none()
        );
    }
    let (down, next) = touches
        .route(
            &mut native,
            finger,
            coordinates.mapping(),
            touch(ContactPhase::Started),
            now,
        )
        .unwrap();
    assert_ne!(next, touch_press);
    assert!(matches!(
        down,
        InputEvent::PointerDown {
            point: [22.0, 12.0],
            ..
        }
    ));
}

#[cfg(feature = "backend-cpu")]
impl Driver<()> {
    pub(in crate::session) fn native_interleaved_pointer_lock_releases(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        use fret_core::layout::Length;
        use fret_core::{NodeKind, NodeStyle, PhysicalSequenceId, input::PointerCapture};

        let id = HostWindowId::PRIMARY;
        for order in [[0, 1], [1, 0]] {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(100.0);
                    style.height = Length::Px(100.0);
                }),
            );
            let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
            let session = Self::native_test_session(ui);
            let mut driver = Self::open_native_test_window(session, (), events, proxy);
            driver.native_test_event(events, id, WindowEvent::RedrawRequested);
            let presses = [1, 2].map(|n| PhysicalPress {
                device: InputDeviceId(n),
                pointer: PointerId::Mouse,
                button: PointerButton::Primary,
                sequence: PhysicalSequenceId(n),
            });
            let point = [24.0; 2];
            for (index, press) in presses.into_iter().enumerate() {
                let stamp = InputStamp::for_press(Some(press));
                driver.dispatch_to(
                    events,
                    id,
                    None,
                    Mouse::Down(press.button).at(press.pointer, point).into(),
                    stamp,
                );
                let ui = driver.session.surface_mut(SurfaceId::ROOT).unwrap();
                assert!(
                    ui.tree.capture_pointer(
                        CaptureRequest::pointer(PointerCapture {
                            id: press.pointer,
                            target: root,
                            button: press.button,
                            pointer_lock: true,
                            cancel_on_escape: true,
                        })
                        .with_device(press.device)
                    )
                );
                let request = ui.tree.take_pointer_lock_request();
                assert_eq!(request, Some(true));
                if index == 0 {
                    let mapping = driver.session.windows[&id].input_mapping();
                    driver.session.pointer_lock.adopt_scrub(id, press, mapping);
                }
                driver.actions_with_press(
                    events,
                    id,
                    None,
                    InputResponse::default().with(|response| response.pointer_lock = request),
                    Some(press),
                );
            }
            let ui = driver.session.surface_mut(SurfaceId::ROOT).unwrap();
            assert!(
                ui.tree
                    .pointer_capture_for_device(presses[0].device, PointerId::Mouse)
                    .is_some()
            );
            assert!(
                ui.tree
                    .pointer_capture_for_device(presses[1].device, PointerId::Mouse)
                    .is_none()
            );
            assert_eq!(
                driver.session.pointer_lock.scrub_press(id),
                Some(presses[0])
            );
            for index in order {
                let press = presses[index];
                driver.dispatch_to(
                    events,
                    id,
                    None,
                    Mouse::Up(press.button).at(press.pointer, point).into(),
                    InputStamp::for_press(Some(press)),
                );
                if index == 0 {
                    assert!(!driver.session.pointer_lock.held_in(id));
                }
            }
            assert!(!driver.session.pointer_lock.held_in(id));
        }
    }
}

#[test]
fn dock_gestures_lock_pinch_stream_to_originating_pane_and_retire_on_cancel() {
    use super::dock_router::{DockGestureKind, DockGestures, ScrollReceiver};
    use dockspace::ItemId;
    use fret_dockspace::{PaneCapture, PanePlacement};
    use fret_render::Rect;

    let mut gestures = DockGestures::default();
    let contact = (InputDeviceId(7), PointerId::Mouse);
    let rect = Rect::new(0.0, 0.0, 400.0, 400.0);
    let pane_a = PaneCapture {
        placement: PanePlacement {
            surface: dockspace::SurfaceId::try_new(1).unwrap(),
            item: ItemId::try_new(1).unwrap(),
            layout_bounds: rect,
            clip: rect,
        },
        local: [120.0, 80.0],
    };

    // Started has no prior owner; remembering locks the stream to Pane A.
    assert!(
        gestures
            .sample(contact, DockGestureKind::Pinch, ScrollPhase::Started)
            .is_none()
    );
    gestures.remember(
        contact,
        DockGestureKind::Pinch,
        ScrollPhase::Started,
        ScrollReceiver::Pane(pane_a),
    );
    // Moved resolves to Pane A even while cursor moves elsewhere.
    assert!(matches!(
        gestures.sample(contact, DockGestureKind::Pinch, ScrollPhase::Moved),
        Some(ScrollReceiver::Pane(capture)) if capture.placement.item == pane_a.placement.item
    ));
    // Retiring Pane A marks the stream blocked and returns it for cancellation dispatch.
    let retired = gestures.retire(|receiver| {
        matches!(receiver, ScrollReceiver::Pane(capture) if capture.placement.item == pane_a.placement.item)
    });
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].device, contact.0);
    assert_eq!(retired[0].kind, DockGestureKind::Pinch);
    assert!(matches!(
        gestures.sample(contact, DockGestureKind::Pinch, ScrollPhase::Moved),
        Some(ScrollReceiver::Blocked)
    ));
    // Ended removes the retired entry completely.
    assert!(matches!(
        gestures.sample(contact, DockGestureKind::Pinch, ScrollPhase::Ended),
        Some(ScrollReceiver::Blocked)
    ));
    assert!(gestures.sequences.is_empty());
}

#[test]
fn prepare_input_layout_flushes_on_pinch_and_rotate_events() {
    use crate::SurfaceId;
    use crate::session::{HostApp, HostedSurface, SurfaceFrameInput};
    use fret_core::layout::{Length, ViewportMetrics};
    use fret_core::{NodeKind, NodeStyle};

    struct NoopApp;
    impl HostApp for NoopApp {}

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(320.0);
            style.height = Length::Px(200.0);
        }),
    );
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = fret_core::text::TextLayoutCache::new();
    let mut app = NoopApp;
    assert_eq!(ui.tree.bounds(root).map(|r| r.width), Some(0.0));

    let frame = SurfaceFrameInput::new(root, ViewportMetrics::new([320.0, 200.0]), 1.0, 0.0);
    ui.prepare_input_layout(
        SurfaceId::ROOT,
        &InputEvent::Pinch {
            pointer: PointerId::Mouse,
            position: [160.0, 100.0],
            delta: 0.1,
            phase: ScrollPhase::Started,
        },
        frame,
        &mut text,
        &mut app,
    )
    .unwrap();
    assert_eq!(ui.tree.bounds(root).map(|r| r.width), Some(320.0));

    ui.tree
        .node_mut(root)
        .unwrap()
        .edit_style(|style| style.width = Length::Px(280.0))
        .unwrap();
    ui.prepare_input_layout(
        SurfaceId::ROOT,
        &InputEvent::Rotate {
            pointer: PointerId::Mouse,
            position: [140.0, 100.0],
            delta: 5.0,
            phase: ScrollPhase::Moved,
        },
        frame,
        &mut text,
        &mut app,
    )
    .unwrap();
    assert_eq!(ui.tree.bounds(root).map(|r| r.width), Some(280.0));
}

#[test]
fn fractional_line_delta_enters_unphased_precision_stream_and_preserves_ctrl_wheel() {
    use std::time::Duration;

    use crate::session::input::{NativeInput, ScrollMotion, TrackpadHandoff};
    use fret_core::input::ScrollSessionState;

    let coordinates = SurfaceCoordinates::new([800, 400], 1.0, 1.0);
    let mapping = coordinates.mapping();

    // 1. Fractional LineDelta with Unknown or Wheel source and no Ctrl -> TrackpadScroll (PrecisionPan).
    for source in [ScrollSource::Unknown, ScrollSource::Wheel] {
        let decoded = wheel_phase(
            MouseScrollDelta::LineDelta(0.0, 0.25),
            TouchPhase::Moved,
            source,
            mapping,
            Modifiers::default(),
        );
        assert!(
            matches!(
                decoded,
                Some(Mouse::TrackpadScroll([0.0, -6.0], _, ScrollPhase::Moved))
            ),
            "source={source:?}: expected TrackpadScroll for fractional LineDelta, got {decoded:?}"
        );
    }

    // 2. Ctrl + fractional LineDelta keeps Mouse::Wheel for synthetic pinch zoom!
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    assert!(matches!(
        wheel_phase(
            MouseScrollDelta::LineDelta(0.0, 0.25),
            TouchPhase::Moved,
            ScrollSource::Unknown,
            mapping,
            ctrl,
        ),
        Some(Mouse::Wheel([0.0, -6.0], m)) if m.ctrl
    ));

    // 3. TrackpadHandoff maintains Started -> Moved -> idle expiry -> fresh Started on UnphasedPrecision.
    let mut native = NativeInput::default();
    let mut trackpad = TrackpadHandoff::default();
    let key = (InputDeviceId(5), PointerId::Mouse);
    let t0 = Instant::now();
    let phase1 = wheel_phase(
        MouseScrollDelta::LineDelta(0.0, 0.25),
        TouchPhase::Moved,
        ScrollSource::Unknown,
        mapping,
        Modifiers::default(),
    )
    .unwrap();
    let s1 = trackpad
        .sample(
            &mut native,
            key,
            phase1,
            [100.0, 100.0],
            Some(SurfaceId::ROOT),
            t0,
            ScrollMotion::UnphasedPrecision,
            |_| false,
        )
        .unwrap();
    assert_eq!(s1.sample.phase, ScrollPhase::Started);
    assert_eq!(s1.state, Some(ScrollSessionState::Direct));

    let s2 = trackpad
        .sample(
            &mut native,
            key,
            phase1,
            [100.0, 100.0],
            Some(SurfaceId::ROOT),
            t0 + Duration::from_millis(16),
            ScrollMotion::UnphasedPrecision,
            |_| false,
        )
        .unwrap();
    assert_eq!(s2.sample.phase, ScrollPhase::Moved);
    assert_eq!(
        s2.sample.source, s1.sample.source,
        "continuous fractional precision scroll must share sequence id"
    );

    // After >= 120 ms idle, expire_unphased releases the stream and a new scroll gets a fresh Started sequence.
    assert!(
        trackpad
            .expire_unphased(t0 + Duration::from_millis(80))
            .is_empty()
    );
    let expired = trackpad.expire_unphased(t0 + Duration::from_millis(150));
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].0, s1.sample.source);

    let s3 = trackpad
        .sample(
            &mut native,
            key,
            phase1,
            [100.0, 100.0],
            Some(SurfaceId::ROOT),
            t0 + Duration::from_millis(160),
            ScrollMotion::UnphasedPrecision,
            |_| false,
        )
        .unwrap();
    assert_eq!(s3.sample.phase, ScrollPhase::Started);
    assert_ne!(s3.sample.source, s1.sample.source);
}

#[cfg(feature = "backend-cpu")]
fn native_dock_gesture_replacement_and_modal_fence_cancel_old_pane(
    events: &dyn ActiveEventLoop,
    proxy: &crate::session::HostEventProxy,
) {
    use crate::session::{HostApp, HostBackend, HostConfig, HostSession, HostedSurface};
    use dockspace::{Axis, DockLayout, DockNode};
    use fret_core::{
        ActionId, EventKind, NodeKind, NodeStyle,
        behaviors::{KeepLifecycle, Layer, LayerKind, OpenPresentation},
        layout::{LayoutPass, Length, ViewportMetrics},
    };

    #[derive(Default)]
    struct PinchLog {
        events: Vec<(SurfaceId, String)>,
    }

    impl HostApp for PinchLog {
        fn intercept_input(
            &mut self,
            surface: SurfaceId,
            _ui: &mut HostedSurface,
            event: &InputEvent,
        ) -> bool {
            let tag = match *event {
                InputEvent::Pinch { phase, .. } => format!("pinch:{phase:?}"),
                InputEvent::Rotate { phase, .. } => format!("rotate:{phase:?}"),
                InputEvent::PointerDown { .. } => "down".into(),
                InputEvent::Wheel { .. } => "wheel".into(),
                _ => return false,
            };
            self.events.push((surface, tag));
            false
        }
    }

    let make_pane = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.0);
                s.height = Length::Percent(100.0);
            }),
        );
        tree.set_event_actions(root, &[(EventKind::Pinch, ActionId(1))]);
        tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])));
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };

    const PANE_A: SurfaceId = SurfaceId::ROOT;
    const PANE_B: SurfaceId = SurfaceId(2);
    let item_a = ItemId::try_new(PANE_A.0).unwrap();
    let item_b = ItemId::try_new(PANE_B.0).unwrap();
    let mut session = HostSession::new_with_fonts(
        HostConfig {
            backend: HostBackend::Cpu,
            ..HostConfig::new("Dock gesture cancel", 400, 200)
        },
        make_pane(),
        crate::FontPolicy::BundledOnly,
    );
    assert!(session.add_tab(PANE_B, make_pane(), KeepLifecycle::Keep));
    session
        .set_dockspace(DockLayout::single(
            DockNode::split(
                Axis::Horizontal,
                [(DockNode::pane(item_a), 0.5), (DockNode::pane(item_b), 0.5)],
            )
            .unwrap(),
        ))
        .unwrap();
    let mut driver = Driver::open_native_test_window(session, PinchLog::default(), events, proxy);
    driver.native_test_event(events, HostWindowId::PRIMARY, WindowEvent::RedrawRequested);
    let pane_center = |driver: &Driver<PinchLog>, item: ItemId| {
        let p = driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .presented
            .as_ref()
            .unwrap()
            .surface
            .placement(item)
            .unwrap()
            .clip;
        [p.x + p.width * 0.5, p.y + p.height * 0.5]
    };
    let pane_a_center = pane_center(&driver, item_a);
    let pane_b_center = pane_center(&driver, item_b);
    let device = InputDeviceId(3);
    let stamp = InputStamp::Pointer(device, None);

    // 1. Start Pinch on A, drop terminal, start new Pinch on B -> A gets Cancelled BEFORE B gets Started.
    driver.dispatch_native_sample(
        events,
        HostWindowId::PRIMARY,
        InputEvent::Pinch {
            pointer: PointerId::Mouse,
            position: pane_a_center,
            delta: 0.1,
            phase: ScrollPhase::Started,
        }
        .into(),
        stamp,
    );
    driver.dispatch_native_sample(
        events,
        HostWindowId::PRIMARY,
        InputEvent::Pinch {
            pointer: PointerId::Mouse,
            position: pane_b_center,
            delta: 0.1,
            phase: ScrollPhase::Started,
        }
        .into(),
        stamp,
    );
    assert_eq!(
        driver.app.events,
        vec![
            (PANE_A, "pinch:Started".into()),
            (PANE_A, "pinch:Cancelled".into()),
            (PANE_B, "pinch:Started".into()),
        ],
        "replacing active gesture with new Started must cancel old pane first"
    );
    driver.app.events.clear();

    // 2. Open modal on A blocking B, then send Moved BEFORE wait() runs -> B gets Cancelled ONCE,
    // subsequent Moved stays blocked, and Ended cleans up.
    {
        let ui_a = driver.session.surface_mut(PANE_A).unwrap();
        let modal = ui_a.tree.spawn(NodeKind::Box, NodeStyle::default());
        ui_a.tree
            .open_presentation(OpenPresentation::surface(
                ui_a.root,
                Layer::new(modal, LayerKind::Modal),
            ))
            .unwrap();
    }
    for (phase, delta) in [
        (ScrollPhase::Moved, 0.2),
        (ScrollPhase::Moved, 0.2),
        (ScrollPhase::Ended, 0.0),
    ] {
        driver.dispatch_native_sample(
            events,
            HostWindowId::PRIMARY,
            InputEvent::Pinch {
                pointer: PointerId::Mouse,
                position: pane_b_center,
                delta,
                phase,
            }
            .into(),
            stamp,
        );
    }
    assert_eq!(
        driver.app.events,
        vec![(PANE_B, "pinch:Cancelled".into())],
        "modal fence before Moved must cancel blocked pane exactly once and swallow tail"
    );

    // 3. Part B (P2-18): Active Pinch on overlay must lock ONLY Pinch over transparent region,
    // NOT hijack interleaved Rotate, PointerDown, or Wheel on the same device!
    const DOC: SurfaceId = SurfaceId::ROOT;
    const OVERLAY: SurfaceId = SurfaceId(9);
    let make_overlay = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.0);
                s.height = Length::Percent(100.0);
                s.pointer_filter = fret_core::PointerFilter::IgnoreSelf;
            }),
        );
        let _panel = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(100.0);
                    s.height = Length::Percent(100.0);
                }),
            )
            .unwrap();
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut overlay_session = HostSession::new_with_fonts(
        HostConfig {
            backend: HostBackend::Cpu,
            ..HostConfig::new("Dock overlay gesture scope", 320, 200)
        },
        make_pane(),
        crate::FontPolicy::BundledOnly,
    );
    assert!(overlay_session.add_tab(OVERLAY, make_overlay(), KeepLifecycle::Keep));
    overlay_session
        .set_dockspace(DockLayout::single(DockNode::pane(
            ItemId::try_new(DOC.0).unwrap(),
        )))
        .unwrap();
    overlay_session
        .set_window_chrome_slots(crate::WindowChromeSlots::default().with_overlay(OVERLAY))
        .unwrap();
    let mut overlay_driver =
        Driver::open_native_test_window(overlay_session, PinchLog::default(), events, proxy);
    overlay_driver.native_test_event(events, HostWindowId::PRIMARY, WindowEvent::RedrawRequested);
    let over_panel = [40.0, 100.0];
    let over_transparent = [240.0, 100.0];
    for event in [
        InputEvent::Pinch {
            pointer: PointerId::Mouse,
            position: over_panel,
            delta: 0.1,
            phase: ScrollPhase::Started,
        },
        InputEvent::Pinch {
            pointer: PointerId::Mouse,
            position: over_transparent,
            delta: 0.2,
            phase: ScrollPhase::Moved,
        },
        InputEvent::Rotate {
            pointer: PointerId::Mouse,
            position: over_transparent,
            delta: 10.0,
            phase: ScrollPhase::Started,
        },
        InputEvent::PointerDown {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point: over_transparent,
        },
        InputEvent::Wheel {
            id: PointerId::Mouse,
            point: over_transparent,
            delta: [0.0, 24.0],
            modifiers: Modifiers::default(),
        },
    ] {
        overlay_driver.dispatch_native_sample(events, HostWindowId::PRIMARY, event.into(), stamp);
    }
    assert_eq!(
        overlay_driver.app.events,
        vec![
            (OVERLAY, "pinch:Started".into()),
            (OVERLAY, "pinch:Moved".into()),
            (DOC, "rotate:Started".into()),
            (DOC, "down".into()),
            (DOC, "wheel".into()),
        ],
        "active Pinch on overlay must only lock Pinch, not hijack Rotate/click/Wheel over transparent region"
    );
}

#[test]
fn dock_gesture_replacement_and_modal_fence_cancel_old_pane_and_overlay_lock_is_scoped() {
    use super::dock_router::{DockGestureKind, ScrollReceiver};
    use crate::session::{HostSession, HostedSurface};
    use dockspace::{Axis, DockLayout, DockNode};
    use fret_core::{
        NodeKind, NodeStyle, PointerFilter,
        behaviors::KeepLifecycle,
        layout::{LayoutPass, Length, ViewportMetrics},
    };
    use fret_dockspace::PaneCapture;

    let make_pane = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.0);
                s.height = Length::Percent(100.0);
            }),
        );
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };

    // Part A (P2-17): DockGestures::take_active extracts prior active pane for cancellation before replacement.
    const PANE_A: SurfaceId = SurfaceId::ROOT;
    const PANE_B: SurfaceId = SurfaceId(2);
    let item_a = ItemId::try_new(PANE_A.0).unwrap();
    let item_b = ItemId::try_new(PANE_B.0).unwrap();
    let mut session = HostSession::new_with_fonts(
        Default::default(),
        make_pane(),
        crate::FontPolicy::BundledOnly,
    );
    assert!(session.add_tab(PANE_B, make_pane(), KeepLifecycle::Keep));
    session
        .set_dockspace(DockLayout::single(
            DockNode::split(
                Axis::Horizontal,
                [(DockNode::pane(item_a), 0.5), (DockNode::pane(item_b), 0.5)],
            )
            .unwrap(),
        ))
        .unwrap();
    let mut driver = Driver::new(session, ());
    let mapping = SurfaceCoordinates::new([400, 200], 1.0, 1.0).mapping();
    let dock = driver.session.dock.as_mut().unwrap();
    let frame = dock
        .prepare(&(), &mut driver.session.text, mapping.logical_size(), 1.0)
        .unwrap();
    dock.present_for_test(frame, mapping).unwrap();
    let presented = dock.presented.as_ref().unwrap();
    let placement_a = presented.surface.placement(item_a).unwrap();
    let placement_b = presented.surface.placement(item_b).unwrap();

    let contact = (InputDeviceId(3), PointerId::Mouse);
    dock.gestures.remember(
        contact,
        DockGestureKind::Pinch,
        ScrollPhase::Started,
        ScrollReceiver::Pane(PaneCapture {
            placement: placement_a,
            local: [50.0, 50.0],
        }),
    );
    let replaced = dock
        .gestures
        .take_active(contact, DockGestureKind::Pinch)
        .expect("active pane stream must be extracted for cancellation before Started replacement");
    assert!(matches!(
        replaced.receiver,
        ScrollReceiver::Pane(capture) if capture.placement.item == item_a
    ));
    assert!(
        dock.gestures
            .take_active(contact, DockGestureKind::Pinch)
            .is_none()
    );
    dock.gestures.remember(
        contact,
        DockGestureKind::Pinch,
        ScrollPhase::Started,
        ScrollReceiver::Pane(PaneCapture {
            placement: placement_b,
            local: [50.0, 50.0],
        }),
    );
    let retired = dock
        .gestures
        .retire(|r| matches!(r, ScrollReceiver::Pane(capture) if capture.placement.item == item_b));
    assert_eq!(retired.len(), 1);
    assert!(
        dock.gestures
            .take_active(contact, DockGestureKind::Pinch)
            .is_none(),
        "already-Blocked stream must not emit a duplicate cancel receipt"
    );
    assert!(matches!(
        dock.gestures
            .sample(contact, DockGestureKind::Pinch, ScrollPhase::Ended),
        Some(ScrollReceiver::Blocked)
    ));
    assert!(dock.gestures.sequences.is_empty());

    // Part B (P2-18): Active Pinch on overlay must NOT make overlay_hit_allowed claim unrelated
    // pointer/wheel/rotate events over the transparent overlay region!
    const DOC: SurfaceId = SurfaceId::ROOT;
    const OVERLAY: SurfaceId = SurfaceId(9);
    let make_overlay = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.0);
                s.height = Length::Percent(100.0);
                s.pointer_filter = PointerFilter::IgnoreSelf;
            }),
        );
        let _panel = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(100.0);
                    s.height = Length::Percent(100.0);
                }),
            )
            .unwrap();
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut host = HostSession::new_with_fonts(
        Default::default(),
        make_pane(),
        crate::FontPolicy::BundledOnly,
    );
    assert!(host.add_tab(OVERLAY, make_overlay(), KeepLifecycle::Keep));
    host.set_dockspace(DockLayout::single(DockNode::pane(
        ItemId::try_new(DOC.0).unwrap(),
    )))
    .unwrap();
    host.set_window_chrome_slots(crate::WindowChromeSlots::default().with_overlay(OVERLAY))
        .unwrap();
    let mapping = SurfaceCoordinates::new([320, 200], 1.0, 1.0).mapping();
    let overlay_placement = {
        let dock = host.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.0)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        dock.presented.as_ref().unwrap().surface.overlay.unwrap()
    };
    for id in [DOC, OVERLAY] {
        host.surface_mut(id)
            .unwrap()
            .tree
            .layout(LayoutPass::new(ViewportMetrics::new([320.0, 200.0])));
    }
    host.dock.as_mut().unwrap().gestures.remember(
        contact,
        DockGestureKind::Pinch,
        ScrollPhase::Started,
        ScrollReceiver::Pane(PaneCapture {
            placement: overlay_placement,
            local: [40.0, 100.0],
        }),
    );
    let dock = host.dock.as_ref().unwrap();
    assert_eq!(
        dock.primary_surface_hit(&host.surfaces, contact, [40.0, 100.0], |_| true)
            .map(|(s, _)| s),
        Some(OVERLAY)
    );
    assert_eq!(
        dock.primary_surface_hit(&host.surfaces, contact, [240.0, 100.0], |_| true)
            .map(|(s, _)| s),
        Some(DOC),
        "active Pinch on overlay must not widen overlay_hit_allowed over transparent region"
    );
}
