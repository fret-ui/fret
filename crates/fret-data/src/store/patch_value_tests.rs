use super::*;
use ValueStep::{Field, Index};

fn row(id: i64, score: i64) -> UiValue {
    UiValue::from(BTreeMap::from([
        ("id".into(), I64(id)),
        ("score".into(), I64(score)),
    ]))
}

#[test]
fn inherited_patches_isolate_readers_and_rollback_restores_the_subscription() {
    let publisher = SharedReadStore::new();
    assert!(publisher.set("rows", UiValue::from(vec![row(1, 10)])));
    let mut left = DataStore::with_fallback(&publisher);
    let mut right = DataStore::with_fallback(&publisher);
    let path = left.path("rows");
    let other = right.path("rows");
    let score = left
        .project_row(path, "id", &ValueKey::I64(1), 0, "score")
        .unwrap();
    let revision = left.value_revision();
    let mut batch = left.begin_publication().unwrap();
    batch
        .prepare_mount(MountToken::default(), |store| {
            assert!(store.update_in_place(path, &[Index(0), Field("score")], I64(50)));
            assert_eq!(store.get(score), Some(&I64(50)));
            Ok(())
        })
        .unwrap();
    batch.reject_publication(&mut UiTree::new());
    drop(batch);
    assert_eq!(left.value_revision(), revision);
    assert_eq!(left.get(score), Some(&I64(10)));
    assert!(!left.has_local_value(path));
    assert!(left.update_in_place(path, &[Index(0), Field("score")], I64(60)));
    assert!(left.has_local_value(path));
    assert_eq!(right.get(other), Some(&UiValue::from(vec![row(1, 10)])));
    assert!(publisher.set("rows", UiValue::from(vec![row(1, 70)])));
    assert_eq!(left.sync_fallback(), 0);
    assert_eq!(right.sync_fallback(), 1);
    assert_eq!(left.get(score), Some(&I64(60)));
    assert!(left.unset(path));
    assert_eq!(left.get(path), right.get(other));
    assert!(!left.set_list_item(path, 0, row(1, 70)));
    assert!(left.has_local_value(path));
}

#[test]
fn equal_nested_write_immediately_shadows_fallback_waker_and_respects_transactions() {
    use std::sync::atomic::AtomicUsize;

    let publisher = SharedReadStore::new();
    assert!(publisher.set("rows", UiValue::from(vec![row(1, 10)])));
    let mut store = DataStore::with_fallback(&publisher);
    let rows = store.path("rows");
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&wakes);
    store.set_fallback_waker(move || {
        count.fetch_add(1, Ordering::Relaxed);
    });

    // Equal write via set_list_item claims locally without bumping revision and immediately
    // shadows the fallback inbox so the next shared publish does not fire a spurious wake.
    assert!(!store.set_list_item(rows, 0, row(1, 10)));
    assert!(store.has_local_value(rows));
    assert!(publisher.set("rows", UiValue::from(vec![row(1, 20)])));
    assert_eq!(wakes.load(Ordering::Relaxed), 0);
    assert!(!store.has_pending_fallback());

    // Unset rejoins the publisher.
    assert!(store.unset(rows));
    assert_eq!(store.get(rows), Some(&UiValue::from(vec![row(1, 20)])));

    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert_eq!(store.sync_fallback(), 0);

    // Equal write inside a rolled-back transaction must NOT shadow the fallback inbox.
    let mut batch = store.begin_publication().unwrap();
    batch
        .prepare_mount(MountToken::default(), |store| {
            assert!(!store.update_in_place(rows, &[Index(0), Field("score")], I64(20)));
            Ok(())
        })
        .unwrap();
    batch.reject_publication(&mut UiTree::new());
    drop(batch);
    assert!(!store.has_local_value(rows));
    assert!(publisher.set("rows", UiValue::from(vec![row(1, 30)])));
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    assert_eq!(store.sync_fallback(), 1);
    assert_eq!(store.get(rows), Some(&UiValue::from(vec![row(1, 30)])));

    // Equal write inside a committed transaction DOES shadow the fallback inbox after commit.
    let mut tree = UiTree::new();
    let mut batch = store.begin_publication().unwrap();
    batch
        .prepare_mount(MountToken::default(), |store| {
            assert!(!store.update_in_place(rows, &[Index(0), Field("score")], I64(30)));
            Ok(())
        })
        .unwrap();
    batch.commit_publication_inputs();
    batch.finish_publication(&mut tree);
    drop(batch);
    assert!(store.has_local_value(rows));
    assert!(publisher.set("rows", UiValue::from(vec![row(1, 40)])));
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    assert!(!store.has_pending_fallback());
}
