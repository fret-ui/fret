//! Arena-backed HIR type graph, generic inference, and constant value domain.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::Taint;
use crate::{
    PublicType, PublicTypeGraph,
    hir::{BodyHir, Handle, HirStmt, HirType, OwnerId},
    query::PackageId,
};
use fret_loader::schema::PRELUDE_ENUMS;

/// Dense identifier into a [`TypeArena`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TypeId(u32);

impl TypeId {
    /// Poison propagated from a failed semantic check. Never an arena index.
    pub const ERROR: Self = Self(u32::MAX);

    /// Zero-based arena index.
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub(crate) const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}

/// Origin identity of a nominal declaration (`struct`, `enum`, or `tokens`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct NominalOrigin {
    /// Owning declaration identity.
    pub owner: OwnerId,
    /// Owning package identity (distinguishes cross-package exhaustiveness).
    pub package: PackageId,
}

impl NominalOrigin {
    /// Constructs a nominal origin pairing declaration and package identity.
    pub const fn new(owner: OwnerId, package: PackageId) -> Self {
        Self { owner, package }
    }
}

/// Built-in scalar and resource primitives in `@fret(1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PrimitiveType {
    /// `Bool`.
    Bool,
    /// `Int`.
    Int,
    /// `u64` / `RowKey`.
    U64,
    /// `Number`.
    Number,
    /// `Ratio`.
    Ratio,
    /// `RatioScale`.
    RatioScale,
    /// `Length`.
    Length,
    /// Length constrained to absolute units.
    NonPercentLength,
    /// `Angle`.
    Angle,
    /// `Duration`.
    Duration,
    /// `Color`.
    Color,
    /// `Gradient`.
    Gradient,
    /// `String`.
    String,
    /// `RichSpan`.
    RichSpan,
    /// `RichText`.
    RichText,
    /// A scalar length or an unbounded upper constraint.
    UpperBound,
    /// Preferred axis sizing policy.
    Size,
    /// `TrackSize`.
    TrackSize,
    /// `AssetRef<Icon>`.
    AssetIcon,
    /// `AssetRef<Image>`.
    AssetImage,
    /// `AssetRef<Cue>`.
    AssetCue,
    /// `AssetRef<Font>`.
    AssetFont,
    /// `AssetRef<Cursor>`.
    AssetCursor,
    /// `null` literal type.
    Null,
}

impl PrimitiveType {
    pub(crate) fn abi(self) -> u16 {
        use fret_loader::*;
        match self {
            Self::Bool => TY_BOOL_ID,
            Self::Int => TY_INT_ID,
            Self::U64 => TY_U64_ID,
            Self::Number => TY_NUMBER_ID,
            Self::Ratio => TY_RATIO_ID,
            Self::RatioScale => TY_RATIO_SCALE_ID,
            Self::Length | Self::NonPercentLength => TY_LENGTH_ID,
            Self::UpperBound => TY_LENGTH_ID | NULLABLE_TYPE_BIT,
            Self::Angle => TY_ANGLE_ID,
            Self::Duration => TY_DURATION_ID,
            Self::Color => TY_COLOR_ID,
            Self::Gradient => TY_GRADIENT_ID,
            Self::String => TY_STRING_ID,
            Self::RichSpan => TY_RICH_SPAN_ID,
            Self::RichText => TY_RICH_TEXT_ID,
            Self::Size => TY_SIZE_SPEC_ID,
            Self::TrackSize => TY_TRACK_SIZE_ID,
            Self::AssetIcon => TY_ASSET_ICON_ID,
            Self::AssetImage => TY_ASSET_IMAGE_ID,
            Self::AssetCue => TY_ASSET_CUE_ID,
            Self::AssetFont => TY_ASSET_FONT_ID,
            Self::AssetCursor => TY_ASSET_CURSOR_ID,
            Self::Null => TY_NULL_LITERAL,
        }
    }

    /// Canonical source spelling of this primitive type.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bool => "Bool",
            Self::Int => "Int",
            Self::U64 => "u64",
            Self::Number => "Number",
            Self::Ratio => "Ratio",
            Self::RatioScale => "RatioScale",
            Self::Length => "Length",
            Self::NonPercentLength => "NonPercentLength",
            Self::Angle => "Angle",
            Self::Duration => "Duration",
            Self::Color => "Color",
            Self::Gradient => "Gradient",
            Self::String => "String",
            Self::RichSpan => "RichSpan",
            Self::RichText => "RichText",
            Self::UpperBound => "UpperBound",
            Self::Size => "Size",
            Self::TrackSize => "TrackSize",
            Self::AssetIcon => "AssetRef<Icon>",
            Self::AssetImage => "AssetRef<Image>",
            Self::AssetCue => "AssetRef<Cue>",
            Self::AssetFont => "AssetRef<Font>",
            Self::AssetCursor => "AssetRef<Cursor>",
            Self::Null => "null",
        }
    }

    /// Looks up a built-in scalar type name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Bool" => Self::Bool,
            "Int" => Self::Int,
            "u64" | "U64" | "RowKey" => Self::U64,
            "Number" | "f32" => Self::Number,
            "Ratio" => Self::Ratio,
            "RatioScale" => Self::RatioScale,
            "Length" => Self::Length,
            "NonPercentLength" => Self::NonPercentLength,
            "Angle" => Self::Angle,
            "Duration" => Self::Duration,
            "Color" => Self::Color,
            "Gradient" => Self::Gradient,
            "String" => Self::String,
            "RichSpan" => Self::RichSpan,
            "RichText" => Self::RichText,
            "UpperBound" => Self::UpperBound,
            "Size" => Self::Size,
            "TrackSize" => Self::TrackSize,
            _ => return None,
        })
    }

    /// True for `Int`, `Number`, and `Ratio`.
    pub const fn is_ordinary_numeric(self) -> bool {
        matches!(self, Self::Int | Self::Number | Self::Ratio)
    }

    /// True for `Length`, `Angle`, and `Duration`.
    pub const fn is_dimensional(self) -> bool {
        matches!(
            self,
            Self::Length | Self::NonPercentLength | Self::Angle | Self::Duration
        )
    }
}

/// Kind of nominal definition registered in [`TypeArena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NominalKind {
    /// Nominal `struct`.
    Struct,
    /// Nominal `enum`.
    Enum,
    /// Built-in prelude enum (e.g. `AnchorSide`, `ColorScheme`).
    PreludeEnum,
}

/// Instantiated nominal definition stored in [`TypeArena`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct NominalDef {
    /// Structural kind (`Struct`, `Enum`, `PreludeEnum`).
    pub kind: NominalKind,
    /// Declaration name.
    pub name: String,
    /// Source origin (`None` for prelude enums and synthetic built-in records like `TextStyle`).
    pub origin: Option<NominalOrigin>,
    /// Concrete type arguments supplied at instantiation.
    pub type_args: Vec<TypeId>,
    /// Field or variant members. For unit enum variants, the payload type is `None`.
    pub members: Vec<(String, Option<TypeId>)>,
}

/// Interned semantic type node in [`TypeArena`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TypeKind {
    /// Built-in scalar or asset primitive.
    Primitive(PrimitiveType),
    /// Generic type parameter scoped to a declaration (ordinal + spelling).
    TypeParam {
        /// Owning declaration.
        owner: OwnerId,
        /// Zero-based position in the parameter list.
        position: u16,
        /// Authored parameter name.
        name: String,
    },
    /// Nullable option `T?`.
    Option(TypeId),
    /// `List<T>`.
    List(TypeId),
    /// `Secret<T>` opaque taint envelope.
    Secret(TypeId),
    /// `VirtualAdapter<T>`.
    VirtualAdapter(TypeId),
    /// A host-owned table indexed by an exact public discrete key.
    KeyedTable(TypeId, TypeId),
    /// Tuple `(T0, T1, ...)`.
    Tuple(Vec<TypeId>),
    /// Anonymous structural record `{ k0: T0, ... }`.
    Record(Vec<(String, TypeId)>),
    /// Instantiated nominal struct or enum.
    Nominal(NominalDef),
    /// A diagnosed error. Absorbs enclosing types and branch joins.
    Error,
    /// An unresolved inference hole.
    Unknown,
}

/// Failure raised during HIR type construction or resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypeError {
    /// Type name not found or argument arity mismatch (`E201`).
    Unknown,
    /// Nested `Secret<Secret<T>>` (`E506`).
    NestedSecret,
    /// Non-public key.
    SecretKey,
    /// Nullable or non-discrete key.
    InvalidKey,
    /// Cyclic type alias or infinite generic recursion (`E216`).
    Cycle,
}

impl TypeError {
    /// Canonical diagnostic code for this type error.
    pub const fn code(self) -> &'static str {
        match self {
            Self::SecretKey => "E501",
            Self::InvalidKey => "E205",
            Self::Unknown => "E201",
            Self::NestedSecret => "E506",
            Self::Cycle => "E216",
        }
    }

    /// Canonical diagnostic message for this type error.
    pub const fn message(self) -> &'static str {
        match self {
            Self::SecretKey => "table key must be public",
            Self::InvalidKey => {
                "table key must be a non-null Int, U64, RowKey, String or unit enum"
            }
            Self::Unknown => "unknown type or invalid number of type arguments",
            Self::NestedSecret => "a Secret cannot directly wrap another Secret",
            Self::Cycle => "type alias or generic specialization is recursive",
        }
    }
}

/// Generic substitution map from type parameter names to resolved [`TypeId`]s.
pub type TypeSubst = BTreeMap<String, TypeId>;

/// Interned type table used by semantic resolution, taint checking, and public API projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeArena {
    types: Vec<TypeKind>,
    intern: BTreeMap<TypeKind, TypeId>,
    nominal_by_key: BTreeMap<(NominalOrigin, Vec<TypeId>), TypeId>,
    poisoned_nominals: BTreeSet<TypeId>,
}

impl Default for TypeArena {
    fn default() -> Self {
        Self::new()
    }
}

impl TypeArena {
    /// Creates an empty type arena pre-seeded with built-in primitives.
    pub fn new() -> Self {
        let mut arena = Self {
            types: Vec::new(),
            intern: BTreeMap::new(),
            nominal_by_key: BTreeMap::new(),
            poisoned_nominals: BTreeSet::new(),
        };
        // Pre-seed primitives so common lookups are fast and stable.
        for prim in [
            PrimitiveType::Bool,
            PrimitiveType::Int,
            PrimitiveType::U64,
            PrimitiveType::Number,
            PrimitiveType::Ratio,
            PrimitiveType::RatioScale,
            PrimitiveType::Length,
            PrimitiveType::Angle,
            PrimitiveType::Duration,
            PrimitiveType::Color,
            PrimitiveType::Gradient,
            PrimitiveType::String,
            PrimitiveType::RichSpan,
            PrimitiveType::RichText,
            PrimitiveType::UpperBound,
            PrimitiveType::Size,
            PrimitiveType::TrackSize,
            PrimitiveType::AssetIcon,
            PrimitiveType::AssetImage,
            PrimitiveType::AssetCue,
            PrimitiveType::AssetFont,
            PrimitiveType::AssetCursor,
            PrimitiveType::Null,
        ] {
            arena.intern(TypeKind::Primitive(prim));
        }
        arena.intern(TypeKind::Unknown);
        arena
    }

    /// Interns a [`TypeKind`] and returns its stable [`TypeId`].
    pub fn intern(&mut self, kind: TypeKind) -> TypeId {
        use TypeKind::*;
        let poisoned = match &kind {
            Error => true,
            Option(t) | Secret(t) | List(t) | VirtualAdapter(t) => *t == TypeId::ERROR,
            KeyedTable(k, v) => [*k, *v].contains(&TypeId::ERROR),
            Tuple(ts) => ts.contains(&TypeId::ERROR),
            Record(fields) => fields.iter().any(|(_, t)| *t == TypeId::ERROR),
            Nominal(def) => {
                def.type_args.contains(&TypeId::ERROR)
                    || def.members.iter().any(|(_, t)| *t == Some(TypeId::ERROR))
            }
            Primitive(_) | TypeParam { .. } | Unknown => false,
        };
        if poisoned {
            return TypeId::ERROR;
        }
        if let Some(&id) = self.intern.get(&kind) {
            return id;
        }
        let id = TypeId::from_raw(self.types.len() as u32);
        self.types.push(kind.clone());
        self.intern.insert(kind, id);
        id
    }

    /// Looks up the [`TypeKind`] for `id`.
    pub fn get(&self, id: TypeId) -> &TypeKind {
        self.types.get(id.index()).unwrap_or(&TypeKind::Error)
    }

    /// Returns the [`TypeId`] of a built-in primitive.
    pub fn primitive(&mut self, prim: PrimitiveType) -> TypeId {
        self.intern(TypeKind::Primitive(prim))
    }

    /// Returns the canonical poison sentinel without allocating a type.
    pub const fn error(&self) -> TypeId {
        TypeId::ERROR
    }

    /// Type checks must defer on holes and avoid repeating errors on poison.
    pub(crate) fn is_indeterminate(&self, ty: TypeId) -> bool {
        matches!(self.get(ty), TypeKind::Unknown | TypeKind::Error)
    }

    /// Returns the unresolved inference hole.
    pub fn unknown(&mut self) -> TypeId {
        self.intern(TypeKind::Unknown)
    }

    /// Returns a declaration-scoped generic parameter type.
    pub fn type_param(&mut self, owner: OwnerId, position: u16, name: String) -> TypeId {
        self.intern(TypeKind::TypeParam {
            owner,
            position,
            name,
        })
    }

    /// Wraps `inner` as nullable `T?` (idempotent if already nullable or `Null`).
    pub fn option(&mut self, inner: TypeId) -> TypeId {
        if matches!(
            self.get(inner),
            TypeKind::Option(_) | TypeKind::Primitive(PrimitiveType::Null)
        ) {
            return inner;
        }
        self.intern(TypeKind::Option(inner))
    }

    /// Strips outer optionality (`T?` -> `T`).
    pub fn strip_option(&self, ty: TypeId) -> TypeId {
        match *self.get(ty) {
            TypeKind::Option(inner) => inner,
            _ => ty,
        }
    }

    /// True if `ty` is directly nullable (`T?` or `null`).
    pub fn is_option(&self, ty: TypeId) -> bool {
        matches!(
            self.get(ty),
            TypeKind::Option(_) | TypeKind::Primitive(PrimitiveType::Null)
        )
    }

    /// True if `ty` is `null` literal type.
    pub fn is_null(&self, ty: TypeId) -> bool {
        matches!(self.get(ty), TypeKind::Primitive(PrimitiveType::Null))
    }

    /// True if `ty` is `Unknown`.
    pub fn is_unknown(&self, ty: TypeId) -> bool {
        matches!(self.get(ty), TypeKind::Unknown)
    }

    /// Constructs `List<elem>`.
    pub fn list(&mut self, elem: TypeId) -> TypeId {
        self.intern(TypeKind::List(elem))
    }

    /// Interns a table after checking the key domain.
    pub fn keyed_table(&mut self, key: TypeId, value: TypeId) -> Result<TypeId, TypeError> {
        if [key, value].contains(&TypeId::ERROR) {
            return Ok(TypeId::ERROR);
        }
        if self.taint(key) != Taint::Public {
            return Err(TypeError::SecretKey);
        }
        if !self.is_discrete_key(key) {
            return Err(TypeError::InvalidKey);
        }
        Ok(self.intern(TypeKind::KeyedTable(key, value)))
    }

    pub(super) fn is_discrete_key(&self, ty: TypeId) -> bool {
        !self.is_option(ty)
            && (matches!(
                self.as_primitive(ty),
                Some(PrimitiveType::Int | PrimitiveType::U64 | PrimitiveType::String)
            ) || self.is_unit_enum(ty))
    }

    /// Constructs `VirtualAdapter<elem>`.
    pub fn virtual_adapter(&mut self, elem: TypeId) -> TypeId {
        self.intern(TypeKind::VirtualAdapter(elem))
    }

    /// Constructs a tuple type `(T0, T1, ...)`.
    pub fn tuple(&mut self, items: Vec<TypeId>) -> TypeId {
        self.intern(TypeKind::Tuple(items))
    }

    /// Constructs an anonymous record type `{ k0: T0, ... }`.
    pub fn record(&mut self, fields: Vec<(String, TypeId)>) -> TypeId {
        self.intern(TypeKind::Record(fields))
    }

    /// Constructs `Secret<inner>`, rejecting nested `Secret<Secret<T>>` (`E506`).
    pub fn secret(&mut self, inner: TypeId) -> Result<TypeId, TypeError> {
        if self.secret_inner(inner).is_some() {
            return Err(TypeError::NestedSecret);
        }
        Ok(self.intern(TypeKind::Secret(inner)))
    }

    /// Lifts `ty` into an outer `Secret<...>` envelope (converting `Secret<T>?` into `Secret<T?>`).
    pub fn lift_secret(&mut self, ty: TypeId) -> Result<TypeId, TypeError> {
        if let Some(inner) = self.secret_inner(ty) {
            if self.is_option(ty) {
                let opt = self.option(inner);
                self.secret(opt)
            } else {
                Ok(ty)
            }
        } else {
            self.secret(ty)
        }
    }

    /// Returns the inner `T` when `ty` is `Secret<T>` or `Secret<T>?`.
    pub fn secret_inner(&self, ty: TypeId) -> Option<TypeId> {
        match *self.get(self.strip_option(ty)) {
            TypeKind::Secret(inner) => Some(inner),
            _ => None,
        }
    }

    /// True when `ty` is nullable at the outer layer (`T?`, `Secret<T>?`) or inner secret layer (`Secret<T?>`).
    pub fn is_any_nullable(&self, ty: TypeId) -> bool {
        self.is_option(ty)
            || self
                .secret_inner(ty)
                .is_some_and(|inner| self.is_option(inner))
    }

    /// Returns the primitive kind if `ty` (stripped of option/secret as requested) is primitive.
    pub fn as_primitive(&self, ty: TypeId) -> Option<PrimitiveType> {
        match *self.get(ty) {
            TypeKind::Primitive(p) => Some(p),
            _ => None,
        }
    }

    /// Returns the element type of `List<T>` or `VirtualAdapter<T>` (stripping outer option).
    pub fn list_elem(&self, ty: TypeId) -> Option<TypeId> {
        match *self.get(self.strip_option(ty)) {
            TypeKind::List(elem) | TypeKind::VirtualAdapter(elem) => Some(elem),
            _ => None,
        }
    }

    /// True if `ty` is `VirtualAdapter<T>`.
    pub fn is_virtual_adapter(&self, ty: TypeId) -> bool {
        matches!(self.get(self.strip_option(ty)), TypeKind::VirtualAdapter(_))
    }

    /// Interns a built-in prelude enum by name (e.g. `AnchorSide`, `ColorScheme`).
    pub fn prelude_enum(&mut self, name: &str) -> Option<TypeId> {
        let cases = PRELUDE_ENUMS
            .iter()
            .find_map(|&(n, cases)| (n == name).then_some(cases))
            .or_else(|| crate::model::nodes::controller_cases(name))?;
        let members = cases.iter().map(|&c| (c.to_owned(), None)).collect();
        Some(self.intern(TypeKind::Nominal(NominalDef {
            kind: NominalKind::PreludeEnum,
            name: name.to_owned(),
            origin: None,
            type_args: Vec::new(),
            members,
        })))
    }

    /// Interns the optional initializer fields of an opaque typography token.
    pub fn text_style(&mut self) -> TypeId {
        let members = crate::model::types::TEXT_STYLE_FIELDS
            .into_iter()
            .map(|prop| {
                let ty = prop
                    .abi_type()
                    .map(|abi| self.type_from_abi_id(abi | fret_loader::NULLABLE_TYPE_BIT));
                (prop.as_str().to_owned(), ty)
            })
            .collect();
        self.intern(TypeKind::Nominal(NominalDef {
            kind: NominalKind::Struct,
            name: "TextStyle".to_owned(),
            origin: None,
            type_args: Vec::new(),
            members,
        }))
    }

    /// Interns the built-in `VirtualCell<T>` record.
    pub fn virtual_cell(&mut self, elem: TypeId) -> TypeId {
        use fret_loader::schema::{VIRTUAL_CELL_FIELDS, VirtualCellFieldKind as Kind};
        let int = self.primitive(PrimitiveType::Int);
        let u64_ty = self.primitive(PrimitiveType::U64);
        let string = self.primitive(PrimitiveType::String);
        let members = VIRTUAL_CELL_FIELDS
            .iter()
            .map(|&(name, kind)| {
                let ty = match kind {
                    Kind::Int => int,
                    Kind::RowKey => u64_ty,
                    Kind::Region => string,
                    Kind::Payload => elem,
                };
                (name.to_owned(), Some(ty))
            })
            .collect();
        self.intern(TypeKind::Nominal(NominalDef {
            kind: NominalKind::Struct,
            name: "VirtualCell".to_owned(),
            origin: None,
            type_args: vec![elem],
            members,
        }))
    }

    /// Registers or retrieves a placeholder nominal handle to allow recursive nominal types.
    pub fn begin_nominal(
        &mut self,
        origin: NominalOrigin,
        type_args: Vec<TypeId>,
        kind: NominalKind,
        name: String,
    ) -> (TypeId, bool) {
        if type_args.contains(&TypeId::ERROR) {
            return (TypeId::ERROR, false);
        }
        let key = (origin, type_args.clone());
        if let Some(&id) = self.nominal_by_key.get(&key) {
            return (id, false);
        }
        let id = TypeId::from_raw(self.types.len() as u32);
        self.types.push(TypeKind::Nominal(NominalDef {
            kind,
            name,
            origin: Some(origin),
            type_args,
            members: Vec::new(),
        }));
        self.nominal_by_key.insert(key, id);
        (id, true)
    }

    // A failed expansion can leave completed instances pointing to its placeholder.
    pub(super) fn rollback_nominal(&mut self, first: TypeId) {
        self.types.truncate(first.index());
        self.poisoned_nominals.retain(|&id| id < first);
        self.intern.retain(|_, id| id.index() < first.index());
        self.nominal_by_key
            .retain(|_, id| id.index() < first.index());
    }

    /// Completes the member list of an in-progress nominal instantiation.
    pub fn finish_nominal(&mut self, id: TypeId, members: Vec<(String, Option<TypeId>)>) {
        if let Some(TypeKind::Nominal(def)) = self.types.get_mut(id.index()) {
            if members.iter().any(|(_, t)| *t == Some(TypeId::ERROR)) {
                self.poisoned_nominals.insert(id);
            } else {
                self.poisoned_nominals.remove(&id);
            }
            def.members = members;
        }
    }

    /// Nominal placeholders can acquire poisoned members after interning.
    pub(crate) fn contains_error(&self) -> bool {
        !self.poisoned_nominals.is_empty()
    }

    /// A layout needs a concrete type throughout the substituted graph.
    pub(crate) fn contains_unknown(&self, id: TypeId) -> bool {
        match self.get(id) {
            TypeKind::Unknown | TypeKind::TypeParam { .. } => return true,
            TypeKind::Primitive(_) | TypeKind::Error => return false,
            _ => {}
        }
        let mut visited = BTreeSet::new();
        let mut work = vec![id];
        while let Some(id) = work.pop() {
            if !visited.insert(id) {
                continue;
            }
            match self.get(id) {
                TypeKind::Unknown | TypeKind::TypeParam { .. } => return true,
                TypeKind::Option(t)
                | TypeKind::List(t)
                | TypeKind::Secret(t)
                | TypeKind::VirtualAdapter(t) => work.push(*t),
                TypeKind::KeyedTable(k, v) => work.extend([*k, *v]),
                TypeKind::Tuple(items) => work.extend(items),
                TypeKind::Record(fields) => work.extend(fields.iter().map(|(_, t)| *t)),
                TypeKind::Nominal(def) => {
                    work.extend(&def.type_args);
                    work.extend(def.members.iter().filter_map(|(_, t)| *t));
                }
                TypeKind::Primitive(_) | TypeKind::Error => {}
            }
        }
        false
    }

    pub(crate) fn opaque_style(&self, ty: TypeId) -> bool {
        let ty = self.strip_option(ty);
        let ty = self.strip_option(self.secret_inner(ty).unwrap_or(ty));
        matches!(self.get(ty), TypeKind::Nominal(def) if def.origin.is_none() && def.name == "TextStyle")
    }

    /// Looks up a field on a struct, record, or tuple type (stripping option).
    pub fn field(&self, ty: TypeId, member: &str) -> Option<(usize, TypeId)> {
        if self.opaque_style(ty) {
            return None;
        }
        match self.get(self.strip_option(ty)) {
            TypeKind::Nominal(def) if def.kind == NominalKind::Struct => def
                .members
                .iter()
                .enumerate()
                .find(|(_, (name, _))| name == member)
                .and_then(|(i, (_, t))| Some((i, (*t)?))),
            TypeKind::Record(fields) => fields
                .iter()
                .enumerate()
                .find(|(_, (name, _))| name == member)
                .map(|(i, (_, t))| (i, *t)),
            TypeKind::Tuple(items) => {
                let idx: usize = member.parse().ok()?;
                items.get(idx).copied().map(|t| (idx, t))
            }
            _ => None,
        }
    }

    /// Looks up an enum variant and its optional payload type.
    pub fn variant(&self, ty: TypeId, variant_name: &str) -> Option<(u16, Option<TypeId>)> {
        let TypeKind::Nominal(def) = self.get(self.strip_option(ty)) else {
            return None;
        };
        if !matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum) {
            return None;
        }
        let (index, (_, payload)) = def
            .members
            .iter()
            .enumerate()
            .find(|(_, (name, _))| name == variant_name)?;
        Some((u16::try_from(index).ok()?, *payload))
    }

    /// Returns true if `ty` is an enum (nominal or prelude).
    pub fn is_enum(&self, ty: TypeId) -> bool {
        matches!(
            self.get(self.strip_option(ty)),
            TypeKind::Nominal(def) if matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum)
        )
    }

    /// Returns true if `ty` is a unit-only enum (every variant has no payload).
    pub fn is_unit_enum(&self, ty: TypeId) -> bool {
        matches!(
            self.get(self.strip_option(ty)),
            TypeKind::Nominal(def)
                if matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum)
                    && def.members.iter().all(|(_, payload)| payload.is_none())
        )
    }

    /// Computes the exact ADR-0006 taint level of `ty`:
    /// - `OuterSecret` when `ty` is `Secret<T>` (not wrapped in outer `?`).
    /// - `ContainsSecret` when `ty` is `Secret<T>?` or transitively contains a `Secret<U>` field/element.
    /// - `Public` otherwise.
    pub fn taint(&self, ty: TypeId) -> Taint {
        if matches!(self.get(ty), TypeKind::Secret(_)) {
            return Taint::OuterSecret;
        }
        let mut visited = BTreeSet::new();
        let mut work = vec![ty];
        while let Some(current) = work.pop() {
            if !visited.insert(current) {
                continue;
            }
            match self.get(current) {
                TypeKind::Secret(_) => return Taint::ContainsSecret,
                TypeKind::Option(inner)
                | TypeKind::List(inner)
                | TypeKind::VirtualAdapter(inner) => work.push(*inner),
                TypeKind::KeyedTable(_, value) => work.push(*value),
                TypeKind::Tuple(items) => work.extend(items.iter().copied()),
                TypeKind::Record(fields) => work.extend(fields.iter().map(|(_, t)| *t)),
                TypeKind::Nominal(def) => {
                    work.extend(def.members.iter().filter_map(|(_, t)| *t));
                    work.extend(def.type_args.iter().copied());
                }
                TypeKind::Primitive(_)
                | TypeKind::TypeParam { .. }
                | TypeKind::Unknown
                | TypeKind::Error => {}
            }
        }
        Taint::Public
    }

    /// True if `value` is directly assignable to `slot` without coercion or secret lifting.
    pub fn assignable_direct(&self, value: TypeId, slot: TypeId) -> bool {
        if value == slot || self.is_indeterminate(value) || self.is_indeterminate(slot) {
            return true;
        }
        if self.is_null(value) && self.is_option(slot) {
            return true;
        }
        if let TypeKind::Option(inner) = *self.get(slot)
            && !self.is_option(value)
            && value == inner
        {
            return true;
        }
        false
    }

    /// Joins two branch types (`if`/`ternary`/`match`/`??`) when compatible.
    pub fn merge_branch_types(&mut self, a: TypeId, b: TypeId) -> Option<TypeId> {
        if a == TypeId::ERROR || b == TypeId::ERROR {
            return Some(TypeId::ERROR);
        }
        if a == b {
            return Some(a);
        }
        if self.is_unknown(a) {
            return Some(b);
        }
        if self.is_unknown(b) {
            return Some(a);
        }
        if self.is_null(a) {
            return Some(self.option(b));
        }
        if self.is_null(b) {
            return Some(self.option(a));
        }
        if self.strip_option(a) == self.strip_option(b) {
            return Some(self.option(self.strip_option(a)));
        }
        let (x, y) = (self.strip_option(a), self.strip_option(b));
        let (u, v) = (
            self.secret_inner(x).unwrap_or(x),
            self.secret_inner(y).unwrap_or(y),
        );
        use PrimitiveType::*;
        let base = if u == v {
            u
        } else {
            match (self.as_primitive(u)?, self.as_primitive(v)?) {
                (Int | Ratio, Number) | (Number, Int | Ratio) => self.primitive(Number),
                (UpperBound, Length | NonPercentLength)
                | (Length | NonPercentLength, UpperBound) => self.primitive(UpperBound),
                (Size, Length | NonPercentLength) | (Length | NonPercentLength, Size) => {
                    self.primitive(Size)
                }
                (TrackSize, Length | NonPercentLength) | (Length | NonPercentLength, TrackSize) => {
                    self.primitive(TrackSize)
                }
                (Length, NonPercentLength) | (NonPercentLength, Length) => self.primitive(Length),
                _ => return None,
            }
        };
        let lifted = if x != u || y != v {
            self.lift_secret(base).ok()?
        } else {
            base
        };
        Some(if a != x || b != y {
            self.option(lifted)
        } else {
            lifted
        })
    }

    /// Formats a human-readable source spelling for `ty`.
    pub fn label(&self, ty: TypeId) -> String {
        let mut out = String::new();
        self.write_label(ty, &mut out, 0);
        out
    }

    fn write_label(&self, ty: TypeId, out: &mut String, depth: usize) {
        if depth >= 64 || out.len() >= 4096 {
            out.push_str("...");
            return;
        }
        match self.get(ty) {
            TypeKind::Primitive(p) => out.push_str(p.label()),
            TypeKind::TypeParam { name, .. } => out.push_str(name),
            TypeKind::Option(inner) => {
                self.write_label(*inner, out, depth + 1);
                out.push('?');
            }
            TypeKind::List(elem) => {
                out.push_str("List<");
                self.write_label(*elem, out, depth + 1);
                out.push('>');
            }
            TypeKind::Secret(inner) => {
                out.push_str("Secret<");
                self.write_label(*inner, out, depth + 1);
                out.push('>');
            }
            TypeKind::KeyedTable(key, value) => {
                out.push_str("KeyedTable<");
                self.write_label(*key, out, depth + 1);
                out.push_str(", ");
                self.write_label(*value, out, depth + 1);
                out.push('>');
            }
            TypeKind::VirtualAdapter(elem) => {
                out.push_str("VirtualAdapter<");
                self.write_label(*elem, out, depth + 1);
                out.push('>');
            }
            TypeKind::Tuple(items) => {
                out.push('(');
                for (i, &item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.write_label(item, out, depth + 1);
                }
                out.push(')');
            }
            TypeKind::Record(fields) => {
                out.push('{');
                for (i, (name, field_ty)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(name);
                    out.push_str(": ");
                    self.write_label(*field_ty, out, depth + 1);
                }
                out.push('}');
            }
            TypeKind::Nominal(def) => {
                out.push_str(&def.name);
                if !def.type_args.is_empty() {
                    out.push('<');
                    for (i, &arg) in def.type_args.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        self.write_label(arg, out, depth + 1);
                    }
                    out.push('>');
                }
            }
            TypeKind::Error => out.push_str("<error>"),
            TypeKind::Unknown => out.push_str("<unresolved>"),
        }
    }

    /// Projects `ty` into a canonical [`PublicTypeGraph`] node and returns its type ID string.
    pub fn project_public_type(
        &self,
        ty: TypeId,
        non_percent: bool,
        mut nominal_id: impl FnMut(NominalOrigin, &str) -> String,
        graph: &mut PublicTypeGraph,
    ) -> String {
        let mut ids = BTreeMap::<TypeId, String>::new();
        let mut stack = vec![(ty, false)];
        while let Some((current, expanded)) = stack.pop() {
            if ids.contains_key(&current) {
                continue;
            }
            if !expanded {
                stack.push((current, true));
                match self.get(current) {
                    TypeKind::Option(inner)
                    | TypeKind::List(inner)
                    | TypeKind::Secret(inner)
                    | TypeKind::VirtualAdapter(inner) => stack.push((*inner, false)),
                    TypeKind::KeyedTable(key, value) => {
                        stack.extend([(*key, false), (*value, false)])
                    }
                    TypeKind::Tuple(items) => {
                        stack.extend(items.iter().copied().map(|t| (t, false)));
                    }
                    TypeKind::Record(fields) => {
                        stack.extend(fields.iter().map(|(_, t)| (*t, false)));
                    }
                    TypeKind::Nominal(def) => {
                        stack.extend(def.type_args.iter().copied().map(|t| (t, false)));
                    }
                    TypeKind::Primitive(_)
                    | TypeKind::TypeParam { .. }
                    | TypeKind::Unknown
                    | TypeKind::Error => {}
                }
                continue;
            }
            let link = |t: TypeId| ids.get(&t).cloned().unwrap_or_default();
            let node = match self.get(current) {
                TypeKind::Primitive(PrimitiveType::Length) if non_percent => {
                    PublicType::Atom("NonPercentLength".to_owned())
                }
                TypeKind::Primitive(p) => PublicType::Atom(p.label().to_owned()),
                TypeKind::TypeParam { position, .. } => {
                    PublicType::Parameter(usize::from(*position))
                }
                TypeKind::Option(inner) => PublicType::Option(link(*inner)),
                TypeKind::List(elem) => PublicType::List(link(*elem)),
                TypeKind::Secret(inner) => PublicType::Secret(link(*inner)),
                TypeKind::KeyedTable(key, value) => {
                    PublicType::KeyedTable(link(*key), link(*value))
                }
                TypeKind::VirtualAdapter(elem) => PublicType::VirtualAdapter(link(*elem)),
                TypeKind::Tuple(items) => {
                    PublicType::Tuple(items.iter().copied().map(link).collect())
                }
                TypeKind::Record(fields) => PublicType::Record(
                    fields
                        .iter()
                        .map(|(name, t)| (name.clone(), link(*t)))
                        .collect(),
                ),
                TypeKind::Nominal(def) => {
                    if let Some(origin) = def.origin {
                        PublicType::Nominal {
                            declaration: nominal_id(origin, &def.name),
                            arguments: def.type_args.iter().copied().map(link).collect(),
                        }
                    } else {
                        PublicType::Atom(def.name.clone())
                    }
                }
                TypeKind::Error => PublicType::Atom("<error>".to_owned()),
                TypeKind::Unknown => PublicType::Atom("<unresolved>".to_owned()),
            };
            let id = node.id();
            graph.nodes.entry(id.clone()).or_insert(node);
            ids.insert(current, id);
        }
        ids.remove(&ty).unwrap_or_default()
    }

    /// Infers generic type arguments by matching a syntactic [`HirType`] against a concrete `value` type.
    pub fn infer_from_hir_type(
        &self,
        body: &BodyHir,
        hir_ty: Handle<HirType>,
        value: TypeId,
        type_params: &[String],
        bound: &mut TypeSubst,
        resolve_nominal: &impl Fn(&str) -> Option<NominalOrigin>,
    ) {
        let arguments = |block| {
            body.block(block)
                .unwrap_or_default()
                .iter()
                .filter_map(|s| match *s {
                    HirStmt::Type(t) => Some(t),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // Push siblings in reverse so the first occurrence still binds a parameter.
        let mut work = vec![(hir_ty, value)];
        while let Some((hir_ty, value)) = work.pop() {
            if self.is_null(value) || self.is_indeterminate(value) {
                continue;
            }
            let inner = |nullable| {
                if nullable {
                    self.strip_option(value)
                } else {
                    value
                }
            };
            match body.types().get(hir_ty).copied() {
                Some(HirType::Group(block, nullable)) => {
                    if let Some(&HirStmt::Type(t)) = body.block(block).and_then(|s| s.first()) {
                        work.push((t, inner(nullable)));
                    }
                }
                Some(HirType::Tuple(block, nullable)) => {
                    if let TypeKind::Tuple(items) = self.get(inner(nullable)) {
                        let args = arguments(block);
                        if args.len() == items.len() {
                            work.extend(args.into_iter().zip(items.iter().copied()).rev());
                        }
                    }
                }
                Some(HirType::Named {
                    path,
                    args,
                    nullable,
                }) => {
                    let Some(name) = super::nominal_name(body, path) else {
                        continue;
                    };
                    let value = inner(nullable);
                    let args = arguments(args);
                    match (name.as_str(), args.as_slice()) {
                        (_, []) => {
                            if type_params.contains(&name) {
                                bound.entry(name).or_insert(value);
                            }
                        }
                        ("List", &[arg]) => {
                            if let TypeKind::List(t) = *self.get(value) {
                                work.push((arg, t));
                            }
                        }
                        ("KeyedTable", &[k, v]) => {
                            if let TypeKind::KeyedTable(key, val) = *self.get(value) {
                                work.extend([(v, val), (k, key)]);
                            }
                        }
                        ("VirtualAdapter", &[arg]) => {
                            if let TypeKind::VirtualAdapter(t) = *self.get(value) {
                                work.push((arg, t));
                            }
                        }
                        ("Secret", &[arg]) => {
                            work.push((arg, self.secret_inner(value).unwrap_or(value)))
                        }
                        _ => {
                            if let Some(origin) = resolve_nominal(&name)
                                && let TypeKind::Nominal(def) = self.get(value)
                                && def.origin == Some(origin)
                                && def.type_args.len() == args.len()
                            {
                                work.extend(
                                    args.into_iter().zip(def.type_args.iter().copied()).rev(),
                                );
                            }
                        }
                    }
                }
                Some(HirType::Error) | None => {}
            }
        }
    }
}

/// Canonical folded compile-time value used for constants, tokens, themes, and `@max_depth`.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConstValue {
    /// Boolean value.
    Bool(bool),
    /// Signed 64-bit integer.
    Int(i64),
    /// Unsigned 64-bit integer.
    U64(u64),
    /// IEEE-754 `f64` bit pattern (`Number`, `Ratio`, `RatioScale`, `Angle`, `Duration`).
    FloatBits(u64),
    /// Tagged length `(unit_tag, f32_bits)` matching ABI v1 length encoding.
    Length {
        /// ABI length unit tag (`LEN_TAG_*` or `LENGTH_PERCENT`).
        unit_tag: u32,
        /// Magnitude in `f32::to_bits()`.
        value_bits: u32,
    },
    /// Unpremultiplied sRGB RGBA color channel `f32::to_bits()`.
    Color([u32; 4]),
    /// Premultiplied linear RGBA color channel `f32::to_bits()` (including HDR `> 1.0`).
    LinearColor([u32; 4]),
    /// Decoded UTF-8 string.
    String(String),
    /// Enum variant tag and optional payload.
    Enum {
        /// Variant ordinal.
        variant: u16,
        /// Variant name.
        name: String,
        /// Optional folded payload.
        payload: Option<Box<ConstValue>>,
    },
    /// Tuple of folded values.
    Tuple(Vec<ConstValue>),
    /// Record/struct of folded field values.
    Record(BTreeMap<String, ConstValue>),
    /// List of folded values.
    List(Vec<ConstValue>),
    /// `null`.
    Null,
}

/// ABI unit tag for parent-relative percent lengths.
pub const LENGTH_UNIT_PERCENT: u32 = 6;
/// ABI tag for fractional `fr` sizes.
pub const SIZE_UNIT_FR: u32 = 2;

impl ConstValue {
    /// Extracts the owned string from a folded string literal.
    pub fn into_string(mut self) -> Option<String> {
        if let Self::String(s) = &mut self {
            Some(std::mem::take(s))
        } else {
            None
        }
    }

    fn drain_children(&mut self, pending: &mut Vec<Self>) {
        match self {
            Self::List(items) | Self::Tuple(items) => pending.append(items),
            Self::Record(fields) => pending.extend(std::mem::take(fields).into_values()),
            Self::Enum { payload, .. } => pending.extend(payload.take().map(|p| *p)),
            _ => {}
        }
    }

    /// Constructs a canonical `FloatBits` value (normalizing `-0.0` to `+0.0`).
    pub fn float(v: f64) -> Self {
        let normalized = if v == 0.0 { 0.0 } else { v };
        Self::FloatBits(normalized.to_bits())
    }

    /// Extracts an `f64` from `Int` or `FloatBits`.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Self::Int(i) => Some(i as f64),
            Self::FloatBits(bits) => Some(f64::from_bits(bits)),
            _ => None,
        }
    }

    /// Converts `Color` (unpremultiplied sRGB) or `LinearColor` to premultiplied linear RGBA.
    pub fn as_linear_rgba(&self) -> Option<[f32; 4]> {
        match *self {
            Self::Color(bits) => {
                let [r, g, b, a] = bits.map(f32::from_bits);
                let lin = |c: f32| {
                    (if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }) * a
                };
                Some([lin(r), lin(g), lin(b), a])
            }
            Self::LinearColor(bits) => Some(bits.map(f32::from_bits)),
            _ => None,
        }
    }

    /// Returns true if this value is or contains a percent-unit length.
    pub fn contains_percent_length(&self) -> bool {
        self.preorder().any(|v| {
            matches!(
                v,
                Self::Length {
                    unit_tag: LENGTH_UNIT_PERCENT,
                    ..
                }
            )
        })
    }

    fn preorder(&self) -> impl Iterator<Item = &Self> {
        let mut pending = vec![self];
        std::iter::from_fn(move || {
            let v = pending.pop()?;
            match v {
                Self::Tuple(items) | Self::List(items) => pending.extend(items.iter().rev()),
                Self::Record(fields) => pending.extend(fields.values().rev()),
                Self::Enum { payload, .. } => pending.extend(payload.as_deref()),
                _ => {}
            }
            Some(v)
        })
    }

    /// Encodes a deterministic content digest for public default fingerprinting.
    pub fn digest(&self) -> u64 {
        let mut hasher = crate::Blake3Hasher::new();
        self.hash_into(&mut hasher);
        let bytes = hasher.finalize();
        u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])
    }

    fn hash_into(&self, hasher: &mut crate::Blake3Hasher) {
        let mut pending = vec![(None::<&str>, self)];
        while let Some((key, value)) = pending.pop() {
            if let Some(key) = key {
                hasher.update(&(key.len() as u64).to_le_bytes());
                hasher.update(key.as_bytes());
            }
            match value {
                Self::Bool(b) => {
                    hasher.update(&[1, u8::from(*b)]);
                }
                Self::Int(v) => {
                    hasher.update(&[2]);
                    hasher.update(&v.to_le_bytes());
                }
                Self::U64(v) => {
                    hasher.update(&[3]);
                    hasher.update(&v.to_le_bytes());
                }
                Self::FloatBits(bits) => {
                    hasher.update(&[4]);
                    hasher.update(&bits.to_le_bytes());
                }
                Self::Length {
                    unit_tag,
                    value_bits,
                } => {
                    hasher.update(&[5]);
                    hasher.update(&unit_tag.to_le_bytes());
                    hasher.update(&value_bits.to_le_bytes());
                }
                Self::Color(rgba) => {
                    hasher.update(&[6]);
                    for c in rgba {
                        hasher.update(&c.to_le_bytes());
                    }
                }
                Self::LinearColor(rgba) => {
                    hasher.update(&[13]);
                    for c in rgba {
                        hasher.update(&c.to_le_bytes());
                    }
                }
                Self::String(s) => {
                    hasher.update(&[7]);
                    hasher.update(&(s.len() as u64).to_le_bytes());
                    hasher.update(s.as_bytes());
                }
                Self::Enum {
                    variant,
                    name,
                    payload,
                } => {
                    hasher.update(&[8]);
                    hasher.update(&variant.to_le_bytes());
                    hasher.update(&(name.len() as u64).to_le_bytes());
                    hasher.update(name.as_bytes());
                    if let Some(p) = payload {
                        hasher.update(&[1]);
                        pending.push((None, p));
                    } else {
                        hasher.update(&[0]);
                    }
                }
                Self::Tuple(items) => {
                    hasher.update(&[9]);
                    hasher.update(&(items.len() as u64).to_le_bytes());
                    pending.extend(items.iter().rev().map(|item| (None, item)));
                }
                Self::Record(fields) => {
                    hasher.update(&[10]);
                    hasher.update(&(fields.len() as u64).to_le_bytes());
                    pending.extend(fields.iter().rev().map(|(k, v)| (Some(k.as_str()), v)));
                }
                Self::List(items) => {
                    hasher.update(&[11]);
                    hasher.update(&(items.len() as u64).to_le_bytes());
                    pending.extend(items.iter().rev().map(|item| (None, item)));
                }
                Self::Null => {
                    hasher.update(&[12]);
                }
            }
        }
    }
}

impl Drop for ConstValue {
    fn drop(&mut self) {
        let mut pending = Vec::new();
        self.drain_children(&mut pending);
        while let Some(mut child) = pending.pop() {
            child.drain_children(&mut pending);
        }
    }
}

impl std::hash::Hash for ConstValue {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Emit the field key immediately before its value, in BTreeMap order.
        let mut pending = vec![(None::<&String>, self)];
        while let Some((key, v)) = pending.pop() {
            if let Some(key) = key {
                key.hash(state);
            }
            std::mem::discriminant(v).hash(state);
            match v {
                Self::Bool(b) => b.hash(state),
                Self::Int(i) => i.hash(state),
                Self::U64(u) | Self::FloatBits(u) => u.hash(state),
                Self::Length {
                    unit_tag,
                    value_bits,
                } => {
                    unit_tag.hash(state);
                    value_bits.hash(state);
                }
                Self::Color(c) | Self::LinearColor(c) => c.hash(state),
                Self::String(s) => s.hash(state),
                Self::List(items) | Self::Tuple(items) => {
                    items.len().hash(state);
                    pending.extend(items.iter().rev().map(|item| (None, item)));
                }
                Self::Record(fields) => {
                    fields.len().hash(state);
                    pending.extend(fields.iter().rev().map(|(key, item)| (Some(key), item)));
                }
                Self::Enum {
                    variant,
                    name,
                    payload,
                } => {
                    variant.hash(state);
                    name.hash(state);
                    std::mem::discriminant(payload).hash(state);
                    pending.extend(payload.as_deref().map(|item| (None, item)));
                }
                Self::Null => {}
            }
        }
    }
}

impl Clone for ConstValue {
    fn clone(&self) -> Self {
        use ConstValue::*;
        let leaf = |v: &Self| match v {
            Bool(x) => Bool(*x),
            Int(x) => Int(*x),
            U64(x) => U64(*x),
            FloatBits(x) => FloatBits(*x),
            Length {
                unit_tag,
                value_bits,
            } => Length {
                unit_tag: *unit_tag,
                value_bits: *value_bits,
            },
            Color(x) => Color(*x),
            LinearColor(x) => LinearColor(*x),
            String(x) => String(x.clone()),
            Null => Null,
            _ => unreachable!(),
        };
        if !matches!(self, Enum { .. } | List(_) | Tuple(_) | Record(_)) {
            return leaf(self);
        }
        let mut results = Vec::new();
        for v in self.preorder().collect::<Vec<_>>().into_iter().rev() {
            let mut next = || results.pop().expect("constant child");
            let copy = match v {
                Enum {
                    variant,
                    name,
                    payload,
                } => Enum {
                    variant: *variant,
                    name: name.clone(),
                    payload: payload.as_ref().map(|_| Box::new(next())),
                },
                Tuple(items) => Tuple(items.iter().map(|_| next()).collect()),
                List(items) => List(items.iter().map(|_| next()).collect()),
                Record(fields) => Record(fields.keys().map(|k| (k.clone(), next())).collect()),
                _ => leaf(v),
            };
            results.push(copy);
        }
        results.pop().expect("constant root")
    }
}

#[cfg(test)]
#[test]
fn deep_const_value_hash_clone_drop_on_one_mib() {
    use ConstValue as V;
    use std::hash::{Hash, Hasher};
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let mut value = V::String("leaf".into());
            for i in 0..8192 {
                value = match i % 4 {
                    0 => V::Tuple(vec![value]),
                    1 => V::Record(BTreeMap::from([("field".into(), value)])),
                    2 => V::Enum {
                        variant: 1,
                        name: "Item".into(),
                        payload: Some(Box::new(value)),
                    },
                    _ => V::List(vec![value]),
                };
            }
            let hash = |v: &V| {
                let mut h = std::hash::DefaultHasher::new();
                v.hash(&mut h);
                h.finish()
            };
            let copy = value.clone();
            assert_eq!(hash(&value), hash(&copy));
            assert_eq!(value.digest(), copy.digest());
            drop((value, copy));
        })
        .unwrap()
        .join()
        .unwrap();
}

impl TypeArena {
    /// Re-intern a graph into this arena, preserving nominal identity and specializing parameters.
    pub(crate) fn import(&mut self, src: &TypeArena, ty: TypeId, subst: &TypeSubst) -> TypeId {
        let dst = self;
        crate::hir::worklist::run(dst, ty, async |mut dst, ty| match src.get(ty).clone() {
            TypeKind::Primitive(p) => dst.primitive(p),
            TypeKind::Error => TypeId::ERROR,
            TypeKind::Unknown => dst.unknown(),
            TypeKind::TypeParam {
                owner,
                position,
                name,
            } => subst
                .get(&name)
                .copied()
                .unwrap_or_else(|| dst.type_param(owner, position, name)),
            TypeKind::Option(inner) => {
                let i = dst.child(inner).await;
                dst.option(i)
            }
            TypeKind::List(elem) => {
                let e = dst.child(elem).await;
                dst.list(e)
            }
            TypeKind::KeyedTable(k, v) => {
                let k = dst.child(k).await;
                let v = dst.child(v).await;
                dst.keyed_table(k, v).unwrap_or(TypeId::ERROR)
            }
            TypeKind::VirtualAdapter(elem) => {
                let e = dst.child(elem).await;
                dst.virtual_adapter(e)
            }
            TypeKind::Secret(inner) => {
                let i = dst.child(inner).await;
                dst.secret(i).unwrap_or(TypeId::ERROR)
            }
            TypeKind::Tuple(items) => {
                let mut mapped = Vec::with_capacity(items.len());
                for t in items {
                    mapped.push(dst.child(t).await);
                }
                dst.tuple(mapped)
            }
            TypeKind::Record(fields) => {
                let mut mapped = Vec::with_capacity(fields.len());
                for (n, t) in fields {
                    mapped.push((n, dst.child(t).await));
                }
                dst.record(mapped)
            }
            TypeKind::Nominal(def) => {
                let mut args = Vec::with_capacity(def.type_args.len());
                for t in def.type_args {
                    args.push(dst.child(t).await);
                }
                if let Some(origin) = def.origin {
                    let (id, fresh) = dst.begin_nominal(origin, args, def.kind, def.name);
                    if fresh {
                        let mut members = Vec::with_capacity(def.members.len());
                        for (n, t) in def.members {
                            members.push((
                                n,
                                if let Some(t) = t {
                                    Some(dst.child(t).await)
                                } else {
                                    None
                                },
                            ));
                        }
                        dst.finish_nominal(id, members);
                    }
                    id
                } else {
                    let mut members = Vec::with_capacity(def.members.len());
                    for (n, t) in def.members {
                        members.push((
                            n,
                            if let Some(t) = t {
                                Some(dst.child(t).await)
                            } else {
                                None
                            },
                        ));
                    }
                    dst.intern(TypeKind::Nominal(crate::sema::types::NominalDef {
                        kind: def.kind,
                        name: def.name,
                        origin: None,
                        type_args: args,
                        members,
                    }))
                }
            }
        })
    }
}

#[test]
fn poison_is_distinct_from_inference_and_absorbs_composites() {
    fn shareable<T: Send + Sync>() {}
    shareable::<super::TypedBody>();
    let mut a = TypeArena::new();
    let hole = a.unknown();
    let int = a.primitive(PrimitiveType::Int);
    let error = a.error();
    assert_eq!(error, TypeId::ERROR);
    assert_eq!(a.get(error), &TypeKind::Error);
    assert_ne!(a.get(error), &TypeKind::Unknown);
    assert!(!a.is_unknown(error));
    assert_eq!(a.intern(TypeKind::Error), error);
    assert_eq!(a.merge_branch_types(hole, int), Some(int));
    for t in [hole, int, error] {
        assert_eq!(a.merge_branch_types(t, error), Some(error));
        assert_eq!(a.merge_branch_types(error, t), Some(error));
    }
    assert_eq!(a.list(error), error);
    assert_eq!(a.option(error), error);
    assert_eq!(a.secret(error), Ok(error));
    assert_eq!(a.keyed_table(error, int), Ok(error));
    assert_eq!(a.tuple(vec![int, error]), error);
    assert_eq!(TypeArena::new().import(&a, error, &TypeSubst::new()), error);
}

#[test]
fn layout_holes_follow_nested_types_and_stop_at_nominal_cycles() {
    use crate::hir::{ItemKind, LocalDefId};
    let owner = OwnerId::new(
        Default::default(),
        LocalDefId {
            kind: ItemKind::Struct,
            canonical_name: 1,
            disambiguator: 0,
        },
    );
    let mut a = TypeArena::new();
    let param = a.type_param(owner, 0, "T".into());
    let mut deep = param;
    for _ in 0..4096 {
        deep = a.list(deep);
    }
    assert!(a.contains_unknown(deep));
    assert!(!a.contains_unknown(TypeId::ERROR));
    let (id, _) = a.begin_nominal(
        NominalOrigin::new(owner, Default::default()),
        vec![],
        NominalKind::Struct,
        "Node".into(),
    );
    a.finish_nominal(id, vec![("next".into(), Some(id))]);
    assert!(!a.contains_unknown(id));
    let unknown = a.unknown();
    a.finish_nominal(
        id,
        vec![("next".into(), Some(id)), ("data".into(), Some(unknown))],
    );
    assert!(a.contains_unknown(id));
    a.finish_nominal(id, vec![("data".into(), Some(TypeId::ERROR))]);
    assert!(a.contains_error());
    a.rollback_nominal(id);
    assert!(!a.contains_error());
}
