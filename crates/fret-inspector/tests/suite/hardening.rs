use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    sync::LazyLock,
};

use fret_base::{BaseRuntime, CONTROL_TAGS, DraftPhase, PartId, WriteIssue};
use fret_canvas::BezierCurve;
use fret_core::{
    EditPhase, InputEvent, KeyCode, KeyStroke, Modifiers, SeatId, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    text::TextLayoutCache,
    value::VectorChannel,
};
use fret_data::{
    DataStore, FieldKind, FieldMeta, UiReflect, UiSchema, UiValue,
    blueprint::parse_blueprint_with_tags, patch::MountOptions,
};
use fret_inspector::{
    DocumentEdit, DocumentId, EditHistory, EditReceipt, EditValue, FieldWidget, FieldWidgetKind,
    GroupId, HistorySink, InspectorController, InspectorDocument, InspectorParts, InspectorSession,
    InspectorSkinError, InspectorTargets, ListEdit, ReflectedDocument, ReflectedSink, SchemaId,
    TargetEdit, TargetId, TargetRef, TransactionSink, WriteRejection,
};
use fret_render::Color;
use smol_str::SmolStr;

const DOC: DocumentId = DocumentId(1);
const A: TargetId = TargetId(1);
const B: TargetId = TargetId(2);

fn target(id: TargetId) -> TargetRef {
    TargetRef {
        document: DOC,
        target: id,
    }
}

fn meta(path: &str, label: &str, kind: FieldKind) -> FieldMeta {
    FieldMeta::new(path.into(), label.into(), kind)
}

fn schema(name: &str, fields: Vec<FieldMeta>) -> UiSchema {
    UiSchema::new(name.into(), fields)
}

#[derive(Clone)]
struct DynamicObject {
    schema: UiSchema,
    fields: BTreeMap<SmolStr, UiValue>,
    overrides: BTreeMap<SmolStr, Option<UiValue>>,
    reject_path: Option<SmolStr>,
}

impl DynamicObject {
    fn new(schema: UiSchema, fields: impl IntoIterator<Item = (&'static str, UiValue)>) -> Self {
        Self {
            schema,
            fields: fields
                .into_iter()
                .map(|(k, v)| (SmolStr::from(k), v))
                .collect(),
            overrides: BTreeMap::new(),
            reject_path: None,
        }
    }
}

impl UiReflect for DynamicObject {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Owned(self.schema.clone())
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        if let Some(value) = self.fields.get(path) {
            return Some(value.clone());
        }
        resolve_nested(&self.fields, path)
    }

    fn set_field(&mut self, path: &str, value: UiValue) -> bool {
        if self.reject_path.as_deref() == Some(path) {
            return false;
        }
        if self.fields.contains_key(path) {
            self.fields.insert(path.into(), value);
            return true;
        }
        set_nested(&mut self.fields, path, value)
    }

    fn field_override(&self, path: &str) -> Option<Option<UiValue>> {
        self.overrides.get(path).cloned()
    }

    fn set_field_override(&mut self, path: &str, value: Option<UiValue>) -> bool {
        if self.reject_path.as_deref() == Some(path) {
            return false;
        }
        if let Some(slot) = self.overrides.get_mut(path) {
            *slot = value.clone();
            if let Some(val) = value {
                self.fields.insert(path.into(), val);
            }
            return true;
        }
        false
    }

    fn read_only_reason(&self, path: &str) -> Option<SmolStr> {
        (self.reject_path.as_deref() == Some(path)).then(|| "blocked".into())
    }
}

fn resolve_nested(root: &BTreeMap<SmolStr, UiValue>, path: &str) -> Option<UiValue> {
    if let Some((base, rest)) = path.split_once('[') {
        let (index_str, tail) = rest.split_once(']')?;
        let list = root.get(base)?.as_list()?;
        let item = list.get(index_str.parse::<usize>().ok()?)?;
        if tail.is_empty() {
            return Some(item.clone());
        }
        let tail = tail.strip_prefix('.')?;
        return resolve_value(item, tail);
    }
    if let Some((base, rest)) = path.split_once('.') {
        return resolve_value(root.get(base)?, rest);
    }
    None
}

fn resolve_value(value: &UiValue, path: &str) -> Option<UiValue> {
    if let Some(map) = value.as_object() {
        if let Some(found) = map.get(path) {
            return Some(found.clone());
        }
        if let Some((head, tail)) = path.split_once('.') {
            return resolve_value(map.get(head)?, tail);
        }
    }
    None
}

fn set_nested(root: &mut BTreeMap<SmolStr, UiValue>, path: &str, value: UiValue) -> bool {
    if let Some((base, rest)) = path.split_once('[')
        && let Some((index_str, "")) = rest.split_once(']')
        && let Ok(index) = index_str.parse::<usize>()
        && let Some(UiValue::List(list)) = root.get_mut(base)
    {
        let mut items = list.to_vec();
        if index < items.len() {
            items[index] = value;
            *list = items.into();
            return true;
        }
    }
    false
}

#[derive(Default)]
struct StoreTargets(HashMap<TargetRef, DynamicObject>);

impl InspectorTargets for StoreTargets {
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect> {
        self.0.get(&target).map(|item| item as &dyn UiReflect)
    }

    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
        self.0
            .get_mut(&target)
            .map(|item| item as &mut dyn UiReflect)
    }
}

#[test]
fn uint_list_map_and_optional_support_and_invalid_bounds() {
    let s = schema(
        "UIntCollections",
        vec![
            meta(
                "counts",
                "Counts",
                FieldKind::List(Box::new(FieldKind::UInt {
                    min: Some(5),
                    max: Some(10),
                })),
            ),
            meta(
                "broken_list",
                "Broken",
                FieldKind::List(Box::new(FieldKind::UInt {
                    min: Some(10),
                    max: Some(5),
                })),
            ),
            meta(
                "opt_count",
                "Opt Count",
                FieldKind::Optional(Box::new(FieldKind::UInt {
                    min: Some(3),
                    max: Some(8),
                })),
            ),
            meta(
                "table",
                "Table",
                FieldKind::Map {
                    key: Box::new(FieldKind::UInt {
                        min: Some(1),
                        max: Some(100),
                    }),
                    value: Box::new(FieldKind::UInt {
                        min: Some(7),
                        max: Some(9),
                    }),
                },
            ),
        ],
    );
    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject::new(
            s,
            [
                ("counts", UiValue::List(Default::default())),
                ("broken_list", UiValue::List(Default::default())),
                ("opt_count", UiValue::Null),
                ("table", UiValue::Object(Default::default())),
            ],
        ),
    );
    let mut controller = InspectorController::default();
    controller.set_selection(DOC, [A]);
    controller.refresh(&targets);

    let receipt = controller
        .edit_list(
            "counts",
            ListEdit::AddDefault,
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert_eq!(receipt.applied().changes().len(), 1);
    assert_eq!(
        targets.0[&target(A)].get_field("counts"),
        Some(UiValue::List([UiValue::U64(5)].into()))
    );

    let err = controller
        .edit_list(
            "broken_list",
            ListEdit::AddDefault,
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap_err();
    assert_eq!(err.code().as_str(), "field.read_only");

    controller
        .set_optional(
            "opt_count",
            true,
            None,
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert_eq!(
        targets.0[&target(A)].get_field("opt_count"),
        Some(UiValue::U64(3))
    );

    let draft = controller.begin_map_insert("table").unwrap();
    for bad in ["-1", "0", "101", "abc"] {
        assert!(controller.edit_map_key(draft, bad));
        let err = controller
            .commit_map_key(draft, None, &mut ReflectedSink::new(&mut targets))
            .unwrap_err();
        assert_eq!(err.code().as_str(), "map.key_type");
    }
    assert!(controller.edit_map_key(draft, "42"));
    controller
        .commit_map_key(draft, None, &mut ReflectedSink::new(&mut targets))
        .unwrap();
    let table = targets.0[&target(A)]
        .get_field("table")
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(table.get("42"), Some(&UiValue::U64(7)));
}

#[test]
fn retire_list_rows_prunes_widget_edits_and_prevents_curve_lockup() {
    let s = schema(
        "CurveList",
        vec![meta(
            "curves",
            "Curves",
            FieldKind::List(Box::new(FieldKind::String)),
        )],
    );
    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject::new(
            s,
            [("curves", UiValue::List(["c0".into(), "c1".into()].into()))],
        ),
    );
    let mut controller = InspectorController::default();
    controller.widgets.register_tag(
        "curve",
        FieldWidget::new("curve_editor", FieldWidgetKind::Curve1D),
    );
    controller
        .widgets
        .tag_field(SchemaId("CurveList".into()), "curves[0]", "curve");
    controller.set_selection(DOC, [A]);
    controller.refresh(&targets);

    let mut curve = BezierCurve::new(0.0..=1.0, 0.0..=1.0).unwrap();
    let old_gesture = controller
        .begin_curve("curves[0]", &mut curve)
        .unwrap()
        .expect("curve gesture begins");

    // Mutate the list while the curve widget edit is in flight.
    controller
        .edit_list(
            "curves",
            ListEdit::Remove(0),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    controller.refresh(&targets);

    // The stale gesture must be rejected and must NOT permanently lock out a new gesture.
    let err = controller
        .commit_curve(
            "curves[0]",
            &mut curve,
            old_gesture,
            |_| "edited".into(),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap_err();
    assert_eq!(err.code().as_str(), "widget.gesture");
    assert!(curve.cancel_gesture());

    let new_gesture = controller
        .begin_curve("curves[0]", &mut curve)
        .unwrap()
        .expect("stale widget_edit was pruned so a new curve gesture can begin");
    assert!(controller.cancel_curve("curves[0]", &mut curve, new_gesture));
}

#[test]
fn heterogeneous_intersection_is_canonical_and_rejects_non_finite_bounds() {
    let schema_a = schema(
        "Alpha",
        vec![
            meta(
                "intensity",
                "Alpha Intensity",
                FieldKind::Float {
                    min: Some(0.0),
                    max: Some(10.0),
                    drag_speed: 0.2,
                },
            )
            .with_category(Some("Lighting".into()))
            .with_tooltip(Some("Alpha tip".into())),
            meta(
                "nan_bound",
                "NaN Bound",
                FieldKind::Float {
                    min: Some(f64::NAN),
                    max: Some(1.0),
                    drag_speed: 0.1,
                },
            ),
            meta(
                "nan_speed",
                "NaN Speed",
                FieldKind::Float {
                    min: Some(0.0),
                    max: Some(1.0),
                    drag_speed: f32::NAN,
                },
            ),
            meta(
                "nan_vec",
                "NaN Vec",
                FieldKind::Vec3 {
                    drag_speed: f32::INFINITY,
                },
            ),
        ],
    );
    let schema_b = schema(
        "Beta",
        vec![
            meta(
                "intensity",
                "Beta Intensity",
                FieldKind::Float {
                    min: Some(2.0),
                    max: Some(8.0),
                    drag_speed: 0.05,
                },
            )
            .with_category(Some("Shading".into()))
            .with_tooltip(Some("Beta tip".into())),
            meta(
                "nan_bound",
                "NaN Bound",
                FieldKind::Float {
                    min: Some(0.0),
                    max: Some(1.0),
                    drag_speed: 0.1,
                },
            ),
            meta(
                "nan_speed",
                "NaN Speed",
                FieldKind::Float {
                    min: Some(0.0),
                    max: Some(1.0),
                    drag_speed: 0.1,
                },
            ),
            meta("nan_vec", "NaN Vec", FieldKind::Vec3 { drag_speed: 0.1 }),
        ],
    );

    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject::new(
            schema_a,
            [
                ("intensity", 3.0_f64.into()),
                ("nan_bound", 0.5_f64.into()),
                ("nan_speed", 0.5_f64.into()),
                ("nan_vec", UiValue::Vec3([0.0; 3])),
            ],
        ),
    );
    targets.0.insert(
        target(B),
        DynamicObject::new(
            schema_b,
            [
                ("intensity", 4.0_f64.into()),
                ("nan_bound", 0.5_f64.into()),
                ("nan_speed", 0.5_f64.into()),
                ("nan_vec", UiValue::Vec3([0.0; 3])),
            ],
        ),
    );

    let mut ab = InspectorController::default();
    ab.set_selection(DOC, [A, B]);
    ab.refresh(&targets);
    let view_ab = ab.view();

    let mut ba = InspectorController::default();
    ba.set_selection(DOC, [B, A]);
    ba.refresh(&targets);
    let view_ba = ba.view();

    assert_eq!(view_ab.schema, Some(SchemaId("Alpha+Beta".into())));
    assert_eq!(view_ab.schema, view_ba.schema);
    assert_eq!(view_ab.sections, view_ba.sections);
    assert_eq!(view_ab.sections.len(), 1);
    assert_eq!(view_ab.sections[0].id(), &GroupId("Lighting".into()));
    let fields = view_ab.sections[0].fields();
    // All three non-finite fields must be rejected; only `intensity` survives.
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].meta().path().as_str(), "intensity");
    assert_eq!(fields[0].meta().label().as_str(), "Alpha Intensity");
    assert_eq!(
        fields[0].meta().tooltip().map(SmolStr::as_str),
        Some("Alpha tip")
    );
    assert_eq!(
        fields[0].meta().kind(),
        &FieldKind::Float {
            min: Some(2.0),
            max: Some(8.0),
            drag_speed: 0.05,
        }
    );

    // Folding behaves identically regardless of selection order.
    let group = GroupId("Lighting".into());
    ab.toggle_section(&group);
    ba.toggle_section(&group);
    assert_eq!(ab.folds, ba.folds);
}

#[test]
fn deeply_nested_records_respect_inspect_depth_cap() {
    fn nested_schema(depth: usize) -> (UiSchema, UiValue) {
        if depth == 0 {
            let s = schema(
                "Leaf",
                vec![meta(
                    "v",
                    "V",
                    FieldKind::Int {
                        min: None,
                        max: None,
                    },
                )],
            );
            let val =
                UiValue::Object(BTreeMap::from([(SmolStr::from("v"), UiValue::I64(1))]).into());
            return (s, val);
        }
        let (child_schema, child_val) = nested_schema(depth - 1);
        let s = schema(
            &format!("Level{depth}"),
            vec![meta("n", "N", FieldKind::Record(child_schema))],
        );
        let val = UiValue::Object(BTreeMap::from([(SmolStr::from("n"), child_val)]).into());
        (s, val)
    }

    let (s, val) = nested_schema(40);
    let root_fields = val.as_object().unwrap().clone();
    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject {
            schema: s,
            fields: root_fields,
            overrides: BTreeMap::new(),
            reject_path: None,
        },
    );
    let mut controller = InspectorController::default();
    controller.set_selection(DOC, [A]);
    controller.refresh(&targets);
    let view = controller.view();
    fn max_depth(fields: &[fret_inspector::FieldView]) -> usize {
        fields
            .iter()
            .map(|f| 1 + max_depth(f.children()))
            .max()
            .unwrap_or(0)
    }
    let depth = max_depth(view.sections[0].fields());
    // Depth 0..=32 => at most 33 levels.
    assert_eq!(depth, 33);
}

#[test]
fn nan_baseline_can_be_repaired_while_non_finite_writes_remain_rejected() {
    let s = schema(
        "Corrupted",
        vec![
            meta(
                "weight",
                "Weight",
                FieldKind::Float {
                    min: None,
                    max: None,
                    drag_speed: 0.1,
                },
            ),
            meta(
                "override_weight",
                "Override Weight",
                FieldKind::Float {
                    min: None,
                    max: None,
                    drag_speed: 0.1,
                },
            ),
        ],
    );
    let mut obj = DynamicObject::new(
        s,
        [
            ("weight", UiValue::F64(f64::NAN)),
            ("override_weight", UiValue::F64(f64::NAN)),
        ],
    );
    obj.overrides
        .insert("override_weight".into(), Some(UiValue::F64(f64::NAN)));
    let mut targets = StoreTargets::default();
    targets.0.insert(target(A), obj);

    let mut controller = InspectorController::default();
    controller.set_selection(DOC, [A]);
    controller.refresh(&targets);

    // Writing NaN or Infinity as `after` is still rejected.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let err = controller
            .write_field(
                "weight",
                None,
                UiValue::F64(bad),
                &mut ReflectedSink::new(&mut targets),
            )
            .unwrap_err();
        assert_eq!(err.code().as_str(), "field.invalid_value");
    }

    // Repairing NaN with a finite value succeeds for both plain fields and overridden fields.
    controller
        .write_field(
            "weight",
            None,
            UiValue::F64(1.5),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert_eq!(
        targets.0[&target(A)].get_field("weight"),
        Some(UiValue::F64(1.5))
    );

    controller
        .write_field(
            "override_weight",
            None,
            UiValue::F64(2.25),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert_eq!(
        targets.0[&target(A)].get_field("override_weight"),
        Some(UiValue::F64(2.25))
    );
}

#[test]
fn numeric_coercions_align_int_float_uint_and_color_channels() {
    let s = schema(
        "Numerics",
        vec![
            meta(
                "i",
                "Int",
                FieldKind::Int {
                    min: Some(-100),
                    max: Some(100),
                },
            ),
            meta(
                "f",
                "Float",
                FieldKind::Float {
                    min: None,
                    max: None,
                    drag_speed: 0.1,
                },
            ),
            meta("tint", "Tint", FieldKind::Color),
        ],
    );
    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject::new(
            s,
            [
                ("i", UiValue::I64(0)),
                ("f", UiValue::F64(0.0)),
                (
                    "tint",
                    UiValue::Color(Color::from_linear(0.0, 0.0, 0.0, 1.0)),
                ),
            ],
        ),
    );
    let mut controller = InspectorController::default();
    controller.set_selection(DOC, [A]);
    controller.refresh(&targets);

    // F64 exact integer -> I64 for Int
    controller
        .write_field(
            "i",
            None,
            UiValue::F64(-42.0),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert_eq!(
        targets.0[&target(A)].get_field("i"),
        Some(UiValue::I64(-42))
    );
    // Fractional or out-of-exact-range F64 rejected for Int
    assert!(
        controller
            .write_field(
                "i",
                None,
                UiValue::F64(1.5),
                &mut ReflectedSink::new(&mut targets),
            )
            .is_err()
    );
    assert!(
        controller
            .write_field(
                "i",
                None,
                UiValue::F64(1e20),
                &mut ReflectedSink::new(&mut targets),
            )
            .is_err()
    );

    // U64 -> F64 for Float
    controller
        .write_field(
            "f",
            None,
            UiValue::U64(9),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert_eq!(
        targets.0[&target(A)].get_field("f"),
        Some(UiValue::F64(9.0))
    );

    // U64 channel write -> Color via merge_channel
    controller
        .write_field(
            "tint",
            Some(VectorChannel::X),
            UiValue::U64(2),
            &mut ReflectedSink::new(&mut targets),
        )
        .unwrap();
    assert_eq!(
        targets.0[&target(A)].get_field("tint"),
        Some(UiValue::Color(Color::from_linear(2.0, 0.0, 0.0, 1.0)))
    );
}

#[test]
fn soft_bounds_schema_isolation_and_monotonic_tightening() {
    let mut controller = InspectorController::default();
    let schema_a = SchemaId("SchemaA".into());
    let schema_b = SchemaId("SchemaB".into());

    // Monotonicity on global soft bounds:
    assert!(controller.tighten_soft_bounds("size", [0.0, 100.0]));
    assert!(controller.tighten_soft_bounds("size", [10.0, 80.0]));
    // Looser bounds must not widen existing limits.
    assert!(controller.tighten_soft_bounds("size", [-50.0, 500.0]));
    // Disjoint / non-finite / inverted bounds are rejected.
    assert!(!controller.tighten_soft_bounds("size", [90.0, 120.0]));
    assert!(!controller.tighten_soft_bounds("size", [f64::NAN, 50.0]));
    assert!(!controller.tighten_soft_bounds("size", [50.0, 10.0]));

    let make_schema = |name: &str| {
        schema(
            name,
            vec![meta(
                "size",
                "Size",
                FieldKind::Float {
                    min: None,
                    max: None,
                    drag_speed: 0.1,
                },
            )],
        )
    };
    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject::new(make_schema("SchemaA"), [("size", UiValue::F64(50.0))]),
    );
    targets.0.insert(
        target(B),
        DynamicObject::new(make_schema("SchemaB"), [("size", UiValue::F64(50.0))]),
    );

    // Mount a minimal model skin so we can observe projected `soft_min`/`soft_max` directly.
    let source = format!(
        "{}\n{}",
        include_str!("../fixtures/inspector_model.fret"),
        r#"
extern readonly model: InspectorModel
extern readonly rows: List<InspectorRow>

export component BoundsView() {
    reflection_inspector &inspector(model: model, rows: rows) {
        col as part sections {}
    }
}
"#
    );
    let mut tags = CONTROL_TAGS.to_vec();
    tags.push(InspectorParts::TAG_SPEC);
    let module = parse_blueprint_with_tags(&source, &tags)
        .unwrap()
        .compile(&tags)
        .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let model_path = store.path("model");
    let rows_path = store.path("rows");
    assert!(store.set(
        model_path,
        fret_inspector::InspectorModel::new(DOC, vec![A]).to_value()
    ));
    assert!(store.set(rows_path, UiValue::List(Default::default())));
    let mut mount = module
        .mount(
            &mut tree,
            &mut store,
            "BoundsView",
            MountOptions::default().with(|o| o.track_changes = true),
        )
        .unwrap();
    let root = mount.named_node("inspector").unwrap();
    let mut parts =
        fret_inspector::ModelInspectorParts::attach(&tree, &store, &mount, root).unwrap();

    // Global tightened bounds stayed at [10.0, 80.0] even after looser [-50.0, 500.0].
    parts
        .publish(&mut controller, &targets, &mut tree, &mut store, &mut mount)
        .unwrap();
    let read_soft = |store: &DataStore| {
        let row = store.public_value(rows_path).unwrap().as_list().unwrap()[0]
            .as_object()
            .unwrap();
        let numeric = row["numeric"].as_object().unwrap();
        (numeric["soft_min"].as_f64(), numeric["soft_max"].as_f64())
    };
    assert_eq!(read_soft(&store), (Some(10.0), Some(80.0)));

    assert!(controller.remove_soft_bounds("size"));
    assert!(!controller.remove_soft_bounds("size"));

    // Schema-scoped bounds on SchemaA tighten monotonically and do NOT leak into SchemaB.
    assert!(controller.tighten_schema_soft_bounds(schema_a.clone(), "size", [20.0, 60.0]));
    assert!(controller.tighten_schema_soft_bounds(schema_a.clone(), "size", [10.0, 70.0]));
    assert!(!controller.tighten_schema_soft_bounds(schema_a.clone(), "size", [70.0, 80.0]));

    parts
        .publish(&mut controller, &targets, &mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(controller.schema(), Some(&schema_a));
    assert_eq!(read_soft(&store), (Some(20.0), Some(60.0)));

    // Switch selection to SchemaB: SchemaA's bounds must NOT leak.
    assert!(store.set(
        model_path,
        fret_inspector::InspectorModel::new(DOC, vec![B]).to_value()
    ));
    parts
        .publish(&mut controller, &targets, &mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(controller.schema(), Some(&schema_b));
    assert_eq!(read_soft(&store), (None, None));

    assert!(controller.remove_schema_soft_bounds(&schema_a, "size"));
    assert!(!controller.remove_schema_soft_bounds(&schema_a, "size"));
    controller.set_schema_soft_bounds(schema_b.clone(), "size", [5.0, 15.0]);
    controller.clear_schema_soft_bounds(&schema_b);
    controller.clear_soft_bounds();
}

#[test]
fn edit_receipt_and_history_sink_reject_malformed_edits_before_mutating() {
    let dup = DocumentEdit::new(
        "Dup",
        "x",
        vec![
            TargetEdit::new(
                target(A),
                EditValue::Field(1_i64.into()),
                EditValue::Field(2_i64.into()),
            ),
            TargetEdit::new(
                target(A),
                EditValue::Field(2_i64.into()),
                EditValue::Field(3_i64.into()),
            ),
        ],
    );
    let mismatched = DocumentEdit::new(
        "Mismatch",
        "x",
        vec![TargetEdit::new(
            target(A),
            EditValue::Field(1_i64.into()),
            EditValue::Override(Some(2_i64.into())),
        )],
    );
    assert_eq!(
        EditReceipt::try_new(dup.clone())
            .unwrap_err()
            .code()
            .as_str(),
        "edit.invalid"
    );
    assert_eq!(
        EditReceipt::try_new(mismatched.clone())
            .unwrap_err()
            .code()
            .as_str(),
        "edit.invalid"
    );

    struct CountingSink {
        calls: usize,
    }
    impl TransactionSink<DocumentEdit> for CountingSink {
        type Receipt = EditReceipt;
        type Rejection = WriteRejection;
        fn apply(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
            self.calls += 1;
            Ok(EditReceipt::new(edit))
        }
    }

    let mut history: EditHistory<DocumentEdit> = EditHistory::default();
    let mut inner = CountingSink { calls: 0 };
    {
        let mut sink = HistorySink::new(&mut history, &mut inner);
        assert_eq!(sink.apply(dup).unwrap_err().code().as_str(), "edit.invalid");
        assert_eq!(
            sink.apply(mismatched).unwrap_err().code().as_str(),
            "edit.invalid"
        );
    }
    assert_eq!(
        inner.calls, 0,
        "invalid edits must never reach the underlying sink"
    );
    assert_eq!(history.undo_len(), 0);
}

#[test]
fn reflected_document_undo_redo_rolls_back_on_mid_entry_failure() {
    let s = schema(
        "Item",
        vec![
            meta(
                "a",
                "A",
                FieldKind::Int {
                    min: None,
                    max: None,
                },
            ),
            meta(
                "b",
                "B",
                FieldKind::Int {
                    min: None,
                    max: None,
                },
            ),
        ],
    );
    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject::new(s, [("a", 1_i64.into()), ("b", 10_i64.into())]),
    );
    let mut history: EditHistory<DocumentEdit> = EditHistory::default();

    let edit_a = DocumentEdit::new(
        "Edit A",
        "a",
        vec![TargetEdit::new(
            target(A),
            EditValue::Field(1_i64.into()),
            EditValue::Field(2_i64.into()),
        )],
    );
    let edit_b = DocumentEdit::new(
        "Edit B",
        "b",
        vec![TargetEdit::new(
            target(A),
            EditValue::Field(10_i64.into()),
            EditValue::Field(20_i64.into()),
        )],
    );
    // Apply both and group them as one compound history entry.
    ReflectedSink::new(&mut targets)
        .apply(edit_a.clone())
        .unwrap();
    ReflectedSink::new(&mut targets)
        .apply(edit_b.clone())
        .unwrap();
    history.push_with(
        "Compound",
        [edit_a, edit_b],
        fret_inspector::MergeMode::Disable,
        true,
    );

    // Block writes to `a` so undo fails on the second step (after reversing `b`).
    targets.0.get_mut(&target(A)).unwrap().reject_path = Some("a".into());
    let err = ReflectedDocument::new(&mut targets, &mut history)
        .undo()
        .unwrap_err();
    assert_eq!(err.code().as_str(), "field.rejected");
    // `b` must be rolled back to 20 and history cursor unchanged.
    assert_eq!(targets.0[&target(A)].get_field("b"), Some(20_i64.into()));
    assert_eq!(targets.0[&target(A)].get_field("a"), Some(2_i64.into()));
    assert_eq!(history.undo_len(), 1);
    assert_eq!(history.redo_len(), 0);

    // Unblock `a` and verify full undo + redo round-trip.
    targets.0.get_mut(&target(A)).unwrap().reject_path = None;
    assert!(
        ReflectedDocument::new(&mut targets, &mut history)
            .undo()
            .unwrap()
    );
    assert_eq!(targets.0[&target(A)].get_field("a"), Some(1_i64.into()));
    assert_eq!(targets.0[&target(A)].get_field("b"), Some(10_i64.into()));
    assert!(
        ReflectedDocument::new(&mut targets, &mut history)
            .redo()
            .unwrap()
    );
    assert_eq!(targets.0[&target(A)].get_field("a"), Some(2_i64.into()));
    assert_eq!(targets.0[&target(A)].get_field("b"), Some(20_i64.into()));
}

#[test]
fn unicode_and_rtl_filter_and_map_keys() {
    let s = schema(
        "Localized",
        vec![
            meta(
                "pos",
                "位置 Position",
                FieldKind::Int {
                    min: None,
                    max: None,
                },
            ),
            meta(
                "rtl",
                "الموضع",
                FieldKind::Int {
                    min: None,
                    max: None,
                },
            ),
            meta(
                "hebrew",
                "צבע ראשי",
                FieldKind::Int {
                    min: None,
                    max: None,
                },
            ),
            meta(
                "labels",
                "Labels",
                FieldKind::Map {
                    key: Box::new(FieldKind::String),
                    value: Box::new(FieldKind::String),
                },
            ),
        ],
    );
    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject::new(
            s,
            [
                ("pos", 1_i64.into()),
                ("rtl", 2_i64.into()),
                ("hebrew", 3_i64.into()),
                ("labels", UiValue::Object(Default::default())),
            ],
        ),
    );
    let mut controller = InspectorController::default();
    controller.set_selection(DOC, [A]);
    controller.refresh(&targets);

    for (query, expected_path) in [("位置", "pos"), ("الموضع", "rtl"), ("צבע", "hebrew")]
    {
        controller.set_filter(query);
        let view = controller.view();
        assert_eq!(view.sections.len(), 1);
        assert_eq!(view.sections[0].fields().len(), 1);
        assert_eq!(
            view.sections[0].fields()[0].meta().path().as_str(),
            expected_path
        );
    }
    controller.set_filter("");

    for key in ["مفتاح", "键_1", "🎨"] {
        let draft = controller.begin_map_insert("labels").unwrap();
        assert!(controller.edit_map_key(draft, key));
        controller
            .commit_map_key(
                draft,
                Some("val".into()),
                &mut ReflectedSink::new(&mut targets),
            )
            .unwrap();
        controller.refresh(&targets);
    }
    let map = targets.0[&target(A)]
        .get_field("labels")
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(map.get("مفتاح"), Some(&UiValue::from("val")));
    assert_eq!(map.get("键_1"), Some(&UiValue::from("val")));
    assert_eq!(map.get("🎨"), Some(&UiValue::from("val")));
}

static STATIC_BENCH_SCHEMA: LazyLock<UiSchema> = LazyLock::new(|| {
    schema(
        "Steady",
        vec![
            meta(
                "weight",
                "Weight",
                FieldKind::Float {
                    min: Some(0.0),
                    max: Some(100.0),
                    drag_speed: 0.1,
                },
            ),
            meta(
                "count",
                "Count",
                FieldKind::UInt {
                    min: Some(0),
                    max: Some(99),
                },
            ),
            meta("enabled", "Enabled", FieldKind::Bool),
            meta(
                "mode",
                "Mode",
                FieldKind::Enum(vec!["Fast".into(), "Accurate".into()]),
            ),
            meta(
                "mesh",
                "Mesh",
                FieldKind::Asset {
                    types: vec!["Mesh".into()],
                },
            ),
            meta("tint", "Tint", FieldKind::Color),
            meta("pos", "Position", FieldKind::Vec3 { drag_speed: 0.1 }),
        ],
    )
});

struct SteadyObject {
    weight: f64,
    count: u64,
    enabled: bool,
    mode: UiValue,
    mesh: UiValue,
    tint: Color,
    pos: [f32; 3],
}

impl UiReflect for SteadyObject {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Borrowed(&STATIC_BENCH_SCHEMA)
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        match path {
            "weight" => Some(UiValue::F64(self.weight)),
            "count" => Some(UiValue::U64(self.count)),
            "enabled" => Some(UiValue::Bool(self.enabled)),
            "mode" => Some(self.mode.clone()),
            "mesh" => Some(self.mesh.clone()),
            "tint" => Some(UiValue::Color(self.tint)),
            "pos" => Some(UiValue::Vec3(self.pos)),
            _ => None,
        }
    }

    fn set_field(&mut self, _: &str, _: UiValue) -> bool {
        false
    }
}

struct SingleSteadyTarget(SteadyObject);

impl InspectorTargets for SingleSteadyTarget {
    fn resolve(&self, id: TargetRef) -> Option<&dyn UiReflect> {
        (id == target(A)).then_some(&self.0 as &dyn UiReflect)
    }

    fn resolve_mut(&mut self, id: TargetRef) -> Option<&mut dyn UiReflect> {
        (id == target(A)).then_some(&mut self.0 as &mut dyn UiReflect)
    }
}

#[test]
fn unchanged_inspector_refresh_allocates_zero_bytes() {
    let targets = SingleSteadyTarget(SteadyObject {
        weight: 42.0,
        count: 7,
        enabled: true,
        mode: UiValue::from("Fast"),
        mesh: UiValue::from("models/chair"),
        tint: Color::from_linear(0.5, 0.25, 0.1, 1.0),
        pos: [1.0, 2.0, 3.0],
    });
    let mut controller = InspectorController::default();
    controller.set_selection(DOC, [A]);
    // Warm up internal tables and scratch buffers.
    controller.refresh(&targets);
    controller.refresh(&targets);

    let alloc = allocation_counter::measure(|| {
        controller.refresh(&targets);
    });
    assert_eq!(alloc.bytes_total, 0);
}

#[test]
fn session_settles_pending_axes_when_publish_fails() {
    let model_defs = include_str!("../fixtures/inspector_model.fret");
    let model_defs = model_defs.strip_prefix("@fret(1)").unwrap_or(model_defs);
    let source = format!(
        "{}\n{}\n{}",
        include_str!("../fixtures/inspector_rows.fret"),
        model_defs,
        r#"
extern readonly model: InspectorModel
extern readonly rows: List<InspectorRow>
extern editors: List<InspectorFieldRow>

export component AxisHarness() {
    state query: String = ""
    reflection_inspector &inspector(
        model: model,
        rows: rows,
        editors: editors,
    ) {
        col {
            text_input &filter(value <=> query, w: 120px, h: 24px) as part filter
            col as part sections {
                for row, index in editors key row.id {
                    if row.role == "field" && row.kind == "bool" {
                        checkbox(
                            value <=> editors[index].bool_value,
                            inspector_row: row.id,
                            test_id: "flag_toggle",
                            w: 24px,
                            h: 24px,
                        ) {
                            frame(w: 24px, h: 24px) @wire(headless::Checkbox::Trigger) as part trigger
                        }
                    }
                }
            }
        }
    }
}
"#
    );

    let mut tags = CONTROL_TAGS.to_vec();
    tags.push(InspectorParts::TAG_SPEC);
    let module = parse_blueprint_with_tags(&source, &tags)
        .unwrap()
        .compile(&tags)
        .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let model_path = store.path("model");
    let rows_path = store.path("rows");
    let editors_path = store.path("editors");
    assert!(store.set(
        model_path,
        fret_inspector::InspectorModel::new(DOC, vec![A]).to_value()
    ));
    assert!(store.set(rows_path, UiValue::List(Default::default())));
    assert!(store.set(editors_path, UiValue::List(Default::default())));

    let mount = module
        .mount(
            &mut tree,
            &mut store,
            "AxisHarness",
            MountOptions::default().with(|o| o.track_changes = true),
        )
        .unwrap();
    let root = mount.named_node("inspector").unwrap();
    let mut controller = InspectorController::default();
    controller.set_selection(DOC, [A]);
    let mut session = InspectorSession::attach(&tree, &mut store, mount, root, controller).unwrap();
    let mut controls = BaseRuntime::default();
    controls
        .attach(&mut tree, &mut store, session.mount())
        .unwrap();

    let s = schema("Item", vec![meta("enabled", "Enabled", FieldKind::Bool)]);
    let mut targets = StoreTargets::default();
    targets.0.insert(
        target(A),
        DynamicObject::new(s, [("enabled", UiValue::Bool(false))]),
    );
    let mut history: EditHistory<DocumentEdit> = EditHistory::default();

    session
        .sync_document(
            &mut tree,
            &mut store,
            &ReflectedDocument::new(&mut targets, &mut history),
        )
        .unwrap();
    controls
        .flush(&mut tree, &mut store, session.mount_mut())
        .unwrap();
    let mut text = TextLayoutCache::new();
    tree.layout(LayoutPass::new(ViewportMetrics::new([300.0, 200.0])).with_text(&mut text, 1.0));

    let surface = session.mount().root();
    let toggle_node = session
        .mount()
        .live_nodes()
        .find(|&n| controls.control(n).is_some())
        .expect("expected live checkbox control");
    let control_id = controls.control(toggle_node).unwrap();
    let trigger_node = controls
        .state(control_id)
        .unwrap()
        .part(PartId("trigger"))
        .unwrap();
    assert!(tree.set_focus_for_seat(surface, SeatId::PRIMARY, trigger_node));

    struct DocWrapper<'a>(&'a mut StoreTargets, &'a mut EditHistory<DocumentEdit>);
    impl InspectorDocument for DocWrapper<'_> {
        fn targets(&self) -> &dyn InspectorTargets {
            self.0
        }
        fn apply_edit(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
            ReflectedDocument::new(self.0, self.1).apply_edit(edit)
        }
    }

    for event in [
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
            repeat: false,
        },
        InputEvent::KeyUp {
            stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
        },
    ] {
        let _ = controls.dispatch(&mut tree, &mut store, surface, event, Default::default());
    }
    let batch = store
        .publish_frame(&mut tree, [session.mount_mut()])
        .unwrap();
    let commit = batch
        .actions()
        .iter()
        .find(|a| a.edit_phase() == Some(EditPhase::Commit))
        .cloned()
        .expect("expected a commit action");
    assert_eq!(
        controls.state(control_id).unwrap().draft_phase(),
        Some(DraftPhase::Settling)
    );
    assert!(controls.state(control_id).unwrap().issue().is_none());

    // Mark `model` as Secret so `publish_document` fails when `publish_refreshed` tries to set `model`,
    // while `handle_published_action` still processes the committed edit on `editors`.
    assert!(store.set_privacy(model_path, fret_data::PathPrivacy::Secret));
    let err = session.handle_action_with_document(
        &mut tree,
        &mut store,
        &mut controls,
        &commit,
        &mut DocWrapper(&mut targets, &mut history),
    );
    assert!(matches!(err, Err(InspectorSkinError::Port("model"))));
    // Even though `publish_document` returned Err, the pending axis MUST be acknowledged/settled!
    assert_eq!(
        controls.state(control_id).unwrap().draft_phase(),
        Some(DraftPhase::Editing),
        "pending_axes must be settled even when publish_document fails"
    );
    assert!(matches!(
        controls.state(control_id).unwrap().issue(),
        Some(WriteIssue::Rejected(issue)) if issue.code().as_str() == "edit.publish_failed"
    ));
}
