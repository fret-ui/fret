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
