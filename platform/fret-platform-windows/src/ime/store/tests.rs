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
    store.events.push_back(Win32ImeEvent::Cancel);
    let first = store.event_count();
    store.mark_consumed_key(first);
    store.events.push_back(Win32ImeEvent::Commit("b".into()));
    store.mark_consumed_key(first);
    assert_eq!(store.pop_event(), Some(Win32ImeEvent::Cancel));
    assert_eq!(
        store.pop_event(),
        Some(Win32ImeEvent::ConsumedKey(Box::new(Win32ImeEvent::Commit(
            "b".into()
        ))))
    );
}
