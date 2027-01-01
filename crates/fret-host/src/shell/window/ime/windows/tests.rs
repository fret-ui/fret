use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use super::super::ime_input;
use crate::session::input::dispatch_surface_input_at;
use fret_core::{ChangeSource, KeyCode, KeyStroke, NodeId};
use fret_render::Rect;
use winit::event::Ime;

use super::super::ime_session_tests::editors_with_text;
use super::*;

const SURFACE: SurfaceId = SurfaceId::ROOT;

#[derive(Debug, PartialEq)]
enum Update {
    Enable(Option<PhysicalRect>),
    Area(Option<PhysicalRect>),
    Disable,
}

#[derive(Default)]
struct FakeIme {
    calls: Rc<Cell<usize>>,
    disabled: Rc<Cell<bool>>,
    stamp: [u64; 4],
    on_complete: Option<String>,
    cancel_on_complete: bool,
    updates: Vec<Update>,
    events: VecDeque<([u64; 4], Win32ImeEvent)>,
}

impl FakeIme {
    fn queue(&mut self, event: Win32ImeEvent) {
        self.events.push_back((self.stamp, event));
    }
}

impl WindowsImeSeam for FakeIme {
    fn complete_imm32(&mut self) {
        self.calls.set(self.calls.get() + 1);
        if let Some(text) = self.on_complete.take() {
            self.queue(Win32ImeEvent::Commit(text));
        }
        if std::mem::take(&mut self.cancel_on_complete) {
            self.queue(Win32ImeEvent::Cancel);
        }
    }
    fn pop_stamped(&mut self) -> Option<([u64; 4], Win32ImeEvent)> {
        self.events.pop_front()
    }
    fn set_stamp(&mut self, stamp: [u64; 4]) {
        self.stamp = stamp;
    }
    fn enable(&mut self, area: Option<PhysicalRect>) -> bool {
        self.updates.push(Update::Enable(area));
        self.queue(Win32ImeEvent::Enabled);
        true
    }

    fn disable(&mut self) -> bool {
        self.disabled.set(true);
        self.events.clear();
        self.updates.push(Update::Disable);
        true
    }

    fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool {
        self.updates.push(Update::Area(area));
        true
    }
}

fn open(ui: &HostedSurface) -> (ImeCache, FakeIme) {
    let mut cache = ImeCache::default();
    let mut platform = FakeIme::default();
    assert!(cache.settle_windows_target((SURFACE, ui), None, &mut platform));
    assert_eq!(
        platform.pop_stamped().map(|(_, e)| e),
        Some(Win32ImeEvent::Enabled)
    );
    assert!(cache.accepts_phase(ImeWindowEvent::Enabled));
    (cache, platform)
}

fn draft_and_selection(ui: &HostedSurface, node: NodeId) -> Option<(&str, [usize; 2])> {
    let edit = ui.tree.text_edit(node)?;
    let [a, b] = edit.selection_bytes();
    Some((
        edit.draft(),
        [edit.utf16_at_byte(a)?, edit.utf16_at_byte(b)?],
    ))
}

#[test]
fn imm32_candidate_area_uses_fractional_client_mapping_and_the_presented_pane_clip() {
    let mapping = SurfaceMapping::new(
        [230.0, 160.0],
        Rect::new(12.0, 19.0, 200.0, 120.0),
        1.25,
        1.625,
        [0.0; 4],
    );
    let (_, _, [node, _]) = editors_with_text("editor");
    let mut query = ImeQuery {
        node,
        purpose: fret_core::ImePurpose::Normal,
        cursor_area: Rect::new(3.25, 2.0, 0.75, 9.0),
        clipped: false,
        marked_range_utf16: None,
    };
    let mut pane = fret_dockspace::PanePlacement::new(
        dockspace::SurfaceId::const_new::<1>(),
        dockspace::ItemId::try_new(1).unwrap(),
        Rect::new(20.0, 10.0, 70.0, 60.0),
        Rect::new(20.0, 10.0, 70.0, 60.0),
    );
    assert_eq!(
        candidate_area(query.clone(), mapping, Some(pane)),
        Some(PhysicalRect {
            left: 49,
            top: 38,
            right: 51,
            bottom: 54
        })
    );
    let mut clip = pane.clip();
    clip.x = 30.0;
    pane =
        fret_dockspace::PanePlacement::new(pane.surface(), pane.item(), pane.layout_bounds(), clip);
    assert_eq!(candidate_area(query.clone(), mapping, Some(pane)), None);
    query.clipped = true;
    assert_eq!(candidate_area(query, mapping, None), None);
}

#[test]
fn ime_imm32_reentrant_completion_and_queued_blur_commit_only_reach_the_owner() {
    for queued in [false, true] {
        let (mut ui, mut text, [old, next]) = editors_with_text("old");
        assert!(ui.tree.set_text_selection_utf16(old, [0, 3]));
        let mut cache = ImeCache::default();
        let mut platform = FakeIme::default();
        assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
        assert_eq!(
            platform.pop_stamped().map(|(_, e)| e),
            Some(Win32ImeEvent::Enabled)
        );
        assert!(cache.accepts_phase(ImeWindowEvent::Enabled));
        let preedit = Ime::Preedit("draft".into(), Some((5, 5)));
        assert!(cache.admit_event(SURFACE, &ui, &preedit).is_some());
        let response = dispatch_surface_input_at(
            &mut ui,
            &ime_input(preedit).unwrap(),
            fret_core::InputOrigin::Real,
            None,
            (None, None),
            Instant::now(),
            |_| None,
        );
        assert!(response.consumed && ui.tree.text_commit_is_ime(old));
        cache.imm_document = cache.stamp(SURFACE, &ui);
        if queued {
            platform.queue(Win32ImeEvent::Commit("finished".into()));
        } else {
            platform.on_complete = Some("finished".into());
        }
        platform
            .events
            .push_front(([0; 4], Win32ImeEvent::Commit("wrong token".into())));
        assert!(cache.drain_imm32_completion(&mut ui, &mut platform, &mut (), &mut text));
        assert_eq!(ui.tree.text_edit(old).unwrap().draft(), "finished");
        cache.retire(|_| platform.disable());
        if queued {
            assert!(cache.imm_document.is_none());
            assert_eq!(platform.updates.last(), Some(&Update::Disable));
            dispatch_surface_input_at(
                &mut ui,
                &InputEvent::WindowFocus(false),
                fret_core::InputOrigin::Real,
                None,
                (None, None),
                Instant::now(),
                |_| None,
            );
        } else {
            assert!(ui.tree.set_focus_in(ui.root, next));
        }
        assert_eq!(ui.tree.text_edit(old).unwrap().draft(), "finished");
        assert_eq!(ui.tree.text_edit(next).unwrap().draft(), "second");
        assert!(platform.events.is_empty());
    }
}

#[test]
fn synchronous_cancel_before_blur_preserves_only_a_preceding_result() {
    for result in [None, Some("finished")] {
        let (mut ui, mut text, [old, next]) = editors_with_text("old");
        assert!(ui.tree.set_text_selection_utf16(old, [0, 3]));
        let (mut cache, mut platform) = open(&ui);
        let stamp = cache.imm_document.unwrap();
        let event = ime_input(Ime::Preedit("draft".into(), None)).unwrap();
        let applied = stamp
            .apply_ime_input_with_target(&mut ui, &mut (), &mut text, &event, &[])
            .unwrap();
        assert!(
            cache
                .record_imm32_input(&ui, stamp, &event, applied)
                .shadow_valid
        );
        assert!(ui.tree.text_commit_is_ime(old));
        platform.on_complete = result.map(str::to_owned);
        platform.cancel_on_complete = true;
        assert!(cache.drain_imm32_completion(&mut ui, &mut platform, &mut (), &mut text));
        assert!(!ui.tree.text_commit_is_ime(old));
        assert!(platform.events.is_empty());
        assert!(ui.tree.set_focus_in(ui.root, next));
        assert_eq!(
            ui.tree.text_edit(old).unwrap().draft(),
            result.unwrap_or("old")
        );
        assert_eq!(ui.tree.text_edit(next).unwrap().draft(), "second");
    }
}

#[test]
fn empty_preedit_requires_a_reserved_target_only_when_already_composing() {
    use fret_editor::{SelectionRange, SelectionSet};
    for (composing, reset) in [
        (false, None),
        (true, None),
        (true, Some(SelectionRange::caret(3))),
        (true, Some(SelectionRange::new(0, 1))),
    ] {
        let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
        let (mut cache, mut platform) = open(&ui);
        if composing {
            let stamp = cache.imm_document.unwrap();
            let event = ime_input(Ime::Preedit("ni".into(), None)).unwrap();
            let applied = stamp
                .apply_ime_input_with_target(&mut ui, &mut app, &mut text, &event, &[])
                .unwrap();
            assert!(
                cache
                    .record_imm32_input(&ui, stamp, &event, applied)
                    .shadow_valid
            );
        }
        let stamp = cache.imm_document.unwrap();
        let clear = ime_input(Ime::Preedit(String::new(), None)).unwrap();
        let applied = stamp
            .apply_ime_input_with_target(&mut ui, &mut app, &mut text, &clear, &[])
            .unwrap();
        if let Some(selection) = reset {
            // The custom target clears the mark but also releases its reservation.
            app.0.set_selection(SelectionSet::single(selection));
            app.sync_custom_ime(SURFACE, &mut ui, &mut text);
            assert!(!ui.custom_ime().unwrap().is_composing());
        }
        let result = cache.record_imm32_input(&ui, stamp, &clear, applied);
        assert_eq!(result.shadow_valid, reset.is_none());
        if reset.is_some() {
            platform.queue(Win32ImeEvent::Commit("late".into()));
            assert!(!cache.drain_imm32_completion(&mut ui, &mut platform, &mut app, &mut text));
            cache.retire(|_| platform.disable());
            assert!(cache.pop_current(&mut platform).is_none());
            assert!(
                cache
                    .admit_event(SURFACE, &ui, &Ime::Commit("late".into()))
                    .is_none()
            );
            assert_eq!(app.0.rope(), "x|x");
        }
    }
}

#[test]
fn imm32_queued_completion_does_not_own_an_updated_mark() {
    let (mut ui, mut text, [node, _]) = editors_with_text("");
    let mut cache = ImeCache::default();
    let mut platform = FakeIme::default();
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(cache.accepts_phase(ImeWindowEvent::Enabled));
    assert!(
        ui.tree
            .set_marked_text_utf16(ui.root, node, None, "A", [1; 2])
    );
    cache.imm_document = cache.stamp(SURFACE, &ui);
    platform.queue(Win32ImeEvent::Commit("late".into()));
    assert!(
        ui.tree
            .set_marked_text_utf16(ui.root, node, None, "B", [1; 2])
    );
    assert!(cache.matches_owner(cache.imm_document.unwrap(), &ui));
    assert!(!cache.drain_imm32_completion(&mut ui, &mut platform, &mut (), &mut text));
    assert_eq!(platform.calls.get(), 0);
    assert_eq!(draft_and_selection(&ui, node), Some(("B", [1; 2])));
    assert!(ui.tree.text_commit_is_ime(node));
}

#[test]
fn ime_imm32_stale_revision_does_not_request_completion() {
    let (mut ui, mut text, [old, next]) = editors_with_text("old");
    let mut cache = ImeCache::default();
    let mut platform = FakeIme {
        on_complete: Some("late".into()),
        ..Default::default()
    };
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(cache.accepts_phase(ImeWindowEvent::Enabled));
    assert!(ui.tree.set_text_selection_utf16(old, [0, 1]));
    assert!(!cache.drain_imm32_completion(&mut ui, &mut platform, &mut (), &mut text));
    platform.queue(Win32ImeEvent::Commit("stale".into()));
    assert!(!cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(ui.tree.set_focus_in(ui.root, next));
    assert!(!cache.drain_imm32_completion(&mut ui, &mut platform, &mut (), &mut text));
    assert!(platform.on_complete.is_some());
    assert_eq!(ui.tree.text_edit(next).unwrap().draft(), "second");
}

#[test]
fn imm32_confirm_handoff_is_identical_for_builtin_and_editor_view() {
    fn exercise(
        mut ui: HostedSurface,
        mut text: TextLayoutCache,
        mut app: impl HostApp,
        key: KeyCode,
    ) {
        let (mut cache, _) = open(&ui);
        let now = Instant::now();
        let terminal = if key == KeyCode::Escape { "" } else { "文" };
        for packet in [
            Ime::Preedit("拼".into(), None),
            Ime::Commit(terminal.into()),
        ] {
            let stamp = cache.admit_event(SURFACE, &ui, &packet).unwrap();
            let target = cache.target.unwrap();
            cache.confirm_keys.observe(
                target,
                &packet,
                target.owner.composing(&ui),
                now,
                "windows",
            );
            let event = ime_input(packet).unwrap();
            let applied = stamp
                .apply_ime_input_with_target(&mut ui, &mut app, &mut text, &event, &[])
                .unwrap();
            let result = cache.record_imm32_input(&ui, stamp, &event, applied);
            assert!(result.shadow_valid);
        }
        let stroke = KeyStroke::logical(key, Default::default());
        let down = InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        };
        assert!(cache.owns_key(SURFACE, &mut ui, &down, now));
        let repeat = InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: true,
        };
        assert!(cache.owns_key(SURFACE, &mut ui, &repeat, now));
        assert!(cache.owns_key(SURFACE, &mut ui, &InputEvent::KeyUp { stroke }, now));
        assert!(!cache.owns_key(SURFACE, &mut ui, &down, now));
        assert!(!ui.ime_owns_input(&down));
    }
    for key in [KeyCode::Escape, KeyCode::Enter, KeyCode::NumpadEnter] {
        let (ui, text, _) = editors_with_text("x|x");
        exercise(ui, text, (), key.clone());
        let (ui, text, app, _) = super::super::ime_session_tests::linked_editor(0);
        exercise(ui, text, app, key);
    }
}

#[test]
fn ime_real_windows_adapter_publishes_and_releases_a_hidden_hwnd() {
    use winit::{
        application::ApplicationHandler,
        event::WindowEvent,
        event_loop::{ActiveEventLoop, EventLoop},
        platform::windows::EventLoopBuilderExtWindows,
        window::{WindowAttributes, WindowId},
    };
    struct Probe(bool, crate::session::HostEventProxy);
    impl ApplicationHandler for Probe {
        fn can_create_surfaces(&mut self, events: &dyn ActiveEventLoop) {
            let window = events
                .create_window(WindowAttributes::default().with_visible(false))
                .unwrap();
            let hwnd = super::super::super::window_seam::win32_handle(window.as_ref()).unwrap();
            let mut platform = WindowsIme::new(hwnd).unwrap();
            let (ui, _, _) = editors_with_text("public");
            let mut cache = ImeCache::default();
            assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
            assert!(cache.handoff.is_enabled());
            assert!(WindowsIme::new(hwnd).is_none());
            cache.retire(|_| platform.disable());
            drop(platform);
            assert!(WindowsIme::new(hwnd).is_some());
            blur_completes_before_release(events, self.1.clone(), window.into());
            #[cfg(feature = "backend-cpu")]
            crate::session::Driver::<()>::windows_ime_delivery(events, &self.1);
            self.0 = true;
            events.exit();
        }
        fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}
    }
    let mut events = EventLoop::builder().with_any_thread(true).build().unwrap();
    let (proxy, _receiver) = crate::session::HostEventProxy::channel(events.create_proxy());
    let mut probe = Probe(false, proxy);
    events
        .run_on_demand_ext()
        .unwrap()
        .run_app_on_demand(&mut probe)
        .unwrap();
    assert!(probe.0);
}

// Run the real Focused(false) handler on the hidden HWND. Only the synchronous
// completion callback is simulated, so the initial queue drain sees no result.
fn blur_completes_before_release(
    events: &dyn winit::event_loop::ActiveEventLoop,
    proxy: crate::session::HostEventProxy,
    window: std::sync::Arc<dyn winit::window::Window>,
) {
    use crate::HostWindowId;
    use crate::session::{Driver, HostConfig, HostSession};
    use winit::application::ApplicationHandler;
    let (mut ui, _, [old, next]) = editors_with_text("old");
    assert!(ui.tree.set_text_selection_utf16(old, [0, 3]));
    let config = HostConfig::new("IME blur", 240, 80);
    let access =
        super::super::super::accessibility::attach(events, window.as_ref(), proxy).unwrap();
    let native = window.id();
    let mut host = NativeWindow::new(window, access, (&config).into());
    host.active = Some(SURFACE);
    let mut platform = FakeIme {
        on_complete: Some("final".into()),
        ..Default::default()
    };
    assert!(
        host.ime
            .settle_windows_target((SURFACE, &ui), None, &mut platform)
    );
    host.windows_ime = Some(Box::new(platform));
    let mut session = HostSession::new(config, ui);
    let id = HostWindowId::PRIMARY;
    session.native.insert(native, id);
    session.windows.insert(id, host);
    let mut driver = Driver::new(session, ());
    driver.window_event(events, native, winit::event::WindowEvent::Focused(false));
    assert!(driver.session.windows[&id].ime.imm_document.is_none());
    let ui = driver.session.surface_mut(SURFACE).unwrap();
    assert!(!ui.tree.window_has_focus(ui.root));
    assert_eq!(ui.tree.text_edit(old).unwrap().draft(), "final");
    assert_eq!(ui.tree.text_edit(next).unwrap().draft(), "second");
}

#[test]
fn imm32_rich_editor_replaces_the_directed_selection() {
    let (mut ui, mut text, mut app) = super::super::ime_session_tests::rich_editor();
    let block = app.0.state().editable_at(0).unwrap().id();
    app.0
        .set_selection(
            fret_rich_doc::DocPoint::new(block, 2),
            fret_rich_doc::DocPoint::new(block, 0),
        )
        .unwrap();
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    let node = ui.custom_ime().unwrap().node();
    let event = InputEvent::ImePreedit {
        text: "ni".into(),
        selection_utf16: None,
    };
    let req = crate::text_surface::ime_request(ui.custom_ime().unwrap(), &event).unwrap();
    assert!(matches!(
        req,
        fret_core::text::TextInputRequest::SetMarkedText {
            replace_range_utf16: None,
            ..
        }
    ));

    let mut cache = ImeCache {
        target: ImeTarget::current(SURFACE, &ui),
        occupant: ui.tree.occupant_id(node),
        ..Default::default()
    };
    cache.handoff.enabled_for(cache.target);
    let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
    cache.imm_document = Some(stamp);
    cache.windows_stamp = Some(stamp.token());
    let outcome = stamp
        .apply_ime_input_with_target(&mut ui, &mut app, &mut text, &event, &[])
        .unwrap();
    assert!(
        cache
            .record_imm32_input(&ui, stamp, &event, outcome)
            .shadow_valid
    );
    assert_eq!(ui.custom_ime().unwrap().surrounding_text(), "nitail");
    let mut platform = FakeIme {
        stamp: stamp.token(),
        on_complete: Some("你".into()),
        ..Default::default()
    };
    assert!(cache.drain_imm32_completion(&mut ui, &mut platform, &mut app, &mut text));
    assert_eq!(app.0.state().editable_at(0).unwrap().text(), "你tail");
}

#[test]
fn linked_imm32_completion_advances_the_same_document() {
    let id = SurfaceId::ROOT;
    for primary in [Some(0), Some(1), None] {
        let (mut ui, mut text, mut app, node) = primary.map_or_else(
            super::super::ime_session_tests::hosted_linked_editor,
            super::super::ime_session_tests::linked_editor,
        );
        let event = InputEvent::ImePreedit {
            text: "拼".into(),
            selection_utf16: None,
        };
        let req = crate::text_surface::ime_request(ui.custom_ime().unwrap(), &event).unwrap();
        app.custom_text_input(id, &mut ui, node, req).unwrap();
        app.sync_custom_ime(id, &mut ui, &mut text);
        let mut cache = ImeCache {
            target: ImeTarget::current(id, &ui),
            occupant: ui.tree.occupant_id(node),
            ..Default::default()
        };
        cache.handoff.enabled_for(cache.target);
        let stamp = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
        cache.imm_document = Some(stamp);
        cache.windows_stamp = Some(stamp.token());
        let mut platform = FakeIme {
            stamp: stamp.token(),
            on_complete: Some("值🚀".into()),
            ..Default::default()
        };
        assert!(cache.drain_imm32_completion(&mut ui, &mut platform, &mut app, &mut text));
        let next = cache.imm_document.unwrap();
        assert_ne!(stamp.doc_revision, next.doc_revision);
        assert_eq!(cache.stamp(id, &ui), Some(next));
        assert_eq!(next.ime_session_epoch, stamp.ime_session_epoch);
        assert_eq!(app.0.rope(), "值🚀|值🚀");
    }
}

#[test]
fn pending_imm32_completion_drops_queued_ranges_without_cancelling_proposal() {
    let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::hosted_linked_editor();
    app.defer_settlement();
    let mut platform = FakeIme {
        on_complete: Some("stale".into()),
        ..Default::default()
    };
    let mut cache = ImeCache::default();
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    platform.queue(Win32ImeEvent::Commit("q".into()));
    assert!(cache.drain_imm32_completion(&mut ui, &mut platform, &mut app, &mut text));
    assert!(cache.imm_document.is_none());
    assert!(cache.pop_current(&mut platform).is_none());
    assert!(ui.custom_ime().unwrap().pending);
    assert!(app.0.has_pending_host_proposals());
}

#[cfg(feature = "backend-cpu")]
impl NativeWindow {
    pub(in crate::session) fn arm_imm32(
        &mut self,
        ui: &HostedSurface,
        queued: impl IntoIterator<Item = Win32ImeEvent>,
    ) -> (Rc<Cell<usize>>, Rc<Cell<bool>>) {
        self.invalidate_ime_session();
        self.ime.finish_event_batch();
        let mut ime = FakeIme {
            on_complete: Some("final".into()),
            ..Default::default()
        };
        let calls = (ime.calls.clone(), ime.disabled.clone());
        assert!(
            self.ime
                .settle_windows_target((SURFACE, ui), None, &mut ime)
        );
        for event in queued {
            ime.queue(event);
        }
        self.windows_ime = Some(Box::new(ime));
        calls
    }
}

#[test]
fn imm32_clamped_mark_releases_typing_and_next_composition() {
    let (mut ui, mut text, [node, _]) = editors_with_text("");
    ui.tree.set_text_input(
        node,
        Some(fret_core::text::TextEditConfig::default().with(|c| c.max_length = Some(1))),
    );
    let mut cache = ImeCache::default();
    let mut platform = FakeIme::default();
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(cache.accepts_phase(ImeWindowEvent::Enabled));
    let stamp = cache.stamp(SURFACE, &ui).unwrap();
    let packet = ime_input(Ime::Preedit("ab".into(), None)).unwrap();
    let outcome = stamp
        .apply_ime_input_with_target(&mut ui, &mut (), &mut text, &packet, &[])
        .unwrap();
    let mut result = cache.record_imm32_input(&ui, stamp, &packet, outcome);
    result.capture(&ui);
    assert!(!result.shadow_valid);
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "a");
    result.written.unwrap().discard_mark(&mut ui);
    assert!(!ui.tree.text_commit_is_ime(node));
    assert!(
        ui.tree
            .insert_text(ui.root, node, "x", ChangeSource::Keyboard)
    );
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "x");
    assert!(ui.tree.set_text_selection_utf16(node, [0, 1]));
    let (mut cache, _) = open(&ui);
    for packet in [Ime::Preedit("n".into(), None), Ime::Commit("你".into())] {
        let stamp = cache.admit_event(SURFACE, &ui, &packet).unwrap();
        let event = ime_input(packet).unwrap();
        let applied = stamp
            .apply_ime_input_with_target(&mut ui, &mut (), &mut text, &event, &[])
            .unwrap();
        let result = cache.record_imm32_input(&ui, stamp, &event, applied);
        assert!(result.shadow_valid);
    }
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "你");
}

#[test]
fn imm32_completion_trailing_cancel_does_not_cancel_new_composition_started_in_commit() {
    use fret_core::text::{TextInputError, TextInputRequest};
    struct RecomposeOnCommit(super::super::ime_session_tests::LinkedApp);
    impl HostApp for RecomposeOnCommit {
        fn sync_custom_ime(
            &mut self,
            surface: SurfaceId,
            ui: &mut HostedSurface,
            text: &mut TextLayoutCache,
        ) {
            self.0.sync_custom_ime(surface, ui, text);
        }
        fn custom_text_input(
            &mut self,
            surface: SurfaceId,
            ui: &mut HostedSurface,
            node: NodeId,
            request: TextInputRequest,
        ) -> Result<TextInputOutcome, TextInputError> {
            let outcome = self.0.custom_text_input(surface, ui, node, request)?;
            if matches!(outcome, TextInputOutcome::Applied) {
                let caret = self.0.0.selection().primary().head;
                self.0
                    .0
                    .ime_set_preedit(Some(fret_editor::ActivePreedit::new(caret, "新", 3..3)))
                    .unwrap();
            }
            Ok(outcome)
        }
    }
    let id = SurfaceId::ROOT;
    let (mut ui, mut text, mut app, node) = super::super::ime_session_tests::linked_editor(0);
    let event = InputEvent::ImePreedit {
        text: "旧".into(),
        selection_utf16: None,
    };
    let req = crate::text_surface::ime_request(ui.custom_ime().unwrap(), &event).unwrap();
    app.custom_text_input(id, &mut ui, node, req).unwrap();
    app.sync_custom_ime(id, &mut ui, &mut text);
    let mut cache = ImeCache {
        target: ImeTarget::current(id, &ui),
        occupant: ui.tree.occupant_id(node),
        ..Default::default()
    };
    cache.handoff.enabled_for(cache.target);
    let stamp = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
    cache.imm_document = Some(stamp);
    cache.windows_stamp = Some(stamp.token());
    let mut platform = FakeIme {
        stamp: stamp.token(),
        on_complete: Some("完".into()),
        cancel_on_complete: true,
        ..Default::default()
    };
    let mut wrapped = RecomposeOnCommit(app);
    assert!(cache.drain_imm32_completion(&mut ui, &mut platform, &mut wrapped, &mut text));
    assert!(cache.imm_document.is_none());
    assert!(platform.disabled.get());
    assert!(ui.custom_ime().unwrap().is_composing());
    assert_eq!(
        ui.custom_ime().unwrap().projection.marked_text(),
        Some("新")
    );
}
