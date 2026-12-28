use fret_editor_core::*;
mod history;
mod services;
mod transactions;

fn setup(text: &str) -> (EditorStore, DocumentKey, ViewKey) {
    let mut store = EditorStore::new();
    let doc = store.open_document(text, SettlementMode::Standalone);
    let view = store.open_view(doc).unwrap();
    (store, doc, view)
}
fn change(text: &str, edit: TextEdit<'_>) -> ChangeSet {
    ChangeSet::from_edits(text.len(), [edit]).unwrap()
}
fn edit(s: &mut EditorStore, d: DocumentKey, v: Option<ViewKey>, e: TextEdit<'_>) -> StoreDelta {
    let origin = if v.is_some() {
        EditOrigin::UserInput
    } else {
        EditOrigin::RemoteSync
    };
    let changes = ChangeSet::from_edits(s.document(d).unwrap().rope().len_bytes(), [e]).unwrap();
    let TransactionOutcome::Committed(delta) = s
        .dispatch_transaction(d, v, Transaction::new(changes, origin, 0))
        .unwrap()
    else {
        panic!()
    };
    delta
}
fn text(s: &EditorStore, d: DocumentKey) -> String {
    s.document(d).unwrap().rope().to_string()
}

#[test]
fn summary_associative_across_complete_terminators_and_multileaf_lines() {
    let long = "🦀x".repeat(2000);
    for a in ["", "a", "\r\n", "q\rr\n", long.as_str()] {
        for b in ["", "\r\n", "word\rword", long.as_str()] {
            for c in ["", "\n", "字", "a\r\nb", long.as_str()] {
                let [x, y, z] = [a, b, c].map(|s| Rope::from_text(s).summary());
                let total = x.combine(y).unwrap().combine(z).unwrap();
                assert_eq!(Some(total), x.combine(y.combine(z).unwrap()));
                let flat = format!("{a}{b}{c}");
                assert_eq!(total, Rope::from_text(&flat).summary());
                assert_eq!(
                    total.max_line_bytes,
                    flat.split(['\r', '\n']).map(str::len).max().unwrap()
                );
            }
        }
    }
    let joined = Rope::concat(Rope::from_text("ab\r"), Rope::from_text("\ncde"));
    assert_eq!(joined.summary(), Rope::from_text("ab\r\ncde").summary());
}
#[test]
fn grapheme_commands_cross_leaf_zwj_marks_crlf_and_preserve_affinity() {
    let long = format!("e{}", "\u{301}".repeat(1600));
    let clusters = ["👨‍👩‍👧‍👦", &long, "\r\n", "🇨🇳", "x"];
    let (mut s, d, v) = setup(&clusters.concat());
    s.set_selection(
        v,
        SelectionSet::single(SelectionRange::caret(0).with_affinity(VisualAffinity::Upstream)),
    )
    .unwrap();
    let mut p = 0;
    for c in clusters {
        s.execute_command(v, CommandId::Extend(Movement::Right), 0)
            .unwrap();
        p += c.len();
        let r = s.view(v).unwrap().selection().primary();
        assert_eq!(r.focus(), DocByte(p));
        assert_eq!(r.affinity, VisualAffinity::Upstream);
    }
    s.execute_command(v, CommandId::DeleteBackward, 1).unwrap();
    assert_eq!(text(&s, d), "");
    s.execute_command(v, CommandId::Undo, 2).unwrap();
    assert_eq!(s.view(v).unwrap().selection().primary().head, p);
    s.set_selection(v, SelectionSet::caret(p)).unwrap();
    for c in clusters.into_iter().rev() {
        p -= c.len();
        s.execute_command(v, CommandId::Move(Movement::Left), 3)
            .unwrap();
        assert_eq!(s.view(v).unwrap().selection().primary().head, p);
    }
    assert_eq!(
        find_matching_bracket(&Rope::from_text("(\"(\")"), 0, 20),
        Some(4)
    );
}
#[test]
fn generations_fence_reused_document_and_view_slots() {
    let (mut s, d, v) = setup("a");
    assert!(s.close_view(v));
    let next = s.open_view(d).unwrap();
    assert_ne!(v, next);
    assert!(s.view(v).is_none());
    assert!(s.close_document(d));
    let other = s.open_document("b", SettlementMode::Standalone);
    assert_ne!(d, other);
    assert!(s.view(next).is_none());
    assert!(s.snapshot(d).is_none());
    assert!(matches!(
        s.execute_command(v, CommandId::InsertTab, 0),
        Err(TransactionError::InvalidHandle)
    ));
}
#[test]
fn nested_fold_projection_isolated_across_views_and_remote_relocation() {
    let source = "0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    let (mut s, d, a) = setup(source);
    let b = s.open_view(d).unwrap();
    let parent = FoldRange::new(1, 9);
    let left = FoldRange::new(2, 4);
    let right = FoldRange::new(6, 8);
    for v in [a, b] {
        let t = s.folds_mut(v).unwrap();
        t.fold_all([left, right]);
        assert!(t.collapse(parent));
        assert!(!t.collapse(FoldRange::new(3, 7)));
        assert_eq!(t.collapsed_ranges().count(), 1);
        assert_eq!(t.visible_line_count(11), 3);
        assert_eq!(t.visible_line_to_doc(2), 10);
    }
    s.set_selection(a, SelectionSet::caret(6)).unwrap();
    edit(&mut s, d, Some(a), TextEdit::insert(6, "x"));
    assert_eq!(
        s.view(a).unwrap().folds().ranges().collect::<Vec<_>>(),
        [right]
    );
    edit(&mut s, d, None, TextEdit::insert(0, "new\n"));
    let t = s.folds_mut(b).unwrap();
    assert_eq!(
        t.all_collapsed_ranges_including_nested()
            .collect::<Vec<_>>(),
        [
            FoldRange::new(2, 10),
            FoldRange::new(3, 5),
            FoldRange::new(7, 9)
        ]
    );
    assert!(t.unfold(FoldRange::new(2, 10)));
    assert_eq!(t.ranges().count(), 2);
    let current = s.snapshot(d).unwrap();
    assert!(
        s.folds_mut(b)
            .unwrap()
            .unfold_containing(current.rope(), current.rope().line_start_byte(4).unwrap())
    );
    assert!(s.view(b).unwrap().folds().is_line_hidden(8));
}

#[test]
fn commands_preserve_directed_selection_and_edit_multiple_lines_atomically() {
    let (mut s, d, v) = setup("one two\r\none two");
    for command in [
        CommandId::Move(Movement::LineEnd),
        CommandId::Extend(Movement::WordLeft),
        CommandId::AddNextOccurrence,
    ] {
        s.execute_command(v, command, 0).unwrap();
    }
    let set = s.view(v).unwrap().selection();
    assert_eq!(set.len(), 2);
    assert!(set.iter().all(|r| r.is_reversed()));
    s.execute_command(v, CommandId::Indent, 1).unwrap();
    assert_eq!(text(&s, d), "\tone two\r\n\tone two");
    s.execute_command(v, CommandId::Outdent, 2).unwrap();
    assert_eq!(text(&s, d), "one two\r\none two");
    s.execute_command(v, CommandId::DeleteWordBackward, 3)
        .unwrap();
    assert_eq!(text(&s, d), "one \r\none ");
    s.execute_command(v, CommandId::Undo, 4).unwrap();
    assert_eq!(text(&s, d), "one two\r\none two");
}

#[test]
fn fold_final_line_identity_survives_remote_content_changes() {
    for tail in ["x", "", "x\n"] {
        let (mut s, d, a) = setup(&format!("p\nh\n{tail}"));
        let b = s.open_view(d).unwrap();
        let nested = [FoldRange::new(0, 2), FoldRange::new(1, 2)];
        for v in [a, b] {
            s.folds_mut(v).unwrap().fold_all(nested);
        }
        edit(
            &mut s,
            d,
            None,
            TextEdit::replace(4, 4 + usize::from(!tail.is_empty()), "y"),
        );
        for v in [a, b] {
            assert_eq!(
                s.view(v)
                    .unwrap()
                    .folds()
                    .all_collapsed_ranges_including_nested()
                    .collect::<Vec<_>>(),
                nested
            );
        }
        edit(&mut s, d, None, TextEdit::delete(3, 4));
        for v in [a, b] {
            assert_eq!(
                s.view(v)
                    .unwrap()
                    .folds()
                    .all_collapsed_ranges_including_nested()
                    .collect::<Vec<_>>(),
                [FoldRange::new(0, 1)]
            );
        }
    }
}
#[test]
fn delete_line_owns_final_terminator_once_per_run() {
    for eol in ["\n", "\r", "\r\n"] {
        for (input, lines, expected) in [
            ("", &[0][..], ""),
            ("a", &[0], ""),
            ("a\nb", &[1], "a"),
            ("a\n", &[1], "a"),
            ("a\nb\nc", &[1, 2], "a"),
            ("a\nb\nc", &[0, 2], "b"),
        ] {
            let input = input.replace('\n', eol);
            let (mut s, d, v) = setup(&input);
            let r = s.document(d).unwrap().rope();
            let set = SelectionSet::from_ranges(
                lines
                    .iter()
                    .map(|&i| SelectionRange::caret(r.line_start_byte(i).unwrap())),
                0,
                r,
            );
            s.set_selection(v, set).unwrap();
            s.execute_command(v, CommandId::DeleteLine, 1).unwrap();
            assert_eq!(text(&s, d), expected);
            s.execute_command(v, CommandId::Undo, 2).unwrap();
            assert_eq!(text(&s, d), input);
        }
    }
}
#[test]
fn cross_leaf_unicode_navigation_allocates_nothing() {
    use unicode_segmentation::UnicodeSegmentation;
    let source = format!(
        "{}{}{}{}!",
        "👩\u{200d}".repeat(600),
        "👩",
        "🇨🇳".repeat(290),
        "e\u{301}".repeat(600)
    );
    let rope = Rope::from_text(&source);
    assert!(rope.chunks().count() > 5);
    let edges: Vec<_> = source
        .grapheme_indices(true)
        .map(|(a, g)| (a, a + g.len()))
        .collect();
    let desc = ChangeDesc::empty(source.len());
    let run = || {
        for &(a, b) in &edges {
            assert_eq!(next_grapheme_boundary_rope(&rope, a), b);
            assert_eq!(prev_grapheme_boundary_rope(&rope, b), a);
            let set = SelectionSet::caret(b - 1).normalize(&rope);
            assert_eq!(set.primary().head, a);
            assert_eq!(set.map(&desc, MapAssoc::After, &rope), set);
        }
    };
    run();
    let stats = allocation_counter::measure(run);
    eprintln!(
        "cross-leaf Unicode cursor: {} B, {} allocations",
        stats.bytes_total, stats.count_total
    );
    assert_eq!((stats.bytes_total, stats.count_total), (0, 0));
}
#[test]
fn previews_snap_caret_past_new_combining_cluster() {
    let rope = Rope::from_text("\u{301}");
    for edit in [
        SelectionSet::caret(0)
            .build_insert_text(&rope, "e")
            .unwrap(),
        SearchMatch::new(0, 0).build_replace(&rope, "e").unwrap(),
    ] {
        assert_eq!(edit.selection().primary().head, 3);
    }
}
#[test]
fn smart_plans_share_store_pipeline_in_both_modes() {
    for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
        for (command, input, at, expected) in [
            (0, "{}", 1, "{\n  \n}"),
            (1, "", 0, "()"),
            (2, "hello", 0, "// hello"),
            (3, "ab ab", 0, "ba ba"),
        ] {
            let mut s = EditorStore::new();
            let d = s.open_document(input, mode);
            let v = s.open_view(d).unwrap();
            let other = s.open_view(d).unwrap();
            s.set_selection(v, SelectionSet::caret(at)).unwrap();
            let result = match command {
                0 => s.smart_newline(v, "  ", 11).unwrap(),
                1 => s.insert_pair_or_skip(v, '(', 11).unwrap(),
                2 => s.toggle_line_comment(v, "//", 11).unwrap(),
                _ => {
                    let mut session = SearchSession::new();
                    session
                        .set_query(SearchQuery::regex("(a)(b)", SearchOptions::default()))
                        .unwrap();
                    session.set_replace_budget(1, 10);
                    assert!(matches!(
                        s.replace_all(v, &session, "$2$1", 11),
                        Err(ReplaceError::OutputBudgetExceeded)
                    ));
                    assert_eq!(s.document(d).unwrap().proposals().len(), 0);
                    assert_eq!(text(&s, d), input);
                    session.set_replace_budget(2, 4);
                    let (n, result) = s.replace_all(v, &session, "$2$1", 11).unwrap();
                    assert_eq!(n, 2);
                    result
                }
            };
            let result = if mode == SettlementMode::HostSettled {
                let TransactionOutcome::Proposed(p) = result else {
                    panic!()
                };
                assert_eq!(text(&s, d), input);
                s.settle_host_proposal(
                    p.proposal_id(),
                    HostSettlementDecision::Applied {
                        canonical: p.changes().clone(),
                        revision: 10,
                    },
                )
                .unwrap()
            } else {
                result
            };
            let TransactionOutcome::Committed(delta) = result else {
                panic!()
            };
            assert_eq!(delta.transaction().timestamp_ms(), 11);
            assert_eq!(text(&s, s.view(other).unwrap().document()), expected);
        }
    }
}
