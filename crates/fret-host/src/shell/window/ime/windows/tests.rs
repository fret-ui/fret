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
    updates: Vec<Update>,
    events: VecDeque<Win32ImeEvent>,
}

impl Default for FakeIme {
    fn default() -> Self {
        Self {
            tsf: true,
            fallback_on_enable: false,
            updates: Vec::new(),
            events: VecDeque::new(),
        }
    }
}

impl WindowsImeSeam for FakeIme {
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

    fn pop_event(&mut self) -> Option<Win32ImeEvent> {
        self.events.pop_front()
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
