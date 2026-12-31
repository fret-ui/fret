use fret_core::{InputDeviceId, InputEvent, UiTree};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, PointerSource, WindowEvent};
use winit::event_loop::ActiveEventLoop;

use super::Driver;
use super::helpers::{App, PRIMARY, button};
use crate::SurfaceId;
use crate::session::{HostApp, HostEventProxy, HostedSurface};

pub(super) fn wheel_batches_preserve_native_order(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use fret_core::ScrollPhase;
    use winit::event::{DeviceId, KeyEvent, MouseScrollDelta, ScrollSource, TouchPhase};
    use winit::keyboard::{Key, KeyCode, KeyLocation, ModifiersState, NamedKey};

    let session = Driver::<App>::native_test_session(button());
    let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_move(events, [20.0, 20.0]);
    driver.app.input.clear();
    let scale = f64::from(driver.session.windows[&PRIMARY].input_mapping().scale());
    let wheel = |device_id, source, phase| WindowEvent::MouseWheel {
        device_id,
        source,
        phase,
        delta: MouseScrollDelta::PixelDelta(PhysicalPosition::new(scale, -2.0 * scale)),
    };
    let finger = |phase| wheel(None, ScrollSource::Finger, phase);
    driver.native_test_event(events, PRIMARY, finger(TouchPhase::Started));
    for _ in 0..32 {
        driver.native_test_event(events, PRIMARY, finger(TouchPhase::Moved));
    }
    driver.native_test_event(events, PRIMARY, finger(TouchPhase::Ended));
    let pixel = |device| wheel(device, ScrollSource::Wheel, TouchPhase::Moved);
    for _ in 0..8 {
        driver.native_test_event(events, PRIMARY, pixel(None));
    }
    driver.native_test_button(events, ElementState::Pressed);
    assert!(
        matches!(
            driver.app.input.as_slice(),
            [
                (
                    _,
                    InputEvent::TrackpadScroll {
                        phase: ScrollPhase::Started,
                        ..
                    }
                ),
                (
                    _,
                    InputEvent::TrackpadScroll {
                        phase: ScrollPhase::Moved,
                        delta: [-32.0, 64.0],
                        ..
                    }
                ),
                (
                    _,
                    InputEvent::TrackpadScroll {
                        phase: ScrollPhase::Ended,
                        ..
                    }
                ),
                (
                    _,
                    InputEvent::Wheel {
                        delta: [-8.0, 16.0],
                        ..
                    }
                ),
                (_, InputEvent::PointerDown { .. }),
            ]
        ),
        "{:?}",
        driver.app.input
    );
    driver.native_test_button(events, ElementState::Released);
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::ModifiersChanged(ModifiersState::CONTROL.into()),
    );
    driver.app.input.clear();
    for _ in 0..2 {
        driver.native_test_event(events, PRIMARY, pixel(None));
    }
    assert_eq!(driver.app.input.len(), 2);
    assert!(
        driver.app.input.iter().all(
            |(_, event)| matches!(event, InputEvent::Wheel { modifiers, .. } if modifiers.ctrl)
        )
    );
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::ModifiersChanged(Default::default()),
    );
    driver.app.input.clear();
    driver.native_test_event(events, PRIMARY, pixel(None));
    driver.native_test_event(events, PRIMARY, pixel(Some(DeviceId::from_raw(7))));
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::ModifiersChanged(ModifiersState::SHIFT.into()),
    );
    driver.native_test_event(events, PRIMARY, pixel(Some(DeviceId::from_raw(7))));
    let key = Key::Named(NamedKey::ArrowDown);
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::KeyboardInput {
            device_id: None,
            is_synthetic: false,
            event: KeyEvent {
                physical_key: KeyCode::ArrowDown.into(),
                logical_key: key.clone(),
                key_without_modifiers: key,
                text: None,
                text_with_all_modifiers: None,
                location: KeyLocation::Standard,
                state: ElementState::Pressed,
                repeat: false,
            },
        },
    );
    assert!(
        matches!(driver.app.input.as_slice(), [
        (_, InputEvent::Wheel { modifiers: a, .. }),
        (_, InputEvent::Wheel { modifiers: b, .. }),
        (_, InputEvent::Wheel { modifiers: c, .. }),
        (_, InputEvent::KeyDown { .. }),
    ] if !a.shift && !b.shift && c.shift),
        "{:?}",
        driver.app.input
    );
}

pub(super) fn confined_scrub_delivers_only_the_captured_mouse_motion(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use crate::session::{ContinuousGrabMode, CursorGrab};
    use winit::event::{DeviceEvent, DeviceId};

    let session = Driver::<App>::native_test_session(button());
    let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_move(events, [20.0, 20.0]);
    driver.native_test_button(events, ElementState::Pressed);
    let press = driver
        .session
        .drag
        .native
        .primary_press(InputDeviceId::DEFAULT)
        .unwrap();
    let window = driver.session.windows.get_mut(&PRIMARY).unwrap();
    let origin = window.cursor.unwrap();
    assert_eq!(
        window.continuous_grab.begin(
            Some(origin.into()),
            window.coordinates.pixels.map(f64::from),
            |mode| mode == CursorGrab::Confine,
            |_| false,
        ),
        ContinuousGrabMode::Confined
    );
    driver
        .session
        .pointer_lock
        .adopt_scrub(PRIMARY, press.id, window.input_mapping());
    driver.app.input.clear();

    driver.native_test_move(events, [28.0, 20.0]);
    driver.route_device_event(
        events,
        None,
        DeviceEvent::PointerMotion { delta: (8.0, 0.0) },
    );
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::PointerMoved {
            device_id: Some(DeviceId::from_raw(7)),
            position: PhysicalPosition::new(origin.x + 80.0, origin.y),
            primary: true,
            source: PointerSource::Mouse,
        },
    );
    driver.native_test_move(events, [28.0, 20.0]);
    driver.native_test_move(events, [24.0, 20.0]);
    let deltas: Vec<_> = driver
        .app
        .input
        .iter()
        .filter_map(|(_, event)| {
            if let InputEvent::PointerMove { delta, .. } = event {
                Some(*delta)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(deltas, [[8.0, 0.0], [-4.0, 0.0]]);
    assert_eq!(
        driver.session.pointer_lock.scrub_press(PRIMARY),
        Some(press.id)
    );
    driver.native_test_button(events, ElementState::Released);
}

pub(super) fn raw_release_split_by_redraw_preserves_window_release_and_cancels_when_lost(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use winit::event::{DeviceEvent, DeviceId};
    use winit::event_loop::ControlFlow;

    const RAW_RELEASE_UI: &str = r#"@fret(1)
extern selected: String?
export component Main() {
    state clicks: Int = 0

    row(w: 400dp, h: 300dp, gap: 16dp, pad: 12dp) {
        select(key: "quality", w: 160dp, value <=> selected) {
            button(key: "trigger", a11y_label: "Quality", w: 160dp, h: 32dp) @wire(headless::Select::Trigger) as part trigger
            col(key: "popup") @wire(headless::Select::Content) as part content {
                text("Balanced", key: "balanced", item_key: "balanced", h: 24dp) @wire(headless::Select::Option) as part option
                text("High", key: "high", item_key: "high", h: 24dp) @wire(headless::Select::Option) as part option
            }
        }
        button(key: "outside_plus", a11y_label: "+", w: 80dp, h: 32dp) {
            on click => set clicks = clicks + 1
        }
    }
}
"#;
    let program = fret_data::parse_blueprint(RAW_RELEASE_UI).unwrap();
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let selected = store.path("selected");
    assert!(store.set(selected, fret_data::UiValue::Str("balanced".into())));
    let mut controls = fret_base::BaseRuntime::default();
    let mount = controls
        .mount(&mut tree, &mut store, program, "Main", Default::default())
        .unwrap();
    let root = mount.root();
    let clicks = mount.state_path(None, "clicks").unwrap();
    assert_eq!(store.get(clicks), Some(&fret_data::UiValue::I64(0)));
    let ui = HostedSurface::new(tree, store, controls, root);

    struct RawReleaseApp(fret_data::runtime::MountedBundle);
    impl HostApp for RawReleaseApp {
        fn frame_mounts(
            &mut self,
            _: SurfaceId,
        ) -> impl Iterator<Item = &mut fret_data::runtime::MountedBundle> {
            std::iter::once(&mut self.0)
        }
    }

    let mut driver = Driver::open_native_test_window(
        Driver::<RawReleaseApp>::native_test_session(ui),
        RawReleaseApp(mount),
        events,
        proxy,
    );
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);

    let center_of = |driver: &Driver<RawReleaseApp>, key: &str| {
        let ui = &driver.session.surfaces[&SurfaceId::ROOT].0;
        let node = ui.tree.find_by_key(ui.root, key).unwrap();
        let rect = ui.tree.visual_bounds(node).unwrap();
        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
    };

    // 1. Open the Quality select dropdown.
    let trigger_pos = center_of(&driver, "trigger");
    driver.native_test_move(events, trigger_pos);
    driver.native_test_button(events, ElementState::Pressed);
    driver.native_test_button(events, ElementState::Released);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert_eq!(
        driver.session.surfaces[&SurfaceId::ROOT]
            .0
            .tree
            .layers()
            .paint_order()
            .count(),
        1,
        "Select dropdown must be open"
    );

    // 2. Click outside `+`, splitting WM_INPUT (DeviceEvent::Button Released) and
    //    WM_LBUTTONUP (WindowEvent::PointerButton Released) across RedrawRequested + about_to_wait!
    let plus_pos = center_of(&driver, "outside_plus");
    driver.native_test_move(events, plus_pos);
    driver.native_test_button(events, ElementState::Pressed);
    let raw_button = if cfg!(target_os = "linux") { 1 } else { 0 };
    driver.route_device_event(
        events,
        Some(DeviceId::from_raw(42)),
        DeviceEvent::Button {
            button: raw_button,
            state: ElementState::Released,
        },
    );
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.about_to_wait(events);

    // Redraw interruption must request one immediate Poll pass instead of cancelling the press!
    assert_eq!(events.control_flow(), ControlFlow::Poll);
    assert!(
        driver
            .session
            .drag
            .native
            .primary_press(InputDeviceId::DEFAULT)
            .is_some(),
        "in-window primary press must survive RedrawRequested + about_to_wait"
    );

    // Next pump delivers WM_LBUTTONUP -> Select closes cleanly (first outside click swallowed)!
    driver.native_test_button(events, ElementState::Released);
    driver.about_to_wait(events);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);

    assert!(driver.pending_raw_releases.is_empty());
    let ui = &driver.session.surfaces[&SurfaceId::ROOT].0;
    assert_eq!(
        ui.store.get(clicks),
        Some(&fret_data::UiValue::I64(0)),
        "The first outside click must be swallowed"
    );
    assert_eq!(
        ui.tree.layers().paint_order().count(),
        0,
        "Select dropdown must close once WM_LBUTTONUP arrives"
    );

    // 2b. Second click on `+` (even split by WM_INPUT + RedrawRequested) activates the button!
    driver.native_test_button(events, ElementState::Pressed);
    driver.route_device_event(
        events,
        Some(DeviceId::from_raw(42)),
        DeviceEvent::Button {
            button: raw_button,
            state: ElementState::Released,
        },
    );
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.about_to_wait(events);
    assert_eq!(events.control_flow(), ControlFlow::Poll);
    driver.native_test_button(events, ElementState::Released);
    driver.about_to_wait(events);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert!(driver.pending_raw_releases.is_empty());
    let ui = &driver.session.surfaces[&SurfaceId::ROOT].0;
    assert_eq!(ui.store.get(clicks), Some(&fret_data::UiValue::I64(1)));

    // 3. Fast flick outside window: WM_INPUT arrives BEFORE PointerLeft (no WM_LBUTTONUP ever comes).
    //    Once PointerLeft sets cursor_outside, about_to_wait immediately reconciles and cancels (0 leak).
    driver.native_test_move(events, plus_pos);
    driver.native_test_button(events, ElementState::Pressed);
    driver.route_device_event(
        events,
        Some(DeviceId::from_raw(42)),
        DeviceEvent::Button {
            button: raw_button,
            state: ElementState::Released,
        },
    );
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.about_to_wait(events);
    assert!(
        driver
            .session
            .drag
            .native
            .primary_press(InputDeviceId::DEFAULT)
            .is_some()
    );
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::PointerLeft {
            device_id: None,
            position: None,
            primary: true,
            kind: PointerSource::Mouse.into(),
        },
    );
    driver.about_to_wait(events);
    assert!(
        driver
            .session
            .drag
            .native
            .primary_press(InputDeviceId::DEFAULT)
            .is_none(),
        "raw release must not leak once the cursor leaves the window"
    );
    assert!(driver.pending_raw_releases.is_empty());

    // 4. Even if neither WM_LBUTTONUP nor PointerLeft ever arrives, the bounded grace deadline cancels.
    driver.native_test_move(events, plus_pos);
    driver.native_test_button(events, ElementState::Pressed);
    driver.route_device_event(
        events,
        Some(DeviceId::from_raw(42)),
        DeviceEvent::Button {
            button: raw_button,
            state: ElementState::Released,
        },
    );
    driver.about_to_wait(events);
    assert_eq!(driver.pending_raw_releases.len(), 1);
    driver.pending_raw_releases[0].observed_at -= std::time::Duration::from_millis(32);
    driver.about_to_wait(events);
    assert!(
        driver
            .session
            .drag
            .native
            .primary_press(InputDeviceId::DEFAULT)
            .is_none(),
        "raw release must reconcile after bounded grace window even without PointerLeft"
    );
    assert!(driver.pending_raw_releases.is_empty());
}
