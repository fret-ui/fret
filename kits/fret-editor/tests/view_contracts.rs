use fret_core::{
    WakeDemand,
    text::{BeforeInputKind, TextLayoutCache, Utf16Range, target::*},
};
use fret_editor::*;
use fret_render::{Color, DrawList, Rect};
use std::{cell::RefCell, rc::Rc};
fn bounds() -> Rect {
    Rect::new(0., 0., 680., 240.)
}
fn public(v: &EditorView) -> PublicTextInputProjection {
    let TextInputProjection::Public(p) = v.input_projection() else {
        panic!("expected public projection")
    };
    p
}
fn marks(at: usize, c: Color) -> RangeSet<Decoration> {
    let mut b = RangeSetBuilder::new();
    let d = Decoration::syntax(palette_color(c));
    assert_eq!(d.style_class(), StyleClass::PaintOnly);
    b.add(at, at + 3, d);
    b.add(at + 4, at + 9, Decoration::wavy_underline(palette_color(c)));
    b.build()
}
#[test]
fn resident_200k_scroll_move_blink_and_paint_changes() {
    let mut v = EditorView::from_text(&"let value = 42;\n".repeat(200_000));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    let start = v.rope().line_start_byte(100_000).unwrap();
    v.set_focused(true, 0);
    v.set_selection(SelectionSet::single(SelectionRange::caret(start + 4)));
    v.set_diagnostics(marks(start, Color::WHITE), vec![]);
    let y = 100_000. * 21.;
    for i in 0..25 {
        v.set_scroll(0., y + i as f64 * 21.);
        list.clear();
        v.paint(bounds(), 1., &mut cache, &mut list);
    }
    v.set_scroll(0., y);
    list.clear();
    v.paint(bounds(), 1., &mut cache, &mut list);
    let misses = v.shaped_cache_stats().misses;
    let info = allocation_counter::measure(|| {
        for i in 1..=12 {
            v.set_scroll(0., y + (i % 5) as f64 * 21.);
            v.move_horizontal(i % 2 == 1, false);
            assert!(v.tick_blink(i * 530_000_000));
            list.clear();
            v.paint(bounds(), 1., &mut cache, &mut list);
            let mut count = 0;
            v.snapshot()
                .selection_rects(start..start + 8, |_| count += 1);
            assert!(count > 0);
        }
    });
    let next = marks(start, Color::from_srgb8(32, 45, 222, 255));
    let theme = EditorTheme::light();
    let repaint = allocation_counter::measure(|| {
        v.set_theme(theme);
        v.set_diagnostics(next, vec![]);
        list.clear();
        v.paint(bounds(), 1., &mut cache, &mut list);
    });
    eprintln!(
        "resident={} B repaint={} B reshapes={}",
        info.bytes_total,
        repaint.bytes_total,
        v.shaped_cache_stats().misses - misses
    );
    assert_eq!(info.bytes_total, 0);
    assert_eq!(repaint.bytes_total, 0);
    assert_eq!(misses, v.shaped_cache_stats().misses);
}
#[test]
fn degraded_wrap_reaches_last_byte_with_bounded_refinement() {
    let text = "0123456789abcdef".repeat(6400);
    let len = text.len();
    let mut v = EditorView::new(
        &text,
        EditorViewConfig::default().with(|c| {
            c.word_wrap = true;
            c.max_off_viewport_measurements_per_frame = 1;
            c.max_cached_lines = 2;
        }),
        EditorTheme::dark(),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    let f = v.prepare_frame(bounds(), &mut cache);
    assert_eq!(
        f.display_map().wrap_mode(0),
        Some(LineWrapMode::DegradedChunked)
    );
    assert!(f.stats().misses <= 2);
    v.set_selection(SelectionSet::single(SelectionRange::new(len - 10, len)));
    v.set_scroll(0., f64::MAX);
    for _ in 0..27 {
        let before = v.shaped_cache_stats();
        list.clear();
        v.paint(bounds(), 1., &mut cache, &mut list);
        let f = v.snapshot();
        assert!(f.offscreen_measurements() <= 1);
        assert!(f.stats().misses - before.misses <= 2);
        assert!(!list.glyphs().is_empty());
        let r = f.primary_caret().expect("end chunk must stay pinned");
        assert!(
            r.y >= 0. && r.y + r.height <= bounds().height + 0.1,
            "{r:?}"
        );
        assert!(matches!(f.hit_test([r.x+0.1,r.y+6.]),EditorViewHit::Text{byte,..} if byte==len));
        let mut n = 0;
        f.selection_rects(len - 10..len, |_| n += 1);
        assert!(n > 0);
    }
}
#[test]
fn snapshot_queries_are_repeatable_with_more_rows_than_cache_slots() {
    let mut v = EditorView::new(
        &"one two\n".repeat(60),
        EditorViewConfig::default().with(|c| c.max_cached_lines = 1),
        EditorTheme::dark(),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    v.prepare_frame(bounds(), &mut cache);
    let f = v.snapshot();
    let r = f.primary_caret().unwrap();
    let pos = [r.x + 0.1, r.y + 4.];
    let hit = f.hit_test(pos);
    let stats = f.stats();
    assert!(stats.cached_lines > stats.capacity);
    let geometry = v.bounds_for_range(Utf16Range::new(0, 3)).unwrap();
    let p = public(&v);
    let a = v.a11y_selection().unwrap();
    let runs = || {
        let mut keys = vec![];
        v.visit_a11y_runs(&mut |r| keys.push((r.run_key(), r.run().line(), r.run().bounds())));
        keys
    };
    let original = runs();
    assert!(original.len() > 5);
    assert!(original.windows(2).all(|w| w[0].1 < w[1].1));
    for _ in 0..5 {
        assert_eq!(f.hit_test(pos), hit);
        assert_eq!(v.position_at_point(pos).unwrap().offset_utf16(), 0);
        assert_eq!(v.bounds_for_range(Utf16Range::new(0, 3)).unwrap(), geometry);
        assert_eq!(public(&v).stamp(), p.stamp());
        assert_eq!(v.a11y_selection(), Some(a));
        assert_eq!(runs(), original);
        list.clear();
        v.paint_prepared(bounds(), 1., &mut list);
        assert_eq!(f.stats(), stats);
    }
}
#[test]
fn shared_edit_preserves_other_views_folds_scroll_and_selection() {
    let mut store = EditorStore::new();
    let doc = store.open_document(&"line\n".repeat(100), SettlementMode::Standalone);
    let a = store.open_view(doc).unwrap();
    let b = store.open_view(doc).unwrap();
    let shared = Rc::new(RefCell::new(store));
    let mut a = EditorView::from_store(shared.clone(), a).unwrap();
    let mut b = EditorView::from_store(shared, b).unwrap();
    let mut cache = TextLayoutCache::with_bundled_fonts();
    b.toggle_fold_range(FoldRange::new(4, 9));
    b.set_selection(SelectionSet::single(SelectionRange::caret(16)));
    b.set_scroll(0., 20.);
    a.prepare_frame(bounds(), &mut cache);
    b.prepare_frame(bounds(), &mut cache);
    assert_eq!(public(&a).stamp().content, public(&b).stamp().content);
    assert_ne!(public(&a).stamp().target, public(&b).stamp().target);
    a.insert_text("X", BeforeInputKind::InsertText, 1).unwrap();
    assert_eq!(public(&b).text().chars().next(), Some('l'));
    b.prepare_frame(bounds(), &mut cache);
    assert!(
        b.snapshot()
            .display_map()
            .paragraphs()
            .next()
            .unwrap()
            .1
            .text()
            .unwrap()
            .starts_with('X')
    );
    assert!(b.viewport().folds().is_line_hidden(7));
    assert!(!a.viewport().folds().is_line_hidden(7));
    assert_eq!(a.selection().primary().head, 1);
    assert_eq!(b.selection().primary().head, 17);
    assert_eq!(b.scroll_offset().1, 20.);
    assert_eq!(a.scroll_offset().1, 0.);
}
#[test]
fn ime_requests_and_privacy() {
    use TextInputRequest::*;
    let mut v = EditorView::from_text("abc");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut apply = |v: &mut EditorView, request: TextInputRequest| {
        assert_eq!(v.apply_input(request), Ok(TextInputOutcome::Applied));
        v.prepare_frame(bounds(), &mut cache);
        public(v).stamp()
    };
    let mut s = public(&v).stamp();
    s = apply(
        &mut v,
        SetSelection {
            expected_target: s.target,
            expected_content: s.content,
            selection_utf16: [2, 1],
        },
    );
    assert_eq!(public(&v).selection_utf16(), [2, 1]);
    let mark = |s: TextInputStamp| SetMarkedText {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        replace_range_utf16: None,
        text: "🐈中".into(),
        relative_selection_utf16: [2, 2],
        clauses: vec![],
    };
    s = apply(&mut v, mark(s));
    let range = Utf16Range::new(1, 4);
    assert_eq!(public(&v).marked().unwrap().range(), range);
    assert_eq!(v.text_for_range(range).unwrap().text(), "🐈中");
    let caret = v.snapshot().primary_caret().unwrap();
    assert_eq!(
        v.position_at_point([caret.x + 0.1, caret.y + 5.])
            .unwrap()
            .offset_utf16(),
        3
    );
    assert!(v.bounds_for_range(range).unwrap().rect().width > 0.);
    s = apply(&mut v, CancelComposition { expected: s });
    assert_eq!(v.rope().to_string(), "abc");
    s = apply(&mut v, mark(s));
    s = apply(
        &mut v,
        CommitComposition {
            expected: s,
            text: "X".into(),
        },
    );
    assert_eq!(v.rope().to_string(), "aXc");
    s = apply(&mut v, mark(s));
    s = apply(&mut v, UnmarkText { expected: s });
    assert_eq!(v.rope().to_string(), "aX🐈中c");
    s = apply(
        &mut v,
        DeleteSurrounding {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            before_bytes: 7,
            after_bytes: 0,
        },
    );
    apply(
        &mut v,
        ReplaceRange {
            selection_after_utf16: None,
            expected_target: s.target,
            expected_content: s.content,
            range_utf16: Utf16Range::new(1, 2),
            text: "b".into(),
        },
    );
    assert_eq!(v.rope().to_string(), "abc");
    v.set_protected(true);
    assert!(matches!(
        v.input_projection(),
        TextInputProjection::Protected(_)
    ));
    assert_eq!(
        v.text_for_range(range).unwrap_err(),
        TextInputError::Protected
    );
    assert_eq!(
        v.bounds_for_range(range).unwrap_err(),
        TextInputError::Protected
    );
    assert_eq!(
        v.position_at_point([100., 1.]).unwrap_err(),
        TextInputError::Protected
    );
    assert!(v.a11y_selection().is_none());
    v.visit_a11y_runs(&mut |_| panic!("protected"));
}
#[test]
fn smooth_scroll_preserves_caret_run_and_bounded_window() {
    let mut v = EditorView::from_text(&"a line\n".repeat(100_000));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut key = None;
    v.set_selection(SelectionSet::single(SelectionRange::caret(50_000 * 7 + 2)));
    for i in 0..120 {
        v.set_scroll(0., 49_995. * 21. + i as f64 * 3.);
        v.prepare_frame(bounds(), &mut cache);
        assert!(v.a11y_meta().is_windowed() && !v.a11y_meta().allows_set_value());
        assert!(public(&v).text().len() <= 16 * 1024);
        let next = v.a11y_selection().unwrap().focus;
        assert_eq!(*key.get_or_insert(next), next);
    }
}
#[test]
fn chord_router_and_idle_demand() {
    use fret_core::{
        ActionId, FocusMode, InputEvent, KeyChord, KeyCode, KeyStroke, Modifiers, NodeKind,
        NodeStyle, ShortcutPlatform, ShortcutStroke, UiAction, UiTree,
    };
    let mut tree = UiTree::new();
    tree.set_shortcut_platform(ShortcutPlatform::Control);
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
    );
    tree.set_key_context(root, Some(EditorKeymap::context()));
    tree.set_focus(Some(root));
    let stroke = |s: &str| {
        KeyStroke::logical(
            KeyCode::Character(s.into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        )
    };
    let mut map = EditorKeymap::default();
    let chord = KeyChord::new(["k", "a"].map(|s| ShortcutStroke::from(stroke(s)))).unwrap();
    map.bind(ActionId(1), chord, CommandId::SelectAll);
    map.install(tree.keymap_mut());
    let mut v = EditorView::from_text("one\ntwo");
    assert_eq!(v.wake_demand(0), WakeDemand::Parked);
    for key in ["k", "a"] {
        assert!(
            tree.dispatch(
                root,
                InputEvent::KeyDown {
                    stroke: stroke(key),
                    repeat: false
                },
                Default::default()
            )
            .consumed
        );
        for a in tree.drain_actions() {
            if let UiAction::Trigger { action, .. } = a {
                assert!(map.dispatch(&mut v, action, 0).unwrap());
            }
        }
    }
    assert_eq!(v.selection().primary().range(), 0..7);
    v.set_focused(true, 0);
    assert!(matches!(
        v.wake_demand(1),
        WakeDemand::OneShotDeadline { .. }
    ));
    v.set_config(v.config().clone().with(|c| c.caret_blink_interval_ms = 0));
    assert_eq!(v.wake_demand(10), WakeDemand::Parked);
    v.set_search_query(SearchQuery::literal("one", Default::default()))
        .unwrap();
    v.schedule_background_work();
    let mut budget = StepBudget::default();
    budget.max_lines = 1;
    let mut steps = 0;
    while v.advance_background_work(budget) {
        steps += 1;
        assert!(steps < 100);
    }
    assert!(steps > 0);
    assert_eq!(v.background_matches().len(), 1);
    assert_eq!(v.wake_demand(12), WakeDemand::Parked);
}
#[test]
fn spacer_ids_and_owner_stay_reserved_through_the_band_snapshot() {
    let mut v = EditorView::from_text("x");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    assert!(v.set_block_spacers(vec![BlockSpacer::new(0, 12.).unwrap()]));
    let spacer = v.prepare_frame(bounds(), &mut cache).bands()[0].band();
    let id = spacer.id();
    let owner = spacer.owner();
    assert_eq!(owner, BlockOwnerId::new(u64::MAX));
    assert_ne!(id, BlockId::new(id.get()));
    assert!(!v.upsert_block_band(spacer));
    assert!(!v.remove_owner_block_band(owner, id));
    assert!(!v.remove_block_band(id));
    assert!(!v.replace_owner_bands(owner, vec![]));
    assert!(!v.modify_owner_bands(owner, &[id], &[]));
    let other = BlockBand::new(
        BlockId::new(id.get()),
        BlockOwnerId::new(1),
        spacer.placement(),
        10.,
    )
    .unwrap();
    assert!(v.upsert_block_band(other));
    assert!(v.remove_block_band(other.id()));
    assert_eq!(v.block_band(id), Some(spacer));
    assert!(v.set_block_spacers(vec![]));
    assert!(v.block_band(id).is_none());
    let reused = BlockBand::new(id, other.owner(), spacer.placement(), 10.).unwrap();
    assert!(!v.upsert_block_band(reused));
    assert!(!v.modify_owner_bands(other.owner(), &[], &[reused]));
    assert!(!v.replace_owner_bands(other.owner(), vec![reused]));
    assert!(v.set_block_spacers(vec![BlockSpacer::new(0, 12.).unwrap()]));
    assert_eq!(v.block_band(id), Some(spacer));
}

#[test]
fn transforms_spacers_and_width_reflow() {
    for h in [f32::NAN, f32::INFINITY, -1.] {
        assert!(BlockSpacer::new(0, h).is_none());
    }
    let mut v = EditorView::new(
        "a\tb\nfold\ninside\nlast",
        EditorViewConfig::default().with(|c| c.word_wrap = true),
        EditorTheme::dark(),
    );
    v.toggle_fold_range(FoldRange::new(1, 2));
    v.set_inlay_hints(vec![InlayHint::themed(2, InlayHintKind::Type, "type")]);
    assert!(v.set_block_spacers(vec![BlockSpacer::new(0, 30.).unwrap()]));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let f = v.prepare_frame(bounds(), &mut cache);
    assert_eq!(f.bands()[0].rect().height, 30.);
    let mut rows = f.display_map().paragraphs();
    let (_, map, _, origin) = rows.next().unwrap();
    assert_eq!(origin[1], 30.);
    for b in [Bias::Left, Bias::Right] {
        for i in 0..=3 {
            let p = DocByte(i);
            assert_eq!(map.transform_to_doc(map.doc_to_transform(p, b), b), p);
        }
    }
    assert!(
        rows.next()
            .unwrap()
            .1
            .runs()
            .iter()
            .any(|r| r.kind() == TransformKind::Fold)
    );
    drop(rows);
    let before = f.stats();
    let after = v
        .prepare_frame(Rect::new(0., 0., 340., 240.), &mut cache)
        .stats();
    assert_eq!(before.misses, after.misses);
    assert!(after.reflows > before.reflows);
}

#[test]
fn native_union_uses_all_shaped_rows_and_requires_current_layout() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for source in ["ab\ncd", "ab\r\ncd", "🚀\ncd"] {
        let mut view = EditorView::from_text(source);
        let end = source.encode_utf16().count();
        let range = Utf16Range::new(0, end);
        assert!(view.union_bounds_for_range(range).is_err());
        view.prepare_frame(bounds(), &mut cache);
        let first = view.bounds_for_range(Utf16Range::new(0, 2)).unwrap().rect();
        let last = view
            .bounds_for_range(Utf16Range::new(end - 2, end))
            .unwrap()
            .rect();
        let extent = view.union_bounds_for_range(range).unwrap();
        assert_eq!(extent.actual(), range);
        assert_eq!(extent.rect(), first.bounding_union(last).unwrap());
        assert!(extent.rect().height > first.height);
        let expected = public(&view).stamp();
        view.type_text(expected, "x", 0).unwrap();
        assert_eq!(
            view.union_bounds_for_range(range),
            Err(TextInputError::PendingLayout)
        );
    }
}

#[test]
fn native_range_returns_first_line_and_preserves_mark_direction() {
    let mut v = EditorView::from_text("abc\nxyz");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(
        v.bounds_for_range(Utf16Range::new(1, 6)).unwrap().actual(),
        Utf16Range::new(1, 3)
    );
    let s = public(&v).stamp();
    v.apply_input(TextInputRequest::SetMarkedText {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        replace_range_utf16: Some(Utf16Range::new(0, 3)),
        text: "a\tb".into(),
        relative_selection_utf16: [3, 2],
        clauses: vec![],
    })
    .unwrap();
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(public(&v).selection_utf16(), [3, 2]);
    let r = v.bounds_for_range(Utf16Range::new(2, 2)).unwrap().rect();
    assert_eq!(r.x, v.snapshot().primary_caret().unwrap().x);
    assert_eq!(
        v.position_at_point([r.x + 0.1, r.y + 3.])
            .unwrap()
            .offset_utf16(),
        2
    );
}
#[test]
fn metric_tokens_and_inline_objects_invalidate_shape() {
    let mut v = EditorView::from_text("abcd");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let before = v.prepare_frame(bounds(), &mut cache).stats().misses;
    let mut marks = RangeSetBuilder::new();
    let mut d = Decoration::default();
    let mut m = MetricStyle::default();
    m.features = Some(StyleTokenId::new(1));
    m.weight = Some(750);
    d.metrics = Some(m);
    marks.add(0, 2, d);
    let mut d = Decoration::default();
    let mut m = MetricStyle::default();
    m.inline_width = Some(32.);
    d.metrics = Some(m);
    marks.add_point(3, d);
    v.set_diagnostics(marks.build(), vec![]);
    let f = v.prepare_frame(bounds(), &mut cache);
    assert_eq!(f.stats().misses, before + 1);
    let mut width = None;
    f.display_map()
        .paragraphs()
        .next()
        .unwrap()
        .2
        .inline_boxes(|_, r| width = Some(r.width));
    assert_eq!(width, Some(32.));
    v.set_font_features(StyleTokenId::new(1), [(*b"liga", 0)].into_iter().collect());
    assert_eq!(
        v.prepare_frame(bounds(), &mut cache).stats().misses,
        before + 2
    );
}

#[test]
fn completion_click_uses_the_published_menu() {
    let mut v = EditorView::from_text("");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.start_completion(CompletionSession::new(
        vec![
            CompletionItem::new("first", Default::default()),
            CompletionItem::new("second", Default::default()),
        ],
        "",
    ));
    let r = v
        .prepare_frame(bounds(), &mut cache)
        .completion_bounds()
        .unwrap();
    let result = v.pointer_down(
        [r.x + 10., r.y + r.height * 0.75],
        1,
        EditorModifiers::default(),
        0,
        &mut cache,
    );
    assert!(result.handled);
    assert_eq!(v.rope().to_string(), "second");
    assert!(
        v.prepare_frame(bounds(), &mut cache)
            .completion_bounds()
            .is_none()
    );
}

fn shared_views(text: &str) -> (SharedEditorStore, EditorView, EditorView) {
    let mut store = EditorStore::new();
    let doc = store.open_document(text, SettlementMode::Standalone);
    let a = store.open_view(doc).unwrap();
    let b = store.open_view(doc).unwrap();
    let shared = Rc::new(RefCell::new(store));
    (
        shared.clone(),
        EditorView::from_store(shared.clone(), a).unwrap(),
        EditorView::from_store(shared, b).unwrap(),
    )
}
#[test]
fn protected_plugin_and_debug_redact_both_formats() {
    const SECRET: &str = "private_72e43f_compose";
    fn check(t: &impl std::fmt::Debug) {
        for s in [format!("{t:?}"), format!("{t:#?}")] {
            assert!(!s.contains(SECRET));
        }
    }
    let mut v = EditorView::from_text(SECRET);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.set_before_input_hook(|event| {
        check(event);
        fret_core::text::BeforeInputDecision::Accept
    });
    for protected in [false, true, false, true] {
        v.set_protected(protected);
        if protected {
            assert!(
                v.snapshot()
                    .display_map()
                    .paragraphs()
                    .all(|(_, m, _, _)| m.text().is_none())
            );
        }
        assert!(
            v.insert_text(SECRET, BeforeInputKind::InsertText, 1)
                .unwrap()
        );
        v.ime_begin_or_update(ActivePreedit::new(0, SECRET, 0..0))
            .unwrap();
        check(v.active_preedit().unwrap());
        let f = v.prepare_frame(bounds(), &mut cache);
        check(f);
        check(f.display_map());
        let (_, map, paragraph, _) = f.display_map().paragraphs().next().unwrap();
        check(map);
        check(paragraph);
        assert_eq!(map.text().is_none(), protected);
        check(&v.project_windowed_ime(&mut cache));
        check(&v.project_windowed_a11y(&mut cache));
    }
}
#[test]
fn composition_rebases_and_retargets_only_the_new_range() {
    let (store, mut a, mut b) = shared_views("abcDEFghi");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let old = b
        .ime_begin_or_update(ActivePreedit::new(3, "old", 3..3).with_replace_range(3..6))
        .unwrap();
    a.insert_text("+", BeforeInputKind::InsertText, 0).unwrap();
    b.prepare_frame(bounds(), &mut cache);
    assert_eq!(b.active_preedit().unwrap().replace_range(), 4..7);
    assert_eq!(public(&b).text(), "+abcoldghi");
    let new = b
        .ime_begin_or_update(ActivePreedit::new(7, "new", 3..3).with_replace_range(7..10))
        .unwrap();
    assert_ne!(old, new);
    assert!(!b.ime_commit_for_generation(old, "late", 1).unwrap());
    assert!(b.ime_commit_for_generation(new, "!", 2).unwrap());
    assert_eq!(b.rope(), "+abcDEF!");
    assert!(
        store
            .borrow()
            .view(b.view_key())
            .unwrap()
            .composition()
            .is_none()
    );
}
#[test]
fn detached_handles_revoke_publications_and_reject_input() {
    for document in [true, false] {
        let (store, mut v, _) = shared_views("gone");
        let mut cache = TextLayoutCache::with_bundled_fonts();
        v.set_focused(true, 0);
        v.schedule_background_work();
        v.ime_begin_or_update(ActivePreedit::new(0, "test", 0..0))
            .unwrap();
        v.prepare_frame(bounds(), &mut cache);
        let expected = public(&v).stamp();
        if document {
            assert!(store.borrow_mut().close_document(v.document_key()));
        } else {
            assert!(store.borrow_mut().close_view(v.view_key()));
        }
        assert!(!v.is_attached() && v.try_document().is_none() && v.document().is_none());
        assert!(v.snapshot().display_map().paragraphs().next().is_none());
        assert!(v.active_preedit().is_none());
        assert_eq!(
            v.ime_commit_for_generation(v.composition_generation(), "no", 1),
            Err(TransactionError::InvalidHandle)
        );
        assert_eq!(
            v.apply_input(TextInputRequest::CancelComposition { expected }),
            Err(TextInputError::Unavailable)
        );
        assert!(
            v.prepare_frame(bounds(), &mut cache)
                .display_map()
                .paragraphs()
                .next()
                .is_none()
        );
        assert_eq!(v.wake_demand(0), WakeDemand::Parked);
        assert!(v.active_preedit().is_none());
        assert!(!v.advance_background_work(StepBudget::UNLIMITED));
        assert!(v.a11y_selection().is_none());
        assert_eq!(
            v.ime_begin_or_update(ActivePreedit::default()),
            Err(TransactionError::InvalidHandle)
        );
        assert_eq!(v.ime_commit("no", 1), Err(TransactionError::InvalidHandle));
        assert_eq!(
            v.insert_text("no", BeforeInputKind::InsertText, 1),
            Err(TransactionError::InvalidHandle)
        );
    }
}
#[test]
fn remote_lines_preserve_decorations_and_reading_anchor() {
    for evict in [false, true] {
        let (store, mut a, mut b) = shared_views(&"line text\n".repeat(1000));
        if evict {
            store
                .borrow_mut()
                .set_revision_limits(b.document_key(), 0, 0)
                .unwrap();
        }
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let at = b.rope().line_start_byte(500).unwrap();
        b.set_diagnostics(
            marks(at, Color::WHITE),
            vec![OverviewMarker::new(500, DiagnosticSeverity::Error)],
        );
        b.set_inlay_hints(vec![InlayHint::themed(at, InlayHintKind::Type, "ok")]);
        b.prepare_frame(bounds(), &mut cache);
        b.set_scroll(0., b.viewport().extents().line_offset(500) + 3.);
        b.prepare_frame(bounds(), &mut cache);
        let initial = b
            .snapshot()
            .byte_rect(at, VisualAffinity::Downstream)
            .unwrap();
        a.insert_text(&"new\n".repeat(10), BeforeInputKind::InsertText, 1)
            .unwrap();
        b.prepare_frame(bounds(), &mut cache);
        let shifted = b.rope().line_start_byte(510).unwrap();
        assert_eq!(b.inlay_hints()[0].anchor, shifted);
        assert_eq!(b.overview_markers()[0].line, 510);
        assert_eq!(b.diagnostics().iter().next().unwrap().0, shifted);
        assert_eq!(
            b.snapshot()
                .byte_rect(shifted, VisualAffinity::Downstream)
                .unwrap()
                .y,
            initial.y
        );
    }
}
fn stamp(v: &dyn TextInputTarget) -> TextInputStamp {
    match v.input_projection() {
        TextInputProjection::Public(p) => p.stamp(),
        TextInputProjection::Protected(p) => p.edit_stamp(),
        _ => panic!(),
    }
}
fn marked(
    s: TextInputStamp,
    text: &str,
    selection: [usize; 2],
    range: Option<Utf16Range>,
) -> TextInputRequest {
    TextInputRequest::SetMarkedText {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        replace_range_utf16: range,
        text: text.into(),
        relative_selection_utf16: selection,
        clauses: vec![],
    }
}
#[test]
fn sequential_native_input_without_layout() {
    use TextInputRequest::*;
    fn exercise(v: &mut dyn TextInputTarget) {
        v.apply_input(InsertText {
            expected: stamp(v),
            text: "a".into(),
        })
        .unwrap();
        for finish in 0..3 {
            for text in ["x", "文"] {
                v.apply_input(marked(stamp(v), text, [1, 1], None)).unwrap();
            }
            let expected = stamp(v);
            let request = match finish {
                0 => CommitComposition {
                    expected,
                    text: "字".into(),
                },
                1 => UnmarkText { expected },
                _ => CancelComposition { expected },
            };
            assert_eq!(v.apply_input(request), Ok(TextInputOutcome::Applied));
        }
    }
    for protected in [true, false] {
        let mut v = EditorView::default();
        v.set_protected(protected);
        exercise(&mut v);
        assert_eq!(v.rope(), "a字文");
        if !protected {
            assert_eq!(public(&v).text(), "a字文");
            assert_eq!(
                v.bounds_for_range(Utf16Range::new(0, 0)).unwrap_err(),
                TextInputError::PendingLayout
            );
            let s = stamp(&v);
            v.apply_input(SetSelection {
                expected_target: s.target,
                expected_content: s.content,
                selection_utf16: [2, 1],
            })
            .unwrap();
            assert_eq!(public(&v).selection_utf16(), [2, 1]);
            let s = stamp(&v);
            v.apply_input(DeleteSurrounding {
                expected_target: s.target,
                expected_content: s.content,
                expected_composition: s.composition,
                before_bytes: 1,
                after_bytes: 0,
            })
            .unwrap();
            assert_eq!(public(&v).text(), "字文");
            assert_eq!(public(&v).selection_utf16(), [1, 0]);
            let s = stamp(&v);
            v.apply_input(ReplaceRange {
                selection_after_utf16: None,
                expected_target: s.target,
                expected_content: s.content,
                range_utf16: Utf16Range::new(0, 2),
                text: "new".into(),
            })
            .unwrap();
            assert_eq!(public(&v).text(), "new");
            v.apply_input(marked(stamp(&v), "!", [1, 1], None)).unwrap();
            assert_eq!(public(&v).text(), "new!");
        }
    }
}
#[test]
fn native_ranges_reject_partial_stale_and_out_of_window_edits() {
    use TextInputRequest::*;
    let mut v = EditorView::from_text("abc");
    let delete = |s: TextInputStamp, before_bytes| DeleteSurrounding {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        before_bytes,
        after_bytes: 0,
    };
    let replace = |s: TextInputStamp, a, b| ReplaceRange {
        selection_after_utf16: None,
        expected_target: s.target,
        expected_content: s.content,
        range_utf16: Utf16Range::new(a, b),
        text: "Q".into(),
    };
    v.apply_input(marked(stamp(&v), "XY", [2, 2], Some(Utf16Range::new(2, 2))))
        .unwrap();
    let s = stamp(&v);
    assert_eq!(public(&v).text(), "abXYc");
    assert_eq!(
        v.apply_input(delete(s, 1)),
        Err(TextInputError::StaleComposition)
    );
    for r in [
        replace(s, 2, 3),
        replace(s, 1, 3),
        marked(s, "Q", [1, 1], Some(Utf16Range::new(3, 4))),
        SetSelection {
            expected_target: s.target,
            expected_content: s.content,
            selection_utf16: [3, 3],
        },
    ] {
        assert_eq!(v.apply_input(r), Err(TextInputError::InvalidBoundary));
        assert_eq!(stamp(&v), s);
        assert_eq!(v.rope(), "abc");
        assert_eq!(v.active_preedit().unwrap().text, "XY");
    }
    v.apply_input(marked(s, "ZZ", [2, 2], None)).unwrap();
    assert_eq!(
        v.apply_input(replace(s, 2, 4)),
        Err(TextInputError::StaleContent)
    );
    v.apply_input(replace(stamp(&v), 2, 4)).unwrap();
    assert_eq!(v.rope(), "abQc");
    let mut v = EditorView::from_text(&"x".repeat(40000));
    v.set_selection(SelectionSet::caret(20000));
    v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
    assert_eq!(
        v.apply_input(delete(stamp(&v), 17000)),
        Err(TextInputError::InvalidBoundary)
    );
    for (text, at) in [("a\r\nb", 3), ("a猫b", 4)] {
        let mut v = EditorView::from_text(text);
        v.set_selection(SelectionSet::caret(at));
        v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
        assert_eq!(
            v.apply_input(delete(stamp(&v), 1)),
            Err(TextInputError::InvalidBoundary)
        );
        assert_eq!(v.rope(), text);
    }
}
#[test]
fn joined_crlf_visual_stops_round_trip() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (doc, r, pre) in [
        ("aX\nb", 1..2, "\r"),
        ("a\rXb", 2..3, "\n"),
        ("a\rX\nb", 2..3, ""),
    ] {
        for selection in [[0, 0], [1, 1], [1, 0], [0, 1]] {
            if pre.is_empty() && selection != [0, 0] {
                continue;
            }
            let mut v = EditorView::from_text(doc);
            v.apply_input(marked(
                stamp(&v),
                pre,
                selection,
                Some(Utf16Range::new(r.start, r.end)),
            ))
            .unwrap();
            v.prepare_frame(bounds(), &mut cache);
            let offsets = selection.map(|i| if i == 1 || pre.is_empty() { 3 } else { 1 });
            assert_eq!(public(&v).selection_utf16(), offsets);
            let caret = v.snapshot().primary_caret().unwrap();
            for at in [1, 3] {
                let rect = v.bounds_for_range(Utf16Range::new(at, at)).unwrap().rect();
                if at == offsets[1] {
                    assert_eq!(caret, rect, "{doc:?} {selection:?}");
                }
                let hit = v
                    .position_at_point([rect.x + 0.01, rect.y + rect.height / 2.])
                    .unwrap();
                assert_eq!(hit.offset_utf16(), at, "{doc:?} {selection:?}");
                use fret_core::text::Affinity;
                assert_eq!(
                    hit.affinity(),
                    if at == 1 {
                        Affinity::Upstream
                    } else {
                        Affinity::Downstream
                    }
                );
            }
            let a = v.bounds_for_range(Utf16Range::new(1, 1)).unwrap().rect();
            let b = v.bounds_for_range(Utf16Range::new(3, 3)).unwrap().rect();
            assert!((b.y - a.y - a.height).abs() < 1.0);
            let br = Utf16Range::new(1, 3);
            let mark = v.bounds_for_range(br).unwrap();
            assert_eq!(mark.actual(), br);
            assert_eq!(mark.rect(), a);
        }
    }
}

#[test]
fn command_policy_and_expansion_limits_cover_every_entry() {
    use CommandId::*;
    use fret_core::{
        ActionId, KeyChord, KeyCode, KeyStroke, ShortcutStroke,
        text::{BeforeInputDecision, BeforeInputPolicy, FilterMode, InputCharset},
    };
    let mut view = EditorView::from_text("\twords here\nnext");
    view.set_before_input_hook(|_| BeforeInputDecision::Reject);
    for command in [
        InsertTab,
        InsertNewline,
        Indent,
        Outdent,
        DeleteBackward,
        DeleteForward,
        DeleteWordBackward,
        DeleteWordForward,
        DeleteLine,
    ] {
        view.set_selection(SelectionSet::caret(3));
        assert!(!view.execute_command(command, 0).unwrap(), "{command:?}");
        assert_eq!(view.rope(), "\twords here\nnext");
    }
    assert!(view.execute_command(SelectAll, 0).unwrap());
    let mut view = EditorView::default();
    let mut keys = EditorKeymap::default();
    keys.bind(
        ActionId(1),
        KeyChord::single(ShortcutStroke::from(KeyStroke::logical(
            KeyCode::Tab,
            Default::default(),
        ))),
        InsertTab,
    );
    view.set_before_input_policy(BeforeInputPolicy::charset(
        InputCharset::AsciiAlphanumeric,
        FilterMode::Reject,
    ));
    assert!(!view.execute_command(InsertTab, 1).unwrap());
    assert!(!keys.dispatch(&mut view, ActionId(1), 1).unwrap());
    assert_eq!(
        view.apply_input(TextInputRequest::InsertText {
            expected: stamp(&view),
            text: "\t".into()
        }),
        Err(TextInputError::Rejected)
    );
    assert_eq!(view.rope(), "");
    for multi in [false, true] {
        let mut view = EditorView::from_text("abc");
        if multi {
            view.set_selection(SelectionSet::from_ranges(
                [SelectionRange::caret(0), SelectionRange::caret(3)],
                0,
                view.rope(),
            ));
        }
        view.set_config(
            view.config()
                .clone()
                .with(|c| c.max_paste_expanded_bytes = 4),
        );
        view.start_completion(CompletionSession::new(
            vec![CompletionItem::new(
                if multi { "abc" } else { "abcde" },
                Default::default(),
            )],
            "",
        ));
        assert!(!view.handle_ide_key(IdeKey::Tab, 5, 0).unwrap());
        view.handle_ide_key(IdeKey::Escape, 5, 0).unwrap();
        view.set_ghost_text("abcde");
        assert!(!view.handle_ide_key(IdeKey::Tab, 5, 0).unwrap());
        view.set_before_input_hook(|_| BeforeInputDecision::Replace("abcde".into()));
        assert!(!view.execute_command(InsertTab, 1).unwrap());
        assert_eq!(view.rope(), "abc");
    }
    let mut view = EditorView::from_text("{\na\nb");
    view.set_config(
        view.config()
            .clone()
            .with(|c| c.max_paste_expanded_bytes = 2),
    );
    view.set_selection(SelectionSet::caret(1));
    assert!(!view.smart_newline("    ", 0).unwrap());
    view.execute_command(SelectAll, 0).unwrap();
    assert!(!view.insert_pair_or_skip('(', 0).unwrap());
    assert!(!view.toggle_line_comment(0).unwrap());
    assert!(!view.execute_command(Indent, 0).unwrap());
    assert_eq!(view.rope(), "{\na\nb");
}
#[test]
fn smart_backspace_uses_kernel_pairs_at_all_cursors() {
    for (text, heads, expected) in [
        (r#"\"""#, vec![2], r#"\""#),
        ("<>", vec![1], ""),
        (r#"<> () \"""#, vec![1, 4, 8], r#"  \""#),
    ] {
        let mut v = EditorView::from_text(text);
        v.set_selection(SelectionSet::from_ranges(
            heads.into_iter().map(SelectionRange::caret),
            0,
            v.rope(),
        ));
        assert!(v.smart_backspace(0).unwrap());
        assert_eq!(v.rope(), expected);
    }
}
#[test]
fn focused_editor_context_isolates_shortcuts_chords_and_timeouts() {
    use fret_core::{
        ActionInterner, FocusMode, InputEvent, KeyChord, KeyCode, KeyStroke, Modifiers, NodeKind,
        NodeStyle, ShortcutPlatform, ShortcutStroke, UiAction, UiTree,
    };
    let mut tree = UiTree::new();
    tree.set_shortcut_platform(ShortcutPlatform::Control);
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let [input, a, b] = [true, false, false].map(|normal| {
        let node = tree.spawn(
            if normal {
                NodeKind::Text("plain".into())
            } else {
                NodeKind::Box
            },
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        );
        tree.append_child(root, node).unwrap();
        if normal {
            tree.set_text_editing(node, true);
        } else {
            tree.set_key_context(node, Some(EditorKeymap::context()));
        }
        node
    });
    let mut ids = ActionInterner::default();
    let mut keys = EditorKeymap::standard(&mut ids);
    let stroke = |s: &str| {
        KeyStroke::logical(
            KeyCode::Character(s.into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        )
    };
    keys.bind(
        ids.intern("editor.chord"),
        KeyChord::new(["k", "s"].map(|s| ShortcutStroke::from(stroke(s)))).unwrap(),
        CommandId::SelectAll,
    );
    keys.install(tree.keymap_mut());
    let mut views = [
        EditorView::from_text("first"),
        EditorView::from_text("second"),
    ];
    let key = |tree: &mut UiTree, key: &str| {
        let _ = tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: stroke(key),
                repeat: false,
            },
            Default::default(),
        );
        tree.drain_actions()
            .filter_map(|a| {
                if let UiAction::Trigger { source, action, .. } = a {
                    Some((source, action))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    tree.set_focus(Some(input));
    for k in ["a", "z", "k"] {
        assert!(key(&mut tree, k).is_empty());
        assert!(tree.pending_key_chord().is_none());
    }
    tree.set_focus(Some(a));
    key(&mut tree, "k");
    assert!(tree.pending_key_chord().is_some());
    tree.set_focus(Some(b));
    assert!(key(&mut tree, "s").is_empty());
    tree.sample_keymap_time(1);
    key(&mut tree, "k");
    assert!(tree.pending_key_chord().is_some());
    tree.sample_keymap_time(10_000_000_000);
    let _ = tree.resolve_keymap_deadlines();
    assert!(tree.pending_key_chord().is_none());
    assert!(key(&mut tree, "s").is_empty());
    for (node, i) in [(b, 1), (a, 0)] {
        tree.set_focus(Some(node));
        if node == b {
            key(&mut tree, "k");
        }
        let actions = key(&mut tree, if node == b { "s" } else { "a" });
        assert_eq!(actions.len(), 1);
        let (source, action) = actions[0];
        assert_eq!(source, node);
        assert!(keys.dispatch(&mut views[i], action, 0).unwrap());
        assert_eq!(
            views[i].selection().primary().to(),
            views[i].rope().len_bytes()
        );
        if node == b {
            assert_eq!(views[0].selection().primary().to(), 0);
        }
    }
}
#[test]
fn visible_suffix_search_and_synthetic_hover_follow_transform_runs() {
    let mut v = EditorView::from_text("head OLD\nremoved\nEND target");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.set_search_query(SearchQuery::literal("target", Default::default()))
        .unwrap();
    v.ime_begin_or_update(ActivePreedit::new(5, "preview", 0..0).with_replace_range(5..20))
        .unwrap();
    v.prepare_frame(bounds(), &mut cache);
    assert_eq!(v.search().window_matches().len(), 1);
    assert_eq!(v.search().window_matches()[0].start, 21);
    let (_, map, p, o) = v.snapshot().display_map().paragraphs().next().unwrap();
    let run = map
        .runs()
        .iter()
        .find(|r| r.kind() == TransformKind::Preedit)
        .unwrap();
    let rect = p.selection_bounds(run.display()).unwrap().translated(o);
    assert!(
        v.hovered_token_rect([rect.x + 2., rect.y + rect.height / 2.], &mut cache)
            .is_none()
    );
}

#[test]
fn accesskit_retains_focus_across_scroll_chunks_and_preedit() {
    use fret_a11y::TextA11yAdapter;
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for (text, at, wrap) in [
        ("row\n".repeat(5000), 12002, false),
        ("a".repeat(102400), 51209, false),
        ("x".repeat(102400), 51209, true),
    ] {
        for marked in [false, true] {
            let mut v = EditorView::new(
                &text,
                EditorViewConfig::default().with(|c| {
                    c.word_wrap = wrap;
                    c.max_cached_lines = 4;
                    c.max_off_viewport_measurements_per_frame = 0;
                }),
                EditorTheme::default(),
            );
            v.set_selection(SelectionSet::caret(at));
            if marked {
                v.ime_begin_or_update(ActivePreedit::new(at, "input", 3..3))
                    .unwrap();
            }
            let mut adapter = TextA11yAdapter::default();
            let mut node = None;
            let mut incarnation = None;
            for (x, y) in [(0., 0.), (400000., 63000.), (0., 0.), (200000., 12000.)] {
                v.set_scroll(x, y);
                v.prepare_frame(bounds(), &mut cache);
                let p = adapter.publish(&v).unwrap();
                let focus = p.nodes()[0].1.text_selection().unwrap().focus;
                assert_eq!(*node.get_or_insert(focus.node), focus.node);
                let current = v.a11y_meta().action_incarnation();
                assert_eq!(*incarnation.get_or_insert(current), current);
                if marked {
                    let run = &p
                        .nodes()
                        .iter()
                        .find(|(id, _)| *id == focus.node)
                        .unwrap()
                        .1;
                    assert_eq!(run.value(), Some("input"));
                    assert_eq!(focus.character_index, 3);
                }
                assert!(p.nodes().len() <= DEFAULT_MAX_PROJECTED_RUNS + 1);
            }
        }
    }
}
#[test]
fn accesskit_one_run_budget_tracks_the_mark_at_a_visual_boundary() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut adapter = fret_a11y::TextA11yAdapter::default();
    let mut v = EditorView::new(
        &"row\n".repeat(4000),
        EditorViewConfig::default().with(|c| c.projection.max_runs = 1),
        EditorTheme::default(),
    );
    v.ime_begin_or_update(ActivePreedit::new(8001, "line\nfocus", 5..5))
        .unwrap();
    let mut id = None;
    for y in [42000., 0., 42000.] {
        v.set_scroll(0., y);
        v.prepare_frame(bounds(), &mut cache);
        let p = adapter.publish(&v).unwrap();
        assert_eq!(p.nodes().len(), 2);
        let focus = p.nodes()[0].1.text_selection().unwrap().focus;
        assert_eq!(focus.node, p.nodes()[1].0);
        assert_eq!(focus.character_index, 0);
        assert_eq!(p.nodes()[1].1.value(), Some("focus"));
        assert_eq!(*id.get_or_insert(focus.node), focus.node);
    }
}
#[test]
fn accesskit_resize_rejects_queued_selection() {
    use fret_a11y::{TextA11yAdapter, accesskit::*};
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut adapter = TextA11yAdapter::default();
    let mut v = EditorView::new(
        &"wide text ".repeat(60),
        EditorViewConfig::default().with(|c| c.word_wrap = true),
        EditorTheme::default(),
    );
    v.set_selection(SelectionSet::caret(55));
    v.prepare_frame(bounds(), &mut cache);
    let old = adapter.publish(&v).unwrap();
    let selection = old.nodes()[0].1.text_selection().unwrap();
    let request = || ActionRequest {
        action: Action::SetTextSelection,
        target_tree: TreeId::ROOT,
        target_node: old.parent_id(),
        data: Some(ActionData::SetTextSelection(*selection)),
    };
    let decoded = adapter.translate(request()).unwrap();
    v.prepare_frame(fret_render::Rect::new(0., 0., 200., 240.), &mut cache);
    let next = adapter.publish(&v).unwrap();
    assert_ne!(next.parent_id(), old.parent_id());
    assert!(adapter.translate(request()).is_err());
    assert_eq!(
        v.apply_a11y_action(decoded),
        Err(TextInputError::StaleSession)
    );
    assert_eq!(v.selection().primary().head, 55);
}
#[test]
fn accesskit_fold_placeholder_never_spans_hidden_bytes() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for n in [1, 128] {
        let mut v = EditorView::from_text(&format!("header\n{}after", "secret\n".repeat(n)));
        v.set_selection(SelectionSet::caret(6));
        v.toggle_fold_range(FoldRange::new(0, n));
        v.prepare_frame(bounds(), &mut cache);
        let p = fret_a11y::TextA11yAdapter::default().publish(&v).unwrap();
        let focus = p.nodes()[0].1.text_selection().unwrap().focus;
        let values = p.nodes()[1..]
            .iter()
            .map(|(_, node)| node.value().unwrap())
            .collect::<String>();
        assert_eq!(values, "header…after");
        assert_eq!(focus.node, p.nodes()[1].0);
        assert_eq!(focus.character_index, 6);
    }
}

#[path = "view_contracts/regressions.rs"]
mod regressions;

#[test]
fn structured_completion_hook_sees_import_and_primary_in_source_order() {
    use fret_core::text::BeforeInputDecision;
    let store = SharedEditorStore::default();
    let doc = store
        .borrow_mut()
        .open_document("abc", SettlementMode::Standalone);
    let key = store.borrow_mut().open_view(doc).unwrap();
    let mut v = EditorView::from_store(store.clone(), key).unwrap();
    let token = std::sync::Arc::new(());
    let mut item = CompletionItem::new("foo", CompletionKind::Text);
    item.additional_edits.push((0..0, "use x;\n".into()));
    v.set_selection(SelectionSet::caret(3));
    let binding = CompletionBinding::new(
        store.borrow().id(),
        doc,
        v.revision(),
        v.rope().id(),
        3,
        std::sync::Arc::downgrade(&token),
    );
    let menu = CompletionSession::new(vec![item], "").for_snapshot(binding);
    v.start_completion(menu);
    v.set_before_input_hook(|event| {
        assert_eq!(event.data(), "use x;\nfoo");
        if event.data().contains('\n') {
            BeforeInputDecision::Reject
        } else {
            BeforeInputDecision::Accept
        }
    });
    assert!(matches!(
        v.commit_completion_with_outcome(1),
        Ok(TransactionOutcome::Rejected)
    ));
    assert_eq!(v.rope(), &"abc");
    assert_eq!(v.revision(), 0);
    v.clear_before_input_hook();
    assert!(v.insert_text("f", BeforeInputKind::InsertText, 2).unwrap());
    assert!(v.completion().is_none());
    assert!(!v.handle_ide_key(IdeKey::Enter, 1, 3).unwrap());
    v.start_completion(CompletionSession::new(
        vec![CompletionItem::new("foo", CompletionKind::Text)],
        "f",
    ));
    assert!(v.insert_text("o", BeforeInputKind::InsertText, 4).unwrap());
    assert_eq!(v.completion().unwrap().query(), "fo");
}

#[test]
fn foreground_occlusion_reaches_dependents_in_either_order() {
    struct Foreground(f32);
    impl EditorLayer for Foreground {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ForegroundOverlay
        }
        fn prepare_occlusion(&mut self, p: &LayerPreparation<'_>, _: &mut TextLayoutCache) {
            assert!(p.is_read_only());
            self.0 = 35.;
        }
        fn top_occlusion(&self, _: &PreparedViewportSnapshot) -> f32 {
            self.0
        }
        fn paint(&self, _: &PreparedViewportSnapshot, _: &mut EditorPaintContext<'_>) {}
    }
    struct Observer(Rc<std::cell::Cell<f32>>);
    impl EditorLayer for Observer {
        fn pass(&self) -> EditorLayerPass {
            EditorLayerPass::ForegroundOverlay
        }
        fn prepare(&mut self, p: &mut LayerPreparation<'_>, _: &mut TextLayoutCache) {
            if p.is_read_only() {
                self.0.set(p.snapshot().top_occlusion_px());
            }
        }
        fn paint(&self, _: &PreparedViewportSnapshot, _: &mut EditorPaintContext<'_>) {}
    }
    for first in [true, false] {
        let seen = Rc::new(std::cell::Cell::new(0.));
        let mut v = EditorView::from_text("header\nbody\n");
        if first {
            v.add_layer(Foreground(0.));
        }
        v.add_layer(Observer(seen.clone()));
        if !first {
            v.add_layer(Foreground(0.));
        }
        v.prepare_frame(bounds(), &mut TextLayoutCache::default());
        assert_eq!(v.snapshot().top_occlusion_px(), 35.);
        assert_eq!(seen.get(), 35.);
    }
}

#[test]
fn input_layout_cannot_publish_a_replacement_menu() {
    let menu = |prefix: &str| {
        CompletionSession::new(
            (0..3)
                .map(|i| CompletionItem::new(format!("{prefix}{i}"), Default::default()))
                .collect(),
            "",
        )
    };
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for motion in [false, true] {
        let mut v = EditorView::from_text(&"\n".repeat(100));
        v.start_completion(menu("a"));
        let r = v
            .prepare_frame(bounds(), &mut cache)
            .completion_bounds()
            .unwrap();
        let point = [r.x + 3., r.y + 3.];
        v.start_completion(menu("b"));
        if motion {
            v.pointer_move(point, &mut cache);
        }
        assert_eq!(v.scroll_at(point, [0., 10.]), [0., 10.]);
        assert_eq!(v.scroll_offset().1, 0.);
        assert_eq!(v.completion().unwrap().selected_index(), 0);
        for _ in 0..2 {
            let click = v.pointer_down(point, 1, Default::default(), 0, &mut cache);
            assert!(click.handled && click.needs_repaint && !click.selection_changed);
            assert_eq!(click.press_owner, PointerPressOwner::Completion);
            assert!(v.last_commit_result().is_none());
            assert_eq!(v.revision(), 0);
        }
        if motion {
            v.paint_prepared(bounds(), 1., &mut DrawList::new());
        } else {
            v.prepare_frame(bounds(), &mut cache);
        }
        for i in 1..=2 {
            assert_eq!(v.scroll_at(point, [0., 10.]), [0., 0.]);
            assert_eq!(v.completion().unwrap().selected_index(), i);
        }
        v.prepare_frame(bounds(), &mut cache);
        assert!(
            v.pointer_down(point, 1, Default::default(), 1, &mut cache)
                .handled
        );
        assert!(v.rope().to_string().starts_with("b0"));
    }
}

#[path = "view_contracts/composition.rs"]
mod composition;

#[test]
fn clearing_mark_reserves_explicit_replacement_until_cancel_or_commit() {
    use TextInputRequest::*;
    let mut v = EditorView::from_text("abcd");
    let r = Utf16Range::new(1, 3);
    for cancel in [true, false] {
        v.apply_input(marked(stamp(&v), "值🚀", [3, 0], Some(r)))
            .unwrap();
        let p = public(&v);
        assert_eq!(p.composition_state(), TextCompositionState::Marked);
        assert_eq!(p.selection_utf16(), [4, 1]);
        v.apply_input(ClearMarkedText {
            expected: p.stamp(),
        })
        .unwrap();
        let p = public(&v);
        assert_eq!(p.composition_state(), TextCompositionState::AwaitingCommit);
        assert_eq!(p.committed_target(), r);
        assert!(p.marked().is_none());
        assert_eq!(p.text(), "abcd");
        v.prepare_frame(bounds(), &mut TextLayoutCache::with_bundled_fonts());
        let p = public(&v);
        assert_eq!(p.text(), "abcd");
        assert_eq!(p.composition_state(), TextCompositionState::AwaitingCommit);
        let expected = p.stamp();
        v.apply_input(if cancel {
            CancelComposition { expected }
        } else {
            CommitComposition {
                expected,
                text: "X".into(),
            }
        })
        .unwrap();
        assert_eq!(public(&v).composition_state(), TextCompositionState::Idle);
        assert_eq!(v.rope(), if cancel { "abcd" } else { "aXd" });
    }
}

#[test]
fn directed_post_selection_is_validated_rewritten_and_undone_with_the_splice() {
    use fret_core::text::{BeforeInputPolicy, FilterMode, InputCharset};
    let mut v = EditorView::from_text("99");
    let r = Utf16Range::new(0, 1);
    let invalid = TextInputRequest::replace_range(stamp(&v), r, "🚀", Some([1, 0]));
    assert_eq!(v.apply_input(invalid), Err(TextInputError::InvalidBoundary));
    assert_eq!(v.rope(), "99");
    v.set_before_input_policy(BeforeInputPolicy::charset(
        InputCharset::AsciiDigits,
        FilterMode::Strip,
    ));
    let replace = TextInputRequest::replace_range(stamp(&v), r, "a1b2", Some([5, 2]));
    v.apply_input(replace).unwrap();
    assert_eq!(v.rope(), "129");
    assert_eq!(public(&v).selection_utf16(), [3, 1]);
    assert!(v.undo().unwrap());
    assert_eq!(v.rope(), "99");
    assert!(v.redo().unwrap());
    assert_eq!(v.selection().primary(), SelectionRange::new(3, 1));
}

#[test]
fn clipboard_cuts_normalized_ranges_in_one_history_group() {
    let mut v = EditorView::from_text("abcd abcd");
    let selection = SelectionSet::from_ranges(
        [
            SelectionRange::new(7, 5),
            SelectionRange::new(0, 2),
            SelectionRange::new(1, 2),
        ],
        0,
        v.rope(),
    );
    v.set_selection(selection.clone());
    assert_eq!(v.copy_selections().as_deref(), Some("ab\nab"));
    assert_eq!(v.cut_selections(10).as_deref(), Some("ab\nab"));
    assert_eq!(v.rope(), "cd cd");
    assert!(v.undo().unwrap());
    assert_eq!(v.rope(), "abcd abcd");
    assert_eq!(v.selection(), &selection);
}

#[test]
fn clipboard_skips_empty_primary_and_remaps_it_through_unicode_deletions() {
    let mut v = EditorView::from_text("🪁a文b");
    v.set_selection(SelectionSet::from_ranges(
        [
            SelectionRange::caret(4),
            SelectionRange::new(5, 8),
            SelectionRange::new(4, 0),
        ],
        0,
        v.rope(),
    ));
    assert_eq!(v.selected_text(), None);
    assert_eq!(v.copy_selections().as_deref(), Some("🪁\n文"));
    assert_eq!(v.cut_selections(1).as_deref(), Some("🪁\n文"));
    assert_eq!(v.rope(), "ab");
    assert_eq!(v.selection().primary().range(), 0..0);
    assert!(v.undo().unwrap());
    assert_eq!(v.rope(), "🪁a文b");
}

#[test]
fn clipboard_refuses_empty_protected_stale_and_detached_views() {
    let (store, mut v, mut other) = shared_views("hello");
    let refused = |v: &mut EditorView| {
        let revision = v.revision();
        assert_eq!(v.copy_selections(), None);
        assert_eq!(v.cut_selections(1), None);
        assert_eq!(v.revision(), revision);
    };
    refused(&mut v);
    v.set_selection(SelectionSet::single(SelectionRange::new(0, 5)));
    other.paste("x", 1).unwrap();
    refused(&mut v);
    v.synchronize();
    assert!(v.copy_selections().is_some());
    store.borrow_mut().close_view(v.view_key());
    refused(&mut v);
    other.set_selection(SelectionSet::single(SelectionRange::new(0, 1)));
    other.set_protected(true);
    refused(&mut other);
    assert_eq!(other.rope(), "xhello");
}
