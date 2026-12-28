use super::*;

fn store(text: &str, selection: [usize; 2]) -> TextStore {
    let mut store = TextStore::default();
    assert!(store.publish(text, selection).is_some());
    store.enable();
    assert_eq!(store.pop_event(), Some(Win32ImeEvent::Enabled));
    store
}

fn write_lock(store: &mut TextStore) {
    assert_eq!(
        store.request_lock(LockAccess::ReadWrite, true, false),
        LockRequest::Granted
    );
}

#[test]
fn ime_lock_defers_reentrant_and_busy_requests_and_preserves_write_access() {
    let mut store = store("abc", [1, 1]);
    assert_eq!(store.text(), Err(StoreError::NoLock));
    assert_eq!(
        store.request_lock(LockAccess::Read, true, false),
        LockRequest::Granted
    );
    assert_eq!(store.set_selection([0, 0]), Err(StoreError::NoLock));
    assert_eq!(
        store.request_lock(LockAccess::ReadWrite, true, false),
        LockRequest::SynchronousDenied
    );
    assert_eq!(
        store.request_lock(LockAccess::ReadWrite, false, false),
        LockRequest::Deferred
    );
    assert_eq!(
        store.request_lock(LockAccess::Read, false, false),
        LockRequest::Deferred
    );
    assert_eq!(store.take_deferred_lock(false), None);
    store.finish_lock();
    assert_eq!(
        store.request_lock(LockAccess::Read, true, true),
        LockRequest::SynchronousDenied
    );
    assert_eq!(store.take_deferred_lock(true), None);
    assert_eq!(store.take_deferred_lock(false), Some(LockAccess::ReadWrite));
    assert_eq!(store.set_selection([2, 0]), Ok(()));
    store.finish_lock();
    assert_eq!(store.pop_event(), Some(Win32ImeEvent::SetSelection([2, 0])));
    assert_eq!(
        store.request_lock(LockAccess::Read, false, true),
        LockRequest::Deferred
    );
    store.disable();
    assert_eq!(store.take_deferred_lock(false), None);
    assert_eq!(
        store.request_lock(LockAccess::Read, false, false),
        LockRequest::Inactive
    );
}

#[test]
fn ime_utf16_rejects_split_surrogates_and_invalid_replacements() {
    let mut store = store("A😀B", [3, 1]);
    write_lock(&mut store);
    assert_eq!(store.text().unwrap(), &[0x41, 0xd83d, 0xde00, 0x42]);
    assert_eq!(store.selection(), Ok([3, 1]));
    assert_eq!(
        store.set_selection([2, 2]),
        Err(StoreError::InvalidPosition)
    );
    assert_eq!(store.replace(2..3, &[]), Err(StoreError::InvalidPosition));
    assert_eq!(store.replace(1..3, &[0xd83d]), Err(StoreError::InvalidText));
    assert_eq!(
        store.replace(1..3, &[0x4e2d]),
        Ok(TextChange {
            start: 1,
            old_end: 3,
            new_end: 2
        })
    );
    assert_eq!(store.selection(), Ok([2, 2]));
    store.finish_lock();
    assert_eq!(
        store.pop_event(),
        Some(Win32ImeEvent::ReplaceRange {
            range: 1..3,
            text: "中".into(),
            selection: [2, 2],
        })
    );
    assert_eq!(
        store.publish("A中B", [2, 2]),
        Some(SnapshotChanges::default())
    );
}

#[test]
fn ime_surrounding_publication_reports_minimal_scalar_aligned_changes() {
    let mut store = store("a😀\nz", [4, 0]);
    assert!(store.publish("a😁\nz", [2, 0]).is_none());
    assert_eq!(
        store.publish("a😁\nz", [4, 0]),
        Some(SnapshotChanges {
            text: Some(TextChange {
                start: 1,
                old_end: 3,
                new_end: 3
            }),
            selection: false,
        })
    );
    assert_eq!(
        store.publish("a😁\nz", [3, 3]),
        Some(SnapshotChanges {
            text: None,
            selection: true
        })
    );
}

#[test]
fn ime_composition_admits_an_insert_before_start_and_commits_once() {
    let mut store = store("A😀B", [3, 1]);
    write_lock(&mut store);
    store.replace(1..3, &[0x4f60]).unwrap();
    assert!(store.start_composition(1..2));
    assert!(store.pop_event().is_none());
    store.finish_lock();
    assert_eq!(
        store.pop_event(),
        Some(Win32ImeEvent::Preedit {
            text: "你".into(),
            clauses: vec![(0..1, PreeditClauseStyle::Raw)],
            selection_utf8: Some((3, 3)),
            replacement_utf16: Some(1..3),
        })
    );
    write_lock(&mut store);
    store.replace(1..2, &[0x4f60, 0x597d]).unwrap();
    store.update_composition(1..3);
    store.set_selection([2, 2]).unwrap();
    store.finish_lock();
    assert_eq!(
        store.pop_event(),
        Some(Win32ImeEvent::Preedit {
            text: "你好".into(),
            clauses: vec![(0..2, PreeditClauseStyle::Raw)],
            selection_utf8: Some((3, 3)),
            replacement_utf16: Some(1..3),
        })
    );
    assert!(store.publish("A你B", [2, 2]).is_none());
    write_lock(&mut store);
    store.set_selection([3, 3]).unwrap();
    store.end_composition();
    store.finish_lock();
    assert_eq!(
        store.pop_event(),
        Some(Win32ImeEvent::Commit("你好".into()))
    );
    assert!(store.pop_event().is_none());
    assert_eq!(
        store.publish("A你好B", [3, 3]),
        Some(SnapshotChanges::default())
    );
}

#[test]
fn ime_composition_cancel_restores_the_original_surrounding_document() {
    let mut store = store("a", [1, 1]);
    write_lock(&mut store);
    assert!(store.start_composition(1..1));
    store.replace(1..1, &[0x4e2d]).unwrap();
    store.finish_lock();
    assert!(matches!(
        store.pop_event(),
        Some(Win32ImeEvent::Preedit { .. })
    ));
    write_lock(&mut store);
    store.replace(1..2, &[]).unwrap();
    store.end_composition();
    store.finish_lock();
    assert_eq!(store.pop_event(), Some(Win32ImeEvent::Cancel));
    assert!(store.pop_event().is_none());
    assert_eq!(store.publish("a", [1, 1]), Some(SnapshotChanges::default()));
}

#[test]
fn ime_disjoint_writes_in_one_grant_settle_as_one_range() {
    let mut store = store("abcdef", [0, 0]);
    write_lock(&mut store);
    store.replace(4..5, &[0x51, 0x52]).unwrap();
    store.replace(1..2, &[]).unwrap();
    store.finish_lock();
    assert_eq!(
        store.pop_event(),
        Some(Win32ImeEvent::ReplaceRange {
            range: 1..5,
            text: "cdQR".into(),
            selection: [1, 1],
        })
    );
    assert!(store.pop_event().is_none());
}

#[test]
fn ime_layout_is_requested_once_while_pending_and_invalidated_on_edits() {
    let mut store = store("a", [0, 0]);
    let area = PhysicalRect {
        left: -10,
        top: 100,
        right: -9,
        bottom: 120,
    };
    write_lock(&mut store);
    assert_eq!(store.text_area(0..0), Ok(None));
    assert_eq!(store.text_area(1..1), Ok(None));
    assert_eq!(store.pop_event(), Some(Win32ImeEvent::RequestLayout));
    assert!(store.pop_event().is_none());
    assert!(store.set_area(Some(area)));
    assert_eq!(store.text_area(0..0), Ok(Some(area)));
    assert_eq!(store.text_area(0..1), Ok(None));
    assert_eq!(store.pop_event(), Some(Win32ImeEvent::RequestLayout));
    assert!(store.measure_layout(|query| {
        (query == LayoutQuery::Range([0, 1])).then_some(Measurement::Bounds(area, true))
    }));
    assert_eq!(store.text_area(0..1), Ok(Some(area)));
    assert_eq!(store.text_extent(0..1), Ok(Some((area, true))));
    assert_eq!(store.set_selection([1, 1]), Ok(()));
    assert_eq!(store.text_area(1..1), Ok(None));
    assert_eq!(store.pop_event(), Some(Win32ImeEvent::RequestLayout));
    assert_eq!(store.text_area(0..2), Err(StoreError::InvalidPosition));
    store.finish_lock();
}

#[test]
fn ime_eaten_key_only_tags_its_own_terminal_event() {
    let mut store = store("a", [1, 1]);
    store.events.push_back((store.stamp, Win32ImeEvent::Cancel));
    let first = store.event_count();
    store.mark_consumed_key(first);
    store
        .events
        .push_back((store.stamp, Win32ImeEvent::Commit("b".into())));
    store.mark_consumed_key(first);
    assert_eq!(store.pop_event(), Some(Win32ImeEvent::Cancel));
    assert_eq!(
        store.pop_event(),
        Some(Win32ImeEvent::ConsumedKey(Box::new(Win32ImeEvent::Commit(
            "b".into()
        ))))
    );
}

#[test]
fn stamped_preedit_and_imm_attributes_preserve_surrogate_boundaries() {
    use PreeditClauseStyle::*;
    let text = "a😀xy";
    let clauses = attribute_clauses(text, &[0, 2, 1, 3, 4]);
    assert_eq!(
        clauses,
        vec![
            (0..1, Raw),
            (1..3, Converted),
            (3..4, TargetSelected),
            (4..5, Error)
        ]
    );
    let mut state = store("", [0, 0]);
    state.set_stamp([1, 2, 3, 4]);
    write_lock(&mut state);
    state
        .replace(0..0, &text.encode_utf16().collect::<Vec<_>>())
        .unwrap();
    assert!(state.start_composition(0..5));
    assert_eq!(
        state.set_clauses(vec![(1..2, Raw)]),
        Err(StoreError::InvalidPosition)
    );
    state.set_clauses(clauses.clone()).unwrap();
    state.set_stamp([8; 4]);
    state.finish_lock();
    state.set_stamp([9; 4]);
    assert!(
        matches!(state.pop_stamped(),Some(([1,2,3,4],Win32ImeEvent::Preedit{clauses:actual,..})) if actual==clauses)
    );
}
#[test]
fn protected_session_forgets_text_layout_locks_and_pending_edits() {
    let mut state = store("value", [2, 2]);
    write_lock(&mut state);
    state.set_selection([1, 1]).unwrap();
    state.finish_lock();
    state.protect([9; 4]);
    assert!(state.text().is_err());
    assert!(state.text_extent(0..0).is_err());
    assert_eq!(
        state.request_lock(LockAccess::Read, true, false),
        LockRequest::Inactive
    );
    assert!(state.publish("leak", [0, 0]).is_none());
    assert_eq!(state.pop_event(), Some(Win32ImeEvent::Enabled));
    assert!(state.protected_input(Win32ImeEvent::Commit("secret".into())));
    assert!(!format!("{state:?}").contains("secret"));
    assert_eq!(
        state.pop_stamped(),
        Some(([9; 4], Win32ImeEvent::Commit("secret".into())))
    );
}

#[test]
fn empty_preedit_requires_a_ranged_commit_at_the_original_span() {
    let mut s = store("abc", [3, 3]);
    write_lock(&mut s);
    assert!(s.start_composition(0..1));
    s.replace(0..1, &[120]).unwrap();
    s.finish_lock();
    assert!(s.pending_projection());
    assert!(matches!(s.pop_event(), Some(Win32ImeEvent::Preedit{text,..}) if text=="x"));
    assert!(!s.pending_projection());
    write_lock(&mut s);
    s.replace(0..1, &[]).unwrap();
    s.finish_lock();
    assert!(matches!(s.pop_event(), Some(Win32ImeEvent::Preedit{text,..}) if text.is_empty()));
    write_lock(&mut s);
    assert!(s.pending_projection());
    s.replace(0..0, &[90]).unwrap();
    s.end_composition();
    s.finish_lock();
    assert_eq!(
        s.pop_event(),
        Some(Win32ImeEvent::ReplaceRange {
            range: 0..1,
            text: "Z".into(),
            selection: [1, 1]
        })
    );
    assert!(!s.pending_projection());
    assert_eq!(String::from_utf16(&s.committed).unwrap(), "Zbc");
}

#[test]
fn clauses_start_at_the_emitted_change_and_keep_selection_direction() {
    let mut s = store("abc", [3, 3]);
    write_lock(&mut s);
    s.replace(0..1, &[88]).unwrap();
    assert!(s.start_composition(1..3));
    s.set_clauses(vec![(0..2, PreeditClauseStyle::Converted)])
        .unwrap();
    s.set_selection([3, 1]).unwrap();
    s.finish_lock();
    assert_eq!(
        s.pop_event(),
        Some(Win32ImeEvent::Preedit {
            text: "Xbc".into(),
            selection_utf8: Some((3, 1)),
            replacement_utf16: Some(0..3),
            clauses: vec![(1..3, PreeditClauseStyle::Converted)]
        })
    );
}

#[test]
fn sliding_acp_windows_rebase_composition_and_committed_text_together() {
    for at in [0, 8192, 16384] {
        let draft = "a".repeat(16384);
        let mut s = store(&draft, [at; 2]);
        write_lock(&mut s);
        assert!(s.start_composition(at..at));
        s.replace(at..at, &[110, 105]).unwrap();
        s.finish_lock();
        assert!(matches!(s.pop_event(), Some(Win32ImeEvent::Preedit { .. })));
        let start = at - at / 8192;
        let post = format!("{}ni{}", "a".repeat(start), "a".repeat(16382 - start));
        s.reconcile(&post, [start + 2; 2], Some(start..start + 2))
            .unwrap();
        write_lock(&mut s);
        assert_eq!(s.text().unwrap(), post.encode_utf16().collect::<Vec<_>>());
        s.replace(start..start + 2, &[0x4f60]).unwrap();
        s.end_composition();
        s.finish_lock();
        assert_eq!(s.pop_event(), Some(Win32ImeEvent::Commit("你".into())));
        assert_eq!(s.committed[start], 0x4f60);
        assert_eq!(s.committed.len(), 16383);
    }
}
