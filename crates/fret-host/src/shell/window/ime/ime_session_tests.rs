mod pending;
mod recycle;
mod winit_session;

use fret_core::{FocusMode, NodeKind, NodeStyle, UiTree, text::TextLayoutCache};

use super::super::window_seam::tests::FakeWindow;
use super::*;
use crate::session::input::surface_input;

const SURFACE: SurfaceId = SurfaceId::ROOT;

mod linked;
#[cfg(target_os = "windows")]
pub(super) use linked::LinkedApp;
pub(super) use linked::{hosted_linked_editor, linked_editor};

fn editors() -> (HostedSurface, TextLayoutCache, [NodeId; 2]) {
    editors_with_text("first")
}

pub(super) fn editors_with_text(first: &str) -> (HostedSurface, TextLayoutCache, [NodeId; 2]) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editors = [first, "second"].map(|label| {
        let editor = tree
            .spawn_child(
                root,
                NodeKind::Text(label.into()),
                NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
            )
            .unwrap();
        tree.set_text_input(editor, Some(Default::default()));
        editor
    });
    tree.set_focus(Some(editors[0]));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    ui.layout(
        SurfaceCoordinates::new([240, 80], 1.0, 1.0).surface(),
        &mut text,
    )
    .unwrap();
    (ui, text, editors)
}

fn settle(cache: &mut ImeCache, ui: &HostedSurface, text: &mut TextLayoutCache) -> Vec<ImeUpdate> {
    let platform = FakeWindow::default();
    cache.settle_target(
        Some((SURFACE, ui)),
        ui.tree.ime_query(ui.root, text),
        SurfaceCoordinates::new([240, 80], 1.0, 1.0).mapping(),
        &platform,
    );
    platform.ime.into_inner()
}

fn enable(cache: &mut ImeCache, ui: &mut HostedSurface) -> ImeSessionStamp {
    let stamp = cache.admit_event(SURFACE, ui, &Ime::Enabled).unwrap();
    builtin::resume(ui, stamp.occupant.node());
    stamp
}

#[test]
fn continuing_mark_does_not_claim_a_second_confirm_press() {
    fn exercise(
        mut ui: HostedSurface,
        mut text: TextLayoutCache,
        mut app: impl crate::session::HostApp,
    ) {
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        let first = enable(&mut cache, &mut ui);
        let now = Instant::now();
        let stroke = fret_core::KeyStroke::logical(KeyCode::Enter, Default::default());
        let down = InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        };
        let up = InputEvent::KeyUp { stroke };
        let target = cache.target.unwrap();
        for (phase, packet, continuing) in [
            (
                ImeWindowEvent::Preedit,
                Ime::Preedit("n".into(), None),
                false,
            ),
            (
                ImeWindowEvent::Preedit,
                Ime::Preedit("ni".into(), None),
                true,
            ),
            (ImeWindowEvent::Commit, Ime::Commit("你".into()), true),
        ] {
            cache
                .confirm_keys
                .observe_phase(target, phase, continuing, now, false);
            let stamp = cache.stamp(SURFACE, &ui).unwrap();
            stamp
                .apply_ime_input(
                    &mut ui,
                    &mut app,
                    &mut text,
                    &ime_input(packet).unwrap(),
                    &[],
                )
                .unwrap();
            if stamp == first {
                assert_eq!(
                    cache.owns_key(SURFACE, &mut ui, &down, now),
                    target.owner.is_custom()
                );
                assert_eq!(cache.confirm_keys.confirmed, Some(target));
            }
        }
        assert_eq!(
            cache.owns_key(SURFACE, &mut ui, &up, now),
            target.owner.is_custom()
        );
        assert!(!cache.owns_key(SURFACE, &mut ui, &down, now));
    }
    let (ui, text, _) = editors_with_text("");
    exercise(ui, text, ());
    let (ui, text, app, _) = linked_editor(0);
    exercise(ui, text, app);
}

#[test]
fn builtin_handoff_precedes_delayed_commit_only_once() {
    for ranged in [true, false] {
        for key in [KeyCode::Enter, KeyCode::NumpadEnter] {
            let (mut ui, mut text, [node, _]) = editors_with_text("abc");
            let mut cache = ImeCache::default();
            settle(&mut cache, &ui, &mut text);
            enable(&mut cache, &mut ui);
            let target = cache.target.unwrap();
            let now = Instant::now();
            for value in ["n", ""] {
                let event = ime_input(Ime::Preedit(value.into(), None)).unwrap();
                cache
                    .stamp(SURFACE, &ui)
                    .unwrap()
                    .apply_ime_input(&mut ui, &mut (), &mut text, &event, &[])
                    .unwrap();
            }
            assert!(ui.tree.text_commit_is_ime(node));
            cache.confirm_keys.observe_phase(
                target,
                ImeWindowEvent::EmptyPreedit,
                true,
                now,
                false,
            );
            let stroke = fret_core::KeyStroke::logical(key, Default::default());
            let down = InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            };
            assert!(cache.owns_key(SURFACE, &mut ui, &down, now));
            assert!(cache.owns_key(SURFACE, &mut ui, &InputEvent::KeyUp { stroke }, now));
            let stamp = cache.stamp(SURFACE, &ui).unwrap();
            if ranged {
                stamp
                    .with_text_input_target(&mut ui, &mut (), &mut text, |p| {
                        Some((
                            TextInputRequest::replace_range(
                                p.input_stamp(),
                                Utf16Range::new(3, 3),
                                "字",
                                Some([4; 2]),
                            ),
                            (),
                        ))
                    })
                    .unwrap();
            } else {
                stamp
                    .apply_ime_input(
                        &mut ui,
                        &mut (),
                        &mut text,
                        &InputEvent::TextCommit("字".into()),
                        &[],
                    )
                    .unwrap();
            }
            assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "abc字");
            let later = now + Duration::from_millis(30);
            cache
                .confirm_keys
                .observe_phase(target, ImeWindowEvent::Commit, true, later, false);
            assert!(!cache.owns_key(SURFACE, &mut ui, &down, later));
            assert!(!ui.tree.ime_owns_input(ui.root, &down));
            assert!(!ui.ime_owns_input(&down));
            assert!(!surface_input(&mut ui, &down, |_| None).ime_owned);
        }
    }
}

pub(super) struct Gutter;
impl fret_editor::GutterColumn for Gutter {
    fn width(&self, _: &fret_editor::PreparedViewportSnapshot) -> f32 {
        12.
    }
    fn paint(
        &self,
        _: &fret_editor::PreparedViewportSnapshot,
        _: fret_render::Rect,
        _: &mut fret_editor::EditorPaintContext<'_>,
    ) {
    }
}

#[test]
fn relayout_recaptures_the_written_mark_for_discard() {
    let (mut ui, mut text, mut app, _) = linked_editor(0);
    app.0.add_gutter_column(Gutter);
    app.0
        .ime_begin_or_update(fret_editor::ActivePreedit::new(0, "a", 1..1))
        .unwrap();
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    let first = WrittenInput::current(&ui).unwrap();
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    let second = first.recapture(&ui).unwrap();
    assert_ne!(first.stamp.geometry, second.stamp.geometry);
    first.discard_mark(&mut ui);
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    assert!(!app.0.has_composition());
}

#[test]
fn retired_mark_guard_leaves_a_newer_composition_intact() {
    let (mut ui, mut text, [node, _]) = editors_with_text("");
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    enable(&mut cache, &mut ui);
    let mut mark = |ui: &mut HostedSurface, value: &str| {
        let event = ime_input(Ime::Preedit(value.into(), None)).unwrap();
        cache
            .stamp(SURFACE, ui)
            .unwrap()
            .apply_ime_input(ui, &mut (), &mut text, &event, &[])
            .unwrap();
        WrittenInput::current(ui).unwrap()
    };
    let previous = mark(&mut ui, "a");
    let live = mark(&mut ui, "ab");
    previous.discard_mark(&mut ui);
    assert_eq!(WrittenInput::current(&ui), Some(live));
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "ab");
}

#[test]
fn confirm_handoff_covers_one_physical_press_on_both_targets() {
    fn exercise(
        mut ui: HostedSurface,
        mut text: TextLayoutCache,
        mut app: impl crate::session::HostApp,
    ) {
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        let stamp = enable(&mut cache, &mut ui);
        let mark = ime_input(Ime::Preedit("拼".into(), None)).unwrap();
        assert_eq!(
            stamp.apply_ime_input(&mut ui, &mut app, &mut text, &mark, &[]),
            Some(TextInputOutcome::Applied)
        );
        let stamp = cache.stamp(SURFACE, &ui).unwrap();
        let event = InputEvent::TextCommit("文".into());
        assert_eq!(
            stamp.apply_ime_input(&mut ui, &mut app, &mut text, &event, &[]),
            Some(TextInputOutcome::Applied)
        );
        let target = ImeTarget::current(SURFACE, &ui).unwrap();
        let now = Instant::now();
        for key in [KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Escape] {
            let stroke = fret_core::KeyStroke::logical(key, Default::default());
            let down = |repeat| InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat,
            };
            let up = InputEvent::KeyUp {
                stroke: stroke.clone(),
            };
            let other = InputEvent::KeyUp {
                stroke: fret_core::KeyStroke::logical(KeyCode::Tab, Default::default()),
            };
            for eaten in [false, true] {
                cache
                    .confirm_keys
                    .observe_phase(target, ImeWindowEvent::Commit, true, now, eaten);
                if eaten {
                    builtin::finish_key_sequence(&mut ui);
                }
                assert_eq!(cache.owns_key(SURFACE, &mut ui, &down(false), now), !eaten);
                assert!(!cache.owns_key(SURFACE, &mut ui, &other, now));
                let late = now + Duration::from_secs(1);
                assert_eq!(cache.owns_key(SURFACE, &mut ui, &down(true), late), !eaten);
                assert_eq!(cache.owns_key(SURFACE, &mut ui, &up, late), !eaten);
                assert!(!cache.owns_key(SURFACE, &mut ui, &down(false), late));
                assert!(!ui.ime_owns_input(&down(false)));
            }
        }
    }
    let (ui, text, _) = editors_with_text("x|x");
    exercise(ui, text, ());
    let (ui, text, app, _) = linked_editor(0);
    exercise(ui, text, app);
}

#[test]
fn native_clause_runs_are_scoped_to_the_focused_mark() {
    use fret_core::text::{PreeditClause, PreeditClauseStyle, TextDecorationStyle};
    let (mut ui, mut text, [editor, other]) = editors();
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    let stamp = enable(&mut cache, &mut ui);
    let preedit = ime_input(Ime::Preedit("文😀".into(), None)).unwrap();
    let runs = [PreeditClause::new(
        Utf16Range::new(1, 3),
        PreeditClauseStyle::TargetSelected,
        TextDecorationStyle::Solid,
    )];
    assert_eq!(
        stamp.apply_ime_input(&mut ui, &mut (), &mut text, &preedit, &runs),
        Some(TextInputOutcome::Applied)
    );
    assert_eq!(ui.native_preedit_clauses(editor), runs);
    assert!(ui.native_preedit_clauses(other).is_empty());
    ui.tree.set_focus(Some(other));
    assert!(ui.native_preedit_clauses(editor).is_empty());
}

#[test]
fn monitor_changes_republish_the_caret_without_retiring_preedit() {
    let (mut ui, mut text, [editor, _]) = editors();
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    let stamp = enable(&mut cache, &mut ui);
    let event = Ime::Preedit("draft".into(), None);
    assert_eq!(cache.admit_event(SURFACE, &ui, &event), Some(stamp));
    assert!(surface_input(&mut ui, &ime_input(event).unwrap(), |_| None).consumed);
    #[cfg(target_os = "linux")]
    {
        cache
            .linux_input(stamp, Ime::Preedit("draft".into(), None))
            .unwrap();
        assert!(cache.accept_linux_revision(stamp, &ui));
    }
    let marked = ui.tree.marked_range_utf16(editor).unwrap();
    ui.layout(
        SurfaceCoordinates::new([240, 80], 1.0, 1.0).surface(),
        &mut text,
    )
    .unwrap();
    settle(&mut cache, &ui, &mut text);
    // Preedit changes the document revision before any monitor move.
    let composing = cache.stamp(SURFACE, &ui).unwrap();
    assert_eq!(composing.ime_session_epoch, stamp.ime_session_epoch);
    let rect = ui
        .tree
        .ime_query(ui.root, &mut text)
        .unwrap()
        .ime_anchor_rect();
    // First keep logical geometry fixed. Then compensate zoom to keep
    // physical pixels fixed, so only the cached DPI can trigger an update.
    for (dpi, zoom) in [
        (1.5, 1.0),
        (2.0, 1.0),
        (1.25, 1.0),
        (1.0, 1.0),
        (1.5, 1.0 / 1.5),
        (2.0, 0.5),
        (1.25, 0.8),
    ] {
        let platform = FakeWindow::default();
        let mapping = SurfaceCoordinates::new([480, 160], dpi, zoom).mapping();
        for repeated in [false, true] {
            cache.settle_target(
                Some((SURFACE, &ui)),
                ui.tree.ime_query(ui.root, &mut text),
                mapping,
                &platform,
            );
            let updates = platform.ime.take();
            if repeated {
                assert!(updates.is_empty());
            } else {
                let [ImeUpdate::CursorArea(area)] = updates.as_slice() else {
                    panic!("{updates:?}")
                };
                let mut expected =
                    [rect.x, rect.y, rect.width, rect.height].map(|v| f64::from(v) * zoom);
                // A zero-width caret occupies one physical pixel on every monitor.
                expected[2] = expected[2].max(1. / dpi);
                for (actual, expected) in area.iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() < 0.001,
                        "{area:?} for {rect:?} at {dpi}, {zoom}"
                    );
                }
            }
            assert_eq!(cache.stamp(SURFACE, &ui), Some(composing));
            assert_eq!(ui.tree.marked_range_utf16(editor).unwrap(), marked);
        }
    }
}

#[test]
fn disabled_native_context_admits_only_one_trailing_commit() {
    let (mut ui, mut text, [editor, _]) = editors();
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    enable(&mut cache, &mut ui);
    assert!(ui.tree.marked_range_utf16(editor).is_none());
    assert!(cache.admit_event(SURFACE, &ui, &Ime::Disabled).is_some());
    cache.disable_editor(cache.target.unwrap(), &mut ui, std::env::consts::OS);
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Preedit(String::new(), None))
            .is_none()
    );
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("first".into()))
            .is_some()
    );
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("duplicate".into()))
            .is_none()
    );
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Preedit("reopen".into(), None))
            .is_some()
    );
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("next".into()))
            .is_some()
    );
}

#[test]
fn document_coverage_depends_on_publication_not_owner_kind() {
    let (ui, _, _) = editors();
    for (origin, clipped, full) in [(0, false, true), (1, false, false), (0, true, true)] {
        let mut p = ImePublication::fixture(ui.root, Default::default(), origin, "ab", [1, 1]);
        p.projection = p
            .projection
            .with_geometry(Default::default(), None, clipped);
        assert_eq!(p.projection.covers_document(), full);
    }
}

pub(super) fn exercise_public_deletes(
    mut delete: impl FnMut(
        ImeCache,
        &mut HostedSurface,
        &mut linked::LinkedApp,
        &mut TextLayoutCache,
        usize,
    ) -> bool,
) {
    use fret_core::text::TextInputTarget;
    use fret_editor::{EditorView, SelectionRange, SelectionSet};
    for (prefix, value, selection, before, expected, post) in [
        (0, "abcd", [1, 2], 1, "bcd", [0, 1]),
        (0, "abcd", [2, 1], 1, "bcd", [1, 0]),
        (0, "值🚀|值🚀", [7, 7], 4, "值|值🚀", [1, 1]),
        (400, "abcd", [1, 2], 1, "bcd", [400, 401]),
    ] {
        let (mut ui, mut text, mut app, _) = linked_editor(0);
        let target = app.0.input_status().stamp().target;
        let padding = "x".repeat(prefix);
        app.0 = EditorView::from_text(&format!("{padding}{value}"));
        app.0.attach_input(target);
        let mut config = app.0.config().clone();
        config.projection.max_window_bytes = value.len();
        app.0.set_config(config);
        app.0
            .set_selection(SelectionSet::single(SelectionRange::new(
                prefix + selection[0],
                prefix + selection[1],
            )));
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        let p = ui.custom_ime().unwrap();
        let source = p.input_stamp();
        assert_ne!(source.geometry, Default::default());
        assert_eq!(p.projection.window_origin_utf16(), prefix);
        let mut cache = ImeCache::default();
        let platform = FakeWindow::default();
        let target = ImeTarget::current(SURFACE, &ui);
        let query = ime_query_for(&ui, &mut text);
        // Keep the caret after the 400-character prefix inside the window.
        let mapping = SurfaceCoordinates::new([8192, 80], 1., 1.).mapping();
        #[cfg(target_os = "linux")]
        cache.settle_linux(Some((SURFACE, &ui)), target, query, mapping, &platform);
        #[cfg(not(target_os = "linux"))]
        {
            assert!(target.is_some());
            cache.settle_target(Some((SURFACE, &ui)), query, mapping, &platform);
        }
        enable(&mut cache, &mut ui);
        assert!(delete(cache, &mut ui, &mut app, &mut text, before));
        assert_eq!(app.0.rope().to_string(), format!("{padding}{expected}"));
        let p = ui.custom_ime().unwrap();
        assert_ne!(p.input_stamp().content.doc_rev, source.content.doc_rev);
        assert_eq!(p.projection.selection_utf16(), post);
    }
}
use crate::TextSurfaceHostBridge;

use crate::session::HostApp;
use fret_rich_doc::{Block, BlockKind, DocPoint, DocumentId, RichDocument};
use fret_rich_editor::RichEditorView;
pub(super) struct RichApp(pub RichEditorView, TextSurfaceHostBridge);
impl HostApp for RichApp {
    fn custom_text_input(
        &mut self,
        _: SurfaceId,
        _: &mut HostedSurface,
        node: NodeId,
        request: TextInputRequest,
    ) -> Result<TextInputOutcome, fret_core::text::TextInputError> {
        assert_eq!(node, self.1.node());
        self.1.apply_input(&mut self.0, request)
    }
    fn sync_custom_ime(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        cache: &mut TextLayoutCache,
    ) {
        self.0
            .prepare_frame(fret_render::Rect::new(0., 0., 240., 80.), cache);
        self.1.sync_ime(ui, &mut self.0, (0., 0.));
    }
}
pub(super) fn rich_editor() -> (HostedSurface, TextLayoutCache, RichApp) {
    let (mut ui, mut text, _) = editors_with_text("");
    let node = ui
        .tree
        .spawn_child(
            ui.root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        )
        .unwrap();
    ui.tree.set_focus(Some(node));
    let doc = RichDocument::new(
        DocumentId(std::num::NonZeroU64::MIN),
        Default::default(),
        vec![Block::new(BlockKind::Paragraph, "abtail")],
    )
    .unwrap();
    let block = doc.state().editable_at(0).unwrap().id();
    let mut app = RichApp(
        RichEditorView::new(doc, Default::default(), Default::default()),
        TextSurfaceHostBridge::new(node),
    );
    app.1.mount(&mut ui.tree);
    ui.layout(
        SurfaceCoordinates::new([240, 80], 1.0, 1.0).surface(),
        &mut text,
    )
    .unwrap();
    app.0.attach_input(TextTargetStamp::new(
        9,
        1,
        ui.tree.seat_stamp(SeatId::PRIMARY),
    ));
    app.1.sync_focus(&mut ui.tree, ui.root, &mut app.0);
    let p = DocPoint::new(block, 2);
    app.0.set_selection(p, p).unwrap();
    let id = SurfaceId::ROOT;
    app.sync_custom_ime(id, &mut ui, &mut text);
    (ui, text, app)
}
#[test]
fn standalone_native_cancel_drains_only_at_batch_end() {
    let (mut ui, mut text, mut app) = rich_editor();
    let mut cache = ImeCache::default();
    cache.settle_target(
        Some((SURFACE, &ui)),
        ime_query_for(&ui, &mut text),
        SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
        &FakeWindow::default(),
    );
    let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
    stamp
        .apply_ime_input(
            &mut ui,
            &mut app,
            &mut text,
            &InputEvent::ImePreedit {
                text: "x".into(),
                selection_utf16: None,
            },
            &[],
        )
        .unwrap();
    let block = app.0.selection().unwrap()[0].block();
    app.0
        .queue_or_apply_stream_steps(vec![fret_rich_doc::Step::text(block, 6..6, "!")])
        .unwrap();
    let stamp = cache.stamp(SURFACE, &ui).unwrap();
    let expected = app.0.input_status().stamp();
    stamp
        .apply_request(
            &mut ui,
            &mut app,
            &mut text,
            TextInputRequest::CancelComposition { expected },
        )
        .unwrap();
    assert_eq!(app.0.state().revision(), expected.content.doc_rev);
    assert!(cache.finish_custom_batch(SURFACE, &mut ui, &mut app, &mut text));
    assert_eq!(ui.custom_ime().unwrap().surrounding_text(), "abtail!");
    assert!(app.0.bounds_for_range(Utf16Range::new(0, 2)).is_ok());
    #[cfg(target_os = "macos")]
    assert!(!ui.custom_ime().unwrap().geometry.is_empty());
    assert!(!cache.finish_custom_batch(SURFACE, &mut ui, &mut app, &mut text));
}

#[test]
fn host_discard_and_revoke_flush_queued_stream_steps() {
    let (mut ui, mut text, mut app) = rich_editor();
    let mut cache = ImeCache::default();
    cache.settle_target(
        Some((SURFACE, &ui)),
        ime_query_for(&ui, &mut text),
        SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
        &FakeWindow::default(),
    );
    let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
    stamp
        .apply_ime_input(
            &mut ui,
            &mut app,
            &mut text,
            &InputEvent::ImePreedit {
                text: "x".into(),
                selection_utf16: None,
            },
            &[],
        )
        .unwrap();
    let block = app.0.selection().unwrap()[0].block();
    app.0
        .queue_or_apply_stream_steps(vec![fret_rich_doc::Step::text(block, 6..6, "!")])
        .unwrap();
    // Host-initiated discard (e.g. Escape) must cancel composition and flush buffered stream.
    let node = ui.custom_ime().unwrap().node();
    ui.request_custom_ime_discard(node);
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    assert!(!app.0.is_composing());
    assert_eq!(ui.custom_ime().unwrap().surrounding_text(), "abtail!");
    assert!(app.0.bounds_for_range(Utf16Range::new(0, 2)).is_ok());
    #[cfg(target_os = "macos")]
    assert!(!ui.custom_ime().unwrap().geometry.is_empty());

    // AwaitingCommit discard without queued stream steps must still recapture macOS geometry.
    {
        let (mut ui, mut text, mut app) = rich_editor();
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
        stamp
            .apply_ime_input(
                &mut ui,
                &mut app,
                &mut text,
                &InputEvent::ImePreedit {
                    text: "y".into(),
                    selection_utf16: None,
                },
                &[],
            )
            .unwrap();
        let expected = app.0.input_status().stamp();
        cache
            .stamp(SURFACE, &ui)
            .unwrap()
            .apply_request(
                &mut ui,
                &mut app,
                &mut text,
                TextInputRequest::ClearMarkedText { expected },
            )
            .unwrap();
        let node = ui.custom_ime().unwrap().node();
        ui.request_custom_ime_discard(node);
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        assert!(!app.0.is_composing());
        #[cfg(target_os = "macos")]
        assert!(!ui.custom_ime().unwrap().geometry.is_empty());
    }

    // Focus loss via bridge.sync_focus must cancel composition and flush queued stream steps.
    {
        let (mut ui, mut text, mut app) = rich_editor();
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
        stamp
            .apply_ime_input(
                &mut ui,
                &mut app,
                &mut text,
                &InputEvent::ImePreedit {
                    text: "z".into(),
                    selection_utf16: None,
                },
                &[],
            )
            .unwrap();
        let block = app.0.selection().unwrap()[0].block();
        let len = app.0.state().block_by_id(block).unwrap().end();
        app.0
            .queue_or_apply_stream_steps(vec![fret_rich_doc::Step::text(block, len..len, "?")])
            .unwrap();
        ui.tree.set_focus(None);
        app.1.sync_focus(&mut ui.tree, ui.root, &mut app.0);
        assert!(!app.0.is_composing());
        assert_eq!(app.0.state().block_by_id(block).unwrap().text(), "abtail?");
    }
}
#[test]
fn wayland_rich_editor_delete_and_dependent_commit_precede_stream_flush() {
    use fret_rich_doc::Step;
    let (mut ui, mut text, mut app) = rich_editor();
    let block = app.0.selection().unwrap()[0].block();
    let id = SurfaceId::ROOT;
    let mut cache = ImeCache::default();
    cache.settle_target(
        Some((id, &ui)),
        ime_query_for(&ui, &mut text),
        SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
        &FakeWindow::default(),
    );
    let initial = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
    #[cfg(target_os = "linux")]
    cache.linux_input(initial, Ime::Enabled);
    assert_eq!(cache.surrounding.as_ref().unwrap().selection, [2; 2]);
    assert_eq!(initial.committed_window(&ui).unwrap().0, "abtail");
    let dispatch = |cache: &mut ImeCache,
                    ui: &mut HostedSurface,
                    app: &mut RichApp,
                    text: &mut TextLayoutCache,
                    event| {
        let stamp = cache.stamp(id, ui).unwrap();
        #[cfg(target_os = "linux")]
        let packet = cache.linux_input(stamp, event).unwrap();
        #[cfg(not(target_os = "linux"))]
        let packet = ime_input(event).unwrap();
        let (outcome, ()) = stamp
            .with_text_input_target(ui, app, text, |p| {
                Some((crate::text_surface::ime_request(p, &packet)?, ()))
            })
            .unwrap();
        assert_eq!(outcome, TextInputOutcome::Applied);
        #[cfg(target_os = "linux")]
        assert!(cache.accept_linux_revision(stamp, ui));
        #[cfg(not(target_os = "linux"))]
        if app.0.is_composing() {
            cache.advance_surrounding(stamp, cache.stamp(id, ui).unwrap());
        }
    };
    dispatch(
        &mut cache,
        &mut ui,
        &mut app,
        &mut text,
        Ime::Preedit("x".into(), None),
    );
    assert!(app.0.is_composing());
    app.0
        .queue_or_apply_stream_steps(vec![
            Step::text(block, 6..6, "!"),
            Step::text(block, 7..7, "?"),
        ])
        .unwrap();
    let rev = app.0.state().revision();
    #[cfg(not(target_os = "linux"))]
    let result = {
        let stamp = cache.surrounding.as_ref().unwrap().stamp;
        assert_eq!(Some(stamp), cache.stamp(id, &ui));
        let admitted = cache
            .prepare_linux_delete(stamp, &mut ui, &mut app, &mut text, true)
            .ok()
            .unwrap();
        cache
            .delete_verified_surrounding(&mut ui, &mut app, &mut text, admitted, [1, 0])
            .unwrap()
    };
    #[cfg(target_os = "linux")]
    let result = cache
        .delete_published_surrounding(id, &mut ui, &mut app, &mut text, 1, 0)
        .unwrap();
    assert!(result.shadow_valid);
    assert!(!app.0.is_composing());
    assert_eq!(app.0.state().revision(), rev + 1);
    assert_eq!(app.0.state().block_by_id(block).unwrap().text(), "atail");
    #[cfg(target_os = "linux")]
    assert!(cache.accept_linux_revision(cache.linux.stamp().unwrap(), &ui));
    dispatch(
        &mut cache,
        &mut ui,
        &mut app,
        &mut text,
        Ime::Commit("OK".into()),
    );
    assert_eq!(app.0.state().block_by_id(block).unwrap().text(), "aOKtail");
    #[cfg(target_os = "linux")]
    assert!(!cache.finish_linux_batch(Some(&mut ui), &mut app, &mut text));
    assert!(cache.finish_custom_batch(id, &mut ui, &mut app, &mut text));
    assert_eq!(app.0.take_stream_error(), None);
    assert_eq!(app.0.state().revision(), rev + 3);
    assert_eq!(
        app.0.state().block_by_id(block).unwrap().text(),
        "aOKtail!?"
    );
}

#[test]
fn wayland_delete_uses_pre_edit_boundaries_origin_direction_and_geometry() {
    exercise_public_deletes(|mut cache, ui, app, text, before| {
        cache
            .delete_published_surrounding(SURFACE, ui, app, text, before, 0)
            .is_some_and(|result| result.shadow_valid)
    });
}

#[test]
fn surrounding_delete_preserves_delivery_but_fences_a_rewritten_caret() {
    use fret_editor::{EditorView, SelectionSet};

    struct MoveCaret(linked::LinkedApp);
    impl HostApp for MoveCaret {
        fn custom_text_input(
            &mut self,
            id: SurfaceId,
            ui: &mut HostedSurface,
            node: NodeId,
            request: TextInputRequest,
        ) -> Result<TextInputOutcome, fret_core::text::TextInputError> {
            let result = self.0.custom_text_input(id, ui, node, request)?;
            self.0.0.set_selection(SelectionSet::caret(0));
            Ok(result)
        }
        fn sync_custom_ime(
            &mut self,
            id: SurfaceId,
            ui: &mut HostedSurface,
            text: &mut TextLayoutCache,
        ) {
            self.0.sync_custom_ime(id, ui, text);
        }
    }

    let (mut ui, mut text, mut app, _) = linked_editor(0);
    let target = app.0.input_status().stamp().target;
    app.0 = EditorView::from_text("abc");
    app.0.attach_input(target);
    app.0.set_selection(SelectionSet::caret(3));
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    let mut cache = ImeCache::default();
    let platform = FakeWindow::default();
    let publish = |cache: &mut ImeCache, ui: &HostedSurface, text: &mut TextLayoutCache| {
        cache.settle_target(
            Some((SURFACE, ui)),
            ime_query_for(ui, text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &platform,
        );
    };
    publish(&mut cache, &ui, &mut text);
    enable(&mut cache, &mut ui);
    let mut app = MoveCaret(app);
    let result = cache
        .delete_published_surrounding(SURFACE, &mut ui, &mut app, &mut text, 1, 0)
        .unwrap();
    assert_eq!(result.outcome, TextInputOutcome::Applied);
    assert!(!result.shadow_valid);
    assert!(cache.surrounding.is_none());
    assert_eq!(app.0.0.rope(), "ab");
    publish(&mut cache, &ui, &mut text);
    assert_eq!(cache.surrounding.as_ref().unwrap().selection, [0; 2]);
    #[cfg(target_os = "linux")]
    {
        let next = cache.stamp(SURFACE, &ui).unwrap();
        assert!(
            cache
                .linux_input(next, Ime::Commit("late".into()))
                .is_none()
        );
        assert_eq!(cache.linux.committed_surrounding(), Some(("ab", [0; 2])));
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[test]
fn native_mark_matches_only_the_preedit_inside_a_joined_crlf() {
    use fret_editor::{EditorView, SelectionRange, SelectionSet};
    for (source, caret, value, visible) in
        [("a\rb", 2, "\n🌏", "\r\n🌏"), ("a\nb", 1, "🌏\r", "🌏\r\n")]
    {
        let (mut ui, mut text, mut app, _) = linked_editor(0);
        let target = app.0.input_status().stamp().target;
        app.0 = EditorView::from_text(source);
        app.0.attach_input(target);
        app.0
            .set_selection(SelectionSet::single(SelectionRange::caret(caret)));
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        let mut cache = ImeCache::default();
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        let stamp = enable(&mut cache, &mut ui);
        let event = ime_input(Ime::Preedit(value.into(), None)).unwrap();
        stamp
            .apply_ime_input(&mut ui, &mut app, &mut text, &event, &[])
            .unwrap();
        let snapshot = ui.custom_ime().unwrap();
        assert_eq!(snapshot.projection.marked_text(), Some(visible));
        assert!(mark_matches(snapshot, value));
        assert!(!mark_matches(snapshot, visible));
        assert!(!mark_matches(snapshot, "🌏"));
    }
}

#[test]
fn surrounding_delete_requires_proof_at_the_right_window_edge() {
    use fret_editor::{
        ChangeSet, EditorStore, EditorView, SelectionRange, SelectionSet, SettlementMode, TextEdit,
        TransactionRejection, TransactionRewrite, TransactionRewriter, TransactionView,
    };
    struct ReplaceLast(SelectionRange);
    impl TransactionRewriter for ReplaceLast {
        fn rewrite(
            &self,
            _: &TransactionView<'_>,
        ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
            let changes = ChangeSet::from_edits(5, [TextEdit::replace(4, 5, "Z")]).unwrap();
            Ok(Some(
                TransactionRewrite::new(changes).with_selection(SelectionSet::single(self.0)),
            ))
        }
    }
    for selection in [SelectionRange::new(3, 4), SelectionRange::new(4, 3)] {
        for (source, rewrite, after, expected, valid) in [
            ("xabcd", false, 1, "xabc", true),
            ("xabcd", true, 1, "xabcZ", false),
            ("xabcdeZ", false, 2, "xabcZ", false),
            ("xabcdeZ", false, 1, "xabceZ", true),
        ] {
            let (mut ui, mut text, mut app, _) = linked_editor(0);
            let target = app.0.input_status().stamp().target;
            let mut store = EditorStore::new();
            let doc = store.open_document(source, SettlementMode::Standalone);
            let key = store.open_view(doc).unwrap();
            if rewrite {
                store.add_rewriter(ReplaceLast(selection));
            }
            app.0 = EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key)
                .unwrap();
            app.0.attach_input(target);
            let mut config = app.0.config().clone();
            config.projection.max_window_bytes = 4;
            app.0.set_config(config);
            app.0.set_selection(SelectionSet::single(selection));
            app.sync_custom_ime(SURFACE, &mut ui, &mut text);
            let p = &ui.custom_ime().unwrap().projection;
            assert!(!p.covers_document());
            assert_eq!(
                p.window_origin_byte(),
                if source == "xabcd" { 1 } else { 2 }
            );
            assert_eq!(p.covers_document_end(), source == "xabcd");
            assert_eq!(
                p.text(),
                if p.covers_document_end() {
                    "abcd"
                } else {
                    "bcde"
                }
            );
            let mut cache = ImeCache::default();
            cache.settle_target(
                Some((SURFACE, &ui)),
                ime_query_for(&ui, &mut text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &FakeWindow::default(),
            );
            enable(&mut cache, &mut ui);
            let result = cache
                .delete_published_surrounding(SURFACE, &mut ui, &mut app, &mut text, 0, after)
                .unwrap();
            assert_eq!(result.outcome, TextInputOutcome::Applied);
            assert_eq!(app.0.rope(), expected);
            assert_eq!(app.0.selection().primary(), selection);
            assert_eq!(
                result.shadow_valid, valid,
                "{source}, rewrite={rewrite}, after={after}"
            );
            #[cfg(target_os = "linux")]
            {
                let previous = cache.linux.stamp().unwrap();
                assert!(cache.accept_linux_revision(previous, &ui));
                let next = cache.stamp(SURFACE, &ui).unwrap();
                assert_eq!(
                    cache.linux_input(next, Ime::Commit("X".into())).is_some(),
                    valid
                );
            }
        }
    }
}

#[test]
fn rewritten_delete_with_matching_endpoints_fences_the_dependent_commit() {
    use fret_editor::{
        ChangeSet, EditorStore, EditorView, SelectionRange, SelectionSet, SettlementMode, TextEdit,
        TransactionRejection, TransactionRewrite, TransactionRewriter, TransactionView,
    };
    struct DeleteNext;
    impl TransactionRewriter for DeleteNext {
        fn rewrite(
            &self,
            _: &TransactionView<'_>,
        ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
            let changes = ChangeSet::from_edits(4, [TextEdit::delete(2, 3)]).unwrap();
            Ok(Some(TransactionRewrite::new(changes).with_selection(
                SelectionSet::single(SelectionRange::new(0, 1)),
            )))
        }
    }
    let (mut ui, mut text, mut app, _) = linked_editor(0);
    let target = app.0.input_status().stamp().target;
    let mut store = EditorStore::new();
    let doc = store.open_document("abcd", SettlementMode::Standalone);
    let key = store.open_view(doc).unwrap();
    store.add_rewriter(DeleteNext);
    app.0 = EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key).unwrap();
    app.0.attach_input(target);
    app.0
        .set_selection(SelectionSet::single(SelectionRange::new(1, 2)));
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    let mut cache = ImeCache::default();
    cache.settle_target(
        Some((SURFACE, &ui)),
        ime_query_for(&ui, &mut text),
        SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
        &FakeWindow::default(),
    );
    enable(&mut cache, &mut ui);
    let result = cache
        .delete_published_surrounding(SURFACE, &mut ui, &mut app, &mut text, 1, 0)
        .unwrap();
    assert_eq!(result.outcome, TextInputOutcome::Applied);
    assert!(!result.shadow_valid);
    assert_eq!(app.0.rope(), "abd");
    assert_eq!(app.0.selection().primary(), SelectionRange::new(0, 1));
    #[cfg(target_os = "linux")]
    {
        // Use current credentials so only the batch fence can reject X.
        let previous = cache.linux.stamp().unwrap();
        assert!(cache.accept_linux_revision(previous, &ui));
        let next = cache.stamp(SURFACE, &ui).unwrap();
        assert!(cache.linux_input(next, Ime::Commit("X".into())).is_none());
        assert!(cache.linux.finish_batch().is_none());
        assert!(cache.linux_input(next, Ime::Commit("Y".into())).is_some());
    }
}

#[test]
fn surrounding_delete_keeps_the_editor_ready_for_the_same_batch_commit() {
    let (mut ui, mut text, [node, _]) = editors_with_text("a🐱");
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    enable(&mut cache, &mut ui);
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 4, 0)
            .is_some_and(|result| result.shadow_valid)
    );
    let commit = Ime::Commit("文".into());
    assert!(cache.admit_event(SURFACE, &ui, &commit).is_some());
    assert!(surface_input(&mut ui, &ime_input(commit).unwrap(), |_| None).consumed);
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "a文");
}

#[test]
fn surrounding_delete_validates_utf8_and_preserves_the_selection() {
    let (mut ui, mut text, [editor, _]) = editors_with_text("a🐱é中z");
    let mut cache = ImeCache::default();
    assert!(ui.tree.set_text_selection_utf16(editor, [4, 3]));
    assert!(
        settle(&mut cache, &ui, &mut text).contains(&ImeUpdate::Surrounding {
            text: "a🐱é中z".into(),
            cursor: 5,
            anchor: 7,
        })
    );
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 4, 3)
            .is_none()
    );
    enable(&mut cache, &mut ui);
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 1, 3)
            .is_none()
    );
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "a🐱é中z");
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 4, 3)
            .is_some_and(|result| result.shadow_valid)
    );
    let edit = ui.tree.text_edit(editor).unwrap();
    assert_eq!(edit.draft(), "aéz");
    assert_eq!(edit.selection(), 1..3);
    assert_eq!(edit.caret(), 1);
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 1, 1)
            .is_none()
    );
}

#[test]
fn surrounding_delete_requires_a_current_published_excerpt_and_idle_composition() {
    let limit = super::super::window_seam::IME_SURROUNDING_MAX_BYTES;
    let label = "é".repeat(limit);
    let (mut ui, mut text, [editor, next]) = editors_with_text(&label);
    let mut cache = ImeCache::default();
    assert!(ui.tree.set_text_selection_utf16(editor, [1, 1]));
    settle(&mut cache, &ui, &mut text);
    enable(&mut cache, &mut ui);
    cache.surrounding = None;
    cache.publish_surrounding(SURFACE, &ui, |_| false);
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 2, 0)
            .is_none()
    );

    cache.publish_surrounding(SURFACE, &ui, |update| {
        let ImeUpdate::Surrounding {
            text,
            cursor,
            anchor,
        } = update
        else {
            panic!("expected surrounding text");
        };
        assert_eq!([cursor, anchor], [2; 2]);
        assert!(text.len() <= limit);
        assert!(text.len() < label.len());
        true
    });
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 0, label.len() - 2)
            .is_none()
    );

    assert!(ui.tree.set_text_selection_utf16(editor, [2, 2]));
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 2, 0)
            .is_none()
    );
    cache.publish_surrounding(SURFACE, &ui, |_| true);
    let marked = Ime::Preedit("か".into(), None);
    assert!(cache.admit_event(SURFACE, &ui, &marked).is_some());
    surface_input(&mut ui, &ime_input(marked).unwrap(), |_| None);
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 2, 0)
            .is_none()
    );
    assert!(ui.tree.marked_range_utf16(editor).is_some());

    assert!(ui.tree.set_focus_in(ui.root, next));
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut (), &mut text, 2, 0)
            .is_none()
    );
    assert_eq!(ui.tree.text_edit(next).unwrap().draft(), "second");
}

#[test]
fn platform_ime_handoff_drains_the_retired_editor_before_enabling_the_next() {
    let platform = FakeWindow::default();
    let (mut ui, mut text, [first, next]) = editors();
    let mut cache = ImeCache::default();
    let mut settle = |cache: &mut ImeCache, ui: &HostedSurface| {
        cache.settle_target(
            Some((SURFACE, ui)),
            ui.tree.ime_query(ui.root, &mut text),
            platform.coordinates(1.0).mapping(),
            &platform,
        );
    };
    settle(&mut cache, &ui);
    assert!(matches!(
        platform.ime.borrow_mut().drain(..).next(),
        Some(ImeUpdate::Enable(_))
    ));
    assert_eq!(enable(&mut cache, &mut ui).occupant.node(), first);

    assert!(ui.tree.set_focus_in(ui.root, next));
    assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
        platform.ime_update(update)
    }));
    settle(&mut cache, &ui);
    assert_eq!(*platform.ime.borrow(), [ImeUpdate::Disable]);
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("late".into()))
            .is_none()
    );
    assert!(cache.finish_event_batch());
    settle(&mut cache, &ui);
    assert!(matches!(
        platform.ime.borrow().as_slice(),
        [
            ImeUpdate::Disable,
            ImeUpdate::Enable(_),
            ImeUpdate::Surrounding { .. }
        ]
    ));
    assert_eq!(enable(&mut cache, &mut ui).occupant.node(), next);
}

#[test]
fn native_ime_rejects_passwords_including_after_switching_from_a_public_editor() {
    use fret_core::text::TextEditConfig;

    let (mut ui, mut text, [public, password]) = editors();
    ui.tree.set_text_input(
        password,
        Some(TextEditConfig::default().with(|config| {
            config.ime_purpose = ImePurpose::Password;
        })),
    );
    let mut cache = ImeCache::default();
    assert!(
        settle(&mut cache, &ui, &mut text)
            .iter()
            .any(|update| matches!(update, ImeUpdate::Enable(_)))
    );
    let _ = enable(&mut cache, &mut ui);
    let commit = Ime::Commit("native composition".into());
    let preedit = Ime::Preedit("native composition".into(), None);
    assert!(cache.admit_event(SURFACE, &ui, &commit).is_some());

    assert!(ui.tree.set_focus_in(ui.root, password));
    let revision = ui.tree.text_edit(password).unwrap().doc_revision();
    let mut updates = Vec::new();
    assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
        updates.push(update);
        true
    }));
    assert_eq!(updates, [ImeUpdate::Disable]);
    assert!(cache.finish_event_batch());
    let updates = settle(&mut cache, &ui, &mut text);
    assert!(
        !updates
            .iter()
            .any(|update| matches!(update, ImeUpdate::Enable(_)))
    );
    assert!(cache.target.is_none());
    for event in [&Ime::Enabled, &preedit, &commit, &Ime::Disabled, &commit] {
        assert!(cache.admit_event(SURFACE, &ui, event).is_none());
    }
    assert_eq!(ui.tree.focused(), Some(password));
    assert!(ui.tree.is_text_editing(password));
    assert_eq!(
        ui.tree.text_edit(password).unwrap().doc_revision(),
        revision
    );
    assert!(ui.tree.text_edit(password).unwrap().draft() == "second");
    assert!(ui.tree.marked_range_utf16(password).is_none());

    assert!(ui.tree.set_focus_in(ui.root, public));
    assert!(
        settle(&mut cache, &ui, &mut text)
            .iter()
            .any(|update| matches!(update, ImeUpdate::Enable(_)))
    );
    assert_eq!(enable(&mut cache, &mut ui).occupant.node(), public);
}

#[test]
fn standalone_native_ime_commit_is_bound_to_the_admitted_document() {
    let (mut ui, mut text, [editor, _]) = editors();
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    enable(&mut cache, &mut ui);
    let commit = Ime::Commit("🐱".into());
    let admitted = cache.admit_event(SURFACE, &ui, &commit).unwrap();
    let ime_epoch = ui.tree.text_ime_epoch(editor);

    assert!(ui.tree.set_text_selection_utf16(editor, [0, 2]));
    assert_eq!(ui.tree.text_ime_epoch(editor), ime_epoch);
    let current = cache.stamp(SURFACE, &ui).unwrap();
    assert_eq!(current.occupant, admitted.occupant);
    assert_eq!(current.ime_session_epoch, admitted.ime_session_epoch);
    assert_ne!(current, admitted);

    assert_eq!(cache.admit_event(SURFACE, &ui, &commit), Some(current));
    assert!(surface_input(&mut ui, &ime_input(commit).unwrap(), |_| None).consumed);
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "🐱rst");
}

#[test]
fn native_ime_commit_revalidates_after_preflush_and_interception() {
    use crate::session::{HostApp, frame_input, input::prepare_native_input};
    use fret_base::UiSurfaceRuntime;

    struct App {
        editor: NodeId,
        change_in_flush: bool,
        change_in_intercept: bool,
        intercepts: usize,
    }

    impl HostApp for App {
        fn flush_surface_mounts(
            &mut self,
            surface: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), fret_data::BlueprintError> {
            if self.change_in_flush {
                assert!(
                    runtime
                        .frame
                        .tree_mut()
                        .set_text_selection_utf16(self.editor, [0, 2])
                );
            }
            runtime.flush(self.frame_mounts(surface))
        }

        fn intercept_input(
            &mut self,
            _: SurfaceId,
            ui: &mut HostedSurface,
            _: &InputEvent,
        ) -> bool {
            self.intercepts += 1;
            if self.change_in_intercept {
                assert!(ui.tree.set_text_selection_utf16(self.editor, [0, 2]));
            }
            false
        }
    }

    for (change_in_flush, change_in_intercept) in [(true, false), (false, true), (false, false)] {
        let (mut ui, mut text, [editor, _]) = editors();
        let mut cache = ImeCache::default();
        settle(&mut cache, &ui, &mut text);
        enable(&mut cache, &mut ui);
        let ime = Ime::Commit("X".into());
        let stamp = cache.admit_event(SURFACE, &ui, &ime).unwrap();
        let sample = ime_input(ime).unwrap().into();
        let input = frame_input(
            ui.root,
            SurfaceCoordinates::new([240, 80], 1.0, 1.0).surface(),
            0.0,
        );
        let mut app = App {
            editor,
            change_in_flush,
            change_in_intercept,
            intercepts: 0,
        };
        let admitted = prepare_native_input(
            &mut ui,
            (SURFACE, Some(input)),
            &sample,
            &mut text,
            &mut app,
            |ui| cache.stamp(SURFACE, ui) == Some(stamp),
            |app, ui| app.intercept_input(SURFACE, ui, sample.event()),
        )
        .unwrap();
        assert_eq!(app.intercepts, usize::from(!change_in_flush));
        assert_eq!(
            admitted,
            (!change_in_flush && !change_in_intercept).then_some(false)
        );
        if admitted.is_some() {
            assert!(surface_input(&mut ui, sample.event(), |_| None).consumed);
            assert!(ui.tree.text_edit(editor).unwrap().draft().contains('X'));
        } else {
            assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "first");
            assert_eq!(
                cache.stamp(SURFACE, &ui).unwrap().ime_session_epoch,
                stamp.ime_session_epoch
            );
        }
    }
}

#[test]
fn changing_editors_and_refocusing_retires_admitted_and_unstamped_commits() {
    let (mut ui, mut text, [first, second]) = editors();
    let mut cache = ImeCache::default();
    let late = Ime::Commit("late".into());
    let late_preedit = Ime::Preedit("late".into(), None);
    assert!(
        settle(&mut cache, &ui, &mut text)
            .iter()
            .any(|update| matches!(update, ImeUpdate::Enable(_)))
    );
    let initial = enable(&mut cache, &mut ui);
    assert_eq!(cache.admit_event(SURFACE, &ui, &late), Some(initial));

    for target in [second, first] {
        ui.tree.set_focus(Some(target));
        assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
        let mut updates = Vec::new();
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
            updates.push(update);
            true
        }));
        assert_eq!(updates, [ImeUpdate::Disable]);
        assert!(settle(&mut cache, &ui, &mut text).is_empty());
        assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_none());
        assert!(cache.admit_event(SURFACE, &ui, &late).is_none());

        assert!(cache.finish_event_batch());
        assert!(
            settle(&mut cache, &ui, &mut text)
                .iter()
                .any(|update| matches!(update, ImeUpdate::Enable(_)))
        );
        assert!(cache.admit_event(SURFACE, &ui, &late_preedit).is_none());
        assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
        let stamp = enable(&mut cache, &mut ui);
        assert_eq!(stamp.occupant.node(), target);
        assert_ne!(cache.stamp(SURFACE, &ui), Some(initial));
    }

    let reopened = cache.stamp(SURFACE, &ui).unwrap();
    assert_eq!(reopened.occupant, initial.occupant);
    assert!(reopened.ime_session_epoch > initial.ime_session_epoch);
    let fresh = Ime::Commit("fresh".into());
    assert_eq!(cache.admit_event(SURFACE, &ui, &fresh), Some(reopened));
    assert!(surface_input(&mut ui, &ime_input(fresh).unwrap(), |_| None).consumed);
    assert!(ui.tree.text_edit(first).unwrap().draft().contains("fresh"));
    assert_eq!(ui.tree.text_edit(second).unwrap().draft(), "second");
}

#[test]
fn failed_disable_fences_old_events_until_retry_and_drain() {
    let (mut ui, mut text, [_, second]) = editors();
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    enable(&mut cache, &mut ui);
    assert!(ui.tree.set_focus_in(ui.root, second));
    let mut attempts = 0;
    assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
        assert_eq!(update, ImeUpdate::Disable);
        attempts += 1;
        false
    }));
    assert!(!cache.finish_event_batch());
    assert!(settle(&mut cache, &ui, &mut text).is_empty());
    let late = Ime::Commit("retired".into());
    for event in [&Ime::Enabled, &late, &Ime::Disabled] {
        assert!(cache.admit_event(SURFACE, &ui, event).is_none());
    }
    assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
        assert_eq!(update, ImeUpdate::Disable);
        attempts += 1;
        true
    }));
    assert_eq!(attempts, 2);
    assert!(settle(&mut cache, &ui, &mut text).is_empty());
    assert!(cache.finish_event_batch());
    assert!(matches!(
        settle(&mut cache, &ui, &mut text).first(),
        Some(ImeUpdate::Enable(_))
    ));
    assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
    assert_eq!(enable(&mut cache, &mut ui).occupant.node(), second);
}

#[test]
fn initial_enable_failure_wakes_an_idle_editor_and_blur_cancels_the_retry() {
    let (mut ui, mut text, [first, second]) = editors();
    ui.tree.set_reduced_motion(true);
    let platform = FakeWindow::default();
    let mapping = SurfaceCoordinates::new([240, 80], 1.0, 1.0).mapping();
    let mut cache = ImeCache::default();
    let mut retry = |cache: &mut ImeCache, ui: &HostedSurface| {
        cache.settle_target(
            Some((SURFACE, ui)),
            ui.tree.ime_query(ui.root, &mut text),
            mapping,
            &platform,
        );
    };
    platform.fail_ime_enable.set(true);
    retry(&mut cache, &ui);
    assert!(matches!(
        platform.ime.take().as_slice(),
        [ImeUpdate::Enable(_)]
    ));
    assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_none());

    let due = cache.enable_retry_at.unwrap();
    assert_eq!(
        cache.enable_wake(due - Duration::from_millis(1), || unreachable!()),
        Some(due)
    );
    let mut redraw_requested = false;
    assert_eq!(
        cache.enable_wake(due, || redraw_requested = true),
        Some(due + PLATFORM_RETRY_DELAY)
    );
    assert!(redraw_requested);
    platform.fail_ime_enable.set(false);
    retry(&mut cache, &ui);
    assert!(matches!(
        platform.ime.take().first(),
        Some(ImeUpdate::Enable(_))
    ));
    assert_eq!(cache.enable_wake(due, || unreachable!()), None);
    assert_eq!(enable(&mut cache, &mut ui).occupant.node(), first);

    assert!(cache.admit_event(SURFACE, &ui, &Ime::Disabled).is_some());
    platform.fail_ime_enable.set(true);
    retry(&mut cache, &ui);
    assert!(cache.enable_retry_at.is_some());
    assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_some());
    assert_eq!(cache.enable_wake(due, || unreachable!()), None);

    assert!(ui.tree.set_focus_in(ui.root, second));
    assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
        platform.ime_update(update)
    }));
    assert!(cache.finish_event_batch());
    platform.fail_ime_enable.set(true);
    retry(&mut cache, &ui);
    assert!(cache.enable_retry_at.is_some());
    assert!(cache.validate_target(None, |_| unreachable!()));
    assert_eq!(cache.enable_wake(due, || unreachable!()), None);
    assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_none());
}

#[test]
fn recycled_editor_slot_rejects_its_previous_occupants_commit() {
    let (mut ui, mut text, [node, _]) = editors();
    let mut cache = ImeCache::default();
    settle(&mut cache, &ui, &mut text);
    let initial = enable(&mut cache, &mut ui);
    let late = Ime::Commit("retired".into());
    assert_eq!(cache.admit_event(SURFACE, &ui, &late), Some(initial));

    ui.tree.retire_occupant(node).unwrap();
    assert_eq!(ui.tree.focused(), Some(node));
    assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
    let mut updates = Vec::new();
    assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
        updates.push(update);
        true
    }));
    assert_eq!(updates, [ImeUpdate::Disable]);

    assert!(cache.finish_event_batch());
    ui.tree.set_text_editing(node, true);
    settle(&mut cache, &ui, &mut text);
    assert!(cache.admit_event(SURFACE, &ui, &late).is_none());
    assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "first");

    let current = enable(&mut cache, &mut ui);
    assert_eq!(current.occupant.node(), initial.occupant.node());
    assert_ne!(current.occupant.epoch(), initial.occupant.epoch());
    assert!(current.ime_session_epoch > initial.ime_session_epoch);
    assert_ne!(cache.stamp(SURFACE, &ui), Some(initial));
    let fresh = Ime::Commit("replacement".into());
    assert_eq!(cache.admit_event(SURFACE, &ui, &fresh), Some(current));
    assert!(surface_input(&mut ui, &ime_input(fresh).unwrap(), |_| None).consumed);
    assert!(
        ui.tree
            .text_edit(node)
            .unwrap()
            .draft()
            .contains("replacement")
    );
}
#[test]
fn ime_chaos_replay_same_node_replacement_retires_native_owner_and_discard() {
    use crate::TextSurfaceHostBridge;
    use fret_core::text::{TextInputProjection, TextInputRequest, TextInputTarget};
    use fret_editor::EditorView;
    let mut tree = UiTree::new();
    let node = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
    );
    tree.set_focus(Some(node));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), node);
    let mut bridge = TextSurfaceHostBridge::new(node);
    bridge.mount(&mut ui.tree);
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut cache = ImeCache::default();
    let platform = FakeWindow::default();
    let mapping = SurfaceCoordinates::new([400, 180], 1., 1.).mapping();
    let mut previous = None;
    for (target_id, generation) in [(1, 1), (2, 1), (2, 2)] {
        let mut view = EditorView::from_text("ab");
        view.set_focused(true, 0);
        view.attach_input(TextTargetStamp::new(
            target_id,
            generation,
            ui.tree.seat_stamp(SeatId::PRIMARY),
        ));
        bridge.sync_focus(&mut ui.tree, node, &mut view);
        let bounds = fret_render::Rect::new(0., 0., 400., 180.);
        view.prepare_frame(bounds, &mut text);
        let TextInputProjection::Public(p) = view.input_projection() else {
            unreachable!()
        };
        let stamp = p.stamp();
        view.apply_input(TextInputRequest::SetMarkedText {
            expected_target: stamp.target,
            expected_content: stamp.content,
            expected_composition: stamp.composition,
            text: "ni".into(),
            replace_range_utf16: None,
            relative_selection_utf16: [2; 2],
            clauses: vec![],
        })
        .unwrap();
        view.prepare_frame(bounds, &mut text);
        bridge.invalidate_geometry();
        bridge.sync_ime(&mut ui, &mut view, (0., 0.));
        assert_eq!(view.active_preedit().unwrap().text, "ni");
        if let Some(old) = previous {
            assert!(
                cache
                    .admit_event(SURFACE, &ui, &Ime::Commit("late".into()))
                    .is_none()
            );
            assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
                platform.ime_update(update)
            }));
            assert!(cache.stamp(SURFACE, &ui).is_none());
            assert!(cache.finish_event_batch());
            assert_ne!(cache.ime_session_epoch, old);
            bridge.sync_ime(&mut ui, &mut view, (0., 0.));
            assert!(view.active_preedit().is_some());
        }
        cache.settle_target(
            Some((SURFACE, &ui)),
            ime_query_for(&ui, &mut text),
            mapping,
            &platform,
        );
        assert!(
            cache
                .admit_event(SURFACE, &ui, &Ime::Commit("late".into()))
                .is_none()
        );
        let current = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
        previous = Some(current.ime_session_epoch);
        cache.discard_retired_preedit(&mut ui);
    }
}

#[test]
fn custom_editor_ime_target_admits_cjk_composition_commit_cancel_and_focus_handoff() {
    use crate::session::ImePublication;
    use fret_render::Rect;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let slot = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    let other = tree
        .spawn_child(
            root,
            NodeKind::Text("other".into()),
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.set_text_input(other, Some(Default::default()));
    tree.set_focus(Some(slot));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    ui.layout(
        SurfaceCoordinates::new([320, 120], 1.0, 1.0).surface(),
        &mut text,
    )
    .unwrap();

    let anchor = Rect::new(24.0, 42.0, 2.0, 18.0);
    let mut source = TextInputStamp::default();
    source.target.seat = ui.tree.seat_stamp(SeatId::PRIMARY);
    source.content.doc_rev = 1;
    let mut publication = ImePublication::fixture(slot, source, 0, "let x = 1;", [4; 2]);
    publication.projection = publication.projection.with_geometry(anchor, None, false);
    ui.set_custom_ime(Some(publication));

    let mut cache = ImeCache::default();
    let platform = FakeWindow::default();
    let mapping = SurfaceCoordinates::new([320, 120], 1.0, 1.0).mapping();
    cache.settle_target(
        Some((SURFACE, &ui)),
        ime_query_for(&ui, &mut text),
        mapping,
        &platform,
    );
    let updates = platform.ime.take();
    assert!(updates.contains(&ImeUpdate::Enable([24.0, 42.0, 2.0, 18.0])));
    assert!(updates.contains(&ImeUpdate::Surrounding {
        text: "let x = 1;".into(),
        cursor: 4,
        anchor: 4,
    }));

    let stamp = cache.admit_event(SURFACE, &ui, &Ime::Enabled).unwrap();
    assert_eq!(stamp.occupant.node(), slot);
    assert_eq!(
        cache.admit_event(SURFACE, &ui, &Ime::Preedit("nihao".into(), Some((0, 5)))),
        Some(stamp)
    );
    // Layout refreshes update geometry credentials without retiring edit ownership.
    source.geometry.layout_gen += 1;
    let refreshed = ImePublication::fixture(slot, source, 0, "let x = 1;", [4; 2]);
    ui.set_custom_ime(Some(refreshed));
    assert_eq!(cache.stamp(SURFACE, &ui), Some(stamp));
    assert_eq!(stamp.publication(&ui).unwrap().input_stamp(), source);
    // Simulate active composition moving candidate rect.
    let comp_rect = Rect::new(24.0, 42.0, 48.0, 18.0);
    source.composition.composition_gen += 1;
    source.content.window_rev += 1;
    let mut publication = ImePublication::fixture(slot, source, 0, "let nihao x = 1;", [4, 9]);
    publication.projection = publication
        .projection
        .with_geometry(anchor, Some(comp_rect), false)
        .with_marked(fret_core::text::MarkedRange::new(
            Utf16Range::new(4, 9),
            vec![],
        ))
        .unwrap();
    ui.set_custom_ime(Some(publication));
    #[cfg(target_os = "linux")]
    {
        cache
            .linux_input(stamp, Ime::Preedit("nihao".into(), Some((0, 5))))
            .unwrap();
        assert!(cache.accept_linux_revision(stamp, &ui));
    }
    let stamp = cache.stamp(SURFACE, &ui).unwrap();
    cache.settle_target(
        Some((SURFACE, &ui)),
        ime_query_for(&ui, &mut text),
        mapping,
        &platform,
    );
    assert_eq!(
        platform.ime.take(),
        [
            ImeUpdate::CursorArea([24.0, 42.0, 48.0, 18.0]),
            // Wayland keeps the committed excerpt until the mark settles.
            #[cfg(not(target_os = "linux"))]
            ImeUpdate::Surrounding {
                text: String::new(),
                cursor: 0,
                anchor: 0,
            },
        ]
    );
    assert_eq!(
        cache.admit_event(SURFACE, &ui, &Ime::Commit("你好".into())),
        Some(stamp)
    );

    // Moving focus to a standard TextInput retires the custom IME target and discards preedit.
    ui.tree.set_focus(Some(other));
    assert!(cache.validate_target(Some((SURFACE, &mut ui)), |update| {
        platform.ime_update(update)
    }));
    assert!(ui.discard_requested(slot, source.target, 1).is_some());
    assert_eq!(platform.ime.take(), [ImeUpdate::Disable]);
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("stale".into()))
            .is_none()
    );
}
