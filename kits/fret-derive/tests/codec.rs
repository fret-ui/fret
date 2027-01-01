use fret_data::{UiValue, UiValueCodec, parse_blueprint, runtime::FretBundle};
use fret_derive::UiCodec;
#[derive(Clone, Debug, PartialEq, UiCodec)]
struct Row {
    count: i64,
    labels: Vec<Option<String>>,
    more: Vec<Option<String>>,
}
#[derive(Clone, Debug, PartialEq, UiCodec)]
enum Status {
    Empty,
    Number(u64),
    Detail { reason: String, retry: bool },
}
#[derive(UiCodec)]
#[ui_codec(name = "Row")]
struct Drift {
    count: u64,
    labels: Vec<Option<String>>,
    more: Vec<Option<String>>,
}
#[test]
fn compiler_layout_and_lossless_round_trip() {
    let source = parse_blueprint(
        r#"@fret(1)
export struct Row { count: Int, labels: List<String?>, more: List<String?> }
export enum Status { Empty, Number(u64), Detail(reason: String, retry: Bool) }
extern rows: Row
extern status: Status
export component App() { row }
"#,
    )
    .unwrap();
    let app = source.compile(&[]).unwrap();
    let image = FretBundle::from_fretb(app.fretb_bytes().unwrap(), &Default::default()).unwrap();
    let hash = |key| {
        image
            .externs()
            .unwrap()
            .into_iter()
            .find(|s| s.name() == key)
            .unwrap()
            .descriptor()
            .type_layout_hash()
    };
    assert_eq!(hash("rows"), Row::TYPE_LAYOUT_HASH);
    let options = fret_bindgen::Options::default().with(|o| {
        o.path_types.insert("rows".into(), "crate::Drift".into());
    });
    let generated = fret_bindgen::generate(app.documents(), &options).unwrap();
    let expected = hash("rows");
    let check = generated
        .code()
        .lines()
        .find(|line| line.contains("UiCodecLayout"))
        .unwrap();
    assert!(check.contains(&format!(
        "const _: () = assert!(<crate :: Drift as ::fret_data::UiCodecLayout>::TYPE_LAYOUT_HASH == {expected},"
    )), "{check} (expected {expected})");
    assert_ne!(
        <Drift as fret_data::UiCodecLayout>::TYPE_LAYOUT_HASH,
        expected
    );
    assert_eq!(hash("status"), Status::TYPE_LAYOUT_HASH);
    let row = Row {
        count: i64::MIN,
        labels: vec![None, Some("abc".into())],
        more: vec![],
    };
    let list = |items: Vec<UiValue>| UiValue::List(items.into());
    let raw = list(vec![
        UiValue::I64(i64::MIN),
        list(vec![UiValue::Null, UiValue::from("abc")]),
        list(vec![]),
    ]);
    assert_eq!(row.clone().encode(), Some(raw.clone()));
    assert_eq!(Row::decode(&raw), Some(row));
    for (status, raw) in [
        (Status::Empty, UiValue::U64(0)),
        (
            Status::Number(u64::MAX),
            list(vec![UiValue::U64(1), UiValue::U64(u64::MAX)]),
        ),
        (
            Status::Detail {
                reason: "ok".into(),
                retry: false,
            },
            list(vec![
                UiValue::U64(2),
                list(vec![UiValue::from("ok"), UiValue::Bool(false)]),
            ]),
        ),
    ] {
        assert_eq!(status.clone().encode(), Some(raw.clone()));
        assert_eq!(Status::decode(&raw), Some(status));
    }
    assert_eq!(Status::decode(&UiValue::U64(2)), None);
    assert_eq!(Row::decode(&UiValue::Null), None);
}

#[test]
fn ordinal_reads_through_a_typed_store_key() {
    let mut store = fret_data::DataStore::new();
    let key = store.key::<Status>("status");
    assert!(store.set_typed(key, Status::Empty));
    assert_eq!(store.get_typed_ref(key), Some(Status::Empty));
}
