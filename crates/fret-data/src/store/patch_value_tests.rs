use super::*;
use ValueStep::{Field, Index};

fn row(id: i64, score: i64) -> UiValue {
    UiValue::from(BTreeMap::from([
        ("id".into(), I64(id)),
        ("score".into(), I64(score)),
    ]))
}

#[test]
fn patch_is_atomic_and_silent_for_invalid_or_unchanged_leaves() {
    let mut store = DataStore::new();
    let path = store.path("record");
    assert!(store.set(path, row(1, 10)));
    assert!(store.set_object_field(path, "score", I64(20)));
    let revision = (store.value_revision(), store.revision(path));
    assert!(!store.set_object_field(path, "score", I64(20)));
    assert!(!store.set_object_field(path, "absent", I64(2)));
    assert!(!store.set_list_item(path, 0, I64(3)));
    assert!(!store.set_object_field(path, "score", UiValue::from(vec![UiValue::F64(f64::NAN)])));
    assert_eq!(store.get(path), Some(&row(1, 20)));
    assert_eq!(revision, (store.value_revision(), store.revision(path)));
    assert!(store.set_privacy(path, PathPrivacy::Secret));
    assert!(store.set_object_field(path, "score", I64(30)));
    assert_eq!(store.public_value(path), None);
    assert_eq!(store.get(path), Some(&row(1, 30)));
}

#[test]
fn list_patch_propagates_changed_fields_and_reindexes_only_on_key_changes() {
    let mut store = DataStore::new();
    let path = store.path("rows");
    assert!(store.set(path, UiValue::from(vec![row(1, 10), row(2, 20)])));
    let [score, sibling] = [0, 1].map(|index| {
        store
            .project_row(path, "id", &ValueKey::I64(index as i64 + 1), index, "score")
            .unwrap()
    });
    let key = store
        .project_row(path, "id", &ValueKey::I64(1), 0, "id")
        .unwrap();
    let revision = store.value_revision();
    assert!(!store.set_list_item(path, 0, row(1, 10)));
    assert!(!store.set_list_item(path, 2, row(3, 30)));
    assert!(!store.update_in_place(
        path,
        &[Index(0), Field("score")],
        UiValue::F64(f64::INFINITY)
    ));
    assert_eq!(store.value_revision(), revision);
    assert!(store.update_in_place(path, &[Index(0), Field("score")], I64(11)));
    assert_eq!(store.get(score), Some(&I64(11)));
    assert_eq!(store.revision(sibling), Some(0));
    assert_eq!(store.revision(key), Some(0));
    assert_eq!(store.value_revision(), revision + 2);
    assert!(store.set_list_item(path, 0, row(2, 12)));
    assert_eq!(store.get(score), Some(&Null));
    assert_eq!(store.get(sibling), Some(&Null));
    assert!(store.set_list_item(path, 1, row(1, 13)));
    assert_eq!(store.get(score), Some(&I64(13)));
    assert_eq!(store.get(sibling), Some(&I64(12)));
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
fn scalar_patches_allocate_nothing_in_wide_owned_containers() {
    let mut store = DataStore::new();
    let record = store.path("record");
    let list = store.path("list");
    let rows = store.path("rows");
    let fields: BTreeMap<SmolStr, UiValue> = (0..4096)
        .map(|index| (index.to_string().into(), I64(0)))
        .collect();
    assert!(store.set(record, fields.into()));
    assert!(store.set(list, UiValue::from(vec![I64(0); 4096])));
    assert!(store.set(
        rows,
        UiValue::from((0..4096).map(|id| row(id, 0)).collect::<Vec<_>>())
    ));
    let score = store
        .project_row(rows, "id", &ValueKey::I64(4095), 4095, "score")
        .unwrap();
    let allocations = allocation_counter::measure(|| {
        for value in 1..=64 {
            assert!(store.set_object_field(record, "4095", I64(value)));
            assert!(store.set_list_item(list, 4095, I64(value)));
            assert!(store.update_in_place(rows, &[Index(4095), Field("score")], I64(value)));
        }
    });
    assert_eq!(allocations.bytes_total, 0);
    assert_eq!(store.get(score), Some(&I64(64)));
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
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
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
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert!(!store.has_pending_fallback());
}

#[test]
fn public_write_cursor_is_incremental_zero_alloc_and_redacts_secrets() {
    let publisher = SharedReadStore::new();
    let mut store = DataStore::with_fallback(&publisher);
    let mut paths = Vec::with_capacity(512);
    for index in 0..512 {
        paths.push(store.path(&format!("field_{index}")));
    }
    let shared_key = store.path("shared_key");
    let secret_key = store.path("secret_key");
    let mut cursor = store.public_write_cursor();

    // Steady-state single scalar writes observe O(1) changed paths with zero allocations.
    assert!(store.set(paths[500], I64(1)));
    let mut observed = SmallVec::<[PublicWrite; 4]>::new();
    store.visit_public_writes(&mut cursor, |event| observed.push(event));
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[0].path, paths[500]);
    assert_eq!(observed[0].kind, PublicWriteKind::Store);

    let allocations = allocation_counter::measure(|| {
        for value in 2..=64 {
            assert!(store.set(paths[500], I64(value)));
            let mut seen = 0usize;
            let mut last = None;
            store.visit_public_writes(&mut cursor, |event| {
                seen += 1;
                last = Some(event);
            });
            assert_eq!(seen, 1);
            assert_eq!(last.map(|e| e.path), Some(paths[500]));
        }
    });
    assert_eq!(allocations.count_total, 0);

    // Making an earlier path Secret after writing hides it and never misattributes later paths.
    assert!(store.set(secret_key, Str("token".into())));
    assert!(store.set_privacy(secret_key, PathPrivacy::Secret));
    let mut after_secret = Vec::new();
    store.visit_public_writes(&mut cursor, |event| after_secret.push(event));
    assert!(
        after_secret.is_empty(),
        "secret key leaked: {after_secret:?}"
    );

    // SharedFallback tag survives a >32 local-write burst.
    assert!(publisher.set("shared_key", I64(77)));
    assert_eq!(store.sync_fallback(), 1);
    for (index, &path) in paths.iter().enumerate().take(48) {
        assert!(store.set(path, I64(index as i64 + 100)));
    }
    let mut fallback_keys = Vec::new();
    store.visit_public_writes(&mut cursor, |event| {
        if event.kind == PublicWriteKind::SharedFallback {
            fallback_keys.push(event.path);
        }
    });
    assert_eq!(fallback_keys, vec![shared_key]);
}

#[test]
fn has_pending_sync_detects_localizer_and_computed_on_null() {
    use crate::i18n::{L10nRequest, Localizer};
    use std::sync::atomic::AtomicU64;

    struct DynamicLocalizer {
        rev: Arc<AtomicU64>,
    }

    impl Localizer for DynamicLocalizer {
        fn revision(&self) -> u64 {
            self.rev.load(Ordering::Relaxed)
        }
        fn locale(&self) -> &str {
            "en-US"
        }
        fn direction(&self) -> Direction {
            Direction::Ltr
        }
        fn format(&self, req: &L10nRequest<'_>, out: &mut String) -> bool {
            out.push_str(req.key);
            true
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    assert!(!store.has_pending_sync(&tree));

    // Installing a localizer queues sync work until flush.
    let rev = Arc::new(AtomicU64::new(1));
    store.set_localizer(Some(Box::new(DynamicLocalizer {
        rev: Arc::clone(&rev),
    })));
    assert!(store.has_pending_sync(&tree));
    store.flush(&mut tree);
    assert!(!store.has_pending_sync(&tree));

    // Bumping the installed localizer's revision queues sync work again.
    rev.store(2, Ordering::Relaxed);
    assert!(store.has_pending_sync(&tree));
    store.flush(&mut tree);
    assert!(!store.has_pending_sync(&tree));

    // replace_computed on a Null path with Direct expr queues derived work even when value_revision
    // does not change.
    let source = store.path("source");
    let derived = store.path("derived");
    assert!(store.set(source, I64(42)));
    store.flush(&mut tree);
    assert!(!store.has_pending_sync(&tree));
    let before_rev = store.value_revision();
    store
        .replace_computed([(derived, Some(Expr::Direct(source)))])
        .unwrap();
    assert_eq!(store.value_revision(), before_rev);
    assert!(store.has_pending_sync(&tree));
    store.flush(&mut tree);
    assert!(!store.has_pending_sync(&tree));
    assert_eq!(store.get(derived), Some(&I64(42)));
}
