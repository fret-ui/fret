//! Collects checked signatures and projects linker bindings into the public interface.

use super::*;
use crate::{
    EventField, LibraryParameter, LibrarySymbol, NamedLibraryParameter, ParameterDirection,
    PublicEntryInterface, PublicInterfaceModel, PublicTypeGraph, SlotContract,
    linker::BindingValue,
    public_interface::{Bindings, InterfaceBinding, Origin, digest_hex},
};

#[derive(Default)]
struct ApiTypes {
    declarations: BTreeMap<Origin, String>,
    graph: PublicTypeGraph,
}

fn nominal_id(program: &LinkedProgram, origin: Origin, name: &str) -> String {
    let mut hash = Blake3Hasher::new();
    if let Some((package, path)) = program.module_identity(origin.0) {
        hash.update(package.as_bytes());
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
    types: ApiTypes,
    slot_types: BTreeMap<Origin, ApiTypes>,
}

impl InterfaceContracts {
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

fn module_name(program: &LinkedProgram, module: usize) -> Option<String> {
    program
        .module_identity(module)
        .map(|(package, path)| format!("{package}/{path}"))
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
        if let Some(entry) = root.entry.filter(|_| !model.exports.contains_key(".")) {
            let exports = self.api_exports(
                entry,
                &mut model,
                &mut contracts,
                &mut symbols,
                &mut pending,
                tokens,
            );
            model.exports.insert(".".into(), exports);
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
                events: events
                    .into_iter()
                    .map(|(name, (fields, _))| {
                        (
                            name,
                            fields
                                .into_iter()
                                .map(|(name, ty)| EventField {
                                    name,
                                    ty: types.label(self.program, &self.checked.types, ty, false),
                                })
                                .collect(),
                        )
                    })
                    .collect(),
                slots,
                parts: contract.map_or_else(BTreeMap::new, |contract| contract.parts.clone()),
                root_capability_mask: contract.and_then(|contract| contract.root_capability_mask),
                single_flow_root: self.checked.structure.single_flow_roots.contains(&origin),
                forwarded_root: None,
            };
        }
        model.record_forwarding(self.program, &self.checked.structure);
        // A declaration can refer back to itself through a list or a nominal argument.
        // Remove the pending ID before visiting its definition and publish each body once.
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
                model.nominal_types.insert(id, symbol);
            }
        }
        model.types = contracts.types.graph;
        model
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
        let mut enums = Vec::new();
        let digest = value
            .map(|value| tokens::fold(value.clone()))
            .and_then(|value| {
                value_digest(&value, &self.checked.types, self.program, &mut enums)
                    .or_else(|| parameter_digest(&value, env))
            });
        Some(DefaultFingerprint {
            syntax: syntax_digest(source.syntax()),
            digest,
            enums,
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
    digest: Option<String>,
    enums: Vec<(Origin, String)>,
}

impl DefaultFingerprint {
    fn project(&self, api: &mut ApiTypes) -> String {
        let mut value = format!(
            "v2:{}:{}",
            self.syntax,
            self.digest.as_deref().unwrap_or("expression-only")
        );
        for (origin, id) in &self.enums {
            api.declarations
                .entry(*origin)
                .or_insert_with(|| id.clone());
            value.push_str(id);
        }
        value
    }
}

fn value_digest(
    value: &Expr,
    types: &Types,
    program: &LinkedProgram,
    enums: &mut Vec<(Origin, String)>,
) -> Option<String> {
    let mut hash = Blake3Hasher::new();
    let mut declarations = Vec::new();
    for item in value.preorder() {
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
                hash.update(&(text.len() as u64).to_le_bytes());
                hash.update(text.as_bytes());
            }
            ExprKind::Composite { slots } => {
                hash.update(b"composite");
                hash.update(&(slots.len() as u64).to_le_bytes());
            }
            ExprKind::Wrap(_) => hash.update(b"wrap"),
            ExprKind::Enum { variant, payload } => {
                let nominal = types.get(item.ty)?;
                let (name, _) = nominal.members.get(usize::from(*variant))?;
                let origin = nominal.origin?;
                declarations.push((origin, nominal_id(program, origin, &nominal.name)));
                hash.update(b"enum");
                hash.update(&(name.len() as u64).to_le_bytes());
                hash.update(name.as_bytes());
                hash.update(&[u8::from(payload.is_some())]);
            }
            _ => return None,
        }
    }
    *enums = declarations;
    Some(digest_hex(hash))
}

fn parameter_digest(value: &Expr, env: &Env) -> Option<String> {
    let mut hash = None::<Blake3Hasher>;
    for item in value.preorder() {
        let ExprKind::Load {
            opcode: OP_LOAD_PARAM,
            a,
            ..
        } = item.kind
        else {
            continue;
        };
        let (name, _) = env.locals.iter().find(|(_, local)| {
            matches!(local.value.kind, ExprKind::Load { opcode: OP_LOAD_PARAM, a: slot, .. } if slot == a)
        })?;
        let hash = hash.get_or_insert_with(Blake3Hasher::new);
        hash.update(b"parameter");
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
    }
    hash.map(|hash| format!("{}-expression-only", digest_hex(hash)))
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
