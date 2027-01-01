#![forbid(unsafe_code)]
use fret_core::text::{TextLayoutCache, target::TextInputTarget};
use fret_editor::StepBudget;
use fret_render::Rect;
use fret_rich_doc::*;
use fret_rich_editor::*;
fn sources(count: usize, text: &str, k: usize) -> RichEditorView {
    let blocks = (0..count)
        .map(|_| {
            Block::new(
                BlockKind::CodeBlock {
                    language: "rust".into(),
                },
                text,
            )
        })
        .collect();
    RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            blocks,
        )
        .unwrap(),
        RichEditorConfig::default().with(|c| {
            c.code_pool_capacity = k;
            c.syntax_step_budget = StepBudget::new(3, 8192, 10000)
        }),
        Default::default(),
    )
}
const BOUNDS: Rect = Rect::new(0., 0., 400., 1600.);
#[test]
fn seventeen_visible_and_five_hundred_scrolled() {
    let mut v = sources(500, "source", 16);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let b = Rect::new(0., 0., 400., 1088.);
    v.prepare_frame(b, &mut c);
    let first = v.state().editable_at(0).unwrap().id();
    let last = v.state().editable_at(16).unwrap().id();
    assert_eq!(v.mounted_count(), 16);
    assert!(v.query().block_rect(last).unwrap().y < b.height);
    assert!(v.mounted(last).is_none());
    let retired = v.mounted(first).unwrap().attachment();
    v.set_focused(false);
    for idx in (0..500).step_by(12) {
        v.jump_to_row(idx);
        v.prepare_frame(b, &mut c);
        assert!(v.mounted_count() <= 16)
    }
    assert!(!retired.is_current());
    let tail = v.state().editable_at(499).unwrap().id();
    v.set_scroll(v.scroll_limit());
    v.prepare_frame(b, &mut c);
    assert!(
        v.query()
            .block_rect(tail)
            .unwrap()
            .intersection(b)
            .is_some()
    );
    assert!(matches!(v.promote(tail), PromotionOutcome::Mounted(_)));
    assert_eq!(v.mounted_count(), 16);
}
#[test]
fn terminal_settlement_with_one_slot() {
    for decision in [None, Some(0)] {
        let mut v = sources(2, "abc", 1);
        let a = v.state().editable_at(0).unwrap().id();
        let b = v.state().editable_at(1).unwrap().id();
        let PromotionOutcome::Mounted(lease) = v.promote(a) else {
            panic!()
        };
        assert_eq!(v.promote(b), PromotionOutcome::DeferredPromotion);
        let rev = v.state().revision();
        assert!(v.edit_code(a, lease, "hi", decision).is_err());
        assert!(!v.has_pending_input());
        assert_eq!(v.state().revision(), rev);
        assert_eq!(v.mounted(a).unwrap().rope(), "abc");
        v.set_focused(false);
        assert!(matches!(v.promote(b), PromotionOutcome::Mounted(_)));
        assert!(v.edit_code(a, lease, "hi", Some(1)).is_err())
    }
}
#[test]
fn scalar_history_reconciles_crlf_and_combining() {
    for (text, expected, indices) in [
        ("\rX\n", "\r\n", std::iter::once(1..2).collect()),
        ("e\r\u{301}\n\u{302}", "e\u{301}\u{302}", vec![1..2, 4..5]),
    ] {
        let mut v = sources(1, text, 1);
        let id = v.state().editable_at(0).unwrap().id();
        let lease = v.promote(id);
        let edits = ChangeSet::from_edits(
            text.len(),
            indices
                .into_iter()
                .map(|r| TextEdit::replace(r.start, r.end, "")),
        )
        .unwrap();
        v.apply(Step::ReplaceCodeText(id, edits)).unwrap();
        for (op, value) in [(0, expected), (1, text), (2, expected)] {
            if op == 1 {
                assert!(v.undo().unwrap())
            }
            if op == 2 {
                assert!(v.redo().unwrap())
            }
            assert_eq!(v.promote(id), lease);
            let rope = v.mounted(id).unwrap().rope();
            assert_eq!(rope, value);
            assert_eq!(Some(rope), v.state().block_by_id(id).unwrap().code());
        }
    }
    let mut v = sources(1, "abc", 1);
    let id = v.state().editable_at(0).unwrap().id();
    v.insert_text("x").unwrap();
    assert_eq!(v.mounted(id).unwrap().rope(), "xabc");
    v.undo().unwrap();
    assert_eq!(v.mounted(id).unwrap().rope(), "abc");
    assert_eq!(v.mounted(id).unwrap().selection().primary().head, 0);
    assert!(!v.has_pending_input())
}
#[test]
fn shared_syntax_work() {
    let mut v = sources(5, "one\ntwo\nthree\nfour\nfive", 5);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    for _ in 0..16 {
        let stats = v.prepare_frame(BOUNDS, &mut cache);
        assert!(stats.syntax_lines <= 3)
    }
    for i in 0..5 {
        let slot = v.mounted(v.state().editable_at(i).unwrap().id()).unwrap();
        assert!(slot.config().deferred_syntax);
        assert!(slot.syntax_pass().is_some())
    }
}

use fret_core::text::{
    Utf16Range,
    target::{TextA11ySource, TextInputRequest},
};
fn mark(v: &mut RichEditorView, text: &str) {
    let s = v.input_status().stamp();
    v.apply_input(TextInputRequest::SetMarkedText {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        replace_range_utf16: None,
        text: text.into(),
        relative_selection_utf16: [text.encode_utf16().count(); 2],
        clauses: vec![],
    })
    .unwrap();
}
#[test]
fn cross_source_mark_never_displaces_the_focused_slot() {
    for reverse in [false, true] {
        let mut v = sources(2, "abc", 1);
        let mut c = TextLayoutCache::with_bundled_fonts();
        let [a, b] = [u64::from(reverse), u64::from(!reverse)]
            .map(|i| DocPoint::new(v.state().editable_at(i).unwrap().id(), 1));
        v.set_selection(a, b).unwrap();
        let lease = v.promote(b.block());
        mark(&mut v, "文");
        v.prepare_frame(BOUNDS, &mut c);
        assert_eq!(lease, v.promote(b.block()));
        assert!(v.mounted(a.block()).is_none());
        assert!(v.query().caret_rect().is_some());
        v.apply_input(TextInputRequest::CancelComposition {
            expected: v.input_status().stamp(),
        })
        .unwrap();
        assert_eq!(v.selection(), Some([a, b]));
        assert_eq!(v.mounted(b.block()).unwrap().selection().primary().head, 1);
    }
}
#[test]
fn explicit_source_veto_noop_and_repeated_scalar_history() {
    let mut v = sources(1, "aaaa", 1);
    let id = v.state().editable_at(0).unwrap().id();
    let lease = v.promote(id);
    v.set_selection(DocPoint::new(id, 3), DocPoint::new(id, 1))
        .unwrap();
    let local = |v: &RichEditorView| {
        let r = v.mounted(id).unwrap().selection().primary();
        [r.anchor, r.head]
    };
    let rev = v.state().revision();
    assert!(
        v.apply_input(TextInputRequest::replace_range(
            v.input_status().stamp(),
            Utf16Range::new(0, 1),
            "z",
            Some([10, 0])
        ))
        .is_err()
    );
    assert_eq!(local(&v), [3, 1]);
    assert!(!v.has_pending_input());
    v.apply_input(TextInputRequest::replace_range(
        v.input_status().stamp(),
        Utf16Range::new(0, 0),
        "",
        Some([2, 1]),
    ))
    .unwrap();
    assert_eq!(v.state().revision(), rev);
    assert_eq!(local(&v), [2, 1]);
    assert_eq!(v.selection().unwrap().map(|p| p.offset()), [2, 1]);
    let c = ChangeSet::from_edits(4, [TextEdit::replace(0, 1, "")]).unwrap();
    v.apply(Step::ReplaceCodeText(id, c)).unwrap();
    assert_eq!(local(&v), [1, 0]);
    assert_eq!(v.mounted(id).unwrap().rope(), "aaa");
    v.undo().unwrap();
    assert_eq!(local(&v), [2, 1]);
    v.redo().unwrap();
    assert_eq!(local(&v), [1, 0]);
    assert_eq!(lease, v.promote(id));
}
#[test]
fn mounted_tabs_share_geometry_and_semantic_runs() {
    let text = "\tvalue\tvalue\tvalue\n\tvalue\nend";
    let mut v = sources(1, text, 1);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let id = v.state().editable_at(0).unwrap().id();
    let p = DocPoint::new(id, 1);
    v.set_selection(p, p).unwrap();
    let bounds = Rect::new(12., 17., 130., 600.);
    v.prepare_frame(bounds, &mut cache);
    let editor = v.mounted(id).unwrap();
    let s = editor.snapshot();
    let card = v.query().block_rect(id).unwrap();
    assert!(card.height >= editor.intrinsic_document_height() as f32 + 32.);
    assert!(v.query().paragraph(id).is_none());
    let r = s.byte_rect(1, VisualAffinity::Downstream).unwrap();
    assert_eq!(v.query().caret_rect(), Some(r));
    assert_eq!(v.bounds_for_range(Utf16Range::new(1, 1)).unwrap().rect(), r);
    let last = s.byte_rect(text.len(), VisualAffinity::Upstream).unwrap();
    assert!(last.y + last.height <= card.y + card.height - 6.);
    let pos = [r.x + 0.1, r.y + 2.];
    assert_eq!(v.hit_test(pos), Some(p));
    assert_eq!(v.position_at_point(pos).unwrap().offset_utf16(), 1);
    let runs = |view: &dyn TextA11ySource| {
        let mut runs = vec![];
        view.visit_a11y_runs(&mut |r| {
            runs.push((
                r.text().to_owned(),
                r.run().bounds(),
                r.run().positions().to_vec(),
                r.run().widths().to_vec(),
            ))
        });
        runs
    };
    assert!(!runs(editor).is_empty());
    assert_eq!(runs(&v), runs(editor));
    mark(&mut v, "pre");
    v.prepare_frame(bounds, &mut cache);
    assert!(v.query().caret_rect().is_some());
    assert_eq!(runs(&v), runs(v.mounted(id).unwrap()));
}

#[test]
fn tall_code_card_prepares_only_its_intersection() {
    let mut v = sources(1, &"let value = 1;\n".repeat(5000), 1);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let id = v.state().editable_at(0).unwrap().id();
    let bounds = Rect::new(10., 20., 500., 240.);
    for y in [0., 45_000., 95_000.] {
        v.set_scroll(y);
        v.prepare_frame(bounds, &mut c);
        let editor = v.mounted(id).unwrap();
        assert!(editor.viewport().visible_lines().len() < 20);
        assert!(editor.viewport().window_lines().len() < 80);
        assert!(editor.snapshot().display_map().paragraphs().count() < 80);
        assert!(v.query().block_rect(id).unwrap().height > 100_000.);
        assert!(editor.snapshot().regions().code_rect.height <= bounds.height);
        if y > 0. {
            assert!(editor.viewport().visible_lines().start > 1900);
            assert_eq!(editor.scroll_offset().1, y - 26.);
        }
    }
}

#[test]
fn live_preedit_survives_refusal_then_commits_normalized_text() {
    let mut v = sources(1, "ab", 1);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let id = v.state().editable_at(0).unwrap().id();
    mark(&mut v, "pending");
    v.prepare_frame(BOUNDS, &mut c);
    let before = v.query().caret_rect().unwrap();
    let generation = v.mounted(id).unwrap().composition_generation();
    let budget = v.mounted(id).unwrap().config().max_paste_expanded_bytes;
    let text = "x".repeat(budget + 1);
    assert!(
        v.apply_input(TextInputRequest::CommitComposition {
            expected: v.input_status().stamp(),
            text: text.as_str().into()
        })
        .is_err()
    );
    v.prepare_frame(BOUNDS, &mut c);
    let slot = v.mounted(id).unwrap();
    assert!(slot.has_composition() && v.is_composing());
    assert_eq!(slot.composition_generation(), generation);
    assert_eq!(slot.rope(), "ab");
    assert_eq!(slot.prepared_ime_window().window_text(), "pendingab");
    assert_eq!(v.query().caret_rect(), Some(before));
    assert_eq!(slot.snapshot().primary_caret(), Some(before));
    v.apply_input(TextInputRequest::CommitComposition {
        expected: v.input_status().stamp(),
        text: "\u{fffc}".into(),
    })
    .unwrap();
    v.prepare_frame(BOUNDS, &mut c);
    let slot = v.mounted(id).unwrap();
    assert!(!slot.has_composition() && !v.is_composing());
    assert_eq!(slot.rope(), "�ab");
    assert_eq!(v.state().block_by_id(id).unwrap().code(), Some(slot.rope()));
    assert_eq!(slot.snapshot().primary_caret(), v.query().caret_rect());
}

fn limited(text: &str, bytes: usize, runs: usize) -> RichEditorView {
    let block = Block::new(
        BlockKind::CodeBlock {
            language: "rs".into(),
        },
        text,
    );
    RichEditorView::new(
        RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![block],
        )
        .unwrap(),
        RichEditorConfig::default().with(|c| {
            c.projection.max_window_bytes = bytes;
            c.projection.max_runs = runs
        }),
        Default::default(),
    )
}
fn exposed(v: &dyn TextA11ySource) -> String {
    let mut s = String::new();
    v.visit_a11y_runs(&mut |r| s.push_str(r.text()));
    s
}
#[test]
fn semantic_budget_follows_selection_at_fixed_origin() {
    let mut v = limited("abc\ndef", 128, 1);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let id = v.state().editable_at(0).unwrap().id();
    let mut previous = None;
    for (offset, line) in [(1, "abc"), (5, "def")] {
        let p = DocPoint::new(id, offset);
        v.set_selection(p, p).unwrap();
        v.prepare_frame(BOUNDS, &mut c);
        let slot = v.mounted(id).unwrap();
        assert_eq!(slot.input_status().stamp().content.window_origin_byte, 0);
        let key = slot.semantic_publication_key();
        assert_ne!(previous, Some(key.clone()));
        assert_eq!(exposed(&v), exposed(slot));
        assert_eq!(exposed(&v).trim(), line);
        assert!(v.a11y_selection().is_some());
        v.prepare_frame(BOUNDS, &mut c);
        assert_eq!(key, v.mounted(id).unwrap().semantic_publication_key());
        previous = Some(key);
    }
}
#[test]
fn clipped_reversed_preedit_preserves_full_display_coordinates() {
    let mut c = TextLayoutCache::with_bundled_fonts();
    for (text, cursor, expected) in [("abcdefgh", [7, 6], "efgh"), ("ab😀cdEFGH", [9, 8], "EFGH")]
    {
        let mut v = limited("", 4, 32);
        let id = v.state().editable_at(0).unwrap().id();
        let s = v.input_status().stamp();
        v.apply_input(TextInputRequest::SetMarkedText {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            replace_range_utf16: None,
            text: text.into(),
            relative_selection_utf16: cursor,
            clauses: vec![],
        })
        .unwrap();
        v.prepare_frame(BOUNDS, &mut c);
        let slot = v.mounted(id).unwrap();
        let w = slot.prepared_ime_window();
        assert_eq!(w.window_text(), expected);
        assert_eq!(w.selection_anchor_window_byte(), Some(3));
        assert_eq!(w.selection_focus_window_byte(), Some(2));
        assert_eq!(w.window_to_display_byte(0), Some(text.len() - 4));
        assert_eq!(w.display_to_window_byte(text.len() - 2), Some(2));
        assert_eq!(exposed(&v), expected);
        let selection = v.a11y_selection().unwrap();
        assert_eq!([selection.anchor.1, selection.focus.1], [3, 2]);
        let r = v.query().caret_rect().unwrap();
        assert_eq!(Some(r), slot.snapshot().primary_caret());
        assert_eq!(
            v.position_at_point([r.x + 0.1, r.y + 2.])
                .unwrap()
                .offset_utf16(),
            cursor[1]
        );
        assert_eq!(
            v.bounds_for_range(Utf16Range::new(cursor[1], cursor[0]))
                .unwrap()
                .rect(),
            slot.bounds_for_range(Utf16Range::new(2, 3)).unwrap().rect()
        );
    }
}

#[test]
fn clipped_astral_mark_has_one_contiguous_display_window() {
    use fret_core::text::target::TextInputProjection;
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut v = limited("beforeafter", 4, 16);
    let id = v.state().editable_at(0).unwrap().id();
    let p = DocPoint::new(id, 6);
    v.set_selection(p, p).unwrap();
    let stamp = v.input_status().stamp();
    v.apply_input(TextInputRequest::SetMarkedText {
        expected_target: stamp.target,
        expected_content: stamp.content,
        expected_composition: stamp.composition,
        replace_range_utf16: None,
        text: "text😀yz".into(),
        relative_selection_utf16: [6, 4],
        clauses: vec![],
    })
    .unwrap();
    v.prepare_frame(BOUNDS, &mut c);
    let slot = v.mounted(id).unwrap();
    let w = slot.prepared_ime_window();
    let TextInputProjection::Public(public) = v.input_projection() else {
        panic!()
    };
    assert_eq!(public.text(), "😀");
    assert_eq!(public.selection_utf16(), [12, 10]);
    assert_eq!(w.window_text(), public.text());
    assert_eq!(w.display_to_window_byte(10), Some(0));
    assert_eq!(w.display_to_window_byte(11), None);
    assert_eq!(w.window_to_display_byte(4), Some(14));
    assert_eq!(exposed(&v), "😀");
    let r = v.query().caret_rect().unwrap();
    assert_eq!(
        v.position_at_point([r.x + 0.1, r.y + 2.])
            .unwrap()
            .offset_utf16(),
        10
    );
}

#[test]
fn focus_loss_cancels_both_marks_and_flushes() {
    let mut v = sources(1, "source", 1);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let id = v.selection().unwrap()[0].block();
    v.prepare_frame(BOUNDS, &mut c);
    mark(&mut v, "pre");
    v.prepare_frame(BOUNDS, &mut c);
    assert!(v.mounted(id).unwrap().has_composition());
    v.queue_or_apply_stream_steps(vec![Step::ReplaceCodeText(
        id,
        ChangeSet::from_edits(6, [TextEdit::replace(6, 6, "!")]).unwrap(),
    )])
    .unwrap();
    v.set_focused(false);
    v.prepare_frame(BOUNDS, &mut c);
    assert!(!v.is_composing());
    assert!(!v.mounted(id).unwrap().has_composition());
    assert_eq!(exposed(&v), "source!");
    assert!(v.take_pending_stream().is_empty());
    v.prepare_frame(BOUNDS, &mut c);
    assert_eq!(exposed(&v), "source!");
    assert_eq!(v.take_stream_error(), None);
}

#[test]
fn split_boundary_retention_tightens_stream_admission() {
    let edits =
        || ChangeSet::from_edits(256, (0..256).map(|i| TextEdit::replace(i, i, ""))).unwrap();
    let change = edits();
    assert_eq!(change.edits().count(), 0);
    assert!(change.retained_bytes() >= 256 * size_of::<usize>());
    let charge = change.retained_bytes() + size_of::<Step>();
    for limit in [0, charge - 1, charge, charge * 2 - 1, charge * 2] {
        let doc = RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![Block::new(
                BlockKind::CodeBlock {
                    language: "rs".into(),
                },
                &"x".repeat(256),
            )],
        )
        .unwrap();
        let mut v = RichEditorView::new(
            doc,
            RichEditorConfig::default().with(|c| c.max_pending_bytes = limit),
            Default::default(),
        );
        let id = v.selection().unwrap()[0].block();
        mark(&mut v, "X");
        for count in 1..=2 {
            let result = v.queue_or_apply_stream_steps(vec![Step::ReplaceCodeText(id, edits())]);
            assert_eq!(
                result,
                if limit >= count * charge {
                    Ok(())
                } else {
                    Err(DocError::CapacityExhausted)
                }
            );
        }
        assert_eq!(v.take_pending_stream().len(), limit / charge);
    }
}

#[test]
fn code_union_requires_the_entire_requested_extent() {
    let text = "ab\n".repeat(400);
    let mut v = sources(1, &text, 1);
    let mut c = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(Rect::new(0., 0., 420., 120.), &mut c);
    let id = v.selection().unwrap()[0].block();
    for end in [5, text.len() - 1] {
        let range = Utf16Range::new(0, end);
        let actual = v.union_bounds_for_range(range);
        assert_eq!(actual, v.mounted(id).unwrap().union_bounds_for_range(range));
        if end == 5 {
            assert_eq!(actual.unwrap().actual(), range);
        } else {
            assert_eq!(actual, Err(fret_core::text::TextInputError::PendingLayout));
        }
    }
}

#[test]
fn deep_viewport_runs_survive_a_slide_and_accept_selection() {
    deep_scroll(
        (0..5000).map(|i| format!("row {i:04}\n")).collect(),
        450.,
        45000.,
        15000,
    );
}
#[test]
fn deep_soft_wrap_exposes_visible_runs_and_surviving_actions() {
    deep_scroll("abcdefghijkl".repeat(1000), 180., 9000., 4000);
}
fn deep_scroll(text: String, width: f32, scroll: f64, minimum: usize) {
    use fret_core::text::target::{TextA11yAction, TextA11ySelection};
    let mut v = sources(1, &text, 1);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let b = Rect::new(0., 0., width, 84.);
    let id = v.selection().unwrap()[0].block();
    v.prepare_frame(b, &mut c);
    v.set_scroll(scroll);
    v.prepare_frame(b, &mut c);
    let runs = |v: &RichEditorView| {
        let mut runs = vec![];
        v.visit_a11y_runs(&mut |r| {
            let range = r.run().bytes();
            assert_eq!(&text[range.clone()], r.text());
            if r.run().bounds().intersection(b).is_none() {
                assert_eq!(range.start, 0);
                assert_eq!(r.run_key(), v.a11y_selection().unwrap().focus.0);
                return;
            }
            assert!(range.start > minimum);
            runs.push((r.run_key(), range));
        });
        runs
    };
    let old = runs(&v);
    assert!(v.a11y_selection().is_some());
    assert!(old.len() >= 3);
    let incarnation = v.a11y_meta().action_incarnation();
    v.scroll_by(23.);
    v.prepare_frame(b, &mut c);
    let new = runs(&v);
    assert!(new.iter().any(|r| !old.contains(r)));
    assert!(!new.contains(&old[0]));
    let (key, range) = old.iter().find(|r| new.contains(r)).unwrap();
    assert_eq!(v.a11y_meta().action_incarnation(), incarnation);
    let action = |token| TextA11yAction::SetSelection {
        expected_action_incarnation: incarnation,
        selection: TextA11ySelection::new((token, 1), (token, 3)),
    };
    assert!(v.apply_a11y_action(action(old[0].0)).is_err());
    v.apply_a11y_action(action(*key)).unwrap();
    assert_eq!(
        v.selection(),
        Some([1, 3].map(|i| DocPoint::new(id, range.start + i)))
    );
}

#[test]
fn cross_block_source_splices_stay_virtualized_at_both_ends() {
    let text = "let value = 1;\n".repeat(5000);
    let mut c = TextLayoutCache::with_bundled_fonts();
    for head in [false, true] {
        let mut blocks = vec![
            Block::new(
                BlockKind::CodeBlock {
                    language: "rs".into(),
                },
                &text,
            ),
            Block::new(BlockKind::Paragraph, "tail"),
        ];
        if head {
            blocks.reverse();
        }
        let d = RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            blocks,
        )
        .unwrap();
        let mut v = RichEditorView::new(d, Default::default(), Default::default());
        let bounds = Rect::new(0., 0., 500., 240.);
        v.prepare_frame(bounds, &mut c);
        let id = v.state().editable_at(u64::from(head)).unwrap().id();
        let other = v.state().editable_at(u64::from(!head)).unwrap().id();
        let p = DocPoint::new(id, if head { 1 } else { text.len() - 2 });
        let q = DocPoint::new(other, 1);
        v.set_selection(p, q).unwrap();
        mark(&mut v, "X");
        for y in [0., 45_000., 95_000.] {
            v.set_scroll(y);
            let stats = v.prepare_frame(bounds, &mut c);
            assert!(stats.shape_misses <= 2 && stats.syntax_lines <= 128);
            assert!(v.query().paragraph(id).is_none());
            let editor = v.mounted(id).unwrap();
            assert!(editor.has_composition());
            assert!(editor.viewport().visible_lines().len() < 20);
            assert!(editor.viewport().window_lines().len() < 80);
            assert!(editor.snapshot().display_map().paragraphs().count() < 80);
            assert!(v.query().block_rect(id).unwrap().height > 100_000.);
            assert!(exposed(&v).contains("value"));
        }
        for _ in 0..64 {
            if !v.mounted(id).unwrap().background_pending() {
                break;
            }
            v.prepare_frame(bounds, &mut c);
        }
        assert!(!v.mounted(id).unwrap().background_pending());
        v.prepare_frame(bounds, &mut c);
        let info = allocation_counter::measure(|| {
            v.prepare_frame(bounds, &mut c);
        });
        assert_eq!(info.bytes_total, 0);
    }
}

#[test]
fn unmounted_code_shapes_only_the_visible_rope_slice() {
    let text = "let value = 1;\n".repeat(5000);
    let code = |s: &str| {
        Block::new(
            BlockKind::CodeBlock {
                language: "rs".into(),
            },
            s,
        )
    };
    let mut c = TextLayoutCache::with_bundled_fonts();
    for overscan in [true, false] {
        let d = RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![
                code("pinned"),
                code(&text),
                Block::new(BlockKind::Paragraph, "tail"),
            ],
        )
        .unwrap();
        let mut v = RichEditorView::new(
            d,
            RichEditorConfig::default().with(|c| c.code_pool_capacity = 1),
            Default::default(),
        );
        let bounds = Rect::new(0., 0., 400., if overscan { 48. } else { 160. });
        let [pinned, id, tail] = [0, 1, 2].map(|i| v.state().editable_at(i).unwrap().id());
        v.promote(pinned);
        let stats = v.prepare_frame(bounds, &mut c);
        assert!(v.mounted(id).is_none());
        assert!(v.query().paragraph(id).is_some());
        assert!(v.query().block_rect(id).unwrap().height > 100000.);
        assert!((1..=256).contains(&stats.preview_bytes), "{stats:?}");
        v.set_scroll(45000.);
        let cold = allocation_counter::measure(|| {
            let stats = v.prepare_frame(bounds, &mut c);
            assert!((1..=256).contains(&stats.preview_bytes), "{stats:?}");
        });
        assert!(cold.bytes_total < 2_000_000, "{cold:?}");
        assert!(v.mounted(id).is_none());
        assert!(exposed(&v).contains("value"));
        assert!(v.hit_test([42., 25.]).unwrap().offset() > 20000);
        for _ in 0..4 {
            v.prepare_frame(bounds, &mut c);
        }
        assert_eq!(
            allocation_counter::measure(|| {
                v.prepare_frame(bounds, &mut c);
            })
            .bytes_total,
            0
        );
        // The pinned source stays active when the opposite end of a cross-leaf
        // composition hides all but a suffix of this code block.
        v.set_selection(DocPoint::new(id, text.len() - 9), DocPoint::new(pinned, 1))
            .unwrap();
        mark(&mut v, "文");
        v.set_scroll(0.);
        let stats = v.prepare_frame(bounds, &mut c);
        assert!(v.mounted(id).is_none());
        assert_eq!(stats.preview_bytes, 9);
        assert!(v.query().block_rect(id).unwrap().height < 100.);
        v.apply_input(TextInputRequest::CancelComposition {
            expected: v.input_status().stamp(),
        })
        .unwrap();
        v.set_selection(DocPoint::new(id, text.len() - 2), DocPoint::new(tail, 1))
            .unwrap();
        v.promote(pinned);
        mark(&mut v, "文");
        let stats = v.prepare_frame(bounds, &mut c);
        assert!(v.mounted(id).is_none());
        assert!((1..=256).contains(&stats.preview_bytes));
        assert!(v.query().block_rect(id).unwrap().height > 100000.);
        for _ in 0..4 {
            v.prepare_frame(bounds, &mut c);
        }
        assert_eq!(
            allocation_counter::measure(|| {
                v.prepare_frame(bounds, &mut c);
            })
            .bytes_total,
            0
        );
    }
}

#[test]
fn pending_insert_budget_accounts_for_reserved_children() {
    let base = size_of::<Step>() + size_of::<Block>();
    for capacity in [0, 1, 100_000] {
        let mut b = Block::default();
        b.children = Vec::with_capacity(capacity);
        let doc = RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![Block::default()],
        )
        .unwrap();
        let mut v = RichEditorView::new(
            doc,
            RichEditorConfig::default().with(|c| c.max_pending_bytes = base),
            Default::default(),
        );
        mark(&mut v, "X");
        let result = v.queue_or_apply_stream_steps(vec![Step::insert(ParentId::Root, 0, b)]);
        assert_eq!(
            result,
            if capacity == 0 {
                Ok(())
            } else {
                Err(DocError::CapacityExhausted)
            }
        );
    }
}
