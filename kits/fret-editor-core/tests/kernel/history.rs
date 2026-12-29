use super::*;
#[test]
fn remote_prefix_suffix_insert_delete_before_or_after_undo() {
    for (r, insert, before, after) in [
        (0..0, "遠", "遠abcd", "遠abXYcd"),
        (0..1, "", "bcd", "bXYcd"),
        (4..4, "Z", "abcdZ", "abXYcdZ"),
        (3..4, "", "abc", "abXYc"),
        (2..2, "Z", "abZcd", "abZXYcd"),
    ] {
        for remote_first in [true, false] {
            let (mut s, d, v) = setup("abcd");
            s.set_selection(v, SelectionSet::caret(2)).unwrap();
            edit(&mut s, d, Some(v), TextEdit::insert(2, "XY"));
            if !remote_first {
                s.execute_command(v, CommandId::Undo, 1).unwrap();
            }
            let shift = if remote_first && r.start > 2 { 2 } else { 0 };
            let delta = edit(
                &mut s,
                d,
                None,
                TextEdit::replace(r.start + shift, r.end + shift, insert),
            );
            assert_eq!(delta.conflict_barrier(), ConflictBarrier::default());
            if remote_first {
                assert_eq!(text(&s, d), after);
                s.execute_command(v, CommandId::Undo, 2).unwrap();
                assert_eq!(
                    s.view(v).unwrap().selection().primary().head,
                    after.find("XY").unwrap()
                );
            }
            assert_eq!(text(&s, d), before);
            s.execute_command(v, CommandId::Redo, 3).unwrap();
            assert_eq!(text(&s, d), after);
            assert_eq!(
                s.view(v).unwrap().selection().primary().head,
                after.find("XY").unwrap() + 2
            );
        }
    }
}
#[test]
fn commute_through_multiple_length_changes_on_both_branches() {
    let (mut s, d, v) = setup("0123456789");
    edit(&mut s, d, Some(v), TextEdit::replace(2, 4, "ABC"));
    edit(&mut s, d, Some(v), TextEdit::insert(1, "++"));
    edit(&mut s, d, None, TextEdit::replace(8, 10, "遠"));
    edit(&mut s, d, Some(v), TextEdit::delete(3, 4));
    assert_eq!(text(&s, d), "0++ABC4遠789");
    for expected in ["0++1ABC4遠789", "01ABC4遠789", "01234遠789"] {
        s.execute_command(v, CommandId::Undo, 2).unwrap();
        assert_eq!(text(&s, d), expected);
    }
    edit(&mut s, d, None, TextEdit::insert(0, "!"));
    for expected in ["!01ABC4遠789", "!0++1ABC4遠789", "!0++ABC4遠789"] {
        s.execute_command(v, CommandId::Redo, 3).unwrap();
        assert_eq!(text(&s, d), expected);
    }
}
#[test]
fn conflicts_cut_only_unreachable_entries_in_undo_and_redo() {
    let (mut s, d, v) = setup("abcd");
    edit(&mut s, d, Some(v), TextEdit::insert(1, "AB"));
    edit(&mut s, d, Some(v), TextEdit::insert(0, "X"));
    let delta = edit(&mut s, d, None, TextEdit::insert(3, "!"));
    assert_eq!(delta.conflict_barrier().undo, 1);
    s.execute_command(v, CommandId::Undo, 1).unwrap();
    assert_eq!(text(&s, d), "aA!Bbcd");
    assert!(!s.document(d).unwrap().history().can_undo());
    edit(&mut s, d, Some(v), TextEdit::replace(1, 4, "?"));
    s.execute_command(v, CommandId::Undo, 2).unwrap();
    assert_eq!(
        edit(&mut s, d, None, TextEdit::delete(1, 2))
            .conflict_barrier()
            .redo,
        1
    );
    assert!(!s.document(d).unwrap().history().can_redo());
}
#[test]
fn grouped_history_obeys_injected_time_and_dual_limits() {
    let mut doc = EditorDocument::new();
    for (at, c) in [(1, "a"), (2, "b"), (1000, "c"), (500, "d")] {
        doc.insert_text(c, at).unwrap();
    }
    assert_eq!(doc.history().undo_depth(), 3);
    for expected in ["abc", "ab", ""] {
        doc.undo().unwrap();
        assert_eq!(doc.rope(), expected);
    }
    let (mut s, d, v) = setup("");
    s.configure_history(d, HistoryConfig::default().with(|h| h.max_depth = 2));
    for i in 0..4 {
        edit(&mut s, d, Some(v), TextEdit::insert(i, "x"));
    }
    assert_eq!(s.document(d).unwrap().history().undo_depth(), 2);
    s.configure_history(d, HistoryConfig::default().with(|h| h.max_bytes = 1));
    assert_eq!(s.document(d).unwrap().history().undo_depth(), 1);
}
#[test]
fn revision_log_enforces_both_limits_and_host_revision_gaps() {
    let mut log = RevisionLog::new(0, 2, 4096);
    for i in 0..3 {
        assert!(log.push(
            2 * i + 2,
            ChangeDesc::from_edits(i as usize, [ChangeSpec::insert(0, 1)]).unwrap()
        ));
    }
    assert_eq!(log.rebase_since(6), RebaseResult::Current);
    assert_eq!(log.rebase_since(7), RebaseResult::FutureRevision);
    let RebaseResult::Composed(desc) = log.rebase_since(2) else {
        panic!()
    };
    assert_eq!(desc.map_pos(1, MapAssoc::After), 3);
    let RebaseResult::Composed(prefix) = log.rebase_text_between(2, 4) else {
        panic!()
    };
    assert_eq!(prefix.map_pos(1, MapAssoc::After), 2);
    assert!(matches!(
        log.rebase_text_between(2, 3),
        RebaseResult::Evicted { .. }
    ));
    assert_eq!(log.rebase_text_between(4, 2), RebaseResult::FutureRevision);
    for base in [0, 1, 3] {
        assert_eq!(
            log.rebase_since(base),
            RebaseResult::Evicted {
                oldest_available_rev: 2,
                latest_rev: 6
            }
        );
    }
    log.set_limits(10, log.retained_bytes() - 1);
    assert!(matches!(
        log.rebase_since(2),
        RebaseResult::Evicted {
            oldest_available_rev: 4,
            ..
        }
    ));
    log.set_limits(10, 0);
    assert_eq!(log.retained_bytes(), 0);
    assert!(matches!(
        log.rebase_since(4),
        RebaseResult::Evicted {
            oldest_available_rev: 6,
            ..
        }
    ));
}

#[test]
fn multihunk_rebase_preserves_payload_order_when_remote_deletes_the_gap() {
    let (mut s, d, v) = setup("abcdef");
    let cs = ChangeSet::from_edits(
        6,
        [TextEdit::replace(1, 2, "🐈"), TextEdit::replace(4, 5, "YZ")],
    )
    .unwrap();
    s.dispatch_transaction(d, Some(v), Transaction::new(cs, EditOrigin::UserInput, 1))
        .unwrap();
    let foreign = ChangeSet::from_edits(
        10,
        [
            TextEdit::insert(0, "!"),
            TextEdit::delete(5, 7),
            TextEdit::insert(10, "."),
        ],
    )
    .unwrap();
    s.dispatch_transaction(
        d,
        None,
        Transaction::new(foreign, EditOrigin::RemoteSync, 2),
    )
    .unwrap();
    assert_eq!(text(&s, d), "!a🐈YZf.");
    s.execute_command(v, CommandId::Undo, 3).unwrap();
    assert_eq!(text(&s, d), "!abef.");
    s.execute_command(v, CommandId::Redo, 4).unwrap();
    assert_eq!(text(&s, d), "!a🐈YZf.");
}

#[test]
fn fully_evicted_log_remembers_length_across_host_jumps() {
    for (count, bytes) in [(0, 4096), (4, 0), (0, 0)] {
        let mut log = RevisionLog::new(2, count, bytes);
        let add = |n| ChangeDesc::from_edits(n, [ChangeSpec::insert(0, 1)]).unwrap();
        assert!(log.push(15, add(3)));
        assert_eq!(log.retained_bytes(), 0);
        assert!(!log.push(88, add(100)));
        assert_eq!(log.latest_rev(), 15);
        log.set_limits(4, 4096);
        assert!(!log.push(20, add(3)));
        assert!(log.push(39, add(4)));
        assert_eq!(log.rebase_since(15), RebaseResult::Composed(add(4)));
    }
}
#[test]
fn directed_selection_ownership_survives_both_history_branches() {
    for (a, b, insert, start) in [
        (1, 1, "!", 2),
        (0, 1, "!!", 2),
        (0, 1, "", 0),
        (2, 2, "!", 1),
        (2, 3, "!!", 1),
        (2, 3, "", 1),
    ] {
        for reversed in [true, false] {
            for redo in [true, false] {
                let (mut s, d, v) = setup("abc");
                let range = |i| {
                    (if reversed {
                        SelectionRange::new(i + 1, i)
                    } else {
                        SelectionRange::new(i, i + 1)
                    })
                    .with_affinity(VisualAffinity::Upstream)
                };
                let selection = SelectionSet::single(range(1));
                s.set_selection(v, selection.clone()).unwrap();
                let tx = Transaction::new(
                    change("abc", TextEdit::replace(1, 2, "X")),
                    EditOrigin::UserInput,
                    0,
                )
                .with_selection(selection);
                s.dispatch_transaction(d, Some(v), tx).unwrap();
                if redo {
                    s.execute_command(v, CommandId::Undo, 0).unwrap();
                }
                edit(&mut s, d, None, TextEdit::replace(a, b, insert));
                let command = if redo {
                    CommandId::Redo
                } else {
                    CommandId::Undo
                };
                assert!(matches!(
                    s.execute_command(v, command, 1).unwrap(),
                    TransactionOutcome::Committed(_)
                ));
                assert_eq!(s.view(v).unwrap().selection().primary(), range(start));
                assert_eq!(&text(&s, d)[start..start + 1], if redo { "X" } else { "b" });
            }
        }
    }
}

#[test]
fn only_text_coordinates_skip_byte_identical_store_commits() {
    let (mut s, d, v) = setup("abc");
    edit(&mut s, d, Some(v), TextEdit::replace(0, 3, "abc"));
    let log = s.document(d).unwrap().revision_log();
    assert_eq!(log.rebase_text_since(0), RebaseResult::Current);
    let RebaseResult::Composed(intent) = log.rebase_since(0) else {
        panic!()
    };
    assert_eq!(intent.map_pos(1, MapAssoc::After), 3);
    edit(&mut s, d, Some(v), TextEdit::replace(0, 3, "xyz"));
    let log = s.document(d).unwrap().revision_log();
    assert_eq!(log.rebase_text_since(0), log.rebase_since(1));
    assert_ne!(log.rebase_text_since(0), RebaseResult::Current);
}
