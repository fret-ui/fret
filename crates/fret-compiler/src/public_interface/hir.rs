//! Pure-HIR projection of [`PublicInterfaceModel`] and [`crate::LibraryApiSnapshot`]
//! without CST walks.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::Arc,
};

use fret_loader::{
    ENTRY_PORT_FLAG_INOUT, ENTRY_PORT_FLAG_REQUIRED, EntryPortDesc, EntryPortKind,
    NULLABLE_TYPE_BIT, NominalTypeKind, OP_HAS_SLOT, OP_IS_PROVIDED, OP_LOAD_CONTEXT,
    OP_LOAD_EXTERN, OP_LOAD_I18N, OP_LOAD_PARAM, OP_LOAD_STATE, OP_LOAD_TOKEN, TY_LENGTH_ID,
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
        BodyHir, Declaration, ExactDigest, ExprId, Handle, HirAttr, HirStmt, HirType, InoutKind,
        ItemKind, OwnerId, SpreadCaps, Visibility,
    },
    library_api::{DependencyBinding, DependencyIdentity, DependencyPackage},
    model::types::{Ty, Types, base},
    query::{FileId, Inputs, PackageId, QueryDb},
    sema::{self, HirResolver, ResolvedBinding, ResolvedSymbol, TypeId},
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

struct Builder<'a> {
    inputs: &'a Inputs,
    root: PackageId,
    role: PackageRole,
    resolver: HirResolver<'a>,
    pkg_order: Vec<PackageId>,
    instances: BTreeMap<PackageId, String>,
    defaults: crate::hir_emit::DefaultEnv<'a>,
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
            pkg_order,
            instances,
            defaults: crate::hir_emit::DefaultEnv::new(inputs, pkg_index),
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
        modules: crate::collect_btree_map(
            inputs
                .paths
                .iter()
                .map(|(&file, path)| (path.clone(), file.raw() as usize)),
        ),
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
    let whole_root_spreads = contract.single_flow_root
        && !spreads.is_empty()
        && spreads
            .iter()
            .all(|&(_, _, c)| matches!(c, SpreadCaps::Whole));
    let mut targets = Vec::new();
    for &(_, node, caps) in &spreads {
        let mut exclusions = BTreeMap::<String, u16>::new();
        let slices = match caps {
            SpreadCaps::Whole
                if (spreads.len() == 1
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
                            }))))
                    || whole_root_spreads =>
            {
                // A whole spread inherits exclusions from the Props declaration.
                let Some(slices) = body.params().values().iter().find_map(|p| p.caps) else {
                    return;
                };
                slices
            }
            SpreadCaps::Whole => return,
            SpreadCaps::Explicit(slices) => slices,
        };
        let mut mask = 0;
        for cap in slices.get(body.caps().values()).unwrap_or_default() {
            let Some(bits) = body.text(cap.name).and_then(sema::cap_bit) else {
                return;
            };
            mask |= bits;
            for &key in cap.exclusions.get(body.names()).unwrap_or_default() {
                let Some(name) = body.text(key) else { continue };
                for key in sema::root_exclusion_keys(
                    body,
                    name,
                    bits,
                    matches!(caps, SpreadCaps::Explicit(_)),
                ) {
                    *exclusions.entry(key.to_owned()).or_default() |= bits;
                }
            }
        }
        mask &= grant;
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
        self.defaults.types().interface_type(
            ty,
            non_percent,
            |origin, name| {
                if let Some(owner) = self.defaults.nominal_owner(origin) {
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

    fn resolve_hir_ty(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        ty_h: Handle<HirType>,
        sema_subst: &sema::types::TypeSubst,
    ) -> Option<(Ty, bool)> {
        let tid = self
            .resolver
            .resolve_hir_type(owner, body, ty_h, sema_subst)
            .ok()?;
        let ty = self.defaults.project(&self.resolver.types, tid)?;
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

    fn project_imported(&mut self, arena: &sema::TypeArena, id: TypeId) -> Option<(Ty, bool)> {
        let tid = self.resolver.types.import(arena, id, &BTreeMap::new());
        let ty = self.defaults.project(&self.resolver.types, tid)?;
        let np = arena.as_primitive(arena.strip_option(id))
            == Some(sema::types::PrimitiveType::NonPercentLength);
        Some((ty, np))
    }

    fn build_model(&mut self) -> PublicInterfaceModel {
        let Some(root_spec) = self.inputs.specs.get(&self.root).cloned() else {
            return PublicInterfaceModel::default();
        };
        let modules = crate::collect_btree_map(
            self.inputs
                .paths
                .iter()
                .map(|(&file, path)| (path.clone(), file.raw() as usize)),
        );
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
            inputs_map.record_facades(&model, &facade_inputs, self.defaults.types());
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
                if let Some(&owner_idx) = self.defaults.symbols.pkg_index.get(&owner_pkg) {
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
        let sema_subst =
            sema::resolve::schema_subst(&mut self.resolver.types, owner, &type_param_names);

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
            let Some((ty, non_percent)) = self.resolve_hir_ty(owner, body, ty_h, &sema_subst)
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
                                self.resolve_hir_ty(owner, body, oty, &sema_subst)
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
                            let fields = self.payload_tys(owner, body, stmts, &sema_subst);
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
            for ename in contract.events.keys() {
                if event_fields_ty.contains_key(ename) {
                    continue;
                }
                let mut resolved = Vec::new();
                if let Some(p) = &contract.payloads
                    && let Some(fields) = p.fields.events.get(ename)
                {
                    for (name, id) in fields {
                        if let Some((ty, _)) = self.project_imported(&p.types, *id) {
                            resolved.push((name.clone(), ty));
                        }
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
                crate::collect_btree_map(
                    param_tys
                        .iter()
                        .map(|(name, &(ty, _, _))| (name.clone(), ty)),
                ),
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
                        self.defaults.types(),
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
                                        .defaults
                                        .types_mut()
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
                let desc = EntryPortDesc::new(
                    0,
                    0,
                    ty.map_or(0, |t| self.defaults.types().abi_hash(t)),
                    kind,
                    flags,
                    0,
                );
                for name in names {
                    model.entry_ports.insert((name.clone(), port.clone()), desc);
                }
            }
        }

        let event_signatures: crate::semver_check::EventSignatures =
            crate::collect_btree_map(event_fields_ty.iter().map(|(ename, fields)| {
                (
                    ename.clone(),
                    fields
                        .iter()
                        .map(|(n, ty)| (n.clone(), self.defaults.types().abi_hash(*ty)))
                        .collect(),
                )
            }));
        model.event_abi.insert(origin, event_signatures);

        let events =
            crate::collect_btree_map(event_fields_ty.into_iter().map(|(ename, fields)| {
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
            }));

        // 4. Slots (with PublicTypeGraph IDs on resolved slot fields).
        let mut slots = BTreeMap::new();
        if let Some(contract) = contract {
            for (slot_name, slot_summary) in &contract.slots {
                let mut slot = slot_summary.to_slot_contract();
                if let Some(p) = &contract.payloads
                    && let Some(fields) = p.fields.slots.get(slot_name)
                {
                    for field in &mut slot.fields {
                        if let Some((_, id)) = fields.iter().find(|(name, _)| *name == field.name)
                            && let Some((ty, np)) = self.project_imported(&p.types, *id)
                        {
                            field.ty = self.label(ty, np, api);
                        }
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

    fn payload_tys(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        stmts: &[HirStmt],
        sema_subst: &sema::types::TypeSubst,
    ) -> Vec<(Option<String>, Ty)> {
        let mut out = Vec::new();
        for &stmt in stmts {
            let HirStmt::Declare(Declaration::Payload, pblock) = stmt else {
                continue;
            };
            for &s in body.block(pblock).unwrap_or_default() {
                match s {
                    HirStmt::Type(t) => {
                        if let Some((ty, _)) = self.resolve_hir_ty(owner, body, t, sema_subst) {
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
                            && let Some((ty, _)) = self.resolve_hir_ty(owner, body, fty, sema_subst)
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
        let (_, _, body) = self.resolver.universe.body(owner)?;
        let type_param_names = sema::resolve::extract_type_params(body);
        let type_parameters = type_param_names.len();
        let sema_subst =
            sema::resolve::schema_subst(&mut self.resolver.types, owner, &type_param_names);

        let sym = match owner.local.kind {
            ItemKind::Fn => {
                let mut parameters = Vec::new();
                let mut param_slots = BTreeMap::new();
                for p in sema::resolve::extract_fn_params(body) {
                    let name = body.text(p.name)?.to_owned();
                    let (ty, non_percent) = self.resolve_hir_ty(owner, body, p.ty?, &sema_subst)?;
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
                let (ret_ty, ret_np) = self.resolve_hir_ty(owner, body, ret_h, &sema_subst)?;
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
                    let (ty, np) = self.resolve_hir_ty(owner, body, ty_h, &sema_subst)?;
                    self.label(ty, np, api)
                } else {
                    let typed = self.inputs.typed.get(&owner);
                    let inferred = body
                        .block(body.root().fields)?
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Expr(e) => typed?.expr_type(e),
                            _ => None,
                        });
                    if let Some((ty, np)) = typed
                        .zip(inferred)
                        .and_then(|(t, id)| self.project_imported(&t.types, id))
                    {
                        self.label(ty, np, api)
                    } else {
                        "Unknown".to_owned()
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
                let (ty, np) = self.resolve_hir_ty(owner, body, ty_h, &sema_subst)?;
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
                    let (ty, np) = self.resolve_hir_ty(owner, body, ty_h, &sema_subst)?;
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
                    let payload_fields = self.payload_tys(owner, body, vstmts, &sema_subst);
                    let payload = match payload_fields.as_slice() {
                        [] => None,
                        [(None, t)] => Some(self.label(*t, false, api)),
                        _ => {
                            let members = payload_fields
                                .into_iter()
                                .map(|(n, t)| Some((n?, t)))
                                .collect::<Option<Vec<_>>>()?;
                            let rec_ty = self
                                .defaults
                                .types_mut()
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
                let (ty, np) = self.resolve_hir_ty(owner, body, ty_h, &sema_subst)?;
                LibrarySymbol::TypeAlias {
                    type_parameters,
                    ty: self.label(ty, np, api),
                }
            }
            ItemKind::Tokens => {
                let table = self.inputs.tables.get(&owner.file)?;
                let schema = table.tokens.get(&owner)?;
                let mut fields = BTreeMap::new();
                for (path, slot) in &schema.slots {
                    let (ty, np) = self.project_imported(&table.types, slot.ty)?;
                    fields.insert(path.clone(), self.label(ty, np, api));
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
                    let (ty, np) = self.resolve_hir_ty(owner, body, p.ty?, &sema_subst)?;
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
            let owner_idx = *self.defaults.symbols.pkg_index.get(&owner_pkg)?;
            let Some(spec) = self.inputs.specs.get(&owner_pkg) else {
                continue;
            };
            for (edge, &child_pkg) in &spec.dependencies {
                let Some(&child_idx) = self.defaults.symbols.pkg_index.get(&child_pkg) else {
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
                                    && let Some(&target_idx) =
                                        self.defaults.symbols.pkg_index.get(&ns.package)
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
        let Some(mut checked_expr) =
            self.defaults
                .lower(&mut self.resolver, owner, body, value, ty, params)
        else {
            return Some(format!("v3:{syntax_hex}:expression-only"));
        };
        // The wire order follows declaration slots. Interface identity follows names.
        checked_expr.visit_mut(&mut |expr| {
            if let Some(fields) = named_fields(self.defaults.types(), expr.ty)
                && let ExprKind::Composite { slots } = &mut expr.kind
            {
                slots.sort_unstable_by_key(|(slot, _)| {
                    fields
                        .get(usize::from(*slot))
                        .map(|(name, _)| name.as_str())
                });
            }
        });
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
            if let Some(nominal) = self.defaults.types().get(item.ty) {
                hash.update(&[
                    nominal.kind as u8,
                    u8::from(item.ty & NULLABLE_TYPE_BIT != 0),
                ]);
                if let Some(origin) = nominal.origin
                    && let Some(owner) = self.defaults.nominal_owner(origin)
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
                        OP_HAS_SLOT => {
                            hash.update(b"has_slot");
                            let symbol = u32::from(*a) | (u32::from(*b) << 16);
                            if symbol == u32::MAX {
                                hash.update(&[0]);
                            } else {
                                hash.update(&[1]);
                                hash_text(&mut hash, self.defaults.string(symbol).unwrap_or(""));
                            }
                        }
                        OP_LOAD_TOKEN => {
                            hash.update(b"load");
                            hash.update(&[*opcode]);
                            if matches!(*a, 0 | 1) {
                                hash.update(&a.to_le_bytes());
                                hash.update(&b.to_le_bytes());
                            } else if let Some((schema_owner, schema_name, key)) =
                                self.defaults.symbols.tokens.get(usize::from(*b))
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
                                self.defaults.symbols.globals.get(usize::from(*a))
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
                        let (name, _) = self
                            .defaults
                            .types()
                            .get(value.ty)?
                            .members
                            .get(usize::from(*mode))?;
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
                            .defaults
                            .symbols
                            .i18n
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
                    if let Some((name, _)) = self
                        .defaults
                        .types()
                        .get(receiver.ty)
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
                    if let Some(fields) = named_fields(self.defaults.types(), item.ty) {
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
                ExprKind::Enum { variant, payload } => {
                    hash.update(b"enum");
                    let (name, _) = self
                        .defaults
                        .types()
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
                        .defaults
                        .types()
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

fn named_fields(types: &Types, ty: Ty) -> Option<&[(String, Ty)]> {
    let ty = types.get(ty)?;
    (ty.kind == NominalTypeKind::Struct).then_some(&ty.members)
}

fn hash_text(hash: &mut Blake3Hasher, text: &str) {
    hash.update(&(text.len() as u64).to_le_bytes());
    hash.update(text.as_bytes());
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
    fn forwarded_properties_use_root_grants_and_scoped_border_exclusions() {
        let model = adr0029_model(
            r#"@fret(1)
export component ControlRoot(...root: Props<Control>) { row(...root) }
export component Whole(...root: Props<BoxLayout - border, Paint>) { row(...root) }
export component Ink(...root: Props<BoxLayout - border, Paint>) { row(...root<BoxLayout - border, Paint>) }
export component Stroke(...root: Props<BoxLayout, Paint - border>) { row(...root<BoxLayout, Paint - border>) }"#,
        );
        let target = |name| {
            model
                .entry(".", name)
                .unwrap()
                .root_targets()
                .next()
                .unwrap()
        };
        for key in [
            "test_id",
            "focusable",
            "focus_mode",
            "autofocus",
            "stop_propagation",
            "typography_boundary",
        ] {
            assert!(target("ControlRoot").allows_property(key), "{key}");
            assert!(!target("Ink").allows_property(key), "{key}");
        }
        for (name, paint) in [("Ink", true), ("Stroke", false), ("Whole", true)] {
            let root = target(name);
            assert_eq!(root.allows_property("border_color"), paint);
            assert_eq!(root.allows_property("border_style"), paint);
            assert_eq!(root.allows_property("border_width"), !paint);
            assert!(!root.allows_property("border"));
            let expected: &[&str] = if paint {
                &["color", "style"]
            } else {
                &["width"]
            };
            assert_eq!(
                root.allowed_record_fields("border").collect::<Vec<_>>(),
                expected
            );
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
    let universe = inputs.universe();
    let mut builder = Builder::new(&inputs, root, HirResolver::new(&universe));
    let mut arena = sema::TypeArena::new();
    use sema::types::PrimitiveType as P;
    let key = arena.primitive(P::U64);
    let int = arena.primitive(P::Int);
    let string = arena.primitive(P::String);
    let tuple = arena.tuple(vec![int, string]);
    let record = arena.record(vec![("x".into(), int)]);
    let mut projected = Vec::new();
    for value in [tuple, record] {
        let table = arena.keyed_table(key, value).unwrap();
        let (ty, _) = builder.project_imported(&arena, table).unwrap();
        projected.push(builder.defaults.types().type_label(ty));
    }
    assert_eq!(
        projected,
        [
            "KeyedTable<u64, (Int, String)>",
            "KeyedTable<u64, {x: Int}>"
        ]
    );
}
