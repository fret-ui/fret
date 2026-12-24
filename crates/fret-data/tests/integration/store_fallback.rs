use fret_data::{
    DataStore, SharedReadStore, UiValue,
    UiValue::{I64, Null},
    ValueKey,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering},
};

#[test]
fn mixed_publications_wake_once_and_unset_rejoins_the_publisher() {
    use std::sync::atomic::AtomicUsize;
    let publisher = SharedReadStore::new();
    assert!(publisher.set("a", I64(1)));
    let mut store = DataStore::with_fallback(&publisher);
    let a = store.path("a");
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = wakes.clone();
    store.set_fallback_waker(move || {
        count.fetch_add(1, Ordering::Relaxed);
    });
    let b = store.path("b");
    assert!(store.set(a, Null));
    assert!(publisher.set("a", I64(2)));
    assert_eq!(wakes.load(Ordering::Relaxed), 0);
    assert!(publisher.set("b", I64(3)));
    assert!(publisher.set("b", I64(4)));
    assert!(publisher.remove("a"));
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert_eq!(store.sync_fallback(), 1);
    assert_eq!(store.get(b), Some(&I64(4)));
    assert!(!store.set(b, I64(4)));
    assert_eq!(store.sync_fallback(), 0);
    assert!(publisher.set("b", I64(5)));
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert!(store.unset(b));
    assert_eq!(store.get(b), Some(&I64(5)));
    assert!(publisher.set("b", I64(6)));
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    assert_eq!(store.sync_fallback(), 1);
}

#[test]
fn scalar_fanout_reuses_snapshots_and_dirty_storage() {
    let publisher = SharedReadStore::new();
    let mut panes = [(); 2].map(|_| {
        let mut store = DataStore::with_fallback(&publisher);
        let key = store.key::<i64>("selection");
        (store, key)
    });
    let mut update = |i: i64| {
        for n in 0..16 {
            assert!(publisher.set("selection", I64(16 * i + n)));
        }
        for (store, key) in &mut panes {
            assert_eq!(store.sync_fallback(), 1);
            assert_eq!(store.get_typed(*key), Some(16 * i + 15));
        }
    };
    for i in 0..4 {
        update(i);
    }
    let allocations = allocation_counter::measure(|| {
        for i in 4..100 {
            update(i);
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn wide_publications_and_row_projections_reuse_work_storage() {
    let publisher = SharedReadStore::new();
    let mut store = DataStore::with_fallback(&publisher);
    let list = store.path("rows");
    let values = [1, 2].map(|v| {
        let mut fields = BTreeMap::from([("id".into(), I64(1))]);
        for i in 0..256 {
            fields.insert(format!("field{i}").into(), I64(v));
        }
        let mut rows = vec![Null; 256];
        rows.push(UiValue::from(fields));
        UiValue::from(rows)
    });
    assert!(publisher.set("rows", values[0].clone()));
    assert_eq!(store.sync_fallback(), 1);
    let paths: Vec<_> = (0..32)
        .map(|i| {
            store
                .project_row(list, "id", &ValueKey::I64(1), 256, &format!("field{i}"))
                .unwrap()
        })
        .collect();
    let mut update = || {
        for i in [1, 0] {
            assert!(publisher.set("rows", values[i].clone()));
            assert_eq!(store.sync_fallback(), 1);
            for &path in &paths {
                assert_eq!(store.get(path), Some(&I64(i as i64 + 1)));
            }
        }
    };
    update();
    update();
    assert_eq!(
        allocation_counter::measure(|| {
            for _ in 0..10 {
                update();
            }
        })
        .count_total,
        0
    );
}
