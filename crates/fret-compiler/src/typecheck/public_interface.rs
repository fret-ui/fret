//! Collects checked signatures and projects linker bindings into the public interface.

use super::*;
use crate::{
    EventField, LibraryParameter, LibrarySymbol, NamedLibraryParameter, ParameterDirection,
    PublicEntryInterface, PublicInterfaceModel, PublicTypeGraph, SlotContract,
    library_api::{DependencyBinding, DependencyIdentity, DependencyPackage},
    linker::BindingValue,
    public_interface::{Bindings, InterfaceBinding, Origin, digest_hex},
};
use expr::{scalar, text};

#[derive(Default)]
struct ApiTypes {
    declarations: BTreeMap<Origin, String>,
    graph: PublicTypeGraph,
}

#[derive(Default)]
struct DependencyIndex {
    bindings: BTreeMap<Origin, BTreeSet<DependencyBinding>>,
    aliases: BTreeMap<String, ApiTypes>,
}

type FacadeSymbol<'a> = (usize, String, String, &'a crate::linker::Symbol);

// Traverse all linked providers. A namespace DAG can expand exponentially, so
// charge every visit before following an edge, including cross-package edges.
fn dependency_facades<'a>(
    program: &'a LinkedProgram,
    budget: &mut usize,
) -> Option<(Vec<DependencyPackage>, Vec<FacadeSymbol<'a>>)> {
    let mut packages: Vec<_> = program
        .packages
        .iter()
        .map(|p| DependencyPackage {
            name: p.manifest.name.clone(),
            major: p.manifest.version[0],
            ..Default::default()
        })
        .collect();
    let mut queue = std::collections::VecDeque::from([program.root]);
    let mut symbols = Vec::new();
    while let Some(owner) = queue.pop_front() {
        for (edge, &child) in program.dependencies(owner) {
            if packages[child].route.is_empty() {
                *budget = budget.checked_sub(packages[owner].route.len() + edge.len() + 1)?;
                packages[child].route = format!("{}>{edge}", packages[owner].route);
                queue.push_back(child);
            }
        }
        let package = &program.packages[owner].manifest;
        for path in package.exports.keys() {
            let Some(module) = program.exported_module(owner, path) else {
                continue;
            };
            let mut pending = vec![(module, String::new())];
            while let Some((module, prefix)) = pending.pop() {
                for (alias, binding) in program.public_bindings(module) {
                    *budget = budget.checked_sub(
                        prefix.len() + alias.len() + path.len() + package.name.len(),
                    )?;
                    match binding {
                        BindingValue::Namespace(child) => {
                            let target = program.modules[*child].package;
                            if owner == program.root && target != owner {
                                packages[target]
                                    .namespace
                                    .get_or_insert_with(|| format!("{path}::{prefix}{alias}"));
                            }
                            pending.push((*child, format!("{prefix}{alias}::")));
                        }
                        BindingValue::Symbol(symbol)
                            if owner != program.root
                                && matches!(
                                    symbol.node.kind(),
                                    K::TypeAlias | K::Struct | K::Enum | K::Tokens
                                ) =>
                        {
                            symbols.push((owner, path.clone(), format!("{prefix}{alias}"), symbol));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    Some((packages, symbols))
}

fn nominal_id(program: &LinkedProgram, origin: Origin, name: &str) -> String {
    let mut hash = Blake3Hasher::new();
    if let Some((package, path)) = program.module_location(origin.0) {
        hash.update(package.instance.as_bytes());
        hash.update(b"/");
        hash.update(path.as_bytes());
    }
    hash.update(b"::");
    hash.update(name.rsplit("::").next().unwrap_or(name).as_bytes());
    format!("@{}", digest_hex(hash))
}

impl ApiTypes {
    fn label(
        &mut self,
        program: &LinkedProgram,
        types: &Types,
        ty: Ty,
        non_percent: bool,
    ) -> String {
        types.interface_type(
            ty,
            non_percent,
            |origin, name| {
                self.declarations
                    .entry(origin)
                    .or_insert_with(|| nominal_id(program, origin, name))
                    .clone()
            },
            &mut self.graph,
        )
    }

    fn declaration(&mut self, program: &LinkedProgram, origin: Origin, name: &str) -> String {
        self.declarations
            .entry(origin)
            .or_insert_with(|| nominal_id(program, origin, name))
            .clone()
    }
}

#[derive(Debug)]
pub(super) struct CheckedParameter {
    pub(super) ty: Ty,
    pub(super) non_percent: bool,
    pub(super) direction: ParameterDirection,
    pub(super) has_default: bool,
    pub(super) fingerprint: Option<DefaultFingerprint>,
}

#[derive(Debug, Default)]
pub(super) struct ComponentSignature {
    pub(super) arity: usize,
    pub(super) parameters: BTreeMap<String, CheckedParameter>,
    pub(super) outputs: BTreeMap<String, (Ty, bool)>,
    pub(super) events: BTreeMap<String, (PortArguments, Option<Ty>)>,
    pub(super) port_order: Vec<(String, EntryPortKind)>,
}

pub(super) fn parameter_direction(param: &ast::Param) -> ParameterDirection {
    match param.mode() {
        ast::ParamMode::Inout => ParameterDirection::Inout,
        ast::ParamMode::RequiredInout => ParameterDirection::RequiredInout,
        ast::ParamMode::Input | ast::ParamMode::RootProps => ParameterDirection::In,
    }
}

impl CheckedParameter {
    fn project(
        &self,
        program: &LinkedProgram,
        types: &Types,
        api: &mut ApiTypes,
    ) -> LibraryParameter {
        LibraryParameter {
            ty: api.label(program, types, self.ty, self.non_percent),
            direction: self.direction,
            has_default: self.has_default,
            default_fingerprint: self
                .fingerprint
                .as_ref()
                .map(|fingerprint| fingerprint.project(api)),
        }
    }
}

#[derive(Default)]
pub(super) struct InterfaceContracts {
    slots: BTreeMap<Origin, BTreeMap<String, SlotContract>>,
    generic_events: BTreeMap<Origin, BTreeMap<String, Vec<EventField>>>,
    generic_event_abi: BTreeMap<Origin, crate::semver_check::EventSignatures>,
    types: ApiTypes,
    slot_types: BTreeMap<Origin, ApiTypes>,
}

impl InterfaceContracts {
    pub(super) fn record_generic_events(&mut self, checker: &Checker<'_>, owners: &BTreeSet<u16>) {
        for ((id, name), fields) in &checker.events {
            let Some(owner) = checker
                .checked
                .owners
                .get(usize::from(*id))
                .filter(|_| owners.contains(id))
            else {
                continue;
            };
            let origin = (owner.module, owner.node.range().start);
            let types = &checker.checked.types;
            self.generic_event_abi
                .entry(origin)
                .or_default()
                .insert(name.clone(), event_abi(fields, types));
            self.generic_events.entry(origin).or_default().insert(
                name.clone(),
                fields
                    .iter()
                    .map(|(name, ty)| EventField {
                        name: name.clone(),
                        ty: self.types.label(checker.program, types, *ty, false),
                    })
                    .collect(),
            );
        }
    }

    pub(super) fn record_slot(
        &mut self,
        checker: &Checker<'_>,
        owner: &Owner,
        signature: &SlotSignature,
        slot: &SlotContract,
    ) {
        let mut slot = slot.clone();
        let origin = (owner.module, owner.node.range().start);
        let types = self.slot_types.entry(origin).or_default();
        for ((_, ty), field) in signature
            .fields
            .iter()
            .filter(|(name, _)| name.is_some())
            .zip(&mut slot.fields)
        {
            if let Some(ty) = ty {
                field.ty = types.label(checker.program, &checker.checked.types, *ty, false);
            }
        }
        self.slots
            .entry(origin)
            .or_default()
            .insert(slot.name.clone(), slot);
    }
}

fn event_abi(fields: &PortArguments, types: &Types) -> Vec<(Option<String>, u64)> {
    fields
        .iter()
        .map(|(name, ty)| (name.clone(), types.abi_hash(*ty)))
        .collect()
}

fn module_name(program: &LinkedProgram, module: usize) -> Option<String> {
    program
        .module_location(module)
        .map(|(package, path)| format!("{}/{path}", package.instance))
}

impl Checker<'_> {
    pub(super) fn reflect_public_interface(
        &mut self,
        components: &ComponentContracts,
        contracts: InterfaceContracts,
    ) -> PublicInterfaceModel {
        // Signature-only checking can instantiate types and resolve values that the
        // runtime never uses. Keep its DAGs, ports and resource usage out of the image.
        let mut reflection = Self::new(
            self.program,
            self.fs,
            self.profile,
            self.catalogs,
            self.role,
            self.active_modules.clone(),
            std::mem::take(&mut self.checked.structure),
        );
        let emitted_types = self.checked.types.len();
        reflection.checked.types = std::mem::take(&mut self.checked.types);
        reflection.globals = std::mem::take(&mut self.globals);
        reflection.interface_parameters = std::mem::take(&mut self.interface_parameters);
        reflection.interface_defaults = std::mem::take(&mut self.interface_defaults);
        let model = reflection.public_interface(components, contracts, &self.checked.tokens);
        self.checked.structure = reflection.checked.structure;
        self.checked.types = reflection.checked.types;
        self.checked.types.truncate(emitted_types);
        self.diagnostics.append(&mut reflection.diagnostics);
        model
    }

    fn public_interface(
        &mut self,
        components: &ComponentContracts,
        mut contracts: InterfaceContracts,
        tokens: &TokenTables,
    ) -> PublicInterfaceModel {
        let root = &self.program.packages[self.program.root];
        let mut model = PublicInterfaceModel::for_program(self.program);
        let mut pending = BTreeSet::new();
        let mut symbols = BTreeMap::new();
        for path in root.manifest.exports.keys() {
            if let Some(facade) = self.program.exported_module(self.program.root, path) {
                let exports = self.api_exports(
                    facade,
                    &mut model,
                    &mut contracts,
                    &mut symbols,
                    &mut pending,
                    tokens,
                );
                model.exports.insert(path.clone(), exports);
            }
        }
        if self.role == PackageRole::App
            && let Some(entry) = root.entry.filter(|entry| {
                Some(*entry) != self.program.exported_module(self.program.root, ".")
            })
        {
            model.app_entry_fallback = Some(self.api_exports(
                entry,
                &mut model,
                &mut contracts,
                &mut symbols,
                &mut pending,
                tokens,
            ));
        }
        while let Some(module) = pending.pop_first() {
            if let Some(identity) = module_name(self.program, module)
                && !model.namespaces.contains_key(&identity)
            {
                let bindings = self.api_exports(
                    module,
                    &mut model,
                    &mut contracts,
                    &mut symbols,
                    &mut pending,
                    tokens,
                );
                model.namespaces.insert(identity, bindings);
            }
        }
        for (&origin, names) in &self.checked.structure.entries {
            for name in names
                .iter()
                .filter(|name| self.checked.structure.public_entries.contains(*name))
            {
                model.mounts.insert(name.clone(), origin);
                model.components.entry(origin).or_default();
            }
        }
        for &origin in self.checked.structure.root_entry_names.keys() {
            model.components.entry(origin).or_default();
        }
        let mut facade_inputs = BTreeMap::new();
        let mut declarations = std::mem::take(&mut self.interface_parameters);
        for (&origin, interface) in &mut model.components {
            // Uninstantiated generics still have a signature in symbolic declaration scope.
            let signature = declarations.remove(&origin).or_else(|| {
                let component = ast::Component::cast(declaration(self.program, origin)?)?;
                Some(self.component_signature(origin, &component))
            });
            let Some(ComponentSignature {
                arity,
                parameters,
                outputs,
                events,
                port_order,
            }) = signature
            else {
                continue;
            };
            if self.role == PackageRole::App && arity == 0 {
                facade_inputs.insert(
                    origin,
                    parameters
                        .iter()
                        .map(|(name, p)| (name.clone(), p.ty))
                        .collect(),
                );
            }
            if let Some(names) = self.checked.structure.entries.get(&origin) {
                for entry in names
                    .iter()
                    .filter(|name| model.mounts.get(*name) == Some(&origin))
                {
                    for (name, parameter) in &parameters {
                        model.entry_parameter_types.record(
                            (entry.clone(), name.clone()),
                            parameter.ty,
                            &self.checked.types,
                        );
                    }
                }
            }
            if let Some(names) = self.checked.structure.root_entry_names.get(&origin) {
                for (port, kind) in port_order {
                    let (ty, flags) = match kind {
                        EntryPortKind::CompParam => {
                            let parameter = &parameters[&port];
                            let required = parameter.direction.required(parameter.has_default);
                            let inout = parameter.direction != ParameterDirection::In;
                            let flags = (u8::from(required) * ENTRY_PORT_FLAG_REQUIRED)
                                | (u8::from(inout) * ENTRY_PORT_FLAG_INOUT);
                            (Some(parameter.ty), flags)
                        }
                        EntryPortKind::Out => (outputs.get(&port).map(|&(ty, _)| ty), 0),
                        EntryPortKind::Event => (events.get(&port).and_then(|(_, ty)| *ty), 0),
                    };
                    let desc = EntryPortDesc {
                        comp_name_hash: 0,
                        port_name_hash: 0,
                        type_layout_hash: ty.map_or(0, |ty| self.checked.types.abi_hash(ty)),
                        port_kind: kind,
                        flags,
                        port_id: 0,
                    };
                    for name in names {
                        model.entry_ports.insert((name.clone(), port.clone()), desc);
                    }
                }
            }
            let contract = components
                .get(self.path(origin.0))
                .and_then(|file| file.get(&origin.1));
            let slots = contracts.slots.remove(&origin).unwrap_or_default();
            if let Some(types) = contracts.slot_types.remove(&origin) {
                contracts.types.declarations.extend(types.declarations);
                contracts.types.graph.nodes.extend(types.graph.nodes);
            }
            let types = &mut contracts.types;
            let signatures = contracts
                .generic_event_abi
                .remove(&origin)
                .unwrap_or_else(|| {
                    events
                        .iter()
                        .map(|(name, (fields, _))| {
                            (name.clone(), event_abi(fields, &self.checked.types))
                        })
                        .collect()
                });
            model.event_abi.insert(origin, signatures);
            *interface = PublicEntryInterface {
                type_parameters: arity,
                parameters: parameters
                    .into_iter()
                    .map(|(name, parameter)| {
                        (
                            name,
                            parameter.project(self.program, &self.checked.types, types),
                        )
                    })
                    .collect(),
                outputs: outputs
                    .into_iter()
                    .map(|(name, (ty, non_percent))| {
                        (
                            name,
                            types.label(self.program, &self.checked.types, ty, non_percent),
                        )
                    })
                    .collect(),
                events: contracts.generic_events.remove(&origin).unwrap_or_else(|| {
                    events
                        .into_iter()
                        .map(|(name, (fields, _))| {
                            (
                                name,
                                fields
                                    .into_iter()
                                    .map(|(name, ty)| EventField {
                                        name,
                                        ty: types.label(
                                            self.program,
                                            &self.checked.types,
                                            ty,
                                            false,
                                        ),
                                    })
                                    .collect(),
                            )
                        })
                        .collect()
                }),
                slots,
                parts: contract.map_or_else(BTreeMap::new, |contract| contract.parts.clone()),
                root_capability_mask: contract.and_then(|contract| contract.root_capability_mask),
                single_flow_root: self.checked.structure.single_flow_roots.contains(&origin),
                forwarded_root: None,
            };
        }
        model.record_forwarding(self.program, &self.checked.structure);
        if self.role == PackageRole::App {
            let mut inputs = std::mem::take(&mut model.entry_parameter_types);
            inputs.record_facades(&model, &facade_inputs, &self.checked.types);
            model.entry_parameter_types = inputs;
        }
        // A declaration can refer back to itself through a list or a nominal argument.
        // Remove the pending ID before visiting its definition and publish each body once.
        let mut dependencies = None;
        let mut visited = BTreeSet::new();
        while let Some((origin, id)) = contracts.types.declarations.pop_first() {
            if !visited.insert(origin) {
                continue;
            }
            if let Some(node) = declaration(self.program, origin)
                && let Some(identity) = module_name(self.program, origin.0)
                && let Some(symbol) =
                    self.library_symbol(origin.0, &node, &mut contracts.types, tokens)
            {
                model
                    .provenance
                    .insert(id.clone(), format!("{identity}::{}", decl_name(&node)));
                let owner = self.program.modules[origin.0].package;
                if self.role == PackageRole::Library && owner != self.program.root {
                    let index = dependencies
                        .get_or_insert_with(|| self.dependency_exports(&mut model, tokens));
                    let bindings = index.bindings.remove(&origin).unwrap_or_default();
                    // An alias can introduce additional nominal arguments. Publish their
                    // graph only when the alias is reachable from a public signature.
                    for (_, _, _, alias) in &bindings {
                        if let Some((_, ty)) = alias
                            && let Some(api) = index.aliases.remove(ty)
                        {
                            contracts.types.declarations.extend(api.declarations);
                            contracts.types.graph.nodes.extend(api.graph.nodes);
                        }
                    }
                    model
                        .dependency_exports
                        .insert(id.clone(), DependencyIdentity { owner, bindings });
                }
                model.nominal_types.insert(id, symbol);
            }
        }
        model.types = contracts.types.graph;
        model
    }

    fn dependency_exports(
        &mut self,
        model: &mut PublicInterfaceModel,
        tokens: &TokenTables,
    ) -> DependencyIndex {
        let mut index = DependencyIndex::default();
        let mut budget = crate::public_interface::MAX_FACADE_NAME_BYTES;
        let Some((packages, bindings)) = dependency_facades(self.program, &mut budget) else {
            model.truncated_dependency_exports = true;
            return index;
        };
        model.dependency_packages = packages;
        let mut resolved = BTreeMap::new();
        for (provider, path, name, symbol) in bindings {
            let origin = (symbol.module, symbol.node.range().start);
            if symbol.node.kind() != K::TypeAlias {
                index
                    .bindings
                    .entry(origin)
                    .or_default()
                    .insert((provider, path, name, None));
                continue;
            }
            let (arity, ty, origins) = resolved.entry(origin).or_insert_with(|| {
                let mut api = ApiTypes::default();
                let Some(LibrarySymbol::TypeAlias {
                    type_parameters,
                    ty,
                }) = self.library_symbol(symbol.module, &symbol.node, &mut api, tokens)
                else {
                    return (0, String::new(), Vec::new());
                };
                let origins = api.declarations.keys().copied().collect();
                index.aliases.insert(ty.clone(), api);
                (type_parameters, ty, origins)
            });
            for &target in origins.iter() {
                let Some(remaining) = budget.checked_sub(path.len() + name.len() + ty.len()) else {
                    model.truncated_dependency_exports = true;
                    return index;
                };
                budget = remaining;
                index.bindings.entry(target).or_default().insert((
                    provider,
                    path.clone(),
                    name.clone(),
                    Some((*arity, ty.clone())),
                ));
            }
        }
        index
    }

    fn component_signature(
        &mut self,
        (module, start): Origin,
        component: &ast::Component,
    ) -> ComponentSignature {
        let site = Site {
            module,
            owner: 0,
            reach: None,
            scope: Scope::Component,
            pseudo: false,
            scroll: false,
        };
        let mut signature = ComponentSignature::default();
        let mut env = Env::default();
        for (position, parameter) in component
            .type_params()
            .iter()
            .flat_map(ast::TypeParams::names)
            .enumerate()
        {
            let result =
                self.checked
                    .types
                    .schema_parameter(module, start, parameter.text(), position);
            if let Some(ty) = self.type_result(result, site, component.syntax()) {
                env.subst.insert(parameter.text().to_owned(), ty);
            }
            signature.arity += 1;
        }
        for parameter in component
            .parameters()
            .iter()
            .flat_map(ast::CompParams::parameters)
            .filter(|p| p.mode() != ast::ParamMode::RootProps)
        {
            let Some(annotation) = parameter.type_expr() else {
                continue;
            };
            let Some(ty) = self.ty(site, &annotation, &env) else {
                continue;
            };
            let source = parameter.default_value();
            let fingerprint = source
                .clone()
                .and_then(|source| self.check_default_for_interface(site, &env, source, ty));
            let name = decl_name(parameter.syntax());
            let Ok(slot) = u16::try_from(signature.parameters.len()) else {
                break;
            };
            signature.parameters.insert(
                name.clone(),
                CheckedParameter {
                    ty,
                    non_percent: self.interface_non_percent(site.module, &annotation, ty),
                    direction: parameter_direction(&parameter),
                    has_default: source.is_some(),
                    fingerprint,
                },
            );
            env.bind(name, load(ty, OP_LOAD_PARAM, slot, 0));
        }
        for item in component.items() {
            let node = item.syntax();
            if let Some(out) = ast::Out::cast(node.clone())
                && let Some(annotation) = out.type_expr()
                && let Some(ty) = self.ty(site, &annotation, &env)
            {
                signature.outputs.insert(
                    decl_name(node),
                    (ty, self.interface_non_percent(module, &annotation, ty)),
                );
            } else if let Some(event) = ast::Event::cast(node.clone())
                && let Some(fields) = self.payload_arguments(site, &env, event.payload())
            {
                signature.events.insert(decl_name(node), (fields, None));
            }
        }
        signature
    }

    pub(super) fn interface_non_percent(
        &self,
        module: usize,
        ty: &ast::TypeExpr,
        resolved: Ty,
    ) -> bool {
        types::base(resolved) == TY_LENGTH_ID && self.non_percent_type(module, ty.clone())
    }

    pub(super) fn record_interface_default(
        &mut self,
        site: Site,
        env: &Env,
        node: &SyntaxNode,
        source: ast::Expr,
        ty: Ty,
        value: Option<&Expr>,
    ) {
        if self.role != PackageRole::Mod
            && let Some(fingerprint) = self.fingerprint(env, source, ty, value)
        {
            self.interface_defaults
                .insert((site.module, node.range().start), fingerprint);
        }
    }

    fn api_exports(
        &mut self,
        module: usize,
        model: &mut PublicInterfaceModel,
        contracts: &mut InterfaceContracts,
        signatures: &mut BTreeMap<Origin, LibrarySymbol>,
        pending: &mut BTreeSet<usize>,
        tokens: &TokenTables,
    ) -> Bindings {
        self.program
            .public_bindings(module)
            .filter_map(|(alias, binding)| {
                let signature = match binding {
                    BindingValue::Symbol(symbol) => {
                        let origin = (symbol.module, symbol.node.range().start);
                        if symbol.node.kind() == K::Component {
                            model.components.entry(origin).or_default();
                            return Some((alias.to_owned(), InterfaceBinding::Component(origin)));
                        }
                        if matches!(symbol.node.kind(), K::Struct | K::Enum | K::Tokens) {
                            LibrarySymbol::Nominal {
                                id: contracts.types.declaration(
                                    self.program,
                                    origin,
                                    &decl_name(&symbol.node),
                                ),
                            }
                        } else {
                            match signatures.entry(origin) {
                                std::collections::btree_map::Entry::Occupied(entry) => {
                                    entry.into_mut()
                                }
                                std::collections::btree_map::Entry::Vacant(entry) => {
                                    entry.insert(self.library_symbol(
                                        symbol.module,
                                        &symbol.node,
                                        &mut contracts.types,
                                        tokens,
                                    )?)
                                }
                            }
                            .clone()
                        }
                    }
                    BindingValue::Namespace(module) => {
                        pending.insert(*module);
                        LibrarySymbol::Namespace {
                            module: module_name(self.program, *module)?,
                        }
                    }
                };
                Some((alias.to_owned(), InterfaceBinding::Symbol(signature)))
            })
            .collect()
    }

    fn library_symbol(
        &mut self,
        module: usize,
        node: &SyntaxNode,
        types: &mut ApiTypes,
        tokens: &TokenTables,
    ) -> Option<LibrarySymbol> {
        let site = Site {
            module,
            owner: 0,
            reach: None,
            scope: Scope::Component,
            pseudo: false,
            scroll: false,
        };
        let mut env = Env::default();
        let mut args = Vec::new();
        for (position, name) in ast::child::<ast::TypeParams>(node)
            .iter()
            .flat_map(ast::TypeParams::names)
            .enumerate()
        {
            let result = self.checked.types.schema_parameter(
                module,
                node.range().start,
                name.text(),
                position,
            );
            let ty = self.type_result(result, site, node)?;
            env.subst.insert(name.text().to_owned(), ty);
            args.push(ty);
        }
        let type_parameters = args.len();
        let api = match node.kind() {
            K::FnDecl => {
                let function = ast::FnDecl::cast(node.clone())?;
                let site = site.in_scope(Scope::Function);
                let mut parameters = Vec::new();
                for param in function.parameters()?.parameters() {
                    let name = param.binder()?.identifier()?.text().to_owned();
                    let parameter =
                        self.api_parameter(site, &mut env, &name, param.syntax(), types)?;
                    parameters.push(NamedLibraryParameter { name, parameter });
                }
                LibrarySymbol::Function {
                    type_parameters,
                    parameters,
                    returns: self
                        .api_type(site, &env, &function.return_type()?, types)?
                        .0,
                }
            }
            K::ConstDecl | K::PureAlias => {
                let ty = if let Some(ty) = ast::child::<ast::TypeExpr>(node) {
                    self.api_type(site, &env, &ty, types)?.0
                } else {
                    let value = self.global(site, module, node)?;
                    types.label(self.program, &self.checked.types, value.ty, false)
                };
                LibrarySymbol::Constant { ty }
            }
            K::ContextDecl => LibrarySymbol::Context {
                value: self
                    .api_input(site.in_scope(Scope::Const), &env, node, types)?
                    .0,
            },
            K::Struct => {
                let decl = ast::Struct::cast(node.clone())?;
                let mut fields = BTreeMap::new();
                for field in decl.fields() {
                    fields.insert(
                        key(&field.key()?),
                        self.api_input(site.in_scope(Scope::Const), &env, field.syntax(), types)?
                            .0,
                    );
                }
                LibrarySymbol::Struct {
                    type_parameters,
                    fields,
                }
            }
            K::Enum | K::TypeAlias => {
                let result = self
                    .checked
                    .types
                    .declaration(self.program, module, node, &args);
                let ty = self.type_result(result, site, node)?;
                if node.kind() == K::Enum {
                    let nominal = self.checked.types.get(ty)?;
                    let variants = nominal
                        .members
                        .iter()
                        .enumerate()
                        .map(|(index, (name, ty))| {
                            let payload = u16::try_from(index)
                                .ok()
                                .filter(|index| !nominal.units.contains(index))
                                .map(|_| {
                                    types.label(self.program, &self.checked.types, *ty, false)
                                });
                            (name.clone(), payload)
                        })
                        .collect();
                    LibrarySymbol::Enum {
                        type_parameters,
                        variants,
                    }
                } else {
                    LibrarySymbol::TypeAlias {
                        type_parameters,
                        ty: self
                            .api_type(
                                site,
                                &env,
                                &ast::TypeAlias::cast(node.clone())?.type_expr()?,
                                types,
                            )?
                            .0,
                    }
                }
            }
            K::Tokens => {
                let schema = tokens.definitions.get(&(module, node.range().start))?;
                LibrarySymbol::Tokens {
                    fields: schema
                        .fields
                        .iter()
                        .map(|(name, field)| {
                            (
                                name.clone(),
                                types.label(self.program, &self.checked.types, field.ty, false),
                            )
                        })
                        .collect(),
                }
            }
            K::Theme => {
                let theme = ast::Theme::cast(node.clone())?;
                let schema_name = name(&theme.schema()?);
                let schema = self.resolve_schema(site, &schema_name, node)?;
                let declaration = declaration(self.program, schema)?;
                LibrarySymbol::Theme {
                    schema: types.declaration(self.program, schema, &decl_name(&declaration)),
                }
            }
            K::Skin => {
                let skin = ast::Skin::cast(node.clone())?;
                let mut parameters = Vec::new();
                for param in skin.parameters() {
                    let name = decl_name(param.syntax());
                    let parameter = self.api_parameter(
                        site.in_scope(Scope::Skin),
                        &mut env,
                        &name,
                        param.syntax(),
                        types,
                    )?;
                    parameters.push(NamedLibraryParameter { name, parameter });
                }
                LibrarySymbol::Skin { parameters }
            }
            _ => LibrarySymbol::Other {
                declaration: format!("{:?}", node.kind()),
            },
        };
        Some(api)
    }

    fn api_type(
        &mut self,
        site: Site,
        env: &Env,
        source: &ast::TypeExpr,
        types: &mut ApiTypes,
    ) -> Option<(String, Ty)> {
        let result = self
            .checked
            .types
            .resolve(self.program, site.module, source, &env.subst);
        let ty = self.type_result(result, site, source.syntax())?;
        let non_percent = self.interface_non_percent(site.module, source, ty);
        let label = types.label(self.program, &self.checked.types, ty, non_percent);
        Some((label, ty))
    }

    fn api_parameter(
        &mut self,
        site: Site,
        env: &mut Env,
        name: &str,
        node: &SyntaxNode,
        types: &mut ApiTypes,
    ) -> Option<LibraryParameter> {
        let (parameter, ty) = self.api_input(site, env, node, types)?;
        let slot = match env.locals.get(name).map(|local| &local.value.kind) {
            Some(ExprKind::Load { a, .. }) => *a,
            _ => u16::try_from(env.locals.len()).ok()?,
        };
        env.bind(name.to_owned(), load(ty, OP_LOAD_PARAM, slot, 0));
        Some(parameter)
    }

    fn api_input(
        &mut self,
        site: Site,
        env: &Env,
        node: &SyntaxNode,
        types: &mut ApiTypes,
    ) -> Option<(LibraryParameter, Ty)> {
        let (ty, resolved) =
            self.api_type(site, env, &ast::child::<ast::TypeExpr>(node)?, types)?;
        let default = ast::child::<ast::Expr>(node);
        let parameter = LibraryParameter {
            ty,
            direction: ParameterDirection::In,
            has_default: default.is_some(),
            default_fingerprint: default.and_then(|source| {
                if self.checked.types.taint(resolved) != Taint::Public {
                    return None;
                }
                if let Some(checked) = self
                    .interface_defaults
                    .get(&(site.module, node.range().start))
                {
                    Some(checked.project(types))
                } else {
                    self.check_default_for_interface(site, env, source, resolved)
                        .map(|checked| checked.project(types))
                }
            }),
        };
        Some((parameter, resolved))
    }

    fn check_default_for_interface(
        &mut self,
        site: Site,
        env: &Env,
        source: ast::Expr,
        ty: Ty,
    ) -> Option<DefaultFingerprint> {
        // Uninstantiated generic declarations can require more concrete type information
        // to fold a default. The checked expression is recorded when available.
        let diagnostics = self.diagnostics.len();
        if self.checked.resources.locales.is_empty() {
            self.load_resources();
            self.diagnostics.truncate(diagnostics);
        }
        let value = self.expr(site, env, source.clone(), Some(ty));
        let failed = self
            .diagnostics
            .drain(diagnostics..)
            .any(|d| d.severity == Severity::Error);
        self.fingerprint(env, source, ty, if failed { None } else { value.as_ref() })
    }

    pub(super) fn fingerprint(
        &self,
        env: &Env,
        source: ast::Expr,
        ty: Ty,
        value: Option<&Expr>,
    ) -> Option<DefaultFingerprint> {
        if self.checked.types.taint(ty) != Taint::Public {
            return None;
        }
        let source = structure::ungroup(source)?;
        Some(DefaultFingerprint {
            syntax: syntax_digest(source.syntax()),
            checked: value.and_then(|value| {
                let mut value = value.clone();
                fold_default(&mut value, &self.checked.types);
                expression_digest(&value, self, env)
            }),
        })
    }
}

fn declaration(program: &LinkedProgram, (module, start): Origin) -> Option<SyntaxNode> {
    program
        .modules
        .get(module)?
        .ast
        .syntax()
        .children()
        .find(|node| node.range().start == start)
}

#[derive(Debug)]
pub(super) struct DefaultFingerprint {
    syntax: String,
    checked: Option<CheckedDigest>,
}

#[derive(Debug)]
struct CheckedDigest {
    value: String,
    nominals: Vec<(Origin, String)>,
    symbolic: bool,
}

impl DefaultFingerprint {
    fn project(&self, api: &mut ApiTypes) -> String {
        let Some(checked) = &self.checked else {
            return format!("v3:{}:expression-only", self.syntax);
        };
        let mut value = format!("v3:{}:{}", self.syntax, checked.value);
        for (origin, id) in &checked.nominals {
            api.declarations
                .entry(*origin)
                .or_insert_with(|| id.clone());
            value.push_str(id);
        }
        if checked.symbolic {
            value.push_str("-expression-only");
        }
        value
    }
}

fn fold_default(value: &mut Expr, types: &Types) {
    value.for_each_child_mut(|child| fold_default(child, types));
    let folded = match &value.kind {
        ExprKind::Branch { condition, yes, no } => scalar(condition).map(|condition| {
            *if condition != 0 {
                yes.clone()
            } else {
                no.clone()
            }
        }),
        ExprKind::Coalesce { left, right } if left.ty == TY_NULL_LITERAL => Some(*right.clone()),
        ExprKind::Coalesce { left, .. } if scalar(left).is_some() || text(left).is_some() => {
            Some(*left.clone())
        }
        ExprKind::Unary {
            opcode: OP_PURE_ARITH,
            mode,
            value: operand,
        } => tokens::fold_unary(*mode, operand).map(|bits| constant(value.ty, bits)),
        ExprKind::Binary {
            opcode,
            mode,
            left,
            right,
        } => tokens::fold_binary(value.ty, *opcode, *mode, left, right)
            .map(|bits| constant(value.ty, bits)),
        ExprKind::Apply { opcode, mode, args } => {
            tokens::fold_apply(value.ty, *opcode, *mode, args)
        }
        _ => None,
    };
    if let Some(folded) = folded {
        *value = folded;
    }
    if let ExprKind::Composite { slots } = &mut value.kind
        && let Some(fields) = named_fields(types, value.ty)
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

fn expression_digest(value: &Expr, checker: &Checker<'_>, env: &Env) -> Option<CheckedDigest> {
    let types = &checker.checked.types;
    let program = checker.program;
    let mut hash = Blake3Hasher::new();
    let mut nominals = Vec::new();
    let mut symbolic = false;
    for item in value.preorder() {
        if let Some(nominal) = types.get(item.ty)
            && let Some(origin) = nominal.origin
        {
            nominals.push((origin, nominal_id(program, origin, &nominal.name)));
        }
        match &item.kind {
            ExprKind::Constant(Constant::Bits(bits)) => {
                hash.update(b"bits");
                // Scalar constants use the frozen built-in type IDs, including the null literal.
                hash.update(&item.ty.to_le_bytes());
                hash.update(&bits.to_le_bytes());
            }
            ExprKind::Constant(Constant::Asset { origin, .. }) => {
                hash.update(b"asset");
                hash.update(&[origin.kind]);
                hash_text(&mut hash, &program.packages.get(origin.package)?.instance);
                hash_text(&mut hash, &origin.path);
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
            ExprKind::Load { opcode, a, b } => {
                symbolic = true;
                hash_load(&mut hash, checker, env, *opcode, *a, *b);
            }
            ExprKind::Unary {
                opcode,
                mode,
                value,
            } => {
                hash.update(b"unary");
                hash.update(&[*opcode]);
                if *opcode == OP_IS_VARIANT {
                    hash_text(&mut hash, variant_name(types, value.ty, *mode)?);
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
                if *opcode == OP_LOAD_I18N && *mode != resources::INPUT_PROMPT_ID {
                    symbolic = true;
                    let message = checker.checked.resources.messages.get(usize::from(*mode));
                    hash_text(&mut hash, message.map_or("", |message| &message.key));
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
                let receiver_ty = types.secret_inner(receiver.ty).unwrap_or(receiver.ty);
                if let Some((name, _)) = types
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
                if let Some(fields) = named_fields(types, item.ty) {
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
                hash_text(&mut hash, variant_name(types, item.ty, *variant)?);
                hash.update(&[u8::from(payload.is_some())]);
            }
            ExprKind::VariantPayload {
                value,
                variant,
                index,
            } => {
                hash.update(b"variant-payload");
                hash_text(&mut hash, variant_name(types, value.ty, *variant)?);
                hash.update(&index.to_le_bytes());
            }
            ExprKind::Format(parts) => {
                hash.update(b"format");
                hash.update(&(parts.len() as u64).to_le_bytes());
                for (_, precision) in parts {
                    hash.update(&[u8::from(precision.is_some()), precision.unwrap_or_default()]);
                }
            }
            ExprKind::Rich(spans) => {
                hash.update(b"rich");
                hash.update(&(spans.len() as u64).to_le_bytes());
            }
            ExprKind::RichList(_) => hash.update(b"rich-list"),
        }
    }
    Some(CheckedDigest {
        value: digest_hex(hash),
        nominals,
        symbolic,
    })
}

fn variant_name(types: &Types, ty: Ty, variant: u16) -> Option<&str> {
    let (name, _) = types.get(ty)?.members.get(usize::from(variant))?;
    Some(name)
}

fn hash_load(
    hash: &mut Blake3Hasher,
    checker: &Checker<'_>,
    env: &Env,
    opcode: u8,
    a: u16,
    b: u16,
) {
    match opcode {
        OP_LOAD_PARAM | OP_IS_PROVIDED => {
            hash.update(if opcode == OP_LOAD_PARAM {
                b"parameter"
            } else {
                b"channel"
            });
            let binding = env.locals.iter().find(|(_, local)| {
                if opcode == OP_IS_PROVIDED {
                    local.channel == Some(a)
                } else {
                    matches!(local.value.kind, ExprKind::Load { opcode: OP_LOAD_PARAM, a: slot, .. } if slot == a)
                }
            });
            hash_text(hash, binding.map_or("", |(name, _)| name));
        }
        _ => {
            hash.update(b"load");
            hash.update(&[opcode]);
            // Built-in query operands are fixed by the wire ABI. Other slots
            // are local to a build, so use their declaration or token names.
            match (opcode, a) {
                (
                    OP_LOAD_CONTAINER | OP_LOAD_SCROLL_PROGRESS | OP_LOAD_SCROLL_CAN_SCROLL
                    | OP_LOAD_PSEUDO_STATE,
                    _,
                )
                | (OP_LOAD_TOKEN, 0 | 1) => {
                    hash.update(&a.to_le_bytes());
                    hash.update(&b.to_le_bytes());
                }
                (OP_LOAD_TOKEN, _) => {
                    if let Some((origin, schema)) = checker.checked.tokens.definitions.iter().find(|(_, schema)| schema.id == Some(a))
                        && let Some((key, _)) = schema.fields.iter().find(|(_, slot)| slot.id == b)
                        && let Some(module) = module_name(checker.program, origin.0)
                    {
                        hash_text(hash, &module);
                        hash_text(hash, &schema.name);
                        hash_text(hash, key);
                    }
                }
                (OP_LOAD_EXTERN | OP_LOAD_STATE | OP_LOAD_CONTEXT, _) => {
                    if let Some((&origin, _)) = checker.globals.iter().find(|(_, value)| {
                        matches!(value.kind, ExprKind::Load { opcode: op, a: slot, b: aux } if (op, slot, aux) == (opcode, a, b))
                    }) && let Some(module) = module_name(checker.program, origin.0)
                        && let Some(node) = declaration(checker.program, origin)
                    {
                        hash_text(hash, &module);
                        hash_text(hash, &decl_name(&node));
                    }
                }
                _ => {}
            }
        }
    }
}

fn hash_text(hash: &mut Blake3Hasher, text: &str) {
    hash.update(&(text.len() as u64).to_le_bytes());
    hash.update(text.as_bytes());
}

fn syntax_digest(node: &SyntaxNode) -> String {
    fn hash_node(node: &SyntaxNode, hash: &mut Blake3Hasher) {
        use fret_syntax::SyntaxElement;
        // Category names survive changes to the numeric syntax enum discriminants.
        hash.update(format!("({:?}:", node.kind()).as_bytes());
        for child in node.children_with_tokens() {
            match child {
                SyntaxElement::Node(node) => hash_node(&node, hash),
                SyntaxElement::Token(token) if !token.kind().is_trivia() => {
                    let text = token.text();
                    let decoded = matches!(token.kind(), K::String | K::Raw)
                        .then(|| fret_syntax::decode_string_literal(text))
                        .flatten();
                    let kind = if decoded.is_some() {
                        K::String
                    } else {
                        token.kind()
                    };
                    hash.update(format!("t{kind:?}:").as_bytes());
                    let text = decoded.as_deref().unwrap_or(text);
                    hash.update(&(text.len() as u64).to_le_bytes());
                    hash.update(text.as_bytes());
                }
                SyntaxElement::Token(_) => {}
            }
        }
        hash.update(b")");
    }
    let mut hash = Blake3Hasher::new();
    hash_node(node, &mut hash);
    digest_hex(hash)
}

#[cfg(test)]
mod tests {
    use super::dependency_facades;
    use crate::{MemoryPackageFs, linker};

    #[test]
    fn green_default_digests_match_the_ungrouped_public_syntax() -> Result<(), &'static str> {
        use crate::hir::{self, ExactDigest};
        use fret_syntax::SyntaxKind as K;
        for expr in [
            r#"(("a\nb"))"#,
            r##"r#"plain"#"##,
            r#"(f"{{x}} {value}")"#,
            "([1, 2,])",
        ] {
            let parsed = fret_syntax::parse(&format!(
                "@fret(1)\nexport fn show(value: Int, title: String = {expr}) -> String = title"
            ));
            assert!(parsed.is_ok(), "{expr} {:?}", parsed.diagnostics());
            let root = parsed.root();
            let default = root
                .descendants()
                .find(|n| matches!(n.kind(), K::LiteralExpr | K::FmtString | K::ListExpr))
                .ok_or("missing expression")?;
            let lower = hir::lower(parsed.cursor()).map_err(|_| "lowering")?;
            let digest = lower
                .hir
                .bodies()
                .first()
                .ok_or("missing body")?
                .as_ref()
                .exact()
                .iter()
                .find_map(|d| match d {
                    ExactDigest::PublicDefault(_, bytes) => Some(bytes),
                    _ => None,
                })
                .ok_or("missing default")?;
            let actual = digest
                .iter()
                .take(16)
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            assert_eq!(super::syntax_digest(&default), actual, "{expr}");
        }
        Ok(())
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
        let linked = linker::link(&fs, "root", None);
        let program = linked.program.ok_or("missing linked test program")?;
        let mut remaining = 1024;
        let (_, symbols) =
            dependency_facades(&program, &mut remaining).ok_or("test facade exceeded budget")?;
        assert_eq!(symbols.len(), 1);
        let cost = 1024 - remaining;
        for (mut budget, complete) in [
            (cost - 1, false),
            (cost, true),
            (cost + 1, true),
            (cost * 2, true),
        ] {
            assert_eq!(
                dependency_facades(&program, &mut budget).is_some(),
                complete
            );
        }
        Ok(())
    }
}
