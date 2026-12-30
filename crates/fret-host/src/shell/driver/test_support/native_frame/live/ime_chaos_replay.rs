//! Exercise the native queue and driver together, including rollback of speculative edits.
use super::{
    Driver,
    helpers::{PRIMARY, UTILITY, button},
};
use crate::{
    ClipboardService, SurfaceId, TextSurfaceHostBridge,
    session::driver::input::InputStamp,
    session::{HostApp, HostCommand, HostEventProxy, HostedSurface},
    text_surface::TextGesture,
};
use fret_core::{
    FocusMode, InputDeviceId, InputEvent, InputResponse, KeyCode, KeyStroke, NodeId, NodeKind,
    NodeStyle, Rect, SeatId, UiTree,
    behaviors::{KeepLifecycle, Layer, LayerKind, OpenPresentation},
    semantics::{SemanticsFlags as Flags, SemanticsNode},
    text::{TextInputRequest, TextLayoutCache, TextTargetStamp},
};
use fret_editor::EditorView;
use winit::{event::WindowEvent, event_loop::ActiveEventLoop};

struct Editor {
    bridge: TextSurfaceHostBridge,
    view: EditorView,
    intercept: bool,
    seen: usize,
    delivered: usize,
    clipboard_gestures: usize,
}

impl HostApp for Editor {
    fn intercept_input_for_device(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> bool {
        if id == SurfaceId::ROOT {
            self.bridge.observe_device_input(&ui.tree, device, event);
        }
        if id == SurfaceId::ROOT && matches!(event, InputEvent::TextCommit(_)) {
            self.seen += 1;
            return self.intercept;
        }
        false
    }
    fn on_actions(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        _: &mut ClipboardService,
        text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        if id == SurfaceId::ROOT
            && let Some(event) = event
        {
            if matches!(
                self.bridge.route(ui, event, response, &mut self.view),
                Some(TextGesture::Copy | TextGesture::Cut)
            ) {
                self.clipboard_gestures += 1;
            }
            self.sync_custom_ime(id, ui, text);
        }
        Vec::new()
    }
    fn sync_custom_ime(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        text: &mut TextLayoutCache,
    ) {
        if id != SurfaceId::ROOT {
            return;
        }
        self.bridge
            .sync_focus(&mut ui.tree, ui.root, &mut self.view);
        self.view.prepare_frame(Rect::new(0., 0., 400., 180.), text);
        self.bridge.sync_ime(ui, &mut self.view, (0., 0.));
    }
    fn custom_text_input(
        &mut self,
        id: SurfaceId,
        _: &mut HostedSurface,
        node: NodeId,
        request: TextInputRequest,
    ) -> Result<fret_core::text::TextInputOutcome, fret_core::text::TextInputError> {
        assert_eq!((id, node), (SurfaceId::ROOT, self.bridge.node()));
        self.delivered += 1;
        self.bridge.apply_input(&mut self.view, request)
    }
}

fn editor(tree: &UiTree, id: u64) -> EditorView {
    let mut view = EditorView::from_text("ab");
    view.set_focused(true, 0);
    view.attach_input(TextTargetStamp::new(
        id,
        1,
        tree.seat_stamp(SeatId::PRIMARY),
    ));
    view
}

fn settle(driver: &mut Driver<Editor>, events: &dyn ActiveEventLoop) {
    let (window, surface, ui, text) = driver.session.active_mut(PRIMARY).unwrap();
    driver.app.sync_custom_ime(surface, ui, text);
    assert!(ui.custom_ime().is_some());
    window.validate_ime_session(Some(ui));
    window.finish_ime_event_batch(Some(ui), &mut driver.app, text);
    window.settle_ime(Some(ui), text);
    drain(driver, events);
}

fn drain(driver: &mut Driver<Editor>, events: &dyn ActiveEventLoop) {
    driver.drain_appkit(events, PRIMARY);
}

pub(super) fn native_edit_fences(events: &dyn ActiveEventLoop, proxy: &HostEventProxy) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let node = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        )
        .unwrap();
    let mut bridge = TextSurfaceHostBridge::new(node);
    bridge.mount(&mut tree);
    let app = Editor {
        bridge,
        view: editor(&tree, 1),
        intercept: true,
        seen: 0,
        delivered: 0,
        clipboard_gestures: 0,
    };
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut session = Driver::<Editor>::native_test_session(ui);
    assert!(session.add_tab(UTILITY, button(), KeepLifecycle::Keep));
    let config = session.config.clone();
    let mut driver = Driver::open_native_test_window(session, app, events, proxy);
    driver.native_test_command(
        events,
        HostCommand::OpenWindow {
            surface: UTILITY,
            config,
        },
    );
    let secondary = driver.session.window_for_surface(UTILITY).unwrap();
    driver.native_test_event(events, secondary, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    driver
        .session
        .surface_mut(SurfaceId::ROOT)
        .unwrap()
        .tree
        .set_focus(Some(node));
    settle(&mut driver, events);
    driver.session.windows[&PRIMARY].replay_shadow("ab", true);
    drain(&mut driver, events);
    assert_eq!(driver.app.seen, 1);
    assert_eq!(driver.app.view.rope().to_string(), "ab");
    driver.app.intercept = false;
    settle(&mut driver, events);
    driver.session.windows[&PRIMARY].replay_shadow("ab", true);

    let ui = driver.session.surface_mut(UTILITY).unwrap();
    let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
    ui.tree
        .open_presentation(OpenPresentation::surface(
            ui.root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    drain(&mut driver, events);
    assert_eq!(driver.app.seen, 1);
    assert_eq!(driver.app.view.rope().to_string(), "ab");
    assert!(
        driver
            .session
            .surface_mut(UTILITY)
            .unwrap()
            .tree
            .close_layer(modal)
    );
    assert!(driver.session.modal_input_lock().is_none());
    settle(&mut driver, events);
    driver.session.windows[&PRIMARY].replay_shadow("ab", true);

    // Reset in place, retaining the node, focus and visible text.
    let ui = driver.session.surface_mut(SurfaceId::ROOT).unwrap();
    ui.request_custom_ime_discard(node);
    driver.app.view = editor(&ui.tree, 2);
    driver.app.bridge.invalidate_geometry();
    settle(&mut driver, events);
    drain(&mut driver, events);
    assert_eq!(driver.app.seen, 1);
    assert_eq!(driver.app.view.rope().to_string(), "ab");
    driver.session.windows[&PRIMARY].replay_shadow("ab", true);
    drain(&mut driver, events);
    assert_eq!(driver.app.seen, 2);
    assert_eq!(driver.app.delivered, 1);
    assert_eq!(driver.app.view.rope().to_string(), "aXb");
    settle(&mut driver, events);
    driver.session.windows[&PRIMARY].replay_shadow("aXb", false);
    live_permissions(&mut driver, events);
    local_typing(&mut driver, events);
}

fn live_permissions(driver: &mut Driver<Editor>, events: &dyn ActiveEventLoop) {
    for (flag, copies) in [(Flags::SECRET, 0), (Flags::READ_ONLY, 1)] {
        driver.session.windows[&PRIMARY].replay_shadow("aXb", true);
        let ui = driver.session.surface_mut(SurfaceId::ROOT).unwrap();
        ui.tree
            .node_mut(ui.root)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|s| s.flags = flag)))
            .unwrap();
        assert!(ui.custom_ime().is_none());
        let modifiers = ui.tree.shortcut_platform().primary_modifiers();
        drain(driver, events);
        assert_eq!(driver.app.seen, 2);
        for key in ["c", "x"] {
            driver.dispatch(
                events,
                PRIMARY,
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Character(key.into()), modifiers),
                    repeat: false,
                },
            );
        }
        assert_eq!(driver.app.clipboard_gestures, copies);
        assert_eq!(driver.app.view.rope().to_string(), "aXb");
        let ui = driver.session.surface_mut(SurfaceId::ROOT).unwrap();
        ui.tree
            .node_mut(ui.root)
            .unwrap()
            .set_semantics(None)
            .unwrap();
        settle(driver, events);
        driver.session.windows[&PRIMARY].replay_shadow("aXb", false);
    }
}

fn local_typing(driver: &mut Driver<Editor>, events: &dyn ActiveEventLoop) {
    let device = InputDeviceId(42);
    for (seat, protected) in [(SeatId::PRIMARY, true), (SeatId(2), false)] {
        let (window, surface, ui, text) = driver.session.active_mut(PRIMARY).unwrap();
        ui.tree.set_pointer_device_seat(device, seat);
        if seat != SeatId::PRIMARY {
            ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
            assert!(
                ui.tree
                    .set_focus_for_seat(ui.root, seat, driver.app.bridge.node())
            );
        }
        driver.app.view = editor(&ui.tree, 3);
        driver
            .app
            .view
            .attach_input(TextTargetStamp::new(3, 2, ui.tree.seat_stamp(seat)));
        driver.app.view.set_protected(protected);
        driver.app.sync_custom_ime(surface, ui, text);
        window.validate_ime_session(Some(ui));
        assert!(ui.custom_ime().is_none());
        let mut send = |event: InputEvent| {
            driver.dispatch_native_sample(
                events,
                PRIMARY,
                event.into(),
                InputStamp::Pointer(device, None),
            )
        };
        let down = send(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character("q".into()), Default::default()),
            repeat: false,
        });
        assert!(down.accepts_text);
        assert_eq!(down.seat, seat);
        let response = send(InputEvent::TextCommit("q".into()));
        assert!(response.consumed);
        assert_eq!(response.seat, seat);
        assert_eq!(driver.app.view.rope().to_string(), "qab");
        assert!(driver.session.surfaces[&surface].0.custom_ime().is_none());
    }
}
