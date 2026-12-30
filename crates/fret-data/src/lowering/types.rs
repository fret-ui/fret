//! Links authored value declarations before the retained compiler consumes their storage kinds.

#[cfg(feature = "source")]
use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use std::sync::Arc;

use crate::{
    SourceSpan, UiValue,
    blueprint::{Diagnostic, Parsed, SpanCheck, invalid, need},
};

use crate::{ValueKind, action_wire::MAX_WIRE_DEPTH, patch::CustomTagSpec};
use fret_core::layout::Length;
use smol_str::SmolStr;

mod wire;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
/// Opaque type identifier scoped to one linked type graph.
pub struct TypeId(usize);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// A linked `.fret` type and its author-facing shape.
pub enum Type {
    /// A named scalar with its runtime representation.
    Scalar(SmolStr, ValueKind),
    /// A generic dynamically represented value.
    Value,
    /// A stable row identifier.
    RowKey,
    /// A lexical reference to an authored node handle.
    NodeRef,
    /// A homogeneous list of values of the identified type.
    List(TypeId),
    /// A fixed sequence with a declared type for each slot.
    Tuple(Vec<TypeId>),
    /// A homogeneous map with the identified value type.
    Map(TypeId),
    /// A structural record of named fields.
    Record(Vec<(SmolStr, TypeId)>),
    /// Named fields used as a case payload.
    PayloadFields(Vec<(SmolStr, TypeId)>),
    /// The `auto` layout value.
    Auto,
    /// An authored layout size.
    Size,
    /// A grid track size.
    TrackSize,
    /// A type that also admits null.
    Nullable(TypeId),
    /// An application action with its optional payload type.
    Action(Option<TypeId>),
    /// A closed union of string literals.
    Union(Vec<SmolStr>),
    /// An index into the nominal declaration table of the linked graph.
    Nominal(usize),
    /// The consensus projection of a reflected channel.
    Consensus(TypeId),
}

#[derive(Clone, Debug)]
/// Declared members of a linked nominal type.
pub enum Members {
    /// Case names with optional payload types.
    Enum(Vec<(SmolStr, Option<TypeId>)>),
    /// Tag field and named payload types of a discriminated union.
    Tagged(SmolStr, Vec<(SmolStr, TypeId)>),
    /// Each field carries its name, type and requiredness.
    Struct(Vec<(SmolStr, TypeId, bool)>),
}

/// Immutable linked value types scoped to one compiled module and its registrations.
#[derive(Debug, Default)]
pub struct TypeGraph {
    types: Vec<Type>,
    nominal: Vec<(SmolStr, Members)>,
    nominal_modules: FxHashMap<usize, SmolStr>,
    nominal_qualified: FxHashMap<usize, SmolStr>,
    nominal_arguments: FxHashMap<usize, Vec<TypeId>>,
    declarations: FxHashMap<SourceSpan, TypeId>,
    warnings: Arc<[Diagnostic]>,
}

impl TypeGraph {
    /// Non-fatal source diagnostics emitted while linking this module.
    pub fn warnings(&self) -> &[Diagnostic] {
        &self.warnings
    }

    /// Returns the linked type of a declaration, including its source projection.
    pub fn declaration_type(&self, span: SourceSpan) -> Option<TypeId> {
        self.declarations.get(&span).copied()
    }

    /// Resolves an ID obtained from this graph.
    pub fn get_type(&self, id: TypeId) -> Option<&Type> {
        self.types.get(id.0)
    }

    /// Returns the name and members of a nominal record or enum in this graph.
    pub fn nominal_type(&self, id: TypeId) -> Option<(&str, &Members)> {
        let Type::Nominal(index) = self.get_type(id)? else {
            return None;
        };
        let (name, members) = &self.nominal[*index];
        Some((name, members))
    }

    pub(crate) fn nonnull(&self, id: TypeId) -> TypeId {
        match self.types[id.0] {
            Type::Nullable(inner) => inner,
            _ => id,
        }
    }

    fn opaque(&self, id: TypeId) -> bool {
        matches!(&self.types[self.nonnull(id).0], Type::Scalar(name, _) if name.starts_with(TYPE_PARAMETER))
    }

    pub(crate) fn case(&self, id: TypeId, name: &str) -> Option<Option<TypeId>> {
        match self.get_type(self.nonnull(id))? {
            Type::Nominal(index) => match &self.nominal.get(*index)?.1 {
                Members::Enum(cases) => cases
                    .iter()
                    .find_map(|(case, ty)| (case == name).then_some(*ty)),
                Members::Struct(_) | Members::Tagged(..) => None,
            },
            Type::Consensus(inner) => match name {
                "Same" => Some(Some(*inner)),
                "SameNull" | "Mixed" => Some(None),
                "Unavailable" => self
                    .types
                    .iter()
                    .position(
                        |ty| matches!(ty, Type::Scalar(name, ValueKind::Str) if name == "String"),
                    )
                    .map(|index| Some(TypeId(index))),
                _ => None,
            },
            _ => None,
        }
    }

    fn accepts_kind(&self, id: TypeId, kind: ValueKind) -> bool {
        let base = self.nonnull(id);
        if kind == ValueKind::Null && base != id {
            return true;
        }
        if self.opaque(id) {
            return false;
        }
        match &self.types[base.0] {
            Type::Value => matches!(
                kind,
                ValueKind::Null
                    | ValueKind::Bool
                    | ValueKind::I64
                    | ValueKind::U64
                    | ValueKind::F64
                    | ValueKind::Str
                    | ValueKind::List
                    | ValueKind::Object
            ),
            Type::RowKey => matches!(kind, ValueKind::Str | ValueKind::I64 | ValueKind::U64),
            Type::Scalar(name, ValueKind::Str) if name == "RichText" => {
                matches!(kind, ValueKind::Str | ValueKind::Object)
            }
            Type::Scalar(_, ValueKind::Length) | Type::Size => {
                matches!(kind, ValueKind::Length | ValueKind::Str)
            }
            Type::Scalar(_, expected) => {
                *expected == kind || *expected == ValueKind::F64 && kind == ValueKind::I64
            }
            Type::Action(_) | Type::Union(_) | Type::NodeRef => kind == ValueKind::Str,
            Type::List(_) | Type::Tuple(_) => kind == ValueKind::List,
            Type::Map(_) | Type::Record(_) | Type::PayloadFields(_) => kind == ValueKind::Object,
            Type::Auto => kind == ValueKind::Length,
            Type::TrackSize => matches!(kind, ValueKind::Length | ValueKind::Str),
            Type::Nominal(index) => match &self.nominal[*index].1 {
                Members::Enum(cases) => match kind {
                    ValueKind::Str => cases.iter().any(|(_, payload)| payload.is_none()),
                    ValueKind::Object => cases.iter().any(|(_, payload)| payload.is_some()),
                    _ => false,
                },
                Members::Struct(_) | Members::Tagged(..) => kind == ValueKind::Object,
            },
            Type::Consensus(_) => matches!(kind, ValueKind::Str | ValueKind::Object),
            Type::Nullable(_) => false,
        }
    }

    pub(crate) fn accepts_action(&self, id: TypeId, value: &UiValue) -> bool {
        self.accepts_value(id, value, 0, true)
    }

    fn accepts_value(&self, id: TypeId, value: &UiValue, depth: usize, action: bool) -> bool {
        if depth >= MAX_WIRE_DEPTH {
            return false;
        }
        let ty = &self.types[self.nonnull(id).0];
        let accepts = |id, value| self.accepts_value(id, value, depth + 1, action);
        if action {
            match (ty, value) {
                (Type::Scalar(_, ValueKind::Length) | Type::Size, value)
                    if *value != UiValue::Null =>
                {
                    return crate::ActionWireEnvelope::decode_length_payload(
                        value,
                        *ty == Type::Size,
                    )
                    .is_some();
                }
                (Type::Nominal(index), UiValue::List(values)) => match &self.nominal[*index].1 {
                    Members::Struct(fields) => {
                        return fields.len() == values.len()
                            && fields
                                .iter()
                                .zip(values.iter())
                                .all(|((_, ty, _), value)| accepts(*ty, value));
                    }
                    Members::Enum(cases) => {
                        return matches!(values.as_ref(), [UiValue::U64(tag), value]
                                if usize::try_from(*tag).ok().and_then(|tag| cases.get(tag)).and_then(|(_, ty)| *ty).is_some_and(|ty| accepts(ty, value)));
                    }
                    Members::Tagged(..) => {}
                },
                (Type::Nominal(index), UiValue::U64(tag)) => {
                    return matches!(&self.nominal[*index].1, Members::Enum(cases)
                        if usize::try_from(*tag).ok().and_then(|tag| cases.get(tag)).is_some_and(|(_, ty)| ty.is_none()));
                }
                (Type::PayloadFields(fields), UiValue::List(values)) => {
                    return fields.len() == values.len()
                        && fields
                            .iter()
                            .zip(values.iter())
                            .all(|((_, ty), value)| accepts(*ty, value));
                }
                _ => {}
            }
        }
        if !self.accepts_kind(id, crate::expr::value_kind(value)) {
            return false;
        }
        if fret_core::layout::CalcLengths::has_expression_tag(value) {
            return matches!(
                ty,
                Type::Scalar(_, ValueKind::Length) | Type::Size | Type::TrackSize
            ) && fret_core::layout::CalcLengths::is_expression(value);
        }
        if matches!(value, UiValue::Length(Length::Calc(_))) {
            return false;
        }
        let next = depth + 1;
        match (ty, value) {
            (Type::Auto, UiValue::Length(length)) => *length == Length::Auto,
            (ty @ (Type::Scalar(_, ValueKind::Length) | Type::Size), value)
                if *value != UiValue::Null =>
            {
                crate::value::valid_layout_length(value, *ty == Type::Size)
            }
            (Type::Scalar(name, ValueKind::Str), UiValue::Object(_)) if name == "RichText" => {
                crate::patch::rich_text::valid_structured(value)
            }
            (Type::List(item), UiValue::List(values)) => {
                values.iter().all(|value| accepts(*item, value))
            }
            (Type::Tuple(items), UiValue::List(values)) => {
                items.len() == values.len()
                    && items
                        .iter()
                        .zip(values.iter())
                        .all(|(&item, value)| accepts(item, value))
            }
            (Type::Map(item), UiValue::Object(values)) => {
                values.values().all(|value| accepts(*item, value))
            }
            (Type::PayloadFields(fields) | Type::Record(fields), UiValue::Object(values)) => {
                fields.len() == values.len()
                    && fields
                        .iter()
                        .all(|(name, ty)| values.get(name).is_some_and(|value| accepts(*ty, value)))
            }
            (Type::TrackSize, UiValue::Str(value)) => crate::expr::valid_track_text(value),
            (Type::Nominal(index), UiValue::Object(values)) => match &self.nominal[*index].1 {
                Members::Struct(fields) => {
                    values
                        .keys()
                        .all(|key| fields.iter().any(|(field, ..)| field == key))
                        && fields.iter().all(|(name, ty, required)| {
                            values
                                .get(name)
                                .map_or(!action && !required, |value| accepts(*ty, value))
                        })
                }
                Members::Enum(_) => {
                    self.accepts_variant(id, values.iter(), values.len(), next, action)
                }
                Members::Tagged(tag, cases) => values
                    .get(tag)
                    .and_then(UiValue::as_str)
                    .and_then(|case| cases.iter().find(|(name, _)| name == case))
                    .is_some_and(|(_, ty)| accepts(*ty, value)),
            },
            (Type::Consensus(_), UiValue::Object(values)) => {
                values.get("Same") != Some(&UiValue::Null)
                    && self.accepts_variant(id, values.iter(), values.len(), next, action)
            }
            (Type::Nominal(_) | Type::Consensus(_), UiValue::Str(name)) => {
                self.case(id, name) == Some(None)
            }
            (Type::Union(values), UiValue::Str(value)) => {
                values.iter().any(|expected| expected == value.as_ref())
            }
            (Type::Scalar(_, ValueKind::F64), UiValue::I64(value)) => {
                value.unsigned_abs() <= crate::MAX_EXACT_INTEGER
            }
            (Type::Value | Type::Scalar(_, ValueKind::List | ValueKind::Object), _) => {
                crate::action_wire::valid_dynamic_payload(value, depth)
            }
            _ => crate::value::value_is_finite(value),
        }
    }

    fn accepts_variant<'a>(
        &self,
        id: TypeId,
        mut fields: impl Iterator<Item = (&'a SmolStr, &'a UiValue)>,
        len: usize,
        depth: usize,
        action: bool,
    ) -> bool {
        len == 1
            && fields.next().is_some_and(|(key, value)| {
                self.case(id, key).flatten().is_some_and(|ty| {
                    if matches!(self.types[ty.0], Type::PayloadFields(_)) {
                        value
                            .as_object()
                            .filter(|fields| fields.len() == 1)
                            .and_then(|fields| fields.get("fields"))
                            .is_some_and(|fields| self.accepts_value(ty, fields, depth + 1, action))
                    } else {
                        self.accepts_value(ty, value, depth, action)
                    }
                })
            })
    }
}

#[derive(Default)]
struct Linker {
    graph: TypeGraph,
    interned: FxHashMap<Type, TypeId>,
    names: FxHashMap<(u32, SmolStr), (TypeId, bool)>,
    module_names: Vec<SmolStr>,
    adapters: FxHashMap<SmolStr, crate::schema::AdapterDescriptor>,
    cells: FxHashMap<TypeId, TypeId>,
    cell_region: Option<TypeId>,
}

impl Linker {
    fn qualified_type(&self, file: u32, name: &str) -> SmolStr {
        let module = self
            .module_names
            .get(file as usize)
            .map_or("main", SmolStr::as_str);
        format!("{module}::{name}").into()
    }

    fn virtual_region(&mut self) -> TypeId {
        if let Some(region) = self.cell_region {
            return region;
        }
        use crate::patch::VirtualRegion::{Body, ColumnHeader, Corner, RowHeader};
        let index = self.graph.nominal.len();
        self.graph.nominal.push((
            "VirtualRegion".into(),
            Members::Enum(
                [Corner, ColumnHeader, RowHeader, Body]
                    .into_iter()
                    .map(|region| (region.name().into(), None))
                    .collect(),
            ),
        ));
        let region = self.intern(Type::Nominal(index));
        self.cell_region = Some(region);
        region
    }

    fn virtual_cell(&mut self, value: TypeId) -> TypeId {
        use fret_loader::schema::{VIRTUAL_CELL_FIELDS, VirtualCellFieldKind as Kind};
        if let Some(&cell) = self.cells.get(&value) {
            return cell;
        }
        let region = self.virtual_region();
        let key = self.intern(Type::RowKey);
        let index_ty = self.intern(Type::Scalar("Int".into(), ValueKind::I64));
        let index = self.graph.nominal.len();
        self.graph.nominal.push((
            "VirtualCell".into(),
            Members::Struct(
                VIRTUAL_CELL_FIELDS
                    .iter()
                    .map(|&(name, kind)| {
                        let ty = match kind {
                            Kind::Int => index_ty,
                            Kind::RowKey => key,
                            Kind::Region => region,
                            Kind::Payload => value,
                        };
                        (name.into(), ty, true)
                    })
                    .collect(),
            ),
        ));
        let cell = self.intern(Type::Nominal(index));
        self.graph.nominal_arguments.insert(index, vec![value]);
        self.cells.insert(value, cell);
        cell
    }

    fn intern(&mut self, ty: Type) -> TypeId {
        *self.interned.entry(ty).or_insert_with_key(|ty| {
            let id = TypeId(self.graph.types.len());
            self.graph.types.push(ty.clone());
            id
        })
    }

    fn nullable(&mut self, id: TypeId) -> TypeId {
        if self.graph.nonnull(id) != id
            || matches!(&self.graph.types[id.0], Type::Scalar(name, ValueKind::Null) if name == "Null")
        {
            id
        } else {
            self.intern(Type::Nullable(id))
        }
    }

    fn scalar_type(&mut self, name: &str) -> Option<TypeId> {
        let kind = scalar(name)?;
        let name = match name {
            "UInt" | "U64" | "Float" | "F64" | "I64" => crate::schema::author_type_name(kind),
            _ => name,
        };
        Some(self.intern(Type::Scalar(name.into(), kind)))
    }

    fn reserve(&mut self, span: SourceSpan, name: &str, exported: bool) -> Parsed<usize> {
        let file = span.file_id;
        let index = self.graph.nominal.len();
        let id = self.intern(Type::Nominal(index));
        span.ensure(
            self.names
                .insert((file, name.into()), (id, exported))
                .is_none(),
            "duplicate nominal type",
        )?;
        self.graph
            .nominal
            .push((name.into(), Members::Struct(Vec::new())));
        let qualified = if name.contains("::") {
            name.into()
        } else {
            self.qualified_type(file, name)
        };
        self.graph.nominal_qualified.insert(index, qualified);
        Ok(index)
    }

    fn nominal(&self, file: u32, name: &str) -> Option<TypeId> {
        let name = SmolStr::new(name);
        self.names
            .get(&(file, name.clone()))
            .or_else(|| self.names.get(&(u32::MAX, name)))
            .map(|(id, _)| *id)
    }

    fn qualify_descriptor_type(&mut self, index: usize, package: &str, name: &str) {
        let qualified: SmolStr = format!("{}::{name}", canonical_module_name(package)).into();
        let id = self.intern(Type::Nominal(index));
        self.names.insert((u32::MAX, qualified.clone()), (id, true));
        self.graph.nominal_qualified.insert(index, qualified);
        self.graph.nominal_modules.insert(index, package.into());
    }
}

fn scalar(name: &str) -> Option<ValueKind> {
    Some(match name {
        "I64" | "Material" => ValueKind::I64,
        "U64" | "UInt" => ValueKind::U64,
        "Angle" | "Duration" | "Float" | "F64" => ValueKind::F64,
        "Filter" | "Role" | "PartName" | "RichText" | "Asset" => ValueKind::Str,
        _ => ValueKind::from_author_type_name(name).filter(|kind| *kind != ValueKind::List)?,
    })
}

impl Linker {
    fn register_adapters(&mut self, descriptor: &crate::schema::TagDescriptor) -> Parsed<()> {
        if !descriptor.adapters.is_empty() {
            let span = SourceSpan::default();
            crate::schema::validate_descriptor(descriptor)
                .map_err(|error| invalid(span, error.to_string()))?;
            for adapter in &descriptor.adapters {
                span.ensure(
                    self.adapters
                        .insert(adapter.id.as_str().into(), adapter.clone())
                        .is_none(),
                    "duplicate virtual adapter descriptor ID",
                )?;
            }
        }
        Ok(())
    }
}

pub(crate) fn registered_types(tags: &[CustomTagSpec]) -> Parsed<Arc<TypeGraph>> {
    let mut linker = Linker::default();
    link_registered_types(&mut linker, tags)?;
    verify_acyclic(&linker.graph, SourceSpan::default())?;
    Ok(Arc::new(linker.graph))
}

#[cfg(feature = "source")]
pub(crate) fn bundle_types(
    tags: &[CustomTagSpec],
    source: &crate::UiBlueprint,
    compilation: &crate::blueprint::source_compile::SourceCompilation,
) -> Parsed<Arc<TypeGraph>> {
    use fret_loader::*;

    let mut linker = Linker::default();
    link_registered_types(&mut linker, tags)?;
    verify_acyclic(&linker.graph, SourceSpan::default())?;
    linker.graph.warnings = Arc::clone(&compilation.warnings);

    let host = &compilation.host_types;
    let scalars = [
        (TY_BOOL_ID, "Bool", ValueKind::Bool),
        (TY_INT_ID, "Int", ValueKind::I64),
        (TY_U64_ID, "u64", ValueKind::U64),
        (TY_NUMBER_ID, "Number", ValueKind::F64),
        (TY_RATIO_ID, "Ratio", ValueKind::F64),
        (TY_RATIO_SCALE_ID, "RatioScale", ValueKind::F64),
        (TY_LENGTH_ID, "Length", ValueKind::Length),
        (TY_ANGLE_ID, "Angle", ValueKind::F64),
        (TY_DURATION_ID, "Duration", ValueKind::F64),
        (TY_COLOR_ID, "Color", ValueKind::Color),
        (TY_STRING_ID, "String", ValueKind::Str),
    ];
    let unsupported = linker.intern(Type::Union(Vec::new()));
    let mut ids: BTreeMap<_, _> = scalars
        .into_iter()
        .map(|(id, name, kind)| (id, linker.intern(Type::Scalar(name.into(), kind))))
        .collect();
    ids.insert(TY_SIZE_SPEC_ID, linker.intern(Type::Size));
    // Reserve every ID before connecting members. A List can close a recursive type.
    for &id in host.nominal.keys() {
        let local = TypeId(linker.graph.types.len());
        linker.graph.types.push(Type::Union(Vec::new()));
        ids.insert(id, local);
    }
    let resolve = |linker: &mut Linker, id: u16| {
        let base = ids
            .get(&(id & !NULLABLE_TYPE_BIT))
            .copied()
            .unwrap_or(unsupported);
        if id & NULLABLE_TYPE_BIT == 0 {
            base
        } else {
            linker.nullable(base)
        }
    };
    for (&id, ty) in &host.nominal {
        let members: Vec<_> = ty
            .members
            .iter()
            .map(|(name, id)| (SmolStr::new(name), id.map(|id| resolve(&mut linker, id))))
            .collect();
        let shape = match ty.kind {
            NominalTypeKind::Struct if ty.name.is_empty() => Type::PayloadFields(
                members
                    .into_iter()
                    .map(|(name, id)| (name, id.unwrap_or(unsupported)))
                    .collect(),
            ),
            NominalTypeKind::Struct | NominalTypeKind::Enum => {
                let index = linker.graph.nominal.len();
                let members = if ty.kind == NominalTypeKind::Enum {
                    Members::Enum(members)
                } else {
                    Members::Struct(
                        members
                            .into_iter()
                            .map(|(name, id)| (name, id.unwrap_or(unsupported), true))
                            .collect(),
                    )
                };
                linker
                    .graph
                    .nominal
                    .push((ty.name.as_str().into(), members));
                Type::Nominal(index)
            }
            NominalTypeKind::List => Type::List(
                members
                    .first()
                    .and_then(|(_, id)| *id)
                    .unwrap_or(unsupported),
            ),
            NominalTypeKind::Tuple => Type::Tuple(
                members
                    .into_iter()
                    .map(|(_, id)| id.unwrap_or(unsupported))
                    .collect(),
            ),
            _ => continue,
        };
        linker.graph.types[ids[&id].0] = shape;
    }
    for declaration in source.declarations("action") {
        if let Some(&id) = host.actions.get(declaration.name()?) {
            let id = resolve(&mut linker, id);
            linker.graph.declarations.insert(declaration.span, id);
        }
    }
    Ok(Arc::new(linker.graph))
}

fn link_registered_types(linker: &mut Linker, tags: &[CustomTagSpec]) -> Parsed<()> {
    let mut descriptors = Vec::new();
    let mut fallback = Vec::new();
    for tag in tags {
        if let Some(descriptor) = tag
            .try_authoring_descriptor()
            .map_err(|error| invalid(SourceSpan::default(), error.to_string()))?
        {
            descriptors.push(descriptor);
        } else {
            fallback.extend(tag.record_types());
        }
    }
    for descriptor in &descriptors {
        linker.register_adapters(descriptor)?;
    }
    link_descriptor_types(
        linker,
        descriptors
            .iter()
            .flat_map(|descriptor| {
                descriptor
                    .types
                    .iter()
                    .map(|record| (Some(descriptor.package.as_str()), record))
            })
            .chain(fallback.iter().map(|record| (None, record))),
        descriptors.iter().flat_map(|descriptor| {
            descriptor
                .variants
                .iter()
                .map(|variant| (descriptor.package.as_str(), variant))
        }),
    )
}

fn member_types(members: &Members) -> Vec<TypeId> {
    match members {
        Members::Enum(cases) => cases.iter().filter_map(|(_, ty)| *ty).collect(),
        Members::Struct(fields) => fields.iter().map(|(_, ty, _)| *ty).collect(),
        Members::Tagged(_, cases) => cases.iter().map(|(_, ty)| *ty).collect(),
    }
}

fn verify_acyclic(graph: &TypeGraph, span: SourceSpan) -> Parsed<()> {
    fn visit(
        graph: &TypeGraph,
        index: usize,
        state: &mut [u8],
        depth: usize,
        span: SourceSpan,
    ) -> Parsed<()> {
        span.ensure(depth < 126, "nominal type depth limit exceeded")?;
        match state[index] {
            1 => {
                return Err(invalid(
                    span,
                    format!("cyclic value type `{}`", graph.nominal[index].0),
                ));
            }
            2 => return Ok(()),
            _ => state[index] = 1,
        }
        let mut pending = member_types(&graph.nominal[index].1);
        while let Some(id) = pending.pop() {
            match &graph.types[id.0] {
                Type::Nominal(next) => visit(graph, *next, state, depth + 1, span)?,
                Type::List(item)
                | Type::Map(item)
                | Type::Nullable(item)
                | Type::Consensus(item)
                | Type::Action(Some(item)) => pending.push(*item),
                Type::Tuple(items) => pending.extend(items.iter().copied()),
                Type::PayloadFields(fields) | Type::Record(fields) => {
                    pending.extend(fields.iter().map(|(_, ty)| *ty))
                }
                _ => {}
            }
        }
        state[index] = 2;
        Ok(())
    }
    let mut state = vec![0; graph.nominal.len()];
    for index in 0..state.len() {
        visit(graph, index, &mut state, 0, span)?;
    }
    Ok(())
}

pub(crate) fn validate_descriptor_types(descriptor: &crate::schema::TagDescriptor) -> Parsed<()> {
    let mut linker = Linker::default();
    link_descriptor_types(
        &mut linker,
        descriptor
            .types
            .iter()
            .map(|record| (Some(descriptor.package.as_str()), record)),
        descriptor
            .variants
            .iter()
            .map(|variant| (descriptor.package.as_str(), variant)),
    )?;
    verify_acyclic(&linker.graph, SourceSpan::default())
}

fn link_descriptor_types<'a>(
    linker: &mut Linker,
    records: impl IntoIterator<Item = (Option<&'a str>, &'a crate::schema::TypeDescriptor)>,
    variants: impl IntoIterator<Item = (&'a str, &'a crate::schema::VariantDescriptor)>,
) -> Parsed<()> {
    let span = SourceSpan {
        file_id: u32::MAX,
        ..SourceSpan::default()
    };
    let mut registered_records = Vec::new();
    let mut registered_variants = Vec::new();
    for (package, descriptor) in records {
        if registered_records
            .iter()
            .any(|(existing, _)| *existing == descriptor)
        {
            continue;
        }
        let index = linker.reserve(span, &descriptor.id, true)?;
        if let Some(package) = package {
            linker.qualify_descriptor_type(index, package, &descriptor.id);
        }
        registered_records.push((descriptor, index));
    }
    for (package, descriptor) in variants {
        if registered_variants
            .iter()
            .any(|(existing, _)| *existing == descriptor)
        {
            continue;
        }
        let index = linker.reserve(span, &descriptor.id, true)?;
        linker.qualify_descriptor_type(index, package, &descriptor.id);
        registered_variants.push((descriptor, index));
    }
    for (descriptor, index) in registered_records {
        let mut fields = Vec::new();
        for field in &descriptor.fields {
            let ty = match field.kind.as_str() {
                "List" => {
                    let item = linker.intern(Type::Value);
                    linker.intern(Type::List(item))
                }
                "Scalar" => linker.intern(Type::Scalar("Number".into(), ValueKind::F64)),
                kind => linker.read_metadata(span, kind)?,
            };
            let ty = if field.nullable && linker.graph.nonnull(ty) == ty {
                linker.intern(Type::Nullable(ty))
            } else {
                ty
            };
            fields.push((field.key.as_str().into(), ty, field.required));
        }
        linker.graph.nominal[index].1 = Members::Struct(fields);
    }
    for (descriptor, index) in registered_variants {
        let mut cases = Vec::new();
        for case in &descriptor.cases {
            let ty = if let Some(fields) = &case.fields {
                Some(linker.descriptor_fields(span, fields)?)
            } else {
                case.payload
                    .as_deref()
                    .map(|kind| linker.read_metadata(span, kind))
                    .transpose()?
            };
            cases.push((case.name.as_str().into(), ty));
        }
        linker.graph.nominal[index].1 = match descriptor.kind {
            crate::schema::VariantKind::Enum => Members::Enum(cases),
            crate::schema::VariantKind::Tagged => Members::Tagged(
                need(
                    descriptor.tag_field.as_deref(),
                    span,
                    "missing discriminant field",
                )?
                .into(),
                cases
                    .into_iter()
                    .map(|(name, ty)| Ok((name, need(ty, span, "tagged case requires a record")?)))
                    .collect::<Parsed<_>>()?,
            ),
        };
    }
    Ok(())
}

const TYPE_PARAMETER: &str = "@type-parameter:";

fn canonical_module_name(module: &str) -> String {
    use std::fmt::Write as _;

    module
        .split('/')
        .map(|segment| {
            let mut part = String::new();
            for byte in segment.bytes() {
                if byte.is_ascii_alphanumeric() {
                    part.push(char::from(byte));
                } else {
                    let _ = write!(part, "_{byte:02x}");
                }
            }
            if part.as_bytes().first().is_none_or(u8::is_ascii_digit) {
                part.insert(0, '_');
            }
            part
        })
        .collect::<Vec<_>>()
        .join("::")
}

impl Linker {
    fn descriptor_fields(
        &mut self,
        span: SourceSpan,
        fields: &[crate::schema::NamedPayloadField],
    ) -> Parsed<TypeId> {
        let fields = fields
            .iter()
            .map(|field| {
                let ty = self.read_metadata(span, &field.kind)?;
                let ty = if field.nullable {
                    self.nullable(ty)
                } else {
                    ty
                };
                Ok((field.name.as_str().into(), ty))
            })
            .collect::<Parsed<_>>()?;
        Ok(self.intern(Type::PayloadFields(fields)))
    }
}
