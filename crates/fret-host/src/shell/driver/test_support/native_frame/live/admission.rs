use dockspace::{Axis, DockLayout, DockNode, ItemId};
use fret_core::{
    InputDeviceId, InputEvent, InputResponse, LockOwner, NodeKind, NodeStyle, PointerId, SeatId,
    UiValue,
    behaviors::{KeepLifecycle, Layer, LayerKind, OpenPresentation},
    text::TextLayoutCache,
};
use winit::dpi::PhysicalPosition;
use winit::event::{
    ButtonSource, DeviceEvent, ElementState, FingerId, MouseScrollDelta, ScrollSource, TouchPhase,
    WindowEvent,
};
use winit::event_loop::ActiveEventLoop;
use winit::window::Theme;

use super::super::helpers::SURFACE;
use super::Driver;
use super::helpers::{PRIMARY, SIBLING, button};
use crate::SurfaceId;
use crate::session::{
    ClipboardService, HostApp, HostCommand, HostEnvironment, HostError, HostEventProxy,
    HostedSurface,
};

fn two_visible_panes<A: HostApp>(
    app: A,
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) -> Driver<A> {
    let mut session = Driver::<A>::native_test_session(button());
    assert!(session.add_tab(SIBLING, button(), KeepLifecycle::Keep));
    let layout = DockNode::equal_split(
        Axis::Horizontal,
        [SURFACE, SIBLING].map(|surface| DockNode::pane(ItemId::try_new(surface.0).unwrap())),
    )
    .unwrap();
    session.set_dockspace(DockLayout::single(layout)).unwrap();
    let mut driver = Driver::open_native_test_window(session, app, events, proxy);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    assert_eq!(driver.session.windows[&PRIMARY].active, Some(SURFACE));
    driver
}

fn pane_point(driver: &Driver<impl HostApp>, surface: SurfaceId) -> [f32; 2] {
    let bounds = driver
        .session
        .dock
        .as_ref()
        .unwrap()
        .placement(surface)
        .unwrap()
        .layout_bounds();
    [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ]
}

pub(super) fn same_window_modal_revokes_engine_pointer_lock(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    #[derive(Default)]
    struct App(Vec<(SurfaceId, [f32; 2])>);
    impl HostApp for App {
        fn on_actions(
            &mut self,
            surface: SurfaceId,
            _: &mut HostedSurface,
            event: Option<&InputEvent>,
            _: &mut InputResponse,
            _: &mut ClipboardService,
            _: &mut TextLayoutCache,
        ) -> Vec<HostCommand> {
            if let Some(InputEvent::PointerMove { delta, .. }) = event {
                self.0.push((surface, *delta));
            }
            Vec::new()
        }
    }

    for (docked, modal_surface) in [(true, SURFACE), (true, SIBLING), (false, SURFACE)] {
        for owner in [LockOwner::EngineFpsLook, LockOwner::EngineCameraOrbit] {
            let mut driver = if docked {
                two_visible_panes(App::default(), events, proxy)
            } else {
                let session = Driver::<App>::native_test_session(button());
                let mut driver =
                    Driver::open_native_test_window(session, App::default(), events, proxy);
                // The root becomes the active input surface on its first presentation.
                driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
                driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
                driver
            };
            driver
                .command(
                    events,
                    HostCommand::SetPointerLock {
                        window: PRIMARY,
                        owner,
                    },
                )
                .unwrap();
            assert_eq!(
                driver.session.pointer_lock.locked_window(),
                Some((PRIMARY, owner))
            );

            let motion = DeviceEvent::PointerMotion {
                delta: (12.0, -4.0),
            };
            driver.route_device_event(events, None, motion);
            driver.flush_mouse_motion(events);
            let [(surface, [dx, dy])] = driver.app.0.as_slice() else {
                panic!("engine motion did not reach the lock owner");
            };
            assert_eq!(*surface, SURFACE);
            assert!(*dx > 0.0 && *dy < 0.0);
            driver.app.0.clear();
            driver.route_device_event(events, None, motion);

            let ui = driver.session.surface_mut(modal_surface).unwrap();
            let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
            ui.tree
                .open_presentation(OpenPresentation::surface(
                    ui.root,
                    Layer::new(modal, LayerKind::Modal),
                ))
                .unwrap();
            assert_eq!(driver.session.windows[&PRIMARY].active, Some(SURFACE));
            if owner == LockOwner::EngineCameraOrbit {
                assert!(driver.session.modal_input_lock().is_some());
                if modal_surface == SIBLING {
                    assert!(driver.session.modal_blocks_target(PRIMARY, Some(SURFACE)));
                }
                assert!(driver.session.driver.mouse_motion.take().is_none());
            }
            driver.flush_mouse_motion(events);
            assert!(driver.app.0.is_empty());
            assert!(driver.session.pointer_lock.locked_window().is_none());
            driver.route_device_event(events, None, motion);
            driver.flush_mouse_motion(events);
            assert!(driver.app.0.is_empty());
            assert!(matches!(
                driver.command(
                    events,
                    HostCommand::SetPointerLock {
                        window: PRIMARY,
                        owner
                    }
                ),
                Err(HostError::PointerLockRejected(PRIMARY))
            ));
            assert!(
                driver
                    .session
                    .surface_mut(modal_surface)
                    .unwrap()
                    .tree
                    .close_layer(modal)
            );
            assert!(driver.session.modal_input_lock().is_none());
            assert!(driver.session.pointer_lock.locked_window().is_none());
        }
    }
}

pub(super) fn ending_touch_retires_after_intercept_rebinds_its_device(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    const PLAYER: SeatId = SeatId(2);
    #[derive(Default)]
    struct App {
        intercepted: usize,
        delivered: usize,
    }
    impl HostApp for App {
        fn intercept_input_for_device(
            &mut self,
            surface: SurfaceId,
            ui: &mut HostedSurface,
            device: InputDeviceId,
            event: &InputEvent,
        ) -> bool {
            if surface == SURFACE
                && matches!(
                    event,
                    InputEvent::PointerUp {
                        id: PointerId::Touch(_),
                        ..
                    } | InputEvent::PointerCancel {
                        id: PointerId::Touch(_)
                    }
                )
            {
                self.intercepted += 1;
                ui.tree.set_pointer_device_seat(device, PLAYER);
            }
            false
        }

        fn on_actions(
            &mut self,
            _: SurfaceId,
            _: &mut HostedSurface,
            event: Option<&InputEvent>,
            _: &mut InputResponse,
            _: &mut ClipboardService,
            _: &mut TextLayoutCache,
        ) -> Vec<HostCommand> {
            if matches!(
                event,
                Some(InputEvent::PointerUp { .. } | InputEvent::PointerCancel { .. })
            ) {
                self.delivered += 1;
            }
            Vec::new()
        }
    }

    for cancel in [false, true] {
        let mut driver = two_visible_panes(App::default(), events, proxy);
        let [x, y] = driver.session.windows[&PRIMARY]
            .input_mapping()
            .physical_point(pane_point(&driver, SURFACE));
        let touch = |state| WindowEvent::PointerButton {
            device_id: None,
            state,
            position: PhysicalPosition::new(f64::from(x), f64::from(y)),
            primary: true,
            button: ButtonSource::Touch {
                finger_id: FingerId::from_raw(7),
                force: None,
            },
            is_macos_activation_click: false,
        };
        driver.native_test_event(events, PRIMARY, touch(ElementState::Pressed));
        let device = driver.session.drag.native.device(None);
        let ui = &driver.session.surfaces[&SURFACE].0;
        let &[pointer] = ui.active_touches.as_slice() else {
            panic!("expected one active touch");
        };
        let press = driver.session.dock.as_ref().unwrap().physical_presses[&(device, pointer)];
        driver.change_dock_focus(events, Some(SIBLING));
        let ui = &driver.session.surfaces[&SURFACE].0;
        assert!(ui.tree.window_has_focus(ui.root));
        assert_eq!(ui.tree.pointer_device_seat(device), SeatId::PRIMARY);

        if cancel {
            driver.dispatch_native_pointer(
                events,
                PRIMARY,
                InputEvent::PointerCancel { id: pointer },
                device,
                Some(press),
            );
        } else {
            driver.native_test_event(events, PRIMARY, touch(ElementState::Released));
        }
        assert_eq!(driver.app.intercepted, 1);
        assert_eq!(driver.app.delivered, 0);
        let ui = &driver.session.surfaces[&SURFACE].0;
        assert_eq!(ui.tree.pointer_device_seat(device), PLAYER);
        assert!(ui.active_touches.is_empty());
        assert!(!ui.tree.window_has_focus(ui.root));
        assert!(
            ui.tree
                .pointer_capture_for_device(device, pointer)
                .is_none()
        );
    }
}

pub(super) fn inactive_pane_applies_window_environment_before_pointer_and_wheel_layout(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    #[derive(Default)]
    struct App {
        input: Vec<(bool, bool)>,
        ingress_publication: Vec<bool>,
    }
    impl HostApp for App {
        fn environment(&mut self, _: SurfaceId, preferences: &mut HostEnvironment) {
            preferences.reduced_motion = preferences.theme == Some(Theme::Dark);
        }

        fn intercept_input(
            &mut self,
            surface: SurfaceId,
            ui: &mut HostedSurface,
            event: &InputEvent,
        ) -> bool {
            if surface == SIBLING
                && matches!(
                    event,
                    InputEvent::PointerMove { .. } | InputEvent::Wheel { .. }
                )
            {
                self.input.push((
                    matches!(event, InputEvent::Wheel { .. }),
                    ui.tree.reduced_motion(),
                ));
            }
            false
        }

        fn on_actions(
            &mut self,
            surface: SurfaceId,
            ui: &mut HostedSurface,
            event: Option<&InputEvent>,
            _: &mut InputResponse,
            _: &mut ClipboardService,
            _: &mut TextLayoutCache,
        ) -> Vec<HostCommand> {
            if surface == SIBLING
                && event.is_none()
                && let Some(path) = ui.store.find_path("wheel_ingress")
                && ui.store.get(path) == Some(&UiValue::Bool(true))
            {
                self.ingress_publication.push(ui.tree.reduced_motion());
            }
            Vec::new()
        }
    }

    let mut driver = two_visible_panes(App::default(), events, proxy);
    driver.native_test_event(events, PRIMARY, WindowEvent::ThemeChanged(Theme::Light));
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert!(!driver.session.surfaces[&SIBLING].0.tree.reduced_motion());
    let point = pane_point(&driver, SIBLING);

    driver.native_test_event(events, PRIMARY, WindowEvent::ThemeChanged(Theme::Dark));
    assert!(!driver.session.surfaces[&SIBLING].0.tree.reduced_motion());
    driver.native_test_move(events, point);
    assert_eq!(driver.app.input, [(false, true)]);

    driver.native_test_event(events, PRIMARY, WindowEvent::ThemeChanged(Theme::Light));
    assert!(driver.session.surfaces[&SIBLING].0.tree.reduced_motion());
    let ui = driver.session.surface_mut(SIBLING).unwrap();
    let path = ui.store.path("wheel_ingress");
    ui.store.enable_ingress().submit(path, UiValue::Bool(true));
    assert!(ui.store.has_pending_publication(&ui.tree));
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::MouseWheel {
            device_id: None,
            delta: MouseScrollDelta::LineDelta(0.0, -1.0),
            phase: TouchPhase::Moved,
            source: ScrollSource::Wheel,
        },
    );
    assert_eq!(driver.app.ingress_publication, [false]);
    assert_eq!(driver.app.input, [(false, true), (true, false)]);
    assert_eq!(driver.session.windows[&PRIMARY].active, Some(SURFACE));
}

#[cfg(feature = "backend-wgpu")]
pub(super) fn unacquired_gpu_redraw_skips_admission_until_texture_is_ready(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use std::sync::{Arc, Mutex};

    use fret_core::UiTree;
    use fret_render::{
        ProfileEvent::{Enter, Exit},
        ProfileSpan::{self, *},
        ProfilerSink, RecordingProfiler,
    };

    use crate::session::{HostBackend, HostConfig, HostSession};
    use crate::surface::SurfaceAcquireOutcome;

    struct Shared(Arc<Mutex<RecordingProfiler>>);
    impl ProfilerSink for Shared {
        fn enter(&mut self, span: ProfileSpan) {
            self.0.lock().unwrap().enter(span);
        }
        fn exit(&mut self, span: ProfileSpan) {
            self.0.lock().unwrap().exit(span);
        }
    }

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let config = HostConfig {
        backend: HostBackend::Wgpu,
        ..HostConfig::new("Deferred GPU admission regression", 160, 96)
    };
    let mut session = HostSession::new(config, ui);
    let log = Arc::new(Mutex::new(RecordingProfiler::default()));
    session.set_profiler(Some(Box::new(Shared(Arc::clone(&log)))));
    let mut driver = Driver::open_native_test_window(session, (), events, proxy);
    let size = driver.session.windows[&PRIMARY].window.surface_size();
    driver.native_test_event(events, PRIMARY, WindowEvent::SurfaceResized(size));
    driver.native_test_event(events, PRIMARY, WindowEvent::SurfaceResized(size));
    assert!(log.lock().unwrap().events().is_empty());
    let before_acquires = driver.session.windows[&PRIMARY].gpu_acquires;
    driver
        .session
        .windows
        .get_mut(&PRIMARY)
        .unwrap()
        .next_acquire_override = Some(SurfaceAcquireOutcome::Outdated);
    driver
        .session
        .windows
        .get_mut(&PRIMARY)
        .unwrap()
        .pacing
        .reset();
    driver
        .session
        .surface_mut(SURFACE)
        .unwrap()
        .tree
        .request_anim_frame(root);

    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert_eq!(
        driver.session.windows[&PRIMARY].gpu_acquires,
        before_acquires + 1
    );
    assert!(
        log.lock().unwrap().events().is_empty(),
        "aborted GPU acquire must not emit Flush/Layout spans: {:?}",
        log.lock().unwrap().events()
    );
    assert!(driver.session.windows[&PRIMARY].frame.is_none());
    assert_eq!(
        driver
            .session
            .rendering
            .gpu
            .as_ref()
            .unwrap()
            .window_submissions(),
        0
    );
    assert!(
        driver
            .session
            .surface_mut(SURFACE)
            .unwrap()
            .tree
            .take_anim_frame_request()
    );

    driver
        .session
        .windows
        .get_mut(&PRIMARY)
        .unwrap()
        .pacing
        .reset();
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert!(driver.session.windows[&PRIMARY].frame.is_some());
    assert_eq!(
        driver
            .session
            .rendering
            .gpu
            .as_ref()
            .unwrap()
            .window_submissions(),
        1
    );
    let ui = driver.session.surface(SURFACE).unwrap();
    let expected = driver.session.windows[&PRIMARY].frame_input(ui, 0.0);
    assert_eq!(ui.tree.surface_mapping(root), expected.mapping());
    let recorded = log.lock().unwrap();
    let (pairs, remainder) = recorded.events().as_chunks::<2>();
    assert!(remainder.is_empty());
    let spans: Vec<_> = pairs
        .iter()
        .map(|pair| match pair {
            [Enter(start), Exit(end)] => {
                assert_eq!(start, end);
                *start
            }
            _ => panic!("unbalanced spans: {recorded:?}"),
        })
        .collect();
    assert_eq!(spans, [Flush, Prepare, Layout, Extract, Prepare, Record]);
}

#[cfg(all(feature = "backend-wgpu", feature = "external-driver"))]
pub(super) fn external_driver_captures_occluded_and_minimized_windows(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use crate::automation::{
        DriverCommand, DriverFrameFormat, DriverRequest, ExternalDriverExecutor,
    };
    use crate::session::{HostBackend, HostConfig, HostSession};
    use fret_render::Color;
    use winit::dpi::PhysicalSize;

    let mut ui = button();
    let text = ui
        .tree
        .spawn(NodeKind::Text("Offscreen".into()), NodeStyle::default());
    ui.tree.append_child(ui.root, text).unwrap();
    let config = HostConfig {
        backend: HostBackend::Wgpu,
        clear_color: Color::from_srgb8(19, 31, 47, 255),
        ..HostConfig::new("Fret offscreen capture regression", 160, 96)
    };
    let session = HostSession::new(config, ui);
    let mut host = Driver::open_native_test_window(session, (), events, proxy);
    let mut executor = ExternalDriverExecutor::default();
    let send = |host: &mut Driver<()>, executor: &mut ExternalDriverExecutor, command| {
        let response = executor.execute_live(host, events, DriverRequest::new(command));
        assert_eq!(response.error, None, "{response:?}");
        response.result.unwrap()
    };
    let denied = |denied| DriverCommand::SetInputDenied {
        window: PRIMARY.0,
        denied,
    };
    let activity = |host: &Driver<()>| host.session.surfaces[&SURFACE].0.tree.input_activity();
    send(&mut host, &mut executor, denied(true));
    let before_input = activity(&host);
    host.native_test_move(events, [5.0, 5.0]);
    host.native_test_button(events, ElementState::Pressed);
    host.native_test_button(events, ElementState::Released);
    assert_eq!(activity(&host), before_input);
    send(&mut host, &mut executor, denied(false));

    let window = host.session.windows.get_mut(&PRIMARY).unwrap();
    window.reveal();
    let acquires = window.gpu_acquires;
    host.native_test_event(events, PRIMARY, WindowEvent::Occluded(true));
    assert!(host.session.windows[&PRIMARY].occluded);
    let capture = || DriverCommand::CaptureFrame {
        surface: None,
        format: DriverFrameFormat::Rgba,
    };
    let first = send(&mut host, &mut executor, capture());
    assert!(first["work"]["atlas_uploads"].as_u64().unwrap() > 0);
    assert_eq!(host.session.windows[&PRIMARY].gpu_acquires, acquires);

    host.session.windows[&PRIMARY].window.set_minimized(true);
    host.native_test_event(
        events,
        PRIMARY,
        WindowEvent::SurfaceResized(PhysicalSize::new(0, 0)),
    );
    let second = send(&mut host, &mut executor, capture());
    for field in ["width", "height", "bytes", "clock_ns"] {
        assert_eq!(first[field], second[field]);
    }
    assert_eq!(second["work"]["atlas_uploads"], 0);
    let pixels = send(
        &mut host,
        &mut executor,
        DriverCommand::ReadFrame {
            frame_id: second["frame_id"].as_u64().unwrap(),
            offset: second["bytes"].as_u64().unwrap() as usize - 4,
        },
    );
    assert_eq!(pixels["data"], "131f2fff");
    assert_eq!(host.session.windows[&PRIMARY].gpu_acquires, acquires);
}
