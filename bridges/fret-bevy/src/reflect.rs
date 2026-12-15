use std::{borrow::Cow, sync::Arc};

use fret_data::{
    FieldRejection, UiReflect, UiSchema, UiValue,
    reflect::{FieldIndex, ReflectedWrite},
};

/// Host access to reflected fields, with paths interpreted using the host's reflection API.
/// A Bevy application can implement this on a view of a `Reflect` component.
pub trait ExternalReflectAdapter {
    /// Reads a field in Fret's value representation.
    fn read_field(&self, path: &str) -> Option<UiValue>;

    /// Validates and applies a field edit. A rejection leaves the component unchanged.
    fn write_field(&mut self, path: &str, value: UiValue) -> Result<(), FieldRejection>;
}

/// Presents a borrowed reflected object to Fret using a registered field schema.
#[derive(Debug)]
pub struct ReflectAdapter<'a, T: ?Sized> {
    object: &'a mut T,
    schema: ReflectSchemaHandle,
}

/// Owns the field index for one registered schema. Clone the handle to reuse the index
/// across reflection transactions. The index is freed with the last handle or adapter.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ReflectSchemaHandle {
    schema: &'static UiSchema,
    fields: Arc<FieldIndex<'static>>,
}

impl ReflectSchemaHandle {
    /// Indexes the fields of an immutable schema.
    pub fn new(schema: &'static UiSchema) -> Self {
        Self {
            schema,
            fields: Arc::new(FieldIndex::new(schema)),
        }
    }
}

impl<'a, T: ExternalReflectAdapter + ?Sized> ReflectAdapter<'a, T> {
    /// Borrows a host object and builds an index for this reflection transaction.
    pub fn new(object: &'a mut T, schema: &'static UiSchema) -> Self {
        Self::with_schema(object, ReflectSchemaHandle::new(schema))
    }

    /// Borrows a host object using a previously indexed schema.
    pub fn with_schema(object: &'a mut T, schema: ReflectSchemaHandle) -> Self {
        Self { object, schema }
    }
}

impl<T: ExternalReflectAdapter + ?Sized> UiReflect for ReflectAdapter<'_, T> {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Borrowed(self.schema.schema)
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        let kind = self.schema.fields.field_kind(path)?;
        self.object
            .read_field(path)
            .filter(|value| kind.accepts_value(value))
    }

    fn set_field(&mut self, path: &str, value: UiValue) -> bool {
        self.try_set_field(path, value).is_ok()
    }

    fn try_set_field(&mut self, path: &str, value: UiValue) -> Result<(), FieldRejection> {
        if !ReflectedWrite::SetField(&value).preflight_indexed(self, path, &self.schema.fields) {
            return Err(FieldRejection {
                code: "field.schema".into(),
                message: format!("Schema rejects the write to {path}").into(),
            });
        }
        self.object.write_field(path, value)
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::OnceLock;

    use fret_data::{FieldKind, FieldMeta, FieldRejection, UiReflect, UiSchema, UiValue};

    use crate::{ExternalReflectAdapter, ReflectAdapter, ReflectSchemaHandle};

    #[derive(Debug)]
    struct Component(u64);

    #[test]
    fn concurrent_adapters_share_only_their_own_schema_index() {
        use std::sync::{Arc, Barrier, LazyLock};

        static FIRST: LazyLock<UiSchema> = LazyLock::new(|| UiSchema {
            type_name: "First".into(),
            fields: vec![],
        });
        static SECOND: LazyLock<UiSchema> = LazyLock::new(|| UiSchema {
            type_name: "Second".into(),
            fields: vec![],
        });
        let first = ReflectSchemaHandle::new(&FIRST);
        let second = ReflectSchemaHandle::new(&SECOND);
        let first_index = Arc::downgrade(&first.fields);
        let schemas = [first.clone(), second.clone(), first, second];
        let start = Barrier::new(schemas.len());
        let indexes = std::thread::scope(|scope| {
            let start = &start;
            schemas
                .map(|schema| {
                    scope.spawn(move || {
                        let mut component = Component(3);
                        start.wait();
                        let metadata = schema.schema;
                        let adapter = ReflectAdapter::with_schema(&mut component, schema);
                        assert!(matches!(adapter.schema(), Cow::Borrowed(schema) if std::ptr::eq(schema, metadata)));
                        adapter.schema.fields
                    })
                })
                .map(|thread| thread.join().unwrap())
        });
        assert!(Arc::ptr_eq(&indexes[0], &indexes[2]));
        assert!(Arc::ptr_eq(&indexes[1], &indexes[3]));
        assert!(!Arc::ptr_eq(&indexes[0], &indexes[1]));
        drop(indexes);
        assert!(first_index.upgrade().is_none());
    }

    #[test]
    fn reads_all_fields_of_a_wide_schema() {
        static SCHEMA: OnceLock<UiSchema> = OnceLock::new();
        let schema = SCHEMA.get_or_init(|| UiSchema {
            type_name: "Wide".into(),
            fields: (0..1024)
                .map(|index| {
                    let path = format!("field_{index}");
                    FieldMeta {
                        path: path.as_str().into(),
                        label: path.into(),
                        category: None,
                        kind: FieldKind::UInt {
                            min: None,
                            max: None,
                        },
                        read_only: false,
                        unit: None,
                        precision: None,
                        step: None,
                        tooltip: None,
                    }
                })
                .collect(),
        });
        let handle = ReflectSchemaHandle::new(schema);
        let mut component = Component(7);
        let bridge = ReflectAdapter::with_schema(&mut component, handle.clone());
        let mut other = Component(9);
        let next = ReflectAdapter::with_schema(&mut other, handle);
        assert!(std::sync::Arc::ptr_eq(
            &bridge.schema.fields,
            &next.schema.fields
        ));
        for field in schema.fields.iter().rev() {
            assert_eq!(bridge.get_field(&field.path), Some(UiValue::U64(7)));
        }
        assert_eq!(bridge.get_field("field_1024"), None);
    }

    impl ExternalReflectAdapter for Component {
        fn read_field(&self, _path: &str) -> Option<UiValue> {
            Some(UiValue::U64(self.0))
        }

        fn write_field(&mut self, path: &str, value: UiValue) -> Result<(), FieldRejection> {
            match (path, value) {
                ("count", UiValue::U64(value)) if value != 0 => {
                    self.0 = value;
                    Ok(())
                }
                _ => Err(FieldRejection {
                    code: "count.required".into(),
                    message: "Count must be positive".into(),
                }),
            }
        }
    }

    #[test]
    fn reflection_preserves_exact_values_and_host_rejections() {
        static SCHEMA: OnceLock<UiSchema> = OnceLock::new();
        let schema = SCHEMA.get_or_init(|| UiSchema {
            type_name: "Component".into(),
            fields: [("count", false), ("locked", true)]
                .into_iter()
                .map(|(path, read_only)| FieldMeta {
                    path: path.into(),
                    label: path.into(),
                    category: None,
                    kind: FieldKind::UInt {
                        min: None,
                        max: None,
                    },
                    read_only,
                    unit: None,
                    precision: None,
                    step: None,
                    tooltip: None,
                })
                .collect(),
        });
        let mut component = Component(3);
        let fields: &mut dyn ExternalReflectAdapter = &mut component;
        let mut bridge = ReflectAdapter::new(fields, schema);
        let reflected: &mut dyn UiReflect = &mut bridge;
        assert!(
            matches!(reflected.schema(), Cow::Borrowed(metadata) if std::ptr::eq(schema, metadata))
        );
        assert_eq!(reflected.get_field("unknown"), None);
        assert_eq!(reflected.get_field("count"), Some(UiValue::U64(3)));
        assert!(reflected.set_field("count", UiValue::U64(u64::MAX)));
        for (path, value) in [("locked", UiValue::U64(4)), ("count", UiValue::I64(4))] {
            assert_eq!(
                reflected.try_set_field(path, value).unwrap_err().code,
                "field.schema"
            );
        }
        assert_eq!(
            reflected
                .try_set_field("count", UiValue::U64(0))
                .unwrap_err()
                .code,
            "count.required"
        );
        assert_eq!(component.0, u64::MAX);
    }
}
