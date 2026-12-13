use fret_bindgen::{BindingPayload, Options, abi_signatures, generate};
use fret_core::layout::Length;
use fret_data::{ActionWireEnvelope, ActionWireError, DataStore, parse_blueprint};

pub mod generated {
    include!("../fixtures/wide_tuples.rs");
}

use generated::{Action, Bindings, SamplesTuple, ViewModel};

impl std::fmt::Debug for generated::Entries {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Entries")
    }
}

const SOURCE: &str = include_str!("../fixtures/wide_tuples.fret");

#[test]
fn wide_tuple_bindings_compile_and_keep_ordinal_wire_shapes() {
    let blueprint = parse_blueprint(SOURCE).unwrap();
    let mut bindings = generate(&blueprint, &Options::default()).unwrap();
    bindings.code = bindings
        .code
        .replace("#[allow(dead_code)]\n", "")
        .replace("#[allow(deprecated)]\n", "");
    super::support::assert_fixture("wide_tuples.rs", &bindings);
    let module = blueprint.compile(&[]).unwrap();
    let twelve = (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11);
    let thirteen = SamplesTuple {
        field_0: 12,
        field_1: 13,
        field_2: 14,
        field_3: 15,
        field_4: 16,
        field_5: 17,
        field_6: 18,
        field_7: 19,
        field_8: 20,
        field_9: 21,
        field_10: 22,
        field_11: 23,
        field_12: Length::Px(24.0),
    };
    let bundle = super::support::bundle(&module);
    let mut store = DataStore::new();
    let paths = Bindings::bind(&bundle, &mut store).unwrap().paths;
    let mut view = ViewModel::bind(&bundle, &mut store).unwrap();
    view.set_samples(thirteen.clone());
    assert_eq!(view.sync_to_store(&mut store), Ok(1));
    assert_eq!(paths.samples.get(&store), Some(thirteen.clone()));
    view.set_samples(thirteen.clone());
    assert_eq!(view.sync_to_store(&mut store), Ok(0));

    let short = "[0,1,2,3,4,5,6,7,8,9,10,11]";
    let long = r#"[12,13,14,15,16,17,18,19,20,21,22,23,"24px"]"#;
    for (name, value, action) in [
        ("twelve", short.to_owned(), Action::Twelve(twelve)),
        (
            "thirteen",
            long.to_owned(),
            Action::Thirteen(thirteen.clone()),
        ),
        (
            "nested",
            format!("[{short},{long}]"),
            Action::Nested((twelve, thirteen)),
        ),
    ] {
        let json = format!(r#"{{"action":"{name}","payload":{{"value":{value}}}}}"#);
        let generated = action.clone().into_envelope().unwrap();
        assert_eq!(generated.to_json().unwrap(), json);
        assert_eq!(Action::from_json(&json).unwrap(), action);
        let checked = ActionWireEnvelope::from_json_with_schema(&json, &module).unwrap();
        assert_eq!(Action::from_envelope(&checked).unwrap(), action);
        assert_eq!(checked.to_json_with_schema(&module).unwrap(), json);
    }

    for json in [
        r#"{"action":"thirteen","payload":{"value":[0,1,2,3,4,5,6,7,8,9,10,11]}}"#,
        r#"{"action":"thirteen","payload":{"fields":{"field_0":12}}}"#,
    ] {
        assert!(matches!(
            Action::from_json(json),
            Err(ActionWireError::InvalidValue)
        ));
    }

    assert!(matches!(
        &bindings.manifest.actions["thirteen"],
        BindingPayload::Tuple { source_type, rust_type }
            if source_type.ends_with("Size, )") && rust_type == "SamplesTuple"
    ));
}

#[test]
fn a_wide_tuple_rust_rename_changes_existing_host_api_signatures() {
    let options = Options::default();
    let signatures = |source| {
        let module = parse_blueprint(source).unwrap().compile(&[]).unwrap();
        abi_signatures(&module, &options).unwrap()
    };
    let before = signatures(SOURCE);
    let added = SOURCE.replace("extern samples:", "extern alpha: Thirteen\nextern samples:");
    let after = signatures(&added);

    let tuple = &before["type:SamplesTuple"];
    assert!(tuple.starts_with("tuple (Int, "));
    assert!(tuple.ends_with("field_12=::fret_core::layout::Length [Size]\n"));
    assert_eq!(&after["type:AlphaTuple"], tuple);
    assert!(!after.contains_key("type:SamplesTuple"));
    for key in ["path:samples", "action:thirteen", "action:nested"] {
        assert!(before[key].contains("SamplesTuple"), "{key}");
        assert_eq!(
            after[key],
            before[key].replace("SamplesTuple", "AlphaTuple"),
            "{key}"
        );
    }
    for (key, signature) in &before {
        if key.starts_with("host-action:") || key.starts_with("extern:") {
            assert_eq!(&after[key], signature, "{key}");
        }
    }
}
