use fret_core::behaviors::{EditHistory, HistoryEntry, MergeMode, SaveTicket};

#[test]
fn ends_merging_replays_both_ends_and_stops_at_the_save_point() {
    let mut history = EditHistory::new(4);
    history.push_with("Opacity", [(0, 1)], MergeMode::Ends, true);
    history.push_with("Opacity", [(1, 2)], MergeMode::Ends, true);
    assert_eq!(history.undo_len(), 1);
    let revision = history.revision();
    history.mark_saved();
    assert_eq!(history.saved_version(), history.version());

    let entry = history.undo_entry().unwrap();
    assert_eq!(entry.label(), "Opacity");
    assert_eq!(entry.commands(), [(0, 1)]);
    assert_eq!(entry.version(), history.version());
    assert!(entry.marks_unsaved());
    assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
    assert!(history.is_dirty());
    assert_eq!(history.redo_entry().unwrap().commands(), [(1, 2)]);
    assert!(history.try_redo::<()>(|_| Ok(())).unwrap());
    assert_eq!(history.revision(), revision);
    assert_eq!(history.save_revision(), revision);
    assert!(!history.is_dirty());

    history.push_with("Opacity", [(2, 3)], MergeMode::Ends, true);
    assert_eq!(history.undo_len(), 2);
    assert!(history.is_dirty());
    assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
    assert_eq!(history.revision(), history.save_revision());
    assert!(!history.is_dirty());
}

#[test]
fn disable_keeps_entries_separate_and_all_appends_in_application_order() {
    let mut history = EditHistory::new(4);
    history.push_with("Selection", [1], MergeMode::Disable, false);
    history.push_with("Selection", [2], MergeMode::Disable, false);
    assert_eq!(history.undo_len(), 2);
    assert_eq!(history.version(), 0);
    history.push_with("Reorder", [3, 4], MergeMode::All, true);
    history.push_with("Reorder", [5], MergeMode::All, true);
    assert_eq!(history.undo_len(), 3);
    assert!(
        history
            .try_undo::<()>(|commands| {
                assert_eq!(commands, [3, 4, 5]);
                Ok(())
            })
            .unwrap()
    );
    assert!(!history.is_dirty());
    assert!(
        history
            .try_redo::<()>(|commands| {
                assert_eq!(commands, [3, 4, 5]);
                Ok(())
            })
            .unwrap()
    );
    assert!(history.is_dirty());
}

#[test]
fn trimming_evicts_old_applied_entries_before_farther_redo_entries() {
    let mut history = EditHistory::new(4);
    for value in 1..=5 {
        history.push(value);
    }
    assert_eq!(history.cursor(), 4);
    for _ in 0..2 {
        assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
    }
    history.mark_saved();
    history.set_capacity(3);
    assert_eq!(history.undo_entry().unwrap().commands(), [3]);
    assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
    assert!(!history.try_undo::<()>(|_| unreachable!()).unwrap());
    history.set_capacity(2);
    for value in 3..=4 {
        assert!(
            history
                .try_redo::<()>(|commands| {
                    assert_eq!(commands, [value]);
                    Ok(())
                })
                .unwrap()
        );
    }
    assert!(!history.try_redo::<()>(|_| unreachable!()).unwrap());
    let revision = history.revision();
    history.set_capacity(0);
    assert_eq!(history.undo_len(), 0);
    assert_eq!(history.redo_len(), 0);
    assert_eq!(history.revision(), revision);
    assert!(history.is_dirty());
}

#[test]
fn rejected_replay_preserves_the_cursor_version_and_revision_in_both_directions() {
    let mut history = EditHistory::new(2);
    history.push_with("Opacity", [(0, 1)], MergeMode::Ends, true);
    history.push_with("Opacity", [(1, 2)], MergeMode::Ends, true);
    history.mark_saved();
    let saved = (history.cursor(), history.version(), history.revision());
    assert_eq!(
        history.try_undo(|commands| {
            assert_eq!(commands, [(0, 1)]);
            Err("undo rejected")
        }),
        Err("undo rejected")
    );
    assert_eq!(
        (history.cursor(), history.version(), history.revision()),
        saved
    );
    assert!(!history.is_dirty());

    assert!(history.try_undo::<()>(|_| Ok(())).unwrap());
    let undone = (history.cursor(), history.version(), history.revision());
    assert_eq!(
        history.try_redo(|commands| {
            assert_eq!(commands, [(1, 2)]);
            Err("redo rejected")
        }),
        Err("redo rejected")
    );
    assert_eq!(
        (history.cursor(), history.version(), history.revision()),
        undone
    );
    assert!(history.is_dirty());
    assert!(history.try_redo::<()>(|_| Ok(())).unwrap());
    assert!(!history.is_dirty());
}

#[test]
fn groups_commit_once_and_abort_preserves_redo() {
    let mut h = EditHistory::new(2);
    assert!(!h.abort_group());
    assert!(!h.end_group());
    h.push(0);
    h.try_undo::<()>(|_| Ok(())).unwrap();
    let version = h.version();
    h.begin_group("aborted");
    h.push(9);
    assert!(h.abort_group());
    h.begin_group("empty");
    h.push_with("", [], MergeMode::All, true);
    assert!(h.end_group());
    assert_eq!(h.redo_entry().unwrap().commands(), [0]);
    assert_eq!(h.version(), version);
    h.begin_group("outer");
    h.push_with("selection", [1], MergeMode::All, false);
    h.begin_group("discard");
    h.push(9);
    assert!(h.abort_group());
    h.begin_group("edit");
    h.push(2);
    h.push(3);
    assert!(h.end_group());
    assert!(!h.try_redo::<()>(|_| unreachable!()).unwrap());
    assert_eq!(h.redo_len(), 1);
    assert_eq!(h.revision(), h.save_revision());
    assert!(h.is_dirty());
    assert!(h.end_group());
    assert_eq!(
        (h.undo_len(), h.redo_len(), h.version()),
        (1, 0, version + 1)
    );
    assert_eq!(h.undo_label(), Some("outer"));
    assert_eq!(h.undo_entry().unwrap().commands(), [1, 2, 3]);
    assert!(h.is_dirty());
    h.try_undo::<()>(|_| Ok(())).unwrap();
    assert!(!h.is_dirty());
}

#[test]
fn clear_preserves_open_edits_and_committed_history() {
    let mut h = EditHistory::default();
    h.push(0);
    assert!(h.try_mark_saved());
    h.begin_group("edit");
    h.push(1);
    assert!(!h.try_clear());
    h.clear();
    assert!(h.is_grouping() && h.is_dirty());
    assert_eq!(h.undo_len(), 1);
    assert!(h.end_group());
    assert_eq!(h.undo_entry().unwrap().commands(), [1]);
    assert!(h.try_clear());
    assert_eq!(h.undo_len(), 0);
    assert!(h.is_dirty());
}

#[test]
fn marking_an_open_group_saved_cannot_clean_the_pre_group_revision() {
    let mut h = EditHistory::default();
    h.push(0);
    h.begin_group("edit");
    h.push(1);
    assert!(!h.try_mark_saved());
    h.mark_saved();
    assert!(h.end_group());
    assert!(h.try_undo::<()>(|_| Ok(())).unwrap());
    assert_eq!((h.saved_version(), h.save_revision()), (0, 0));
    assert!(h.is_dirty());
}

#[test]
fn open_groups_refuse_new_tickets_but_accept_earlier_completions() {
    let mut h = EditHistory::default();
    h.push(0);
    h.begin_group("edit");
    assert_eq!(h.begin_save(), None);
    h.push(1);
    assert_eq!(h.begin_save(), None);
    assert!(h.end_group());
    assert!(!h.has_in_flight_save());
    assert!(h.try_undo::<()>(|_| Ok(())).unwrap());
    assert!(h.is_dirty());

    let ticket = h.begin_save().unwrap();
    h.begin_group("outer");
    h.push(2);
    h.begin_group("inner");
    h.mark_saved();
    assert!(h.complete_save(ticket));
    assert!(h.is_dirty());
    assert!(h.abort_group());
    assert!(h.is_dirty());
    assert!(h.end_group());
    assert!(h.try_undo::<()>(|_| Ok(())).unwrap());
    assert!(!h.is_dirty());
}

#[test]
fn timed_merge_requires_a_nonnegative_delta_within_the_inclusive_limit() {
    for (start, end, limit, entries) in [
        (5, 5, 10, 1),
        (5, 5, 0, 1),
        (5, 6, 0, 2),
        (1_000_000, 0, u64::MAX, 2),
        (5, 15, 10, 1),
        (5, 16, 10, 2),
    ] {
        let mut h = EditHistory::default();
        for t in [start, end] {
            h.push_at(
                HistoryEntry::new("drag", [t], true),
                MergeMode::Ends,
                t,
                Some(limit),
            );
        }
        assert_eq!(h.undo_len(), entries, "{start} -> {end} with {limit}");
    }
}

#[test]
fn continuous_drag_keeps_both_endpoints_without_allocating() {
    let mut h = EditHistory::default();
    h.push_at(
        HistoryEntry::new("drag", [0], true),
        MergeMode::Ends,
        0,
        Some(1),
    );
    let measured = allocation_counter::measure(|| {
        for t in 1..=512 {
            h.push_at(
                HistoryEntry::new("drag", [t], true),
                MergeMode::Ends,
                t,
                Some(1),
            );
        }
    });
    assert_eq!(measured.count_total, 0);
    assert_eq!(h.undo_len(), 1);
    assert_eq!(h.undo_entry().unwrap().commands(), [0]);
    assert!(h.try_undo::<()>(|_| Ok(())).unwrap());
    assert_eq!(h.redo_entry().unwrap().commands(), [512]);
}

#[test]
fn timed_groups_slide_but_never_consume_a_pending_or_completed_save() {
    let mut h = EditHistory::default();
    let push = |h: &mut EditHistory<u64>, t| {
        h.push_at(
            HistoryEntry::new("drag", [t], true),
            MergeMode::All,
            t,
            Some(10),
        )
    };
    for t in [0, 10, 20] {
        push(&mut h, t);
    }
    assert_eq!(h.undo_entry().unwrap().commands(), [0, 10, 20]);
    push(&mut h, 19);
    assert_eq!(h.undo_entry().unwrap().commands(), [19]);
    assert_eq!(h.undo_len(), 2);
    push(&mut h, 30);
    assert_eq!(h.undo_len(), 3);
    h.mark_saved();
    push(&mut h, 31);
    assert_eq!(h.undo_len(), 4);
    let ticket = h.begin_save().unwrap();
    let version = h.version();
    push(&mut h, 32);
    assert!(h.complete_save(ticket));
    assert_eq!(h.saved_version(), version);
    assert!(h.is_dirty());
    h.try_undo::<()>(|_| Ok(())).unwrap();
    assert_eq!(h.revision(), ticket.revision());
    assert!(!h.is_dirty());
}

#[test]
fn overlapping_saves_reject_foreign_failed_superseded_and_duplicate_requests() {
    let mut h = EditHistory::default();
    let mut other = EditHistory::<u8>::default();
    let first = h.begin_save().unwrap();
    let foreign = other.begin_save().unwrap();
    assert!(!h.complete_save(foreign));
    h.push(1);
    let failed = h.begin_save().unwrap();
    assert!(h.fail_save(failed));
    assert!(!h.fail_save(failed));
    assert!(!h.complete_save(failed));
    assert!(h.is_dirty());
    h.try_undo::<()>(|_| Ok(())).unwrap();
    let second = h.begin_save().unwrap();
    assert_eq!(first.revision(), second.revision());
    assert!(first.request_id() < second.request_id());
    assert!(h.complete_save(second));
    assert!(!h.complete_save(first));
    assert!(!h.complete_save(second));
    assert!(!h.has_in_flight_save());
    let old = h.begin_save().unwrap();
    h.push(2);
    let new = h.begin_save().unwrap();
    assert!(h.complete_save(old));
    assert!(h.has_in_flight_save());
    assert!(h.is_dirty());
    assert!(h.complete_save(new));
    assert!(!h.is_dirty());
    let stale = h.begin_save().unwrap();
    h.push(3);
    h.mark_saved();
    assert!(!h.complete_save(stale));
    assert!(!h.is_dirty());
}

#[test]
fn ignoring_is_scoped_even_on_error_or_unwind() {
    let mut h = EditHistory::default();
    let result = h.with_ignoring(|h| {
        h.with_ignoring(|h| h.push(1));
        assert!(h.is_ignoring());
        h.push_at(HistoryEntry::new("", [2], true), MergeMode::All, 1, None);
        Err::<(), _>("rejected")
    });
    assert_eq!(result, Err("rejected"));
    assert!(!h.is_ignoring());
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            h.with_ignoring(|_| panic!("callback"));
        }))
        .is_err()
    );
    assert!(!h.is_ignoring());
    h.push(3);
    assert_eq!(h.undo_len(), 1);
}

#[test]
fn zero_capacity_tracks_only_persistent_changes() {
    fn shared<T: Send + Sync>() {}
    shared::<EditHistory<u8>>();
    shared::<SaveTicket>();
    let mut h = EditHistory::new(1);
    h.push(1);
    h.try_undo::<()>(|_| Ok(())).unwrap();
    assert_eq!(h.redo_len(), 1);
    h.set_capacity(0);
    h.push(2);
    assert_eq!((h.version(), h.revision()), (3, 3));
    assert!(h.is_dirty());
    h.mark_saved();
    h.push_with("", [3], MergeMode::All, false);
    assert_eq!((h.version(), h.revision()), (3, 3));
    assert!(!h.is_dirty());
    assert_eq!((h.undo_len(), h.redo_len()), (0, 0));
}
