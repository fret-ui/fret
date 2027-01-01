use std::{collections::BTreeMap, fmt::Write, sync::Arc};

use fret_core::layout::{Length, SafeEdge};
use rustc_hash::FxHashMap;
use smol_str::SmolStr;

use crate::{
    ActionId, ActionInterner, UiValue, ValueKind,
    lowering::types::{Members, Type, TypeGraph, TypeId},
    patch::CompiledModule,
    runtime::is_portable_length,
    schema::{
        MAX_NAMED_PAYLOAD_FIELDS,
        canonical_json::{JsonValue, canonical_u64, parse_json, quote},
        is_named_payload_field,
    },
    value::UiObject,
};

pub(crate) const MAX_WIRE_DEPTH: usize = 126;
// JSON interoperability uses JavaScript's safe range, with distinct adjacent integers.
const MAX_JS_SAFE_INT: i64 = crate::MAX_EXACT_INTEGER as i64 - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WireCodec {
    MaterialId,
    LengthText,
    LogicalPx,
    FilterText,
}

impl WireCodec {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "registered-material-id" => Self::MaterialId,
            "length-text" => Self::LengthText,
            "logical-px" => Self::LogicalPx,
            "filter-text" => Self::FilterText,
            _ => return None,
        })
    }

    pub(crate) fn decode(self, value: &UiValue) -> Option<UiValue> {
        let decoded = match self {
            Self::MaterialId => {
                let id = match value {
                    UiValue::U64(id) => u32::try_from(*id).ok()?,
                    UiValue::I64(id) => u32::try_from(*id).ok()?,
                    _ => return None,
                };
                UiValue::I64(i64::from(id))
            }
            Self::LengthText => match value {
                UiValue::Str(text) if crate::expr::valid_calc_length(text) => value.clone(),
                _ => UiValue::Length(length_literal(value)?),
            },
            Self::LogicalPx => {
                let length = value.length()?;
                if !matches!(length, Length::Px(_)) {
                    return None;
                }
                UiValue::Length(length)
            }
            Self::FilterText => {
                if value.as_str().is_none() || !crate::patch::valid_filter(value) {
                    return None;
                }
                value.clone()
            }
        };
        crate::value::value_is_finite(&decoded).then_some(decoded)
    }

    fn decode_action(self, value: &UiValue) -> Option<UiValue> {
        match value {
            UiValue::Null => Some(UiValue::Null),
            UiValue::Length(Length::Calc(_)) => None,
            UiValue::Length(_) | UiValue::Str(_) if self == Self::LengthText => {
                ActionWireEnvelope::decode_length_payload(value, true).map(UiValue::Length)
            }
            _ => self.decode(value),
        }
    }

    fn encode_action(self, value: UiValue) -> Option<UiValue> {
        match (self, value) {
            (_, UiValue::Null) => Some(UiValue::Null),
            (Self::LengthText, UiValue::Length(length)) if is_portable_length(length, true) => {
                length_text(length).map(UiValue::from)
            }
            (Self::LogicalPx, UiValue::Length(Length::Px(px))) if px.is_finite() => {
                Some(UiValue::F64(f64::from(px)))
            }
            (Self::MaterialId, value @ UiValue::I64(_)) => self.decode(&value),
            (Self::MaterialId, UiValue::F64(number)) => {
                let id = number as u32;
                (number == f64::from(id)).then_some(UiValue::I64(i64::from(id)))
            }
            (Self::FilterText, value) => self.decode(&value),
            _ => None,
        }
    }
}

fn length_literal(value: &UiValue) -> Option<Length> {
    match value {
        UiValue::Length(_) => value.length(),
        UiValue::Str(text) => value
            .length()
            .or_else(|| crate::blueprint::literal_string(text)??.as_length()),
        _ => None,
    }
}

fn length_text(length: Length) -> Option<String> {
    let length = UiValue::Length(length).length()?;
    let (number, unit) = match length {
        Length::Px(number) => (number, "px"),
        Length::Percent(number) => (number, "%"),
        Length::Vw(number) => (number, "vw"),
        Length::Vh(number) => (number, "vh"),
        Length::Vmin(number) => (number, "vmin"),
        Length::Vmax(number) => (number, "vmax"),
        Length::Rem(number) => (number, "rem"),
        Length::Auto => return Some("auto".into()),
        Length::MinContent => return Some("min-content".into()),
        Length::MaxContent => return Some("max-content".into()),
        Length::SafeInset(edge, offset) => {
            let side = match edge {
                SafeEdge::Top => "top",
                SafeEdge::Right => "right",
                SafeEdge::Bottom => "bottom",
                SafeEdge::Left => "left",
                SafeEdge::InlineStart => "start",
                SafeEdge::InlineEnd => "end",
            };
            return Some(format!("safe-{side}{:+}", canonical_zero(offset)));
        }
        Length::Calc(_) => return None,
    };
    Some(format!("{}{unit}", canonical_zero(number)))
}

fn canonical_zero(value: f32) -> f32 {
    if value == 0.0 { 0.0 } else { value }
}

/// Argument shape preserved when a host action crosses the JSON boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionWirePayload {
    /// Encoded as `"absent"`. An explicit `null` is a positional payload.
    NoPayload,
    /// One argument under `value`, even when the argument is itself an object.
    Payload(UiValue),
    /// Named arguments, represented as a plain object in a runtime action.
    Fields(Arc<UiObject>),
}

pub(crate) fn valid_dynamic_payload(value: &UiValue, depth: usize) -> bool {
    depth < MAX_WIRE_DEPTH
        && match value {
            UiValue::List(values) => values
                .iter()
                .all(|value| valid_dynamic_payload(value, depth + 1)),
            UiValue::Object(fields) => fields
                .iter()
                .all(|(key, value)| key != "$u64" && valid_dynamic_payload(value, depth + 1)),
            UiValue::Null | UiValue::Bool(_) | UiValue::I64(_) | UiValue::Str(_) => true,
            UiValue::U64(_) => depth + 1 < MAX_WIRE_DEPTH,
            UiValue::F64(value) => value.is_finite(),
            _ => false,
        }
}

#[derive(Clone, Copy)]
struct ActionWireSchema<'a> {
    payload: Option<ValueSchema<'a>>,
    codec: Option<WireCodec>,
}

impl<'a> ActionWireSchema<'a> {
    fn for_action(module: &'a CompiledModule, action: &str) -> Result<Self, ActionWireError> {
        let descriptor = module.action_descriptor(action);
        let Some(declaration) = module
            .documents()
            .declarations("action")
            .find(|node| node.name().ok() == Some(action))
        else {
            let descriptor = descriptor.ok_or(ActionWireError::UnknownAction)?;
            if descriptor.flags() != 0 {
                return Err(ActionWireError::InvalidValue);
            }
            if descriptor.payload_layout_hash() != 0 {
                return Err(ActionWireError::SchemaUnavailable);
            }
            return Ok(Self {
                payload: None,
                codec: None,
            });
        };
        let graph = module.type_graph();
        let payload = graph.declaration_type(declaration.span);
        if let Some(descriptor) = descriptor
            && (descriptor.flags() != 0
                || (descriptor.payload_layout_hash() != 0 && payload.is_none()))
        {
            return Err(ActionWireError::InvalidValue);
        }
        Ok(Self {
            payload: payload.map(|id| ValueSchema::new(graph, id)),
            codec: declaration.text("@codec").and_then(WireCodec::named),
        })
    }

    fn payload_kind(self) -> PayloadKind {
        match self.payload {
            None => PayloadKind::Absent,
            Some(schema) if schema.is_named_fields() => PayloadKind::Fields,
            Some(_) => PayloadKind::Value,
        }
    }

    fn wire_type(self) -> Option<ValueSchema<'a>> {
        if self.codec.is_some() {
            // A codec validates its own representation before the logical type is checked.
            None
        } else {
            self.payload
        }
    }

    fn accepts(self, value: Option<&UiValue>) -> bool {
        match (self.payload, value) {
            (None, None) => true,
            (Some(ty), Some(value)) => match self.codec {
                Some(codec) => codec
                    .decode_action(value)
                    .is_some_and(|decoded| ty.accepts(&decoded)),
                None => ty.accepts(value),
            },
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
struct ValueSchema<'a> {
    graph: &'a TypeGraph,
    id: TypeId,
    // A named enum case wraps the linked fields in one extra object.
    fields_wrapper: bool,
}

impl<'a> ValueSchema<'a> {
    fn new(graph: &'a TypeGraph, id: TypeId) -> Self {
        Self {
            graph,
            id,
            fields_wrapper: false,
        }
    }

    fn ty(self) -> Option<&'a Type> {
        self.graph.get_type(self.graph.nonnull(self.id))
    }

    fn accepts(self, value: &UiValue) -> bool {
        self.graph.accepts_action(self.id, value)
    }

    fn is_named_fields(self) -> bool {
        matches!(self.ty(), Some(Type::PayloadFields(_)))
    }

    // RowKey includes an unsigned branch. Bare Object and List have dynamic contents.
    fn recognizes_unsigned_tag(self) -> bool {
        matches!(
            self.ty(),
            Some(
                Type::Value
                    | Type::RowKey
                    | Type::Scalar(_, ValueKind::U64 | ValueKind::Object | ValueKind::List)
            )
        ) || matches!(
            self.graph.nominal_type(self.graph.nonnull(self.id)),
            Some((_, Members::Enum(_)))
        )
    }

    fn item(self, index: usize, tag: Option<usize>) -> Option<Self> {
        let id = match self.ty()? {
            Type::List(id) => *id,
            Type::Tuple(items) => *items.get(index)?,
            Type::PayloadFields(fields) => fields.get(index)?.1,
            Type::Nominal(_) => match self.graph.nominal_type(self.graph.nonnull(self.id))?.1 {
                Members::Struct(fields) => fields.get(index)?.1,
                Members::Enum(cases) if index == 1 => cases.get(tag?)?.1?,
                _ => return None,
            },
            _ => return None,
        };
        Some(Self::new(self.graph, id))
    }

    fn name_ordinals(self, value: &UiValue) -> Option<UiValue> {
        let nominal = self.graph.nominal_type(self.graph.nonnull(self.id));
        if let Some((_, Members::Enum(cases))) = nominal {
            let (tag, payload) = match value {
                UiValue::U64(tag) => (*tag, None),
                UiValue::List(values) => {
                    let [UiValue::U64(tag), payload] = values.as_ref() else {
                        return None;
                    };
                    (*tag, Some(payload))
                }
                _ => return None,
            };
            let (name, ty) = cases.get(usize::try_from(tag).ok()?)?;
            return match (ty, payload) {
                (None, None) => Some(UiValue::from(name.as_str())),
                (Some(ty), Some(payload)) => {
                    let mut payload = payload.clone();
                    if Self::new(self.graph, *ty).is_named_fields() {
                        payload = UiValue::from(BTreeMap::from([("fields".into(), payload)]));
                    }
                    Some(UiValue::from(BTreeMap::from([(name.clone(), payload)])))
                }
                _ => None,
            };
        }
        let UiValue::List(values) = value else {
            return None;
        };
        match (self.ty(), nominal) {
            (_, Some((_, Members::Struct(fields)))) => {
                Some(name_fields(fields.iter().map(|(name, ..)| name), values))
            }
            (Some(Type::PayloadFields(fields)), _) => {
                Some(name_fields(fields.iter().map(|(name, _)| name), values))
            }
            _ => None,
        }
    }

    fn object<'value>(self, text: impl FnOnce(&str) -> Option<&'value str>) -> Self {
        if let Some((_, Members::Tagged(tag, cases))) =
            self.graph.nominal_type(self.graph.nonnull(self.id))
            && let Some(case) = text(tag)
            && let Some((_, id)) = cases.iter().find(|(name, _)| name == case)
        {
            return Self { id: *id, ..self };
        }
        self
    }

    fn field(self, key: &str) -> Option<Self> {
        if self.fields_wrapper {
            return (key == "fields").then(|| Self::new(self.graph, self.id));
        }
        let base = self.graph.nonnull(self.id);
        let id = match self.graph.get_type(base)? {
            Type::Map(item) => *item,
            Type::PayloadFields(fields) | Type::Record(fields) => fields
                .iter()
                .find_map(|(name, id)| (name == key).then_some(*id))?,
            Type::Nominal(_) => match self.graph.nominal_type(base)?.1 {
                Members::Struct(fields) => fields
                    .iter()
                    .find_map(|(name, id, _)| (name == key).then_some(*id))?,
                Members::Enum(_) => {
                    let id = self.graph.case(base, key).flatten()?;
                    let mut schema = Self::new(self.graph, id);
                    schema.fields_wrapper = schema.is_named_fields();
                    return Some(schema);
                }
                Members::Tagged(..) => return None,
            },
            Type::Consensus(_) => self.graph.case(base, key).flatten()?,
            _ => return None,
        };
        Some(Self { id, ..self })
    }
}

fn name_fields<'a>(names: impl Iterator<Item = &'a SmolStr>, values: &[UiValue]) -> UiValue {
    UiValue::from(
        names
            .cloned()
            .zip(values.iter().cloned())
            .collect::<UiObject>(),
    )
}

/// Portable action invocation identified by name across interner instances.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionWireEnvelope {
    pub(crate) action: String,
    pub(crate) payload: ActionWirePayload,
}

impl ActionWireEnvelope {
    /// Packages an action name and its wire payload without validating a host schema.
    pub const fn new(action: String, payload: ActionWirePayload) -> Self {
        Self { action, payload }
    }

    crate::macros::accessors! {
        /// Host action name resolved against the receiving module.
        pub [const] fn action(&self) -> &str = self.action.as_str();
        /// Arguments in the wire representation of the declared codec, if any.
        pub [const] fn payload(&self) -> &ActionWirePayload = &self.payload;
        /// Takes ownership of the payload.
        pub fn into_payload(self) -> ActionWirePayload = self.payload;
    }

    crate::macros::refinements! {
        fn with_payload(payload: ActionWirePayload);
    }

    /// Returns the action name and its payload without cloning.
    pub fn into_parts(self) -> (String, ActionWirePayload) {
        let Self { action, payload } = self;
        (action, payload)
    }
}

/// Failure to resolve, validate, or serialize a host action.
#[derive(Debug, thiserror::Error)]
pub enum ActionWireError {
    /// The interner or module cannot resolve the requested action.
    #[error("unknown host action ID")]
    UnknownAction,
    /// The descriptor references a payload layout without a linked declaration.
    #[error("the declared action's wire schema is unavailable")]
    SchemaUnavailable,
    /// The outer object or argument shape violates the action envelope format.
    #[error("invalid action wire envelope")]
    InvalidEnvelope,
    /// A payload value is unsupported or fails schema or codec validation.
    #[error("unsupported or invalid action wire value")]
    InvalidValue,
    /// A signed integer lies outside the JavaScript safe range of ±(2⁵³ − 1).
    #[error("action wire integer is outside JavaScript's safe signed integer range")]
    UnsafeJsInteger,
    /// Diagnostic from parsing the input JSON.
    #[error("{0}")]
    Json(String),
}

impl CompiledModule {
    /// Looks up the compiler's ABI descriptor for a named host action.
    pub fn action_descriptor(&self, name: &str) -> Option<fret_loader::ActionDesc> {
        self.bundle()?.action_descriptor(name)
    }

    /// Returns the full App ABI fingerprint for pinning host bindings.
    pub fn host_schema_hash_bytes(&self) -> Option<[u8; 16]> {
        self.bundle()?.host_schema_hash()
    }

    /// Legacy 64-bit fingerprint. For an App image this is the first eight bytes of
    /// [`Self::host_schema_hash_bytes`] read as little endian. Use the full hash for ABI pins.
    pub fn host_schema_hash(&self) -> u64 {
        if let Some([a, b, c, d, e, f, g, h, ..]) = self.host_schema_hash_bytes() {
            return u64::from_le_bytes([a, b, c, d, e, f, g, h]);
        }
        let declarations = crate::collect_btree_map(
            ["extern", "action"]
                .into_iter()
                .flat_map(|tag| self.documents().declarations(tag))
                .filter_map(|node| Some(((node.tag.as_str(), node.name().ok()?), node))),
        );
        let mut schema = SchemaHash::tagged("fret-host-schema-v1");
        let mut types = TypeHashes {
            graph: self.type_graph(),
            hashes: FxHashMap::default(),
        };
        for ((tag, name), node) in declarations {
            schema.text(tag);
            schema.text(name);
            schema.text(node.text("@codec").unwrap_or_default());
            if tag == "extern" {
                schema.flag(node.flag("read-only"));
            }
            let id = types.graph.declaration_type(node.span);
            types.add_type(&mut schema, id);
            if tag == "extern" && id.is_none() {
                schema.text(node.arg(1).and_then(|arg| arg.as_str()).unwrap_or_default());
                schema.flag(node.prop("@nullable").is_some());
            }
        }
        schema.0
    }
}

// Stable FNV-1a over framed strings and fixed-width little-endian values.
struct SchemaHash(u64);

impl SchemaHash {
    fn tagged(tag: &str) -> Self {
        let mut hash = Self(0xcbf2_9ce4_8422_2325);
        hash.text(tag);
        hash
    }

    fn add(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn text(&mut self, value: &str) {
        self.add(&(value.len() as u64).to_le_bytes());
        self.add(value.as_bytes());
    }

    fn flag(&mut self, value: bool) {
        self.add(&[u8::from(value)]);
    }
}

struct TypeHashes<'a> {
    graph: &'a TypeGraph,
    hashes: FxHashMap<TypeId, u64>,
}

impl TypeHashes<'_> {
    fn add_type(&mut self, hash: &mut SchemaHash, id: Option<TypeId>) {
        hash.flag(id.is_some());
        if let Some(id) = id {
            hash.add(&self.hash(id).to_le_bytes());
        }
    }

    fn hash(&mut self, id: TypeId) -> u64 {
        if let Some(hash) = self.hashes.get(&id) {
            return *hash;
        }
        let Some(ty) = self.graph.get_type(id) else {
            return SchemaHash::tagged("unlinked").0;
        };
        let hash = match ty {
            Type::Value => SchemaHash::tagged("value"),
            Type::RowKey => SchemaHash::tagged("row-key"),
            Type::NodeRef => SchemaHash::tagged("node-ref"),
            Type::Auto => SchemaHash::tagged("auto"),
            Type::Size => SchemaHash::tagged("size"),
            Type::TrackSize => SchemaHash::tagged("track-size"),
            Type::Scalar(name, _) => {
                let mut hash = SchemaHash::tagged("scalar");
                hash.text(name);
                hash
            }
            Type::List(inner)
            | Type::Map(inner)
            | Type::Nullable(inner)
            | Type::Consensus(inner) => {
                let tag = match ty {
                    Type::List(_) => "list",
                    Type::Map(_) => "map",
                    Type::Nullable(_) => "nullable",
                    _ => "consensus",
                };
                let mut hash = SchemaHash::tagged(tag);
                self.add_type(&mut hash, Some(*inner));
                hash
            }
            Type::Action(inner) => {
                let mut hash = SchemaHash::tagged("action");
                self.add_type(&mut hash, *inner);
                hash
            }
            Type::Tuple(items) => {
                let mut hash = SchemaHash::tagged("tuple");
                for &item in items {
                    self.add_type(&mut hash, Some(item));
                }
                hash
            }
            Type::Union(labels) => {
                let mut hash = SchemaHash::tagged("union");
                for label in labels {
                    hash.text(label);
                }
                hash
            }
            Type::Record(fields) | Type::PayloadFields(fields) => {
                let tag = if matches!(ty, Type::Record(_)) {
                    "record"
                } else {
                    "fields"
                };
                let mut hash = SchemaHash::tagged(tag);
                for (name, id) in fields {
                    hash.text(name);
                    self.add_type(&mut hash, Some(*id));
                }
                hash
            }
            Type::Nominal(_) => self.nominal(id),
        };
        self.hashes.insert(id, hash.0);
        hash.0
    }

    fn nominal(&mut self, id: TypeId) -> SchemaHash {
        let Some((name, members)) = self.graph.nominal_type(id) else {
            return SchemaHash::tagged("unlinked-nominal");
        };
        let mut hash = SchemaHash::tagged("nominal");
        // Executable records can qualify a type or expand its generic arguments.
        // The wire uses its authored symbol and linked members in either form.
        let symbol = name.split_once('<').map_or(name, |(head, _)| head);
        hash.text(symbol.rsplit("::").next().unwrap_or(symbol));
        match members {
            Members::Struct(fields) => {
                hash.text("struct");
                for (name, id, required) in fields {
                    hash.text(name);
                    self.add_type(&mut hash, Some(*id));
                    hash.flag(*required);
                }
            }
            Members::Enum(cases) => {
                hash.text("enum");
                for (name, id) in cases {
                    hash.text(name);
                    self.add_type(&mut hash, *id);
                }
            }
            Members::Tagged(tag, cases) => {
                hash.text("tagged");
                hash.text(tag);
                for (name, id) in cases {
                    hash.text(name);
                    self.add_type(&mut hash, Some(*id));
                }
            }
        }
        hash
    }
}

impl ActionWireEnvelope {
    /// Reads a portable action length or the length and `auto` subset of `Size`.
    /// Supports finite `px`, `dp`, `rem`, `%`, `vw`, `vh`, `vmin` and `vmax`.
    /// `dp` uses the wire's unit density and is normalized to logical `px`.
    pub fn decode_length_payload(value: &UiValue, allow_auto: bool) -> Option<Length> {
        let length = match value {
            UiValue::Str(text) => match text.strip_suffix("dp") {
                Some(dp) => Length::Px(dp.parse().ok()?),
                None => length_literal(value)?,
            },
            UiValue::Length(length) => *length,
            UiValue::I64(value) => {
                let px = *value as f32;
                (px as i128 == i128::from(*value)).then_some(Length::Px(px))?
            }
            UiValue::F64(value) => {
                let px = *value as f32;
                (f64::from(px) == *value).then_some(Length::Px(px))?
            }
            _ => return None,
        };
        is_portable_length(length, allow_auto).then_some(length)
    }

    /// Normalizes a wire or runtime payload using the action's linked codec name.
    /// An explicit null is preserved for the caller's linked type to validate.
    pub fn decode_payload_with_codec(codec: &str, value: &UiValue) -> Option<UiValue> {
        WireCodec::named(codec)?.decode_action(value)
    }

    /// Encodes a linked logical payload into the codec's canonical wire value.
    /// The caller validates the logical type and whether it permits null.
    pub fn encode_payload_with_codec(codec: &str, value: UiValue) -> Option<UiValue> {
        WireCodec::named(codec)?.encode_action(value)
    }

    /// Wraps a runtime action with an absent or positional payload.
    pub fn from_action(
        interner: &ActionInterner,
        action: ActionId,
        payload: Option<UiValue>,
    ) -> Result<Self, ActionWireError> {
        let action = interner
            .resolve(action)
            .filter(|name| !name.is_empty())
            .ok_or(ActionWireError::UnknownAction)?;
        Ok(Self {
            action: action.into(),
            payload: payload.map_or(ActionWirePayload::NoPayload, ActionWirePayload::Payload),
        })
    }

    /// Wraps a runtime action using its declared payload shape and wire codec.
    pub fn from_action_with_schema(
        interner: &ActionInterner,
        action: ActionId,
        payload: Option<UiValue>,
        module: &CompiledModule,
    ) -> Result<Self, ActionWireError> {
        let mut envelope = Self::from_action(interner, action, payload)?;
        let schema = ActionWireSchema::for_action(module, &envelope.action)?;
        envelope.payload = match (schema.payload_kind(), envelope.payload) {
            (PayloadKind::Absent, ActionWirePayload::NoPayload) => ActionWirePayload::NoPayload,
            (PayloadKind::Fields, ActionWirePayload::Payload(value @ UiValue::Object(_)))
                if schema.accepts(Some(&value)) =>
            {
                let UiValue::Object(fields) = value else {
                    unreachable!()
                };
                ActionWirePayload::Fields(fields)
            }
            (PayloadKind::Value, ActionWirePayload::Payload(mut value)) => {
                if let Some(codec) = schema.codec
                    && (matches!(value, UiValue::Length(_)) || !schema.accepts(Some(&value)))
                {
                    value = codec
                        .encode_action(value)
                        .ok_or(ActionWireError::InvalidValue)?;
                }
                if !schema.accepts(Some(&value)) {
                    return Err(ActionWireError::InvalidValue);
                }
                ActionWirePayload::Payload(value)
            }
            _ => return Err(ActionWireError::InvalidValue),
        };
        Ok(envelope)
    }

    /// Decodes an envelope whose positional payload or named field values use `Value`.
    pub fn from_json(source: &str) -> Result<Self, ActionWireError> {
        Self::decode_json(source, None, false)
    }

    /// Decodes and validates an envelope using the module's declared host action signature.
    /// Codec-backed payloads retain their wire representation in the envelope.
    /// Named payloads contain the decoded field object.
    pub fn from_json_with_schema(
        source: &str,
        module: &CompiledModule,
    ) -> Result<Self, ActionWireError> {
        Self::decode_json(source, Some(module), false)
    }

    /// Decodes original JSON text for a JavaScript `Number` host. All bare integer
    /// lexemes must be in `[-(2^53 - 1), 2^53 - 1]`, including inside dynamic values.
    /// Decimal and exponent spellings represent floating-point numbers. Tagged `u64` is exact.
    pub fn from_js_safe_json(source: &str) -> Result<Self, ActionWireError> {
        Self::decode_json(source, None, true)
    }

    /// Applies the JavaScript integer guard and the module's linked action schema.
    /// Pass the original JSON text before any JavaScript parsing or reserialization.
    pub fn from_js_safe_json_with_schema(
        source: &str,
        module: &CompiledModule,
    ) -> Result<Self, ActionWireError> {
        Self::decode_json(source, Some(module), true)
    }

    fn decode_json(
        source: &str,
        module: Option<&CompiledModule>,
        js_safe: bool,
    ) -> Result<Self, ActionWireError> {
        let JsonValue::Object(mut fields) =
            parse_json(source).map_err(|error| ActionWireError::Json(error.to_string()))?
        else {
            return Err(ActionWireError::InvalidEnvelope);
        };
        let Some(JsonValue::String(action)) = fields.remove("action") else {
            return Err(ActionWireError::InvalidEnvelope);
        };
        let payload = fields.remove("payload");
        if action.is_empty() || !fields.is_empty() {
            return Err(ActionWireError::InvalidEnvelope);
        }
        let (kind, value) = PayloadKind::from_json(payload)?;
        let schema = module
            .map(|module| ActionWireSchema::for_action(module, &action))
            .transpose()?;
        if schema.is_some_and(|schema| schema.payload_kind() != kind) {
            return Err(ActionWireError::InvalidValue);
        }
        if js_safe {
            validate_js_integers(source)?;
        }
        let value = value
            .map(|value| decode_value(value, schema.and_then(ActionWireSchema::wire_type)))
            .transpose()?;
        if schema.is_some_and(|schema| !schema.accepts(value.as_ref())) {
            return Err(ActionWireError::InvalidValue);
        }
        let payload = match (kind, value) {
            (PayloadKind::Absent, None) => ActionWirePayload::NoPayload,
            (PayloadKind::Value, Some(value)) => ActionWirePayload::Payload(value),
            (PayloadKind::Fields, Some(UiValue::Object(fields))) if valid_field_object(&fields) => {
                ActionWirePayload::Fields(fields)
            }
            _ => return Err(ActionWireError::InvalidValue),
        };
        Ok(Self { action, payload })
    }

    /// Encodes an envelope whose positional payload or named field values use `Value`.
    pub fn to_json(&self) -> Result<String, ActionWireError> {
        self.encode_json(None, false)
    }

    /// Validates and encodes an envelope using the module's declared host action signature.
    /// Emits named JSON for linked structs and enum variants, including ordinal runtime values.
    /// Supply the wire representation for payloads with a registered codec.
    /// Named arguments require the [`ActionWirePayload::Fields`] variant.
    pub fn to_json_with_schema(&self, module: &CompiledModule) -> Result<String, ActionWireError> {
        self.encode_json(Some(module), false)
    }

    /// Encodes dynamic payloads for `JSON.parse`, rejecting signed integers outside its safe range.
    /// Unsigned integers retain their exact decimal string wrapper.
    pub fn to_js_safe_json(&self) -> Result<String, ActionWireError> {
        self.encode_json(None, true)
    }

    /// Applies both schema validation and the signed integer guard before sending JSON to JavaScript.
    pub fn to_js_safe_json_with_schema(
        &self,
        module: &CompiledModule,
    ) -> Result<String, ActionWireError> {
        self.encode_json(Some(module), true)
    }

    fn encode_json(
        &self,
        module: Option<&CompiledModule>,
        js_safe: bool,
    ) -> Result<String, ActionWireError> {
        if self.action.is_empty() {
            return Err(ActionWireError::InvalidEnvelope);
        }
        let schema = module
            .map(|module| ActionWireSchema::for_action(module, &self.action))
            .transpose()?;
        let fields_value;
        let (kind, value) = match &self.payload {
            ActionWirePayload::NoPayload => (PayloadKind::Absent, None),
            ActionWirePayload::Payload(value) => (PayloadKind::Value, Some(value)),
            ActionWirePayload::Fields(fields) => {
                fields_value = UiValue::Object(Arc::clone(fields));
                (PayloadKind::Fields, Some(&fields_value))
            }
        };
        if schema.is_some_and(|schema| schema.payload_kind() != kind || !schema.accepts(value)) {
            return Err(ActionWireError::InvalidValue);
        }
        let mut output = String::from("{\"action\":");
        quote(&self.action, &mut output);
        output.push_str(",\"payload\":");
        match value {
            None => output.push_str("\"absent\""),
            Some(value) => {
                let named = kind == PayloadKind::Fields;
                if named && !value.as_object().is_some_and(valid_field_object) {
                    return Err(ActionWireError::InvalidValue);
                }
                output.push_str(if named { "{\"fields\":" } else { "{\"value\":" });
                encode_value(
                    value,
                    schema.and_then(ActionWireSchema::wire_type),
                    &mut output,
                    0,
                    js_safe,
                )?;
                output.push('}');
            }
        }
        output.push('}');
        Ok(output)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PayloadKind {
    Absent,
    Value,
    Fields,
}

impl PayloadKind {
    fn from_json(value: Option<JsonValue>) -> Result<(Self, Option<JsonValue>), ActionWireError> {
        match value {
            Some(JsonValue::String(value)) if value == "absent" => Ok((Self::Absent, None)),
            Some(JsonValue::Object(mut fields)) if fields.len() == 1 => {
                if let Some(value) = fields.remove("value") {
                    Ok((Self::Value, Some(value)))
                } else if let Some(value) = fields.remove("fields") {
                    Ok((Self::Fields, Some(value)))
                } else {
                    Err(ActionWireError::InvalidEnvelope)
                }
            }
            _ => Err(ActionWireError::InvalidEnvelope),
        }
    }
}

fn valid_field_object(fields: &UiObject) -> bool {
    (1..=MAX_NAMED_PAYLOAD_FIELDS).contains(&fields.len())
        && fields.keys().all(|key| is_named_payload_field(key))
}

fn is_js_safe_int(value: i64) -> bool {
    (-MAX_JS_SAFE_INT..=MAX_JS_SAFE_INT).contains(&value)
}

// The shared JSON parser has already validated the syntax. Check the original
// lexeme here because a bare integer larger than i64 is represented as a float
// in dynamic JSON values, just like an explicitly floating-point lexeme.
fn validate_js_integers(source: &str) -> Result<(), ActionWireError> {
    let mut bytes = source.bytes().enumerate().peekable();
    while let Some((start, byte)) = bytes.next() {
        match byte {
            b'"' => {
                while let Some((_, byte)) = bytes.next() {
                    match byte {
                        b'\\' => {
                            bytes.next();
                        }
                        b'"' => break,
                        _ => {}
                    }
                }
            }
            b'-' | b'0'..=b'9' => {
                while bytes
                    .next_if(|&(_, byte)| {
                        matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                    })
                    .is_some()
                {}
                let end = bytes.peek().map_or(source.len(), |(offset, _)| *offset);
                let number = &source[start..end];
                if !number.contains(['.', 'e', 'E']) && !number.parse().is_ok_and(is_js_safe_int) {
                    return Err(ActionWireError::UnsafeJsInteger);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn decode_value(
    value: JsonValue,
    schema: Option<ValueSchema<'_>>,
) -> Result<UiValue, ActionWireError> {
    match schema.and_then(ValueSchema::ty) {
        Some(ty @ (Type::Size | Type::Scalar(_, ValueKind::Length))) => {
            return decode_length(value, *ty == Type::Size);
        }
        Some(Type::TrackSize) => {
            if let JsonValue::String(text) = &value {
                if crate::expr::valid_track_text(text) {
                    return Ok(UiValue::from(text.as_str()));
                }
                return length_literal(&UiValue::from(text.as_str()))
                    .map(UiValue::Length)
                    .ok_or(ActionWireError::InvalidValue);
            }
            return decode_length(value, true);
        }
        _ => {}
    }
    Ok(match value {
        JsonValue::Null => UiValue::Null,
        JsonValue::Bool(value) => UiValue::Bool(value),
        JsonValue::Integer(value) => UiValue::I64(value),
        JsonValue::Number(value) => UiValue::F64(value),
        JsonValue::String(value) => UiValue::from(value.as_str()),
        JsonValue::Array(values) => {
            let tag = values.first().and_then(|value| {
                let JsonValue::Object(fields) = value else {
                    return None;
                };
                let JsonValue::String(tag) = fields.get("$u64")? else {
                    return None;
                };
                usize::try_from(canonical_u64(tag)?).ok()
            });
            UiValue::List(
                values
                    .into_iter()
                    .enumerate()
                    .map(|(index, value)| {
                        decode_value(value, schema.and_then(|schema| schema.item(index, tag)))
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        JsonValue::Object(mut fields) => {
            if schema.is_none_or(ValueSchema::recognizes_unsigned_tag)
                && let Some(value) = fields.remove("$u64")
            {
                if let JsonValue::String(value) = value
                    && fields.is_empty()
                    && let Some(value) = canonical_u64(&value)
                {
                    return Ok(UiValue::U64(value));
                }
                return Err(ActionWireError::InvalidValue);
            }
            let schema = schema.map(|schema| {
                schema.object(|tag| match fields.get(tag) {
                    Some(JsonValue::String(text)) => Some(text.as_str()),
                    _ => None,
                })
            });
            UiValue::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| {
                        let field = schema.and_then(|schema| schema.field(&key));
                        let value = decode_value(value, field)?;
                        Ok((key.into(), value))
                    })
                    .collect::<Result<UiObject, _>>()?
                    .into(),
            )
        }
    })
}

fn decode_length(value: JsonValue, allow_auto: bool) -> Result<UiValue, ActionWireError> {
    let value = match value {
        JsonValue::Null => return Ok(UiValue::Null),
        JsonValue::String(text) => UiValue::from(text.as_str()),
        JsonValue::Integer(value) => UiValue::I64(value),
        JsonValue::Number(value) => UiValue::F64(value),
        _ => return Err(ActionWireError::InvalidValue),
    };
    ActionWireEnvelope::decode_length_payload(&value, allow_auto)
        .map(UiValue::Length)
        .ok_or(ActionWireError::InvalidValue)
}

fn encode_value(
    value: &UiValue,
    schema: Option<ValueSchema<'_>>,
    output: &mut String,
    depth: usize,
    js_safe: bool,
) -> Result<(), ActionWireError> {
    if depth >= MAX_WIRE_DEPTH {
        return Err(ActionWireError::InvalidValue);
    }
    if *value != UiValue::Null
        && let Some(ty @ (Type::Size | Type::Scalar(_, ValueKind::Length))) =
            schema.and_then(ValueSchema::ty)
    {
        let text = ActionWireEnvelope::decode_length_payload(value, *ty == Type::Size)
            .and_then(length_text)
            .ok_or(ActionWireError::InvalidValue)?;
        quote(&text, output);
        return Ok(());
    }
    if let Some(named) = schema.and_then(|schema| schema.name_ordinals(value)) {
        return encode_value(&named, schema, output, depth, js_safe);
    }
    match value {
        UiValue::Null => output.push_str("null"),
        UiValue::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        UiValue::I64(value) => {
            if js_safe && !is_js_safe_int(*value) {
                return Err(ActionWireError::UnsafeJsInteger);
            }
            write!(output, "{value}").map_err(|_| ActionWireError::InvalidValue)?;
        }
        UiValue::F64(value) if value.is_finite() => {
            write!(output, "{value:e}").map_err(|_| ActionWireError::InvalidValue)?;
        }
        UiValue::U64(value) if depth + 1 < MAX_WIRE_DEPTH => {
            write!(output, "{{\"$u64\":\"{value}\"}}")
                .map_err(|_| ActionWireError::InvalidValue)?;
        }
        UiValue::Str(value) => quote(value, output),
        UiValue::Length(length)
            if matches!(schema.and_then(ValueSchema::ty), Some(Type::TrackSize)) =>
        {
            let text = length_text(*length).ok_or(ActionWireError::InvalidValue)?;
            quote(&text, output);
        }
        UiValue::List(values) => {
            output.push('[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                encode_value(
                    value,
                    schema.and_then(|schema| schema.item(index, None)),
                    output,
                    depth + 1,
                    js_safe,
                )?;
            }
            output.push(']');
        }
        UiValue::Object(fields)
            if !schema.is_none_or(ValueSchema::recognizes_unsigned_tag)
                || !fields.contains_key("$u64") =>
        {
            let schema =
                schema.map(|schema| schema.object(|tag| fields.get(tag).and_then(UiValue::as_str)));
            let mut fields = fields.iter().collect::<Vec<_>>();
            fields.sort_unstable_by(|(left, _), (right, _)| {
                left.encode_utf16().cmp(right.encode_utf16())
            });
            output.push('{');
            for (index, (key, value)) in fields.into_iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                quote(key, output);
                output.push(':');
                encode_value(
                    value,
                    schema.and_then(|schema| schema.field(key)),
                    output,
                    depth + 1,
                    js_safe,
                )?;
            }
            output.push('}');
        }
        _ => return Err(ActionWireError::InvalidValue),
    }
    Ok(())
}
