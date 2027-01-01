use accesskit::{Action, ActionRequest};
use dockspace::{Axis, DockLayout, DockNode, ItemId};
use fret_core::layout::Length;
use fret_core::{
    InputEvent, Modifiers, NodeId, NodeKind, NodeStyle, PointerId, UiTree, behaviors::KeepLifecycle,
};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ButtonSource, ElementState, FingerId, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};

use super::super::helpers::SURFACE;
use super::Driver;
use super::helpers::{App, CLICK, PRIMARY, SIBLING, UTILITY, button};
use crate::session::{HostCommand, HostEvent, HostEventProxy, HostedSurface, NativeKey};
use crate::{HostWindowId, SurfaceId};

pub(super) fn window_modal_cancels_background_key_chord(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use fret_core::behaviors::{Layer, LayerKind};
    use fret_core::{ActionId, KeyBinding, KeyChord, KeyCode, KeyStroke};

    let stroke = |key| KeyStroke::logical(KeyCode::Function(key), Modifiers::default());
    let prefix = stroke(2);
    let mut ui = button();
    ui.tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::single(prefix.clone()),
        ActionId(1),
    ));
    ui.tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::new([prefix.clone().into(), stroke(3).into()]).unwrap(),
        ActionId(2),
    ));
    let mut session = Driver::<App>::native_test_session(ui);
    assert!(session.add_tab(UTILITY, button(), KeepLifecycle::Keep));
    let config = session.config.clone();
    let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    driver.native_test_command(
        events,
        HostCommand::OpenWindow {
            surface: UTILITY,
            config,
        },
    );
    let secondary = driver.session.window_for_surface(UTILITY).unwrap();
    driver.native_test_event(events, secondary, WindowEvent::RedrawRequested);
    assert!(
        driver
            .dispatch(
                events,
                PRIMARY,
                InputEvent::KeyDown {
                    stroke: prefix,
                    repeat: false
                }
            )
            .consumed
    );
    assert!(
        driver.session.surfaces[&SURFACE]
            .0
            .tree
            .pending_key_chord()
            .is_some()
    );
    let utility = driver.session.surface_mut(UTILITY).unwrap();
    let modal = utility.tree.spawn(NodeKind::Box, NodeStyle::default());
    utility
        .tree
        .open_presentation(fret_core::behaviors::OpenPresentation::surface(
            utility.root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();

    // Update routing before the background window receives its native blur.
    assert_eq!(driver.session.modal_input_lock().unwrap().window, secondary);
    let background = &driver.session.surfaces[&SURFACE].0;
    assert!(background.tree.window_has_focus(background.root));
    assert!(background.tree.pending_key_chord().is_none());
    assert!(
        driver
            .session
            .surface_mut(UTILITY)
            .unwrap()
            .tree
            .close_layer(modal)
    );
    assert!(driver.session.modal_input_lock().is_none());
    driver.advance_window_shortcut_clock(
        events,
        PRIMARY,
        std::time::Instant::now() + std::time::Duration::from_secs(2),
    );
    assert!(
        driver.session.surfaces[&SURFACE]
            .0
            .tree
            .pending_actions()
            .is_empty()
    );
}

pub(super) fn modal_sibling_retires_captured_touch_before_deferred_blur(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use fret_core::behaviors::{Layer, LayerKind};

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
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));

    let pane_point = |surface| {
        let pane = driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .placement(surface)
            .unwrap();
        let [x, y] = driver.session.windows[&PRIMARY]
            .input_mapping()
            .physical_point([pane.layout_bounds().x + 20.0, pane.layout_bounds().y + 20.0]);
        PhysicalPosition::new(f64::from(x), f64::from(y))
    };
    let [origin, sibling] = [SURFACE, SIBLING].map(pane_point);
    let touch = |state, position| WindowEvent::PointerButton {
        device_id: None,
        state,
        position,
        primary: true,
        button: ButtonSource::Touch {
            finger_id: FingerId::from_raw(7),
            force: None,
        },
        is_macos_activation_click: false,
    };
    let device = driver.session.drag.native.device(None);
    driver.native_test_event(events, PRIMARY, touch(ElementState::Pressed, origin));
    let ui = &driver.session.surfaces[&SURFACE].0;
    let &[pointer] = ui.active_touches.as_slice() else {
        panic!("expected one active native touch");
    };
    assert!(matches!(pointer, PointerId::Touch(_)));
    assert!(
        ui.tree
            .pointer_capture_for_device(device, pointer)
            .is_some()
    );
    assert!(ui.tree.window_has_focus(ui.root));

    driver.change_dock_focus(events, Some(SIBLING));
    let ui = &driver.session.surfaces[&SURFACE].0;
    assert!(
        ui.tree.window_has_focus(ui.root),
        "blur should wait for touch end"
    );
    let ui = &mut driver.session.surfaces.get_mut(&SIBLING).unwrap().0;
    let panel = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
    ui.tree
        .open_presentation(fret_core::behaviors::OpenPresentation::surface(
            ui.root,
            Layer::new(panel, LayerKind::Modal),
        ))
        .unwrap();

    driver.app.input.clear();
    driver.native_test_event(events, PRIMARY, touch(ElementState::Released, sibling));
    assert!(matches!(driver.app.input.as_slice(), [
        (SURFACE, InputEvent::PointerCancel { id }),
        (SURFACE, InputEvent::WindowFocus(false)),
    ] if *id == pointer));
    let ui = &driver.session.surfaces[&SURFACE].0;
    assert!(ui.active_touches.is_empty());
    assert!(
        ui.tree
            .pointer_capture_for_device(device, pointer)
            .is_none()
    );
    assert!(!ui.tree.window_has_focus(ui.root));
    assert!(
        driver.session.surfaces[&SIBLING]
            .0
            .active_touches
            .is_empty()
    );
    assert!(
        !driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .captures
            .contains_key(&(device, pointer))
    );
    assert!(driver.app.clicks.is_empty());
}

pub(super) fn failed_publish_releases_captured_touch_and_blurs_the_inactive_pane(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use crate::session::{HostApp, UiSurfaceRuntime};
    use fret_core::{KeyCode, KeyStroke, PseudoState};
    use fret_data::{BlueprintError, DataStore, parse_blueprint, runtime::MountedBundle};

    struct App {
        mount: MountedBundle,
        fail_next: bool,
        failures: usize,
        intercepted_releases: usize,
        presses: usize,
    }
    impl HostApp for App {
        fn flush_surface_mounts(
            &mut self,
            surface: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            if surface != SURFACE {
                return runtime.flush(std::iter::empty());
            }
            if std::mem::take(&mut self.fail_next) {
                return Err(BlueprintError::new(
                    Default::default(),
                    "injected publication failure",
                ));
            }
            runtime.flush(std::iter::once(&mut self.mount))
        }
        fn intercept_input(
            &mut self,
            surface: SurfaceId,
            _: &mut HostedSurface,
            event: &InputEvent,
        ) -> bool {
            if surface == SURFACE
                && matches!(
                    event,
                    InputEvent::PointerCancel { .. } | InputEvent::PointerUp { .. }
                )
            {
                self.intercepted_releases += 1;
            }
            false
        }
        fn unhandled_action(&mut self, surface: SurfaceId, action: fret_core::UiAction) {
            self.presses += usize::from(
                surface == SURFACE && matches!(action, fret_core::UiAction::Trigger { .. }),
            );
        }
        fn on_error(&mut self, _: HostWindowId, _: &str) {
            self.failures += 1;
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let gate = store.path("label");
    assert!(store.set(gate, "Ready".into()));
    let mut controls = fret_base::BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"@fret(1)
extern readonly label: String
action pressed()
export component Main() {
    col {
        input_capture {
            button(key: "trigger", w: 100px, h: 32px) @wire(headless::InputCapture::Trigger) as part trigger
        }
        hold_button(hold_ms: 100) {
            on press => emit pressed()
            text(label, key: "hold", w: 100px, h: 24px) @wire(headless::HoldButton::Trigger) as part trigger
        }
    }
}
"#,
            )
            .unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let trigger = tree.find_by_key(root, "trigger").unwrap();
    let hold = tree.find_by_key(root, "hold").unwrap();
    let mut session =
        Driver::<App>::native_test_session(HostedSurface::new(tree, store, controls, root));
    assert!(session.add_tab(SIBLING, button(), KeepLifecycle::Keep));
    let layout = DockNode::equal_split(
        Axis::Horizontal,
        [SURFACE, SIBLING].map(|surface| DockNode::pane(ItemId::try_new(surface.0).unwrap())),
    )
    .unwrap();
    session.set_dockspace(DockLayout::single(layout)).unwrap();
    let mut driver = Driver::open_native_test_window(
        session,
        App {
            mount,
            fail_next: false,
            failures: 0,
            intercepted_releases: 0,
            presses: 0,
        },
        events,
        proxy,
    );
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    let ui = driver.session.surface_mut(SURFACE).unwrap();
    assert!(ui.tree.set_focus_in(root, trigger) || ui.tree.focused() == Some(trigger));
    assert!(
        driver
            .dispatch(
                events,
                PRIMARY,
                InputEvent::Confirm {
                    device: fret_core::ActiveInputDevice::Gamepad,
                    seat: fret_core::SeatId::PRIMARY,
                }
            )
            .consumed
    );

    let pane = driver
        .session
        .dock
        .as_ref()
        .unwrap()
        .placement(SURFACE)
        .unwrap();
    let [x, y] = driver.session.windows[&PRIMARY]
        .input_mapping()
        .physical_point([pane.layout_bounds().x + 20.0, pane.layout_bounds().y + 80.0]);
    let touch = |state| WindowEvent::PointerButton {
        device_id: None,
        state,
        position: PhysicalPosition::new(f64::from(x), f64::from(y)),
        primary: true,
        button: ButtonSource::Touch {
            finger_id: FingerId::from_raw(8),
            force: None,
        },
        is_macos_activation_click: false,
    };
    let device = driver.session.drag.native.device(None);
    driver.native_test_event(events, PRIMARY, touch(ElementState::Pressed));
    let ui = &driver.session.surfaces[&SURFACE].0;
    let &[pointer] = ui.active_touches.as_slice() else {
        panic!("expected one active native contact")
    };
    assert!(
        ui.tree
            .pointer_capture_for_device(device, pointer)
            .is_none()
    );
    let ui = driver.session.surface_mut(SURFACE).unwrap();
    assert!(ui.tree.set_focus_in(root, hold));
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    assert!(
        driver
            .dispatch(
                events,
                PRIMARY,
                InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false
                }
            )
            .consumed
    );
    assert!(
        driver.session.surfaces[&SURFACE]
            .0
            .tree
            .pseudo_state(hold)
            .contains(PseudoState::ACTIVE)
    );
    driver.change_dock_focus(events, Some(SIBLING));
    driver.dispatch(events, PRIMARY, InputEvent::KeyUp { stroke });
    let ui = driver.session.surface_mut(SURFACE).unwrap();
    assert!(ui.tree.window_has_focus(root));
    assert_eq!(ui.active_touches, [pointer]);
    for _ in 0..3 {
        let epoch = ui.controls.frame_counter() + 1;
        ui.controls.advance(
            &mut ui.tree,
            &mut ui.store,
            epoch,
            std::time::Duration::from_millis(50),
        );
    }
    assert!(!ui.tree.pseudo_state(hold).contains(PseudoState::ACTIVE));
    assert!(ui.tree.pending_actions().is_empty());
    assert!(ui.store.set(gate, "Pending publication".into()));
    assert!(ui.store.has_pending_publication(&ui.tree));
    driver.app.fail_next = true;

    driver.native_test_event(events, PRIMARY, touch(ElementState::Released));
    let ui = &driver.session.surfaces[&SURFACE].0;
    assert_eq!(driver.app.failures, 1);
    assert_eq!(driver.app.presses, 0);
    assert_eq!(driver.app.intercepted_releases, 0);
    assert!(ui.active_touches.is_empty());
    assert!(
        ui.tree
            .pointer_capture_for_device(device, pointer)
            .is_none()
    );
    assert!(!ui.tree.window_has_focus(root));
    assert!(
        !driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .captures
            .contains_key(&(device, pointer))
    );
}

pub(super) fn access_event(
    driver: &mut Driver<App>,
    events: &dyn ActiveEventLoop,
    event: accesskit_xplat::WindowEvent,
) {
    driver.handle_host_event(
        events,
        HostEvent::Accessibility {
            window_id: driver.session.windows[&PRIMARY].window.id(),
            event,
        },
    );
}

pub(super) fn nested_native_modal_owns_the_window_family(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use crate::session::{NativePopup, NativePopupPolicy, window::publish_accessibility};
    use accesskit_xplat::WindowEvent::ActionRequested;
    use fret_core::behaviors::{Layer, LayerKind, Placement};
    use fret_core::semantics::{SemanticsNode, SemanticsRole};
    use std::time::Instant;

    let mut session = Driver::<App>::native_test_session(button());
    for surface in [SIBLING, UTILITY] {
        assert!(session.add_tab(surface, button(), KeepLifecycle::Keep));
    }
    let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);

    let open_modal = |driver: &mut Driver<App>, window, surface| {
        let ui = driver.session.surface_mut(surface).unwrap();
        let modal = ui.tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(80.0);
                style.height = Length::Px(48.0);
                style.focus_mode = fret_core::FocusMode::All;
            }),
        );
        ui.tree.set_click_action(modal, Some(CLICK));
        let mut semantics = SemanticsNode::default();
        semantics.role = SemanticsRole::Button;
        ui.tree
            .node_mut(modal)
            .unwrap()
            .set_semantics(Some(semantics))
            .unwrap();
        ui.tree
            .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                ui.root,
                Layer::new(modal, LayerKind::Modal),
            ))
            .unwrap();
        driver.native_test_event(events, window, WindowEvent::RedrawRequested);
        modal
    };
    let open_popup = |driver: &mut Driver<App>, owner, owner_surface, surface, anchor| {
        let fallback_root = driver
            .session
            .surface_mut(owner_surface)
            .unwrap()
            .tree
            .spawn(NodeKind::Box, NodeStyle::default());
        driver.native_test_command(
            events,
            HostCommand::OpenPopupWithPolicy {
                popup: NativePopup {
                    owner,
                    surface,
                    anchor,
                    placement: Placement::default(),
                    working_area: None,
                    fallback_root,
                },
                policy: NativePopupPolicy::NonActivating,
            },
        );
        let window = driver.session.window_for_surface(surface).unwrap();
        assert_ne!(window, owner);
        driver.native_test_event(events, window, WindowEvent::RedrawRequested);
        window
    };

    let outer = open_modal(&mut driver, PRIMARY, SURFACE);
    let relay = open_popup(&mut driver, PRIMARY, SURFACE, SIBLING, outer);
    let relay_root = driver.session.surfaces[&SIBLING].0.root;
    let inner = open_popup(&mut driver, relay, SIBLING, UTILITY, relay_root);
    let nested = open_modal(&mut driver, inner, UTILITY);

    let access = |driver: &mut Driver<App>, window, surface, node| {
        let host = &mut driver.session;
        let native = host.windows.get_mut(&window).unwrap();
        let target = &mut host.surfaces.get_mut(&surface).unwrap().0;
        native.set_accessibility_active(true);
        publish_accessibility(
            &mut native.a11y,
            Some((surface, target)),
            native.coordinates,
            (&mut host.text, &mut driver.app),
            &mut None,
            Instant::now(),
            |update| {
                let _ = update();
            },
        );
        let window_id = native.window.id();
        let target_tree = target.tree_id;
        let target_node = native.a11y.published_id(node).unwrap();
        driver.handle_host_event(
            events,
            HostEvent::Accessibility {
                window_id,
                event: ActionRequested(ActionRequest {
                    action: Action::Click,
                    target_tree,
                    target_node,
                    data: None,
                }),
            },
        );
    };
    let input = |driver: &mut Driver<App>, window| {
        driver.dispatch(
            events,
            window,
            InputEvent::PointerMove {
                id: PointerId::Mouse,
                point: [20.0; 2],
                delta: [1.0; 2],
            },
        );
        driver.route_key(
            events,
            window,
            NativeKey {
                key: &Key::Named(NamedKey::ArrowRight),
                key_without_modifiers: None,
                physical_key: None,
                state: ElementState::Pressed,
                repeat: false,
                text: None,
                modifiers: Modifiers::default(),
                right_alt: false,
                is_synthetic: false,
            },
        );
        driver.dispatch(
            events,
            window,
            InputEvent::ExternalFileDrop {
                paths: vec![std::path::PathBuf::from("notes.fret")],
                point: [20.0; 2],
            },
        );
    };

    driver.app.input.clear();
    input(&mut driver, PRIMARY);
    input(&mut driver, relay);
    assert!(driver.app.input.is_empty());
    input(&mut driver, inner);
    assert!(matches!(
        driver.app.input.as_slice(),
        [
            (UTILITY, InputEvent::PointerMove { .. }),
            (UTILITY, InputEvent::KeyDown { .. }),
            (UTILITY, InputEvent::ExternalFileDrop { .. }),
        ]
    ));
    access(&mut driver, PRIMARY, SURFACE, outer);
    assert!(driver.app.clicks.is_empty());
    access(&mut driver, inner, UTILITY, nested);
    assert_eq!(driver.app.clicks, [UTILITY]);

    driver.native_test_event(events, PRIMARY, WindowEvent::CloseRequested);
    driver.native_test_event(events, relay, WindowEvent::CloseRequested);
    assert!(!driver.session.exiting);
    assert!(!driver.session.windows[&relay].retiring);
    driver.native_test_event(events, inner, WindowEvent::CloseRequested);
    assert!(driver.session.windows[&inner].retiring);
    driver.app.input.clear();
    input(&mut driver, PRIMARY);
    assert!(
        driver
            .app
            .input
            .iter()
            .all(|(surface, _)| *surface == SURFACE)
    );
    assert_eq!(driver.app.input.len(), 3);
    access(&mut driver, PRIMARY, SURFACE, outer);
    assert_eq!(driver.app.clicks, [UTILITY, SURFACE]);
}

#[derive(Debug)]
enum PopupFocusPhase {
    Owner,
    Menu(HostWindowId),
    Inner {
        menu: HostWindowId,
        popup: HostWindowId,
    },
    ParentRestored(HostWindowId),
    OpenerRestored,
}

pub(super) struct PopupFocusScenario {
    driver: Driver<App>,
    opener: NodeId,
    alternate: NodeId,
    phase: PopupFocusPhase,
    deadline: std::time::Instant,
}

impl PopupFocusScenario {
    pub(super) fn start(events: &dyn ActiveEventLoop, proxy: &HostEventProxy) -> Self {
        let sized_box = |tree: &mut UiTree| {
            tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(120.0);
                    style.height = Length::Px(80.0);
                    style.focus_mode = fret_core::FocusMode::All;
                }),
            )
        };
        let mut owner = button();
        let [opener, alternate] = std::array::from_fn(|_| {
            let child = sized_box(&mut owner.tree);
            owner.tree.append_child(owner.root, child).unwrap();
            child
        });
        let mut session = Driver::<App>::native_test_session(owner);
        for surface in [SIBLING, UTILITY] {
            let mut tree = UiTree::new();
            let root = sized_box(&mut tree);
            let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
            assert!(session.add_tab(surface, ui, KeepLifecycle::Keep));
        }
        let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        driver.session.windows[&PRIMARY].activate();
        Self {
            driver,
            opener,
            alternate,
            phase: PopupFocusPhase::Owner,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
        }
    }

    pub(super) fn window_event(
        &mut self,
        events: &dyn ActiveEventLoop,
        native: winit::window::WindowId,
        event: WindowEvent,
    ) {
        self.driver.window_event(events, native, event);
    }

    fn focused(&self) -> Option<HostWindowId> {
        use crate::session::window::PlatformWindowSeam;

        self.driver
            .session
            .windows
            .iter()
            .find_map(|(&id, window)| (!window.retiring && window.window.focused()).then_some(id))
    }

    fn open(
        &mut self,
        events: &dyn ActiveEventLoop,
        (owner, surface, anchor): (HostWindowId, SurfaceId, NodeId),
        child: SurfaceId,
        policy: crate::session::NativePopupPolicy,
    ) -> HostWindowId {
        let ui = self.driver.session.surface_mut(surface).unwrap();
        let fallback_root = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        self.driver.native_test_command(
            events,
            HostCommand::OpenPopupWithPolicy {
                popup: crate::session::NativePopup {
                    owner,
                    surface: child,
                    anchor,
                    placement: Default::default(),
                    working_area: None,
                    fallback_root,
                },
                policy,
            },
        );
        let popup = self.driver.session.window_for_surface(child).unwrap();
        assert_ne!(owner, popup);
        self.driver
            .native_test_event(events, popup, WindowEvent::RedrawRequested);
        assert_eq!(self.driver.session.windows[&popup].active, Some(child));
        popup
    }

    fn layer(&mut self, surface: SurfaceId, kind: fret_core::behaviors::LayerKind) -> NodeId {
        let ui = self.driver.session.surface_mut(surface).unwrap();
        let root = ui.tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(60.0);
                style.height = Length::Px(40.0);
                style.focus_mode = fret_core::FocusMode::All;
            }),
        );
        let layer = fret_core::behaviors::Layer::new(root, kind).with(|layer| {
            layer.dismiss_on_escape = true;
        });
        ui.tree
            .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                ui.root, layer,
            ))
            .unwrap();
        root
    }

    fn key(&mut self, events: &dyn ActiveEventLoop, key: NamedKey, state: ElementState) {
        use winit::keyboard::{KeyLocation, NativeKeyCode, PhysicalKey};

        let window = self
            .focused()
            .expect("A native window must have keyboard focus");
        let key = Key::Named(key);
        self.driver.native_test_event(
            events,
            window,
            WindowEvent::KeyboardInput {
                device_id: None,
                event: winit::event::KeyEvent {
                    physical_key: PhysicalKey::Unidentified(NativeKeyCode::Unidentified),
                    logical_key: key.clone(),
                    key_without_modifiers: key,
                    text: None,
                    text_with_all_modifiers: None,
                    location: KeyLocation::Standard,
                    state,
                    repeat: false,
                },
                is_synthetic: false,
            },
        );
    }

    fn assert_arrow_routes_to(&mut self, events: &dyn ActiveEventLoop, surface: SurfaceId) {
        self.driver.app.input.clear();
        self.key(events, NamedKey::ArrowRight, ElementState::Pressed);
        assert!(
            matches!(self.driver.app.input.as_slice(), [(id, InputEvent::KeyDown { .. })] if *id == surface)
        );
        self.key(events, NamedKey::ArrowRight, ElementState::Released);
    }

    fn click(&mut self, events: &dyn ActiveEventLoop, window: HostWindowId) {
        let [x, y] = self.driver.session.windows[&window]
            .input_mapping()
            .physical_point([10.0, 10.0]);
        for state in [ElementState::Pressed, ElementState::Released] {
            self.driver.native_test_event(
                events,
                window,
                WindowEvent::PointerButton {
                    device_id: None,
                    state,
                    position: PhysicalPosition::new(f64::from(x), f64::from(y)),
                    primary: true,
                    button: ButtonSource::Mouse(MouseButton::Left),
                    is_macos_activation_click: false,
                },
            );
        }
    }

    pub(super) fn advance(&mut self, events: &dyn ActiveEventLoop) -> bool {
        use crate::session::NativePopupPolicy::{Menu, NonActivating};
        use fret_core::behaviors::LayerKind;
        use std::time::Instant;
        use winit::event_loop::ControlFlow;

        self.driver.about_to_wait(events);
        let focused = self.focused();
        if Instant::now() >= self.deadline {
            events.exit();
            panic!(
                "Timed out waiting for native focus in {:?}, last focused {focused:?}",
                self.phase,
            );
        }
        match self.phase {
            PopupFocusPhase::Owner if focused == Some(PRIMARY) => {
                let ui = self.driver.session.surface_mut(SURFACE).unwrap();
                assert!(ui.tree.set_focus_in(ui.root, self.alternate));
                let menu = self.open(events, (PRIMARY, SURFACE, self.opener), SIBLING, Menu);
                self.phase = PopupFocusPhase::Menu(menu);
            }
            PopupFocusPhase::Menu(menu) if focused == Some(menu) => {
                self.assert_arrow_routes_to(events, SIBLING);
                let modal = self.layer(SIBLING, LayerKind::Modal);
                self.driver
                    .native_test_event(events, menu, WindowEvent::RedrawRequested);
                let popup = self.open(events, (menu, SIBLING, modal), UTILITY, NonActivating);
                assert_eq!(self.focused(), Some(menu));
                assert_eq!(self.driver.session.popup_keyboard_target(menu), menu);
                self.layer(UTILITY, LayerKind::Modal);
                self.driver
                    .native_test_event(events, popup, WindowEvent::RedrawRequested);
                self.phase = PopupFocusPhase::Inner { menu, popup };
            }
            PopupFocusPhase::Inner { menu, popup } if focused == Some(popup) => {
                self.assert_arrow_routes_to(events, UTILITY);
                self.driver
                    .native_test_command(events, HostCommand::ClosePopup(UTILITY));
                assert!(self.driver.session.windows[&popup].retiring);
                self.phase = PopupFocusPhase::ParentRestored(menu);
            }
            PopupFocusPhase::ParentRestored(menu) if focused == Some(menu) => {
                self.assert_arrow_routes_to(events, SIBLING);
                self.key(events, NamedKey::Escape, ElementState::Pressed);
                self.key(events, NamedKey::Escape, ElementState::Released);
                assert!(
                    !self.driver.session.windows[&menu].retiring,
                    "The in-tree modal gets Escape first"
                );
                self.key(events, NamedKey::Escape, ElementState::Pressed);
                assert!(self.driver.session.windows[&menu].retiring);
                self.phase = PopupFocusPhase::OpenerRestored;
            }
            PopupFocusPhase::OpenerRestored if focused == Some(PRIMARY) => {
                let ui = self.driver.session.surface_mut(SURFACE).unwrap();
                assert_eq!(ui.tree.focused(), Some(self.opener));
                self.key(events, NamedKey::Escape, ElementState::Released);

                let menu = self.open(events, (PRIMARY, SURFACE, self.opener), SIBLING, Menu);
                let root = self.driver.session.surfaces[&SIBLING].0.root;
                let submenu = self.open(events, (menu, SIBLING, root), UTILITY, Menu);
                self.click(events, menu);
                assert!(self.driver.session.windows[&submenu].retiring);
                assert!(!self.driver.session.windows[&menu].retiring);
                self.click(events, PRIMARY);
                assert!(self.driver.session.windows[&menu].retiring);

                let tool = self.open(
                    events,
                    (PRIMARY, SURFACE, self.opener),
                    UTILITY,
                    NonActivating,
                );
                self.click(events, PRIMARY);
                assert!(!self.driver.session.windows[&tool].retiring);
                self.driver
                    .native_test_command(events, HostCommand::ClosePopup(UTILITY));

                let stale = self.open(events, (PRIMARY, SURFACE, self.opener), SIBLING, Menu);
                let ui = self.driver.session.surface_mut(SURFACE).unwrap();
                ui.tree.retire_occupant(self.opener).unwrap();
                assert!(ui.tree.set_focus_in(ui.root, self.alternate));
                self.driver
                    .native_test_command(events, HostCommand::ClosePopup(SIBLING));
                assert!(self.driver.session.windows[&stale].retiring);
                assert_eq!(
                    self.driver.session.surfaces[&SURFACE].0.tree.focused(),
                    Some(self.alternate)
                );
                return true;
            }
            _ => {}
        }
        match events.control_flow() {
            ControlFlow::Wait => events.set_control_flow(ControlFlow::WaitUntil(self.deadline)),
            ControlFlow::WaitUntil(until) if until > self.deadline => {
                events.set_control_flow(ControlFlow::WaitUntil(self.deadline));
            }
            _ => {}
        }
        false
    }
}

pub(super) fn modal_and_failed_publication_cancel_original_key_release(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    for hold in [false, true] {
        release_does_not_activate(events, proxy, hold);
    }
}

fn release_does_not_activate(events: &dyn ActiveEventLoop, proxy: &HostEventProxy, hold: bool) {
    use crate::session::{HostApp, UiSurfaceRuntime};
    use fret_core::behaviors::{Layer, LayerKind};
    use fret_core::{KeyCode, KeyStroke, PseudoState};
    use fret_data::{BlueprintError, DataStore, parse_blueprint, runtime::MountedBundle};

    struct App {
        mount: MountedBundle,
        fail: bool,
        intercept: bool,
        errors: usize,
        presses: usize,
    }
    impl HostApp for App {
        fn intercept_input(
            &mut self,
            _: SurfaceId,
            _: &mut HostedSurface,
            event: &InputEvent,
        ) -> bool {
            self.intercept && matches!(event, InputEvent::KeyUp { .. })
        }

        fn flush_surface_mounts(
            &mut self,
            id: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            if id == SURFACE {
                if self.fail {
                    return Err(BlueprintError::new(
                        Default::default(),
                        "injected publication failure",
                    ));
                }
                return runtime.flush(std::iter::once(&mut self.mount));
            }
            runtime.flush(std::iter::empty())
        }
        fn unhandled_action(&mut self, _: SurfaceId, action: fret_core::UiAction) {
            self.presses += usize::from(matches!(action, fret_core::UiAction::Trigger { .. }));
        }
        fn on_error(&mut self, _: HostWindowId, _: &str) {
            self.errors += 1;
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = fret_base::BaseRuntime::default();
    let label = store.path("label");
    assert!(store.set(label, "Ready".into()));
    let control = if hold {
        "hold_button(hold_ms: 100, decay_rate: 1)"
    } else {
        "base_button"
    };
    let source = format!(
        r#"@fret(1)
extern readonly label: String
action pressed()
export component Main() {{
    {control} {{
        on press => emit pressed()
        text(label, key: "hit", w: 100dp, h: 24dp) as part trigger
    }}
}}
"#
    );
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(&source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let hit = tree.find_by_key(root, "hit").unwrap();
    let ui = HostedSurface::new(tree, store, controls, root);
    let mut session = Driver::<App>::native_test_session(ui);
    assert!(session.add_tab(UTILITY, button(), KeepLifecycle::Keep));
    let config = session.config.clone();
    let mut driver = Driver::open_native_test_window(
        session,
        App {
            mount,
            fail: false,
            intercept: false,
            errors: 0,
            presses: 0,
        },
        events,
        proxy,
    );
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    driver.native_test_command(
        events,
        HostCommand::OpenWindow {
            surface: UTILITY,
            config,
        },
    );
    let secondary = driver.session.window_for_surface(UTILITY).unwrap();
    driver.native_test_event(events, secondary, WindowEvent::RedrawRequested);
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    let down = InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    };
    let up = InputEvent::KeyUp { stroke };
    #[derive(Clone, Copy, Debug)]
    enum Release {
        FailedPublication,
        Modal,
        Intercepted,
    }
    let advance = |ui: &mut HostedSurface| {
        for _ in 0..3 {
            let epoch = ui.controls.frame_counter() + 1;
            ui.controls.advance(
                &mut ui.tree,
                &mut ui.store,
                epoch,
                std::time::Duration::from_millis(50),
            );
        }
    };
    for release in [
        Release::FailedPublication,
        Release::Modal,
        Release::Intercepted,
    ] {
        let ui = driver.session.surface_mut(SURFACE).unwrap();
        assert!(ui.tree.set_focus_in(root, hit) || ui.tree.focused() == Some(hit));
        assert!(driver.dispatch(events, PRIMARY, down.clone()).consumed);
        assert!(
            driver
                .session
                .surface_mut(SURFACE)
                .unwrap()
                .tree
                .pseudo_state(hit)
                .contains(PseudoState::ACTIVE)
        );
        let layer = if matches!(release, Release::Modal) {
            let utility = driver.session.surface_mut(UTILITY).unwrap();
            let panel = utility.tree.spawn(NodeKind::Box, NodeStyle::default());
            utility
                .tree
                .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    utility.root,
                    Layer::new(panel, LayerKind::Modal),
                ))
                .unwrap();
            Some(panel)
        } else {
            driver.app.fail = matches!(release, Release::FailedPublication);
            driver.app.intercept = matches!(release, Release::Intercepted);
            if driver.app.fail {
                let ui = driver.session.surface_mut(SURFACE).unwrap();
                assert!(ui.store.set(label, "Pending publication".into()));
                assert!(ui.store.has_pending_publication(&ui.tree));
            }
            None
        };
        let response = driver.dispatch(events, PRIMARY, up.clone());
        assert!(response.consumed, "{release:?}");
        assert_eq!(
            response.suppressed,
            !matches!(release, Release::Intercepted),
            "{release:?}"
        );
        assert!(
            !driver
                .session
                .surface_mut(SURFACE)
                .unwrap()
                .tree
                .pseudo_state(hit)
                .contains(PseudoState::ACTIVE)
        );
        assert_eq!(driver.app.presses, 0);
        driver.app.fail = false;
        driver.app.intercept = false;
        if hold {
            let ui = driver.session.surface_mut(SURFACE).unwrap();
            advance(ui);
            assert!(
                ui.tree.pending_actions().is_empty(),
                "released hold emitted press after {release:?}"
            );
        }
        if let Some(panel) = layer {
            assert!(
                driver
                    .session
                    .surface_mut(UTILITY)
                    .unwrap()
                    .tree
                    .close_layer(panel)
            );
        }
    }
    assert_eq!(driver.app.errors, 1);
    driver.dispatch(events, PRIMARY, down);
    if hold {
        advance(driver.session.surface_mut(SURFACE).unwrap());
    }
    driver.dispatch(events, PRIMARY, up);
    assert_eq!(driver.app.presses, 1);
}

pub(super) fn semantic_flush_modal_retires_ime_in_the_same_wait(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
) {
    use crate::session::{HostApp, UiSurfaceRuntime};
    use fret_core::{
        FocusMode,
        behaviors::{Layer, LayerKind},
    };
    use fret_data::BlueprintError;
    use winit::event::Ime;

    struct App {
        modal_root: NodeId,
        open_modal: bool,
    }
    impl HostApp for App {
        fn flush_surface_mounts(
            &mut self,
            id: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            if id == UTILITY && std::mem::take(&mut self.open_modal) {
                let tree = runtime.frame.tree_mut();
                let layer = tree.spawn(NodeKind::Box, NodeStyle::default());
                tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    self.modal_root,
                    Layer::new(layer, LayerKind::Modal),
                ))
                .unwrap();
            }
            runtime.flush(std::iter::empty())
        }
    }
    let mut tree = UiTree::new();
    let editor = tree.spawn(
        NodeKind::Text("draft".into()),
        NodeStyle::default().with(|style| {
            style.focus_mode = FocusMode::All;
            style.width = Length::Px(180.0);
            style.height = Length::Px(28.0);
        }),
    );
    tree.set_text_input(editor, Some(Default::default()));
    assert!(tree.set_focus_in(editor, editor));
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), editor);
    let mut session = Driver::<App>::native_test_session(ui);
    let utility = button();
    let modal_root = utility.root;
    assert!(session.add_tab(UTILITY, utility, KeepLifecycle::Keep));
    let config = session.config.clone();
    let mut driver = Driver::open_native_test_window(
        session,
        App {
            modal_root,
            open_modal: false,
        },
        events,
        proxy,
    );
    #[cfg(target_os = "windows")]
    driver
        .session
        .windows
        .get_mut(&PRIMARY)
        .unwrap()
        .use_synthetic_winit_ime();
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_command(
        events,
        HostCommand::OpenWindow {
            surface: UTILITY,
            config,
        },
    );
    let secondary = driver.session.window_for_surface(UTILITY).unwrap();
    driver.native_test_event(events, secondary, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.about_to_wait(events);
    driver.native_test_event(events, PRIMARY, WindowEvent::Ime(Ime::Enabled));
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::Ime(Ime::Preedit("marked".into(), Some((0, 6)))),
    );
    assert!(
        driver
            .session
            .surface_mut(SURFACE)
            .unwrap()
            .tree
            .marked_range_utf16(editor)
            .is_some()
    );
    driver.app.open_modal = true;
    driver.native_test_command(events, HostCommand::FlushSemantics(UTILITY));
    driver.about_to_wait(events);
    assert!(driver.session.modal_blocks_window(PRIMARY));
    assert!(
        driver
            .session
            .surface_mut(SURFACE)
            .unwrap()
            .tree
            .marked_range_utf16(editor)
            .is_none()
    );
}
