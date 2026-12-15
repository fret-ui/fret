//! Projects linked exports and checked types into a source API snapshot.

use super::*;
use crate::{
    EventField, LibraryApiSnapshot, LibraryParameter, LibrarySymbol, NamedLibraryParameter,
    ParameterDirection, SlotContract, linker::BindingValue,
};

type Origin = (usize, u32);
// An origin is unique within this linked program only. Never compare IDs across builds.
pub(super) fn node_id((module, offset): Origin) -> String {
    format!("@{module}_{offset}")
}
type Exports = BTreeMap<String, LibrarySymbol>;

#[derive(Default)]
struct ApiTypes {
    declarations: BTreeSet<Origin>,
    truncated: bool,
}

impl ApiTypes {
    fn label(&mut self, types: &Types, ty: Ty) -> String {
        types
            .api_type_label(ty, &mut self.declarations)
            .unwrap_or_else(|| {
                self.truncated = true;
                "...".to_owned()
            })
    }
}

#[derive(Default)]
pub(super) struct LibraryContracts {
    slots: BTreeMap<Origin, BTreeMap<String, SlotContract>>,
    types: ApiTypes,
    slot_types: BTreeMap<Origin, ApiTypes>,
}

impl LibraryContracts {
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
                field.ty = types.label(&checker.checked.types, *ty);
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
    pub(super) fn library_api(
        &mut self,
        components: &ComponentContracts,
        mut library: LibraryContracts,
    ) -> Option<LibraryApiSnapshot> {
        let root = self.program.packages.get(self.program.root)?;
        let mut exports = BTreeMap::new();
        let mut signatures = BTreeMap::new();
        let mut pending = BTreeSet::new();
        for path in root.manifest.exports.keys() {
            let facade = self.program.exported_module(self.program.root, path)?;
            let symbols = self.api_exports(
                facade,
                components,
                &mut library,
                &mut signatures,
                &mut pending,
            )?;
            exports.insert(path.clone(), symbols);
        }
        let mut namespaces = BTreeMap::new();
        while let Some(module) = pending.pop_first() {
            let identity = module_name(self.program, module)?;
            if let std::collections::btree_map::Entry::Vacant(entry) = namespaces.entry(identity) {
                let symbols = self.api_exports(
                    module,
                    components,
                    &mut library,
                    &mut signatures,
                    &mut pending,
                )?;
                entry.insert(symbols);
            }
        }
        let mut provenance = BTreeMap::new();
        let mut nominal_types = BTreeMap::new();
        let mut reflected = BTreeSet::new();
        while let Some(origin @ (module, start)) = library.types.declarations.pop_first() {
            if !reflected.insert(origin) {
                continue;
            }
            let syntax = self.program.modules.get(module)?.ast.syntax();
            let node = syntax.children().find(|node| node.range().start == start)?;
            let identity = format!(
                "{}::{}",
                module_name(self.program, module)?,
                decl_name(&node)
            );
            let signature = match signatures.get(&origin) {
                Some(signature) => signature.clone(),
                None => self.library_symbol(module, &node, components, &mut library)?,
            };
            provenance.insert(node_id(origin), identity);
            nominal_types.insert(node_id(origin), signature);
        }
        Some(LibraryApiSnapshot {
            package: root.manifest.name.clone(),
            exports,
            namespaces,
            schema_version: crate::library_api::VERSION,
            provenance,
            nominal_types,
            truncated_types: library.types.truncated,
        })
    }

    fn api_exports(
        &mut self,
        module: usize,
        components: &ComponentContracts,
        library: &mut LibraryContracts,
        signatures: &mut BTreeMap<Origin, LibrarySymbol>,
        pending: &mut BTreeSet<usize>,
    ) -> Option<Exports> {
        self.program
            .public_bindings(module)
            .map(|(alias, binding)| {
                let signature = match binding {
                    BindingValue::Symbol(symbol) => {
                        let identity = (symbol.module, symbol.node.range().start);
                        if matches!(symbol.node.kind(), K::Struct | K::Enum | K::Tokens) {
                            library.types.declarations.insert(identity);
                            return Some((
                                alias.to_owned(),
                                LibrarySymbol::Nominal {
                                    id: node_id(identity),
                                },
                            ));
                        }
                        match signatures.entry(identity) {
                            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                            std::collections::btree_map::Entry::Vacant(entry) => {
                                entry.insert(self.library_symbol(
                                    symbol.module,
                                    &symbol.node,
                                    components,
                                    library,
                                )?)
                            }
                        }
                        .clone()
                    }
                    BindingValue::Namespace(module) => {
                        pending.insert(*module);
                        LibrarySymbol::Namespace {
                            module: module_name(self.program, *module)?,
                        }
                    }
                };
                Some((alias.to_owned(), signature))
            })
            .collect()
    }

    fn library_symbol(
        &mut self,
        module: usize,
        node: &SyntaxNode,
        components: &ComponentContracts,
        library: &mut LibraryContracts,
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
        let origin = (module, node.range().start);
        let types = &mut library.types;
        let api = match node.kind() {
            K::Component => {
                let component = ast::Component::cast(node.clone())?;
                if let Some(slot_types) = library.slot_types.get(&origin) {
                    types.declarations.extend(&slot_types.declarations);
                    types.truncated |= slot_types.truncated;
                }
                let mut parameters = BTreeMap::new();
                for param in component
                    .parameters()
                    .iter()
                    .flat_map(ast::CompParams::parameters)
                {
                    let direction = match param.mode() {
                        ast::ParamMode::Input => ParameterDirection::In,
                        ast::ParamMode::Inout => ParameterDirection::Inout,
                        ast::ParamMode::RequiredInout => ParameterDirection::RequiredInout,
                        ast::ParamMode::RootProps => continue,
                    };
                    let name = decl_name(param.syntax());
                    let mut input = self.api_parameter(
                        site,
                        &mut env,
                        &name,
                        &param.type_expr()?,
                        param.default_value(),
                        types,
                    )?;
                    input.direction = direction;
                    parameters.insert(name, input);
                }
                let mut outputs = BTreeMap::new();
                let mut events = BTreeMap::new();
                for item in component.items() {
                    if let Some(out) = ast::Out::cast(item.syntax().clone()) {
                        outputs.insert(
                            decl_name(out.syntax()),
                            self.api_type(site, &env, &out.type_expr()?, types)?.0,
                        );
                    } else if let Some(event) = ast::Event::cast(item.syntax().clone()) {
                        let fields = self
                            .payload_arguments(site, &env, event.payload())?
                            .into_iter()
                            .map(|(name, ty)| EventField {
                                name,
                                ty: types.label(&self.checked.types, ty),
                            })
                            .collect();
                        events.insert(decl_name(event.syntax()), fields);
                    }
                }
                let contract = components
                    .get(self.path(module))
                    .and_then(|file| file.get(&node.range().start));
                LibrarySymbol::Component {
                    type_parameters,
                    parameters,
                    outputs,
                    events,
                    slots: library.slots.get(&origin).cloned().unwrap_or_default(),
                    parts: contract.map_or_else(BTreeMap::new, |contract| contract.parts.clone()),
                    root_capability_mask: contract
                        .and_then(|contract| contract.root_capability_mask),
                    single_flow_root: self.checked.structure.single_flow_roots.contains(&origin),
                    forwarded_root_tag: self
                        .forwarded_root(module, &component, None)
                        .map(|(_, tag, _)| tag),
                }
            }
            K::FnDecl => {
                let function = ast::FnDecl::cast(node.clone())?;
                let site = site.in_scope(Scope::Function);
                let mut parameters = Vec::new();
                for param in function.parameters()?.parameters() {
                    let name = param.binder()?.identifier()?.text().to_owned();
                    let parameter = self.api_parameter(
                        site,
                        &mut env,
                        &name,
                        &param.type_expr()?,
                        param.default_value(),
                        types,
                    )?;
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
                    types.label(&self.checked.types, value.ty)
                };
                LibrarySymbol::Constant { ty }
            }
            K::ContextDecl => {
                let context = ast::ContextDecl::cast(node.clone())?;
                LibrarySymbol::Context {
                    value: self
                        .api_input(
                            site.in_scope(Scope::Const),
                            &env,
                            &context.type_expr()?,
                            context.default_value(),
                            types,
                        )?
                        .0,
                }
            }
            K::Struct => {
                let decl = ast::Struct::cast(node.clone())?;
                let mut fields = BTreeMap::new();
                for field in decl.fields() {
                    fields.insert(
                        key(&field.key()?),
                        self.api_input(
                            site.in_scope(Scope::Const),
                            &env,
                            &field.type_expr()?,
                            field.default_value(),
                            types,
                        )?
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
                                .map(|_| types.label(&self.checked.types, *ty));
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
                let schema = self
                    .checked
                    .tokens
                    .definitions
                    .get(&(module, node.range().start))?;
                LibrarySymbol::Tokens {
                    fields: schema
                        .fields
                        .iter()
                        .map(|(name, field)| {
                            (name.clone(), types.label(&self.checked.types, field.ty))
                        })
                        .collect(),
                }
            }
            K::Theme => {
                let theme = ast::Theme::cast(node.clone())?;
                let schema_name = name(&theme.schema()?);
                let schema = self.resolve_schema(site, &schema_name, node)?;
                types.declarations.insert(schema);
                LibrarySymbol::Theme {
                    schema: node_id(schema),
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
                        &param.type_expr()?,
                        param.default_value(),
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
        let label = if types::base(ty) == TY_LENGTH_ID
            && self.non_percent_type(site.module, source.clone())
        {
            if types::optional(ty) {
                "NonPercentLength?"
            } else {
                "NonPercentLength"
            }
            .to_owned()
        } else {
            types.label(&self.checked.types, ty)
        };
        Some((label, ty))
    }

    fn api_parameter(
        &mut self,
        site: Site,
        env: &mut Env,
        name: &str,
        ty: &ast::TypeExpr,
        default: Option<ast::Expr>,
        types: &mut ApiTypes,
    ) -> Option<LibraryParameter> {
        let (parameter, ty) = self.api_input(site, env, ty, default, types)?;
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
        ty: &ast::TypeExpr,
        default: Option<ast::Expr>,
        types: &mut ApiTypes,
    ) -> Option<(LibraryParameter, Ty)> {
        let (ty, resolved) = self.api_type(site, env, ty, types)?;
        let parameter = LibraryParameter {
            ty,
            direction: ParameterDirection::In,
            has_default: default.is_some(),
            default_fingerprint: if self.checked.types.taint(resolved) == Taint::Public {
                default.and_then(structure::ungroup).map(|value| {
                    let digest = self.default_digest(site, env, value.clone(), resolved, types);
                    fingerprint(value.syntax(), digest)
                })
            } else {
                None
            },
        };
        Some((parameter, resolved))
    }

    fn default_digest(
        &mut self,
        site: Site,
        env: &Env,
        source: ast::Expr,
        ty: Ty,
        types: &mut ApiTypes,
    ) -> Option<String> {
        // This evaluation is a best-effort projection. Declaration checking owns diagnostics.
        let diagnostics = std::mem::take(&mut self.diagnostics);
        let value = self.expr(site, env, source, Some(ty));
        let probe = std::mem::replace(&mut self.diagnostics, diagnostics);
        if probe
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
        {
            return None;
        }
        let value = tokens::fold(value?);
        value_digest(&value, &self.checked.types, types).or_else(|| parameter_digest(&value, env))
    }
}

fn value_digest(value: &Expr, types: &Types, api: &mut ApiTypes) -> Option<String> {
    let mut hash = Blake3Hasher::new();
    let mut enums = Vec::new();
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
                enums.push(nominal.origin?);
                hash.update(b"enum");
                hash.update(&(name.len() as u64).to_le_bytes());
                hash.update(name.as_bytes());
                hash.update(&[u8::from(payload.is_some())]);
            }
            _ => return None,
        }
    }
    let mut digest = hex(hash);
    for origin in enums {
        api.declarations.insert(origin);
        digest.push_str(&node_id(origin));
    }
    Some(digest)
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
    hash.map(|hash| format!("{}-expression-only", hex(hash)))
}

fn hex(hash: Blake3Hasher) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(32);
    for byte in hash.finalize().into_iter().take(16) {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn fingerprint(node: &SyntaxNode, digest: Option<String>) -> String {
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
    format!(
        "v2:{}:{}",
        hex(hash),
        digest.as_deref().unwrap_or("expression-only")
    )
}
