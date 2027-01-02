use std::collections::{BTreeMap, BTreeSet};

use fret_core::layout::Length;
use fret_data::{
    ActionWireEnvelope, DataStore, UiValue,
    blueprint::type_table::{
        NULLABLE_TYPE_BIT, NominalTypeKind, TY_ANGLE_ID, TY_ASSET_CUE_ID, TY_ASSET_CURSOR_ID,
        TY_ASSET_FONT_ID, TY_ASSET_ICON_ID, TY_ASSET_IMAGE_ID, TY_BOOL_ID, TY_COLOR_ID,
        TY_DURATION_ID, TY_INT_ID, TY_LENGTH_ID, TY_LINE_HEIGHT_ID, TY_NUMBER_ID, TY_RATIO_ID,
        TY_RATIO_SCALE_ID, TY_SIZE_SPEC_ID, TY_STRING_ID, TY_TRACK_SIZE_ID, TY_U64_ID,
    },
    patch::CompiledModule,
    runtime::{BundleExtern, FretBundle},
};
use fret_render::Color;
use serde_json::{Map, Value};

use super::CliResult;

const MAX_DEPTH: usize = 48;

pub(super) fn host_path(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('$') && path != "ui.input.device"
}

pub(super) fn install(
    store: &mut DataStore,
    compiled: &CompiledModule,
    data: Option<&Value>,
) -> CliResult<BTreeSet<String>> {
    let values = data
        .map(|value| {
            value
                .as_object()
                .ok_or("preview data must be a JSON object")
        })
        .transpose()?;
    let Some(bundle) = compiled.bundle() else {
        return if values.is_some() {
            Err("preview data requires verified extern metadata".into())
        } else {
            Ok(BTreeSet::new())
        };
    };
    let externs: BTreeMap<_, _> = bundle
        .externs()
        .map_err(|error| format!("preview extern metadata is unavailable: {error}"))?
        .into_iter()
        .filter(|external| host_path(external.name()))
        .map(|external| (external.name(), external))
        .collect();
    let decoder = Decoder { bundle, compiled };
    let mut supplied = BTreeMap::new();
    if let Some(values) = values {
        decoder.decode_paths(&externs, values, "", 0, &mut supplied)?;
    }
    for (name, external) in &externs {
        let path = store.path(name);
        if !supplied.contains_key(*name)
            && decoder.required_bool(external.type_id())
            && store.get(path).is_none_or(|value| value == &UiValue::Null)
        {
            let _ = store.set(path, UiValue::Bool(false));
        }
    }
    let mut names = BTreeSet::new();
    for (name, value) in supplied {
        let path = store.path(&name);
        let _ = store.set(path, value);
        if externs.contains_key(name.as_str()) {
            names.insert(name);
        }
    }
    Ok(names)
}

fn is_parent(prefix: &str, name: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|suffix| suffix.starts_with('.'))
}

fn invalid(path: &str, expectation: &str) -> Box<dyn std::error::Error> {
    format!("preview data {path:?}: {expectation}").into()
}

fn check_depth(path: &str, depth: usize) -> CliResult<()> {
    if depth >= MAX_DEPTH {
        return Err(invalid(path, "maximum fixture nesting depth exceeded"));
    }
    Ok(())
}

struct Decoder<'a> {
    bundle: &'a FretBundle,
    compiled: &'a CompiledModule,
}

impl Decoder<'_> {
    fn decode_paths(
        &self,
        externs: &BTreeMap<&str, BundleExtern<'_>>,
        values: &Map<String, Value>,
        prefix: &str,
        depth: usize,
        supplied: &mut BTreeMap<String, UiValue>,
    ) -> CliResult<()> {
        check_depth(prefix, depth)?;
        for (key, value) in values {
            let name = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            let next_depth = depth + 1;
            let ty = if let Some(external) = externs.get(name.as_str()) {
                external.type_id()
            } else if externs.keys().any(|external| is_parent(&name, external)) {
                let object = value
                    .as_object()
                    .ok_or_else(|| invalid(&name, "expected an object containing extern paths"))?;
                self.decode_paths(externs, object, &name, next_depth, supplied)?;
                continue;
            } else if let Some(parent) = externs
                .values()
                .filter(|external| is_parent(external.name(), &name))
                .max_by_key(|external| external.name().len())
            {
                let mut fields = name[parent.name().len() + 1..].split('.');
                let ty = fields.try_fold(parent.type_id(), |ty, field| self.field_type(ty, field));
                ty.ok_or_else(|| invalid(&name, "no reflected field with this host path"))?
            } else {
                return Err(invalid(&name, "no reflected extern with this host path"));
            };
            if supplied.contains_key(&name)
                || name
                    .match_indices('.')
                    .any(|(index, _)| supplied.contains_key(&name[..index]))
                || supplied
                    .range(format!("{name}.")..)
                    .next()
                    .is_some_and(|(other, _)| is_parent(&name, other))
            {
                return Err(invalid(
                    &name,
                    "conflicting assignments to the same host path",
                ));
            }
            supplied.insert(name.clone(), self.decode(ty, value, &name, next_depth)?);
        }
        Ok(())
    }

    fn field_type(&self, ty: u16, field: &str) -> Option<u16> {
        let ty = ty & !NULLABLE_TYPE_BIT;
        if self.bundle.nominal_kind(ty) != Some(NominalTypeKind::Struct) {
            return None;
        }
        let index = (0..self.bundle.child_count(ty)?)
            .find(|&index| self.member_name(ty, index) == Some(field))?;
        self.bundle.child_type(ty, index)
    }

    fn member_name(&self, ty: u16, index: u16) -> Option<&str> {
        self.compiled.documents().authored_type_member(ty, index)
    }

    fn required_bool(&self, ty: u16) -> bool {
        ty == TY_BOOL_ID
    }

    fn decode(&self, ty: u16, value: &Value, path: &str, depth: usize) -> CliResult<UiValue> {
        check_depth(path, depth)?;
        let base = ty & !NULLABLE_TYPE_BIT;
        if value.is_null() && ty != base {
            return Ok(UiValue::Null);
        }
        let kind = self.bundle.nominal_kind(base);
        if value.is_null() {
            return Err(invalid(path, "null is only valid for a nullable type"));
        }
        if kind == Some(NominalTypeKind::List) {
            let items = value
                .as_array()
                .ok_or_else(|| invalid(path, "expected a list"))?;
            let child = self
                .bundle
                .child_type(base, 0)
                .ok_or_else(|| invalid(path, "missing reflected list element type"))?;
            return items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    self.decode(child, item, &format!("{path}[{index}]"), depth + 1)
                })
                .collect::<CliResult<Vec<_>>>()
                .map(|items| UiValue::List(items.into()));
        }
        if kind == Some(NominalTypeKind::Tuple) {
            let arity = self
                .bundle
                .child_count(base)
                .ok_or_else(|| invalid(path, "missing reflected tuple arity"))?;
            let items = value
                .as_array()
                .filter(|items| items.len() == usize::from(arity))
                .ok_or_else(|| invalid(path, &format!("expected a tuple of {arity} items")))?;
            return (0..arity)
                .zip(items)
                .map(|(index, item)| {
                    let item_path = format!("{path}[{index}]");
                    let child = self.bundle.child_type(base, index).ok_or_else(|| {
                        invalid(&item_path, "missing reflected tuple element type")
                    })?;
                    self.decode(child, item, &item_path, depth + 1)
                })
                .collect::<CliResult<Vec<_>>>()
                .map(|items| UiValue::List(items.into()));
        }
        match kind {
            None => self.scalar(base, value, path),
            Some(NominalTypeKind::Struct) => self.record(base, value, path, depth),
            Some(NominalTypeKind::Enum) => self.enumeration(base, value, path, depth),
            _ => Err(invalid(path, "missing reflected type")),
        }
    }

    fn record(&self, ty: u16, value: &Value, path: &str, depth: usize) -> CliResult<UiValue> {
        let arity = self
            .bundle
            .child_count(ty)
            .ok_or_else(|| invalid(path, "missing reflected struct arity"))?;
        let fields = (0..arity)
            .map(|index| {
                self.member_name(ty, index)
                    .zip(self.bundle.child_type(ty, index))
                    .ok_or_else(|| invalid(path, "missing authoring metadata for struct fields"))
            })
            .collect::<CliResult<Vec<_>>>()?;
        let object = value
            .as_object()
            .ok_or_else(|| invalid(path, "expected a struct object"))?;
        if let Some(extra) = object
            .keys()
            .find(|key| !fields.iter().any(|(name, _)| name == key))
        {
            return Err(invalid(&format!("{path}.{extra}"), "unknown struct field"));
        }
        let mut result = Vec::with_capacity(fields.len());
        for (field, ty) in fields {
            let field_path = format!("{path}.{field}");
            let item = object
                .get(field)
                .ok_or_else(|| invalid(&field_path, "missing struct field"))?;
            result.push(self.decode(ty, item, &field_path, depth + 1)?);
        }
        Ok(UiValue::List(result.into()))
    }

    fn enumeration(&self, ty: u16, value: &Value, path: &str, depth: usize) -> CliResult<UiValue> {
        let (case, payload) = match value {
            Value::String(case) => (case.as_str(), None),
            Value::Object(fields) if fields.len() == 1 => {
                let (case, payload) = fields.iter().next().expect("one enum case");
                (case.as_str(), Some(payload))
            }
            _ => {
                return Err(invalid(
                    path,
                    "expected an enum case string or a single-case object",
                ));
            }
        };
        let case = case.strip_prefix('.').unwrap_or(case);
        let count = self
            .bundle
            .child_count(ty)
            .ok_or_else(|| invalid(path, "missing reflected enum case count"))?;
        for ordinal in 0..count {
            let name = self
                .member_name(ty, ordinal)
                .ok_or_else(|| invalid(path, "missing authoring metadata for enum cases"))?;
            if name != case {
                continue;
            }
            let tag = UiValue::U64(u64::from(ordinal));
            let case_path = format!("{path}.{case}");
            return match (self.bundle.child_type(ty, ordinal), payload) {
                (None, None) => Ok(tag),
                (Some(ty), Some(payload)) => {
                    let payload = self.decode(ty, payload, &case_path, depth + 1)?;
                    Ok(UiValue::List([tag, payload].into()))
                }
                (Some(_), None) => Err(invalid(&case_path, "missing enum payload")),
                (None, Some(_)) => Err(invalid(&case_path, "unit enum case takes no payload")),
            };
        }
        Err(invalid(path, "unknown enum case"))
    }
    fn scalar(&self, ty: u16, value: &Value, path: &str) -> CliResult<UiValue> {
        let typed = |value: Option<UiValue>, expected| value.ok_or_else(|| invalid(path, expected));
        let finite = || value.as_f64().filter(|number| number.is_finite());
        match ty {
            TY_BOOL_ID => typed(value.as_bool().map(UiValue::Bool), "expected Bool"),
            TY_INT_ID => typed(
                value.as_i64().map(UiValue::I64),
                "expected a signed 64-bit integer",
            ),
            TY_U64_ID => typed(
                unsigned(value).map(UiValue::U64),
                "expected an unsigned 64-bit integer",
            ),
            TY_STRING_ID => typed(value.as_str().map(UiValue::from), "expected String"),
            TY_NUMBER_ID | TY_ANGLE_ID | TY_DURATION_ID => {
                typed(finite().map(UiValue::F64), "expected a finite number")
            }
            TY_RATIO_ID => typed(
                finite()
                    .filter(|value| (0.0..=1.0).contains(value))
                    .map(UiValue::F64),
                "expected a finite Ratio between 0 and 1",
            ),
            TY_RATIO_SCALE_ID => typed(
                finite().filter(|value| *value >= 0.0).map(UiValue::F64),
                "expected a finite, nonnegative RatioScale",
            ),
            TY_COLOR_ID => typed(
                value.as_str().and_then(Color::from_hex).map(UiValue::Color),
                "expected a hex Color",
            ),
            TY_LENGTH_ID | TY_SIZE_SPEC_ID => typed(
                length(value, ty == TY_SIZE_SPEC_ID).map(UiValue::Length),
                if ty == TY_SIZE_SPEC_ID {
                    "expected a finite length, .auto, or .fit for Size"
                } else {
                    "expected a finite Length in pixels or with a unit"
                },
            ),
            TY_TRACK_SIZE_ID => typed(
                track_size(value).map(UiValue::Length),
                "expected a finite length, .auto, .fit, or .min_content for TrackSize",
            ),
            TY_LINE_HEIGHT_ID => typed(
                line_height(value),
                "expected a positive finite RatioScale or finite Length for LineHeight",
            ),
            TY_ASSET_ICON_ID | TY_ASSET_IMAGE_ID | TY_ASSET_CUE_ID | TY_ASSET_FONT_ID
            | TY_ASSET_CURSOR_ID => self.asset(ty, value, path),
            _ => Err(invalid(
                path,
                "this reflected type is unsupported by preview data",
            )),
        }
    }

    fn asset(&self, ty: u16, value: &Value, path: &str) -> CliResult<UiValue> {
        let (expected_kind, label) = match ty {
            TY_ASSET_ICON_ID => (1, "AssetRef<Icon>"),
            TY_ASSET_IMAGE_ID => (2, "AssetRef<Image>"),
            TY_ASSET_CUE_ID => (3, "AssetRef<Cue>"),
            TY_ASSET_FONT_ID => (4, "AssetRef<Font>"),
            TY_ASSET_CURSOR_ID => (5, "AssetRef<Cursor>"),
            _ => unreachable!("asset type checked by caller"),
        };
        if let Some(asset_path) = value.as_str() {
            for id in 0..self.bundle.asset_count() {
                if let Some(asset) = self.bundle.asset(id)
                    && asset.kind() == expected_kind
                    && self.bundle.string(asset.path_id()) == Some(asset_path)
                {
                    return Ok(UiValue::U64(u64::from(id)));
                }
            }
            return Err(invalid(
                path,
                &format!("unknown {label} asset path {asset_path:?}"),
            ));
        }
        if let Some(raw_id) = unsigned(value)
            && let Ok(id) = u32::try_from(raw_id)
            && self
                .bundle
                .asset(id)
                .is_some_and(|asset| asset.kind() == expected_kind)
        {
            return Ok(UiValue::U64(u64::from(id)));
        }
        Err(invalid(
            path,
            &format!("expected a valid {label} id or bundle asset path"),
        ))
    }
}

fn unsigned(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let object = value.as_object().filter(|object| object.len() == 1)?;
        let digits = object.get("$u64")?.as_str()?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    })
}

fn length(value: &Value, size: bool) -> Option<Length> {
    if let Some(text) = value.as_str() {
        return match (size, text) {
            (true, ".fit" | "fit") => Some(Length::MaxContent),
            (true, ".auto") => Some(Length::Auto),
            _ => ActionWireEnvelope::decode_length_payload(&UiValue::from(text), size),
        };
    }
    let number = if let Some(value) = value.as_i64() {
        UiValue::I64(value)
    } else if let Some(value) = value.as_u64() {
        let px = value as f32;
        if px as u128 != u128::from(value) {
            return None;
        }
        UiValue::F64(f64::from(px))
    } else {
        UiValue::F64(value.as_f64()?)
    };
    ActionWireEnvelope::decode_length_payload(&number, size)
}

fn track_size(value: &Value) -> Option<Length> {
    if let Some(text) = value.as_str() {
        match text {
            ".min_content" | "min_content" => return Some(Length::MinContent),
            ".max_content" | "max_content" => return Some(Length::MaxContent),
            _ => {}
        }
    }
    length(value, true)
}

fn line_height(value: &Value) -> Option<UiValue> {
    if value.is_string() {
        return length(value, false).map(UiValue::Length);
    }
    value
        .as_f64()
        .filter(|number| number.is_finite() && *number > 0.0)
        .map(UiValue::F64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mixed_host_paths_decode_once_and_share_a_nesting_budget() {
        let source = "@fret(1)\nextern readonly hp: Int = \"hud.player.hp\"\nexport component Main() { text(f\"{hp}\") }\n";
        let compiled = fret_data::parse_blueprint(source)
            .unwrap()
            .compile(&[])
            .unwrap();
        for data in [
            json!({"hud.player.hp": 2}),
            json!({"hud": {"player.hp": 2}}),
            json!({"hud.player": {"hp": 2}}),
        ] {
            let mut store = DataStore::new();
            let supplied = install(&mut store, &compiled, Some(&data)).unwrap();
            assert_eq!(supplied, ["hud.player.hp".to_owned()].into());
            assert_eq!(
                store.get(store.find_path("hud.player.hp").unwrap()),
                Some(&UiValue::I64(2))
            );
        }
        for (data, message) in [
            (
                json!({"hud": {"player.hp": "bad"}}),
                "expected a signed 64-bit integer",
            ),
            (
                json!({"hud": {"player.hp": 1}, "hud.player.hp": 2}),
                "conflicting assignments",
            ),
        ] {
            let error = install(&mut DataStore::new(), &compiled, Some(&data))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("hud.player.hp") && error.contains(message),
                "{error}"
            );
        }
        let path = ["part"; MAX_DEPTH].join(".");
        let source = format!(
            "@fret(1)\nextern readonly hp: Int = \"{path}\"\nexport component Main() {{ text(f\"{{hp}}\") }}\n"
        );
        let compiled = fret_data::parse_blueprint(&source)
            .unwrap()
            .compile(&[])
            .unwrap();
        for depth in [MAX_DEPTH - 1, MAX_DEPTH] {
            let data = (0..depth - 1).fold(
                json!({vec!["part"; MAX_DEPTH - depth + 1].join("."): 1}),
                |value, _| json!({"part": value}),
            );
            let result = install(&mut DataStore::new(), &compiled, Some(&data));
            if depth == MAX_DEPTH {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("maximum fixture nesting depth")
                );
            } else {
                assert_eq!(result.unwrap(), [path.clone()].into());
            }
        }
    }

    #[test]
    fn numeric_lengths_and_sizes_require_lossless_pixel_values() {
        for size in [false, true] {
            assert_eq!(length(&json!(16777216), size), Some(Length::Px(16777216.0)));
            assert_eq!(length(&json!(16777217), size), None);
            assert_eq!(length(&json!(-16777217), size), None);
            assert_eq!(length(&json!(0.5), size), Some(Length::Px(0.5)));
            assert_eq!(length(&json!(0.1), size), None);
            assert_eq!(length(&json!(u64::MAX), size), None);
        }
    }

    #[test]
    fn timeline_fixture_decodes_lists_of_structs_using_reflected_field_types() {
        let source = r#"@fret(1)
struct TrackRow {
    id: String,
    label: String,
    top: Length,
    height: Length,
    group: Bool,
    child: Bool,
    collapsed: Bool,
    muted: Bool,
    locked: Bool,
    selected: Bool,
}

struct Tick {
    id: String,
    x: Length,
    major: Bool,
    label: String,
}

extern readonly timeline_rows: List<TrackRow> = "timeline.rows"
extern readonly timeline_ruler: List<Tick> = "timeline.ruler"

export component TimelineSplit() {
    col(w: 100vw, h: 100vh) {
        for track in timeline_rows key track.id {
            text(track.label)
        }
        for tick in timeline_ruler key tick.id {
            text(tick.label)
        }
    }
}
"#;
        let compiled = fret_data::blueprint::parse_blueprint_with_tags(
            source,
            fret_tooling::catalog::ProjectCatalog::default().tags(),
        )
        .unwrap()
        .compile(fret_tooling::catalog::ProjectCatalog::default().tags())
        .unwrap();
        let mut fixture = json!({"timeline": {"rows": [{
            "id": "one", "label": "Track", "top": "2rem", "height": "24px",
            "group": false, "child": false, "collapsed": false, "muted": false,
            "locked": false, "selected": true
        }], "ruler": [{"id": "zero", "x": "0dp", "major": true, "label": "0"}]}});
        let mut store = DataStore::new();
        assert_eq!(
            install(&mut store, &compiled, Some(&fixture)).unwrap(),
            ["timeline.rows".into(), "timeline.ruler".into()].into()
        );
        let rows = store.find_path("timeline.rows").unwrap();
        assert!(matches!(store.get(rows), Some(UiValue::List(items)) if items.len() == 1));
        fixture["timeline"]["rows"][0]["height"] = json!(".fit");
        let error = install(&mut store, &compiled, Some(&fixture))
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "preview data \"timeline.rows[0].height\": expected a finite Length in pixels or with a unit"
        );
    }

    #[test]
    fn typed_fixture_uses_enum_payloads_nullable_slots_and_formal_size_domains() {
        let source = r#"@fret(1)
export enum Status { Ready, Failed(u64), Note(String?) }
export struct Report {
    sequence: u64
    status: Status
    note: String?
    aliases: List<String?>
}
export enum Measurement { Idle, Track(Length), Area(width: Size, id: u64), Offset(Length?) }
export struct PlayerStats {
    measure: Measurement
    sizes: List<Size?>
}

extern report: Report
extern readonly pending: Status? = "hud.pending"
extern stats: PlayerStats = "hud.player"
extern width: Size = "hud.width"
extern alpha: Ratio? = "hud.optional_alpha"
extern readonly dimensions: (Size, Length)? = "layout"

export component Main() {
    frame(w: width)
}
"#;
        let compiled = fret_data::parse_blueprint(source)
            .unwrap()
            .compile(&[])
            .unwrap();
        let mut fixture = json!({
            "report": {"sequence": {"$u64": "18446744073709551615"}, "status": {"Note": null}, "note": null, "aliases": [null, "Main"]},
            "hud": {"pending": "Ready", "player": {"measure": {"Area": {"width": ".fit", "id": 1}}, "sizes": [null, ".auto", "50%"]}, "width": "20dp", "optional_alpha": 0.5},
            "layout": [".auto", "3vw"]
        });
        let mut store = DataStore::new();
        assert_eq!(
            install(&mut store, &compiled, Some(&fixture))
                .unwrap()
                .len(),
            6
        );
        let layout = store.find_path("layout").unwrap();
        assert_eq!(
            store.get(layout),
            Some(&UiValue::List(
                [
                    UiValue::Length(Length::Auto),
                    UiValue::Length(Length::Vw(3.0))
                ]
                .into()
            ))
        );
        fixture["report"]["sequence"]["$u64"] = json!("18446744073709551616");
        let error = install(&mut store, &compiled, Some(&fixture))
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "preview data \"report.sequence\": expected an unsigned 64-bit integer"
        );
    }

    #[test]
    fn preview_data_decodes_track_size_line_height_and_asset_refs() {
        let source = r#"@fret(1)
extern readonly col_track: TrackSize = "grid.track"
export component Main() {
    text("ok")
}
"#;
        let compiled = fret_data::parse_blueprint(source)
            .unwrap()
            .compile(&[])
            .unwrap();
        let fixture = json!({
            "grid": { "track": ".min_content" }
        });
        let mut store = DataStore::new();
        let supplied = install(&mut store, &compiled, Some(&fixture)).unwrap();
        assert_eq!(supplied, ["grid.track".to_owned()].into());
        assert_eq!(
            store.get(store.find_path("grid.track").unwrap()),
            Some(&UiValue::Length(Length::MinContent))
        );

        let decoder = Decoder {
            bundle: compiled.bundle().unwrap(),
            compiled: &compiled,
        };
        assert_eq!(
            decoder
                .scalar(TY_TRACK_SIZE_ID, &json!(".auto"), "t")
                .unwrap(),
            UiValue::Length(Length::Auto)
        );
        assert_eq!(
            decoder
                .scalar(TY_TRACK_SIZE_ID, &json!(".fit"), "t")
                .unwrap(),
            UiValue::Length(Length::MaxContent)
        );
        assert_eq!(
            decoder
                .scalar(TY_TRACK_SIZE_ID, &json!("120dp"), "t")
                .unwrap(),
            UiValue::Length(Length::Px(120.0))
        );
        assert_eq!(
            decoder
                .scalar(TY_LINE_HEIGHT_ID, &json!(1.5), "lh")
                .unwrap(),
            UiValue::F64(1.5)
        );
        assert_eq!(
            decoder
                .scalar(TY_LINE_HEIGHT_ID, &json!("24px"), "lh")
                .unwrap(),
            UiValue::Length(Length::Px(24.0))
        );
        assert_eq!(
            decoder
                .scalar(TY_LINE_HEIGHT_ID, &json!("1.5rem"), "lh")
                .unwrap(),
            UiValue::Length(Length::Rem(1.5))
        );
        assert!(
            decoder
                .scalar(TY_LINE_HEIGHT_ID, &json!(0.0), "lh")
                .unwrap_err()
                .to_string()
                .contains("LineHeight")
        );

        // Verify all 5 AssetRef scalar type IDs route through the asset decoder (not unsupported).
        for (ty, expected) in [
            (TY_ASSET_ICON_ID, "AssetRef<Icon>"),
            (TY_ASSET_IMAGE_ID, "AssetRef<Image>"),
            (TY_ASSET_CUE_ID, "AssetRef<Cue>"),
            (TY_ASSET_FONT_ID, "AssetRef<Font>"),
            (TY_ASSET_CURSOR_ID, "AssetRef<Cursor>"),
        ] {
            let err = decoder
                .scalar(ty, &json!("missing.asset"), "asset")
                .unwrap_err()
                .to_string();
            assert!(err.contains(expected), "{expected}: {err}");
            let id_err = decoder
                .scalar(ty, &json!(0), "asset")
                .unwrap_err()
                .to_string();
            assert!(id_err.contains(expected), "{expected}: {id_err}");
        }
    }
}
