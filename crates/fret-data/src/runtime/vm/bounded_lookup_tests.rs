use super::*;
use crate::{DataStore, runtime::BundleMountOptions};

const FIND: &str = r#"@fret(1)
struct Item { id: String, label: String, pin: Secret<String> }
export component App(items: List<Item>) {
    text(find_key(items, .id, "target")?.label ?? "missing")
}
"#;

fn item(id: &str, label: &str) -> UiValue {
    UiValue::List(
        [
            UiValue::from(id),
            UiValue::from(label),
            UiValue::from("private"),
        ]
        .into(),
    )
}

#[test]
fn find_key_returns_first_matching_record_without_reading_secret_siblings() {
    let bundle = FretBundle::compile_single_module(FIND).expect("verified app");
    let dag = dag_id(&bundle, OP_BOUNDED_LOOKUP, |dag| {
        dag.result_ty == TY_STRING_ID
    });
    let lookup = bundle
        .dag(dag)
        .unwrap()
        .ops
        .as_chunks::<OP_BYTES>()
        .0
        .iter()
        .position(|op| op[0] == OP_BOUNDED_LOOKUP && op[1] & 7 == LOOKUP_REG_MASK)
        .and_then(|index| Register::try_from(index).ok())
        .unwrap();
    let mut tree = UiTree::new();
    for (items, expected) in [
        (
            vec![
                item("other", "skip"),
                item("target", "first"),
                item("target", "second"),
            ],
            "first",
        ),
        (vec![item("other", "skip")], "missing"),
    ] {
        let items = UiValue::List(items.into());
        let input = Inputs {
            account: Some(&items),
            ..Inputs::default()
        };
        let evaluated = evaluate(&bundle, dag, &input, &mut tree).expect("lookup succeeds");
        let read = evaluated.read();
        let record = ValueRef::new(read, read.reg(lookup).unwrap());
        assert_eq!(record.taint(), TAINT_CONTAINS_SECRET);
        assert_eq!(record.is_null(), Ok(expected == "missing"));
        if expected != "missing" {
            assert!(record.field(2).unwrap().as_text().is_none());
        }
        assert_eq!(
            evaluated.value().to_owned_value(&tree, true),
            Ok(UiValue::from(expected))
        );
    }
}

#[test]
fn contains_handles_membership_of_a_unit_enum() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
enum Choice { First, Last }
export component App(choices: List<Choice>) {
    if contains(choices, .Last) { row }
}
"#,
    )
    .expect("verified app");
    let dag = dag_id(&bundle, OP_BOUNDED_LOOKUP, |dag| {
        dag.result_ty == TY_BOOL_ID
    });
    let mut tree = UiTree::new();
    for (items, expected) in [
        (vec![], false),
        (vec![UiValue::U64(0)], false),
        (vec![UiValue::U64(1)], true),
    ] {
        let items = UiValue::List(items.into());
        let input = Inputs {
            account: Some(&items),
            ..Inputs::default()
        };
        let result = evaluate(&bundle, dag, &input, &mut tree).expect("membership succeeds");
        assert_eq!(result.value().as_bool(), Some(expected));
    }
}

#[test]
fn both_lookups_check_length_before_scanning_or_reporting_a_match() {
    let mut tree = UiTree::new();
    for (source, result_ty, miss, hit, expected) in [
        (
            FIND,
            TY_STRING_ID,
            item("other", "skip"),
            item("target", "found"),
            UiValue::from("found"),
        ),
        (
            "@fret(1)\nexport component App(keys: List<Int>) { if contains(keys, 5) { row } }",
            TY_BOOL_ID,
            UiValue::I64(0),
            UiValue::I64(5),
            UiValue::Bool(true),
        ),
    ] {
        let bundle = FretBundle::compile_single_module(source).expect("verified app");
        let dag = dag_id(&bundle, OP_BOUNDED_LOOKUP, |dag| dag.result_ty == result_ty);
        for (len, hit_index) in [
            (MAX_SCAN, MAX_SCAN - 1),
            (MAX_SCAN + 1, 0),
            (MAX_SCAN + 1, MAX_SCAN),
        ] {
            let mut items = vec![miss.clone(); len];
            items[hit_index] = hit.clone();
            let items = UiValue::List(items.into());
            let input = Inputs {
                account: Some(&items),
                ..Inputs::default()
            };
            let result = evaluate(&bundle, dag, &input, &mut tree);
            if len > MAX_SCAN {
                assert!(matches!(result, Err(VmFault::LookupLimit)), "{result:?}");
            } else {
                assert_eq!(
                    result.unwrap().value().to_owned_value(&tree, true),
                    Ok(expected.clone())
                );
            }
        }
    }
}

#[test]
fn oversized_lookup_records_a_fault_on_the_computed_slot_until_recovery() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly keys: List<Int>
computed matched: Bool = contains(keys, 5)
computed independent: Int = 7
export component App() { if matched { row } }
"#,
    )
    .expect("verified app");
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let keys = store.path("keys");
    let small = UiValue::List([UiValue::I64(5)].into());
    assert!(store.set(keys, small.clone()));
    let mut mount = bundle
        .mount(
            "App",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[keys]),
        )
        .unwrap();
    let matched = mount.public_global_path("matched").unwrap();
    let independent = mount.public_global_path("independent").unwrap();
    assert_eq!(store.get(matched), Some(&UiValue::Bool(true)));
    assert_eq!(store.path_fault(matched), None);

    let large = UiValue::List(vec![UiValue::I64(5); MAX_SCAN + 1].into());
    assert!(store.set(keys, large));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.path_fault(matched), Some(EvalFault::BudgetExceeded));
    assert_eq!(store.get(matched), Some(&UiValue::Bool(true)));
    assert_eq!(store.path_fault(independent), None);

    assert!(store.set(keys, small));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.path_fault(matched), None);
}
