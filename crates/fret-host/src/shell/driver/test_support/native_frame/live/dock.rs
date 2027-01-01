use accesskit::{Action, ActionRequest};
use dockspace::{Axis, DockLayout, DockNode, ItemId, TabKey};
use fret_core::{
    InputDeviceId, InputEvent, KeyCode, Modifiers, PointerButton, PointerId, UiScalePolicy,
    behaviors::KeepLifecycle,
};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, PointerSource, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};

use super::super::helpers::SURFACE;
use super::Driver;
use super::helpers::{App, PRIMARY, SIBLING, UTILITY, button};
use super::modal::access_event;
use crate::SurfaceId;
use crate::session::{HostCommand, HostEventProxy, NativeKey, docking::DockChromeAction};

#[cfg(target_os = "windows")]
pub(super) fn decorated_window_dock_bounds_start_inside_the_outer_frame(
    events: &dyn ActiveEventLoop,
) {
    use crate::session::docking::native_dock::{client_bounds, outer_bounds};
    use winit::{dpi::PhysicalSize, window::WindowAttributes};

    let window = events
        .create_window(
            WindowAttributes::default()
                .with_visible(false)
                .with_decorations(true)
                .with_surface_size(PhysicalSize::new(320, 200)),
        )
        .unwrap();
    let client = client_bounds(window.as_ref()).unwrap();
    let outer = outer_bounds(window.as_ref()).unwrap();
    assert!(client.x() >= outer.x());
    assert!(
        client.y() > outer.y(),
        "the client origin must include the title bar"
    );
    let size = window.surface_size();
    assert_eq!(
        [client.width(), client.height()],
        [f64::from(size.width), f64::from(size.height)]
    );
}

fn access_request(driver: &Driver<App>, surface: SurfaceId, action: Action) -> ActionRequest {
    let ui = &driver.session.surfaces[&surface].0;
    let bridge = &driver.session.dock.as_ref().unwrap().a11y.panes[&surface].bridge;
    ActionRequest {
        action,
        target_tree: ui.tree_id,
        target_node: bridge.published_id(ui.root).unwrap(),
        data: None,
    }
}

fn access_chrome(driver: &mut Driver<App>, events: &dyn ActiveEventLoop, action: DockChromeAction) {
    let target_node = driver
        .session
        .dock
        .as_ref()
        .unwrap()
        .a11y
        .published_chrome_node(action)
        .expect("published dock action");
    access_event(
        driver,
        events,
        accesskit_xplat::WindowEvent::ActionRequested(ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node,
            data: None,
        }),
    );
}

fn press_native_key(
    driver: &mut Driver<App>,
    events: &dyn ActiveEventLoop,
    key: Key,
    modifiers: Modifiers,
) {
    driver.route_key(
        events,
        PRIMARY,
        NativeKey {
            key: &key,
            key_without_modifiers: None,
            physical_key: None,
            state: ElementState::Pressed,
            repeat: false,
            text: None,
            modifiers,
            right_alt: false,
            is_synthetic: false,
        },
    );
}

pub(super) fn dropped_dock_frame_keeps_pointer_and_accessibility_routes(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use accesskit_xplat::WindowEvent::{ActionRequested, InitialTreeRequested};

    let mut session = Driver::<App>::native_test_session(button());
    session.config.ui_scale_policy = UiScalePolicy::ContainAspect {
        reference: [640.0, 360.0],
    };
    assert!(session.add_tab(SIBLING, button(), KeepLifecycle::Keep));
    assert!(session.add_tab(UTILITY, button(), KeepLifecycle::Keep));
    let [document, sibling, utility] =
        [SURFACE, SIBLING, UTILITY].map(|surface| ItemId::try_new(surface.0).unwrap());
    session
        .set_dockspace(DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::tabs([document, sibling]), DockNode::pane(utility)],
            )
            .unwrap(),
        ))
        .unwrap();
    let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
    access_event(&mut driver, events, InitialTreeRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert_eq!(driver.app.presentations, 1);

    let dock = driver.session.dock.as_ref().unwrap();
    let pane = dock.placement(SURFACE).unwrap();
    let tabs_node = dock
        .presented
        .as_ref()
        .unwrap()
        .surface
        .layout()
        .all_tabs()
        .next()
        .unwrap()
        .node;
    let point = [pane.layout_bounds().x + 20.0, pane.layout_bounds().y + 20.0];
    let mapping = driver.session.windows[&PRIMARY].input_mapping();
    assert!(mapping.physical_content_rect().y > 0.0);
    let old_click = access_request(&driver, SURFACE, Action::Click);
    let old_focus = access_request(&driver, SURFACE, Action::Focus);
    let utility_click = access_request(&driver, UTILITY, Action::Click);
    let utility_focus = access_request(&driver, UTILITY, Action::Focus);
    let unpublished_sibling_click = ActionRequest {
        target_tree: driver.session.surfaces[&SIBLING].0.tree_id,
        ..old_click.clone()
    };

    driver.native_test_command(events, HostCommand::Show(SIBLING));
    driver.native_test_command(
        events,
        HostCommand::Zoom {
            window: PRIMARY,
            factor: 0.75,
        },
    );
    assert_eq!(
        driver.drop_native_dock_candidate(events),
        [SIBLING, UTILITY]
    );
    assert_eq!(driver.app.presentations, 1);
    assert_eq!(driver.session.windows[&PRIMARY].input_mapping(), mapping);
    access_chrome(
        &mut driver,
        events,
        DockChromeAction::ActivateTab {
            tabs_node,
            key: TabKey::Item(document),
        },
    );
    assert_eq!(
        driver.session.dock.as_ref().unwrap().pending_focus,
        Some(sibling)
    );
    let [x, y] = mapping.physical_point(point);
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::PointerMoved {
            device_id: None,
            position: PhysicalPosition::new(f64::from(x), f64::from(y)),
            primary: true,
            source: PointerSource::Mouse,
        },
    );
    driver.native_test_button(events, ElementState::Pressed);
    driver.native_test_button(events, ElementState::Released);
    let [(surface, [x, y])] = driver.app.presses.as_slice() else {
        panic!("expected a single pane press: {:?}", driver.app.presses);
    };
    assert_eq!(*surface, SURFACE);
    assert!(
        (x - 20.0).abs() < 0.001 && (y - 20.0).abs() < 0.001,
        "{x}, {y}"
    );
    assert_eq!(driver.app.clicks, [SURFACE]);

    access_event(&mut driver, events, ActionRequested(old_click.clone()));
    access_event(&mut driver, events, ActionRequested(utility_click));
    access_event(
        &mut driver,
        events,
        ActionRequested(unpublished_sibling_click),
    );
    assert_eq!(driver.app.clicks, [SURFACE, SURFACE, UTILITY]);

    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert_eq!(driver.app.presentations, 2);
    assert_ne!(driver.session.windows[&PRIMARY].input_mapping(), mapping);
    let sibling_click = access_request(&driver, SIBLING, Action::Click);
    let sibling_focus = access_request(&driver, SIBLING, Action::Focus);
    access_event(&mut driver, events, ActionRequested(sibling_click));
    access_event(&mut driver, events, ActionRequested(utility_focus));
    assert_eq!(driver.session.windows[&PRIMARY].active, Some(UTILITY));
    access_event(&mut driver, events, ActionRequested(old_focus));
    access_event(&mut driver, events, ActionRequested(old_click));
    assert_eq!(driver.session.windows[&PRIMARY].active, Some(UTILITY));
    assert_eq!(driver.app.clicks, [SURFACE, SURFACE, UTILITY, SIBLING]);
    access_event(&mut driver, events, ActionRequested(sibling_focus));
    assert_eq!(driver.session.windows[&PRIMARY].active, Some(SIBLING));
}

pub(super) fn dock_tab_activation_routes_keys_to_the_last_presented_pane(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    #[derive(Clone, Copy, Debug)]
    enum Activation {
        Accessibility,
        Overflow,
        CtrlTab,
    }

    for activation in [
        Activation::Accessibility,
        Activation::Overflow,
        Activation::CtrlTab,
    ] {
        let mut session = Driver::<App>::native_test_session(button());
        assert!(session.add_tab(SIBLING, button(), KeepLifecycle::Keep));
        let [visible, hidden] =
            [SURFACE, SIBLING].map(|surface| ItemId::try_new(surface.0).unwrap());
        session
            .set_dockspace(DockLayout::single(DockNode::tabs([visible, hidden])))
            .unwrap();
        let dock = session.dock.as_mut().unwrap();
        dock.chrome.strip_config.min_tab_width = 600.0;
        dock.chrome.strip_config.max_tab_width = 600.0;
        let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
        access_event(
            &mut driver,
            events,
            accesskit_xplat::WindowEvent::InitialTreeRequested,
        );
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
        let dock = driver.session.dock.as_ref().unwrap();
        assert!(dock.placement(SURFACE).is_some());
        assert!(dock.placement(SIBLING).is_none());
        let tabs_node = dock
            .presented
            .as_ref()
            .unwrap()
            .surface
            .layout()
            .all_tabs()
            .next()
            .unwrap()
            .node;
        match activation {
            Activation::Accessibility => access_chrome(
                &mut driver,
                events,
                DockChromeAction::ActivateTab {
                    tabs_node,
                    key: TabKey::Item(hidden),
                },
            ),
            Activation::Overflow => {
                access_chrome(
                    &mut driver,
                    events,
                    DockChromeAction::ToggleOverflow { tabs_node },
                );
                driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
                press_native_key(
                    &mut driver,
                    events,
                    Key::Named(NamedKey::ArrowDown),
                    Modifiers::default(),
                );
                press_native_key(
                    &mut driver,
                    events,
                    Key::Named(NamedKey::Enter),
                    Modifiers::default(),
                );
            }
            Activation::CtrlTab => press_native_key(
                &mut driver,
                events,
                Key::Named(NamedKey::Tab),
                Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            ),
        }
        assert_eq!(
            driver.session.dock.as_ref().unwrap().pending_focus,
            Some(hidden),
            "{activation:?}"
        );
        let check_key = |driver: &mut Driver<App>, expected| {
            assert_eq!(
                driver.session.windows[&PRIMARY].active,
                Some(expected),
                "{activation:?}"
            );
            driver.app.input.clear();
            press_native_key(
                driver,
                events,
                Key::Character("x".into()),
                Modifiers::default(),
            );
            assert!(
                matches!(driver.app.input.as_slice(), [(surface, InputEvent::KeyDown { stroke, .. })]
                if *surface == expected && matches!(&stroke.key, KeyCode::Character(text) if text == "x")),
                "{activation:?}: {:?}",
                driver.app.input
            );
        };
        check_key(&mut driver, SURFACE);
        assert_eq!(driver.drop_native_dock_candidate(events), [SIBLING]);
        check_key(&mut driver, SURFACE);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        check_key(&mut driver, SIBLING);
    }
}

pub(super) fn docked_middle_drag_keeps_its_pane_through_an_interleaved_primary_click(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    let mut session = Driver::<App>::native_test_session(button());
    assert!(session.add_tab(SIBLING, button(), KeepLifecycle::Keep));
    let layout = DockNode::equal_split(
        Axis::Horizontal,
        [SURFACE, SIBLING].map(|surface| DockNode::pane(ItemId::try_new(surface.0).unwrap())),
    )
    .unwrap();
    session.set_dockspace(DockLayout::single(layout)).unwrap();
    let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    let dock = driver.session.dock.as_ref().unwrap();
    let [origin, adjacent] =
        [SURFACE, SIBLING].map(|surface| dock.placement(surface).unwrap().layout_bounds());
    let start = [origin.x + 20.0, origin.y + 20.0];
    let splitter = [(origin.x + origin.width).midpoint(adjacent.x), start[1]];
    let end = [adjacent.x + 20.0, adjacent.y + 20.0];
    let contact = (InputDeviceId::DEFAULT, PointerId::Mouse);

    driver.native_test_move(events, start);
    driver.native_test_mouse_button(events, MouseButton::Middle, ElementState::Pressed);
    driver.native_test_move(events, splitter);
    driver.native_test_button(events, ElementState::Pressed);
    driver.native_test_button(events, ElementState::Released);
    let capture = &driver.session.dock.as_ref().unwrap().captures[&contact];
    assert_eq!(
        capture.pane.placement().item(),
        ItemId::try_new(SURFACE.0).unwrap()
    );
    assert!(capture.owns(PointerButton::Middle));
    assert!(!capture.owns(PointerButton::Primary));

    driver.app.input.clear();
    driver.native_test_move(events, end);
    driver.native_test_mouse_button(events, MouseButton::Middle, ElementState::Released);
    assert!(
        matches!(
            driver.app.input.as_slice(),
            [
                (SURFACE, InputEvent::PointerMove { .. }),
                (SURFACE, InputEvent::PointerUp { button: PointerButton::Middle, point, .. }),
                (SURFACE, InputEvent::PointerLeave { .. }),
                (SIBLING, InputEvent::PointerMove { delta, .. }),
            ] if point[0] > origin.width && *delta == [0.0; 2]
        ),
        "{:?}",
        driver.app.input
    );
    assert!(
        !driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .captures
            .contains_key(&contact)
    );
    driver.app.input.clear();
    driver.native_test_move(events, [end[0] + 1.0, end[1]]);
    assert!(driver.app.input.iter().any(|(surface, event)| {
        *surface == SIBLING && matches!(event, InputEvent::PointerMove { .. })
    }));
}

pub(super) fn window_chrome_routes_input(events: &dyn ActiveEventLoop, proxy: &HostEventProxy) {
    use crate::WindowChromeSlots;
    use winit::event::{MouseScrollDelta, ScrollSource, TouchPhase};

    let mut session = Driver::<App>::native_test_session(button());
    for id in [SIBLING, UTILITY] {
        assert!(session.add_tab(id, button(), KeepLifecycle::Keep));
    }
    session
        .set_dockspace(DockLayout::single(DockNode::tabs([ItemId::try_new(
            SURFACE.0,
        )
        .unwrap()])))
        .unwrap();
    session
        .set_window_chrome_slots(
            WindowChromeSlots::default()
                .with_top(SIBLING, 48.)
                .with_bottom(UTILITY, 36.),
        )
        .unwrap();
    let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
    access_event(
        &mut driver,
        events,
        accesskit_xplat::WindowEvent::InitialTreeRequested,
    );
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    let document = driver.session.active_document_context().unwrap();
    assert_eq!(document.surface, SURFACE);
    for id in [SIBLING, SURFACE, UTILITY] {
        let dock = driver.session.dock.as_ref().unwrap();
        let rect = dock.placement(id).unwrap().layout_bounds();
        let local = [16., 12.];
        driver.app.input.clear();
        driver.native_test_move(events, [rect.x + local[0], rect.y + local[1]]);
        assert!(driver.app.input.iter().any(|(target, event)| *target == id
            && matches!(event, InputEvent::PointerMove { point, .. } if *point == local)));
        driver.native_test_event(
            events,
            PRIMARY,
            WindowEvent::MouseWheel {
                device_id: None,
                delta: MouseScrollDelta::LineDelta(0., -1.),
                phase: TouchPhase::Moved,
                source: ScrollSource::Wheel,
            },
        );
        assert!(driver.app.input.iter().any(|(target, event)| *target == id
            && matches!(event, InputEvent::Wheel { point, .. } if *point == local)));
        driver.native_test_button(events, ElementState::Pressed);
        driver.native_test_button(events, ElementState::Released);
        assert_eq!(driver.app.presses.last(), Some(&(id, local)));
        assert_eq!(driver.app.clicks.last(), Some(&id));
        assert_eq!(driver.session.windows[&PRIMARY].active, Some(id));
        press_native_key(
            &mut driver,
            events,
            Key::Character("x".into()),
            Modifiers::default(),
        );
        assert!(driver.app.input.iter().any(|(target, event)| *target == id
            && matches!(event, InputEvent::KeyDown { stroke, .. } if matches!(&stroke.key, KeyCode::Character(key) if key == "x"))));
    }
    assert_eq!(driver.session.active_document_context(), Some(document));
    driver.native_test_move(events, [16., 12.]);
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::MouseWheel {
            device_id: None,
            delta: MouseScrollDelta::PixelDelta(PhysicalPosition::new(0., -2.)),
            phase: TouchPhase::Started,
            source: ScrollSource::Finger,
        },
    );
    driver.native_test_button(events, ElementState::Pressed);
    driver.native_test_command(
        events,
        HostCommand::SetWindowChromeSlots(
            WindowChromeSlots::default()
                .with_top(SIBLING, 0.)
                .with_bottom(UTILITY, 36.),
        ),
    );
    driver.app.input.clear();
    assert_eq!(driver.drop_native_dock_candidate(events), [SURFACE]);
    assert!(
        driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .placement(SIBLING)
            .is_some()
    );
    assert!(!driver.session.dock.as_ref().unwrap().captures.is_empty());
    assert!(
        !driver
            .app
            .input
            .iter()
            .any(|(_, e)| matches!(e, InputEvent::PointerCancel { .. }))
    );
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert!(
        driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .placement(SIBLING)
            .is_none()
    );
    assert!(driver.session.dock.as_ref().unwrap().captures.is_empty());
    assert!(
        driver
            .app
            .input
            .iter()
            .any(|(id, e)| *id == SIBLING && matches!(e, InputEvent::PointerCancel { .. }))
    );
    assert!(
        driver
            .app
            .input
            .iter()
            .any(|(id, e)| *id == SIBLING && matches!(e, InputEvent::PointerLeave { .. }))
    );
    assert!(driver.app.input.iter().any(|(id, e)| *id == SIBLING
        && matches!(
            e,
            InputEvent::TrackpadScroll {
                phase: fret_core::input::ScrollPhase::Cancelled,
                ..
            }
        )));
    driver.native_test_button(events, ElementState::Released);

    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation};
    let ui = driver.session.surface_mut(UTILITY).unwrap();
    let panel = ui.tree.spawn(fret_core::NodeKind::Box, Default::default());
    ui.tree
        .open_presentation(OpenPresentation::surface(
            ui.root,
            Layer::new(panel, LayerKind::Modal),
        ))
        .unwrap();
    assert_eq!(driver.session.dock_modal_pane(), Some(UTILITY));
    driver.native_test_command(
        events,
        HostCommand::SetWindowChromeSlots(WindowChromeSlots::default()),
    );
    assert_eq!(driver.drop_native_dock_candidate(events), [SURFACE]);
    assert_eq!(driver.session.dock_modal_pane(), Some(UTILITY));
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert_eq!(driver.session.windows[&PRIMARY].active, Some(SURFACE));
    assert_eq!(driver.session.dock_modal_pane(), None);
    for retire_source in [true, false] {
        chrome_drag_retirement(events, proxy, retire_source);
    }
}

fn chrome_drag_retirement(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
    retire_source: bool,
) {
    use crate::WindowChromeSlots;
    use fret_core::input::{DragKindId, DragPayload, DropTarget, DropZone, PointerPhase};
    let mut session = Driver::<App>::native_test_session(button());
    let mut source = button();
    let mut target = button();
    let kind = DragKindId(7);
    source
        .tree
        .set_drag_source(source.root, Some(DragPayload::new(kind, 42)));
    target
        .tree
        .set_drop_target(target.root, Some(DropTarget::new(kind)));
    assert!(session.add_tab(SIBLING, source, KeepLifecycle::Keep));
    assert!(session.add_tab(UTILITY, target, KeepLifecycle::Keep));
    session
        .set_dockspace(DockLayout::single(DockNode::tabs([ItemId::try_new(
            SURFACE.0,
        )
        .unwrap()])))
        .unwrap();
    let top = WindowChromeSlots::default().with_top(SIBLING, 48.);
    let bottom = WindowChromeSlots::default().with_bottom(UTILITY, 36.);
    session
        .set_window_chrome_slots(top.with_bottom(UTILITY, 36.))
        .unwrap();
    let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    driver.native_test_move(events, [5., 16.]);
    driver.native_test_button(events, ElementState::Pressed);
    driver.native_test_move(events, [30., 16.]);
    assert!(driver.session.drag.attached_at(PRIMARY, SIBLING));
    let y = driver
        .session
        .dock
        .as_ref()
        .unwrap()
        .placement(UTILITY)
        .unwrap()
        .layout_bounds()
        .y;
    let [x, y] = driver.session.windows[&PRIMARY]
        .input_mapping()
        .physical_point([20., y + 12.]);
    driver.route_transfer(
        events,
        PointerPhase::Move([20., 0.]),
        Some((PRIMARY, PhysicalPosition::new(x.into(), y.into()))),
    );
    assert!(driver.session.drag.attached_at(PRIMARY, UTILITY));
    let ui = driver
        .session
        .surface_mut(if retire_source { SIBLING } else { UTILITY })
        .unwrap();
    let receipt = ui
        .tree
        .capture_drop_destination(ui.root, ui.root, DropZone::Inside)
        .unwrap();
    driver.native_test_command(
        events,
        HostCommand::SetWindowChromeSlots(if retire_source { bottom } else { top }),
    );
    assert!(receipt.is_live());
    assert!(driver.session.drag.attached_at(PRIMARY, UTILITY));
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    assert!(driver.session.drag.is_empty());
    assert!(!receipt.is_live());
    assert!(
        driver.session.surfaces[&UTILITY]
            .0
            .tree
            .drag_session()
            .is_none()
    );
}
