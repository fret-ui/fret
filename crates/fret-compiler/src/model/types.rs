//! Semantic names and the ABI's exact, bundle-local type graph.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use fret_loader::*;

use super::Taint;
use crate::Blake3Hasher;

pub(crate) type Ty = u16;
pub(crate) type Substitution = BTreeMap<String, Ty>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum TypeKey {
    Prelude(&'static str),
    Decl(usize, u32, Vec<Ty>),
    Anonymous(u8, Vec<(String, Ty)>),
    Adapter(Ty),
    SchemaParameter(usize, u32, String),
}

#[derive(Debug, Clone)]
pub(crate) struct Nominal {
    pub(crate) kind: NominalTypeKind,
    pub(crate) name: String,
    pub(crate) origin: Option<(usize, u32)>,
    pub(crate) members: Vec<(String, Ty)>,
    pub(crate) units: BTreeSet<u16>,
    pub(crate) adapter: bool,
    arguments: Vec<Ty>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum TypeError {
    Unknown,
    NestedSecret,
    Cycle,
    Capacity,
}

impl TypeError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Unknown => "E201",
            Self::NestedSecret => "E506",
            Self::Cycle => "E216",
            Self::Capacity => "W603",
        }
    }
}

pub(crate) fn base(ty: Ty) -> Ty {
    ty & !NULLABLE_TYPE_BIT
}

pub(crate) fn optional(ty: Ty) -> bool {
    ty & NULLABLE_TYPE_BIT != 0
}

pub(crate) const fn nullable(ty: Ty) -> Ty {
    ty | NULLABLE_TYPE_BIT
}

const BUILTIN_TYPES: &[(&str, Ty)] = &[
    ("Bool", TY_BOOL_ID),
    ("Int", TY_INT_ID),
    ("u64", TY_U64_ID),
    ("Number", TY_NUMBER_ID),
    ("Ratio", TY_RATIO_ID),
    ("RatioScale", TY_RATIO_SCALE_ID),
    ("Length", TY_LENGTH_ID),
    ("Angle", TY_ANGLE_ID),
    ("Duration", TY_DURATION_ID),
    ("Color", TY_COLOR_ID),
    ("Gradient", TY_GRADIENT_ID),
    ("String", TY_STRING_ID),
    ("RichSpan", TY_RICH_SPAN_ID),
    ("RichText", TY_RICH_TEXT_ID),
    ("Size", TY_SIZE_SPEC_ID),
    ("TrackSize", TY_TRACK_SIZE_ID),
];

pub(crate) fn builtin(n: &str) -> Option<Ty> {
    if n == "NonPercentLength" {
        return Some(TY_LENGTH_ID);
    }
    BUILTIN_TYPES
        .iter()
        .find_map(|&(name, ty)| (name == n).then_some(ty))
}

impl Nominal {
    pub(crate) fn arguments(&self) -> &[Ty] {
        &self.arguments
    }
}

#[derive(Debug, Default)]
pub(crate) struct Types {
    schema_parameters: BTreeMap<Ty, usize>,
    entries: Vec<Nominal>,
    interned: BTreeMap<TypeKey, Ty>,
    aliases: BTreeMap<TypeKey, Ty>,
    active: BTreeSet<(usize, u32)>,
}

impl Types {
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    // Symbols instantiated only for the source interface must not enter the bundle's type table.
    pub(crate) fn truncate(&mut self, len: usize) {
        if len < self.entries.len() {
            self.entries.truncate(len);
            let retained = |ty| nominal_index(ty).is_none_or(|index| index < len);
            self.schema_parameters.retain(|&ty, _| retained(ty));
            self.interned.retain(|_, ty| retained(*ty));
            self.aliases.retain(|_, ty| retained(*ty));
        }
    }

    pub(crate) fn type_label(&self, ty: Ty) -> String {
        let mut label = String::new();
        self.write_type_label(ty, &mut label, 0, false);
        label
    }

    pub(crate) fn interface_type(
        &self,
        ty: Ty,
        non_percent: bool,
        mut nominal_id: impl FnMut((usize, u32), &str) -> String,
        graph: &mut crate::PublicTypeGraph,
    ) -> String {
        use crate::PublicType as Type;

        // Nominal bodies are stored separately. Only type arguments and structural
        // children are visited here, with one node per checked type in this walk.
        let mut ids = BTreeMap::<Ty, String>::new();
        let mut pending = vec![(ty, false)];
        while let Some((current, expanded)) = pending.pop() {
            if ids.contains_key(&current) {
                continue;
            }
            let nominal = self.get(current);
            if !expanded {
                pending.push((current, true));
                if optional(current) && current != TY_NULL_LITERAL {
                    pending.push((base(current), false));
                } else if let Some(entry) = nominal {
                    if entry.origin.is_some() {
                        pending.extend(entry.arguments.iter().map(|&ty| (ty, false)));
                    } else if entry.adapter {
                        pending.extend(self.list_elem(current).map(|ty| (ty, false)));
                    } else {
                        pending.extend(entry.members.iter().map(|(_, ty)| (*ty, false)));
                    }
                }
                continue;
            }
            let link = |ty| ids.get(&ty).cloned().unwrap_or_default();
            let node = if current == TY_NULL_LITERAL {
                Type::Atom("null".into())
            } else if optional(current) {
                Type::Option(link(base(current)))
            } else if non_percent && current == TY_LENGTH_ID {
                Type::Atom("NonPercentLength".into())
            } else if let Some(&position) = self.schema_parameters.get(&current) {
                Type::Parameter(position)
            } else if let Some(entry) = nominal {
                if let Some(origin) = entry.origin {
                    Type::Nominal {
                        declaration: nominal_id(origin, &entry.name),
                        arguments: entry.arguments.iter().map(|&ty| link(ty)).collect(),
                    }
                } else if entry.adapter {
                    Type::VirtualAdapter(self.list_elem(current).map_or_else(String::new, link))
                } else {
                    let element = || {
                        entry
                            .members
                            .first()
                            .map_or_else(String::new, |(_, ty)| link(*ty))
                    };
                    match entry.kind {
                        NominalTypeKind::Enum => Type::Atom(entry.name.clone()),
                        NominalTypeKind::List => Type::List(element()),
                        NominalTypeKind::SecretWrap => Type::Secret(element()),
                        NominalTypeKind::Tuple => {
                            Type::Tuple(entry.members.iter().map(|(_, ty)| link(*ty)).collect())
                        }
                        _ => Type::Record(
                            entry
                                .members
                                .iter()
                                .map(|(name, ty)| (name.clone(), link(*ty)))
                                .collect(),
                        ),
                    }
                }
            } else {
                Type::Atom(self.type_label(current))
            };
            let id = node.id();
            graph.nodes.entry(id.clone()).or_insert(node);
            ids.insert(current, id);
        }
        ids.remove(&ty).unwrap_or_default()
    }

    pub(crate) fn wire_type_label(&self, ty: Ty) -> String {
        let mut label = String::new();
        self.write_type_label(ty, &mut label, 0, true);
        label
    }

    fn write_type_label(&self, ty: Ty, label: &mut String, depth: usize, expand_layout: bool) {
        // Bound the display expansion of shared structural types.
        if depth >= 128 || label.len() >= 4096 {
            label.push_str("...");
            return;
        }
        if ty == TY_NULL_LITERAL {
            label.push_str("null");
            return;
        }
        let atom = match base(ty) {
            TY_ASSET_ICON_ID => Some("AssetRef<Icon>"),
            TY_ASSET_IMAGE_ID => Some("AssetRef<Image>"),
            TY_ASSET_CUE_ID => Some("AssetRef<Cue>"),
            TY_ASSET_FONT_ID => Some("AssetRef<Font>"),
            TY_ASSET_CURSOR_ID => Some("AssetRef<Cursor>"),
            ty => BUILTIN_TYPES
                .iter()
                .find_map(|&(name, id)| (id == ty).then_some(name)),
        };
        if let Some(atom) = atom {
            label.push_str(atom);
        } else if let Some(nominal) = self.get(ty).filter(|nominal| nominal.adapter) {
            label.push_str(&nominal.name);
            if let Some(element) = self.list_elem(ty) {
                label.push('<');
                self.write_type_label(element, label, depth + 1, expand_layout);
                label.push('>');
            }
        } else if let Some(nominal) = self.get(ty) {
            let enum_layout = expand_layout && nominal.kind == NominalTypeKind::Enum;
            let (prefix, suffix) = match nominal.kind {
                NominalTypeKind::List => ("List<", ">"),
                NominalTypeKind::SecretWrap => ("Secret<", ">"),
                NominalTypeKind::Tuple => ("(", ")"),
                NominalTypeKind::Enum if enum_layout => {
                    label.push_str("enum ");
                    label.push_str(&nominal.name);
                    (" {", "}")
                }
                NominalTypeKind::Struct if expand_layout && !nominal.name.is_empty() => {
                    label.push_str(&nominal.name);
                    (" {", "}")
                }
                _ if nominal.name.is_empty() => ("{", "}"),
                _ => {
                    label.push_str(&nominal.name);
                    if optional(ty) && nominal.arguments.is_empty() {
                        label.push('?');
                    }
                    if nominal.arguments.is_empty() {
                        return;
                    }
                    ("<", ">")
                }
            };
            label.push_str(prefix);
            let fields = nominal
                .arguments
                .iter()
                .filter(|_| prefix != " {")
                .map(|&ty| ("", Some(ty)))
                .chain(
                    nominal
                        .members
                        .iter()
                        .enumerate()
                        .filter(|_| nominal.name.is_empty() || prefix == " {")
                        .map(|(i, (name, ty))| {
                            let unit = enum_layout
                                && u16::try_from(i).is_ok_and(|i| nominal.units.contains(&i));
                            (
                                if suffix == "}" { name.as_str() } else { "" },
                                (!unit).then_some(*ty),
                            )
                        }),
                );
            for (i, (name, ty)) in fields.enumerate() {
                if i > 0 {
                    label.push_str(", ");
                }
                if label.len() >= 4096 {
                    label.push_str("...");
                    break;
                }
                label.push_str(name);
                if let Some(ty) = ty {
                    if !name.is_empty() {
                        label.push_str(": ");
                    }
                    self.write_type_label(ty, label, depth + 1, expand_layout);
                }
            }
            label.push_str(suffix);
        }
        if optional(ty) {
            label.push('?');
        }
    }

    pub(crate) fn get(&self, ty: Ty) -> Option<&Nominal> {
        self.entries
            .get(usize::from(base(ty).checked_sub(FIRST_NOMINAL_TYPE_ID)?))
    }

    pub(crate) fn host_types(
        &self,
        encoded: &EncodedTypes,
        actions: &BTreeMap<String, Ty>,
    ) -> Result<crate::HostTypes, LoadError> {
        let id = |ty| encoded.id(ty).ok_or(LoadError::InvalidHeaderOrDigest);
        let mut result = crate::HostTypes::default();
        for (&local, entry) in encoded.ids.iter().zip(&self.entries) {
            let members = entry.members.iter().enumerate().map(|(index, (name, ty))| {
                let unit = u16::try_from(index).is_ok_and(|index| entry.units.contains(&index));
                Ok((name.clone(), if unit { None } else { Some(id(*ty)?) }))
            });
            result.nominal.insert(
                local,
                crate::HostType {
                    kind: entry.kind,
                    name: entry.name.clone(),
                    members: members.collect::<Result<_, LoadError>>()?,
                },
            );
        }
        for (name, &ty) in actions {
            result.actions.insert(name.clone(), id(ty)?);
        }
        Ok(result)
    }

    fn intern(&mut self, key: TypeKey, nominal: Nominal) -> Result<Ty, TypeError> {
        if let Some(id) = self.interned.get(&key) {
            return Ok(*id);
        }
        let id = u16::try_from(self.entries.len())
            .ok()
            .and_then(|i| i.checked_add(FIRST_NOMINAL_TYPE_ID))
            .filter(|id| *id < NULLABLE_TYPE_BIT)
            .ok_or(TypeError::Capacity)?;
        self.entries.push(nominal);
        self.interned.insert(key, id);
        Ok(id)
    }

    pub(crate) fn schema_parameter(
        &mut self,
        module: usize,
        start: u32,
        name: &str,
        position: usize,
    ) -> Result<Ty, TypeError> {
        let ty = self.intern(
            TypeKey::SchemaParameter(module, start, name.to_owned()),
            Nominal {
                kind: NominalTypeKind::Struct,
                name: name.to_owned(),
                origin: None,
                members: Vec::new(),
                units: BTreeSet::new(),
                adapter: false,
                arguments: Vec::new(),
            },
        )?;
        self.schema_parameters.insert(ty, position);
        Ok(ty)
    }

    pub(crate) fn has_schema_parameter(&self, ty: Ty) -> bool {
        if self.schema_parameters.is_empty() {
            return false;
        }
        let mut pending = vec![base(ty)];
        let mut visited = BTreeSet::new();
        while let Some(ty) = pending.pop() {
            if self.schema_parameters.contains_key(&ty) {
                return true;
            }
            if visited.insert(ty)
                && let Some(nominal) = self.get(ty)
            {
                pending.extend(nominal.members.iter().map(|(_, ty)| base(*ty)));
                pending.extend(nominal.arguments.iter().map(|&ty| base(ty)));
            }
        }
        false
    }

    pub(crate) fn anonymous(
        &mut self,
        kind: NominalTypeKind,
        members: Vec<(String, Ty)>,
    ) -> Result<Ty, TypeError> {
        self.intern(
            TypeKey::Anonymous(kind as u8, members.clone()),
            Nominal {
                kind,
                name: String::new(),
                origin: None,
                members,
                units: BTreeSet::new(),
                adapter: false,
                arguments: Vec::new(),
            },
        )
    }

    pub(crate) fn list(&mut self, elem: Ty) -> Result<Ty, TypeError> {
        self.anonymous(NominalTypeKind::List, vec![(String::new(), elem)])
    }

    pub(crate) fn tuple(&mut self, members: impl IntoIterator<Item = Ty>) -> Result<Ty, TypeError> {
        self.anonymous(
            NominalTypeKind::Tuple,
            members
                .into_iter()
                .enumerate()
                .map(|(i, ty)| (i.to_string(), ty))
                .collect(),
        )
    }

    pub(crate) fn secret(&mut self, inner: Ty) -> Result<Ty, TypeError> {
        if self.secret_inner(inner).is_some() {
            return Err(TypeError::NestedSecret);
        }
        self.anonymous(NominalTypeKind::SecretWrap, vec![(String::new(), inner)])
    }

    pub(crate) fn lift(&mut self, ty: Ty) -> Result<Ty, TypeError> {
        if let Some(inner) = self.secret_inner(ty) {
            if optional(ty) {
                self.secret(nullable(inner))
            } else {
                Ok(ty)
            }
        } else {
            self.secret(ty)
        }
    }

    pub(crate) fn secret_inner(&self, ty: Ty) -> Option<Ty> {
        let nominal = self.get(ty)?;
        (nominal.kind == NominalTypeKind::SecretWrap)
            .then(|| nominal.members.first().map(|pair| pair.1))
            .flatten()
    }

    pub(crate) fn list_elem(&self, ty: Ty) -> Option<Ty> {
        let nominal = self.get(ty)?;
        let first = nominal.members.first()?.1;
        if nominal.adapter {
            self.list_elem(first)
        } else {
            (nominal.kind == NominalTypeKind::List).then_some(first)
        }
    }

    pub(crate) fn field(&self, ty: Ty, member: &str) -> Option<(u16, Ty)> {
        let nominal = self.get(ty)?;
        if nominal.adapter
            || !matches!(
                nominal.kind,
                NominalTypeKind::Struct | NominalTypeKind::Tuple
            )
        {
            return None;
        }
        let (i, (_, ty)) = nominal
            .members
            .iter()
            .enumerate()
            .find(|(_, (n, _))| n == member)?;
        Some((u16::try_from(i).ok()?, *ty))
    }

    pub(crate) fn variant(&self, ty: Ty, variant: &str) -> Option<(u16, Option<Ty>)> {
        let nominal = self.get(ty)?;
        if nominal.kind != NominalTypeKind::Enum {
            return None;
        }
        let (index, (_, ty)) = nominal
            .members
            .iter()
            .enumerate()
            .find(|(_, (n, _))| n == variant)?;
        let index = u16::try_from(index).ok()?;
        Some((index, (!nominal.units.contains(&index)).then_some(*ty)))
    }

    pub(crate) fn taint(&self, ty: Ty) -> Taint {
        if self.secret_inner(ty).is_some() && !optional(ty) {
            return Taint::OuterSecret;
        }
        let mut visited = BTreeSet::new();
        let mut work = vec![ty];
        while let Some(ty) = work.pop() {
            if visited.insert(base(ty))
                && let Some(nominal) = self.get(ty)
            {
                if nominal.kind == NominalTypeKind::SecretWrap {
                    return Taint::ContainsSecret;
                }
                work.extend(nominal.members.iter().map(|pair| pair.1));
            }
        }
        Taint::Public
    }

    pub(crate) fn prelude_enum(&mut self, name: &str) -> Result<Ty, TypeError> {
        let &(name, cases) = schema::PRELUDE_ENUMS
            .iter()
            .find(|(n, _)| *n == name)
            .ok_or(TypeError::Unknown)?;
        let key = TypeKey::Prelude(name);
        if let Some(&ty) = self.interned.get(&key) {
            return Ok(ty);
        }
        let count = u16::try_from(cases.len()).map_err(|_| TypeError::Capacity)?;
        self.intern(
            key,
            Nominal {
                kind: NominalTypeKind::Enum,
                name: name.to_owned(),
                origin: None,
                members: cases
                    .iter()
                    .map(|&case| (case.to_owned(), TY_BOOL_ID))
                    .collect(),
                units: (0..count).collect(),
                adapter: false,
                arguments: Vec::new(),
            },
        )
    }

    pub(crate) fn declared_type(&self, origin: (usize, u32), args: &[Ty]) -> Option<Ty> {
        let key = TypeKey::Decl(origin.0, origin.1, args.to_vec());
        self.interned
            .get(&key)
            .or_else(|| self.aliases.get(&key))
            .copied()
    }

    pub(crate) fn cache_alias(&mut self, origin: (usize, u32), args: &[Ty], ty: Ty) {
        self.aliases
            .insert(TypeKey::Decl(origin.0, origin.1, args.to_vec()), ty);
    }

    pub(crate) fn begin_declaration(&mut self, origin: (usize, u32)) -> Result<(), TypeError> {
        if self.active.len() >= 128 || !self.active.insert(origin) {
            return Err(TypeError::Cycle);
        }
        Ok(())
    }

    pub(crate) fn end_declaration(&mut self, origin: (usize, u32)) {
        self.active.remove(&origin);
    }

    pub(crate) fn virtual_adapter(&mut self, ty: Ty) -> Result<Ty, TypeError> {
        let list = self.list(ty)?;
        self.intern(
            TypeKey::Adapter(ty),
            Nominal {
                kind: NominalTypeKind::Struct,
                name: "VirtualAdapter".to_owned(),
                origin: None,
                members: vec![(String::new(), list), (String::new(), TY_U64_ID)],
                units: BTreeSet::new(),
                adapter: true,
                arguments: Vec::new(),
            },
        )
    }
    pub(crate) fn virtual_cell(&mut self, payload: Ty) -> Result<Ty, TypeError> {
        self.anonymous(
            NominalTypeKind::Struct,
            [
                ("col_index", TY_INT_ID),
                ("col_key", TY_U64_ID),
                ("region", TY_STRING_ID),
                ("row_index", TY_INT_ID),
                ("row_key", TY_U64_ID),
                ("value", payload),
            ]
            .into_iter()
            .map(|(name, ty)| (name.to_owned(), ty))
            .collect(),
        )
    }

    // HIR reserves a declaration before projecting its members, allowing recursion through lists.
    pub(crate) fn reserve_nominal(
        &mut self,
        origin: (usize, u32),
        kind: NominalTypeKind,
        name: String,
        arguments: Vec<Ty>,
    ) -> Result<Ty, TypeError> {
        self.intern(
            TypeKey::Decl(origin.0, origin.1, arguments.clone()),
            Nominal {
                kind,
                name,
                origin: Some(origin),
                members: Vec::new(),
                units: BTreeSet::new(),
                adapter: false,
                arguments,
            },
        )
    }

    pub(crate) fn define_nominal(
        &mut self,
        ty: Ty,
        members: Vec<(String, Ty)>,
        units: BTreeSet<u16>,
    ) -> Result<(), TypeError> {
        let entry = self
            .entries
            .get_mut(nominal_index(ty).ok_or(TypeError::Unknown)?)
            .ok_or(TypeError::Unknown)?;
        entry.members = members;
        entry.units = units;
        Ok(())
    }

    pub(crate) fn text_style(&mut self) -> Result<Ty, TypeError> {
        self.anonymous(
            NominalTypeKind::Struct,
            [
                ("font_family", TY_STRING_ID),
                ("font_size", TY_LENGTH_ID),
                ("font_weight", TY_INT_ID),
                ("line_height", TY_RATIO_SCALE_ID),
                ("font_style", TY_U64_ID),
                ("font_numeric", TY_U64_ID),
                ("letter_spacing", TY_LENGTH_ID),
                ("lang", nullable(TY_STRING_ID)),
                ("overflow_wrap", TY_U64_ID),
            ]
            .into_iter()
            .map(|(n, ty)| (n.to_owned(), ty))
            .collect(),
        )
    }

    /// Hash a canonical type graph. Back edges identify traversal ordinals, so
    /// renumbering the bundle's TypeIds leaves FFI and token hashes intact.
    pub(crate) fn abi_hash(&self, root: Ty) -> u64 {
        let mut hasher = Blake3Hasher::new();
        let mut seen = BTreeMap::<Ty, usize>::new();
        let mut work = vec![root];
        while let Some(ty) = work.pop() {
            hasher.update(&[u8::from(optional(ty))]);
            if let Some(nominal) = self.get(ty) {
                if let Some(index) = seen.get(&base(ty)) {
                    hasher.update(&[0xff]);
                    hasher.update(&(*index as u32).to_le_bytes());
                    continue;
                }
                seen.insert(base(ty), seen.len());
                hasher.update(&[0xfe, nominal.kind as u8]);
                hash_string(&mut hasher, &nominal.name);
                hasher.update(&(nominal.members.len() as u32).to_le_bytes());
                for (i, (name, _)) in nominal.members.iter().enumerate() {
                    hash_string(&mut hasher, name);
                    hasher.update(&[u8::from(
                        u16::try_from(i).is_ok_and(|i| nominal.units.contains(&i)),
                    )]);
                }
                work.extend(nominal.members.iter().rev().map(|pair| pair.1));
            } else {
                hasher.update(&base(ty).to_le_bytes());
            }
        }
        let [a, b, c, d, e, f, g, h, ..] = hasher.finalize();
        u64::from_le_bytes([a, b, c, d, e, f, g, h])
    }

    pub(crate) fn encode(&self, role: BundleRole) -> Result<EncodedTypes, LoadError> {
        self.encode_selected(role, &vec![true; self.entries.len()])
    }

    pub(crate) fn encode_mod(
        &self,
        roots: impl IntoIterator<Item = Ty>,
    ) -> Result<EncodedTypes, LoadError> {
        let mut selected = vec![false; self.entries.len()];
        let mut pending: Vec<_> = roots.into_iter().collect();
        while let Some(ty) = pending.pop() {
            let Some(index) = nominal_index(ty) else {
                continue;
            };
            let slot = selected
                .get_mut(index)
                .ok_or(LoadError::InvalidHeaderOrDigest)?;
            if !std::mem::replace(slot, true) {
                pending.extend(
                    self.entries
                        .get(index)
                        .ok_or(LoadError::InvalidHeaderOrDigest)?
                        .members
                        .iter()
                        .map(|(_, ty)| *ty),
                );
            }
        }
        self.encode_selected(BundleRole::Mod, &selected)
    }

    fn encode_selected(
        &self,
        role: BundleRole,
        selected: &[bool],
    ) -> Result<EncodedTypes, LoadError> {
        let mut parents = vec![Vec::new(); self.entries.len()];
        let mut unboxed_parents = vec![Vec::new(); self.entries.len()];
        let mut pending = vec![0usize; self.entries.len()];
        let mut inherent = vec![TAINT_PUBLIC; self.entries.len()];
        let mut tainted = VecDeque::new();
        for (i, entry) in self
            .entries
            .iter()
            .enumerate()
            .filter(|(i, _)| selected.get(*i) == Some(&true))
        {
            if entry.kind == NominalTypeKind::SecretWrap {
                *inherent
                    .get_mut(i)
                    .ok_or(LoadError::InvalidHeaderOrDigest)? = TAINT_OUTER_SECRET;
                tainted.push_back(i);
            }
            for (_, ty) in &entry.members {
                if let Some(child) = base(*ty)
                    .checked_sub(FIRST_NOMINAL_TYPE_ID)
                    .map(usize::from)
                {
                    parents
                        .get_mut(child)
                        .ok_or(LoadError::InvalidHeaderOrDigest)?
                        .push(i);
                    if entry.kind != NominalTypeKind::List {
                        unboxed_parents
                            .get_mut(child)
                            .ok_or(LoadError::InvalidHeaderOrDigest)?
                            .push(i);
                        *pending.get_mut(i).ok_or(LoadError::InvalidHeaderOrDigest)? += 1;
                    }
                }
            }
        }
        while let Some(child) = tainted.pop_front() {
            for &parent in parents.get(child).ok_or(LoadError::InvalidHeaderOrDigest)? {
                let t = inherent
                    .get_mut(parent)
                    .ok_or(LoadError::InvalidHeaderOrDigest)?;
                if *t == TAINT_PUBLIC {
                    *t = TAINT_CONTAINS_SECRET;
                    tainted.push_back(parent);
                }
            }
        }
        let mut ready: VecDeque<_> = pending
            .iter()
            .enumerate()
            .filter_map(|(i, count)| (*count == 0 && selected.get(i) == Some(&true)).then_some(i))
            .collect();
        let mut order = Vec::new();
        let mut ids = vec![0; self.entries.len()];
        while let Some(i) = ready.pop_front() {
            let id = u16::try_from(order.len()).map_err(|_| LoadError::QuotaExceededFailClosed)?
                + FIRST_NOMINAL_TYPE_ID;
            *ids.get_mut(i).ok_or(LoadError::InvalidHeaderOrDigest)? = id;
            order.push(i);
            for &parent in unboxed_parents
                .get(i)
                .ok_or(LoadError::InvalidHeaderOrDigest)?
            {
                let count = pending
                    .get_mut(parent)
                    .ok_or(LoadError::InvalidHeaderOrDigest)?;
                *count -= 1;
                if *count == 0 {
                    ready.push_back(parent);
                }
            }
        }
        if order.len() != selected.iter().filter(|&&selected| selected).count() {
            return Err(LoadError::InvalidHeaderOrDigest);
        }
        let mut encoded = EncodedTypes {
            ids,
            headers: Vec::new(),
            children: Vec::new(),
            units: Vec::new(),
            secrets: BTreeMap::new(),
        };
        for i in order {
            let entry = self
                .entries
                .get(i)
                .ok_or(LoadError::InvalidHeaderOrDigest)?;
            let children = entry
                .members
                .iter()
                .map(|pair| encoded.id(pair.1).ok_or(LoadError::InvalidHeaderOrDigest))
                .collect::<Result<Vec<_>, _>>()?;
            if entry.kind == NominalTypeKind::SecretWrap {
                let inner = *children.first().ok_or(LoadError::InvalidHeaderOrDigest)?;
                let outer = *encoded.ids.get(i).ok_or(LoadError::InvalidHeaderOrDigest)?;
                encoded.secrets.insert(inner, outer);
            }
            encoded.headers.push(NominalTypeHeader {
                kind: entry.kind,
                declared_taint: *inherent.get(i).ok_or(LoadError::InvalidHeaderOrDigest)?,
                child_offset: u32::try_from(encoded.children.len())
                    .map_err(|_| LoadError::QuotaExceededFailClosed)?,
                child_count: u16::try_from(children.len())
                    .map_err(|_| LoadError::QuotaExceededFailClosed)?,
            });
            encoded.children.extend(children);
            encoded.units.push(entry.units.clone());
        }
        verify_type_table(&encoded.headers, &encoded.children, role)?;
        Ok(encoded)
    }
}

fn nominal_index(ty: Ty) -> Option<usize> {
    base(ty).checked_sub(FIRST_NOMINAL_TYPE_ID).map(usize::from)
}

fn hash_string(hasher: &mut Blake3Hasher, text: &str) {
    hasher.update(&(text.len() as u32).to_le_bytes());
    hasher.update(text.as_bytes());
}

#[derive(Debug)]
pub(crate) struct EncodedTypes {
    ids: Vec<Ty>,
    pub(crate) headers: Vec<NominalTypeHeader>,
    pub(crate) children: Vec<Ty>,
    pub(crate) units: Vec<BTreeSet<u16>>,
    secrets: BTreeMap<Ty, Ty>,
}

impl EncodedTypes {
    pub(crate) fn id(&self, ty: Ty) -> Option<Ty> {
        if ty == TY_NULL_LITERAL || is_valid_builtin_base(base(ty)) {
            return Some(ty);
        }
        let id = *self.ids.get(nominal_index(ty)?)?;
        (id != 0).then_some(id | (ty & NULLABLE_TYPE_BIT))
    }

    fn header(&self, id: Ty) -> Option<&NominalTypeHeader> {
        self.headers
            .get(usize::from(base(id).checked_sub(FIRST_NOMINAL_TYPE_ID)?))
    }

    pub(crate) fn kind(&self, id: Ty) -> Option<NominalTypeKind> {
        Some(self.header(id)?.kind)
    }
    pub(crate) fn inherent(&self, id: Ty) -> Option<u8> {
        Some(self.header(id)?.declared_taint)
    }
    pub(crate) fn taint(&self, id: Ty) -> Option<u8> {
        taint_of_type_id(id, &|id| self.inherent(id))
    }
    pub(crate) fn slot_count(&self, id: Ty) -> Option<u16> {
        Some(self.header(id)?.child_count)
    }

    pub(crate) fn child(&self, id: Ty, slot: u16) -> Option<Ty> {
        let header = self.header(id)?;
        let slot = if header.kind == NominalTypeKind::List {
            0
        } else {
            slot
        };
        if slot >= header.child_count
            || self
                .units
                .get(usize::from(base(id).checked_sub(FIRST_NOMINAL_TYPE_ID)?))?
                .contains(&slot)
        {
            return None;
        }
        self.children
            .get((header.child_offset as usize).checked_add(usize::from(slot))?)
            .copied()
    }

    pub(crate) fn secret_inner(&self, id: Ty) -> Option<Ty> {
        (self.kind(id)? == NominalTypeKind::SecretWrap)
            .then(|| self.child(id, 0))
            .flatten()
    }

    pub(crate) fn secret_of(&self, inner: Ty) -> Option<Ty> {
        self.secrets.get(&inner).copied()
    }

    pub(crate) fn coarse(&self, id: Ty) -> Option<u8> {
        let ty = base(self.secret_inner(id).unwrap_or(id));
        builtin_coarse_ty(ty).or_else(|| {
            self.kind(ty).map(|kind| {
                if kind == NominalTypeKind::Enum {
                    11
                } else {
                    14
                }
            })
        })
    }
}
