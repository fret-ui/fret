use std::{borrow::Cow, collections::BTreeMap};

use fret_core::{EditMode, value::VectorChannel};
use fret_data::{FieldKind, FieldMeta, UiReflect, UiSchema, UiValue, reflect::SmolStr};
use fret_inspector::{
    DocumentEdit, DocumentId, EditHistory, HistorySink, InspectorController, InspectorTargets,
    ListEdit, ReflectedDocument, ReflectedSink, SchemaId, TargetId, TargetRef,
    asset::{AssetAssignment, AssetCatalog, AssetId, AssetInfo, asset_drag_payload},
    color::{ColorNumber, ColorPicker, ColorPlane, ColorReadout},
};
use fret_render::{Color, color::Gamut};

use crate::MAX_INPUT_BYTES;

/// Summary of one deterministic `fret-inspector` stateful fuzz pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct InspectorStatefulReport {
    pub controller_ops: usize,
    pub undo_redos: usize,
    pub soft_bound_checks: usize,
    pub color_ops: usize,
    pub asset_ops: usize,
    pub filter_ops: usize,
}

const DOC: DocumentId = DocumentId(1);
const ID_A1: TargetId = TargetId(1);
const ID_A2: TargetId = TargetId(2);
const ID_B1: TargetId = TargetId(3);
const ID_MISSING: TargetId = TargetId(999);
const TARGET_A1: TargetRef = TargetRef {
    document: DOC,
    target: ID_A1,
};
const TARGET_A2: TargetRef = TargetRef {
    document: DOC,
    target: ID_A2,
};
const TARGET_B1: TargetRef = TargetRef {
    document: DOC,
    target: ID_B1,
};

#[derive(Clone)]
struct FuzzObject {
    schema: UiSchema,
    fields: BTreeMap<SmolStr, UiValue>,
    read_only: Option<SmolStr>,
}

impl FuzzObject {
    fn schema_a() -> UiSchema {
        UiSchema::new(
            "FuzzNodeA".into(),
            vec![
                FieldMeta::new(
                    "count".into(),
                    "Count".into(),
                    FieldKind::UInt {
                        min: Some(0),
                        max: Some(1_000),
                    },
                ),
                FieldMeta::new(
                    "gain".into(),
                    "Gain".into(),
                    FieldKind::Float {
                        min: Some(-100.0),
                        max: Some(100.0),
                        drag_speed: 0.25,
                    },
                ),
                FieldMeta::new(
                    "pos".into(),
                    "Position".into(),
                    FieldKind::Vec3 { drag_speed: 0.5 },
                ),
                FieldMeta::new("tint".into(), "Tint".into(), FieldKind::Color),
                FieldMeta::new(
                    "mesh".into(),
                    "Mesh".into(),
                    FieldKind::Asset {
                        types: vec!["Mesh".into()],
                    },
                ),
                FieldMeta::new(
                    "opt_tag".into(),
                    "Optional Tag".into(),
                    FieldKind::Optional(Box::new(FieldKind::String)),
                ),
                FieldMeta::new(
                    "items".into(),
                    "Items".into(),
                    FieldKind::List(Box::new(FieldKind::Int {
                        min: Some(-50),
                        max: Some(50),
                    })),
                ),
                FieldMeta::new(
                    "props".into(),
                    "Properties".into(),
                    FieldKind::Map {
                        key: Box::new(FieldKind::String),
                        value: Box::new(FieldKind::Float {
                            min: Some(-1000.0),
                            max: Some(1000.0),
                            drag_speed: 0.1,
                        }),
                    },
                ),
            ],
        )
    }

    fn schema_b() -> UiSchema {
        UiSchema::new(
            "FuzzNodeB".into(),
            vec![
                FieldMeta::new(
                    "count".into(),
                    "Count".into(),
                    FieldKind::UInt {
                        min: Some(0),
                        max: Some(500),
                    },
                ),
                FieldMeta::new(
                    "gain".into(),
                    "Gain".into(),
                    FieldKind::Float {
                        min: Some(-50.0),
                        max: Some(50.0),
                        drag_speed: 0.25,
                    },
                ),
                FieldMeta::new(
                    "opt_tag".into(),
                    "Optional Tag".into(),
                    FieldKind::Optional(Box::new(FieldKind::String)),
                ),
                FieldMeta::new(
                    "items".into(),
                    "Items".into(),
                    FieldKind::List(Box::new(FieldKind::Int {
                        min: Some(-50),
                        max: Some(50),
                    })),
                ),
                FieldMeta::new("extra_flag".into(), "Extra Flag".into(), FieldKind::Bool),
            ],
        )
    }

    fn new_a(seed: u8) -> Self {
        let mut map = BTreeMap::new();
        map.insert(SmolStr::from("alpha"), UiValue::F64(1.0));
        Self {
            schema: Self::schema_a(),
            fields: BTreeMap::from([
                ("count".into(), UiValue::U64(u64::from(seed))),
                ("gain".into(), UiValue::F64(f64::from(seed) * 0.25)),
                ("pos".into(), UiValue::Vec3([1.0, 2.0, 3.0])),
                (
                    "tint".into(),
                    UiValue::Color(Color::from_linear(0.4, 0.5, 0.6, 1.0)),
                ),
                ("mesh".into(), UiValue::from("models/chair")),
                (
                    "opt_tag".into(),
                    if seed & 1 == 0 {
                        UiValue::from("tag")
                    } else {
                        UiValue::Null
                    },
                ),
                (
                    "items".into(),
                    UiValue::List([UiValue::I64(1), UiValue::I64(2)].into()),
                ),
                ("props".into(), UiValue::Object(map.into())),
            ]),
            read_only: None,
        }
    }

    fn new_b(seed: u8) -> Self {
        Self {
            schema: Self::schema_b(),
            fields: BTreeMap::from([
                ("count".into(), UiValue::U64(u64::from(seed % 100))),
                ("gain".into(), UiValue::F64(-2.5)),
                ("opt_tag".into(), UiValue::Null),
                ("items".into(), UiValue::List([UiValue::I64(5)].into())),
                ("extra_flag".into(), UiValue::Bool(seed & 1 != 0)),
            ]),
            read_only: (seed & 2 != 0).then(|| "count".into()),
        }
    }
}

impl UiReflect for FuzzObject {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Owned(self.schema.clone())
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        if let Some(value) = self.fields.get(path) {
            return Some(value.clone());
        }
        if let Some((base, rest)) = path.split_once('[') {
            let (idx_str, tail) = rest.split_once(']')?;
            let list = self.fields.get(base)?.as_list()?;
            let item = list.get(idx_str.parse::<usize>().ok()?)?;
            return tail.is_empty().then(|| item.clone());
        }
        if let Some((base, key)) = path.split_once('.') {
            return self.fields.get(base)?.as_object()?.get(key).cloned();
        }
        None
    }

    fn set_field(&mut self, path: &str, value: UiValue) -> bool {
        if self.read_only.as_deref() == Some(path) {
            return false;
        }
        if self.fields.contains_key(path) {
            self.fields.insert(path.into(), value);
            return true;
        }
        if let Some((base, rest)) = path.split_once('[')
            && let Some((idx_str, tail)) = rest.split_once(']')
            && tail.is_empty()
            && let Ok(idx) = idx_str.parse::<usize>()
            && let Some(UiValue::List(list)) = self.fields.get_mut(base)
            && idx < list.len()
        {
            let mut next = list.to_vec();
            next[idx] = value;
            *list = next.into();
            return true;
        }
        if let Some((base, key)) = path.split_once('.')
            && let Some(UiValue::Object(obj)) = self.fields.get_mut(base)
        {
            let mut next = (**obj).clone();
            next.insert(key.into(), value);
            *obj = next.into();
            return true;
        }
        false
    }

    fn read_only_reason(&self, path: &str) -> Option<SmolStr> {
        (self.read_only.as_deref() == Some(path)).then(|| "read-only in fuzz target".into())
    }
}

struct FuzzTargets {
    objects: BTreeMap<TargetRef, FuzzObject>,
}

impl FuzzTargets {
    fn new(seed: u8) -> Self {
        Self {
            objects: BTreeMap::from([
                (TARGET_A1, FuzzObject::new_a(seed)),
                (TARGET_A2, FuzzObject::new_a(seed.wrapping_add(7))),
                (TARGET_B1, FuzzObject::new_b(seed)),
            ]),
        }
    }
}

impl InspectorTargets for FuzzTargets {
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect> {
        self.objects.get(&target).map(|obj| obj as &dyn UiReflect)
    }

    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
        self.objects
            .get_mut(&target)
            .map(|obj| obj as &mut dyn UiReflect)
    }
}

fn adversarial_f64(byte: u8) -> f64 {
    match byte % 10 {
        0 => 0.0,
        1 => -0.0,
        2 => f64::NAN,
        3 => f64::INFINITY,
        4 => f64::NEG_INFINITY,
        5 => f64::from_bits(1),
        6 => -f64::from_bits(1),
        7 => f64::MIN_POSITIVE,
        8 => -99.5,
        _ => f64::from(byte) - 128.0,
    }
}

const UNICODE_FILTERS: &[&str] = &[
    "",
    "count",
    "GAIN",
    "שלום",
    "العربية",
    "\u{202E}RTL\u{202C}",
    "👨‍👩‍👧‍👦e\u{0301}",
    "日本語プロパ",
    "opt_tag",
];

fn fuzz_color_picker(input: &[u8]) -> usize {
    let mut ops = 0usize;
    let initial = Color::from_linear(0.25, 0.5, 0.75, 1.0);
    let mut picker = if input[0] & 1 == 0 {
        ColorPicker::new(initial).expect("valid linear color")
    } else {
        ColorPicker::new_oklch(initial).expect("valid oklch color")
    };
    picker.set_reference_background(Some(Color::from_linear(0.1, 0.1, 0.1, 1.0)));

    let hex_samples = [
        "#000",
        "#fff",
        "#f0a",
        "#123456",
        "#12345678",
        "  #abcdef  ",
        "#ZZZZZZ",
        "",
        "#12",
        "not-a-color",
        "שלום",
    ];

    for chunk in input.chunks(4).take(48) {
        let op = chunk[0] % 9;
        let a = chunk.get(1).copied().unwrap_or(0);
        let b = chunk.get(2).copied().unwrap_or(0);
        let c = chunk.get(3).copied().unwrap_or(0);
        match op {
            0 => {
                picker.set_plane(if a & 1 == 0 {
                    ColorPlane::Sv
                } else {
                    ColorPlane::Okhsl
                });
            }
            1 => {
                picker.set_oklch(a & 1 != 0);
            }
            2 => {
                picker.set_readout(match a % 3 {
                    0 => ColorReadout::Linear,
                    1 => ColorReadout::Srgb,
                    _ => ColorReadout::Hex,
                });
            }
            3 => {
                // Directly exercise set_coordinates + to_okhsl/to_hsv readback.
                let coords = [
                    adversarial_f64(a) * 3.0,
                    adversarial_f64(b) * 0.01,
                    adversarial_f64(c) * 0.01,
                ];
                let _ = picker.set_coordinates(coords);
            }
            4 => {
                // Exercise commit_hex with both curated edge cases and raw UTF-8 slices.
                if a & 1 == 0 {
                    let _ = picker.commit_hex(hex_samples[usize::from(a >> 1) % hex_samples.len()]);
                } else {
                    let start = usize::from(b) % input.len();
                    let end = (start + usize::from(c % 16)).min(input.len());
                    let text = String::from_utf8_lossy(&input[start..end]);
                    let _ = picker.commit_hex(&text);
                }
            }
            5 => {
                let field = match a % 8 {
                    0 => ColorNumber::Hue,
                    1 => ColorNumber::Saturation,
                    2 => ColorNumber::Tone,
                    3 => ColorNumber::Red,
                    4 => ColorNumber::Green,
                    5 => ColorNumber::Blue,
                    6 => ColorNumber::Alpha,
                    _ => ColorNumber::Exposure,
                };
                let value = match b % 5 {
                    0 => f64::NAN,
                    1 => f64::INFINITY,
                    2 => f64::NEG_INFINITY,
                    3 => f64::from_bits(1),
                    _ => adversarial_f64(c),
                };
                let _ = picker.set_number(field, value);
            }
            6 => {
                let gamut = if a & 1 == 0 {
                    Gamut::Srgb
                } else {
                    Gamut::DisplayP3
                };
                let _ = picker.map_gamut(gamut);
            }
            7 => {
                let view = picker.wide_view();
                let rtl = a & 1 != 0;
                let marker = view.marker(rtl);
                let cusp = view.cusp(Gamut::Srgb, rtl);
                let boundary = view.boundary(
                    Gamut::DisplayP3,
                    (f64::from(b) / 255.0).clamp(0.0, 1.0),
                    rtl,
                );
                let _ = view.contrast();
                let _ = view.suggest_lightness(Gamut::Srgb, 4.5, Some(60.0));
                assert!(marker.iter().all(|v| v.is_finite()));
                assert!(cusp.iter().all(|v| v.is_finite()));
                assert!(boundary.iter().all(|v| v.is_finite()));
            }
            _ => {
                picker.save_current();
                picker.remember_current();
                let _ = picker.hex_preview();
            }
        }
        // Invariant: linear color and coordinates (including OKHSL via `to_okhsl`) stay finite.
        let linear = picker.linear();
        assert!(
            linear.r.is_finite()
                && linear.g.is_finite()
                && linear.b.is_finite()
                && linear.a.is_finite()
                && (0.0..=1.0).contains(&linear.a),
            "ColorPicker linear color must remain finite with valid alpha: {linear:?}"
        );
        let prev_plane = picker.plane();
        let prev_oklch = picker.is_oklch();
        picker.set_plane(ColorPlane::Okhsl);
        let okhsl = picker.coordinates();
        assert!(
            okhsl.iter().all(|v| v.is_finite()),
            "to_okhsl produced non-finite coordinates {okhsl:?} for {linear:?}"
        );
        picker.set_plane(prev_plane);
        picker.set_oklch(prev_oklch);
        ops += 1;
    }
    ops
}

fn build_catalog() -> AssetCatalog {
    AssetCatalog::new([
        AssetInfo::new(AssetId(1), "models/chair", "Chair", "Mesh"),
        AssetInfo::new(AssetId(2), "models/table", "Table שלום", "Mesh"),
        AssetInfo::new(AssetId(3), "materials/glass", "Glass", "Material"),
    ])
    .expect("initial catalog valid")
}

/// Fuzzes `InspectorController` + `ReflectedSink` + `EditHistory` + `ColorPicker` + `AssetCatalog`
/// across heterogeneous multi-select, `UInt`/List/Map/Optional mutations, `NaN`/`±Inf`/subnormals,
/// soft-bounds monotonicity, OKHSL/hex color conversions, and Unicode/RTL filtering.
pub fn inspector_stateful(input: &[u8]) -> Option<InspectorStatefulReport> {
    if input.is_empty() || input.len() > MAX_INPUT_BYTES {
        return None;
    }

    let mut targets = FuzzTargets::new(input[0]);
    let mut history: EditHistory<DocumentEdit> = EditHistory::default();
    let mut catalog = build_catalog();
    let mut controller = InspectorController::default();
    controller.set_selection(DOC, [ID_A1]);
    controller.refresh(&targets);

    let mut report = InspectorStatefulReport::default();
    let mut active_map_drafts = Vec::new();
    let mut current_soft_bounds: Option<[f64; 2]> = None;

    for chunk in input.chunks(4).take(64) {
        let op = chunk[0] % 13;
        let a = chunk.get(1).copied().unwrap_or(0);
        let b = chunk.get(2).copied().unwrap_or(0);
        let c = chunk.get(3).copied().unwrap_or(0);

        match op {
            0 => {
                // Switch selection including heterogeneous multi-select & missing targets.
                match a % 6 {
                    0 => controller.set_selection(DOC, [ID_A1]),
                    1 => controller.set_selection(DOC, [ID_A1, ID_A2]),
                    2 => controller.set_selection(DOC, [ID_A1, ID_B1]),
                    3 => controller.set_selection(DOC, [ID_A1, ID_A2, ID_B1]),
                    4 => controller.set_selection(DOC, [ID_A1, ID_MISSING]),
                    _ => controller.clear_selection(),
                }
                controller.refresh(&targets);
                report.controller_ops += 1;
            }
            1 => {
                // UInt mutations (including u64::MAX, 0, negative I64, NaN).
                let value = match a % 6 {
                    0 => UiValue::U64(0),
                    1 => UiValue::U64(u64::from(b)),
                    2 => UiValue::U64(u64::MAX),
                    3 => UiValue::I64(-1),
                    4 => UiValue::F64(f64::NAN),
                    _ => UiValue::from("bad-uint"),
                };
                let mut reflected = ReflectedSink::new(&mut targets);
                let mut sink = HistorySink::new(&mut history, &mut reflected);
                let _ = controller.write_field("count", None, value, &mut sink);
                report.controller_ops += 1;
            }
            2 => {
                // Float & Vec3 mutations with NaN/±Inf/subnormals in Absolute and Relative modes.
                let val = adversarial_f64(a);
                let mode = match b % 3 {
                    0 => EditMode::Absolute(UiValue::F64(val)),
                    1 => EditMode::RelativeDelta(val),
                    _ => EditMode::ScaleRatio(val),
                };
                let path = if b & 2 == 0 { "gain" } else { "pos" };
                let channel = if path == "pos" {
                    Some(match c % 3 {
                        0 => VectorChannel::X,
                        1 => VectorChannel::Y,
                        _ => VectorChannel::Z,
                    })
                } else {
                    None
                };
                let mut reflected = ReflectedSink::new(&mut targets);
                let mut sink = HistorySink::new(&mut history, &mut reflected);
                let _ = controller.apply_field_mode(path, channel, mode, &mut sink);
                report.controller_ops += 1;
            }
            3 => {
                // Optional presence mutations.
                let present = a & 1 != 0;
                let payload = match b % 3 {
                    0 => None,
                    1 => Some(UiValue::from("custom-opt")),
                    _ => Some(UiValue::I64(42)), // mismatched type -> must reject cleanly
                };
                let mut reflected = ReflectedSink::new(&mut targets);
                let mut sink = HistorySink::new(&mut history, &mut reflected);
                let _ = controller.set_optional("opt_tag", present, payload, &mut sink);
                report.controller_ops += 1;
            }
            4 => {
                // List mutations: Add, AddDefault, Remove, Move (including out-of-bounds).
                let edit = match a % 5 {
                    0 => ListEdit::Add(UiValue::I64(i64::from(b as i8))),
                    1 => ListEdit::AddDefault,
                    2 => ListEdit::Remove(usize::from(b % 6)),
                    3 => ListEdit::Move {
                        from: usize::from(b % 5),
                        to: usize::from(c % 5),
                    },
                    _ => ListEdit::Add(UiValue::from("wrong-elem-type")),
                };
                let mut reflected = ReflectedSink::new(&mut targets);
                let mut sink = HistorySink::new(&mut history, &mut reflected);
                let _ = controller.edit_list("items", edit, &mut sink);
                report.controller_ops += 1;
            }
            5 => {
                // Map insert / edit / commit / cancel / remove with Unicode & empty keys.
                match a % 4 {
                    0 => {
                        if let Ok(id) = controller.begin_map_insert("props") {
                            let key = match b % 5 {
                                0 => "",
                                1 => "alpha",
                                2 => "beta",
                                3 => "مفتاح",
                                _ => "key_🌍",
                            };
                            let _ = controller.edit_map_key(id, key);
                            active_map_drafts.push(id);
                        }
                    }
                    1 => {
                        if let Some(&id) = active_map_drafts.last() {
                            let initial = Some(UiValue::F64(adversarial_f64(b)));
                            let mut reflected = ReflectedSink::new(&mut targets);
                            let mut sink = HistorySink::new(&mut history, &mut reflected);
                            let _ = controller.commit_map_key(id, initial, &mut sink);
                        }
                    }
                    2 => {
                        if let Some(id) = active_map_drafts.pop() {
                            let _ = controller.cancel_map_key(id);
                        }
                    }
                    _ => {
                        if let Some(id) = active_map_drafts.pop() {
                            let mut reflected = ReflectedSink::new(&mut targets);
                            let mut sink = HistorySink::new(&mut history, &mut reflected);
                            let _ = controller.remove_map_key(id, &mut sink);
                        }
                    }
                }
                report.controller_ops += 1;
            }
            6 => {
                // Soft-bounds monotonicity checks (global + schema-scoped).
                let candidate = match a % 8 {
                    0 => [f64::NAN, 10.0],
                    1 => [-10.0, f64::INFINITY],
                    2 => [20.0, -5.0], // inverted
                    3 => [-100.0, 100.0],
                    4 => [-25.0, 25.0],
                    5 => [-5.0, 5.0],
                    6 => [50.0, 60.0], // disjoint from [-5, 5]
                    _ => [f64::from_bits(1), 1.0],
                };
                if b & 1 == 0 {
                    controller.set_soft_bounds("gain", candidate);
                    if candidate[0].is_finite()
                        && candidate[1].is_finite()
                        && candidate[0] <= candidate[1]
                    {
                        current_soft_bounds = Some(candidate);
                    }
                } else {
                    let tightened = controller.tighten_soft_bounds("gain", candidate);
                    let valid = candidate[0].is_finite()
                        && candidate[1].is_finite()
                        && candidate[0] <= candidate[1];
                    if !valid {
                        assert!(
                            !tightened,
                            "tighten_soft_bounds must reject invalid bounds {candidate:?}"
                        );
                    } else if let Some(prev) = current_soft_bounds {
                        let lo = prev[0].max(candidate[0]);
                        let hi = prev[1].min(candidate[1]);
                        if lo > hi {
                            assert!(
                                !tightened,
                                "tighten_soft_bounds must reject disjoint bounds {candidate:?} vs {prev:?}"
                            );
                        } else {
                            assert!(tightened);
                            assert!(lo >= prev[0] && hi <= prev[1]);
                            current_soft_bounds = Some([lo, hi]);
                        }
                    } else {
                        assert!(tightened);
                        current_soft_bounds = Some(candidate);
                    }
                }
                let schema_id = SchemaId("FuzzNodeA".into());
                let _ = controller.tighten_schema_soft_bounds(schema_id.clone(), "gain", candidate);
                if c & 7 == 7 {
                    controller.clear_soft_bounds();
                    current_soft_bounds = None;
                }
                report.soft_bound_checks += 1;
            }
            7 => {
                // Undo / redo through ReflectedDocument.
                let mut doc = ReflectedDocument::new(&mut targets, &mut history);
                if a & 1 == 0 {
                    let _ = doc.undo();
                } else {
                    let _ = doc.redo();
                }
                // Re-sync controller reflection after history mutation.
                controller.refresh(&targets);
                report.undo_redos += 1;
            }
            8 => {
                // Unicode / RTL filter queries.
                if a & 1 == 0 {
                    controller
                        .set_filter(UNICODE_FILTERS[usize::from(a >> 1) % UNICODE_FILTERS.len()]);
                } else {
                    let start = usize::from(b) % input.len();
                    let end = (start + usize::from(c % 24)).min(input.len());
                    let text = String::from_utf8_lossy(&input[start..end]);
                    controller.set_filter(text.as_ref());
                }
                let _ = controller.view();
                report.filter_ops += 1;
            }
            9 => {
                // AssetCatalog mutations, queries, and controller asset assignment.
                let mesh_field = FieldKind::Asset {
                    types: vec!["Mesh".into()],
                };
                match a % 5 {
                    0 => {
                        let id = AssetId(u64::from(b % 8) + 1);
                        let _ = catalog.upsert(AssetInfo::new(
                            id,
                            format!("models/item_{}", id.0),
                            format!("Item {} العربية", id.0),
                            if c & 1 == 0 { "Mesh" } else { "Material" },
                        ));
                    }
                    1 => {
                        let _ = catalog.remove(AssetId(u64::from(b % 8) + 1));
                    }
                    2 => {
                        let query = UNICODE_FILTERS[usize::from(b) % UNICODE_FILTERS.len()];
                        let _count = catalog.query(&mesh_field, query).count();
                    }
                    3 => {
                        let assignment = match b % 4 {
                            0 => AssetAssignment::Clear,
                            1 => AssetAssignment::Set(AssetId(1)),
                            2 => AssetAssignment::Set(AssetId(3)), // incompatible Material
                            _ => AssetAssignment::Set(AssetId(99)), // missing
                        };
                        let mut reflected = ReflectedSink::new(&mut targets);
                        let mut sink = HistorySink::new(&mut history, &mut reflected);
                        let _ = controller.assign_asset("mesh", &catalog, assignment, &mut sink);
                    }
                    _ => {
                        let _ = catalog.reference_state(&mesh_field, "models/chair");
                        let _ = catalog.validate_reference(&mesh_field, "models/missing");
                        let _ = asset_drag_payload(AssetId(u64::from(b)));
                    }
                }
                report.asset_ops += 1;
            }
            10 => {
                // Apply a ColorPicker value onto the selected color field.
                if let Ok(mut picker) = ColorPicker::new(Color::from_linear(0.2, 0.3, 0.4, 1.0)) {
                    let _ = picker.set_coordinates([f64::from(a), 0.5, 0.5]);
                    let mut reflected = ReflectedSink::new(&mut targets);
                    let mut sink = HistorySink::new(&mut history, &mut reflected);
                    let _ = controller.apply_color("tint", &picker, &mut sink);
                }
                report.controller_ops += 1;
            }
            11 => {
                // Verify favorites / driven flags / view projection stay panic-free.
                let schema_id = SchemaId("FuzzNodeA".into());
                let _ = controller.toggle_favorite(schema_id, "gain");
                controller.set_field_driven("gain", a & 1 != 0);
                let _ = controller.view();
                report.controller_ops += 1;
            }
            _ => {
                let _ = controller.view();
                report.controller_ops += 1;
            }
        }
        controller.refresh(&targets);
    }

    // Invariant: reflected Float/Vec3/Color values on all live objects remain finite.
    for obj in targets.objects.values() {
        if let Some(UiValue::F64(gain)) = obj.fields.get("gain") {
            assert!(gain.is_finite(), "non-finite gain landed in target: {gain}");
        }
        if let Some(UiValue::Vec3(pos)) = obj.fields.get("pos") {
            assert!(
                pos.iter().all(|v| v.is_finite()),
                "non-finite Vec3 landed in target: {pos:?}"
            );
        }
        if let Some(UiValue::Color(c)) = obj.fields.get("tint") {
            assert!(
                c.r.is_finite() && c.g.is_finite() && c.b.is_finite() && c.a.is_finite(),
                "non-finite Color landed in target: {c:?}"
            );
        }
    }

    report.color_ops = fuzz_color_picker(input);
    Some(report)
}
