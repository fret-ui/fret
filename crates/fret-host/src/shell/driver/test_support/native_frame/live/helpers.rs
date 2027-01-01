use fret_core::layout::Length;
use fret_core::{ActionId, InputEvent, NodeKind, NodeStyle, UiAction, UiTree};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ButtonSource, ElementState, MouseButton, PointerSource, WindowEvent};
use winit::event_loop::ActiveEventLoop;

use super::super::super::{RedrawActions, compose_dock};
use super::Driver;
use crate::session::{
    HostApp, HostBackend, HostCommand, HostConfig, HostEvent, HostEventProxy, HostSession,
    HostedSurface,
};
use crate::{HostWindowId, SurfaceId};

pub(super) const PRIMARY: HostWindowId = HostWindowId::PRIMARY;
pub(super) const SIBLING: SurfaceId = SurfaceId(2);
pub(super) const UTILITY: SurfaceId = SurfaceId(3);
pub(super) const CLICK: ActionId = ActionId(7);

impl<A: HostApp> Driver<A> {
    pub(in crate::session) fn native_test_session(root: HostedSurface) -> HostSession {
        HostSession::new(
            HostConfig {
                backend: HostBackend::Cpu,
                ..HostConfig::new("Fret native regression test", 800, 600)
            },
            root,
        )
    }

    pub(in crate::session) fn open_native_test_window(
        mut session: HostSession,
        app: A,
        events: &dyn ActiveEventLoop,
        proxy: &HostEventProxy,
    ) -> Self {
        session.proxy = Some(proxy.clone());
        let mut driver = Self::new(session, app);
        driver.can_create_surfaces(events);
        #[cfg(feature = "backend-wgpu")]
        while driver.session.gpu_warmup.is_some() {
            driver
                .session
                .advance_gpu_startup(events, std::time::Instant::now())
                .unwrap();
            std::thread::yield_now();
        }
        assert!(driver.session.fatal.is_none(), "{:?}", driver.session.fatal);
        driver
    }

    pub(in crate::session) fn native_test_event(
        &mut self,
        events: &dyn ActiveEventLoop,
        window: HostWindowId,
        event: WindowEvent,
    ) {
        let native = self.session.windows[&window].window.id();
        self.window_event(events, native, event);
    }

    pub(in crate::session) fn native_test_command(
        &mut self,
        events: &dyn ActiveEventLoop,
        command: HostCommand,
    ) {
        self.handle_host_event(events, HostEvent::Commands(vec![command]));
    }

    pub(in crate::session) fn native_test_move(
        &mut self,
        events: &dyn ActiveEventLoop,
        point: [f32; 2],
    ) {
        let [x, y] = self.session.windows[&PRIMARY]
            .input_mapping()
            .physical_point(point);
        self.native_test_event(
            events,
            PRIMARY,
            WindowEvent::PointerMoved {
                device_id: None,
                position: PhysicalPosition::new(f64::from(x), f64::from(y)),
                primary: true,
                source: PointerSource::Mouse,
            },
        );
        self.flush_mouse_motion(events);
    }

    pub(in crate::session) fn native_test_button(
        &mut self,
        events: &dyn ActiveEventLoop,
        state: ElementState,
    ) {
        self.native_test_mouse_button(events, MouseButton::Left, state);
    }

    pub(super) fn native_test_mouse_button(
        &mut self,
        events: &dyn ActiveEventLoop,
        button: MouseButton,
        state: ElementState,
    ) {
        let position = self.session.windows[&PRIMARY].cursor.unwrap_or_default();
        self.native_test_event(
            events,
            PRIMARY,
            WindowEvent::PointerButton {
                device_id: None,
                state,
                position,
                primary: true,
                button: ButtonSource::Mouse(button),
                is_macos_activation_click: false,
            },
        );
    }

    pub(in crate::session) fn drop_native_dock_candidate(
        &mut self,
        events: &dyn ActiveEventLoop,
    ) -> Vec<SurfaceId> {
        let mut composed = None;
        let mut commands = Vec::new();
        self.redraw_dock(events, |host, app, display, siblings| {
            let dock = host.dock.as_mut().unwrap();
            let candidate = compose_dock(
                dock,
                display,
                host.windows.get_mut(&PRIMARY).unwrap(),
                (&mut host.surfaces, app),
                (
                    &mut host.text,
                    &mut RedrawActions {
                        profiler: &mut host.profiler,
                        services: (&mut host.clipboard).into(),
                        commands: &mut commands,
                    },
                    siblings,
                ),
                |_, _, _, _, _| Ok(Default::default()),
            )?;
            candidate.abort(&mut dock.staged_panes);
            // Reject the completed composition at the renderer's presentation boundary.
            composed = Some(
                display
                    .panes()
                    .iter()
                    .map(|pane| dock.surface(pane.item()))
                    .collect(),
            );
            Ok(None)
        })
        .unwrap();
        self.commands(events, commands);
        composed.expect("the driver must compose a candidate before dropping it")
    }
}

#[derive(Default)]
pub(super) struct App {
    pub(super) clicks: Vec<SurfaceId>,
    pub(super) presses: Vec<(SurfaceId, [f32; 2])>,
    pub(super) input: Vec<(SurfaceId, InputEvent)>,
    pub(super) presentations: usize,
}

impl HostApp for App {
    fn intercept_input(
        &mut self,
        surface: SurfaceId,
        _: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        if let InputEvent::PointerDown { point, .. } = *event {
            self.presses.push((surface, point));
        }
        self.input.push((surface, event.clone()));
        false
    }

    fn unhandled_action(&mut self, surface: SurfaceId, action: UiAction) {
        if matches!(action, UiAction::Trigger { action: CLICK, .. }) {
            self.clicks.push(surface);
        }
    }

    fn dock_presented(&mut self, _: HostWindowId, _: &fret_dockspace::SolvedSurface) {
        self.presentations += 1;
    }

    fn on_error(&mut self, window: HostWindowId, error: &str) {
        panic!("{window:?}: {error}");
    }
}

pub(super) fn button() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.focus_mode = fret_core::FocusMode::All;
            style.width = Length::Percent(100.0);
            style.height = Length::Percent(100.0);
        }),
    );
    tree.set_click_action(root, Some(CLICK));
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}
