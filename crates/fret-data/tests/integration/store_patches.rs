use ValueStep::{Field, Index};
use fret_core::{UiTree, layout::Direction};
use fret_data::{
    DataStore, PathPrivacy, PublicWrite, PublicWriteKind, SharedReadStore, UiValue,
    UiValue::{I64, Null, Str},
    ValueKey, ValueStep,
    expr::CompiledExpr as Expr,
};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering},
};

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
            assert!(store.update_in_place(rows, &[Index(4095), Field("score")], I64(-value)));
            assert!(store.set(score, I64(value)));
        }
    });
    assert_eq!(allocations.bytes_total, 0);
    assert_eq!(store.get(score), Some(&I64(64)));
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
    use fret_data::i18n::{L10nRequest, Localizer};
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

#[test]
fn float_and_color_columns_preserve_signed_zero_and_reject_nan() {
    let mut store = DataStore::new();
    let number = store.key::<f64>("number");
    let color = store.key::<fret_render::Color>("color");
    let tint = |red| fret_render::Color::from_linear(red, 0.0, 0.0, 1.0);
    for (zero, changed, revision) in [
        (0.0_f64, true, 1),
        (-0.0, true, 2),
        (-0.0, false, 2),
        (0.0, true, 3),
        (0.0, false, 3),
    ] {
        assert_eq!(store.set_typed(number, zero), changed);
        assert_eq!(store.set_typed(color, tint(zero as f32)), changed);
        assert_eq!(store.revision(number.id()), Some(revision));
        assert_eq!(store.revision(color.id()), Some(revision));
        assert_eq!(store.get_typed(number).unwrap().to_bits(), zero.to_bits());
        assert_eq!(
            store.get_typed(color).unwrap().to_array()[0].to_bits(),
            (zero as f32).to_bits()
        );
    }
    for _ in 0..2 {
        assert!(!store.set_typed(number, f64::NAN));
        assert!(!store.set_typed(color, tint(f32::NAN)));
        assert_eq!(store.revision(number.id()), Some(3));
        assert_eq!(store.revision(color.id()), Some(3));
    }
}

#[cfg(feature = "source")]
#[test]
fn projected_row_rejects_invalid_extern_edits_without_publishing() {
    use fret_data::{parse_blueprint, patch::mount_blueprint};
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    assert!(store.set(rows, UiValue::from(vec![row(1, 10)])));
    let source = parse_blueprint(
        r#"@fret(1)
struct Row { id: Int; score: Int }
extern rows: List<Row>
export component Main() { for item in rows key item.id { text(f"{item.score}") } }"#,
    )
    .unwrap();
    let _mount = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let score = store
        .project_row(rows, "id", &ValueKey::I64(1), 0, "score")
        .unwrap();
    let before = (
        store.value_revision(),
        store.revision(rows),
        store.revision(score),
    );
    assert!(store.try_set(score, "invalid".into()).is_err());
    assert!(!store.try_set(score, I64(10)).unwrap());
    assert_eq!(store.get(score), Some(&I64(10)));
    assert_eq!(store.get(rows), Some(&UiValue::from(vec![row(1, 10)])));
    assert_eq!(
        before,
        (
            store.value_revision(),
            store.revision(rows),
            store.revision(score)
        )
    );
    assert!(store.set(score, I64(11)));
    assert_eq!(store.get(rows), Some(&UiValue::from(vec![row(1, 11)])));
}

#[test]
fn nested_projected_edits_detach_only_the_modified_branch() {
    let mut store = DataStore::new();
    let root = store.path("groups");
    let group = UiValue::from(BTreeMap::from([
        ("id".into(), I64(1)),
        ("items".into(), UiValue::from(vec![row(2, 10), row(3, 30)])),
    ]));
    let original = UiValue::from(vec![group]);
    assert!(store.set(root, original.clone()));
    let items = store
        .project_row(root, "id", &ValueKey::I64(1), 0, "items")
        .unwrap();
    let score = store
        .project_row(items, "id", &ValueKey::I64(2), 0, "score")
        .unwrap();
    let sibling = store
        .project_row(items, "id", &ValueKey::I64(3), 1, "score")
        .unwrap();
    let before = store.revision(root);
    assert!(!store.set(score, I64(10)));
    assert!(!store.set(score, UiValue::F64(f64::NAN)));
    assert_eq!(store.revision(root), before);
    assert!(store.set(score, I64(20)));
    assert_eq!(store.get(score), Some(&I64(20)));
    assert_eq!(store.revision(sibling), Some(0));
    let old = original.as_list().unwrap()[0].as_object().unwrap()["items"]
        .as_list()
        .unwrap();
    let new = store.get(items).unwrap().as_list().unwrap();
    assert_eq!(old[0], row(2, 10));
    assert_eq!(new[0], row(2, 20));
    let (UiValue::Object(a), UiValue::Object(b)) = (&old[1], &new[1]) else {
        panic!("expected records")
    };
    assert!(Arc::ptr_eq(a, b));
}

#[test]
fn keyed_deltas_keep_host_and_store_in_step_without_cloning_unchanged_rows() {
    use fret_data::{ListDelta::*, ListDeltaError::*, ValueKey};
    let mut store = DataStore::new();
    let path = store.path("rows");
    let encode = |(id, value): (i64, i64)| {
        Some(UiValue::from(std::collections::BTreeMap::from([
            ("id".into(), UiValue::I64(id)),
            ("value".into(), UiValue::I64(value)),
        ])))
    };
    let key = |row: &UiValue| match row.as_object()?.get("id")? {
        UiValue::I64(key) => Some(*key),
        _ => None,
    };
    let mut items = vec![];
    let mut projection = None;
    for (delta, expected) in [
        (Reset(vec![(1, 10), (2, 20)]), Ok(true)),
        (
            Update {
                key: 1,
                item: (1, 11),
            },
            Ok(true),
        ),
        (
            Update {
                key: 1,
                item: (1, 11),
            },
            Ok(false),
        ),
        (
            Move {
                key: 1,
                to_index: 1,
            },
            Ok(true),
        ),
        (
            Move {
                key: 1,
                to_index: 0,
            },
            Ok(true),
        ),
        (
            Move {
                key: 1,
                to_index: 0,
            },
            Ok(false),
        ),
        (
            Insert {
                index: 1,
                item: (3, 30),
            },
            Ok(true),
        ),
        (
            Insert {
                index: 0,
                item: (3, 0),
            },
            Err(DuplicateKey),
        ),
        (
            Update {
                key: 1,
                item: (2, 0),
            },
            Err(InvalidKey),
        ),
        (
            Move {
                key: 2,
                to_index: 3,
            },
            Err(IndexOutOfBounds),
        ),
        (Remove { key: 9 }, Err(MissingKey)),
        (Reset(vec![(4, 1), (4, 2)]), Err(DuplicateKey)),
        (Remove { key: 3 }, Ok(true)),
        (Clear, Ok(true)),
        (Clear, Ok(false)),
    ] {
        let revision = store.revision(path).unwrap();
        let stable = matches!(delta, Update { .. } | Move { .. });
        let storage =
            |store: &DataStore| store.get(path).unwrap().as_list().map(<[UiValue]>::as_ptr);
        let before = storage(&store);
        let encoded = delta.clone().try_map(encode).unwrap();
        assert_eq!(delta.apply_to_vec(&mut items, |row| row.0), expected);
        assert_eq!(store.apply_list_delta(path, encoded, key), expected);
        assert_eq!(
            store.revision(path),
            Some(revision + u64::from(expected == Ok(true)))
        );
        if stable {
            assert_eq!(storage(&store), before);
        }
        assert_eq!(
            store.get(path),
            Some(&UiValue::from(
                items.iter().copied().filter_map(encode).collect::<Vec<_>>()
            ))
        );
        let projected = *projection.get_or_insert_with(|| {
            store
                .project_row(path, "id", &ValueKey::I64(1), 0, "value")
                .unwrap()
        });
        assert_eq!(
            store.get(projected),
            Some(
                &items
                    .iter()
                    .find(|row| row.0 == 1)
                    .map_or(UiValue::Null, |row| UiValue::I64(row.1))
            )
        );
    }
}

#[test]
fn list_deltas_preserve_float_bits_and_initialize_empty_lists() {
    use fret_data::ListDelta::*;
    let mut store = DataStore::new();
    let mut rows = Vec::new();
    for delta in [Reset(vec![]), Clear] {
        let path = store.path(if matches!(delta, Clear) {
            "clear"
        } else {
            "reset"
        });
        assert_eq!(store.apply_list_delta(path, delta, |_| Some(0)), Ok(true));
        assert_eq!(store.get(path).unwrap().as_list(), Some(&[][..]));
    }
    let path = store.path("values");
    for delta in [
        Reset(vec![0_f64]),
        Update { key: 0, item: -0. },
        Reset(vec![0.]),
    ] {
        let encoded = delta.clone().try_map(|x| Some(UiValue::F64(x))).unwrap();
        assert_eq!(delta.apply_to_vec(&mut rows, |_| 0), Ok(true));
        assert_eq!(store.apply_list_delta(path, encoded, |_| Some(0)), Ok(true));
        assert_eq!(
            store.get(path).unwrap().as_list().unwrap(),
            &[UiValue::F64(rows[0])]
        );
    }
}

#[test]
fn list_deltas_claim_inherited_rows_and_moves_preserve_snapshots() {
    use fret_data::ListDelta::*;
    for delta in [
        Update {
            key: 1,
            item: I64(11),
        },
        Update {
            key: 1,
            item: I64(1),
        },
        Move {
            key: 1,
            to_index: 1,
        },
        Move {
            key: 1,
            to_index: 0,
        },
    ] {
        let shared = SharedReadStore::new();
        assert!(shared.set("rows", UiValue::from(vec![I64(1), I64(2)])));
        let mut store = DataStore::with_fallback(&shared);
        let path = store.path("rows");
        let key = |row: &UiValue| match row {
            I64(id) => Some(id % 10),
            _ => None,
        };
        store.apply_list_delta(path, delta, key).unwrap();
        let before = store.get(path).unwrap().clone();
        let snapshot = store.snapshot();
        assert!(shared.set("rows", UiValue::from(vec![I64(3)])));
        assert!(!store.has_pending_fallback());
        assert_eq!(store.sync_fallback(), 0);
        assert_eq!(store.get(path), Some(&before));
        let key0 = key(&before.as_list().unwrap()[0]).unwrap();
        assert_eq!(
            store.apply_list_delta(
                path,
                Move {
                    key: key0,
                    to_index: 1
                },
                key
            ),
            Ok(true)
        );
        assert_ne!(store.get(path), Some(&before));
        let mut restored = DataStore::new();
        assert_eq!(restored.hydrate(&snapshot), 1);
        assert_eq!(
            restored.get(restored.find_path("rows").unwrap()),
            Some(&before)
        );
    }
}
