//! Driver transactions against retained controls and a mounted editor.
use super::{Driver, helpers::PRIMARY};
use crate::{
    ClipboardService, SurfaceId, TextSurfaceHostBridge,
    session::{
        HostApp, HostCommand, HostEvent, HostEventProxy, HostedSurface, driver::input::InputStamp,
        window::ImeSessionStamp,
    },
};
use fret_core::{
    ActiveInputDevice, FocusMode, InputEvent, InputResponse, NavDirection, NodeId, NodeKind,
    NodeStyle, SeatId, UiTree,
    semantics::{SemanticsFlags, SemanticsNode},
    text::{TextLayoutCache, Utf16Range, target::*},
};
use fret_editor::{
    EditorStore, EditorView, HostSettlementDecision, SettlementMode, TransactionOutcome,
};
use std::time::Instant;
use winit::{event::WindowEvent, event_loop::ActiveEventLoop};

const ROOT: SurfaceId = SurfaceId::ROOT;
type Outcome = Result<TextInputOutcome, TextInputError>;

#[derive(Default, Debug, PartialEq)]
struct Counts {
    applied: usize,
    typed: usize,
    retired: usize,
    proposals: usize,
    actions: usize,
    forwarded: usize,
    accessible: usize,
}

struct Recorder {
    view: EditorView,
    counts: Counts,
    rewrite_delete: bool,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    move_after_mark: bool,
    #[cfg(target_os = "windows")]
    move_in_target: bool,
}
impl TextInputTarget for Recorder {
    fn input_projection(&self) -> TextInputProjection {
        self.view.input_projection()
    }
    fn input_status(&self) -> TextInputStatus {
        self.view.input_status()
    }
    fn has_pending_input(&self) -> bool {
        self.view.has_pending_input()
    }
    fn text_for_range(&self, r: Utf16Range) -> Result<TextInputWindowSlice, TextInputError> {
        self.view.text_for_range(r)
    }
    fn bounds_for_range(&self, r: Utf16Range) -> Result<TextRangeBounds, TextInputError> {
        self.view.bounds_for_range(r)
    }
    fn union_bounds_for_range(&self, r: Utf16Range) -> Result<TextRangeBounds, TextInputError> {
        self.view.union_bounds_for_range(r)
    }
    fn position_at_point(&self, p: [f32; 2]) -> Result<TextHitPosition, TextInputError> {
        self.view.position_at_point(p)
    }
    fn apply_input(&mut self, request: TextInputRequest) -> Outcome {
        self.counts.applied += 1;
        let rewrite =
            self.rewrite_delete && matches!(request, TextInputRequest::DeleteSurrounding { .. });
        let outcome = self.view.apply_input(request)?;
        self.counts.proposals += usize::from(outcome == TextInputOutcome::Pending);
        #[cfg(target_os = "windows")]
        if self.move_in_target && self.view.has_composition() {
            self.view.set_selection(fret_editor::SelectionSet::caret(2));
        }
        if rewrite {
            self.view.set_selection(fret_editor::SelectionSet::caret(0));
        }
        Ok(outcome)
    }
    fn type_text(&mut self, stamp: TextInputStamp, text: &str, now: u64) -> Outcome {
        self.counts.typed += 1;
        let outcome = self.view.type_text(stamp, text, now)?;
        self.counts.proposals += usize::from(outcome == TextInputOutcome::Pending);
        Ok(outcome)
    }
    fn retire_surface(&mut self) {
        self.counts.retired += 1;
        self.view.retire_surface();
    }
}
impl TextA11ySource for Recorder {
    fn a11y_meta(&self) -> TextA11yProjectionMeta {
        self.view.a11y_meta()
    }
    fn visit_a11y_runs(&self, visit: &mut dyn FnMut(TextA11yRunRef<'_>)) {
        self.view.visit_a11y_runs(visit);
    }
    fn a11y_selection(&self) -> Option<TextA11ySelection> {
        self.view.a11y_selection()
    }
    fn apply_a11y_action(&mut self, action: TextA11yAction) -> Outcome {
        self.view.apply_a11y_action(action)
    }
}
struct App {
    advance_mark: bool,
    #[cfg(target_os = "macos")]
    replace_in_actions: bool,
    bridge: Option<TextSurfaceHostBridge>,
    editor: Recorder,
}
impl HostApp for App {
    fn intercept_input(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        if self.advance_mark && matches!(event, InputEvent::ImePreedit { .. }) {
            self.advance_mark = false;
            assert!(
                ui.tree
                    .set_marked_text_utf16(ui.root, ui.root, None, "B", [1; 2])
            );
        }
        false
    }
    fn sync_custom_ime(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        text: &mut TextLayoutCache,
    ) {
        if let Some(bridge) = &mut self.bridge {
            bridge.sync_focus(&mut ui.tree, ui.root, &mut self.editor);
            self.editor
                .view
                .prepare_frame(fret_render::Rect::new(0., 0., 400., 160.), text);
            bridge.sync_ime(ui, &mut self.editor, (0., 0.));
        }
    }
    fn custom_text_input(
        &mut self,
        _: SurfaceId,
        _: &mut HostedSurface,
        _: NodeId,
        request: TextInputRequest,
    ) -> Outcome {
        self.bridge
            .as_mut()
            .unwrap()
            .apply_input(&mut self.editor, request)
    }
    fn publish_custom_text_a11y(
        &mut self,
        _: SurfaceId,
        ui: &HostedSurface,
        _: &mut TextLayoutCache,
        a11y: &mut crate::a11y::Accessibility,
    ) {
        if let Some(bridge) = &mut self.bridge {
            bridge
                .publish(&ui.tree, a11y, &self.editor, (0., 0.))
                .unwrap();
        }
    }
    fn custom_text_action(
        &mut self,
        _: SurfaceId,
        _: &mut HostedSurface,
        _: NodeId,
        action: TextA11yAction,
    ) -> bool {
        self.editor.counts.accessible += 1;
        self.bridge
            .as_mut()
            .unwrap()
            .accessibility(&mut self.editor, action)
            .is_ok()
    }
    fn on_actions(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        _: &mut ClipboardService,
        _: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        self.editor.counts.actions += 1;
        #[cfg(target_os = "macos")]
        if self.replace_in_actions && ui.tree.marked_range_utf16(ui.root).is_some() {
            self.replace_in_actions = false;
            assert!(
                ui.tree
                    .set_marked_text_utf16(ui.root, ui.root, None, "B", [1; 2])
            );
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if self.editor.move_after_mark && self.editor.view.has_composition() {
            assert!(response.consumed && !response.suppressed);
            self.editor
                .view
                .set_selection(fret_editor::SelectionSet::caret(2));
        }
        if self.editor.rewrite_delete && self.editor.counts.applied != 0 {
            assert!(response.consumed && !response.suppressed);
        }
        if let Some(event) = event {
            self.editor.counts.forwarded += 1;
            if let Some(bridge) = &mut self.bridge {
                bridge.route(ui, event, response, &mut self.editor);
            }
        }
        Vec::new()
    }
}

fn open(
    events: &dyn ActiveEventLoop,
    proxy: &HostEventProxy,
    custom: bool,
    view: EditorView,
) -> Driver<App> {
    let mut tree = UiTree::new();
    let kind = if custom {
        NodeKind::Box
    } else {
        NodeKind::Text("".into())
    };
    let node = tree.spawn(
        kind,
        NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
    );
    let bridge = if custom {
        let mut bridge = TextSurfaceHostBridge::new(node);
        bridge.mount(&mut tree);
        Some(bridge)
    } else {
        tree.set_text_input(node, Some(Default::default()));
        None
    };
    let app = App {
        advance_mark: false,
        #[cfg(target_os = "macos")]
        replace_in_actions: false,
        bridge,
        editor: Recorder {
            view,
            counts: Counts::default(),
            rewrite_delete: false,
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            move_after_mark: false,
            #[cfg(target_os = "windows")]
            move_in_target: false,
        },
    };
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), node);
    let session = Driver::<App>::native_test_session(ui);
    let mut driver = Driver::open_native_test_window(session, app, events, proxy);
    driver.session.windows.get_mut(&PRIMARY).unwrap().revealed = true;
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
    let ui = driver.session.surface_mut(ROOT).unwrap();
    ui.tree.set_focus(Some(node));
    driver.app.editor.view.attach_input(TextTargetStamp::new(
        12,
        1,
        ui.tree.seat_stamp(SeatId::PRIMARY),
    ));
    driver.app.editor.view.set_focused(true, 0);
    driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
    #[cfg(target_os = "windows")]
    driver.drain_all_windows_ime(events);
    driver
}
#[track_caller]
fn publish(driver: &mut Driver<App>) -> ImeSessionStamp {
    let (window, surface, ui, text) = driver.session.active_mut(PRIMARY).unwrap();
    ui.layout(window.input_mapping().render_surface(), text)
        .unwrap();
    driver.app.sync_custom_ime(surface, ui, text);
    let stamp = window
        .publish_test_ime(surface, ui, text)
        .expect("focused native text owner");
    driver.app.editor.counts = Counts::default();
    window.redraw_requests.set(0);
    stamp
}
fn send(
    driver: &mut Driver<App>,
    events: &dyn ActiveEventLoop,
    stamp: ImeSessionStamp,
    event: InputEvent,
) -> InputResponse {
    #[cfg(target_os = "linux")]
    if let InputEvent::ImePreedit { text, .. } = &event {
        let (window, surface, ui, _) = driver.session.active_mut(PRIMARY).unwrap();
        let (_, admitted) = window
            .ime_event(
                surface,
                ui,
                winit::event::Ime::Preedit(text.as_str().into(), None),
            )
            .unwrap();
        assert_eq!(admitted, stamp);
    }
    driver.dispatch_to_at(
        events,
        PRIMARY,
        None,
        event.into(),
        InputStamp::Ime(stamp, &[]),
        Instant::now(),
    )
}
fn assert_delivery(driver: &Driver<App>, response: InputResponse) {
    assert!(response.consumed && !response.suppressed);
    assert_eq!(driver.app.editor.counts.actions, 1);
    assert_eq!(driver.app.editor.counts.forwarded, 0);
    assert!(driver.session.windows[&PRIMARY].redraw_requests.get() > 0);
}

fn finish_and_settle(driver: &mut Driver<App>) {
    let (window, _, ui, text) = driver.session.active_mut(PRIMARY).unwrap();
    window.finish_ime_event_batch(Some(ui), &mut driver.app, text);
    window.settle_ime(Some(ui), text);
}

#[cfg(target_os = "macos")]
fn stale_native_queue(events: &dyn ActiveEventLoop, proxy: &HostEventProxy) {
    let mut driver = open(events, proxy, false, EditorView::default());
    finish_and_settle(&mut driver);
    let drain = |driver: &mut Driver<App>| driver.drain_appkit(events, PRIMARY);
    drain(&mut driver);
    driver.app.replace_in_actions = true;
    driver.session.windows[&PRIMARY].queue_appkit_mark("A");
    drain(&mut driver);
    assert!(!driver.app.replace_in_actions);
    finish_and_settle(&mut driver);
    driver.session.windows[&PRIMARY].reject_late_appkit_commit();
    drain(&mut driver);
    let ui = driver.session.surface(ROOT).unwrap();
    assert_eq!(ui.tree.text_edit(ui.root).unwrap().draft(), "B");
    assert!(ui.tree.text_commit_is_ime(ui.root));
    drop(driver);

    let mut driver = open(events, proxy, false, EditorView::default());
    finish_and_settle(&mut driver);
    drain(&mut driver);
    for value in ["A", "late"] {
        driver.session.windows[&PRIMARY].queue_appkit_mark(value);
        if value == "A" {
            drain(&mut driver);
        }
    }
    let ui = driver.session.surface_mut(ROOT).unwrap();
    assert_eq!(ui.tree.text_edit(ui.root).unwrap().draft(), "A");
    assert!(
        ui.tree
            .set_marked_text_utf16(ui.root, ui.root, None, "B", [1; 2])
    );
    let before = ui.tree.text_edit(ui.root).unwrap().doc_revision();
    drain(&mut driver);
    finish_and_settle(&mut driver);
    drain(&mut driver);
    let ui = driver.session.surface(ROOT).unwrap();
    assert_eq!(ui.tree.text_edit(ui.root).unwrap().draft(), "B");
    assert_eq!(ui.tree.text_edit(ui.root).unwrap().doc_revision(), before);
    assert_eq!(
        ui.tree.marked_range_utf16(ui.root),
        Some(Utf16Range::new(0, 1))
    );
}

pub(super) fn run(events: &dyn ActiveEventLoop, proxy: &HostEventProxy) {
    #[cfg(target_os = "linux")]
    Driver::<()>::native_empty_delete_batches(events, proxy);
    #[cfg(target_os = "macos")]
    stale_native_queue(events, proxy);
    {
        let mut driver = open(events, proxy, false, EditorView::default());
        let preedit = |value: &str| InputEvent::ImePreedit {
            text: value.into(),
            selection_utf16: None,
        };
        let stamp = publish(&mut driver);
        assert!(send(&mut driver, events, stamp, preedit("A")).consumed);
        let admitted = publish(&mut driver);
        driver.app.advance_mark = true;
        assert!(send(&mut driver, events, admitted, preedit("late")).suppressed);
        assert!(!driver.app.advance_mark);
        let ui = driver.session.surface(ROOT).unwrap();
        assert_eq!(ui.tree.text_edit(ui.root).unwrap().draft(), "B");
        assert_eq!(
            ui.tree.marked_range_utf16(ui.root),
            Some(Utf16Range::new(0, 1))
        );
        assert!(!driver.session.windows[&PRIMARY].matches_ime_owner(admitted, ui));
        finish_and_settle(&mut driver);
        let ui = driver.session.surface(ROOT).unwrap();
        assert_eq!(ui.tree.text_edit(ui.root).unwrap().draft(), "B");
        assert_eq!(
            ui.tree.marked_range_utf16(ui.root),
            Some(Utf16Range::new(0, 1))
        );
    }
    #[cfg(target_os = "linux")]
    {
        use winit::event::Ime;
        let mut driver = open(events, proxy, true, EditorView::from_text("abc"));
        let stamp = publish(&mut driver);
        driver.app.editor.move_after_mark = true;
        driver.native_test_event(
            events,
            PRIMARY,
            WindowEvent::Ime(Ime::Preedit("n".into(), None)),
        );
        assert_eq!(driver.app.editor.counts.actions, 1);
        assert!(driver.session.windows[&PRIMARY].redraw_requests.get() > 0);
        assert!(!driver.app.editor.view.has_composition());
        assert!(
            !driver.session.windows[&PRIMARY]
                .matches_ime_owner(stamp, driver.session.surface(ROOT).unwrap())
        );
        driver.native_test_event(
            events,
            PRIMARY,
            WindowEvent::Ime(Ime::Commit("late".into())),
        );
        assert_eq!(driver.app.editor.counts.applied, 1);
        assert_eq!(driver.app.editor.view.rope(), "abc");
        assert_eq!(driver.app.editor.view.selection().primary().head, 2);
    }
    for custom in [false, true] {
        let mut driver = open(events, proxy, custom, EditorView::from_text(""));
        let stamp = publish(&mut driver);
        let response = send(
            &mut driver,
            events,
            stamp,
            InputEvent::TextCommit("ab".into()),
        );
        assert_delivery(&driver, response);
        let ui = driver.session.surface(ROOT).unwrap();
        if custom {
            assert_eq!(driver.app.editor.view.rope(), "ab");
            assert_eq!(
                driver.app.editor.counts,
                Counts {
                    applied: 1,
                    actions: 1,
                    ..Default::default()
                }
            );
        } else {
            assert_eq!(ui.tree.text_edit(ui.root).unwrap().draft(), "ab");
        }
        for flag in [
            Some(SemanticsFlags::READ_ONLY),
            Some(SemanticsFlags::SECRET),
            None,
        ] {
            let stamp = publish(&mut driver);
            let ui = driver.session.surface_mut(ROOT).unwrap();
            if let Some(flag) = flag {
                ui.tree
                    .node_mut(ui.root)
                    .unwrap()
                    .set_semantics(Some(SemanticsNode::default().with(|s| s.flags = flag)))
                    .unwrap();
            } else {
                ui.tree.set_focus(None);
            }
            let response = send(
                &mut driver,
                events,
                stamp,
                InputEvent::TextCommit("bad".into()),
            );
            assert!(response.suppressed);
            assert_eq!(driver.app.editor.counts, Counts::default());
            let ui = driver.session.surface_mut(ROOT).unwrap();
            ui.tree
                .node_mut(ui.root)
                .unwrap()
                .set_semantics(None)
                .unwrap();
            ui.tree.set_focus(Some(ui.root));
            driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        }
    }
    let mut driver = open(events, proxy, true, EditorView::from_text("abc"));
    driver
        .app
        .editor
        .view
        .set_selection(fret_editor::SelectionSet::caret(3));
    driver.app.editor.rewrite_delete = true;
    #[cfg(target_os = "windows")]
    driver
        .session
        .windows
        .get_mut(&PRIMARY)
        .unwrap()
        .use_synthetic_winit_ime();
    let stamp = publish(&mut driver);
    driver.native_test_event(
        events,
        PRIMARY,
        WindowEvent::Ime(winit::event::Ime::DeleteSurrounding {
            before_bytes: 1,
            after_bytes: 0,
        }),
    );
    driver.app.editor.rewrite_delete = false;
    assert_eq!(driver.app.editor.counts.actions, 1);
    assert_eq!(driver.app.editor.counts.forwarded, 0);
    assert!(driver.session.windows[&PRIMARY].redraw_requests.get() > 0);
    assert_eq!(driver.app.editor.view.rope(), "ab");
    assert_eq!(driver.app.editor.counts.applied, 1);
    assert!(
        driver.session.windows[&PRIMARY]
            .surrounding_stamp()
            .is_none()
    );
    assert!(
        !driver.session.windows[&PRIMARY]
            .matches_ime_owner(stamp, driver.session.surface(ROOT).unwrap())
    );
    let next = publish(&mut driver);
    assert_ne!(next, stamp);
    assert_eq!(
        driver.session.windows[&PRIMARY].surrounding_stamp(),
        Some(next)
    );
    gamepad(&mut driver, events);
    pending(events, proxy);
}

fn gamepad(driver: &mut Driver<App>, events: &dyn ActiveEventLoop) {
    let stamp = publish(driver);
    let response = send(
        driver,
        events,
        stamp,
        InputEvent::ImePreedit {
            text: "拼".into(),
            selection_utf16: None,
        },
    );
    assert_delivery(driver, response);
    tabs(driver, events);
    let device = ActiveInputDevice::Gamepad;
    for seat in [SeatId(2), SeatId::PRIMARY] {
        for input in [
            InputEvent::GamepadNavigationHold {
                seat,
                direction: Some(NavDirection::Down),
            },
            InputEvent::GamepadButton {
                seat,
                button: fret_core::KeyCode::GamepadSouth,
                pressed: true,
                repeat: false,
            },
            InputEvent::Navigate {
                seat,
                device,
                direction: NavDirection::Down,
            },
            InputEvent::Confirm { seat, device },
            InputEvent::Cancel { seat, device },
        ] {
            let cancel = matches!(input, InputEvent::Cancel { .. });
            let response = driver.dispatch(events, PRIMARY, input);
            assert_eq!(response.ime_owned, seat == SeatId::PRIMARY);
            if seat == SeatId::PRIMARY {
                assert!(response.consumed);
            }
            assert_eq!(
                driver.app.editor.view.has_composition(),
                !cancel || seat != SeatId::PRIMARY
            );
        }
    }
}

fn pending(events: &dyn ActiveEventLoop, proxy: &HostEventProxy) {
    let mut store = EditorStore::new();
    let doc = store.open_document("a", SettlementMode::HostSettled);
    let key = store.open_view(doc).unwrap();
    let view =
        EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key).unwrap();
    let mut driver = open(events, proxy, true, view);
    let stamp = publish(&mut driver);
    let response = send(
        &mut driver,
        events,
        stamp,
        InputEvent::TextCommit("x".into()),
    );
    assert_delivery(&driver, response);
    assert!(
        driver
            .dispatch(events, PRIMARY, InputEvent::TextCommit("bad".into()))
            .consumed
    );
    let (window, surface, ui, text) = driver.session.active_mut(PRIMARY).unwrap();
    window.a11y.set_active(true);
    crate::session::window::publish_accessibility(
        &mut window.a11y,
        Some((surface, ui)),
        window.coordinates,
        (text, &mut driver.app),
        &mut None,
        Instant::now(),
        |make| {
            make();
        },
    );
    let request = accesskit::ActionRequest {
        target_tree: ui.tree_id,
        target_node: window.a11y.published_id(ui.root).unwrap(),
        action: accesskit::Action::ReplaceSelectedText,
        data: Some(accesskit::ActionData::Value("bad".into())),
    };
    let window_id = window.window.id();
    driver.handle_host_event(
        events,
        HostEvent::Accessibility {
            window_id,
            event: accesskit_xplat::WindowEvent::ActionRequested(request),
        },
    );
    assert_eq!(
        driver.app.editor.counts,
        Counts {
            applied: 1,
            actions: 2,
            forwarded: 1,
            proposals: 1,
            accessible: 1,
            ..Default::default()
        }
    );
    let view = &mut driver.app.editor.view;
    let Some(Ok(TransactionOutcome::Proposed(p))) = view.last_commit_result() else {
        panic!("missing proposal")
    };
    view.settle_host_proposal(p.proposal_id(), HostSettlementDecision::Rejected)
        .unwrap();
    assert_eq!(view.rope(), "a");
    let next = publish(&mut driver);
    assert_ne!(stamp, next);
    let response = send(
        &mut driver,
        events,
        next,
        InputEvent::TextCommit("y".into()),
    );
    assert_delivery(&driver, response);
    assert_eq!(driver.app.editor.counts.proposals, 1);
    let view = &mut driver.app.editor.view;
    let Some(Ok(TransactionOutcome::Proposed(p))) = view.last_commit_result() else {
        panic!("missing recovery proposal")
    };
    view.settle_host_proposal(
        p.proposal_id(),
        HostSettlementDecision::Applied {
            canonical: p.changes().clone(),
            revision: p.base_revision() + 1,
        },
    )
    .unwrap();
    assert_eq!(view.rope(), "ya");
    publish(&mut driver);
    let response = driver.dispatch(events, PRIMARY, InputEvent::TextCommit("z".into()));
    assert!(response.consumed && !response.suppressed);
    assert_eq!(driver.app.editor.counts.typed, 1);
    assert_eq!(driver.app.editor.counts.applied, 0);
    assert_eq!(driver.app.editor.counts.actions, 1);
    driver.app.bridge.take().unwrap().retire(
        driver.session.surface_mut(ROOT).unwrap(),
        &mut driver.app.editor,
    );
    assert_eq!(driver.app.editor.counts.retired, 1);
}

#[cfg(target_os = "windows")]
impl Driver<()> {
    pub(in crate::session) fn windows_ime_delivery(
        events: &dyn ActiveEventLoop,
        proxy: &HostEventProxy,
    ) {
        run(events, proxy);
        imm32_focus(events, proxy);
        imm32_packets(events, proxy);
        Self::native_dock_escape(events, proxy);
    }
}

#[cfg(target_os = "windows")]
fn imm32_packets(events: &dyn ActiveEventLoop, proxy: &HostEventProxy) {
    use fret_platform_windows::{Win32ImeEvent, attribute_clauses};
    for in_target in [true, false] {
        let mut driver = open(events, proxy, true, EditorView::from_text("abc"));
        publish(&mut driver);
        driver.app.editor.move_in_target = in_target;
        driver.app.editor.move_after_mark = !in_target;
        let (window, _, ui, _) = driver.session.active_mut(PRIMARY).unwrap();
        let (_, disabled) = window.arm_imm32(
            ui,
            [
                Win32ImeEvent::Preedit {
                    text: "ni".into(),
                    selection_utf16: Some([2; 2]),
                    clauses: vec![],
                },
                Win32ImeEvent::Commit("late".into()),
            ],
        );
        driver.drain_all_windows_ime(events);
        assert!(disabled.get());
        assert_eq!(driver.app.editor.counts.applied, 1);
        assert_eq!(driver.app.editor.counts.actions, 1);
        assert_eq!(driver.app.editor.view.rope(), "abc");
        assert_eq!(driver.app.editor.view.selection().primary().head, 2);
    }
    for custom in [false, true] {
        for commit in [false, true] {
            let mut driver = open(events, proxy, custom, EditorView::default());
            publish(&mut driver);
            let (window, _, ui, _) = driver.session.active_mut(PRIMARY).unwrap();
            let mut packets = vec![Win32ImeEvent::Preedit {
                text: "ni".into(),
                selection_utf16: Some([0, 2]),
                clauses: attribute_clauses("ni", &[1, 1]),
            }];
            if commit {
                packets.push(Win32ImeEvent::Commit("你".into()));
            }
            packets.push(Win32ImeEvent::Cancel);
            window.arm_imm32(ui, packets);
            driver.drain_all_windows_ime(events);
            let ui = driver.session.surface(ROOT).unwrap();
            assert!(!ui.has_active_ime());
            let expected = if commit { "你" } else { "" };
            if custom {
                assert_eq!(driver.app.editor.view.rope(), expected);
                assert_eq!(driver.app.editor.counts.applied, 2);
            } else {
                assert_eq!(ui.tree.text_edit(ui.root).unwrap().draft(), expected);
            }
            assert_eq!(driver.app.editor.counts.actions, 2);
            assert_eq!(driver.app.editor.counts.forwarded, 0);
        }
    }

    let mut store = EditorStore::new();
    let doc = store.open_document("a", SettlementMode::HostSettled);
    let key = store.open_view(doc).unwrap();
    let view =
        EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key).unwrap();
    let mut driver = open(events, proxy, true, view);
    publish(&mut driver);
    let (window, _, ui, _) = driver.session.active_mut(PRIMARY).unwrap();
    let packets = ["x", "late"].map(|text| Win32ImeEvent::Commit(text.into()));
    let (_, disabled) = window.arm_imm32(ui, packets);
    driver.drain_all_windows_ime(events);
    assert!(disabled.get());
    assert_eq!(driver.app.editor.counts.applied, 1);
    assert!(driver.app.editor.view.has_pending_host_proposals());
}

#[cfg(target_os = "windows")]
fn imm32_focus(events: &dyn ActiveEventLoop, proxy: &HostEventProxy) {
    use super::helpers::{SIBLING, button};
    use dockspace::{Axis, DockLayout, DockNode, ItemId};
    use fret_core::behaviors::{KeepLifecycle, Layer, LayerKind, OpenPresentation};
    for blocked in [None, Some(false), Some(true)] {
        let mut tree = UiTree::new();
        let node = tree.spawn(
            NodeKind::Text("old".into()),
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        );
        tree.set_text_input(node, Some(Default::default()));
        let ui = HostedSurface::new(tree, Default::default(), Default::default(), node);
        let mut session = Driver::<()>::native_test_session(ui);
        assert!(session.add_tab(SIBLING, button(), KeepLifecycle::Keep));
        let layout = DockNode::equal_split(
            Axis::Horizontal,
            [ROOT, SIBLING].map(|s| DockNode::pane(ItemId::try_new(s.0).unwrap())),
        )
        .unwrap();
        session.set_dockspace(DockLayout::single(layout)).unwrap();
        let mut driver = Driver::open_native_test_window(session, (), events, proxy);
        driver.session.windows.get_mut(&PRIMARY).unwrap().revealed = true;
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
        let (window, surface, ui, _) = driver.session.active_mut(PRIMARY).unwrap();
        assert_eq!(surface, ROOT);
        ui.tree.set_focus(Some(node));
        assert!(ui.tree.set_text_selection_utf16(node, [0, 3]));
        assert!(
            ui.tree
                .set_marked_text_utf16(node, node, None, "文", [1; 2])
        );
        let (calls, disabled) = window.arm_imm32(ui, []);
        tabs(&mut driver, events);
        assert_eq!(calls.get(), 0);
        assert!(!disabled.get());
        assert!(
            driver
                .session
                .surface(ROOT)
                .unwrap()
                .tree
                .text_commit_is_ime(node)
        );
        if let Some(modal) = blocked {
            if modal {
                let ui = driver.session.surface_mut(SIBLING).unwrap();
                let panel = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
                ui.tree
                    .open_presentation(OpenPresentation::surface(
                        ui.root,
                        Layer::new(panel, LayerKind::Modal),
                    ))
                    .unwrap();
            } else {
                let dock = driver.session.dock.as_mut().unwrap();
                let frame = &dock.presented.as_ref().unwrap().surface;
                let id = frame.layout().all_splitters().next().unwrap().id;
                assert!(
                    dock.input
                        .focus_splitter(&mut dock.dock, frame, SeatId::PRIMARY, id)
                        .unwrap()
                );
            }
            assert!(driver.session.ime_blocked(PRIMARY));
            // Exercise redraw directly so the pre-event queue drain cannot mask a completion.
            driver.redraw(events, PRIMARY).unwrap();
            assert_eq!(calls.get(), 0);
            let window = &driver.session.windows[&PRIMARY];
            assert!(window.has_windows_ime());
            window.redraw_requests.set(0);
            for _ in 0..8 {
                driver.drain_all_windows_ime(events);
            }
            assert_eq!(driver.session.windows[&PRIMARY].redraw_requests.get(), 0);
            if !modal {
                use winit::application::ApplicationHandler;
                // Settle the cancellation and any outstanding frame requests first.
                driver.about_to_wait(events);
                driver.redraw(events, PRIMARY).unwrap();
                driver.session.windows[&PRIMARY].redraw_requests.set(0);
                for _ in 0..8 {
                    assert!(driver.session.ime_blocked(PRIMARY));
                    driver.about_to_wait(events);
                }
                assert_eq!(driver.session.windows[&PRIMARY].redraw_requests.get(), 0);
            }
        } else {
            driver.change_dock_focus(events, Some(SIBLING));
            assert_eq!(calls.get(), 1);
            assert_eq!(driver.session.windows[&PRIMARY].active, Some(SIBLING));
        }
        assert!(disabled.get());
        let ui = driver.session.surface(ROOT).unwrap();
        assert!(!ui.tree.text_commit_is_ime(node));
        assert_eq!(
            ui.tree.text_edit(node).unwrap().draft(),
            if blocked.is_some() { "old" } else { "final" }
        );
    }
}

fn tabs<A: HostApp>(driver: &mut Driver<A>, events: &dyn ActiveEventLoop) {
    use winit::{
        event::ElementState::*,
        keyboard::{Key, NamedKey},
    };
    for (ctrl, shift) in [(false, false), (true, false), (false, true)] {
        for (state, repeat) in [(Pressed, false), (Pressed, true), (Released, false)] {
            driver.route_key(
                events,
                PRIMARY,
                crate::session::NativeKey {
                    key: &Key::Named(NamedKey::Tab),
                    key_without_modifiers: None,
                    physical_key: None,
                    state,
                    repeat,
                    text: None,
                    modifiers: fret_core::Modifiers {
                        ctrl,
                        shift,
                        ..Default::default()
                    },
                    right_alt: false,
                    is_synthetic: false,
                },
            );
        }
        assert!(driver.session.surface(ROOT).unwrap().has_active_ime());
    }
}

#[cfg(any(
    target_os = "linux",
    all(target_os = "macos", panic = "abort", feature = "native-ime-replay")
))]
#[test]
#[ignore = "requires a native display and the main thread on AppKit"]
fn native_ime_delivery() {
    use winit::{application::ApplicationHandler, event_loop::EventLoop, window::WindowId};
    struct Probe(HostEventProxy);
    impl ApplicationHandler for Probe {
        fn can_create_surfaces(&mut self, events: &dyn ActiveEventLoop) {
            run(events, &self.0);
            Driver::<()>::native_dock_escape(events, &self.0);
            events.exit();
        }
        fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}
    }
    let mut builder = EventLoop::builder();
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_any_thread(true).with_x11();
    }
    let mut events = builder.build().unwrap();
    let (proxy, _receiver) = HostEventProxy::channel(events.create_proxy());
    events
        .run_on_demand_ext()
        .unwrap()
        .run_app_on_demand(&mut Probe(proxy))
        .unwrap();
}
