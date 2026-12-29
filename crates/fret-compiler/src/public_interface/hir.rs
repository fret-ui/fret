//! Pure-HIR projection of [`PublicInterfaceModel`] and [`crate::LibraryApiSnapshot`]
//! without CST walks.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::Arc,
};

use fret_loader::{
    ENTRY_PORT_FLAG_INOUT, ENTRY_PORT_FLAG_REQUIRED, EntryPortDesc, EntryPortKind,
    NULLABLE_TYPE_BIT, NominalTypeKind, OP_IS_PROVIDED, OP_LOAD_CONTEXT, OP_LOAD_EXTERN,
    OP_LOAD_I18N, OP_LOAD_PARAM, OP_LOAD_STATE, OP_LOAD_TOKEN, TY_ANGLE_ID, TY_ASSET_CUE_ID,
    TY_ASSET_CURSOR_ID, TY_ASSET_FONT_ID, TY_ASSET_ICON_ID, TY_ASSET_IMAGE_ID, TY_BOOL_ID,
    TY_COLOR_ID, TY_DURATION_ID, TY_INT_ID, TY_LENGTH_ID, TY_NULL_LITERAL, TY_NUMBER_ID,
    TY_RATIO_ID, TY_RATIO_SCALE_ID, TY_SIZE_SPEC_ID, TY_STRING_ID, TY_TRACK_SIZE_ID, TY_U64_ID,
};

use super::{
    Bindings, ForwardedRoot, HostBusMember, InterfaceBinding, MAX_FACADE_NAME_BYTES, Origin,
    PublicEntryInterface, PublicInterfaceModel, PublicTypeGraph, digest_hex,
};
use crate::{
    Blake3Hasher, EventField, LibraryParameter, LibrarySymbol, NamedLibraryParameter, PackageRole,
    ParameterDirection,
    emit::dag::{Constant, Expr, ExprKind},
    hir::{
        BinaryOp, Block, BodyHir, Declaration, ExactDigest, ExprId, Handle, HirArg, HirAttr,
        HirExpr, HirStmt, HirType, InoutKind, ItemKind, Literal, OwnerId, Slice, SpreadCaps,
        Symbol, UnaryOp, Visibility,
    },
    library_api::{DependencyBinding, DependencyIdentity, DependencyPackage},
    model::{
        Taint,
        expr::{length_bits, scalar, text},
        types::{Ty, Types, base, builtin, nullable},
    },
    query::{FileId, Inputs, PackageId, QueryDb},
    sema::{
        self, ConstValue as V, HirResolver, ResolvedBinding, ResolvedSymbol, TypeId, TypeKind,
        types::NominalKind,
    },
};

#[derive(Default)]
struct ApiTypes {
    declarations: BTreeMap<OwnerId, String>,
    graph: PublicTypeGraph,
}

#[derive(Default)]
struct DependencyIndex {
    bindings: BTreeMap<OwnerId, BTreeSet<DependencyBinding>>,
    aliases: BTreeMap<String, ApiTypes>,
}

type DepFacadeSymbol = (usize, String, String, ResolvedSymbol);

static NO_PARAMS: BTreeMap<String, (u16, Ty)> = BTreeMap::new();
type DefaultFrame<'s, 'c, 'a, 'd> = crate::hir::worklist::Frame<
    's,
    'c,
    Builder<'a>,
    (DefaultScope<'d>, ExprId, Option<Ty>),
    Option<Expr>,
>;
struct DefaultScope<'a> {
    owner: OwnerId,
    body: &'a BodyHir,
    params: &'a BTreeMap<String, (u16, Ty)>,
}

// Parameter names make named and positional arguments share a cache key.
// Expr equality is structural and checks collisions in the argument hash.
type DefaultCall = (OwnerId, Option<Ty>, BTreeMap<String, Expr>);

struct Builder<'a> {
    inputs: &'a Inputs,
    root: PackageId,
    role: PackageRole,
    resolver: HirResolver<'a>,
    types: Types,
    projected: BTreeMap<(TypeId, BTreeMap<String, Ty>), Ty>,
    origin_to_owner: BTreeMap<Origin, OwnerId>,
    pkg_order: Vec<PackageId>,
    pkg_index: BTreeMap<PackageId, usize>,
    instances: BTreeMap<PackageId, String>,
    symbolic_tokens: Vec<(OwnerId, String, String)>,
    symbolic_globals: Vec<(OwnerId, String)>,
    symbolic_i18n: Vec<String>,
    eval_locals: Vec<BTreeMap<String, Expr>>,
    active_fns: BTreeSet<OwnerId>,
    completed: HashMap<DefaultCall, Expr>,
}

pub(super) fn build(inputs: &Inputs, root: PackageId) -> PublicInterfaceModel {
    if !inputs.specs.contains_key(&root) {
        return PublicInterfaceModel::default();
    }
    let universe = inputs.universe();
    Builder::new(inputs, root, HirResolver::new(&universe)).build_model()
}

impl<'a> Builder<'a> {
    fn new(inputs: &'a Inputs, root: PackageId, resolver: HirResolver<'a>) -> Self {
        let (pkg_order, pkg_index, instances) = compute_package_instances(inputs, root);
        Self {
            inputs,
            root,
            role: inputs.specs[&root].role,
            resolver,
            types: Types::default(),
            projected: BTreeMap::new(),
            origin_to_owner: BTreeMap::new(),
            pkg_order,
            pkg_index,
            instances,
            symbolic_tokens: Vec::new(),
            symbolic_globals: Vec::new(),
            symbolic_i18n: Vec::new(),
            eval_locals: Vec::new(),
            active_fns: BTreeSet::new(),
            completed: HashMap::new(),
        }
    }
}

/// Recovers the source locations and terminal nodes of verified root spreads.
pub(crate) fn root_prop_interfaces_hir(
    fs: &dyn crate::PackageFs,
    root: &str,
) -> Option<PublicInterfaceModel> {
    use sema::component::compute_component_summary;

    let (mut inputs, root) = QueryDb::editor_inputs(fs, root)?;
    let mut model = PublicInterfaceModel {
        package: inputs.specs.get(&root)?.name.clone(),
        modules: inputs
            .paths
            .iter()
            .map(|(&file, path)| (path.clone(), file.raw() as usize))
            .collect(),
        ..PublicInterfaceModel::default()
    };
    let mut summaries = BTreeMap::new();
    for owner in component_order(&inputs) {
        let Some(summary) = compute_component_summary(&inputs.universe(), owner, &summaries) else {
            continue;
        };
        project_root(&inputs, owner, &summary.contract, &mut model);
        inputs
            .contracts
            .insert(owner, Arc::new(summary.contract.clone()));
        summaries.insert(owner, Arc::new(summary));
    }
    model.index_facades();
    Some(model)
}

// Resolve callees before callers and leave cycles unprojected in incomplete editor inputs.
fn component_order(inputs: &Inputs) -> Vec<OwnerId> {
    let mut graph = BTreeMap::new();
    for (&file, scope) in &inputs.scopes {
        let snapshot = &inputs.snapshots[&file];
        for (id, header) in snapshot.items().items().iter() {
            if header.key.kind == ItemKind::Component
                && let Some(body) = snapshot.hir().body(id)
            {
                graph.insert(
                    OwnerId::new(file, header.key),
                    sema::component::direct_component_callees(body, scope).0,
                );
            }
        }
    }

    let mut callers = BTreeMap::<_, Vec<_>>::new();
    let mut ready = BTreeSet::new();
    for (&owner, callees) in &graph {
        if callees.is_empty() {
            ready.insert(owner);
        }
        for &callee in callees {
            callers.entry(callee).or_default().push(owner);
        }
    }
    let mut order = Vec::new();
    while let Some(owner) = ready.pop_first() {
        for caller in callers.remove(&owner).unwrap_or_default() {
            if let Some(callees) = graph.get_mut(&caller) {
                callees.remove(&owner);
                if callees.is_empty() {
                    ready.insert(caller);
                }
            }
        }
        order.push(owner);
    }
    order
}

// Keep exclusions attached to the capability that introduced them, even across
// component boundaries. A caller can narrow an inner grant but cannot restore it.
fn project_root(
    inputs: &Inputs,
    owner: OwnerId,
    contract: &sema::component::ComponentContract,
    model: &mut PublicInterfaceModel,
) {
    let Some(grant) = contract.root_capability_mask else {
        return;
    };
    let snapshot = &inputs.snapshots[&owner.file];
    let Some(body) = snapshot.body(owner.local) else {
        return;
    };
    let Some(range) = snapshot.item_range(owner.local) else {
        return;
    };
    let mut spreads = Vec::new();
    for node in body.nodes().values() {
        let Some(items) =
            sema::component::node_actuals_block(body, node).and_then(|b| body.block(b))
        else {
            continue;
        };
        for stmt in items {
            if let HirStmt::Attr(id) = *stmt
                && let Some(HirAttr::Spread(caps)) = body.attrs().get(id)
            {
                spreads.push((id, node, *caps));
            }
        }
    }
    spreads.sort_unstable_by_key(|(id, ..)| *id);
    let mut targets = Vec::new();
    for &(_, node, caps) in &spreads {
        let mut exclusions = BTreeMap::<String, u8>::new();
        let mask = match caps {
            SpreadCaps::Whole
                if spreads.len() == 1
                    && (contract.forwarded_root.is_some()
                        || (contract.single_flow_root
                            && sema::nominal_name(body, node.tag).is_some_and(|tag| {
                                inputs.scopes[&owner.file]
                                    .resolve(&tag)
                                    .filter(|s| s.kind == ItemKind::Component)
                                    .and_then(|callee| {
                                        let r = inputs
                                            .snapshots
                                            .get(&callee.owner.file)?
                                            .item_range(callee.owner.local)?;
                                        model
                                            .components
                                            .get(&(callee.owner.file.raw() as usize, r.start))
                                    })
                                    .is_some_and(|inner| inner.root_targets().next().is_some())
                            }))) =>
            {
                grant
            }
            SpreadCaps::Whole => return,
            SpreadCaps::Explicit(caps) => {
                let mut mask = 0;
                for cap in caps.get(body.caps().values()).unwrap_or_default() {
                    let Some(bits) = body.text(cap.name).and_then(sema::cap_bit) else {
                        return;
                    };
                    mask |= bits;
                    for &key in cap.exclusions.get(body.names()).unwrap_or_default() {
                        let Some(name) = body.text(key) else { continue };
                        let aliases = sema::root_keys(name);
                        for key in aliases
                            .iter()
                            .copied()
                            .chain(aliases.is_empty().then_some(name))
                        {
                            *exclusions.entry(key.to_owned()).or_default() |= bits;
                        }
                    }
                }
                mask & grant
            }
        };
        // Path validation already rejects overlapping grants on the same branch.
        let Some(tag) = sema::nominal_name(body, node.tag) else {
            continue;
        };
        if let Some(callee) = inputs.scopes[&owner.file]
            .resolve(&tag)
            .filter(|s| s.kind == ItemKind::Component)
        {
            let inner = inputs
                .snapshots
                .get(&callee.owner.file)
                .and_then(|s| s.item_range(callee.owner.local))
                .and_then(|r| {
                    model
                        .components
                        .get(&(callee.owner.file.raw() as usize, r.start))
                });
            if let Some(inner) = inner {
                for target in inner.root_targets() {
                    let mut target = target.clone();
                    target.capability_mask &= mask;
                    if target.capability_mask == 0 {
                        continue;
                    }
                    for (key, bits) in &exclusions {
                        *target.exclusions.entry(key.clone()).or_default() |= bits;
                    }
                    target.exclusions.retain(|_, bits| {
                        *bits &= target.capability_mask;
                        *bits != 0
                    });
                    targets.push(target);
                }
            }
        } else if mask != 0 {
            targets.push(ForwardedRoot {
                path: inputs.paths[&owner.file].clone(),
                tag,
                capability_mask: mask,
                exclusions,
            });
        }
    }
    if !targets.is_empty() {
        let interface = model
            .components
            .entry((owner.file.raw() as usize, range.start))
            .or_default();
        interface.root_capability_mask = Some(grant);
        interface.forwarded_root = if targets.len() == 1 {
            targets.pop()
        } else {
            None
        };
        interface.root_slices = targets;
    }
}

fn compute_package_instances(
    inputs: &Inputs,
    root: PackageId,
) -> (
    Vec<PackageId>,
    BTreeMap<PackageId, usize>,
    BTreeMap<PackageId, String>,
) {
    let mut order = Vec::new();
    let mut index = BTreeMap::new();
    let mut instances = BTreeMap::new();
    let Some(root_spec) = inputs.specs.get(&root) else {
        return (order, index, instances);
    };
    index.insert(root, 0);
    order.push(root);
    instances.insert(root, root_spec.name.clone());

    let mut queue = VecDeque::from([root]);
    while let Some(pkg) = queue.pop_front() {
        let Some(spec) = inputs.specs.get(&pkg) else {
            continue;
        };
        let parent_instance = instances.get(&pkg).cloned().unwrap_or_default();
        for (dep_name, &dep_id) in &spec.dependencies {
            if let std::collections::btree_map::Entry::Vacant(e) = instances.entry(dep_id) {
                let edge = format!("{parent_instance}>{dep_name}");
                let digest = u128::from_be_bytes(crate::blake3_128(edge.as_bytes()));
                e.insert(format!("{dep_name}~{digest:032x}"));
                index.insert(dep_id, order.len());
                order.push(dep_id);
                queue.push_back(dep_id);
            }
        }
        if let Some(target_id) = spec.mod_target
            && let Some(target_name) = spec
                .manifest
                .as_ref()
                .and_then(|m| m.mod_target.as_ref())
                .map(|t| t.target.as_str())
            && let std::collections::btree_map::Entry::Vacant(e) = instances.entry(target_id)
        {
            let edge = format!("{parent_instance}>{target_name}");
            let digest = u128::from_be_bytes(crate::blake3_128(edge.as_bytes()));
            e.insert(format!("{target_name}~{digest:032x}"));
            index.insert(target_id, order.len());
            order.push(target_id);
            queue.push_back(target_id);
        }
    }
    (order, index, instances)
}

impl<'a> Builder<'a> {
    fn origin_of(&self, owner: OwnerId) -> Option<Origin> {
        let snap = self.inputs.snapshots.get(&owner.file)?;
        let range = snap.item_range(owner.local)?;
        Some((owner.file.raw() as usize, range.start))
    }

    fn module_name(&self, file: FileId) -> Option<String> {
        let pkg = self.inputs.scopes.get(&file)?.package;
        let spec = self.inputs.specs.get(&pkg)?;
        let instance = self.instances.get(&pkg)?;
        let full = self.inputs.paths.get(&file)?;
        let rel = full.strip_prefix(&spec.root)?.trim_start_matches('/');
        Some(format!("{instance}/{rel}"))
    }

    fn nominal_id(&self, owner: OwnerId, name: &str) -> String {
        let mut hash = Blake3Hasher::new();
        if let Some(mod_name) = self.module_name(owner.file) {
            hash.update(mod_name.as_bytes());
        }
        hash.update(b"::");
        hash.update(name.rsplit("::").next().unwrap_or(name).as_bytes());
        format!("@{}", digest_hex(hash))
    }

    fn decl_name(&self, owner: OwnerId) -> Option<String> {
        let snap = self.inputs.snapshots.get(&owner.file)?;
        let id = snap.item_id(owner.local)?;
        snap.items().name(id).map(str::to_owned)
    }

    fn label(&self, ty: Ty, non_percent: bool, api: &mut ApiTypes) -> String {
        self.types.interface_type(
            ty,
            non_percent,
            |origin, name| {
                if let Some(&owner) = self.origin_to_owner.get(&origin) {
                    api.declarations
                        .entry(owner)
                        .or_insert_with(|| self.nominal_id(owner, name))
                        .clone()
                } else {
                    name.to_owned()
                }
            },
            &mut api.graph,
        )
    }

    fn declaration_id(&self, owner: OwnerId, name: &str, api: &mut ApiTypes) -> String {
        api.declarations
            .entry(owner)
            .or_insert_with(|| self.nominal_id(owner, name))
            .clone()
    }

    fn project_sema_type(
        &mut self,
        id: TypeId,
        generic_tys: &BTreeMap<String, Ty>,
        depth: usize,
    ) -> Option<Ty> {
        crate::hir::worklist::run(self, (id, depth), async |mut frame, (id, depth)| {
            let projection = (id, generic_tys.clone());
            if let Some(&ty) = frame.projected.get(&projection) {
                return Some(ty);
            }
            if depth >= 128 {
                return None;
            }
            let kind = frame.resolver.types.get(id).clone();
            let ty = match kind {
                TypeKind::Primitive(p) => primitive_ty(p.label())?,
                TypeKind::TypeParam { name, .. } => *generic_tys.get(&name)?,
                TypeKind::Option(inner) => nullable(frame.child((inner, depth + 1)).await?),
                TypeKind::KeyedTable(key, value) => {
                    let k = frame.child((key, depth + 1)).await?;
                    let v = frame.child((value, depth + 1)).await?;
                    frame.types.keyed_table(k, v).ok()?
                }
                TypeKind::VirtualAdapter(inner) => {
                    let t = frame.child((inner, depth + 1)).await?;
                    frame.types.virtual_adapter(t).ok()?
                }
                TypeKind::List(inner) => {
                    let t = frame.child((inner, depth + 1)).await?;
                    frame.types.list(t).ok()?
                }
                TypeKind::Secret(inner) => {
                    let t = frame.child((inner, depth + 1)).await?;
                    frame.types.secret(t).ok()?
                }
                TypeKind::Tuple(ts) => {
                    let mut members = Vec::with_capacity(ts.len());
                    for &t in ts.iter() {
                        members.push(frame.child((t, depth + 1)).await?);
                    }
                    frame.types.tuple(members).ok()?
                }
                TypeKind::Record(fields) => {
                    let mut members = Vec::with_capacity(fields.len());
                    for (n, t) in fields.iter() {
                        members.push((n.clone(), frame.child((*t, depth + 1)).await?));
                    }
                    frame
                        .types
                        .anonymous(NominalTypeKind::Struct, members)
                        .ok()?
                }
                TypeKind::Nominal(def) if def.kind == NominalKind::PreludeEnum => {
                    frame.types.prelude_enum(&def.name).ok()?
                }
                TypeKind::Nominal(def) if def.origin.is_none() && def.name == "TextStyle" => {
                    frame.types.text_style().ok()?
                }
                TypeKind::Nominal(def) if def.origin.is_none() && def.name == "VirtualCell" => {
                    let payload = def.members.last().and_then(|m| m.1)?;
                    let t = frame.child((payload, depth + 1)).await?;
                    frame.types.virtual_cell(t).ok()?
                }
                TypeKind::Nominal(def) => {
                    let nom_origin = def.origin?;
                    let sym = nom_origin.owner;
                    let o_key = frame.origin_of(sym)?;
                    let mut args = Vec::with_capacity(def.type_args.len());
                    for &t in &def.type_args {
                        args.push(frame.child((t, depth + 1)).await?);
                    }
                    let pkg_name = &frame.inputs.specs.get(&nom_origin.package)?.name;
                    let qualified = format!("{pkg_name}::{}", def.name);
                    let kind = if def.kind == NominalKind::Struct {
                        NominalTypeKind::Struct
                    } else {
                        NominalTypeKind::Enum
                    };
                    frame.origin_to_owner.insert(o_key, sym);
                    let ty = frame
                        .types
                        .reserve_nominal(o_key, kind, qualified, args)
                        .ok()?;
                    frame.projected.insert(projection.clone(), ty);
                    let mut members = Vec::new();
                    let mut units = BTreeSet::new();
                    for (n, t) in &def.members {
                        let member_ty = if let Some(t) = t {
                            frame.child((*t, depth + 1)).await?
                        } else {
                            units.insert(u16::try_from(members.len()).ok()?);
                            TY_BOOL_ID
                        };
                        members.push((n.clone(), member_ty));
                    }
                    frame.types.define_nominal(ty, members, units).ok()?;
                    ty
                }
                TypeKind::Unknown => return None,
            };
            frame.projected.insert(projection, ty);
            Some(ty)
        })
    }

    fn resolve_hir_ty(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        ty_h: Handle<HirType>,
        sema_subst: &sema::types::TypeSubst,
        generic_tys: &BTreeMap<String, Ty>,
    ) -> Option<(Ty, bool)> {
        let tid = self
            .resolver
            .resolve_hir_type(owner, body, ty_h, sema_subst)
            .ok()?;
        let ty = self.project_sema_type(tid, generic_tys, 0)?;
        let non_percent =
            base(ty) == TY_LENGTH_ID && self.is_non_percent_hir(owner.file, body, ty_h, 0);
        Some((ty, non_percent))
    }

    fn is_non_percent_hir(
        &self,
        file: FileId,
        body: &BodyHir,
        ty_h: Handle<HirType>,
        depth: u8,
    ) -> bool {
        if depth >= 32 {
            return false;
        }
        let Some(ty) = body.types().get(ty_h) else {
            return false;
        };
        match ty {
            HirType::Named { path, .. } => {
                let Some(name) = sema::nominal_name(body, *path) else {
                    return false;
                };
                if name == "NonPercentLength" {
                    return true;
                }
                let Some(sym) = self.inputs.scopes.get(&file).and_then(|s| s.resolve(&name)) else {
                    return false;
                };
                if sym.kind == ItemKind::TypeAlias {
                    return self
                        .inputs
                        .tables
                        .get(&sym.owner.file)
                        .and_then(|t| t.type_aliases.get(&sym.owner))
                        .is_some_and(|ta| ta.non_percent);
                }
                false
            }
            _ => false,
        }
    }

    fn resolve_label_ty(
        &mut self,
        file: FileId,
        label: &str,
        sema_subst: &sema::types::TypeSubst,
        generic_tys: &BTreeMap<String, Ty>,
        depth: u8,
    ) -> Option<(Ty, bool)> {
        let label = label.trim();
        if depth >= 32 || label.is_empty() {
            return None;
        }
        if let Some(inner) = label.strip_suffix('?') {
            let (ty, np) =
                self.resolve_label_ty(file, inner, sema_subst, generic_tys, depth + 1)?;
            return Some((nullable(ty), np));
        }
        if label == "NonPercentLength" {
            return Some((TY_LENGTH_ID, true));
        }
        if let Some(&ty) = generic_tys.get(label) {
            return Some((ty, false));
        }
        if let Some(ty) = primitive_ty(label) {
            return Some((ty, false));
        }
        if let Some(inner) = label.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            let mut elems = Vec::new();
            for part in split_top_level_label(inner, ',') {
                let (t, _) =
                    self.resolve_label_ty(file, part, sema_subst, generic_tys, depth + 1)?;
                elems.push(t);
            }
            return Some((self.types.tuple(elems).ok()?, false));
        }
        if let Some(inner) = label.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let mut fields = Vec::new();
            for entry in split_top_level_label(inner, ',') {
                let (k, v) = entry.split_once(':')?;
                let (t, _) =
                    self.resolve_label_ty(file, v.trim(), sema_subst, generic_tys, depth + 1)?;
                fields.push((k.trim().to_owned(), t));
            }
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            return Some((
                self.types.anonymous(NominalTypeKind::Struct, fields).ok()?,
                false,
            ));
        }
        if let Some(open) = label.find('<')
            && label.ends_with('>')
        {
            let head = label[..open].trim();
            let inner = &label[open + 1..label.len() - 1];
            match head {
                "List" => {
                    let (elem, _) =
                        self.resolve_label_ty(file, inner, sema_subst, generic_tys, depth + 1)?;
                    return Some((self.types.list(elem).ok()?, false));
                }
                "Secret" => {
                    let (elem, _) =
                        self.resolve_label_ty(file, inner, sema_subst, generic_tys, depth + 1)?;
                    return Some((self.types.secret(elem).ok()?, false));
                }
                "KeyedTable" => {
                    let parts = split_top_level_label(inner, ',');
                    let [k, v] = parts.as_slice() else {
                        return None;
                    };
                    let (k, _) =
                        self.resolve_label_ty(file, k, sema_subst, generic_tys, depth + 1)?;
                    let (v, _) =
                        self.resolve_label_ty(file, v, sema_subst, generic_tys, depth + 1)?;
                    return Some((self.types.keyed_table(k, v).ok()?, false));
                }
                "VirtualAdapter" => {
                    let (elem, _) =
                        self.resolve_label_ty(file, inner, sema_subst, generic_tys, depth + 1)?;
                    return Some((self.types.virtual_adapter(elem).ok()?, false));
                }
                _ => {
                    let mut sema_args = Vec::new();
                    for part in split_top_level_label(inner, ',') {
                        let tid = self.resolve_label_sema_ty(file, part, sema_subst, depth + 1)?;
                        sema_args.push(tid);
                    }
                    let tid = self
                        .resolver
                        .resolve_named_type(file, head, &sema_args, sema_subst)
                        .ok()
                        .or_else(|| self.resolve_nominal_fallback(file, head, &sema_args))?;
                    let ty = self.project_sema_type(tid, generic_tys, 0)?;
                    return Some((ty, false));
                }
            }
        }
        let tid = self
            .resolver
            .resolve_named_type(file, label, &[], sema_subst)
            .ok()
            .or_else(|| self.resolve_nominal_fallback(file, label, &[]))?;
        let ty = self.project_sema_type(tid, generic_tys, 0)?;
        Some((ty, false))
    }

    fn resolve_label_sema_ty(
        &mut self,
        file: FileId,
        label: &str,
        sema_subst: &sema::types::TypeSubst,
        depth: u8,
    ) -> Option<TypeId> {
        let label = label.trim();
        if depth >= 32 || label.is_empty() {
            return None;
        }
        if let Some(inner) = label.strip_suffix('?') {
            let t = self.resolve_label_sema_ty(file, inner, sema_subst, depth + 1)?;
            return Some(self.resolver.types.option(t));
        }
        if let Some(&tid) = sema_subst.get(label) {
            return Some(tid);
        }
        if let Some(inner) = label.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            let elements = split_top_level_label(inner, ',')
                .into_iter()
                .map(|part| self.resolve_label_sema_ty(file, part, sema_subst, depth + 1))
                .collect::<Option<Vec<_>>>()?;
            return Some(self.resolver.types.tuple(elements));
        }
        if let Some(inner) = label.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let mut fields = Vec::new();
            for entry in split_top_level_label(inner, ',') {
                let (name, value) = entry.split_once(':')?;
                fields.push((
                    name.trim().to_owned(),
                    self.resolve_label_sema_ty(file, value, sema_subst, depth + 1)?,
                ));
            }
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            return Some(self.resolver.types.record(fields));
        }
        if let Some(open) = label.find('<')
            && label.ends_with('>')
        {
            let head = label[..open].trim();
            let inner = &label[open + 1..label.len() - 1];
            match head {
                "List" => {
                    let t = self.resolve_label_sema_ty(file, inner, sema_subst, depth + 1)?;
                    return Some(self.resolver.types.list(t));
                }
                "Secret" => {
                    let t = self.resolve_label_sema_ty(file, inner, sema_subst, depth + 1)?;
                    return self.resolver.types.secret(t).ok();
                }
                "KeyedTable" => {
                    let parts = split_top_level_label(inner, ',');
                    let [k, v] = parts.as_slice() else {
                        return None;
                    };
                    let k = self.resolve_label_sema_ty(file, k, sema_subst, depth + 1)?;
                    let v = self.resolve_label_sema_ty(file, v, sema_subst, depth + 1)?;
                    return self.resolver.types.keyed_table(k, v).ok();
                }
                "VirtualAdapter" => {
                    let t = self.resolve_label_sema_ty(file, inner, sema_subst, depth + 1)?;
                    return Some(self.resolver.types.virtual_adapter(t));
                }
                _ => {
                    let mut args = Vec::new();
                    for part in split_top_level_label(inner, ',') {
                        args.push(self.resolve_label_sema_ty(file, part, sema_subst, depth + 1)?);
                    }
                    return self
                        .resolver
                        .resolve_named_type(file, head, &args, sema_subst)
                        .ok()
                        .or_else(|| self.resolve_nominal_fallback(file, head, &args));
                }
            }
        }
        self.resolver
            .resolve_named_type(file, label, &[], sema_subst)
            .ok()
            .or_else(|| self.resolve_nominal_fallback(file, label, &[]))
    }

    fn resolve_nominal_fallback(
        &mut self,
        file: FileId,
        name: &str,
        args: &[TypeId],
    ) -> Option<TypeId> {
        let pkg_id = self.inputs.scopes.get(&file).map(|sc| sc.package);
        let mut fallback: Option<(OwnerId, ItemKind, PackageId)> = None;
        let mut same_pkg: Option<(OwnerId, ItemKind, PackageId)> = None;
        for (&f, table) in &self.inputs.tables {
            let Some(f_pkg) = self.inputs.scopes.get(&f).map(|sc| sc.package) else {
                continue;
            };
            let found = table
                .structs
                .iter()
                .find(|(_, s)| s.name == name)
                .map(|(&o, _)| (o, ItemKind::Struct))
                .or_else(|| {
                    table
                        .enums
                        .iter()
                        .find(|(_, e)| e.name == name)
                        .map(|(&o, _)| (o, ItemKind::Enum))
                });
            if let Some((owner, kind)) = found {
                if Some(f_pkg) == pkg_id {
                    same_pkg = Some((owner, kind, f_pkg));
                    break;
                }
                if fallback.is_none() {
                    fallback = Some((owner, kind, f_pkg));
                }
            }
        }
        let (owner, kind, package) = same_pkg.or(fallback)?;
        let sym = ResolvedSymbol {
            owner,
            kind,
            package,
            name: name.to_owned(),
            bus_member: None,
        };
        self.resolver.resolve_nominal_decl(&sym, args).ok()
    }

    fn build_model(&mut self) -> PublicInterfaceModel {
        let Some(root_spec) = self.inputs.specs.get(&self.root).cloned() else {
            return PublicInterfaceModel::default();
        };
        let modules = self
            .inputs
            .paths
            .iter()
            .map(|(&file, path)| (path.clone(), file.raw() as usize))
            .collect();
        let mut model = PublicInterfaceModel {
            package: root_spec.name.clone(),
            modules,
            ..PublicInterfaceModel::default()
        };

        // 1. Collect host_bus_namespaces from all active modules.
        for (&file, snap) in &self.inputs.snapshots {
            let Some(path) = self.inputs.paths.get(&file) else {
                continue;
            };
            let Some(table) = self.inputs.tables.get(&file) else {
                continue;
            };
            for (item_id, header) in snap.items().items().iter() {
                if header.key.kind != ItemKind::Bus {
                    continue;
                }
                let owner = OwnerId::new(file, header.key);
                let Some(bus_name) = snap.items().name(item_id) else {
                    continue;
                };
                let package_visible = header.visibility == Visibility::Package;
                for ((bus_owner, member_name), summary) in &table.bus_members {
                    if *bus_owner != owner {
                        continue;
                    }
                    let member = HostBusMember {
                        module: path.clone(),
                        bus: bus_name.to_owned(),
                        member: member_name.clone(),
                        package_visible,
                    };
                    if summary.is_action {
                        model
                            .host_bus_namespaces
                            .actions
                            .insert(summary.host_key.clone(), member);
                    } else {
                        model
                            .host_bus_namespaces
                            .externs
                            .insert(summary.host_key.clone(), member);
                    }
                }
            }
        }

        // 2. Collect exports, app_entry_fallback, and namespaces.
        let mut api = ApiTypes::default();
        let mut pending_ns = BTreeSet::new();
        let mut symbols = BTreeMap::new();
        let mut component_owners: BTreeMap<Origin, OwnerId> = BTreeMap::new();

        for (subpath, &facade_file) in &root_spec.exports {
            let bindings = self.api_exports(
                facade_file,
                &mut model,
                &mut api,
                &mut symbols,
                &mut pending_ns,
                &mut component_owners,
            );
            model.exports.insert(subpath.clone(), bindings);
        }
        if self.role == PackageRole::App
            && let Some(entry_file) = root_spec
                .entry
                .filter(|entry| Some(*entry) != root_spec.exports.get(".").copied())
        {
            model.app_entry_fallback = Some(self.api_exports(
                entry_file,
                &mut model,
                &mut api,
                &mut symbols,
                &mut pending_ns,
                &mut component_owners,
            ));
        }
        while let Some(ns_file) = pending_ns.pop_first() {
            if let Some(identity) = self.module_name(ns_file)
                && !model.namespaces.contains_key(&identity)
            {
                let bindings = self.api_exports(
                    ns_file,
                    &mut model,
                    &mut api,
                    &mut symbols,
                    &mut pending_ns,
                    &mut component_owners,
                );
                model.namespaces.insert(identity, bindings);
            }
        }

        // 3. Collect App mounts and root_entry_names.
        let mut mount_entries: BTreeMap<OwnerId, Vec<String>> = BTreeMap::new();
        let mut root_entry_names: BTreeMap<OwnerId, Vec<String>> = BTreeMap::new();
        if self.role == PackageRole::App {
            let mut mount_names: BTreeMap<String, OwnerId> = BTreeMap::new();
            let mut public_entries: BTreeSet<String> = BTreeSet::new();
            if let Some(entry_file) = root_spec.entry {
                if let Some(entry_scope) = self.inputs.scopes.get(&entry_file) {
                    for (name, binding) in &entry_scope.public_surface {
                        if let ResolvedBinding::Symbol(sym) = binding
                            && sym.kind == ItemKind::Component
                            && self.is_non_generic_component(sym.owner)
                        {
                            mount_names.insert(name.clone(), sym.owner);
                        }
                    }
                }
                if let Some(entry_snap) = self.inputs.snapshots.get(&entry_file) {
                    for (id, h) in entry_snap.items().items().iter() {
                        if h.key.kind == ItemKind::Component {
                            let owner = OwnerId::new(entry_file, h.key);
                            if self.is_non_generic_component(owner)
                                && let Some(name) = entry_snap.items().name(id)
                            {
                                mount_names.insert(name.to_owned(), owner);
                            }
                        }
                    }
                }
            }
            for file in root_spec
                .entry
                .into_iter()
                .chain(root_spec.exports.values().copied())
            {
                if let Some(scope) = self.inputs.scopes.get(&file) {
                    for (name, binding) in &scope.public_surface {
                        if let ResolvedBinding::Symbol(sym) = binding
                            && sym.kind == ItemKind::Component
                            && self.is_non_generic_component(sym.owner)
                        {
                            if Some(file) == root_spec.entry {
                                let names = root_entry_names.entry(sym.owner).or_default();
                                if !names.iter().any(|existing| existing == name) {
                                    names.push(name.clone());
                                }
                            }
                            if *mount_names.entry(name.clone()).or_insert(sym.owner) == sym.owner {
                                public_entries.insert(name.clone());
                            }
                        }
                    }
                }
            }
            for (name, owner) in mount_names {
                mount_entries.entry(owner).or_default().push(name.clone());
                if public_entries.contains(&name)
                    && let Some(origin) = self.origin_of(owner)
                {
                    model.mounts.insert(name, origin);
                    model.components.entry(origin).or_default();
                    component_owners.insert(origin, owner);
                }
            }
            for &owner in root_entry_names.keys() {
                if let Some(origin) = self.origin_of(owner) {
                    model.components.entry(origin).or_default();
                    component_owners.insert(origin, owner);
                }
            }
        }

        // 4. Populate each component interface, entry_parameter_types, entry_ports, and event_abi.
        let mut facade_inputs: BTreeMap<Origin, BTreeMap<String, Ty>> = BTreeMap::new();
        let origins: Vec<Origin> = model.components.keys().copied().collect();
        for origin in origins {
            let Some(&owner) = component_owners.get(&origin) else {
                continue;
            };
            if let Some(built) = self.build_component_interface(
                origin,
                owner,
                &mount_entries,
                &root_entry_names,
                &mut model,
                &mut api,
                &mut facade_inputs,
            ) {
                model.components.insert(origin, built);
            }
        }

        // Private intermediaries can also restrict a public component's root grant.
        for owner in component_order(self.inputs) {
            if let Some(contract) = self.inputs.contracts.get(&owner) {
                project_root(self.inputs, owner, contract, &mut model);
            }
        }

        model.index_facades();
        if self.role == PackageRole::App {
            let mut inputs_map = std::mem::take(&mut model.entry_parameter_types);
            inputs_map.record_facades(&model, &facade_inputs, &self.types);
            model.entry_parameter_types = inputs_map;
        }

        // 5. Publish all reachable nominal declarations, provenance, and dependency exports.
        let mut dependencies: Option<DependencyIndex> = None;
        let mut visited = BTreeSet::new();
        while let Some((owner, id)) = api.declarations.pop_first() {
            if !visited.insert(owner) {
                continue;
            }
            let Some(identity) = self.module_name(owner.file) else {
                continue;
            };
            let Some(name) = self.decl_name(owner) else {
                continue;
            };
            let Some(symbol) = self.library_symbol(owner, &mut api) else {
                continue;
            };
            model
                .provenance
                .insert(id.clone(), format!("{identity}::{name}"));
            let owner_pkg = self
                .inputs
                .scopes
                .get(&owner.file)
                .map_or(self.root, |s| s.package);
            if self.role == PackageRole::Library && owner_pkg != self.root {
                let dep_index =
                    dependencies.get_or_insert_with(|| self.dependency_exports(&mut model));
                let bindings = dep_index.bindings.remove(&owner).unwrap_or_default();
                for (_, _, _, alias) in &bindings {
                    if let Some((_, ty)) = alias
                        && let Some(alias_api) = dep_index.aliases.remove(ty)
                    {
                        api.declarations.extend(alias_api.declarations);
                        api.graph.nodes.extend(alias_api.graph.nodes);
                    }
                }
                if let Some(&owner_idx) = self.pkg_index.get(&owner_pkg) {
                    model.dependency_exports.insert(
                        id.clone(),
                        DependencyIdentity {
                            owner: owner_idx,
                            bindings,
                        },
                    );
                }
            }
            model.nominal_types.insert(id, symbol);
        }
        model.types = api.graph;
        model
    }

    fn is_non_generic_component(&self, owner: OwnerId) -> bool {
        self.resolver
            .universe
            .body(owner)
            .is_some_and(|(_, _, body)| sema::resolve::extract_type_params(body).is_empty())
    }

    fn api_exports(
        &mut self,
        file: FileId,
        model: &mut PublicInterfaceModel,
        api: &mut ApiTypes,
        signatures: &mut BTreeMap<OwnerId, LibrarySymbol>,
        pending_ns: &mut BTreeSet<FileId>,
        component_owners: &mut BTreeMap<Origin, OwnerId>,
    ) -> Bindings {
        let Some(scope) = self.inputs.scopes.get(&file).cloned() else {
            return Bindings::new();
        };
        let mut out = Bindings::new();
        for (alias, binding) in &scope.public_surface {
            match binding {
                ResolvedBinding::Symbol(sym) => {
                    if sym.kind == ItemKind::Component {
                        if let Some(origin) = self.origin_of(sym.owner) {
                            model.components.entry(origin).or_default();
                            component_owners.insert(origin, sym.owner);
                            out.insert(alias.clone(), InterfaceBinding::Component(origin));
                        }
                        continue;
                    }
                    let symbol = if matches!(
                        sym.kind,
                        ItemKind::Struct | ItemKind::Enum | ItemKind::Tokens
                    ) {
                        LibrarySymbol::Nominal {
                            id: self.declaration_id(sym.owner, &sym.name, api),
                        }
                    } else if let Some(cached) = signatures.get(&sym.owner) {
                        cached.clone()
                    } else if let Some(built) = self.library_symbol(sym.owner, api) {
                        signatures.insert(sym.owner, built.clone());
                        built
                    } else {
                        continue;
                    };
                    out.insert(alias.clone(), InterfaceBinding::Symbol(symbol));
                }
                ResolvedBinding::Namespace(ns) => {
                    pending_ns.insert(ns.file);
                    if let Some(module) = self.module_name(ns.file) {
                        out.insert(
                            alias.clone(),
                            InterfaceBinding::Symbol(LibrarySymbol::Namespace { module }),
                        );
                    }
                }
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn build_component_interface(
        &mut self,
        origin: Origin,
        owner: OwnerId,
        mount_entries: &BTreeMap<OwnerId, Vec<String>>,
        root_entry_names: &BTreeMap<OwnerId, Vec<String>>,
        model: &mut PublicInterfaceModel,
        api: &mut ApiTypes,
        facade_inputs: &mut BTreeMap<Origin, BTreeMap<String, Ty>>,
    ) -> Option<PublicEntryInterface> {
        let (_, _, body) = self.resolver.universe.body(owner)?;
        let type_param_names = sema::resolve::extract_type_params(body);
        let arity = type_param_names.len();
        let (sema_subst, generic_tys) = self.make_generic_env(owner, origin, &type_param_names)?;

        // 1. Parameters
        let mut parameters = BTreeMap::new();
        let mut inout_kinds = BTreeMap::new();
        let mut param_tys = BTreeMap::new();
        let mut param_slots = BTreeMap::new();
        let mut port_order: Vec<(String, EntryPortKind)> = Vec::new();
        for p in body.params().values() {
            if sema::resolve::is_root_props_param(p) {
                continue;
            }
            let Some(name) = body.text(p.name).map(str::to_owned) else {
                continue;
            };
            let Some(ty_h) = p.ty else { continue };
            let Some((ty, non_percent)) =
                self.resolve_hir_ty(owner, body, ty_h, &sema_subst, &generic_tys)
            else {
                continue;
            };
            if let Some(kind) = p.inout_kind {
                inout_kinds.insert(name.clone(), kind);
            }
            let direction = match p.inout {
                None => ParameterDirection::In,
                Some(crate::hir::InoutMode::Required) => ParameterDirection::RequiredInout,
                Some(crate::hir::InoutMode::PureRelay | crate::hir::InoutMode::LocalState(_)) => {
                    ParameterDirection::Inout
                }
            };
            let default = p.default.filter(|_| p.inout_kind != Some(InoutKind::Relay));
            let has_default = default.is_some();
            let default_fingerprint = default.and_then(|expr| {
                self.default_fingerprint(
                    owner,
                    body,
                    (expr, p.state_initializer.unwrap_or(expr)),
                    ty,
                    &param_slots,
                    api,
                )
            });
            let slot = u16::try_from(param_slots.len()).unwrap_or(u16::MAX);
            param_slots.insert(name.clone(), (slot, ty));
            param_tys.insert(name.clone(), (ty, direction, has_default));
            port_order.push((name.clone(), EntryPortKind::CompParam));
            parameters.insert(
                name,
                LibraryParameter {
                    ty: self.label(ty, non_percent, api),
                    direction,
                    has_default,
                    default_fingerprint,
                },
            );
        }

        // 2. Outputs & Events (declared + forwarded)
        let mut outputs = BTreeMap::new();
        let mut output_tys = BTreeMap::new();
        let mut event_fields_ty: BTreeMap<String, Vec<(Option<String>, Ty)>> = BTreeMap::new();
        if let Some(comp_body) = sema::component::component_body_block(body) {
            for &stmt in body.block(comp_body).unwrap_or_default() {
                match stmt {
                    HirStmt::Declare(Declaration::Output, block) => {
                        let stmts = body.block(block).unwrap_or_default();
                        let oname = stmts.iter().find_map(|s| match *s {
                            HirStmt::Binder(k) | HirStmt::Label(k) => body.text(k),
                            _ => None,
                        });
                        let oty = stmts.iter().find_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        });
                        if let (Some(oname), Some(oty)) = (oname, oty)
                            && let Some((ty, non_percent)) =
                                self.resolve_hir_ty(owner, body, oty, &sema_subst, &generic_tys)
                        {
                            output_tys.insert(oname.to_owned(), ty);
                            port_order.push((oname.to_owned(), EntryPortKind::Out));
                            outputs.insert(oname.to_owned(), self.label(ty, non_percent, api));
                        }
                    }
                    HirStmt::Declare(Declaration::Event, block) => {
                        let stmts = body.block(block).unwrap_or_default();
                        let ename = stmts.iter().find_map(|s| match *s {
                            HirStmt::Binder(k) | HirStmt::Label(k) => body.text(k),
                            _ => None,
                        });
                        if let Some(ename) = ename {
                            let fields =
                                self.payload_tys(owner, body, stmts, &sema_subst, &generic_tys);
                            port_order.push((ename.to_owned(), EntryPortKind::Event));
                            event_fields_ty.insert(ename.to_owned(), fields);
                        }
                    }
                    _ => {}
                }
            }
        }

        let contract = self
            .inputs
            .contracts
            .get(&owner)
            .map(std::sync::Arc::as_ref)
            .or_else(|| {
                let pkg = self.inputs.scopes.get(&owner.file)?.package;
                self.inputs
                    .libraries
                    .get(&pkg)
                    .and_then(|lib| lib.component(owner))
                    .map(|s| &s.contract)
            });

        // Include forwarded (`export on`) events from the component contract.
        if let Some(contract) = contract {
            for (ename, efields) in &contract.events {
                if event_fields_ty.contains_key(ename) {
                    continue;
                }
                let mut resolved = Vec::new();
                for f in efields {
                    if let Some((ty, _)) =
                        self.resolve_label_ty(owner.file, &f.ty_label, &sema_subst, &generic_tys, 0)
                    {
                        resolved.push((f.name.clone(), ty));
                    }
                }
                port_order.push((ename.clone(), EntryPortKind::Event));
                event_fields_ty.insert(ename.clone(), resolved);
            }
        }

        // 3. Record App facade_inputs, entry_parameter_types, entry_ports, event_abi.
        if self.role == PackageRole::App && arity == 0 {
            facade_inputs.insert(
                origin,
                param_tys
                    .iter()
                    .map(|(name, &(ty, _, _))| (name.clone(), ty))
                    .collect(),
            );
        }
        if let Some(names) = mount_entries.get(&owner) {
            for entry in names
                .iter()
                .filter(|name| model.mounts.get(*name) == Some(&origin))
            {
                for (name, &(ty, _, _)) in &param_tys {
                    model.entry_parameter_types.record(
                        (entry.clone(), name.clone()),
                        ty,
                        &self.types,
                    );
                }
            }
        }
        if let Some(names) = root_entry_names.get(&owner) {
            for (port, kind) in port_order {
                let (ty, flags) = match kind {
                    EntryPortKind::CompParam => {
                        let Some(&(ty, direction, has_default)) = param_tys.get(&port) else {
                            continue;
                        };
                        let required = direction.required(has_default);
                        let inout = direction != ParameterDirection::In;
                        let flags = (u8::from(required) * ENTRY_PORT_FLAG_REQUIRED)
                            | (u8::from(inout) * ENTRY_PORT_FLAG_INOUT);
                        (Some(ty), flags)
                    }
                    EntryPortKind::Out => (output_tys.get(&port).copied(), 0),
                    EntryPortKind::Event => {
                        let ty =
                            event_fields_ty
                                .get(&port)
                                .and_then(|fields| match fields.as_slice() {
                                    [] => None,
                                    [(None, t)] => Some(*t),
                                    _ => self
                                        .types
                                        .anonymous(
                                            NominalTypeKind::Struct,
                                            fields
                                                .iter()
                                                .map(|(n, t)| Some((n.clone()?, *t)))
                                                .collect::<Option<Vec<_>>>()?,
                                        )
                                        .ok(),
                                });
                        (ty, 0)
                    }
                };
                let desc = EntryPortDesc {
                    comp_name_hash: 0,
                    port_name_hash: 0,
                    type_layout_hash: ty.map_or(0, |t| self.types.abi_hash(t)),
                    port_kind: kind,
                    flags,
                    port_id: 0,
                };
                for name in names {
                    model.entry_ports.insert((name.clone(), port.clone()), desc);
                }
            }
        }

        let event_signatures: crate::semver_check::EventSignatures = event_fields_ty
            .iter()
            .map(|(ename, fields)| {
                (
                    ename.clone(),
                    fields
                        .iter()
                        .map(|(n, ty)| (n.clone(), self.types.abi_hash(*ty)))
                        .collect(),
                )
            })
            .collect();
        model.event_abi.insert(origin, event_signatures);

        let events = event_fields_ty
            .into_iter()
            .map(|(ename, fields)| {
                (
                    ename,
                    fields
                        .into_iter()
                        .map(|(n, ty)| EventField {
                            name: n,
                            ty: self.label(ty, false, api),
                        })
                        .collect(),
                )
            })
            .collect();

        // 4. Slots (with PublicTypeGraph IDs on resolved slot fields).
        let mut slots = BTreeMap::new();
        if let Some(contract) = contract {
            for (slot_name, slot_summary) in &contract.slots {
                let mut slot = slot_summary.to_slot_contract();
                for field in &mut slot.fields {
                    if field.ty != "<unresolved>"
                        && let Some((ty, np)) = self.resolve_label_ty(
                            owner.file,
                            &field.ty,
                            &sema_subst,
                            &generic_tys,
                            0,
                        )
                    {
                        field.ty = self.label(ty, np, api);
                    }
                }
                slots.insert(slot_name.clone(), slot);
            }
        }

        let parts = contract.map_or_else(BTreeMap::new, |c| c.parts.clone());
        let root_capability_mask = contract.and_then(|c| c.root_capability_mask);
        let single_flow_root = contract.is_some_and(|c| c.single_flow_root);
        let forwarded_root = contract.and_then(|c| {
            let fr = c.forwarded_root.as_ref()?;
            Some(ForwardedRoot {
                path: self.inputs.paths.get(&fr.file)?.clone(),
                tag: fr.tag.clone(),
                capability_mask: fr.capability_mask,
                exclusions: BTreeMap::new(),
            })
        });

        Some(PublicEntryInterface {
            type_parameters: arity,
            parameters,
            inout_kinds,
            outputs,
            events,
            slots,
            parts,
            root_capability_mask,
            single_flow_root,
            forwarded_root,
            root_slices: Vec::new(),
            wraps: contract.and_then(|c| c.wraps.clone()),
        })
    }

    fn make_generic_env(
        &mut self,
        owner: OwnerId,
        origin: Origin,
        type_params: &[String],
    ) -> Option<(sema::types::TypeSubst, BTreeMap<String, Ty>)> {
        let mut sema_subst = BTreeMap::new();
        let mut generic_tys = BTreeMap::new();
        for (pos, name) in type_params.iter().enumerate() {
            let tid = self
                .resolver
                .types
                .type_param(owner, u16::try_from(pos).ok()?, name.clone());
            sema_subst.insert(name.clone(), tid);
            let ty = self
                .types
                .schema_parameter(origin.0, origin.1, name, pos)
                .ok()?;
            generic_tys.insert(name.clone(), ty);
        }
        Some((sema_subst, generic_tys))
    }

    fn payload_tys(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        stmts: &[HirStmt],
        sema_subst: &sema::types::TypeSubst,
        generic_tys: &BTreeMap<String, Ty>,
    ) -> Vec<(Option<String>, Ty)> {
        let mut out = Vec::new();
        for &stmt in stmts {
            let HirStmt::Declare(Declaration::Payload, pblock) = stmt else {
                continue;
            };
            for &s in body.block(pblock).unwrap_or_default() {
                match s {
                    HirStmt::Type(t) => {
                        if let Some((ty, _)) =
                            self.resolve_hir_ty(owner, body, t, sema_subst, generic_tys)
                        {
                            out.push((None, ty));
                        }
                    }
                    HirStmt::Declare(Declaration::Field, fblock) => {
                        let fstmts = body.block(fblock).unwrap_or_default();
                        let fname = fstmts.iter().find_map(|fs| match *fs {
                            HirStmt::Binder(k) | HirStmt::Label(k) => body.text(k),
                            _ => None,
                        });
                        let fty = fstmts.iter().find_map(|fs| match *fs {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        });
                        if let (Some(fname), Some(fty)) = (fname, fty)
                            && let Some((ty, _)) =
                                self.resolve_hir_ty(owner, body, fty, sema_subst, generic_tys)
                        {
                            out.push((Some(fname.to_owned()), ty));
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn library_symbol(&mut self, owner: OwnerId, api: &mut ApiTypes) -> Option<LibrarySymbol> {
        let origin = self.origin_of(owner)?;
        let (_, _, body) = self.resolver.universe.body(owner)?;
        let type_param_names = sema::resolve::extract_type_params(body);
        let type_parameters = type_param_names.len();
        let (sema_subst, generic_tys) = self.make_generic_env(owner, origin, &type_param_names)?;

        let sym = match owner.local.kind {
            ItemKind::Fn => {
                let mut parameters = Vec::new();
                let mut param_slots = BTreeMap::new();
                for p in sema::resolve::extract_fn_params(body) {
                    let name = body.text(p.name)?.to_owned();
                    let (ty, non_percent) =
                        self.resolve_hir_ty(owner, body, p.ty?, &sema_subst, &generic_tys)?;
                    let default_fingerprint = p.default.and_then(|expr| {
                        self.default_fingerprint(owner, body, (expr, expr), ty, &param_slots, api)
                    });
                    let slot = u16::try_from(param_slots.len()).unwrap_or(u16::MAX);
                    param_slots.insert(name.clone(), (slot, ty));
                    parameters.push(NamedLibraryParameter {
                        name,
                        parameter: LibraryParameter {
                            ty: self.label(ty, non_percent, api),
                            direction: ParameterDirection::In,
                            has_default: p.default.is_some(),
                            default_fingerprint,
                        },
                    });
                }
                let ret_h = body
                    .block(body.root().fields)?
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    })?;
                let (ret_ty, ret_np) =
                    self.resolve_hir_ty(owner, body, ret_h, &sema_subst, &generic_tys)?;
                LibrarySymbol::Function {
                    type_parameters,
                    parameters,
                    returns: self.label(ret_ty, ret_np, api),
                }
            }
            ItemKind::Const | ItemKind::PureAlias => {
                let annotated = body
                    .block(body.root().fields)?
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    });
                let ty_label = if let Some(ty_h) = annotated {
                    let (ty, np) =
                        self.resolve_hir_ty(owner, body, ty_h, &sema_subst, &generic_tys)?;
                    self.label(ty, np, api)
                } else {
                    let label = self
                        .inputs
                        .tables
                        .get(&owner.file)
                        .and_then(|t| t.consts.get(&owner))
                        .map(|c| c.ty_label.as_str())
                        .unwrap_or("Unknown");
                    if let Some((ty, np)) =
                        self.resolve_label_ty(owner.file, label, &sema_subst, &generic_tys, 0)
                    {
                        self.label(ty, np, api)
                    } else {
                        label.to_owned()
                    }
                };
                LibrarySymbol::Constant { ty: ty_label }
            }
            ItemKind::Context => {
                let root_stmts = body.block(body.root().fields)?;
                let ty_h = root_stmts.iter().find_map(|s| match *s {
                    HirStmt::Type(t) => Some(t),
                    _ => None,
                })?;
                let default = root_stmts.iter().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                });
                let (ty, np) = self.resolve_hir_ty(owner, body, ty_h, &sema_subst, &generic_tys)?;
                let empty_params = BTreeMap::new();
                let default_fingerprint = default.and_then(|expr| {
                    self.default_fingerprint(owner, body, (expr, expr), ty, &empty_params, api)
                });
                LibrarySymbol::Context {
                    value: LibraryParameter {
                        ty: self.label(ty, np, api),
                        direction: ParameterDirection::In,
                        has_default: default.is_some(),
                        default_fingerprint,
                    },
                }
            }
            ItemKind::Struct => {
                let mut fields = BTreeMap::new();
                let empty_params = BTreeMap::new();
                for &stmt in body.block(body.root().fields)? {
                    let HirStmt::Declare(Declaration::Field, fblock) = stmt else {
                        continue;
                    };
                    let fstmts = body.block(fblock).unwrap_or_default();
                    let Some(fname) = fstmts.iter().find_map(|s| match *s {
                        HirStmt::Binder(k) | HirStmt::Label(k) => body.text(k),
                        _ => None,
                    }) else {
                        continue;
                    };
                    let Some(ty_h) = fstmts.iter().find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    }) else {
                        continue;
                    };
                    let default = fstmts.iter().find_map(|s| match *s {
                        HirStmt::Expr(e) => Some(e),
                        _ => None,
                    });
                    let (ty, np) =
                        self.resolve_hir_ty(owner, body, ty_h, &sema_subst, &generic_tys)?;
                    let default_fingerprint = default.and_then(|expr| {
                        self.default_fingerprint(owner, body, (expr, expr), ty, &empty_params, api)
                    });
                    fields.insert(
                        fname.to_owned(),
                        LibraryParameter {
                            ty: self.label(ty, np, api),
                            direction: ParameterDirection::In,
                            has_default: default.is_some(),
                            default_fingerprint,
                        },
                    );
                }
                LibrarySymbol::Struct {
                    type_parameters,
                    fields,
                }
            }
            ItemKind::Enum => {
                let mut variants = BTreeMap::new();
                for &stmt in body.block(body.root().fields)? {
                    let HirStmt::Declare(Declaration::EnumCase, vblock) = stmt else {
                        continue;
                    };
                    let vstmts = body.block(vblock).unwrap_or_default();
                    let Some(vname) = vstmts.iter().find_map(|s| match *s {
                        HirStmt::Binder(k) | HirStmt::Label(k) => body.text(k),
                        _ => None,
                    }) else {
                        continue;
                    };
                    let payload_fields =
                        self.payload_tys(owner, body, vstmts, &sema_subst, &generic_tys);
                    let payload = match payload_fields.as_slice() {
                        [] => None,
                        [(None, t)] => Some(self.label(*t, false, api)),
                        _ => {
                            let members = payload_fields
                                .into_iter()
                                .map(|(n, t)| Some((n?, t)))
                                .collect::<Option<Vec<_>>>()?;
                            let rec_ty = self
                                .types
                                .anonymous(NominalTypeKind::Struct, members)
                                .ok()?;
                            Some(self.label(rec_ty, false, api))
                        }
                    };
                    variants.insert(vname.to_owned(), payload);
                }
                LibrarySymbol::Enum {
                    type_parameters,
                    variants,
                }
            }
            ItemKind::TypeAlias => {
                let ty_h = body
                    .block(body.root().fields)?
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    })?;
                let (ty, np) = self.resolve_hir_ty(owner, body, ty_h, &sema_subst, &generic_tys)?;
                LibrarySymbol::TypeAlias {
                    type_parameters,
                    ty: self.label(ty, np, api),
                }
            }
            ItemKind::Tokens => {
                let schema = self.inputs.tables.get(&owner.file)?.tokens.get(&owner)?;
                let mut fields = BTreeMap::new();
                for (path, slot) in &schema.slots {
                    let ty_label = if let Some((ty, _)) = self.resolve_label_ty(
                        owner.file,
                        &slot.ty_label,
                        &sema_subst,
                        &generic_tys,
                        0,
                    ) {
                        self.label(ty, false, api)
                    } else {
                        slot.ty_label.clone()
                    };
                    fields.insert(path.clone(), ty_label);
                }
                LibrarySymbol::Tokens { fields }
            }
            ItemKind::Theme => {
                let theme = self.inputs.tables.get(&owner.file)?.themes.get(&owner)?;
                let schema_owner = theme.schema_owner?;
                let schema_name = self.decl_name(schema_owner)?;
                LibrarySymbol::Theme {
                    schema: self.declaration_id(schema_owner, &schema_name, api),
                }
            }
            ItemKind::Skin => {
                let mut parameters = Vec::new();
                let mut param_slots = BTreeMap::new();
                for p in body.params().values() {
                    if sema::resolve::is_root_props_param(p) {
                        continue;
                    }
                    let name = body.text(p.name)?.to_owned();
                    let (ty, np) =
                        self.resolve_hir_ty(owner, body, p.ty?, &sema_subst, &generic_tys)?;
                    let default_fingerprint = p.default.and_then(|expr| {
                        self.default_fingerprint(owner, body, (expr, expr), ty, &param_slots, api)
                    });
                    let slot = u16::try_from(param_slots.len()).unwrap_or(u16::MAX);
                    param_slots.insert(name.clone(), (slot, ty));
                    parameters.push(NamedLibraryParameter {
                        name,
                        parameter: LibraryParameter {
                            ty: self.label(ty, np, api),
                            direction: ParameterDirection::In,
                            has_default: p.default.is_some(),
                            default_fingerprint,
                        },
                    });
                }
                LibrarySymbol::Skin { parameters }
            }
            other => LibrarySymbol::Other {
                declaration: decl_kind_label(other).to_owned(),
            },
        };
        Some(sym)
    }

    fn dependency_exports(&mut self, model: &mut PublicInterfaceModel) -> DependencyIndex {
        let mut index = DependencyIndex::default();
        let mut budget = MAX_FACADE_NAME_BYTES;
        let Some((packages, symbols)) = self.dependency_facades(&mut budget) else {
            model.truncated_dependency_exports = true;
            return index;
        };
        model.dependency_packages = packages;
        let mut resolved: BTreeMap<OwnerId, (usize, String, Vec<OwnerId>)> = BTreeMap::new();
        for (provider, path, name, sym) in symbols {
            if sym.kind != ItemKind::TypeAlias {
                index
                    .bindings
                    .entry(sym.owner)
                    .or_default()
                    .insert((provider, path, name, None));
                continue;
            }
            let (arity, ty, origins) = if let Some(cached) = resolved.get(&sym.owner) {
                cached.clone()
            } else {
                let mut alias_api = ApiTypes::default();
                let entry = match self.library_symbol(sym.owner, &mut alias_api) {
                    Some(LibrarySymbol::TypeAlias {
                        type_parameters,
                        ty,
                    }) => {
                        let origins: Vec<OwnerId> =
                            alias_api.declarations.keys().copied().collect();
                        index.aliases.insert(ty.clone(), alias_api);
                        (type_parameters, ty, origins)
                    }
                    _ => (0, String::new(), Vec::new()),
                };
                resolved.insert(sym.owner, entry.clone());
                entry
            };
            for target in origins {
                let Some(remaining) = budget.checked_sub(path.len() + name.len() + ty.len()) else {
                    model.truncated_dependency_exports = true;
                    return index;
                };
                budget = remaining;
                index.bindings.entry(target).or_default().insert((
                    provider,
                    path.clone(),
                    name.clone(),
                    Some((arity, ty.clone())),
                ));
            }
        }
        index
    }

    fn dependency_facades(
        &self,
        budget: &mut usize,
    ) -> Option<(Vec<DependencyPackage>, Vec<DepFacadeSymbol>)> {
        let mut packages: Vec<DependencyPackage> = self
            .pkg_order
            .iter()
            .map(|pkg| {
                let spec = self.inputs.specs.get(pkg);
                let manifest = spec.and_then(|s| s.manifest.as_ref());
                DependencyPackage {
                    name: spec.map_or_else(String::new, |s| s.name.clone()),
                    major: manifest.map_or(0, |m| m.version[0]),
                    ..Default::default()
                }
            })
            .collect();
        let mut queue = VecDeque::from([self.root]);
        let mut symbols = Vec::new();
        while let Some(owner_pkg) = queue.pop_front() {
            let owner_idx = *self.pkg_index.get(&owner_pkg)?;
            let Some(spec) = self.inputs.specs.get(&owner_pkg) else {
                continue;
            };
            for (edge, &child_pkg) in &spec.dependencies {
                let Some(&child_idx) = self.pkg_index.get(&child_pkg) else {
                    continue;
                };
                if packages[child_idx].route.is_empty() {
                    let route_len = packages[owner_idx].route.len();
                    *budget = budget.checked_sub(route_len + edge.len() + 1)?;
                    packages[child_idx].route = format!("{}>{edge}", packages[owner_idx].route);
                    queue.push_back(child_pkg);
                }
            }
            for (path, &export_file) in &spec.exports {
                let mut pending = vec![(export_file, String::new())];
                while let Some((file, prefix)) = pending.pop() {
                    let Some(scope) = self.inputs.scopes.get(&file) else {
                        continue;
                    };
                    for (alias, binding) in &scope.public_surface {
                        *budget = budget.checked_sub(
                            prefix.len() + alias.len() + path.len() + spec.name.len(),
                        )?;
                        match binding {
                            ResolvedBinding::Namespace(ns) => {
                                if owner_pkg == self.root
                                    && ns.package != owner_pkg
                                    && let Some(&target_idx) = self.pkg_index.get(&ns.package)
                                {
                                    packages[target_idx]
                                        .namespace
                                        .get_or_insert_with(|| format!("{path}::{prefix}{alias}"));
                                }
                                pending.push((ns.file, format!("{prefix}{alias}::")));
                            }
                            ResolvedBinding::Symbol(sym)
                                if owner_pkg != self.root
                                    && matches!(
                                        sym.kind,
                                        ItemKind::TypeAlias
                                            | ItemKind::Struct
                                            | ItemKind::Enum
                                            | ItemKind::Tokens
                                    ) =>
                            {
                                symbols.push((
                                    owner_idx,
                                    path.clone(),
                                    format!("{prefix}{alias}"),
                                    sym.clone(),
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        Some((packages, symbols))
    }

    fn default_fingerprint(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        (expr, value): (ExprId, ExprId),
        ty: Ty,
        params: &BTreeMap<String, (u16, Ty)>,
        api: &mut ApiTypes,
    ) -> Option<String> {
        if self.types.taint(ty) != Taint::Public {
            return None;
        }
        let syntax_hex = body.exact().iter().find_map(|d| match d {
            ExactDigest::PublicDefault(id, bytes) if *id == expr => {
                use std::fmt::Write;
                let mut out = String::with_capacity(32);
                for b in bytes.iter().take(16) {
                    let _ = write!(out, "{b:02x}");
                }
                Some(out)
            }
            _ => None,
        })?;
        // The syntax digest includes state(...), but the value is its initializer.
        let checked = self
            .eval_default_expr(owner, body, value, Some(ty), params)
            .map(|val| {
                if base(ty) == TY_NUMBER_ID && matches!(val.ty, TY_INT_ID | TY_RATIO_ID) {
                    Expr::new(
                        TY_NUMBER_ID,
                        ExprKind::Unary {
                            opcode: fret_loader::OP_PURE_ARITH,
                            mode: crate::emit::dag::ARITH_NUMBER,
                            value: val,
                        },
                    )
                } else if base(ty) == TY_SIZE_SPEC_ID && val.ty == TY_LENGTH_ID {
                    as_size_expr(val)
                } else {
                    val
                }
            });
        let Some(mut checked_expr) = checked else {
            return Some(format!("v3:{syntax_hex}:expression-only"));
        };
        fold_default(&mut checked_expr, &self.types);
        let Some(digest) = self.expression_digest(&checked_expr, owner, params) else {
            return Some(format!("v3:{syntax_hex}:expression-only"));
        };
        let mut out = format!("v3:{syntax_hex}:{}", digest.value);
        for (nom_owner, id) in digest.nominals {
            api.declarations
                .entry(nom_owner)
                .or_insert_with(|| id.clone());
            out.push_str(&id);
        }
        if digest.symbolic {
            out.push_str("-expression-only");
        }
        Some(out)
    }

    fn eval_default_expr(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        expr: ExprId,
        want: Option<Ty>,
        params: &BTreeMap<String, (u16, Ty)>,
    ) -> Option<Expr> {
        let scope = DefaultScope {
            owner,
            body,
            params,
        };
        crate::hir::worklist::run(
            self,
            (scope, expr, want),
            async |mut frame, (scope, expr, want)| {
                frame
                    .reduce_default(scope.owner, scope.body, expr, want, scope.params)
                    .await
            },
        )
    }
}

impl<'d, 'a: 'd> DefaultFrame<'_, '_, 'a, 'd> {
    async fn eval_default_expr(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        expr: ExprId,
        want: Option<Ty>,
        params: &'d BTreeMap<String, (u16, Ty)>,
    ) -> Option<Expr> {
        self.child((
            DefaultScope {
                owner,
                body,
                params,
            },
            expr,
            want,
        ))
        .await
    }
    async fn reduce_default(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        expr_id: ExprId,
        want: Option<Ty>,
        params: &'d BTreeMap<String, (u16, Ty)>,
    ) -> Option<Expr> {
        let expr_id = sema::unwrap_group(body, expr_id);
        let expr = body.exprs().get(expr_id)?;
        let scope = &DefaultScope {
            owner,
            body,
            params,
        };
        match *expr {
            HirExpr::Literal(lit) => self.eval_literal(body, lit, want),
            HirExpr::Ident(sym) => self.eval_default_ident(scope, sym, want).await,
            HirExpr::Match { input, arms } => {
                self.eval_default_match(scope, input, arms, want).await
            }
            HirExpr::Block(block) => self.eval_default_block(scope, block, want).await,
            HirExpr::Path(_) | HirExpr::Specialized(_) => {
                self.eval_default_path(owner, body, expr_id, want).await
            }
            HirExpr::DotMember { name, .. } => self.eval_default_member(body, name, want),
            HirExpr::Field {
                base: recv_expr,
                field,
                optional: is_opt,
                ..
            } => {
                self.eval_default_field(scope, recv_expr, field, is_opt)
                    .await
            }
            HirExpr::FmtString(args) => self.eval_default_format(scope, args).await,
            HirExpr::Unary { op, expr: inner } => {
                self.eval_default_unary(scope, op, inner, want).await
            }
            HirExpr::Binary { op, lhs, rhs } => {
                self.eval_default_binary(scope, op, lhs, rhs, want).await
            }
            HirExpr::List(args) => self.eval_default_list(scope, args, want).await,
            HirExpr::Tuple(args) => self.eval_default_tuple(scope, args, want).await,
            HirExpr::Record(args) => self.eval_default_record(scope, args, want).await,
            HirExpr::TokenRef(segs, ns) => self.eval_default_token(owner, body, segs, ns),
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                self.eval_default_ternary(scope, cond, then_expr, else_expr, want)
                    .await
            }
            HirExpr::Call { callee, args } => {
                self.eval_default_call(scope, expr_id, callee, args, want)
                    .await
            }
            _ => self.eval_default_constant(owner, body, expr_id, want),
        }
    }

    async fn eval_default_ident(
        &mut self,
        scope: &DefaultScope<'d>,
        sym: Symbol,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let name = body.text(sym)?;
        for scope in self.eval_locals.iter().rev() {
            if let Some(val) = scope.get(name) {
                return Some(val.clone());
            }
        }
        if let Some(&(slot, ty)) = params.get(name) {
            return Some(Expr::new(
                ty,
                ExprKind::Load {
                    opcode: OP_LOAD_PARAM,
                    a: slot,
                    b: 0,
                },
            ));
        }
        let resolved = self.inputs.scopes.get(&owner.file)?.resolve(name)?;
        self.eval_resolved_symbol(&resolved, want).await
    }

    async fn eval_default_match(
        &mut self,
        scope: &DefaultScope<'d>,
        input: ExprId,
        arms: Block,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let value = self
            .eval_default_expr(owner, body, input, None, params)
            .await?;
        let mut choices = Vec::new();
        for &s in body.block(arms)? {
            let HirStmt::ValueArm(arm) = s else {
                return None;
            };
            let [HirStmt::Pattern(p), HirStmt::Expr(e)] = *body.block(arm)? else {
                return None;
            };
            self.eval_locals.push(BTreeMap::new());
            let cond = self.eval_default_pattern(body, p, &value);
            let res = if let Some(c) = cond {
                self.eval_default_expr(owner, body, e, want, params)
                    .await
                    .map(|r| (c, r))
            } else {
                None
            };
            self.eval_locals.pop();
            choices.push(res?);
        }
        let (_, mut result) = choices.pop()?;
        for (cond, yes) in choices.into_iter().rev() {
            let ty = result.ty;
            result = Expr::new(
                ty,
                ExprKind::Branch {
                    condition: cond,
                    yes,
                    no: result,
                },
            );
        }
        Some(result)
    }

    async fn eval_default_block(
        &mut self,
        scope: &DefaultScope<'d>,
        block: Block,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        self.eval_locals.push(BTreeMap::new());
        let mut last = None;
        for &stmt in body.block(block)? {
            match stmt {
                HirStmt::Declare(Declaration::Let, fblock) => {
                    let fstmts = body.block(fblock)?;
                    let binder = fstmts.iter().find_map(|s| match *s {
                        HirStmt::Pattern(p) => match body.patterns().get(p)? {
                            crate::hir::HirPattern::Bind(k) => body.text(*k),
                            _ => None,
                        },
                        HirStmt::Binder(k) => body.text(k),
                        _ => None,
                    })?;
                    let init = fstmts.iter().find_map(|s| match *s {
                        HirStmt::Expr(e) => Some(e),
                        _ => None,
                    })?;
                    let Some(val) = self
                        .eval_default_expr(owner, body, init, None, params)
                        .await
                    else {
                        self.eval_locals.pop();
                        return None;
                    };
                    if let Some(top) = self.eval_locals.last_mut() {
                        top.insert(binder.to_owned(), val);
                    }
                }
                HirStmt::Expr(e) => {
                    last = self.eval_default_expr(owner, body, e, want, params).await;
                }
                _ => {}
            }
        }
        self.eval_locals.pop();
        last
    }

    async fn eval_default_path(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        expr_id: ExprId,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let path = sema::body_path_string(body, expr_id)?;
        if let Some((head, variant)) = path.rsplit_once("::")
            && let Some(sym) = self.inputs.scopes.get(&owner.file)?.resolve(head)
            && sym.kind == ItemKind::Enum
        {
            let ty = want.map(base)?;
            let (idx, payload_ty) = self.types.variant(ty, variant)?;
            if payload_ty.is_none() {
                return Some(Expr::new(
                    ty,
                    ExprKind::Enum {
                        variant: idx,
                        payload: None,
                    },
                ));
            }
        }
        let resolved = self.inputs.scopes.get(&owner.file)?.resolve(&path)?;
        self.eval_resolved_symbol(&resolved, want).await
    }
}

impl<'a> Builder<'a> {
    fn eval_default_member(
        &mut self,
        body: &BodyHir,
        name: Symbol,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let member = body.text(name)?;
        let target_ty = want.map(base)?;
        if let Some((idx, payload)) = self.types.variant(target_ty, member)
            && payload.is_none()
        {
            return Some(Expr::new(
                target_ty,
                ExprKind::Enum {
                    variant: idx,
                    payload: None,
                },
            ));
        }
        if target_ty == TY_COLOR_ID && member == "transparent" {
            return Some(Expr::new(
                TY_COLOR_ID,
                ExprKind::Constant(Constant::Color([0, 0, 0, 0])),
            ));
        }
        if target_ty == TY_SIZE_SPEC_ID {
            let raw = match member {
                "auto" => 0,
                "fill" => length_bits(2, 1.0),
                "fit" => length_bits(1, 0.0),
                "split_lead" => length_bits(7, 0.0),
                "unbounded" => length_bits(8, 0.0),
                _ => return None,
            };
            return Some(Expr::new(
                TY_SIZE_SPEC_ID,
                ExprKind::Constant(Constant::Bits(raw)),
            ));
        }
        if target_ty == TY_TRACK_SIZE_ID && member == "fit" {
            return Some(Expr::new(
                TY_TRACK_SIZE_ID,
                ExprKind::Constant(Constant::Bits(length_bits(1, 0.0))),
            ));
        }
        None
    }
}

impl<'d, 'a: 'd> DefaultFrame<'_, '_, 'a, 'd> {
    async fn eval_default_field(
        &mut self,
        scope: &DefaultScope<'d>,
        recv_expr: ExprId,
        field: Symbol,
        is_opt: bool,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let recv = self
            .eval_default_expr(owner, body, recv_expr, None, params)
            .await?;
        let field_name = body.text(field)?;
        let recv_base = base(recv.ty);
        let (index, field_ty) = self.types.field(recv_base, field_name)?;
        let out_ty = if is_opt || crate::model::types::optional(recv.ty) {
            field_ty | NULLABLE_TYPE_BIT
        } else {
            field_ty
        };
        Some(Expr::new(
            out_ty,
            ExprKind::Field {
                receiver: recv,
                index,
                optional: is_opt,
            },
        ))
    }

    async fn eval_default_format(
        &mut self,
        scope: &DefaultScope<'d>,
        args: Slice<HirArg>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let mut parts = Vec::new();
        for &arg in args.get(body.args())? {
            parts.push(match arg {
                HirArg::Interpolate(e, p) => {
                    let val = self.eval_default_expr(owner, body, e, None, params).await?;
                    let prec = match p.and_then(|k| body.text(k)) {
                        Some(s) => Some(s.trim_start_matches([':', '.']).parse().ok()?),
                        None => None,
                    };
                    (val, prec)
                }
                HirArg::Text(k) => (
                    Expr::new(
                        TY_STRING_ID,
                        ExprKind::Constant(Constant::String(body.text(k)?.to_owned())),
                    ),
                    None,
                ),
                HirArg::Escape(k) => {
                    let s = match body.text(k)? {
                        "{{" => "{".to_owned(),
                        "}}" => "}".to_owned(),
                        other => fret_syntax::decode_cooked_string_body(other)?,
                    };
                    (
                        Expr::new(TY_STRING_ID, ExprKind::Constant(Constant::String(s))),
                        None,
                    )
                }
                _ => return None,
            });
        }
        Some(Expr::new(TY_STRING_ID, ExprKind::Format(parts)))
    }

    async fn eval_default_unary(
        &mut self,
        scope: &DefaultScope<'d>,
        op: UnaryOp,
        inner: ExprId,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let val = self
            .eval_default_expr(owner, body, inner, want, params)
            .await?;
        let (mode, ty) = match op {
            UnaryOp::Not => (crate::emit::dag::ARITH_NOT, TY_BOOL_ID),
            UnaryOp::Negate => (crate::emit::dag::ARITH_NEG, val.ty),
        };
        Some(Expr::new(
            ty,
            ExprKind::Unary {
                opcode: fret_loader::OP_PURE_ARITH,
                mode,
                value: val,
            },
        ))
    }

    async fn eval_default_binary(
        &mut self,
        scope: &DefaultScope<'d>,
        op: BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        if op == BinaryOp::Coalesce {
            let left = self
                .eval_default_expr(owner, body, lhs, want, params)
                .await?;
            let right = self
                .eval_default_expr(owner, body, rhs, want, params)
                .await?;
            let ty = want.unwrap_or(right.ty);
            return Some(Expr::new(ty, ExprKind::Coalesce { left, right }));
        }
        if op == BinaryOp::And {
            let left = self
                .eval_default_expr(owner, body, lhs, Some(TY_BOOL_ID), params)
                .await?;
            let right = self
                .eval_default_expr(owner, body, rhs, Some(TY_BOOL_ID), params)
                .await?;
            return Some(Expr::new(
                TY_BOOL_ID,
                ExprKind::Branch {
                    condition: left,
                    yes: right,
                    no: Expr::new(TY_BOOL_ID, ExprKind::Constant(Constant::Bits(0))),
                },
            ));
        }
        if op == BinaryOp::Or {
            let left = self
                .eval_default_expr(owner, body, lhs, Some(TY_BOOL_ID), params)
                .await?;
            let right = self
                .eval_default_expr(owner, body, rhs, Some(TY_BOOL_ID), params)
                .await?;
            return Some(Expr::new(
                TY_BOOL_ID,
                ExprKind::Branch {
                    condition: left,
                    yes: Expr::new(TY_BOOL_ID, ExprKind::Constant(Constant::Bits(1))),
                    no: right,
                },
            ));
        }
        let lhs_want = match op {
            BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::Less
            | BinaryOp::LessEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterEqual
            | BinaryOp::Multiply
            | BinaryOp::Divide => None,
            _ => want.filter(|&w| base(w) != TY_SIZE_SPEC_ID),
        };
        let mut left = self
            .eval_default_expr(owner, body, lhs, lhs_want, params)
            .await?;
        let rhs_want = match op {
            BinaryOp::Equal | BinaryOp::NotEqual => {
                (left.ty != TY_NULL_LITERAL).then_some(base(left.ty))
            }
            BinaryOp::Divide | BinaryOp::Multiply => None,
            _ if left.ty == TY_INT_ID => None,
            _ => Some(left.ty),
        };
        let mut right = self
            .eval_default_expr(owner, body, rhs, rhs_want, params)
            .await?;
        if matches!(op, BinaryOp::Multiply | BinaryOp::Divide)
            && (left.ty == TY_LENGTH_ID || right.ty == TY_LENGTH_ID)
        {
            for v in [&mut left, &mut right] {
                if v.ty == TY_RATIO_ID {
                    *v = Expr::new(
                        TY_NUMBER_ID,
                        ExprKind::Unary {
                            opcode: fret_loader::OP_PURE_ARITH,
                            mode: crate::emit::dag::ARITH_NUMBER,
                            value: v.clone(),
                        },
                    );
                }
            }
        }
        if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual)
            && (left.ty == TY_NULL_LITERAL || right.ty == TY_NULL_LITERAL)
        {
            let value = if left.ty == TY_NULL_LITERAL {
                right
            } else {
                left
            };
            let is_eq = op == BinaryOp::Equal;
            return Some(
                if !crate::model::types::optional(value.ty) || value.ty == TY_NULL_LITERAL {
                    Expr::new(
                        TY_BOOL_ID,
                        ExprKind::Constant(Constant::Bits(u64::from(
                            (value.ty == TY_NULL_LITERAL) == is_eq,
                        ))),
                    )
                } else {
                    let check = Expr::new(
                        TY_BOOL_ID,
                        ExprKind::Unary {
                            opcode: fret_loader::OP_IS_NULL,
                            mode: 0,
                            value,
                        },
                    );
                    if is_eq {
                        check
                    } else {
                        Expr::new(
                            TY_BOOL_ID,
                            ExprKind::Unary {
                                opcode: fret_loader::OP_PURE_ARITH,
                                mode: crate::emit::dag::ARITH_NOT,
                                value: check,
                            },
                        )
                    }
                },
            );
        }
        if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual)
            && base(left.ty) == TY_U64_ID
            && right.ty == TY_INT_ID
            && matches!(right.kind, ExprKind::Constant(_))
        {
            right.ty = TY_U64_ID;
        }
        let (opcode, mode, ty) = binary_op_info(op, left.ty)?;
        Some(Expr::new(
            ty,
            ExprKind::Binary {
                opcode,
                mode,
                left,
                right,
            },
        ))
    }

    async fn eval_default_list(
        &mut self,
        scope: &DefaultScope<'d>,
        args: Slice<HirArg>,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let ty = want.map(base)?;
        let elem_ty = self.types.list_elem(ty)?;
        let mut slots = Vec::new();
        for (idx, &arg) in args.get(body.args())?.iter().enumerate() {
            let HirArg::Value(e) = arg else {
                return None;
            };
            let val = self
                .eval_default_expr(owner, body, e, Some(elem_ty), params)
                .await?;
            slots.push((u16::try_from(idx).ok()?, val));
        }
        Some(Expr::new(ty, ExprKind::Composite { slots }))
    }

    async fn eval_default_tuple(
        &mut self,
        scope: &DefaultScope<'d>,
        args: Slice<HirArg>,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let ty = want.map(base)?;
        let nominal = self.types.get(ty)?.clone();
        let mut slots = Vec::new();
        for (idx, &arg) in args.get(body.args())?.iter().enumerate() {
            let HirArg::Value(e) = arg else {
                return None;
            };
            let elem_ty = nominal.members.get(idx).map(|(_, t)| *t);
            let val = self
                .eval_default_expr(owner, body, e, elem_ty, params)
                .await?;
            slots.push((u16::try_from(idx).ok()?, val));
        }
        Some(Expr::new(ty, ExprKind::Composite { slots }))
    }

    async fn eval_default_record(
        &mut self,
        scope: &DefaultScope<'d>,
        args: Slice<HirArg>,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let ty = want.map(base)?;
        let nominal = self.types.get(ty)?.clone();
        let mut provided = BTreeMap::new();
        for &arg in args.get(body.args())? {
            let HirArg::Named(k, e) = arg else {
                return None;
            };
            let field_name = body.text(k)?;
            let (idx, field_ty) = self.types.field(ty, field_name)?;
            let mut val = self
                .eval_default_expr(owner, body, e, Some(field_ty), params)
                .await?;
            if base(field_ty) == TY_NUMBER_ID && matches!(val.ty, TY_INT_ID | TY_RATIO_ID) {
                val = Expr::new(
                    TY_NUMBER_ID,
                    ExprKind::Unary {
                        opcode: fret_loader::OP_PURE_ARITH,
                        mode: crate::emit::dag::ARITH_NUMBER,
                        value: val,
                    },
                );
            }
            provided.insert(idx, val);
        }
        if provided.len() != nominal.members.len() {
            let struct_owner = nominal
                .origin
                .and_then(|o| self.origin_to_owner.get(&o).copied())?;
            let (_, _, struct_body) = self.resolver.universe.body(struct_owner)?;

            for (idx, (field_name, field_ty)) in nominal.members.iter().enumerate() {
                let slot = u16::try_from(idx).ok()?;
                if provided.contains_key(&slot) {
                    continue;
                }
                let default_expr = struct_body
                    .block(struct_body.root().fields)?
                    .iter()
                    .find_map(|s| {
                        let HirStmt::Declare(Declaration::Field, fblock) = *s else {
                            return None;
                        };
                        let fstmts = struct_body.block(fblock)?;
                        let matches_name = fstmts.iter().any(|fs| match *fs {
                            HirStmt::Binder(k) | HirStmt::Label(k) => {
                                struct_body.text(k) == Some(field_name.as_str())
                            }
                            _ => false,
                        });
                        if !matches_name {
                            return None;
                        }
                        fstmts.iter().find_map(|fs| match *fs {
                            HirStmt::Expr(e) => Some(e),
                            _ => None,
                        })
                    })?;
                let mut val = self
                    .eval_default_expr(
                        struct_owner,
                        struct_body,
                        default_expr,
                        Some(*field_ty),
                        &NO_PARAMS,
                    )
                    .await?;
                if base(*field_ty) == TY_NUMBER_ID && matches!(val.ty, TY_INT_ID | TY_RATIO_ID) {
                    val = Expr::new(
                        TY_NUMBER_ID,
                        ExprKind::Unary {
                            opcode: fret_loader::OP_PURE_ARITH,
                            mode: crate::emit::dag::ARITH_NUMBER,
                            value: val,
                        },
                    );
                }
                provided.insert(slot, val);
            }
        }
        if provided.len() != nominal.members.len() {
            return None;
        }
        Some(Expr::new(
            ty,
            ExprKind::Composite {
                slots: provided.into_iter().collect(),
            },
        ))
    }
}

impl<'a> Builder<'a> {
    fn eval_default_token(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        segs: Slice<Symbol>,
        ns: u16,
    ) -> Option<Expr> {
        let names = segs.get(body.names())?;
        let head_len = usize::from(ns) + 1;
        let head = names
            .iter()
            .take(head_len)
            .map(|&s| body.text(s))
            .collect::<Option<Vec<_>>>()?
            .join("::");
        let mut key = String::new();
        for &seg in names.iter().skip(head_len) {
            key.push_str(&sema::token_key_segment(body.text(seg)?));
        }
        if matches!(head.as_str(), "view" | "env") {
            let root = if head == "view" {
                fret_loader::schema::QueryRoot::View
            } else {
                fret_loader::schema::QueryRoot::Env
            };
            return crate::model::tokens::builtin_token(root, &key);
        }
        let sym = self.inputs.scopes.get(&owner.file)?.resolve(&head)?;
        if sym.kind != ItemKind::Tokens {
            return None;
        }
        let schema = self
            .inputs
            .tables
            .get(&sym.owner.file)?
            .tokens
            .get(&sym.owner)?;
        let slot = schema.slots.get(&key)?;
        let empty_sema = BTreeMap::new();
        let empty_tys = BTreeMap::new();
        let (slot_ty, _) =
            self.resolve_label_ty(sym.owner.file, &slot.ty_label, &empty_sema, &empty_tys, 0)?;
        let idx = u16::try_from(self.symbolic_tokens.len()).ok()?;
        self.symbolic_tokens
            .push((sym.owner, schema.name.clone(), key));
        Some(Expr::new(
            slot_ty,
            ExprKind::Load {
                opcode: OP_LOAD_TOKEN,
                a: 2,
                b: idx,
            },
        ))
    }
}

impl<'d, 'a: 'd> DefaultFrame<'_, '_, 'a, 'd> {
    async fn eval_default_ternary(
        &mut self,
        scope: &DefaultScope<'d>,
        cond: ExprId,
        then_expr: ExprId,
        else_expr: ExprId,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let c = self
            .eval_default_expr(owner, body, cond, Some(TY_BOOL_ID), params)
            .await?;
        let y = self
            .eval_default_expr(owner, body, then_expr, want, params)
            .await?;
        let n = self
            .eval_default_expr(owner, body, else_expr, want.or(Some(y.ty)), params)
            .await?;
        Some(Expr::new(
            want.unwrap_or(y.ty),
            ExprKind::Branch {
                condition: c,
                yes: y,
                no: n,
            },
        ))
    }

    async fn eval_default_call(
        &mut self,
        scope: &DefaultScope<'d>,
        expr_id: ExprId,
        callee: ExprId,
        args: Slice<HirArg>,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let DefaultScope {
            owner,
            body,
            params,
        } = *scope;
        let name = sema::body_path_string(body, callee)?;
        let arg_slice = args.get(body.args())?;
        if name == "t" {
            let first = arg_slice.first().and_then(|arg| match *arg {
                HirArg::Value(e) | HirArg::Named(_, e) => self
                    .resolver
                    .eval_const_expr(owner, body, e, &BTreeMap::new(), None)
                    .and_then(V::into_string),
                _ => None,
            })?;
            let mut i18n_args = None;
            let mut i18n_inline = None;
            for &arg in arg_slice.iter().skip(1) {
                if let HirArg::Named(k, e) = arg {
                    let arg_name = body.text(k)?;
                    let rec = self.eval_inline_record(owner, body, e, params).await?;
                    if arg_name == "args" {
                        i18n_args = Some(rec);
                    } else if arg_name == "inline" {
                        i18n_inline = Some(rec);
                    }
                }
            }
            if i18n_inline.is_some() && i18n_args.is_none() {
                let empty_tuple_ty = self.types.tuple([]).ok()?;
                i18n_args = Some(Expr::new(
                    empty_tuple_ty,
                    ExprKind::Composite { slots: Vec::new() },
                ));
            }
            let call_args: Vec<Expr> = i18n_args.into_iter().chain(i18n_inline).collect();
            let idx = u16::try_from(self.symbolic_i18n.len()).ok()?;
            self.symbolic_i18n.push(first);
            return Some(Expr::new(
                want.map(base).unwrap_or(TY_STRING_ID),
                ExprKind::Apply {
                    opcode: OP_LOAD_I18N,
                    mode: idx,
                    args: call_args,
                },
            ));
        }
        if let Some((arity, mut opcode, mode)) = builtin_apply_info(&name)
            && arg_slice.len() == arity
        {
            let want_base = want.map(base);
            let mut evaluated = Vec::with_capacity(arity);
            for (idx, &arg) in arg_slice.iter().enumerate() {
                let (HirArg::Value(e) | HirArg::Named(_, e)) = arg else {
                    return None;
                };
                let hint = match name.as_str() {
                    "len" => None,
                    "fit_content" => Some(TY_LENGTH_ID),
                    "repeat" if idx == 0 => Some(TY_INT_ID),
                    "minmax" | "repeat" | "auto_fill" | "auto_fit" => Some(TY_TRACK_SIZE_ID),
                    "clamp" if matches!(want_base, Some(TY_LENGTH_ID | TY_SIZE_SPEC_ID)) => {
                        if matches!(body.exprs().get(e), Some(HirExpr::Ternary { .. })) {
                            Some(TY_LENGTH_ID)
                        } else {
                            Some(TY_SIZE_SPEC_ID)
                        }
                    }
                    "pct" | "ratio" | "fr" | "flex_fit" | "srgba" | "linear_rgba" => {
                        Some(TY_NUMBER_ID)
                    }
                    "oklch" if idx < 2 => Some(TY_NUMBER_ID),
                    "mix_color" | "with_alpha" => Some(if idx + 1 == arity {
                        TY_NUMBER_ID
                    } else {
                        TY_COLOR_ID
                    }),
                    _ => want_base.filter(|&w| w != TY_SIZE_SPEC_ID),
                };
                let mut val = self.eval_default_expr(owner, body, e, hint, params).await?;
                if hint == Some(TY_NUMBER_ID) && matches!(val.ty, TY_INT_ID | TY_RATIO_ID) {
                    val = Expr::new(
                        TY_NUMBER_ID,
                        ExprKind::Unary {
                            opcode: fret_loader::OP_PURE_ARITH,
                            mode: crate::emit::dag::ARITH_NUMBER,
                            value: val,
                        },
                    );
                }
                evaluated.push(val);
            }
            let ty = match name.as_str() {
                "clamp"
                    if want_base == Some(TY_SIZE_SPEC_ID)
                        || evaluated.iter().any(|v| v.ty == TY_SIZE_SPEC_ID) =>
                {
                    opcode = fret_loader::OP_CONSTRUCT_SIZE;
                    evaluated = evaluated.into_iter().map(as_size_expr).collect();
                    TY_SIZE_SPEC_ID
                }
                "len" => TY_INT_ID,
                "fit_content" | "minmax" | "repeat" | "auto_fill" | "auto_fit" => TY_TRACK_SIZE_ID,
                "pct" => TY_LENGTH_ID,
                "ratio" => TY_RATIO_ID,
                "fr" if want_base == Some(TY_TRACK_SIZE_ID) => TY_TRACK_SIZE_ID,
                "fr" | "flex_fit" => TY_SIZE_SPEC_ID,
                "srgba" | "linear_rgba" | "oklch" | "with_alpha" | "mix_color" => TY_COLOR_ID,
                "sin" | "cos" | "inverse_lerp" => TY_NUMBER_ID,
                "atan2" => TY_ANGLE_ID,
                _ => want_base
                    .filter(|&w| w != TY_SIZE_SPEC_ID)
                    .or_else(|| evaluated.first().map(|e| e.ty))?,
            };
            return Some(Expr::new(
                ty,
                ExprKind::Apply {
                    opcode,
                    mode,
                    args: evaluated,
                },
            ));
        }
        if let Some(sym) = self.inputs.scopes.get(&owner.file)?.resolve(&name)
            && sym.kind == ItemKind::Fn
        {
            return self
                .eval_default_fn_call(sym.owner, owner, body, arg_slice, want, params)
                .await;
        }
        if let Some((kind, ty)) = match name.as_str() {
            "icon" => Some((1u8, TY_ASSET_ICON_ID)),
            "image" => Some((2u8, TY_ASSET_IMAGE_ID)),
            "cue" => Some((3u8, TY_ASSET_CUE_ID)),
            "font" => Some((4u8, TY_ASSET_FONT_ID)),
            "cursor" => Some((5u8, TY_ASSET_CURSOR_ID)),
            _ => None,
        } {
            let raw = arg_slice.first().and_then(|arg| match *arg {
                HirArg::Value(e) | HirArg::Named(_, e) => self
                    .resolver
                    .eval_const_expr(owner, body, e, &BTreeMap::new(), None)
                    .and_then(V::into_string),
                _ => None,
            })?;
            let pkg = self.inputs.scopes.get(&owner.file)?.package;
            let spec = self.inputs.specs.get(&pkg)?;
            let pkg_idx = *self.pkg_index.get(&pkg)?;
            let normalized = raw.trim_start_matches("./");
            let resolved = if spec.resources.contains_key(normalized) {
                normalized.to_owned()
            } else if let Some(found) = spec.resources.keys().find(|path| {
                let stripped = path.strip_prefix("assets/").unwrap_or(path);
                stripped == normalized
                    || stripped
                        .rsplit_once('.')
                        .is_some_and(|(stem, ext)| stem == normalized && !ext.contains('/'))
            }) {
                found.clone()
            } else {
                normalized.to_owned()
            };
            return Some(Expr::new(
                ty,
                ExprKind::Constant(Constant::Asset {
                    id: 0,
                    origin: std::sync::Arc::new(crate::emit::dag::AssetOrigin {
                        package: pkg_idx,
                        kind,
                        path: resolved,
                    }),
                }),
            ));
        }
        self.eval_default_constant(owner, body, expr_id, want)
    }
}

impl<'a> Builder<'a> {
    fn eval_default_constant(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        expr_id: ExprId,
        want: Option<Ty>,
    ) -> Option<Expr> {
        let val = self
            .resolver
            .eval_const_expr(owner, body, expr_id, &BTreeMap::new(), None)?;
        self.const_to_expr(val, want)
    }

    fn eval_default_pattern(
        &mut self,
        body: &BodyHir,
        p: Handle<crate::hir::HirPattern>,
        value: &Expr,
    ) -> Option<Expr> {
        crate::hir::worklist::run(self, (p, None::<Expr>), async |mut frame, (p, subject)| {
            let value = subject.as_ref().unwrap_or(value);
            use crate::hir::HirPattern;
            if crate::model::types::optional(value.ty)
                && matches!(
                    body.patterns().get(p),
                    Some(HirPattern::Literal(Literal::Int(_) | Literal::Str(_), _))
                )
            {
                let present = Expr::new(
                    base(value.ty),
                    ExprKind::Unary {
                        opcode: fret_loader::OP_UNWRAP_OPT,
                        mode: 0,
                        value: value.clone(),
                    },
                );
                let test = frame.child((p, Some(present))).await?;
                return Some(Expr::new(
                    TY_BOOL_ID,
                    ExprKind::Branch {
                        condition: Expr::new(
                            TY_BOOL_ID,
                            ExprKind::Unary {
                                opcode: fret_loader::OP_IS_NULL,
                                mode: 0,
                                value: value.clone(),
                            },
                        ),
                        yes: Expr::new(TY_BOOL_ID, ExprKind::Constant(Constant::Bits(0))),
                        no: test,
                    },
                ));
            }
            let rhs = match *body.patterns().get(p)? {
                HirPattern::Alternative(block) => {
                    let mut condition: Option<Expr> = None;
                    for &s in body.block(block)? {
                        let HirStmt::Pattern(case) = s else {
                            return None;
                        };
                        let test = frame.child((case, subject.clone())).await?;
                        condition = Some(if let Some(prior) = condition {
                            Expr::new(
                                TY_BOOL_ID,
                                ExprKind::Branch {
                                    condition: prior,
                                    yes: Expr::new(
                                        TY_BOOL_ID,
                                        ExprKind::Constant(Constant::Bits(1)),
                                    ),
                                    no: test,
                                },
                            )
                        } else {
                            test
                        });
                    }
                    return condition;
                }
                HirPattern::Bind(k) => {
                    let name = body.text(k)?;
                    if name != "_"
                        && let Some(top) = frame.eval_locals.last_mut()
                    {
                        top.insert(name.to_owned(), value.clone());
                    }
                    return Some(Expr::new(TY_BOOL_ID, ExprKind::Constant(Constant::Bits(1))));
                }
                HirPattern::Literal(Literal::Bool(v), _) => {
                    Expr::new(TY_BOOL_ID, ExprKind::Constant(Constant::Bits(u64::from(v))))
                }
                HirPattern::Literal(Literal::Null, _) => {
                    return Some(Expr::new(
                        TY_BOOL_ID,
                        ExprKind::Unary {
                            opcode: fret_loader::OP_IS_NULL,
                            mode: 0,
                            value: value.clone(),
                        },
                    ));
                }
                HirPattern::Literal(Literal::Int(k), negative) => {
                    let n = body.text(k)?.replace('_', "").parse::<i64>().ok()?;
                    let n = if negative { -n } else { n };
                    Expr::new(base(value.ty), ExprKind::Constant(Constant::Bits(n as u64)))
                }
                HirPattern::Literal(Literal::Str(k) | Literal::RawStr(k), _) => Expr::new(
                    TY_STRING_ID,
                    ExprKind::Constant(Constant::String(sema::decode_literal_string(
                        body.text(k)?,
                    )?)),
                ),
                HirPattern::Variant(e, args, _) => {
                    let name = sema::dot_member_name(body, e)
                        .map(str::to_owned)
                        .or_else(|| sema::body_path_string(body, e))?;
                    let vname = name.rsplit("::").next()?;
                    let (mode, payload) = frame.types.variant(base(value.ty), vname)?;
                    let receiver = if crate::model::types::optional(value.ty) {
                        Expr::new(
                            base(value.ty),
                            ExprKind::Unary {
                                opcode: fret_loader::OP_UNWRAP_OPT,
                                mode: 0,
                                value: value.clone(),
                            },
                        )
                    } else {
                        value.clone()
                    };
                    let mut test = Expr::new(
                        TY_BOOL_ID,
                        ExprKind::Unary {
                            opcode: fret_loader::OP_IS_VARIANT,
                            mode,
                            value: receiver,
                        },
                    );
                    if let Some(ty) = payload {
                        let extracted = Expr::new(
                            ty,
                            ExprKind::VariantPayload {
                                value: value.clone(),
                                variant: mode,
                                index: 0,
                            },
                        );
                        if let Some(arg_stmts) = body.block(args) {
                            for &s in arg_stmts {
                                if let HirStmt::Pattern(inner_p) = s {
                                    let inner_cond =
                                        frame.child((inner_p, Some(extracted.clone()))).await?;
                                    test = Expr::new(
                                        TY_BOOL_ID,
                                        ExprKind::Branch {
                                            condition: test,
                                            yes: inner_cond,
                                            no: Expr::new(
                                                TY_BOOL_ID,
                                                ExprKind::Constant(Constant::Bits(0)),
                                            ),
                                        },
                                    );
                                }
                            }
                        }
                    }
                    if crate::model::types::optional(value.ty) {
                        return Some(Expr::new(
                            TY_BOOL_ID,
                            ExprKind::Branch {
                                condition: Expr::new(
                                    TY_BOOL_ID,
                                    ExprKind::Unary {
                                        opcode: fret_loader::OP_IS_NULL,
                                        mode: 0,
                                        value: value.clone(),
                                    },
                                ),
                                yes: Expr::new(TY_BOOL_ID, ExprKind::Constant(Constant::Bits(0))),
                                no: test,
                            },
                        ));
                    }
                    return Some(test);
                }
                _ => return None,
            };
            Some(Expr::new(
                TY_BOOL_ID,
                ExprKind::Binary {
                    opcode: fret_loader::OP_EQ_NE_CMP,
                    mode: 0,
                    left: value.clone(),
                    right: rhs,
                },
            ))
        })
    }
}

impl<'d, 'a: 'd> DefaultFrame<'_, '_, 'a, 'd> {
    async fn eval_default_fn_call(
        &mut self,
        fn_owner: OwnerId,
        caller_owner: OwnerId,
        caller_body: &'d BodyHir,
        args: &[HirArg],
        want: Option<Ty>,
        caller_params: &'d BTreeMap<String, (u16, Ty)>,
    ) -> Option<Expr> {
        if self.active_fns.len() >= 16 || !self.active_fns.insert(fn_owner) {
            return None;
        }
        let result = async {
            let (_, _, fn_body) = self.resolver.universe.body(fn_owner)?;
            let fn_params = sema::resolve::extract_fn_params(fn_body);
            let empty_sema = BTreeMap::new();
            let empty_tys = BTreeMap::new();
            let mut fn_locals = BTreeMap::new();
            for (idx, arg) in args.iter().enumerate() {
                let (param, e) = match *arg {
                    HirArg::Value(e) => (fn_params.get(idx), e),
                    HirArg::Named(k, e) => (
                        fn_params
                            .iter()
                            .find(|p| fn_body.text(p.name) == caller_body.text(k)),
                        e,
                    ),
                    _ => return None,
                };
                let p = param?;
                let hint = p.ty.and_then(|t| {
                    self.resolve_hir_ty(fn_owner, fn_body, t, &empty_sema, &empty_tys)
                        .map(|(ty, _)| ty)
                });
                let val = self
                    .eval_default_expr(caller_owner, caller_body, e, hint, caller_params)
                    .await?;
                fn_locals.insert(fn_body.text(p.name)?.to_owned(), val);
            }
            let stmts = fn_body.block(fn_body.root().fields)?;
            let ret_ty = stmts.iter().find_map(|s| match *s {
                HirStmt::Type(t) => self
                    .resolve_hir_ty(fn_owner, fn_body, t, &empty_sema, &empty_tys)
                    .map(|(ty, _)| ty),
                _ => None,
            });
            let body_expr = stmts.iter().find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            })?;
            let provided_key = (fn_owner, ret_ty.or(want), fn_locals.clone());
            if let Some(value) = self.completed.get(&provided_key) {
                return Some(value.clone());
            }
            let saved_locals = std::mem::replace(&mut self.eval_locals, vec![fn_locals]);
            let evaluated = async {
                for p in &fn_params {
                    let pname = fn_body.text(p.name)?;
                    let missing = self
                        .eval_locals
                        .last()
                        .is_some_and(|m| !m.contains_key(pname));
                    if missing {
                        let def_e = p.default?;
                        let hint = p.ty.and_then(|t| {
                            self.resolve_hir_ty(fn_owner, fn_body, t, &empty_sema, &empty_tys)
                                .map(|(ty, _)| ty)
                        });
                        let val = self
                            .eval_default_expr(fn_owner, fn_body, def_e, hint, &NO_PARAMS)
                            .await?;
                        if let Some(top) = self.eval_locals.last_mut() {
                            top.insert(pname.to_owned(), val);
                        }
                    }
                }
                let full_key = (fn_owner, ret_ty.or(want), self.eval_locals.last()?.clone());
                if let Some(value) = self.completed.get(&full_key).cloned() {
                    if full_key != provided_key {
                        self.completed.insert(provided_key, value.clone());
                    }
                    return Some(value);
                }
                let result = self
                    .eval_default_expr(fn_owner, fn_body, body_expr, full_key.1, &NO_PARAMS)
                    .await?;
                if full_key != provided_key {
                    self.completed.insert(provided_key, result.clone());
                }
                self.completed.insert(full_key, result.clone());
                Some(result)
            }
            .await;
            self.eval_locals = saved_locals;
            evaluated
        }
        .await;
        self.active_fns.remove(&fn_owner);
        result
    }

    async fn eval_inline_record(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        expr_id: ExprId,
        params: &'d BTreeMap<String, (u16, Ty)>,
    ) -> Option<Expr> {
        let expr_id = sema::unwrap_group(body, expr_id);
        let HirExpr::Record(args) = body.exprs().get(expr_id)? else {
            return None;
        };
        let mut fields = Vec::new();
        for &arg in args.get(body.args())? {
            let HirArg::Named(k, e) = arg else {
                return None;
            };
            let name = body.text(k)?.to_owned();
            let val = self.eval_default_expr(owner, body, e, None, params).await?;
            fields.push((name, val));
        }
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        let members: Vec<(String, Ty)> = fields.iter().map(|(n, v)| (n.clone(), v.ty)).collect();
        let ty = self
            .types
            .anonymous(NominalTypeKind::Struct, members)
            .ok()?;
        let slots = fields
            .into_iter()
            .enumerate()
            .map(|(i, (_, v))| Some((u16::try_from(i).ok()?, v)))
            .collect::<Option<Vec<_>>>()?;
        Some(Expr::new(ty, ExprKind::Composite { slots }))
    }

    async fn eval_resolved_symbol(
        &mut self,
        sym: &ResolvedSymbol,
        want: Option<Ty>,
    ) -> Option<Expr> {
        match sym.kind {
            ItemKind::Const | ItemKind::PureAlias => {
                if self.active_fns.len() < 16 && self.active_fns.insert(sym.owner) {
                    let evaluated = async {
                        let (_, _, cbody) = self.resolver.universe.body(sym.owner)?;
                        let fields = cbody.block(cbody.root().fields)?;
                        let empty_sema = BTreeMap::new();
                        let empty_tys = BTreeMap::new();
                        let decl_ty = fields.iter().find_map(|s| match *s {
                            HirStmt::Type(t) => self
                                .resolve_hir_ty(sym.owner, cbody, t, &empty_sema, &empty_tys)
                                .map(|(ty, _)| ty),
                            _ => None,
                        });
                        let key = (sym.owner, decl_ty.or(want), BTreeMap::new());
                        if let Some(expr) = self.completed.get(&key) {
                            return Some(expr.clone());
                        }
                        let init_expr = fields.iter().find_map(|s| match *s {
                            HirStmt::Expr(e) => Some(e),
                            _ => None,
                        })?;

                        let saved_locals = std::mem::take(&mut self.eval_locals);
                        let res = self
                            .eval_default_expr(
                                sym.owner,
                                cbody,
                                init_expr,
                                decl_ty.or(want),
                                &NO_PARAMS,
                            )
                            .await;
                        self.eval_locals = saved_locals;
                        let expr = res?;
                        self.completed.insert(key, expr.clone());
                        Some(expr)
                    }
                    .await;
                    self.active_fns.remove(&sym.owner);
                    if let Some(expr) = evaluated {
                        return Some(expr);
                    }
                }
                let val = self
                    .inputs
                    .tables
                    .get(&sym.owner.file)?
                    .consts
                    .get(&sym.owner)?
                    .value
                    .clone()?;
                self.const_to_expr(val, want)
            }
            ItemKind::Extern | ItemKind::State | ItemKind::Computed | ItemKind::Context => {
                let opcode = match sym.kind {
                    ItemKind::Extern => OP_LOAD_EXTERN,
                    ItemKind::Context => OP_LOAD_CONTEXT,
                    _ => OP_LOAD_STATE,
                };
                let idx = u16::try_from(self.symbolic_globals.len()).ok()?;
                let decl_name = sym.bus_member.clone().unwrap_or_else(|| sym.name.clone());
                self.symbolic_globals.push((sym.owner, decl_name));
                Some(Expr::new(
                    want.map(base).unwrap_or(TY_INT_ID),
                    ExprKind::Load {
                        opcode,
                        a: idx,
                        b: 0,
                    },
                ))
            }
            _ => None,
        }
    }
}

impl<'a> Builder<'a> {
    fn eval_literal(&self, body: &BodyHir, lit: Literal, want: Option<Ty>) -> Option<Expr> {
        let want_base = want.map(base);
        match lit {
            Literal::Bool(b) => Some(Expr::new(
                TY_BOOL_ID,
                ExprKind::Constant(Constant::Bits(u64::from(b))),
            )),
            Literal::Null => Some(Expr::new(
                TY_NULL_LITERAL,
                ExprKind::Constant(Constant::Bits(0)),
            )),
            Literal::Int(k) => {
                let raw = body.text(k)?.replace('_', "");
                if want_base == Some(TY_U64_ID) {
                    let n = raw.parse::<u64>().ok()?;
                    Some(Expr::new(TY_U64_ID, ExprKind::Constant(Constant::Bits(n))))
                } else if want_base == Some(TY_NUMBER_ID) {
                    let n = raw.parse::<f64>().ok()?;
                    Some(Expr::new(
                        TY_NUMBER_ID,
                        ExprKind::Constant(Constant::Bits(n.to_bits())),
                    ))
                } else if want_base == Some(TY_RATIO_SCALE_ID) {
                    let n = raw.parse::<f64>().ok()?;
                    Some(Expr::new(
                        TY_RATIO_SCALE_ID,
                        ExprKind::Constant(Constant::Bits(n.to_bits())),
                    ))
                } else {
                    let n = raw.parse::<i64>().ok()?;
                    Some(Expr::new(
                        TY_INT_ID,
                        ExprKind::Constant(Constant::Bits(n as u64)),
                    ))
                }
            }
            Literal::Float(k) => {
                let raw = body.text(k)?.replace('_', "");
                let n = raw.parse::<f64>().ok()?;
                let ty = match want_base {
                    Some(TY_RATIO_ID) => TY_RATIO_ID,
                    Some(TY_RATIO_SCALE_ID) => TY_RATIO_SCALE_ID,
                    _ => TY_NUMBER_ID,
                };
                Some(Expr::new(
                    ty,
                    ExprKind::Constant(Constant::Bits(n.to_bits())),
                ))
            }
            Literal::Str(k) | Literal::RawStr(k) => {
                let decoded = sema::decode_literal_string(body.text(k)?)?;
                Some(Expr::new(
                    TY_STRING_ID,
                    ExprKind::Constant(Constant::String(decoded)),
                ))
            }
            Literal::Color(k) => {
                let rgba = sema::parse_color_literal(body.text(k)?)?;
                Some(Expr::new(
                    TY_COLOR_ID,
                    ExprKind::Constant(Constant::Color(rgba)),
                ))
            }
            Literal::U64(k) => {
                let raw = body.text(k)?.trim_end_matches("u64").replace('_', "");
                let n = raw.parse::<u64>().ok()?;
                Some(Expr::new(TY_U64_ID, ExprKind::Constant(Constant::Bits(n))))
            }
            Literal::Length(k) => {
                let (num, unit) = sema::split_numeric(body.text(k)?)?;
                match unit {
                    "ms" | "s" => {
                        let v = num.replace('_', "").parse::<f64>().ok()?;
                        let ms = if unit == "s" { v * 1000.0 } else { v };
                        Some(Expr::new(
                            TY_DURATION_ID,
                            ExprKind::Constant(Constant::Bits(ms.to_bits())),
                        ))
                    }
                    "rad" | "deg" | "turn" => {
                        let v = num.replace('_', "").parse::<f64>().ok()?;
                        let rad = match unit {
                            "rad" => v,
                            "deg" => v.to_radians(),
                            _ => v * std::f64::consts::TAU,
                        };
                        Some(Expr::new(
                            TY_ANGLE_ID,
                            ExprKind::Constant(Constant::Bits(rad.to_bits())),
                        ))
                    }
                    _ => {
                        let v = num.replace('_', "").parse::<f32>().ok()?;
                        let tag = match unit {
                            "dp" => fret_loader::LEN_TAG_DP,
                            "px" => fret_loader::LEN_TAG_PX,
                            "rem" => fret_loader::LEN_TAG_REM,
                            "%" => crate::model::expr::LENGTH_PERCENT,
                            "fr" => 2,
                            "vw" => fret_loader::LEN_TAG_VW,
                            "vh" => fret_loader::LEN_TAG_VH,
                            "vmin" => fret_loader::LEN_TAG_VMIN,
                            "vmax" => fret_loader::LEN_TAG_VMAX,
                            _ => return None,
                        };
                        let ty = if unit == "fr" || want_base == Some(TY_SIZE_SPEC_ID) {
                            TY_SIZE_SPEC_ID
                        } else {
                            TY_LENGTH_ID
                        };
                        Some(Expr::new(
                            ty,
                            ExprKind::Constant(Constant::Bits(length_bits(tag, v))),
                        ))
                    }
                }
            }
        }
    }

    fn const_to_expr(&self, val: V, want: Option<Ty>) -> Option<Expr> {
        let want_base = want.map(base);
        match val {
            V::Bool(b) => Some(Expr::new(
                TY_BOOL_ID,
                ExprKind::Constant(Constant::Bits(u64::from(b))),
            )),
            V::Int(n) => Some(Expr::new(
                if want_base == Some(TY_NUMBER_ID) {
                    TY_NUMBER_ID
                } else {
                    TY_INT_ID
                },
                ExprKind::Constant(Constant::Bits(if want_base == Some(TY_NUMBER_ID) {
                    (n as f64).to_bits()
                } else {
                    n as u64
                })),
            )),
            V::U64(n) => Some(Expr::new(TY_U64_ID, ExprKind::Constant(Constant::Bits(n)))),
            V::FloatBits(bits) => {
                let ty = match want_base {
                    Some(
                        t @ (TY_NUMBER_ID | TY_RATIO_ID | TY_RATIO_SCALE_ID | TY_ANGLE_ID
                        | TY_DURATION_ID),
                    ) => t,
                    _ => TY_NUMBER_ID,
                };
                Some(Expr::new(ty, ExprKind::Constant(Constant::Bits(bits))))
            }
            V::Length {
                unit_tag,
                value_bits,
            } => Some(Expr::new(
                if want_base == Some(TY_SIZE_SPEC_ID) {
                    TY_SIZE_SPEC_ID
                } else {
                    TY_LENGTH_ID
                },
                ExprKind::Constant(Constant::Bits(length_bits(
                    unit_tag,
                    f32::from_bits(value_bits),
                ))),
            )),
            V::Color(rgba) => Some(Expr::new(
                TY_COLOR_ID,
                ExprKind::Constant(Constant::Color(rgba)),
            )),
            V::String(_) => Some(Expr::new(
                TY_STRING_ID,
                ExprKind::Constant(Constant::String(val.into_string()?)),
            )),
            V::Null => Some(Expr::new(
                TY_NULL_LITERAL,
                ExprKind::Constant(Constant::Bits(0)),
            )),
            V::Enum { ref name, .. } => {
                let ty = want_base?;
                let (idx, payload) = self.types.variant(ty, name)?;
                if payload.is_none() {
                    Some(Expr::new(
                        ty,
                        ExprKind::Enum {
                            variant: idx,
                            payload: None,
                        },
                    ))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn expression_digest(
        &self,
        value: &Expr,
        _owner: OwnerId,
        params: &BTreeMap<String, (u16, Ty)>,
    ) -> Option<CheckedDigest> {
        let mut digests = HashMap::new();
        let mut children = Vec::new();
        let mut nominals = Vec::new();
        let mut nominal_indices = HashMap::new();
        let mut symbolic = false;
        for item in value.postorder() {
            let mut hash = Blake3Hasher::new();
            // Nominal table offsets are local to a build. Use stable identities
            // for named types, and canonical field names for structural records.
            if let Some(nominal) = self.types.get(item.ty) {
                hash.update(&[
                    nominal.kind as u8,
                    u8::from(item.ty & NULLABLE_TYPE_BIT != 0),
                ]);
                if let Some(origin) = nominal.origin
                    && let Some(&owner) = self.origin_to_owner.get(&origin)
                {
                    // Library comparisons correlate the suffix declarations
                    // across renames. Only their first-use positions are stable.
                    let index = nominal_indices.entry(owner).or_insert_with(|| {
                        let index = nominals.len() as u64;
                        nominals.push((owner, self.nominal_id(owner, &nominal.name)));
                        index
                    });
                    hash.update(&index.to_le_bytes());
                } else {
                    hash_text(&mut hash, &nominal.name);
                }
            } else {
                hash.update(&item.ty.to_le_bytes());
            }
            match &item.kind {
                ExprKind::Constant(Constant::Bits(bits)) => {
                    hash.update(b"bits");
                    hash.update(&bits.to_le_bytes());
                }
                ExprKind::Constant(Constant::Color(color)) => {
                    hash.update(b"color");
                    for lane in color {
                        hash.update(&lane.to_le_bytes());
                    }
                }
                ExprKind::Constant(Constant::String(text)) => {
                    hash.update(b"text");
                    hash_text(&mut hash, text);
                }
                ExprKind::Constant(Constant::Asset { origin, .. }) => {
                    let pkg_id = *self.pkg_order.get(origin.package)?;
                    let instance = self.instances.get(&pkg_id)?;
                    hash.update(b"asset");
                    hash.update(&[origin.kind]);
                    hash_text(&mut hash, instance);
                    hash_text(&mut hash, &origin.path);
                }
                ExprKind::ScopedPseudo { .. } => return None,
                ExprKind::Load { opcode, a, b } => {
                    symbolic = true;
                    match *opcode {
                        OP_LOAD_PARAM | OP_IS_PROVIDED => {
                            hash.update(if *opcode == OP_LOAD_PARAM {
                                b"parameter"
                            } else {
                                b"channel"
                            });
                            let name = params
                                .iter()
                                .find(|&(_, &(slot, _))| slot == *a)
                                .map_or("", |(n, _)| n.as_str());
                            hash_text(&mut hash, name);
                        }
                        OP_LOAD_TOKEN => {
                            hash.update(b"load");
                            hash.update(&[*opcode]);
                            if matches!(*a, 0 | 1) {
                                hash.update(&a.to_le_bytes());
                                hash.update(&b.to_le_bytes());
                            } else if let Some((schema_owner, schema_name, key)) =
                                self.symbolic_tokens.get(usize::from(*b))
                                && let Some(module) = self.module_name(schema_owner.file)
                            {
                                hash_text(&mut hash, &module);
                                hash_text(&mut hash, schema_name);
                                hash_text(&mut hash, key);
                            }
                        }
                        OP_LOAD_EXTERN | OP_LOAD_STATE | OP_LOAD_CONTEXT => {
                            hash.update(b"load");
                            hash.update(&[*opcode]);
                            if let Some((decl_owner, decl_name)) =
                                self.symbolic_globals.get(usize::from(*a))
                                && let Some(module) = self.module_name(decl_owner.file)
                            {
                                hash_text(&mut hash, &module);
                                hash_text(&mut hash, decl_name);
                            }
                        }
                        _ => {
                            hash.update(b"load");
                            hash.update(&[*opcode]);
                            hash.update(&a.to_le_bytes());
                            hash.update(&b.to_le_bytes());
                        }
                    }
                }
                ExprKind::Unary {
                    opcode,
                    mode,
                    value,
                } => {
                    hash.update(b"unary");
                    hash.update(&[*opcode]);
                    if *opcode == fret_loader::OP_IS_VARIANT {
                        let (name, _) =
                            self.types.get(value.ty)?.members.get(usize::from(*mode))?;
                        hash_text(&mut hash, name);
                    } else {
                        hash.update(&mode.to_le_bytes());
                    }
                }
                ExprKind::Binary { opcode, mode, .. } => {
                    hash.update(b"binary");
                    hash.update(&[*opcode]);
                    hash.update(&mode.to_le_bytes());
                }
                ExprKind::Apply { opcode, mode, args } => {
                    hash.update(b"apply");
                    hash.update(&[*opcode]);
                    if *opcode == OP_LOAD_I18N {
                        symbolic = true;
                        let key = self
                            .symbolic_i18n
                            .get(usize::from(*mode))
                            .map_or("", String::as_str);
                        hash_text(&mut hash, key);
                    } else {
                        hash.update(&mode.to_le_bytes());
                    }
                    hash.update(&(args.len() as u64).to_le_bytes());
                }
                ExprKind::Field {
                    receiver,
                    index,
                    optional,
                } => {
                    hash.update(b"field");
                    hash.update(&[u8::from(*optional)]);
                    let receiver_ty = self.types.secret_inner(receiver.ty).unwrap_or(receiver.ty);
                    if let Some((name, _)) = self
                        .types
                        .get(receiver_ty)
                        .and_then(|ty| ty.members.get(usize::from(*index)))
                    {
                        hash_text(&mut hash, name);
                    } else {
                        hash.update(&index.to_le_bytes());
                    }
                }
                ExprKind::Reorder { indices, .. } => {
                    hash.update(b"reorder");
                    for index in indices {
                        hash.update(&index.to_le_bytes());
                    }
                }
                ExprKind::Index { optional, .. } => {
                    hash.update(b"index");
                    hash.update(&[u8::from(*optional)]);
                }
                ExprKind::Coalesce { .. } => hash.update(b"coalesce"),
                ExprKind::Branch { .. } => hash.update(b"branch"),
                ExprKind::Composite { slots } => {
                    hash.update(b"composite");
                    hash.update(&(slots.len() as u64).to_le_bytes());
                    if let Some(fields) = named_fields(&self.types, item.ty) {
                        hash.update(b"named");
                        for (slot, _) in slots {
                            let (name, _) = fields.get(usize::from(*slot))?;
                            hash_text(&mut hash, name);
                        }
                    } else {
                        hash.update(b"positional");
                        for (slot, _) in slots {
                            hash.update(&slot.to_le_bytes());
                        }
                    }
                }
                ExprKind::Wrap(_) => hash.update(b"wrap"),
                ExprKind::Enum { variant, payload } => {
                    hash.update(b"enum");
                    let (name, _) = self
                        .types
                        .get(item.ty)?
                        .members
                        .get(usize::from(*variant))?;
                    hash_text(&mut hash, name);
                    hash.update(&[u8::from(payload.is_some())]);
                }
                ExprKind::VariantPayload {
                    value,
                    variant,
                    index,
                } => {
                    hash.update(b"variant-payload");
                    let (name, _) = self
                        .types
                        .get(value.ty)?
                        .members
                        .get(usize::from(*variant))?;
                    hash_text(&mut hash, name);
                    hash.update(&index.to_le_bytes());
                }
                ExprKind::Format(parts) => {
                    hash.update(b"format");
                    hash.update(&(parts.len() as u64).to_le_bytes());
                    for (_, precision) in parts {
                        hash.update(&[
                            u8::from(precision.is_some()),
                            precision.unwrap_or_default(),
                        ]);
                    }
                }
                ExprKind::Rich(spans) => {
                    hash.update(b"rich");
                    hash.update(&(spans.len() as u64).to_le_bytes());
                }
            }
            // Hash each edge in operand order, independent of pointer sharing.
            item.children_rev(|child, _| children.push(child.id()));
            hash.update(&(children.len() as u64).to_le_bytes());
            while let Some(child) = children.pop() {
                let digest: &[u8; 32] = digests.get(&child)?;
                hash.update(digest);
            }
            if item.id() == value.id() {
                return Some(CheckedDigest {
                    value: digest_hex(hash),
                    nominals,
                    symbolic,
                });
            }
            digests.insert(item.id(), hash.finalize());
        }
        None
    }
}

struct CheckedDigest {
    value: String,
    nominals: Vec<(OwnerId, String)>,
    symbolic: bool,
}

fn fold_default(value: &mut Expr, types: &Types) {
    value.visit_mut(&mut |expr| fold_default_node(expr, types));
}

fn fold_default_node(value: &mut Expr, types: &Types) {
    let folded = match &value.kind {
        ExprKind::Branch { condition, yes, no } => scalar(condition).map(|condition| {
            if condition != 0 {
                yes.clone()
            } else {
                no.clone()
            }
        }),
        ExprKind::Coalesce { left, right } if left.ty == TY_NULL_LITERAL => Some(right.clone()),
        ExprKind::Coalesce { left, .. } if scalar(left).is_some() || text(left).is_some() => {
            Some(left.clone())
        }
        ExprKind::Unary {
            opcode: fret_loader::OP_PURE_ARITH,
            mode,
            value: operand,
        } => crate::model::tokens::fold_unary(*mode, operand)
            .map(|bits| Expr::new(value.ty, ExprKind::Constant(Constant::Bits(bits)))),
        ExprKind::Binary {
            opcode,
            mode,
            left,
            right,
        } => crate::model::tokens::fold_binary(value.ty, *opcode, *mode, left, right)
            .map(|bits| Expr::new(value.ty, ExprKind::Constant(Constant::Bits(bits)))),
        ExprKind::Apply { opcode, mode, args } => {
            crate::model::tokens::fold_apply(value.ty, *opcode, *mode, args)
        }
        _ => None,
    };
    if let Some(folded) = folded {
        *value = folded;
    }
    if let Some(fields) = named_fields(types, value.ty)
        && let ExprKind::Composite { slots } = &mut value.kind
    {
        slots.sort_unstable_by_key(|(slot, _)| {
            fields
                .get(usize::from(*slot))
                .map(|(name, _)| name.as_str())
        });
    }
}

fn named_fields(types: &Types, ty: Ty) -> Option<&[(String, Ty)]> {
    let ty = types.get(ty)?;
    (ty.kind == NominalTypeKind::Struct).then_some(&ty.members)
}

fn hash_text(hash: &mut Blake3Hasher, text: &str) {
    hash.update(&(text.len() as u64).to_le_bytes());
    hash.update(text.as_bytes());
}

fn primitive_ty(label: &str) -> Option<Ty> {
    if let Some(ty) = builtin(label) {
        return Some(ty);
    }
    match label {
        "AssetRef<Icon>" => Some(TY_ASSET_ICON_ID),
        "AssetRef<Image>" => Some(TY_ASSET_IMAGE_ID),
        "AssetRef<Cue>" => Some(TY_ASSET_CUE_ID),
        "AssetRef<Font>" => Some(TY_ASSET_FONT_ID),
        "AssetRef<Cursor>" => Some(TY_ASSET_CURSOR_ID),
        "null" => Some(TY_NULL_LITERAL),
        _ => None,
    }
}

fn binary_op_info(op: BinaryOp, left_ty: Ty) -> Option<(u8, u16, Ty)> {
    use crate::emit::dag::*;
    use fret_loader::{OP_EQ_NE_CMP, OP_PURE_ARITH};
    Some(match op {
        BinaryOp::Add => (OP_PURE_ARITH, ARITH_ADD, left_ty),
        BinaryOp::Subtract => (OP_PURE_ARITH, ARITH_SUB, left_ty),
        BinaryOp::Multiply => (OP_PURE_ARITH, ARITH_MUL, left_ty),
        BinaryOp::Divide => (OP_PURE_ARITH, ARITH_DIV, left_ty),
        BinaryOp::Remainder => (OP_PURE_ARITH, ARITH_REM, left_ty),
        BinaryOp::Equal => (OP_EQ_NE_CMP, 0, TY_BOOL_ID),
        BinaryOp::NotEqual => (OP_EQ_NE_CMP, 1, TY_BOOL_ID),
        BinaryOp::Less => (OP_PURE_ARITH, ARITH_LT, TY_BOOL_ID),
        BinaryOp::LessEqual => (OP_PURE_ARITH, ARITH_LE, TY_BOOL_ID),
        BinaryOp::Greater => (OP_PURE_ARITH, ARITH_GT, TY_BOOL_ID),
        BinaryOp::GreaterEqual => (OP_PURE_ARITH, ARITH_GE, TY_BOOL_ID),
        _ => return None,
    })
}

fn builtin_apply_info(name: &str) -> Option<(usize, u8, u16)> {
    use crate::emit::dag::*;
    use fret_loader::{
        OP_CONSTRUCT_SIZE, OP_LIST_LEN, OP_PURE_ARITH, OP_PURE_CLAMP, OP_PURE_COLOR_OP,
    };
    Some(match name {
        "clamp" => (3, OP_PURE_CLAMP, 0),
        "min" => (2, OP_PURE_ARITH, ARITH_MIN),
        "max" => (2, OP_PURE_ARITH, ARITH_MAX),
        "round" => (1, OP_PURE_ARITH, ARITH_ROUND),
        "floor" => (1, OP_PURE_ARITH, ARITH_FLOOR),
        "ceil" => (1, OP_PURE_ARITH, ARITH_CEIL),
        "abs" => (1, OP_PURE_ARITH, ARITH_ABS),
        "sin" => (1, OP_PURE_ARITH, ARITH_SIN),
        "cos" => (1, OP_PURE_ARITH, ARITH_COS),
        "atan2" => (2, OP_PURE_ARITH, ARITH_ATAN2),
        "lerp" => (3, OP_PURE_ARITH, ARITH_LERP),
        "inverse_lerp" => (3, OP_PURE_ARITH, ARITH_INVERSE_LERP),
        "remap" => (5, OP_PURE_ARITH, ARITH_REMAP),
        "len" => (1, OP_LIST_LEN, 0),
        "pct" => (1, OP_PURE_ARITH, ARITH_PCT),
        "ratio" => (1, OP_PURE_ARITH, ARITH_RATIO),
        "fr" => (1, OP_CONSTRUCT_SIZE, SIZE_FR),
        "flex_fit" => (1, OP_CONSTRUCT_SIZE, SIZE_FLEX_FIT),
        "fit_content" => (1, OP_CONSTRUCT_SIZE, SIZE_FIT_CONTENT),
        "minmax" => (2, OP_CONSTRUCT_SIZE, SIZE_MINMAX),
        "repeat" => (2, OP_CONSTRUCT_SIZE, SIZE_REPEAT),
        "auto_fill" => (1, OP_CONSTRUCT_SIZE, SIZE_AUTO_FILL),
        "auto_fit" => (1, OP_CONSTRUCT_SIZE, SIZE_AUTO_FIT),
        "srgba" => (4, OP_PURE_COLOR_OP, COLOR_SRGBA),
        "linear_rgba" => (4, OP_PURE_COLOR_OP, COLOR_LINEAR_RGBA),
        "oklch" => (3, OP_PURE_COLOR_OP, COLOR_OKLCH),
        "with_alpha" => (2, OP_PURE_COLOR_OP, COLOR_WITH_ALPHA),
        "mix_color" => (3, OP_PURE_COLOR_OP, COLOR_MIX),
        _ => return None,
    })
}

fn as_size_expr(value: Expr) -> Expr {
    if value.ty == TY_LENGTH_ID {
        if let ExprKind::Constant(Constant::Bits(raw)) = value.kind {
            Expr::new(TY_SIZE_SPEC_ID, ExprKind::Constant(Constant::Bits(raw)))
        } else {
            Expr::new(
                TY_SIZE_SPEC_ID,
                ExprKind::Unary {
                    opcode: fret_loader::OP_PURE_ARITH,
                    mode: crate::emit::dag::ARITH_LENGTH_TO_SIZE,
                    value,
                },
            )
        }
    } else {
        value
    }
}

fn split_top_level_label(s: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' | '(' | '{' => depth += 1,
            '>' | ')' | '}' => depth = depth.saturating_sub(1),
            c if c == sep && depth == 0 => {
                parts.push(s[start..idx].trim());
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn decl_kind_label(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Keyframes => "Keyframes",
        ItemKind::Keymap => "Keymap",
        ItemKind::State => "State",
        ItemKind::Computed => "Computed",
        ItemKind::Extern => "Extern",
        ItemKind::Action => "Action",
        ItemKind::Bus => "BusDecl",
        ItemKind::Directive => "Directive",
        ItemKind::ModOverride => "ModOverride",
        _ => "Item",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::MemoryPackageFs;

    // Exercise projection directly while the next stage still owns body diagnostics.
    fn adr0029_model(source: &str) -> PublicInterfaceModel {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("fret.toml", "[package]\nname='example'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/main.fret'");
        fs.insert_text("src/main.fret", source);
        let (mut inputs, root) = QueryDb::editor_inputs(&fs, "").unwrap();
        let mut summaries = BTreeMap::new();
        for owner in component_order(&inputs) {
            let summary =
                sema::component::compute_component_summary(&inputs.universe(), owner, &summaries)
                    .unwrap();
            inputs
                .contracts
                .insert(owner, Arc::new(summary.contract.clone()));
            summaries.insert(owner, Arc::new(summary));
        }
        let model = build(&inputs, root);
        let editor = fs.root_prop_interfaces("").unwrap();
        assert_eq!(
            model.forwarded_roots().collect::<Vec<_>>(),
            editor.forwarded_roots().collect::<Vec<_>>()
        );
        model
    }

    #[test]
    fn adr0029_ownership_and_wrapped_roles() {
        let model = adr0029_model(
            r#"@fret(1)
export component Card(inout required: Bool, inout? active: Bool, inout count: Int = state(1), inout old: Bool? = state(null)) wraps headless::Tabs::Panel { row }
export component Parent() wraps headless::Tabs { row }
export component Unresolved() wraps headless::Tabs::Trigger { row }"#,
        );
        let card = model.entry(".", "Card").unwrap();
        let params = &card.parameters;
        assert_eq!(card.inout_kinds["required"], InoutKind::Controlled);
        assert_eq!(card.inout_kinds["active"], InoutKind::Relay);
        assert_eq!(card.inout_kinds["count"], InoutKind::LocalState);
        assert_eq!(card.inout_kinds["old"], InoutKind::LocalState);
        assert_eq!(
            params["required"].direction,
            ParameterDirection::RequiredInout
        );
        assert_eq!(params["active"].direction, ParameterDirection::Inout);
        assert!(!params["active"].required() && !params["active"].has_default);
        assert_eq!(params["active"].default_fingerprint, None);
        assert!(params["count"].has_default && params["old"].has_default);
        assert!(
            !params["count"]
                .default_fingerprint
                .as_ref()
                .unwrap()
                .ends_with("expression-only")
        );
        let wraps = card.wraps.as_ref().unwrap();
        assert_eq!(wraps.path, "headless::Tabs::Panel");
        assert_eq!(
            wraps.wire_role,
            crate::hir::WireRole::lookup("Tabs", "Panel")
        );
        for (name, path) in [
            ("Parent", "headless::Tabs"),
            ("Unresolved", "headless::Tabs::Trigger"),
        ] {
            let wraps = model.entry(".", name).unwrap().wraps.as_ref().unwrap();
            assert_eq!(wraps.path, path);
            assert_eq!(wraps.wire_role, None);
        }
    }

    #[test]
    fn adr0029_slot_exports_keep_outer_names_and_inherit_fallbacks() {
        let model = adr0029_model(
            r#"@fret(1)
component Leaf() { row { slot; slot title; slot label { text("fallback") } } }
export component Card() { Leaf { export slot; export slot { title, caption = label } } }"#,
        );
        let slots = &model.entry(".", "Card").unwrap().slots;
        assert_eq!(
            slots.keys().map(String::as_str).collect::<Vec<_>>(),
            ["", "caption", "title"]
        );
        assert!(slots["caption"].has_fallback && !slots["title"].has_fallback);
    }

    #[test]
    fn adr0029_root_aliases_partition_and_intersect_exclusions() {
        use fret_loader::schema::*;
        let model = adr0029_model(
            r#"@fret(1)
export component Leaf(...root: Props<Control>) {
    row(...root<Layout - pad, Paint, Motion>) { text("hello", ...root<Typography, A11y>) }
}
export component Parent(...root: Props<Surface>) { Leaf(...root<Layout - gap, Paint>) }
export component Outer(...root: Props<Surface>) { Parent(...root) }"#,
        );
        let leaf = model.entry(".", "Leaf").unwrap();
        assert_eq!(leaf.root_capability_mask, Some(CAP_CONTROL));
        let targets = leaf.root_targets().collect::<Vec<_>>();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].tag, "row");
        assert_eq!(
            targets[0].capability_mask,
            CAP_LAYOUT | CAP_PAINT | CAP_MOTION
        );
        assert!(!targets[0].allows_property("pad") && targets[0].allows_property("gap"));
        assert_eq!(targets[1].tag, "text");
        assert_eq!(targets[1].capability_mask, CAP_TYPOGRAPHY | CAP_A11Y);
        assert!(targets[1].allows_property("color") && !targets[1].allows_property("bg"));
        for name in ["Parent", "Outer"] {
            let parent = model.entry(".", name).unwrap();
            assert_eq!(parent.root_capability_mask, Some(CAP_SURFACE));
            let target = parent.forwarded_root.as_ref().unwrap();
            assert_eq!(target.capability_mask, CAP_LAYOUT | CAP_PAINT);
            assert!(!target.allows_property("pad") && !target.allows_property("gap"));
            assert!(target.allows_property("w") && target.allows_property("bg"));
        }
    }

    #[test]
    fn editor_root_properties_follow_transitive_spreads_and_skip_cycles() {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("fret.toml", "[package]\nname='example'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/main.fret'");
        fs.insert_text("src/leaf.fret", "@fret(1)\nexport component Leaf(...root: Props<Paint, Typography>) { text_input(value: \"\", ...root) }");
        let source = "@fret(1)\nimport \"./leaf.fret\" as leaves\nexport component Editor(...root: Props<Paint>) { leaves::Leaf(...root) }";
        fs.insert_text("src/main.fret", source);
        let root = root_prop_interfaces_hir(&fs, "").unwrap();
        let expected = fs.root_prop_interfaces("").unwrap();
        assert_eq!(
            root.forwarded_roots().collect::<Vec<_>>(),
            expected.forwarded_roots().collect::<Vec<_>>()
        );
        let (_, start, forwarded) = root
            .forwarded_roots()
            .find(|(path, _, _)| *path == "src/main.fret")
            .unwrap();
        assert_eq!(
            root.component("src/main.fret", start)
                .unwrap()
                .forwarded_root
                .as_ref(),
            Some(forwarded)
        );
        assert_eq!(forwarded.capabilities().collect::<Vec<_>>(), ["Paint"]);

        fs.insert_text("src/main.fret", source.replace("leaves::Leaf", "Editor"));
        let root = root_prop_interfaces_hir(&fs, "").unwrap();
        assert_eq!(
            root.forwarded_roots()
                .map(|(path, _, _)| path)
                .collect::<Vec<_>>(),
            ["src/leaf.fret"]
        );

        fs.insert_text("src/main.fret", format!("{source}\ncomponent Incomplete("));
        let root = root_prop_interfaces_hir(&fs, "").unwrap();
        assert!(
            root.forwarded_roots()
                .any(|(path, _, _)| path == "src/main.fret")
        );
    }

    #[test]
    fn dependency_facade_budget_is_monotone_across_namespace_edges() -> Result<(), &'static str> {
        let mut fs = MemoryPackageFs::new();
        for (name, deps, source) in [
            (
                "root",
                "[dependencies]\nmodel = { path = '../model' }",
                "export import \"model\" as types",
            ),
            ("model", "", "export struct Actor { id: Int }"),
        ] {
            fs.insert_text(format!("{name}/fret.toml"), format!("[package]\nname = '{name}'\nrole = 'library'\nversion = '1.0.0'\n[exports]\n'.' = 'public.fret'\n{deps}\n"));
            fs.insert_text(
                format!("{name}/public.fret"),
                format!("@fret(1)\n{source}\n"),
            );
        }
        let (inputs, root) = QueryDb::editor_inputs(&fs, "root").ok_or("missing test inputs")?;
        let universe = inputs.universe();
        let builder = Builder::new(&inputs, root, HirResolver::new(&universe));
        let mut remaining = 1024;
        let (_, symbols) = builder
            .dependency_facades(&mut remaining)
            .ok_or("test facade exceeded budget")?;
        assert_eq!(symbols.len(), 1);
        let cost = 1024 - remaining;
        for (mut budget, complete) in [
            (cost - 1, false),
            (cost, true),
            (cost + 1, true),
            (cost * 2, true),
        ] {
            assert_eq!(builder.dependency_facades(&mut budget).is_some(), complete);
        }
        Ok(())
    }
}

#[test]
fn keyed_table_projects_nested_public_labels() {
    let mut fs = crate::MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
    );
    fs.insert_text("app/main.fret", "@fret(1)\nexport component Main() { row }");
    let (inputs, root) = QueryDb::editor_inputs(&fs, "app").unwrap();
    let file = *inputs.paths.keys().next().unwrap();
    let universe = inputs.universe();
    let mut builder = Builder::new(&inputs, root, HirResolver::new(&universe));
    let subst = BTreeMap::new();
    for label in [
        "KeyedTable<RowKey, (Int, String)>",
        "KeyedTable<RowKey, { x: Int }>",
    ] {
        let direct = builder
            .resolve_label_ty(file, label, &subst, &BTreeMap::new(), 0)
            .unwrap();
        let ty = builder
            .resolve_label_sema_ty(file, label, &subst, 0)
            .unwrap();
        assert!(matches!(
            builder.resolver.types.get(ty),
            TypeKind::KeyedTable(..)
        ));
        assert_eq!(
            builder.project_sema_type(ty, &BTreeMap::new(), 0),
            Some(direct.0)
        );
    }
}
