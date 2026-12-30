#![forbid(unsafe_code)]
use fret_editor::TextLayoutCache;
use fret_render::{DrawList, Rect};
use fret_rich_doc::*;
use fret_rich_editor::*;
const BOUNDS: Rect = Rect::new(0., 0., 620., 310.);
fn document(count: usize) -> RichEditorView {
    let blocks = (0..count)
        .map(|i| match i % 40 {
            0 => Block::new(BlockKind::Toggle { collapsed: true }, "Details")
                .with_children(vec![Block::new(BlockKind::Paragraph, "Hidden child")]),
            1 => Block::table(vec![vec!["Type", "Value"], vec!["Speed", "12"]]),
            2 => Block::new(BlockKind::Heading { level: 2 }, "Section"),
            3 => Block::new(BlockKind::TaskListItem { checked: true }, "Completed"),
            4 => Block::new(BlockKind::Quote, "The river winds through the valley."),
            5 => Block::new(
                BlockKind::CodeBlock {
                    language: "rust".into(),
                },
                "let answer = 42;",
            ),
            _ => Block::new(BlockKind::Paragraph, "A paragraph with ordinary text."),
        })
        .collect();
    RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            blocks,
        )
        .unwrap(),
        Default::default(),
        Default::default(),
    )
}
#[test]
fn ten_thousand_blocks_and_warm_window() {
    let mut v = document(10_000);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    assert!(v.state().visible_row_count() >= 10000);
    for idx in [0, 100, 10000, 5010, 17] {
        v.jump_to_row(idx);
        let stats = v.prepare_frame(BOUNDS, &mut cache);
        assert!(stats.visited_rows > 0 && stats.visited_rows < 40);
        assert_eq!(
            v.reading_anchor().unwrap().0,
            v.state().row_at_visible_index(idx as u64).unwrap()
        );
    }
    v.scroll_by(3.);
    let mut frame = |delta| {
        v.scroll_by(delta);
        let stats = v.prepare_frame(BOUNDS, &mut cache);
        let q = v.query();
        let id = v.reading_anchor().unwrap().0;
        assert!(q.block_rect(id).is_some());
        std::hint::black_box((q.caret_rect(), q.selection_rects(), v.hit_test([88., 80.])));
        list.clear();
        v.paint(&mut list);
        assert!(stats.visited_rows > 0 && stats.cache_hits >= stats.visited_rows);
        assert_eq!(stats.shape_count, 0);
        assert!(list.is_balanced());
    };
    for _ in 0..4 {
        frame(0.5);
        frame(-0.5)
    }
    let info = allocation_counter::measure(|| {
        for _ in 0..16 {
            frame(0.5);
            frame(-0.5)
        }
    });
    assert_eq!((info.count_total, info.bytes_total), (0, 0));
}
#[test]
fn stationary_reading_anchor() {
    let mut v = document(120);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let toggle = v.state().editable_at(0).unwrap().id();
    v.prepare_frame(BOUNDS, &mut c);
    v.jump_to_row(2);
    v.scroll_by(4.);
    v.prepare_frame(BOUNDS, &mut c);
    let (id, offset) = v.reading_anchor().unwrap();
    let y = v.query().block_rect(id).unwrap().y;
    for step in [
        Step::ConvertBlock(toggle, BlockKind::Toggle { collapsed: false }),
        Step::ConvertBlock(toggle, BlockKind::Toggle { collapsed: true }),
        Step::text(toggle, 0..0, &"tall paragraph ".repeat(100)),
    ] {
        v.apply(step).unwrap();
        v.prepare_frame(BOUNDS, &mut c);
        assert_eq!(v.reading_anchor(), Some((id, offset)));
        assert_eq!(v.query().block_rect(id).unwrap().y - y, 0.)
    }
}
#[test]
fn rich_editor_fits_one_mib_stack() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let mut view = document(100);
            let mut c = TextLayoutCache::with_bundled_fonts();
            view.prepare_frame(BOUNDS, &mut c);
            view.insert_text("test").unwrap();
            view.undo().unwrap();
            view.prepare_frame(BOUNDS, &mut c);
            view.paint(&mut DrawList::new())
        })
        .unwrap()
        .join()
        .unwrap()
}
#[test]
fn table_navigation_and_reverse_drag() {
    let mut v = document(40);
    let mut c = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(BOUNDS, &mut c);
    let cell = |i| v.state().editable_at(i).unwrap().id();
    let (a, b, d) = (cell(1), cell(2), cell(4));
    let pos = |id| {
        let r = v.query().table_cell_rect(id).unwrap();
        [r.x + 9., r.y + 15.]
    };
    let (start, end) = (pos(a), pos(d));
    v.click(start, false).unwrap();
    v.drag(end).unwrap();
    assert_eq!(v.selection().unwrap().map(|p| p.block()), [a, d]);
    v.click(end, false).unwrap();
    v.drag(start).unwrap();
    assert_eq!(v.selection().unwrap().map(|p| p.block()), [d, a]);
    v.click(start, false).unwrap();
    for (key, shift, id) in [
        (RichKey::Tab, false, b),
        (RichKey::Down, false, d),
        (RichKey::Up, false, b),
        (RichKey::Tab, true, a),
    ] {
        v.key(key, shift, &mut c).unwrap();
        assert_eq!(v.selection().unwrap()[1].block(), id)
    }
}
#[test]
fn keyboard_and_controls() {
    let mut v = document(50);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(BOUNDS, &mut cache);
    let task = v.state().editable_at(6).unwrap().id();
    let rect = v.query().block_rect(task).unwrap();
    v.click([rect.x + 9., rect.y + 12.], false).unwrap();
    assert_eq!(
        v.state().block_by_id(task).unwrap().kind(),
        &BlockKind::TaskListItem { checked: false }
    );
    v.click([18., 10.], false).unwrap();
    assert_eq!(v.state().editable_at(1).unwrap().text(), "Hidden child");
    v.undo().unwrap();
    let code = v.state().editable_at(8).unwrap().id();
    let p = DocPoint::new(code, 0);
    v.set_selection(p, p).unwrap();
    v.prepare_frame(BOUNDS, &mut cache);
    for (k, index) in [
        (RichKey::Up, 7),
        (RichKey::Down, 8),
        (RichKey::Down, 9),
        (RichKey::Up, 8),
    ] {
        v.key(k, false, &mut cache).unwrap();
        assert_eq!(
            v.selection().unwrap()[1].block(),
            v.state().editable_at(index).unwrap().id()
        )
    }
    let p = DocPoint::new(code, 1);
    v.set_selection(p, p).unwrap();
    v.key(RichKey::Backspace, false, &mut cache).unwrap();
    assert_eq!(v.mounted(code).unwrap().rope(), "et answer = 42;");
    v.undo().unwrap();
    v.prepare_frame(BOUNDS, &mut cache);
    assert_eq!(v.mounted(code).unwrap().rope(), "let answer = 42;")
}

#[test]
fn resident_table_code_and_selection_do_not_allocate() {
    let mut v = document(100);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    let cell = v.state().editable_at(1).unwrap().id();
    let quote = v.state().editable_at(7).unwrap().id();
    v.set_selection(DocPoint::new(cell, 0), DocPoint::new(quote, 4))
        .unwrap();
    let mut frame = |y| {
        v.set_scroll(y);
        let stats = v.prepare_frame(BOUNDS, &mut cache);
        assert!(v.query().table_cell_rect(cell).is_some());
        assert!(!v.query().selection_rects().is_empty());
        assert!(v.query().caret_rect().is_some());
        list.clear();
        v.paint(&mut list);
        stats
    };
    for _ in 0..5 {
        frame(2.);
        frame(2.5);
    }
    let info = allocation_counter::measure(|| {
        for y in [2., 2.5, 2., 2.5] {
            let stats = frame(y);
            assert!(stats.visited_rows > 0);
            assert_eq!(stats.shape_count + stats.syntax_lines, 0)
        }
    });
    assert_eq!((info.count_total, info.bytes_total), (0, 0));
}

#[test]
fn visual_keys_respect_graphemes_and_block_boundaries() {
    let mut view = RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            vec![
                Block::new(BlockKind::Paragraph, "e\u{301}cho"),
                Block::new(BlockKind::Divider, ""),
                Block::new(BlockKind::Paragraph, "more"),
            ],
        )
        .unwrap(),
        Default::default(),
        Default::default(),
    );
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut press = |key| {
        view.prepare_frame(BOUNDS, &mut cache);
        view.key(key, false, &mut cache).unwrap();
        let p = view.selection().unwrap()[1];
        (
            view.state().editable_count(),
            view.state().block_by_id(p.block()).unwrap().text(),
            p.offset(),
        )
    };
    use RichKey::*;
    assert_eq!(press(Right).2, 3);
    assert_eq!(press(Left).2, 0);
    assert_eq!(press(End).2, 6);
    assert_eq!(press(Right).2, 0);
    assert_eq!(press(Right).2, 1);
    assert_eq!(press(Right).1, "more");
    assert_eq!(press(End).2, 4);
    assert_eq!(press(Home).2, 0);
    assert_eq!(press(Delete).1, "ore");
    assert_eq!(press(Undo).1, "more");
    assert_eq!(press(Redo).1, "ore");
    assert_eq!(press(Right).2, 1);
    assert_eq!(press(Enter), (4, "re".into(), 0));
    assert_eq!(press(Backspace), (3, "ore".into(), 1));
}

fn surface(blocks: Vec<Block>) -> RichEditorView {
    RichEditorView::new(
        RichDocument::new(
            DocumentId(1.try_into().unwrap()),
            Default::default(),
            blocks,
        )
        .unwrap(),
        RichEditorConfig::default()
            .with(|c| c.lang = Some("en-Latn-US-u-ca-gregory-nu-latn".into())),
        Default::default(),
    )
}
fn para(s: &str) -> Block {
    Block::new(BlockKind::Paragraph, s)
}
#[test]
fn resize_measures_anchor_before_clamping_and_long_language_is_free() {
    let mut v = surface(vec![para(&"long words ".repeat(90)); 3]);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut b = Rect::new(0., 0., 290., 200.);
    v.prepare_frame(b, &mut c);
    v.jump_to_row(1);
    v.scroll_by(43.);
    v.prepare_frame(b, &mut c);
    let anchor = v.reading_anchor().unwrap();
    let rect = v.query().block_rect(anchor.0).unwrap();
    assert!(rect.height > 300.);
    b.width -= 1.;
    v.prepare_frame(b, &mut c);
    assert_eq!(v.reading_anchor(), Some(anchor));
    assert_eq!(v.query().block_rect(anchor.0).unwrap().y, rect.y);
    for _ in 0..3 {
        v.prepare_frame(b, &mut c);
    }
    let work = allocation_counter::measure(|| {
        for _ in 0..8 {
            let s = v.prepare_frame(b, &mut c);
            assert_eq!(s.height_memo_hits, s.visited_rows);
            assert_eq!(s.shape_misses + s.extent_updates, 0)
        }
    });
    assert_eq!(work.bytes_total, 0);
}
#[test]
fn vertical_navigation_is_two_dimensional_and_preserves_outer_goal() {
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut v = surface(vec![Block::table(vec![vec!["one", "two"]])]);
    v.prepare_frame(BOUNDS, &mut c);
    let start = v.selection();
    v.key(RichKey::Down, false, &mut c).unwrap();
    assert_eq!(start, v.selection());
    let mut v = surface(vec![
        para("12345678"),
        Block::new(
            BlockKind::CodeBlock {
                language: "rs".into(),
            },
            "x\n1234567890\nabc",
        ),
        para("end"),
    ]);
    let p = DocPoint::new(v.state().editable_at(0).unwrap().id(), 6);
    let id = v.state().editable_at(1).unwrap().id();
    v.set_selection(p, p).unwrap();
    v.prepare_frame(BOUNDS, &mut c);
    for min in [1, 5] {
        v.key(RichKey::Down, true, &mut c).unwrap();
        let [a, b] = v.selection().unwrap();
        assert_eq!(a, p);
        assert_eq!(b.block(), id);
        assert!(b.offset() >= min);
        let local = v.mounted(id).unwrap().selection().primary();
        assert_eq!(local.head, b.offset());
        assert!(local.goal_x.is_some());
    }
    let q = DocPoint::new(id, 0);
    v.set_selection(q, q).unwrap();
    v.key(RichKey::Down, false, &mut c).unwrap();
    assert_eq!(v.selection().unwrap()[1], DocPoint::new(id, 2));
}
#[test]
fn split_backspace_and_reversed_replacement_keep_exact_history() {
    let mut v = surface(vec![para("abcdef")]);
    let mut c = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(BOUNDS, &mut c);
    let id = v.state().editable_at(0).unwrap().id();
    let p = DocPoint::new(id, 3);
    v.set_selection(p, p).unwrap();
    v.key(RichKey::Enter, false, &mut c).unwrap();
    let split = v.selection();
    assert_eq!(split.unwrap()[1].offset(), 0);
    v.undo().unwrap();
    assert_eq!(v.selection(), Some([p, p]));
    v.redo().unwrap();
    assert_eq!(v.selection(), split);
    v.key(RichKey::Backspace, false, &mut c).unwrap();
    assert_eq!(v.selection(), Some([p, p]));
    v.undo().unwrap();
    assert_eq!(v.selection(), split);
    v.redo().unwrap();
    assert_eq!(v.selection(), Some([p, p]));
    let q = DocPoint::new(id, 1);
    v.set_selection(p, q).unwrap();
    v.insert_text("Z").unwrap();
    v.undo().unwrap();
    assert_eq!(v.selection(), Some([p, q]));
}
#[test]
fn control_hits_and_soft_wrap_affinity() {
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut v = document(12);
    v.prepare_frame(BOUNDS, &mut c);
    for idx in [0, 6] {
        let id = v.state().editable_at(idx).unwrap().id();
        let rect = v.query().block_rect(id).unwrap();
        let rev = v.state().revision();
        assert!(v.click([-1., rect.y + 12.], false).is_err());
        for pos in [[1., rect.y + 12.], [rect.x + 9., rect.y + 1.]] {
            v.click(pos, false).unwrap();
        }
        assert_eq!(v.state().revision(), rev);
    }
    let mut v = surface(vec![para("one two three four five six seven eight")]);
    let b = Rect::new(0., 0., 115., 300.);
    v.prepare_frame(b, &mut c);
    v.click([102., 10.], false).unwrap();
    v.prepare_frame(b, &mut c);
    assert!(v.query().caret_rect().unwrap().y < 24.);
}
#[test]
fn prefix_insert_after_full_traversal_touches_only_the_window() {
    let tall = para(&"long ".repeat(20));
    let mut v = surface(
        (0..10_000)
            .map(|i| {
                if i % 2 == 0 {
                    para("short")
                } else {
                    tall.clone()
                }
            })
            .collect(),
    );
    let mut c = TextLayoutCache::with_bundled_fonts();
    let b = Rect::new(0., 0., 360., 1600.);
    for i in (0..10_000).step_by(20) {
        v.jump_to_row(i);
        v.prepare_frame(b, &mut c);
    }
    let anchor = v.reading_anchor();
    let old = v.scroll_limit();
    v.apply(Step::insert(ParentId::Root, 0, para("new")))
        .unwrap();
    let stats = v.prepare_frame(b, &mut c);
    assert_eq!(anchor, v.reading_anchor());
    assert_eq!(v.scroll_limit() - old, 32.);
    assert!(stats.extent_updates < 5 && stats.visited_rows < 100);
    assert_eq!(stats.height_memo_hits, stats.visited_rows);
}

#[test]
fn input_after_cancel_tracks_source_and_visual_hit() {
    use fret_core::text::{TextInputRequest, TextInputTarget, Utf16Range};
    let mut c = TextLayoutCache::with_bundled_fonts();
    for block in [
        para("abcdef"),
        Block::new(
            BlockKind::CodeBlock {
                language: "rs".into(),
            },
            "abcdef",
        ),
    ] {
        let mut v = surface(vec![block]);
        let id = v.state().editable_at(0).unwrap().id();
        let p = DocPoint::new(id, 1);
        for (click, cancel) in [(false, false), (true, false), (true, true)] {
            v.set_selection(p, p).unwrap();
            let s = v.input_status().stamp();
            v.apply_input(TextInputRequest::SetMarkedText {
                expected_target: s.target,
                expected_content: s.content,
                expected_composition: s.composition,
                replace_range_utf16: Some(Utf16Range::new(1, 3)),
                text: "widewide".into(),
                relative_selection_utf16: [8; 2],
                clauses: vec![],
            })
            .unwrap();
            v.prepare_frame(BOUNDS, &mut c);
            if click {
                let r = v.bounds_for_range(Utf16Range::new(10, 10)).unwrap().rect();
                assert_eq!(
                    v.position_at_point([r.x, r.y + 5.]).unwrap().offset_utf16(),
                    10
                );
                if cancel {
                    v.apply_input(TextInputRequest::CancelComposition {
                        expected: v.input_status().stamp(),
                    })
                    .unwrap();
                }
                v.click([r.x, r.y + 5.], false).unwrap();
                assert_eq!(v.selection().unwrap()[1].offset(), 4)
            } else {
                v.key(RichKey::End, false, &mut c).unwrap();
                assert_eq!(v.selection().unwrap()[1].offset(), 6)
            }
            assert!(!v.is_composing());
            assert_eq!(v.state().block_by_id(id).unwrap().text(), "abcdef");
        }
    }
}

#[test]
fn bottom_clamp_backfills_above_a_shrinking_anchor() {
    let mut blocks = vec![para("short"); 20];
    blocks.push(para(&"wrapped text ".repeat(50)));
    let mut v = surface(blocks);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let narrow = Rect::new(0., 0., 140., 320.);
    v.prepare_frame(narrow, &mut cache);
    v.prepare_frame(Rect::new(0., 0., 140., 4000.), &mut cache);
    v.prepare_frame(narrow, &mut cache);
    v.jump_to_row(20);
    v.prepare_frame(narrow, &mut cache);
    assert_eq!(
        v.reading_anchor().unwrap().0,
        v.state().editable_at(20).unwrap().id()
    );
    v.prepare_frame(Rect::new(0., 0., 1200., 320.), &mut cache);
    let (id, dy) = v.reading_anchor().unwrap();
    assert_eq!(v.query().block_rect(id).unwrap().y, -dy as f32);
    assert_eq!(v.scroll_y(), v.scroll_limit());
}

#[test]
fn object_edges_are_hard_editing_stops() {
    let mut block = Block::default();
    block.content = InlineContent::from_parts(
        "a\u{fffc}\u{301}",
        vec![(1, InlineObject::default())],
        vec![],
    )
    .unwrap();
    let mut v = surface(vec![block]);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let id = v.state().editable_at(0).unwrap().id();
    let at = DocPoint::new(id, 4);
    v.set_selection(at, at).unwrap();
    v.prepare_frame(BOUNDS, &mut c);
    use RichKey::*;
    for (key, expected) in [(Left, 1), (Right, 4), (Right, 6), (Left, 4)] {
        v.key(key, false, &mut c).unwrap();
        assert_eq!(v.selection().unwrap()[1].offset(), expected, "{key:?}");
    }
    for (key, expected) in [(Backspace, "a\u{301}"), (Delete, "a\u{fffc}")] {
        v.key(key, false, &mut c).unwrap();
        assert_eq!(v.state().block_by_id(id).unwrap().text(), expected);
        assert!(v.undo().unwrap());
        assert_eq!(v.selection(), Some([at; 2]));
        assert_eq!(
            v.state().block_by_id(id).unwrap().text(),
            "a\u{fffc}\u{301}"
        );
    }
}

#[test]
fn enter_at_both_atomic_gaps_round_trips() {
    let mut c = TextLayoutCache::with_bundled_fonts();
    for kind in [
        BlockKind::Divider,
        BlockKind::CustomHostBlock {
            kind: "chart".into(),
            payload: vec![],
        },
    ] {
        for gap in [0, 1] {
            let mut v = surface(vec![Block::new(kind.clone(), "")]);
            let p = DocPoint::new(v.state().editable_at(0).unwrap().id(), gap);
            v.set_selection(p, p).unwrap();
            v.key(RichKey::Enter, false, &mut c).unwrap();
            let node = v.state().editable_at(gap as u64).unwrap();
            assert_eq!(node.kind(), &BlockKind::Paragraph);
            let after = Some([DocPoint::new(node.id(), 0); 2]);
            assert_eq!(v.selection(), after);
            assert!(v.undo().unwrap());
            assert_eq!(v.selection(), Some([p; 2]));
            assert_eq!(v.state().editable_count(), 1);
            assert!(v.redo().unwrap());
            assert_eq!(v.selection(), after);
        }
    }
}

#[test]
fn offscreen_commands_start_from_the_active_visual_line() {
    use RichKey::*;
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut v = surface(vec![para("abc\ndef\nghi"); 100]);
    let id = v.state().editable_at(0).unwrap().id();
    let p = DocPoint::new(id, 5);
    for (key, expected) in [
        (Left, 4),
        (Right, 6),
        (Home, 4),
        (End, 7),
        (Up, 1),
        (Down, 9),
    ] {
        v.set_selection(p, p).unwrap();
        v.jump_to_row(80);
        v.prepare_frame(BOUNDS, &mut c);
        assert!(v.query().paragraph(id).is_none());
        v.key(key, false, &mut c).unwrap();
        assert_eq!(
            v.selection(),
            Some([DocPoint::new(id, expected); 2]),
            "{key:?}"
        );
    }
    let mut v = surface(vec![
        Block::new(BlockKind::Quote, "first").with_children(vec![para("child")]),
    ]);
    v.prepare_frame(BOUNDS, &mut c);
    v.key(Down, false, &mut c).unwrap();
    assert_eq!(
        v.selection().unwrap()[1].block(),
        v.state().editable_at(1).unwrap().id()
    );
}

#[test]
fn tall_anchor_survives_local_conversion_indent_and_travel() {
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut v = surface(vec![
        para(&"a long paragraph ".repeat(200)),
        Block::new(BlockKind::Toggle { collapsed: false }, "parent"),
        para("tail"),
    ]);
    let id = v.state().editable_at(0).unwrap().id();
    let parent = v.state().editable_at(1).unwrap().id();
    v.prepare_frame(BOUNDS, &mut c);
    v.set_scroll(150.);
    v.prepare_frame(BOUNDS, &mut c);
    let check = |v: &RichEditorView| {
        assert_eq!(v.reading_anchor(), Some((id, 150.)));
        assert_eq!(v.query().block_rect(id).unwrap().y, -150.);
    };
    for step in [
        Step::ConvertBlock(id, BlockKind::Quote),
        Step::MoveSubtree(id, ParentId::Block(parent), 0),
    ] {
        v.apply(step).unwrap();
        v.prepare_frame(BOUNDS, &mut c);
        check(&v);
        assert!(v.undo().unwrap());
        v.prepare_frame(BOUNDS, &mut c);
        check(&v);
        assert!(v.redo().unwrap());
        v.prepare_frame(BOUNDS, &mut c);
        check(&v);
    }
    v.undo().unwrap();
    v.set_scroll(0.);
    v.prepare_frame(BOUNDS, &mut c);
    assert_eq!(v.scroll_y(), 0.);
}

#[test]
fn sparse_subtree_updates_bound_row_queries() {
    let mut c = TextLayoutCache::with_bundled_fonts();
    let parent = Block::new(BlockKind::TaskListItem { checked: false }, "task")
        .with_children(vec![para("child"); 10_000]);
    let mut v = surface(vec![parent, para("tail")]);
    let id = v.state().editable_at(0).unwrap().id();
    v.prepare_frame(BOUNDS, &mut c);
    for (step, rows) in [
        (
            Step::ConvertBlock(id, BlockKind::TaskListItem { checked: true }),
            10002,
        ),
        (
            Step::ConvertBlock(id, BlockKind::Toggle { collapsed: true }),
            2,
        ),
        (
            Step::ConvertBlock(id, BlockKind::Toggle { collapsed: false }),
            10002,
        ),
        (Step::MoveSubtree(id, ParentId::Root, 1), 10002),
    ] {
        v.apply(step).unwrap();
        let stats = v.prepare_frame(BOUNDS, &mut c);
        assert_eq!(v.state().visible_row_count(), rows);
        assert!(
            stats.row_queries < 80 && stats.extent_updates < 40,
            "{stats:?}"
        );
    }
}

#[test]
fn drag_and_accessibility_choose_the_same_wrap_edge() {
    use fret_core::text::target::{TextA11ySource, TextInputTarget};
    let mut c = TextLayoutCache::with_bundled_fonts();
    let mut v = surface(vec![para("one two three four five six seven eight")]);
    let b = Rect::new(0., 0., 115., 300.);
    v.prepare_frame(b, &mut c);
    v.drag([102., 10.]).unwrap();
    v.prepare_frame(b, &mut c);
    let upper = v.a11y_selection().unwrap().focus;
    assert!(upper.1 > 0 && v.query().caret_rect().unwrap().y < 24.);
    let upper_stamp = v.input_status().stamp();
    let p = v.selection();
    v.drag([12., 35.]).unwrap();
    v.prepare_frame(b, &mut c);
    assert_eq!(v.selection(), p);
    let lower = v.a11y_selection().unwrap().focus;
    assert_ne!(upper.0, lower.0);
    assert_eq!(lower.1, 0);
    assert!(v.query().caret_rect().unwrap().y >= 24.);
    assert_ne!(
        upper_stamp.composition,
        v.input_status().stamp().composition
    );
}

#[test]
fn offscreen_target_behind_unmeasured_tall_predecessor() {
    use RichKey::*;
    let mut c = TextLayoutCache::with_bundled_fonts();
    let b = Rect::new(0., 0., 320., 320.);
    for (key, index, offset) in [
        (Left, 99, 0),
        (Right, 99, 2),
        (Home, 99, 0),
        (End, 99, 3),
        (Up, 98, 1),
        (Down, 99, 1),
    ] {
        let mut blocks = vec![para("abc"); 100];
        blocks[90] = para(&"a tall row ".repeat(200));
        let mut v = surface(blocks);
        v.prepare_frame(b, &mut c);
        let at = DocPoint::new(v.state().editable_at(99).unwrap().id(), 1);
        let expected = DocPoint::new(v.state().editable_at(index).unwrap().id(), offset);
        v.set_selection(at, at).unwrap();
        v.key(key, false, &mut c).unwrap();
        assert_eq!(v.selection(), Some([expected; 2]), "{key:?}");
    }
}

#[test]
fn relative_scroll_accumulates_on_a_pending_converted_anchor() {
    let mut v = surface(vec![para(&"a long paragraph ".repeat(200)), para("tail")]);
    let mut c = TextLayoutCache::with_bundled_fonts();
    v.prepare_frame(BOUNDS, &mut c);
    let id = v.selection().unwrap()[0].block();
    v.set_scroll(150.);
    v.apply(Step::ConvertBlock(id, BlockKind::Quote)).unwrap();
    v.scroll_by(1.);
    v.prepare_frame(BOUNDS, &mut c);
    assert_eq!(v.reading_anchor(), Some((id, 151.)));
    assert_eq!(v.query().block_rect(id).unwrap().y, -151.);
}

#[test]
fn shrinking_host_reseeks_without_walking_the_hidden_prefix() {
    let mut blocks = vec![para("row"); 10000];
    blocks[0] = Block::new(
        BlockKind::CustomHostBlock {
            kind: "chart".into(),
            payload: vec![],
        },
        "",
    );
    blocks[5000] = Block::new(
        BlockKind::CodeBlock {
            language: "rs".into(),
        },
        "code",
    );
    let mut v = surface(blocks);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let id = v.selection().unwrap()[0].block();
    v.prepare_frame(BOUNDS, &mut c);
    let ticket = v.request_height(id).unwrap();
    assert!(v.accept_height(ticket.with_height(320_000.)));
    v.prepare_frame(BOUNDS, &mut c);
    v.set_scroll(300_000.);
    v.prepare_frame(BOUNDS, &mut c);
    assert_eq!(v.reading_anchor(), Some((id, 300_000.)));
    let ticket = v.request_height(id).unwrap();
    assert!(v.accept_height(ticket.with_height(64.)));
    let stats = v.prepare_frame(BOUNDS, &mut c);
    assert!(
        stats.visited_rows < 24 && stats.shape_misses < 24,
        "{stats:?}"
    );
    assert_eq!(v.mounted_count(), 0);
    assert_eq!(v.scroll_y(), 300_000.);
    assert_eq!(
        v.reading_anchor().unwrap().0,
        v.state().editable_at(9373).unwrap().id()
    );
}

#[test]
fn moving_a_sibling_does_not_scan_ten_thousand_folded_measurements() {
    let parent = Block::new(BlockKind::Toggle { collapsed: false }, "fold")
        .with_children(vec![para("child"); 10_000]);
    let mut v = surface(vec![parent, para("a"), para("b")]);
    let mut c = TextLayoutCache::with_bundled_fonts();
    let id = v.selection().unwrap()[0].block();
    let sibling = v.state().child(ParentId::Root, 1).unwrap();
    for i in (0..10003).step_by(100) {
        v.jump_to_row(i);
        v.prepare_frame(Rect::new(0., 0., 620., 3200.), &mut c);
    }
    v.apply(Step::ConvertBlock(
        id,
        BlockKind::Toggle { collapsed: true },
    ))
    .unwrap();
    v.prepare_frame(BOUNDS, &mut c);
    v.apply(Step::MoveSubtree(sibling, ParentId::Root, 2))
        .unwrap();
    let stats = v.prepare_frame(BOUNDS, &mut c);
    assert!(stats.row_queries < 80, "{stats:?}");
    v.apply(Step::ConvertBlock(
        id,
        BlockKind::Toggle { collapsed: false },
    ))
    .unwrap();
    assert_eq!(v.state().visible_row_count(), 10003);
}

#[test]
fn wrapped_source_crosses_only_at_visual_edges() {
    use RichKey::*;
    let mut c = TextLayoutCache::with_bundled_fonts();
    let text = "word ".repeat(460);
    let mut v = surface(vec![
        para("before"),
        Block::new(
            BlockKind::CodeBlock {
                language: "rs".into(),
            },
            &text,
        ),
        para("after"),
    ]);
    let b = Rect::new(0., 0., 220., 120.);
    v.prepare_frame(b, &mut c);
    let [first, id, last] = [0, 1, 2].map(|i| v.state().editable_at(i).unwrap().id());
    let at = DocPoint::new(id, 1200);
    v.set_selection(at, at).unwrap();
    v.set_scroll(800.);
    v.prepare_frame(b, &mut c);
    for key in [Down, Down, Down, Down, Down, Down, Up, Up, Up, Up, Up, Up] {
        let old = v.selection().unwrap()[1];
        v.key(key, false, &mut c).unwrap();
        v.prepare_frame(b, &mut c);
        let next = v.selection().unwrap()[1];
        assert_eq!(next.block(), id);
        assert_eq!(next.offset() > old.offset(), key == Down);
        assert_ne!(next, old);
        assert!(v.query().caret_rect().unwrap().intersection(b).is_some());
    }
    for (offset, key, target) in [(0, Up, first), (text.len(), Down, last)] {
        let p = DocPoint::new(id, offset);
        v.set_selection(p, p).unwrap();
        v.key(key, false, &mut c).unwrap();
        assert_eq!(v.selection().unwrap()[1].block(), target);
    }
}

#[test]
fn vertical_entry_prepares_the_near_code_edge_without_overscan() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = Rect::new(0., 0., 190., 96.);
    for source in ["abcdefgh\n".repeat(3000) + "lastline", "word ".repeat(2400)] {
        for down in [true, false] {
            let mut blocks = vec![para("start"); 10];
            blocks.push(Block::new(
                BlockKind::CodeBlock {
                    language: "rs".into(),
                },
                &source,
            ));
            blocks.extend(vec![para("end"); 10]);
            let d = RichDocument::new(
                DocumentId(std::num::NonZeroU64::MIN),
                Default::default(),
                blocks,
            )
            .unwrap();
            let mut v = RichEditorView::new(
                d,
                RichEditorConfig::default().with(|c| c.overscan_rows = 0),
                Default::default(),
            );
            let id = v.state().editable_at(10).unwrap().id();
            let index = if down { 9 } else { 11 };
            let p = DocPoint::new(v.state().editable_at(index).unwrap().id(), 2);
            v.set_selection(p, p).unwrap();
            v.jump_to_row(if down { 7 } else { 11 });
            v.prepare_frame(bounds, &mut cache);
            assert!(v.mounted(id).is_none());
            v.key(
                if down { RichKey::Down } else { RichKey::Up },
                false,
                &mut cache,
            )
            .unwrap();
            let q = v.selection().unwrap()[1];
            assert_eq!(q.block(), id);
            v.prepare_frame(bounds, &mut cache);
            let slot = v.mounted(id).unwrap();
            assert!(
                if down {
                    slot.is_at_first_visual_line()
                } else {
                    slot.is_at_last_visual_line()
                },
                "{q:?} length {}",
                source.len()
            );
            assert!(if down {
                q.offset() < 5
            } else {
                q.offset() + 30 > source.len()
            });
            assert!(
                v.query()
                    .caret_rect()
                    .unwrap()
                    .intersection(bounds)
                    .is_some()
            );
        }
    }
}

#[test]
fn wrapped_multiline_code_up_entry_and_offscreen_down_converge() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = Rect::new(0., 0., 190., 96.);
    let source = format!("{}{}", ("word ".repeat(30) + "\n").repeat(100), "lastline");
    let mut blocks = vec![para("start"); 10];
    blocks.push(Block::new(
        BlockKind::CodeBlock {
            language: "rs".into(),
        },
        &source,
    ));
    blocks.extend(vec![para("end"); 10]);
    let d = RichDocument::new(
        DocumentId(std::num::NonZeroU64::MIN),
        Default::default(),
        blocks,
    )
    .unwrap();
    let mut v = RichEditorView::new(
        d,
        RichEditorConfig::default().with(|c| c.overscan_rows = 0),
        Default::default(),
    );
    let code = v.state().editable_at(10).unwrap().id();
    let below = v.state().editable_at(11).unwrap().id();

    // Case A: Up entry from below must stay converged on the next prepare_frame.
    v.set_selection(DocPoint::new(below, 0), DocPoint::new(below, 0))
        .unwrap();
    v.jump_to_row(11);
    v.prepare_frame(bounds, &mut cache);
    v.key(RichKey::Up, false, &mut cache).unwrap();
    v.prepare_frame(bounds, &mut cache);
    let entered = v.selection().unwrap()[1];
    assert_eq!(entered.block(), code);
    assert!(entered.offset() + 30 > source.len());
    assert!(v.mounted(code).unwrap().is_at_last_visual_line());
    assert!(
        v.query()
            .caret_rect()
            .is_some_and(|r| r.intersection(bounds).is_some())
    );

    // Case B: Offscreen Down inside a wrapped multi-line CodeBlock must reveal and move.
    v.set_scroll(0.);
    v.prepare_frame(bounds, &mut cache);
    let line90 = v
        .state()
        .block_by_id(code)
        .unwrap()
        .code()
        .unwrap()
        .line_content_range(90)
        .unwrap()
        .start;
    v.set_selection(DocPoint::new(code, line90), DocPoint::new(code, line90))
        .unwrap();
    v.key(RichKey::Down, false, &mut cache).unwrap();
    v.prepare_frame(bounds, &mut cache);
    let moved = v.selection().unwrap()[1];
    assert_eq!(moved.block(), code);
    assert!(moved.offset() > line90);
    assert!(
        v.query()
            .caret_rect()
            .is_some_and(|r| r.intersection(bounds).is_some())
    );
}

#[test]
fn unmounted_preview_code_promotes_and_navigates_interior_offsets() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = Rect::new(0., 0., 400., 160.);
    let long_code = "let value = 1;\n".repeat(5000);
    let d = RichDocument::new(
        DocumentId(std::num::NonZeroU64::MIN),
        Default::default(),
        vec![
            Block::new(
                BlockKind::CodeBlock {
                    language: "rs".into(),
                },
                "pinned",
            ),
            Block::new(
                BlockKind::CodeBlock {
                    language: "rs".into(),
                },
                &long_code,
            ),
            para("after"),
        ],
    )
    .unwrap();
    let mut v = RichEditorView::new(
        d,
        RichEditorConfig::default().with(|c| c.code_pool_capacity = 1),
        Default::default(),
    );
    let code_0 = v.state().editable_at(0).unwrap().id();
    let code_1 = v.state().editable_at(1).unwrap().id();
    v.set_focused(true);
    v.set_selection(DocPoint::new(code_0, 0), DocPoint::new(code_0, 0))
        .unwrap();
    v.prepare_frame(bounds, &mut cache);
    assert!(v.mounted(code_0).is_some());
    assert!(v.mounted(code_1).is_none());

    // Navigating inside an unmounted preview CodeBlock promotes when a slot can be evicted.
    v.set_selection(DocPoint::new(code_1, 50_000), DocPoint::new(code_1, 50_000))
        .unwrap();
    v.key(RichKey::Right, false, &mut cache).unwrap();
    assert_eq!(v.selection().unwrap()[1], DocPoint::new(code_1, 50_001));
    assert!(v.mounted(code_1).is_some());

    // Under DeferredPromotion (capacity 0), interior offsets step cleanly instead of teleporting out.
    let mut v2 = RichEditorView::new(
        RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![
                Block::new(
                    BlockKind::CodeBlock {
                        language: "rs".into(),
                    },
                    "pinned",
                ),
                Block::new(
                    BlockKind::CodeBlock {
                        language: "rs".into(),
                    },
                    &long_code,
                ),
                para("after"),
            ],
        )
        .unwrap(),
        RichEditorConfig::default().with(|c| c.code_pool_capacity = 0),
        Default::default(),
    );
    let preview_code = v2.state().editable_at(1).unwrap().id();
    v2.prepare_frame(bounds, &mut cache);
    assert!(v2.mounted(preview_code).is_none());
    v2.set_selection(
        DocPoint::new(preview_code, 50_000),
        DocPoint::new(preview_code, 50_000),
    )
    .unwrap();
    v2.key(RichKey::Right, false, &mut cache).unwrap();
    assert_eq!(
        v2.selection().unwrap()[1],
        DocPoint::new(preview_code, 50_001)
    );
    v2.key(RichKey::Left, false, &mut cache).unwrap();
    assert_eq!(
        v2.selection().unwrap()[1],
        DocPoint::new(preview_code, 50_000)
    );
    v2.key(RichKey::Home, false, &mut cache).unwrap();
    let home = v2.selection().unwrap()[1];
    assert_eq!(home.block(), preview_code);
    assert!(home.offset() <= 50_000 && 50_000 - home.offset() < 20);
    v2.key(RichKey::End, false, &mut cache).unwrap();
    let end = v2.selection().unwrap()[1];
    assert_eq!(end.block(), preview_code);
    assert_eq!(end.offset() - home.offset(), 14);
}

#[test]
fn cancel_composition_on_tall_custom_host_block_preserves_anchor_and_lease() {
    use fret_core::text::{TextInputRequest, TextInputTarget};
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = Rect::new(0., 0., 400., 200.);
    let mut blocks = vec![Block::new(
        BlockKind::CustomHostBlock {
            kind: "embed".into(),
            payload: vec![],
        },
        "",
    )];
    blocks.extend(vec![para("row"); 50]);
    let d = RichDocument::new(
        DocumentId(std::num::NonZeroU64::MIN),
        Default::default(),
        blocks,
    )
    .unwrap();
    let mut v = RichEditorView::new(d, RichEditorConfig::default(), Default::default());
    let host_id = v.state().editable_at(0).unwrap().id();
    v.prepare_frame(bounds, &mut cache);
    let ticket = v.request_height(host_id).unwrap();
    assert!(v.accept_height(ticket.with_height(300.)));
    v.prepare_frame(bounds, &mut cache);

    v.set_scroll(200.);
    v.prepare_frame(bounds, &mut cache);
    assert_eq!(v.reading_anchor(), Some((host_id, 200.)));

    v.set_selection(DocPoint::new(host_id, 1), DocPoint::new(host_id, 1))
        .unwrap();
    let expected = v.input_status().stamp();
    v.apply_input(TextInputRequest::SetMarkedText {
        expected_target: expected.target,
        expected_content: expected.content,
        expected_composition: expected.composition,
        replace_range_utf16: None,
        text: "pre".into(),
        relative_selection_utf16: [3, 3],
        clauses: vec![],
    })
    .unwrap();
    v.prepare_frame(bounds, &mut cache);

    let expected = v.input_status().stamp();
    v.apply_input(TextInputRequest::CancelComposition { expected })
        .unwrap();
    v.prepare_frame(bounds, &mut cache);
    assert_eq!(v.reading_anchor(), Some((host_id, 200.)));
    assert_eq!(v.scroll_y(), 200.);
    let after_ticket = v.request_height(host_id).unwrap();
    assert_eq!(after_ticket.mount_lease_id(), ticket.mount_lease_id());
}

#[test]
fn move_out_of_collapsed_toggle_and_table_cell_edits_validate_row_memos() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = Rect::new(0., 0., 260., 160.);

    // Part B P2-1: Move measured tall paragraph into collapsed Toggle, then undo.
    let tall = "wrapped paragraph line ".repeat(20);
    let d = RichDocument::new(
        DocumentId(std::num::NonZeroU64::MIN),
        Default::default(),
        vec![
            Block::new(BlockKind::Toggle { collapsed: true }, "fold"),
            para(&tall),
            para("tail"),
        ],
    )
    .unwrap();
    let mut v = RichEditorView::new(d, RichEditorConfig::default(), Default::default());
    let toggle = v.state().editable_at(0).unwrap().id();
    let p = v.state().editable_at(1).unwrap().id();
    v.prepare_frame(bounds, &mut cache);
    let tall_height = v.query().block_rect(p).unwrap().height;
    assert!(tall_height > 80.);
    v.apply(Step::MoveSubtree(p, ParentId::Block(toggle), 0))
        .unwrap();
    v.undo().unwrap();
    let limit_before_remeasure = v.scroll_limit();
    v.prepare_frame(bounds, &mut cache);
    assert!((v.scroll_limit() - limit_before_remeasure).abs() < 1e-3);

    // Part B P2-2: Offscreen table column swap invalidates stale TableRow memo.
    let mut blocks = vec![Block::table(vec![vec![&tall, "r"]])];
    blocks.extend(vec![para("filler"); 60]);
    let mut v2 = RichEditorView::new(
        RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            blocks,
        )
        .unwrap(),
        RichEditorConfig::default(),
        Default::default(),
    );
    let table_id = v2.state().child(ParentId::Root, 0).unwrap();
    v2.prepare_frame(bounds, &mut cache);
    let limit_tall = v2.scroll_limit();
    v2.jump_to_row(50);
    v2.prepare_frame(bounds, &mut cache);
    v2.apply(Step::TableStructurePatch(
        table_id,
        fret_rich_doc::TableMutation::DeleteColumn { index: 0 },
    ))
    .unwrap();
    v2.apply(Step::TableStructurePatch(
        table_id,
        fret_rich_doc::TableMutation::InsertColumn {
            index: 0,
            column: "new".into(),
            cells: vec![Block::new(BlockKind::TableCell, "s")],
        },
    ))
    .unwrap();
    assert!(v2.scroll_limit() < limit_tall - 40.);

    // Table tail-spacing refresh after DeleteRow must validate RowHeightMemo too.
    let mut blocks3 = vec![Block::table(vec![vec![&tall, "r"], vec!["short", "r"]])];
    blocks3.extend(vec![para("filler"); 60]);
    let mut v3 = RichEditorView::new(
        RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            blocks3,
        )
        .unwrap(),
        RichEditorConfig::default(),
        Default::default(),
    );
    let t3 = v3.state().child(ParentId::Root, 0).unwrap();
    v3.prepare_frame(bounds, &mut cache);
    let limit_two_rows_tall = v3.scroll_limit();
    v3.jump_to_row(50);
    v3.prepare_frame(bounds, &mut cache);
    v3.apply(Step::TableStructurePatch(
        t3,
        fret_rich_doc::TableMutation::DeleteColumn { index: 0 },
    ))
    .unwrap();
    v3.apply(Step::TableStructurePatch(
        t3,
        fret_rich_doc::TableMutation::DeleteRow { index: 1 },
    ))
    .unwrap();
    assert!(v3.scroll_limit() < limit_two_rows_tall - 40.);
}

#[test]
fn rtl_horizontal_navigation_crosses_block_edges_without_ping_pong() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = Rect::new(0., 0., 320., 160.);
    let d = RichDocument::new(
        DocumentId(std::num::NonZeroU64::MIN),
        Default::default(),
        vec![para("before"), para("שלום"), para("after")],
    )
    .unwrap();
    let mut v = RichEditorView::new(d, RichEditorConfig::default(), Default::default());
    let before = v.state().editable_at(0).unwrap().id();
    let rtl = v.state().editable_at(1).unwrap().id();
    let after = v.state().editable_at(2).unwrap().id();
    v.prepare_frame(bounds, &mut cache);

    // Visual right edge of RTL paragraph (logical byte 0) crosses to `after` on Right.
    v.set_selection(DocPoint::new(rtl, 0), DocPoint::new(rtl, 0))
        .unwrap();
    v.key(RichKey::Right, false, &mut cache).unwrap();
    assert_eq!(v.selection().unwrap()[1].block(), after);

    // Visual left edge of RTL paragraph (logical byte 8) crosses to `before` on Left.
    let end = v.state().block_by_id(rtl).unwrap().end();
    v.set_selection(DocPoint::new(rtl, end), DocPoint::new(rtl, end))
        .unwrap();
    v.key(RichKey::Left, false, &mut cache).unwrap();
    assert_eq!(v.selection().unwrap()[1].block(), before);
}
