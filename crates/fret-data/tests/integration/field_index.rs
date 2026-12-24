use fret_data::{UiValue, reflect::*};
use std::borrow::Cow;

fn field(path: &str, kind: FieldKind, read_only: bool) -> FieldMeta {
    FieldMeta {
        path: path.into(),
        label: path.into(),
        kind,
        read_only,
        category: None,
        unit: None,
        precision: None,
        step: None,
        tooltip: None,
    }
}

fn schema(fields: Vec<FieldMeta>) -> UiSchema {
    UiSchema {
        type_name: "Settings".into(),
        fields,
    }
}

fn settings() -> FieldKind {
    FieldKind::Map {
        key: Box::new(FieldKind::String),
        value: Box::new(FieldKind::Record(schema(vec![field(
            "enabled",
            FieldKind::Bool,
            false,
        )]))),
    }
}

#[test]
fn indexed_preflight_preserves_schema_and_object_write_restrictions() {
    struct Object(&'static UiSchema);
    impl UiReflect for Object {
        fn schema(&self) -> Cow<'static, UiSchema> {
            Cow::Borrowed(self.0)
        }
        fn get_field(&self, _: &str) -> Option<UiValue> {
            None
        }
        fn read_only_reason(&self, path: &str) -> Option<SmolStr> {
            (path == r#"settings["locked.entry"]"#).then(|| "locked entry".into())
        }
        fn allows_write(&self, path: &str, _: ReflectedWrite<'_>) -> bool {
            path != r#"settings["host.denies"].enabled"#
        }
    }

    static SCHEMA: std::sync::OnceLock<UiSchema> = std::sync::OnceLock::new();
    let schema = SCHEMA.get_or_init(|| {
        schema(vec![
            field("settings", settings(), false),
            field("archive", settings(), true),
        ])
    });
    let index = FieldIndex::new(schema);
    let object = Object(schema);
    for (path, value, expected) in [
        (r#"settings["a.b"].enabled"#, UiValue::Bool(true), true),
        (r#"settings["a.b"].enabled"#, UiValue::U64(1), false),
        (
            r#"settings["locked.entry"].enabled"#,
            UiValue::Bool(true),
            false,
        ),
        (
            r#"settings["host.denies"].enabled"#,
            UiValue::Bool(true),
            false,
        ),
        (r#"archive["a.b"].enabled"#, UiValue::Bool(true), false),
        (r#"settings["a.b"].missing"#, UiValue::Bool(true), false),
    ] {
        let write = ReflectedWrite::SetField(&value);
        assert_eq!(write.preflight(&object, path), expected, "{path}");
        assert_eq!(
            write.preflight_indexed(&object, path, &index),
            expected,
            "{path}"
        );
    }
    let different = UiSchema {
        type_name: "Unrelated".into(),
        fields: Vec::new(),
    };
    assert!(
        ReflectedWrite::SetField(&UiValue::Bool(true)).preflight_indexed(
            &object,
            r#"settings["a.b"].enabled"#,
            &FieldIndex::new(&different),
        )
    );
}
