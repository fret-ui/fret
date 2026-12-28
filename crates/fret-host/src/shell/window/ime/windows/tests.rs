use std::collections::VecDeque;

use fret_core::{KeyCode, KeyStroke};
use fret_render::Rect;

use super::super::ime_session_tests::editors_with_text;
use super::*;

const SURFACE: SurfaceId = SurfaceId::ROOT;

#[derive(Debug, PartialEq)]
enum Update {
    Surrounding(String, [usize; 2]),
    Enable(Option<PhysicalRect>),
    Area(Option<PhysicalRect>),
    Disable,
}

struct FakeIme {
    tsf: bool,
    fallback_on_enable: bool,
    on_complete: Option<String>,
    updates: Vec<Update>,
    events: VecDeque<Win32ImeEvent>,
}

impl Default for FakeIme {
    fn default() -> Self {
        Self {
            tsf: true,
            fallback_on_enable: false,
            on_complete: None,
            updates: Vec::new(),
            events: VecDeque::new(),
        }
    }
}

impl Imm32Completion for FakeIme {
    fn complete_imm32(&mut self) {
        assert!(!self.tsf);
        if let Some(text) = self.on_complete.take() {
            self.events.push_back(Win32ImeEvent::Commit(text));
        }
    }
    fn pop_event(&mut self) -> Option<Win32ImeEvent> {
        self.events.pop_front()
    }
}

impl WindowsImeSeam for FakeIme {
    fn set_stamp(&mut self, _: [u64; 4]) {}
    fn supports_surrounding_text(&self) -> bool {
        self.tsf
    }

    fn enable(&mut self, area: Option<PhysicalRect>) -> bool {
        self.updates.push(Update::Enable(area));
        self.tsf &= !self.fallback_on_enable;
        self.events.push_back(Win32ImeEvent::Enabled);
        true
    }

    fn disable(&mut self) -> bool {
        self.updates.push(Update::Disable);
        true
    }

    fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool {
        self.updates.push(Update::Area(area));
        true
    }

    fn set_surrounding(&mut self, draft: &str, selection_utf16: [usize; 2]) -> bool {
        self.updates
            .push(Update::Surrounding(draft.into(), selection_utf16));
        true
    }
}

fn open(ui: &HostedSurface) -> (ImeCache, FakeIme) {
    let mut cache = ImeCache::default();
    let mut platform = FakeIme::default();
    assert!(cache.settle_windows_target((SURFACE, ui), None, &mut platform));
    assert_eq!(platform.pop_event(), Some(Win32ImeEvent::Enabled));
    assert!(cache.accepts_phase(ImeWindowEvent::Enabled));
    (cache, platform)
}

fn preedit(text: &str) -> Win32ImeEvent {
    Win32ImeEvent::Preedit {
        clauses: vec![],
        text: text.into(),
        selection_utf8: Some((text.len(), text.len())),
        replacement_utf16: Some(1..3),
    }
}

fn dispatch(cache: &mut ImeCache, ui: &mut HostedSurface, event: Win32ImeEvent, now: Instant) {
    let stamp = cache.stamp(SURFACE, ui).unwrap();
    let (event, input) = cache.admit_tsf_input(stamp, event).unwrap();
    assert!(cache.apply_tsf_input(ui, &input, &event, now).consumed);
    assert_eq!(
        cache.tsf_document.unwrap().stamp,
        cache.stamp(SURFACE, ui).unwrap()
    );
}

#[test]
fn tsf_stages_the_full_public_draft_and_directed_selection_before_enable_without_layout() {
    let draft = "a🐱".repeat(super::super::super::window_seam::IME_SURROUNDING_MAX_BYTES);
    let (mut ui, _, [first, next]) = editors_with_text(&draft);
    assert!(ui.tree.set_text_selection_utf16(first, [3, 1]));
    let (mut cache, mut platform) = open(&ui);
    assert_eq!(
        platform.updates,
        [Update::Surrounding(draft, [3, 1]), Update::Enable(None)]
    );
    let area = PhysicalRect {
        left: 4,
        top: 8,
        right: 6,
        bottom: 19,
    };
    assert!(cache.settle_windows_target((SURFACE, &ui), Some(area), &mut platform));
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(cache.settle_windows_target((SURFACE, &ui), Some(area), &mut platform));
    assert_eq!(
        &platform.updates[2..],
        [
            Update::Area(Some(area)),
            Update::Area(None),
            Update::Area(Some(area))
        ]
    );

    ui.tree.set_text_input(
        next,
        Some(fret_core::text::TextEditConfig::default().with(|config| {
            config.ime_purpose = fret_core::ImePurpose::Password;
        })),
    );
    assert!(ui.tree.set_focus_in(ui.root, next));
    assert!(cache.validate_target(Some((SURFACE, &mut ui)), |_| platform.disable()));
    assert!(cache.finish_event_batch());
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert_eq!(&platform.updates[5..], [Update::Disable]);
    assert!(cache.tsf_document.is_none());
}

#[test]
fn tsf_enable_failure_falls_back_without_retaining_a_document_receipt() {
    let (ui, _, _) = editors_with_text("public");
    let mut cache = ImeCache::default();
    let mut platform = FakeIme {
        fallback_on_enable: true,
        ..FakeIme::default()
    };
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(!platform.supports_surrounding_text());
    assert!(cache.tsf_document.is_none());
    assert!(matches!(
        platform.updates.as_slice(),
        [Update::Surrounding(..), Update::Enable(None)]
    ));
    assert_eq!(platform.pop_event(), Some(Win32ImeEvent::Enabled));
    assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_some());
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("fallback".into()))
            .is_some()
    );
}

#[test]
fn tsf_preedit_keeps_its_baseline_range_and_commit_renews_the_stamp_for_queued_edits() {
    let (mut ui, _, [editor, _]) = editors_with_text("a🐱bc");
    assert!(ui.tree.set_text_selection_utf16(editor, [5, 5]));
    let (mut cache, mut platform) = open(&ui);
    let now = Instant::now();
    let initial = cache.tsf_document.unwrap().stamp;
    dispatch(&mut cache, &mut ui, preedit("中"), now);
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "a中bc");
    assert_ne!(
        cache.tsf_document.unwrap().stamp.doc_revision,
        initial.doc_revision
    );
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert_eq!(platform.updates.len(), 2);
    dispatch(&mut cache, &mut ui, preedit("日本語"), now);
    let composing = cache.tsf_document.unwrap().stamp;
    dispatch(&mut cache, &mut ui, Win32ImeEvent::Commit("日".into()), now);
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "a日bc");
    assert_ne!(
        cache.tsf_document.unwrap().stamp.doc_revision,
        composing.doc_revision
    );
    assert_eq!(
        cache.tsf_document.unwrap().stamp.ime_session_epoch,
        initial.ime_session_epoch
    );
    assert!(!ui.tree.text_commit_is_ime(editor));
    dispatch(
        &mut cache,
        &mut ui,
        Win32ImeEvent::ReplaceRange {
            range: 2..3,
            text: "🐈".into(),
            selection: [4, 2],
        },
        now,
    );
    assert_eq!(draft_and_selection(&ui, editor), Some(("a日🐈c", [4, 2])));
    dispatch(
        &mut cache,
        &mut ui,
        Win32ImeEvent::SetSelection([5, 5]),
        now,
    );
    assert_eq!(draft_and_selection(&ui, editor), Some(("a日🐈c", [5, 5])));
}

#[test]
fn tsf_cancel_restores_selection_and_escape_handoff_without_retiring_the_document() {
    let (mut ui, _, [editor, _]) = editors_with_text("a🐱bc");
    assert!(ui.tree.set_text_selection_utf16(editor, [5, 4]));
    let (mut cache, mut platform) = open(&ui);
    let now = Instant::now();
    let epoch = ui.tree.text_ime_epoch(editor);
    dispatch(&mut cache, &mut ui, preedit("中"), now);
    dispatch(&mut cache, &mut ui, Win32ImeEvent::Cancel, now);
    assert_eq!(draft_and_selection(&ui, editor), Some(("a🐱bc", [5, 4])));
    assert_ne!(ui.tree.text_ime_epoch(editor), epoch);
    assert!(cache.handoff.is_active());
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert_eq!(platform.updates.len(), 2);
    let stroke = KeyStroke::logical(KeyCode::Escape, Default::default());
    let down = InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    };
    assert!(cache.owns_key(SURFACE, &mut ui, &down, now));
    assert!(cache.owns_key(SURFACE, &mut ui, &InputEvent::KeyUp { stroke }, now));
    assert!(!cache.owns_key(SURFACE, &mut ui, &down, now));
    dispatch(&mut cache, &mut ui, preedit("新"), now);
}

#[test]
fn tsf_drops_old_publication_events_and_rejects_document_changes_after_admission() {
    let (mut ui, _, [editor, _]) = editors_with_text("a🐱bc");
    let (mut cache, mut platform) = open(&ui);
    let stamp = cache.stamp(SURFACE, &ui).unwrap();
    let (event, input) = cache.admit_tsf_input(stamp, preedit("stale")).unwrap();
    assert!(ui.tree.set_text_selection_utf16(editor, [4, 4]));
    assert!(
        cache
            .apply_tsf_input(&mut ui, &input, &event, Instant::now())
            .suppressed
    );
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "a🐱bc");

    let (mut cache, _) = open(&ui);
    let stamp = cache.stamp(SURFACE, &ui).unwrap();
    assert!(ui.tree.set_text_selection_utf16(editor, [3, 3]));
    assert!(
        cache
            .admit_tsf_input(cache.stamp(SURFACE, &ui).unwrap(), preedit("old"))
            .is_none()
    );
    platform.events.push_back(Win32ImeEvent::RequestLayout);
    platform.events.push_back(Win32ImeEvent::ReplaceRange {
        range: 0..1,
        text: "old".into(),
        selection: [3, 3],
    });
    assert!(!cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert_eq!(cache.tsf_document.unwrap().stamp, stamp);
    assert_eq!(draft_and_selection(&ui, editor), Some(("a🐱bc", [3, 3])));
}

#[test]
fn tsf_candidate_area_uses_fractional_client_mapping_and_the_presented_pane_clip() {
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
    let mut pane = fret_dockspace::PanePlacement {
        surface: dockspace::SurfaceId::const_new::<1>(),
        item: dockspace::ItemId::try_new(1).unwrap(),
        layout_bounds: Rect::new(20.0, 10.0, 70.0, 60.0),
        clip: Rect::new(20.0, 10.0, 70.0, 60.0),
    };
    assert_eq!(
        candidate_area(query.clone(), mapping, Some(pane)),
        Some(PhysicalRect {
            left: 49,
            top: 38,
            right: 51,
            bottom: 54
        })
    );
    pane.clip.x = 30.0;
    assert_eq!(candidate_area(query.clone(), mapping, Some(pane)), None);
    query.clipped = true;
    assert_eq!(candidate_area(query, mapping, None), None);
}

#[test]
fn ime_imm32_reentrant_completion_and_queued_blur_commit_only_reach_the_owner() {
    for queued in [false, true] {
        let (mut ui, _, [old, next]) = editors_with_text("old");
        assert!(ui.tree.set_text_selection_utf16(old, [0, 3]));
        let mut cache = ImeCache::default();
        let mut platform = FakeIme {
            tsf: false,
            ..Default::default()
        };
        assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
        assert_eq!(platform.pop_event(), Some(Win32ImeEvent::Enabled));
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
            platform
                .events
                .push_back(Win32ImeEvent::Commit("finished".into()));
        } else {
            platform.on_complete = Some("finished".into());
        }
        cache.complete_imm32(&mut ui, &mut platform);
        assert_eq!(ui.tree.text_edit(old).unwrap().draft(), "finished");
        if queued {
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
            cache.retire(|_| platform.disable());
            assert!(ui.tree.set_focus_in(ui.root, next));
        }
        assert_eq!(ui.tree.text_edit(old).unwrap().draft(), "finished");
        assert_eq!(ui.tree.text_edit(next).unwrap().draft(), "second");
        assert!(platform.events.is_empty());
    }
}

#[test]
fn ime_imm32_stale_revision_does_not_request_completion() {
    let (mut ui, _, [old, next]) = editors_with_text("old");
    let mut cache = ImeCache::default();
    let mut platform = FakeIme {
        tsf: false,
        on_complete: Some("late".into()),
        ..Default::default()
    };
    assert!(cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(cache.accepts_phase(ImeWindowEvent::Enabled));
    assert!(ui.tree.set_text_selection_utf16(old, [0, 1]));
    cache.complete_imm32(&mut ui, &mut platform);
    platform
        .events
        .push_back(Win32ImeEvent::Commit("stale".into()));
    assert!(!cache.settle_windows_target((SURFACE, &ui), None, &mut platform));
    assert!(ui.tree.set_focus_in(ui.root, next));
    cache.complete_imm32(&mut ui, &mut platform);
    assert!(platform.on_complete.is_some());
    assert_eq!(ui.tree.text_edit(next).unwrap().draft(), "second");
}

#[test]
fn ime_tsf_eaten_termination_leaves_immediate_enter_and_escape_available() {
    for terminal in [Win32ImeEvent::Commit("done".into()), Win32ImeEvent::Cancel] {
        let (mut ui, _, _) = editors_with_text("abcd");
        let (mut cache, _) = open(&ui);
        let now = Instant::now();
        dispatch(&mut cache, &mut ui, preedit("x"), now);
        dispatch(
            &mut cache,
            &mut ui,
            Win32ImeEvent::ConsumedKey(Box::new(terminal)),
            now,
        );
        assert!(cache.escape.ending.is_none());
        for key in [KeyCode::Escape, KeyCode::Enter] {
            let down = InputEvent::KeyDown {
                stroke: KeyStroke::logical(key, Default::default()),
                repeat: false,
            };
            assert!(!cache.owns_key(SURFACE, &mut ui, &down, now));
            assert!(!ui.tree.ime_owns_input(ui.root, &down));
        }
    }
}

#[test]
fn ime_tsf_cluster_contract_is_atomic_for_accents_and_zwj() {
    use fret_platform_windows::store::{LockAccess, LockRequest, StoreError, TextStore};
    for (cluster, split) in [("a\u{301}", 1), ("\u{1f469}\u{200d}\u{1f4bb}", 2)] {
        let end = cluster.encode_utf16().count();
        let mut store = TextStore::default();
        store
            .set_grapheme_validator(fret_core::text::TextEditState::valid_grapheme_selection_utf16);
        store.publish(cluster, [0, 0]).unwrap();
        store.enable();
        assert_eq!(store.pop_event(), Some(Win32ImeEvent::Enabled));
        assert_eq!(
            store.request_lock(LockAccess::ReadWrite, true, false),
            LockRequest::Granted
        );
        assert_eq!(
            store.set_selection([0, split]),
            Err(StoreError::InvalidPosition)
        );
        assert_eq!(
            store.replace(split..end, &[]),
            Err(StoreError::InvalidPosition)
        );
        assert_eq!(store.selection(), Ok([0, 0]));
        assert_eq!(String::from_utf16(store.text().unwrap()).unwrap(), cluster);
        let (mut ui, _, [node, _]) = editors_with_text(cluster);
        assert!(ui.tree.set_text_selection_utf16(node, [0, 0]));
        let (mut cache, _) = open(&ui);
        assert!(!ui.tree.replace_and_select_utf16(
            ui.root,
            node,
            Utf16Range::new(0, end),
            &format!("{cluster}x"),
            [0, split]
        ));
        assert_eq!(draft_and_selection(&ui, node), Some((cluster, [0, 0])));
        store.replace(end..end, &[120]).unwrap();
        store.set_selection([end, 0]).unwrap();
        store.finish_lock();
        dispatch(
            &mut cache,
            &mut ui,
            store.pop_event().unwrap(),
            Instant::now(),
        );
        assert_eq!(
            draft_and_selection(&ui, node),
            Some((format!("{cluster}x").as_str(), [end, 0]))
        );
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
    struct Probe(bool);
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
            self.0 = true;
            events.exit();
        }
        fn window_event(&mut self, _: &dyn ActiveEventLoop, _: WindowId, _: WindowEvent) {}
    }
    let mut events = EventLoop::builder().with_any_thread(true).build().unwrap();
    let mut probe = Probe(false);
    events
        .run_on_demand_ext()
        .unwrap()
        .run_app_on_demand(&mut probe)
        .unwrap();
    assert!(probe.0);
}

#[test]
fn ime_tsf_multiline_geometry_hit_testing_and_clipping_follow_layout() {
    use fret_platform_windows::store::{LayoutQuery, Measurement};
    let (mut ui, mut text, [node, _]) = editors_with_text("ab");
    ui.tree.set_text_input(
        node,
        Some(fret_core::text::TextEditConfig::default().with(|c| c.multiline = true)),
    );
    assert!(ui.tree.replace_text_in_range_utf16(
        ui.root,
        node,
        Utf16Range::new(2, 2),
        "\ncd",
        ChangeSource::Keyboard
    ));
    let coordinates = super::super::SurfaceCoordinates::new([240, 80], 1.0, 1.0);
    ui.layout(coordinates.surface(), &mut text).unwrap();
    let mapping = SurfaceMapping::new([240., 80.], Rect::new(0., 0., 240., 80.), 1., 1., [0.; 4]);
    let range = |text: &mut fret_core::text::TextLayoutCache, indices| {
        let Some(Measurement::Bounds(rect, _)) =
            measure_query(&ui, node, text, mapping, None, LayoutQuery::Range(indices))
        else {
            panic!("missing layout");
        };
        rect
    };
    let first = range(&mut text, [0, 2]);
    let second = range(&mut text, [3, 5]);
    let both = range(&mut text, [0, 5]);
    assert!(first.top < second.top);
    assert!(both.top <= first.top && both.bottom >= second.bottom);
    let hit = measure_query(
        &ui,
        node,
        &mut text,
        mapping,
        None,
        LayoutQuery::Point {
            client: [second.left, second.top.midpoint(second.bottom)],
            nearest: true,
        },
    );
    assert_eq!(hit, Some(Measurement::Index(Some(3))));
    let clipped = SurfaceMapping::new(
        [240., 80.],
        Rect::new(0., 0., 240., first.bottom as f32),
        1.,
        1.,
        [0.; 4],
    );
    assert!(
        matches!(measure_query(&ui,node,&mut text,clipped,None,LayoutQuery::Range([0,5])),Some(Measurement::Bounds(rect,true)) if rect.bottom == first.bottom)
    );
}
