//! Typed HIR expression and statement resolution.

use super::arguments::{BoundArguments, actual};
use super::declarations::UniqueDeclTable;

mod aggregate;
mod call;
mod channel;
mod controllers;
mod declaration;
mod dimensions;
mod directives;
pub(super) mod domains;
mod event;
mod inference;
mod node;
mod operator;
mod pattern;
mod property;
mod provenance;
mod skin;
mod slot;
mod statement;
mod value;

pub(crate) use directives::hir_mod_track_peak;
pub(crate) use domains::branches;
pub(super) use skin::{container_axes, container_query_axes};

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    CompilerDiagnostic, RelatedSpan,
    hir::{
        BindOp, Block, BodyHir, Control, Declaration, ExprId, ForwardKind, Handle, HirArg, HirAttr,
        HirExpr, HirNode, HirPattern, HirStmt, ItemKind, Literal, ModuleSnapshot, NodeId, OwnerId,
    },
    sema::{
        body_path_string, checked_span,
        component::{
            WrappedControllerSummary, component_body_block, node_actuals_block, node_body_block,
        },
        dot_member_name, nominal_name, nominal_type_args, owner_span, path_type_args,
        resolve::{
            HirResolver, ResolvedSymbol, SemaUniverse, extract_fn_params, extract_param_handles,
            extract_type_params, is_root_props_param, schema_subst,
        },
        split_numeric, token_key_segment,
        types::{NominalKind, PrimitiveType, TypeArena, TypeId, TypeKind, TypeSubst},
        unwrap_group,
    },
};
use fret_loader::schema::{AuthoringSchema, QueryRoot};

pub(crate) fn visit_expr(b: &BodyHir, e: ExprId, visit: impl FnMut(ExprId, HirExpr) -> bool) {
    provenance::any(b, e, &LocalEnv::default(), visit);
}

/// Resolution target of an identifier or call expression inside a checked body.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BindingTarget {
    /// Local variable (`let`, `state`, `computed`, `out`, `consume`, `for`, pattern, fill/on binder).
    Local(String),
    /// Component, function, or skin parameter.
    Param(String),
    /// Resolved module or imported declaration.
    Declaration(OwnerId, ItemKind),
    /// Built-in function, query, or dot-enum keyword.
    Builtin(String),
    /// Enum variant constructor `(enum_name, variant_name)`.
    EnumVariant(String, String),
}

/// Type and binding resolution results for one [`BodyHir`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TypedBody {
    /// Reads resolved to writable local places in the expression's lexical scope.
    pub(crate) writable_reads: BTreeSet<ExprId>,
    /// Required wire inherited by a concrete slot root.
    pub(crate) slot_wires: BTreeMap<crate::hir::NodeId, String>,
    /// The immutable arena owning all expression type handles in this body.
    pub types: std::sync::Arc<TypeArena>,
    /// Resolved expression types, indexed by expression handle.
    pub expr_types: Vec<Option<TypeId>>,
    /// Concrete scalar operands before any widening at the use site.
    pub(crate) operand_types: Vec<Option<PrimitiveType>>,
    /// Resolved identifier/call binding targets keyed by `ExprId::index()`.
    pub binding_targets: BTreeMap<usize, BindingTarget>,
    // Retain the first hard diagnostic only on failed bodies for the ROM gate.
    pub(crate) emission_error: Option<Box<CompilerDiagnostic>>,
    pub(crate) inset_sources: BTreeMap<ExprId, ExprId>,
    pub(crate) inset_fields: BTreeMap<ExprId, [Option<crate::hir::Symbol>; 4]>,
    pub(crate) message_fields: BTreeMap<usize, Vec<String>>,
}

impl TypedBody {
    /// Looks up the local type handle for a checked expression.
    pub fn expr_type(&self, id: ExprId) -> Option<TypeId> {
        self.expr_types.get(id.index()).copied().flatten()
    }
    /// Formats an expression type for diagnostics and editor display.
    pub fn expr_type_label(&self, id: ExprId) -> Option<String> {
        Some(self.types.label(self.expr_type(id)?))
    }
}

/// Complete output of checking one body (typed map + diagnostics).
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct BodyCheckOutput {
    /// Expression types and binding targets.
    pub typed: TypedBody,
    /// Typed slot payload fields `(slot_name => [(field_name, ty_label)])`.
    pub slot_payload_types: BTreeMap<String, Vec<(String, String)>>,
    pub(super) controller_relays: BTreeSet<String>,
    pub(super) payloads: Option<std::sync::Arc<ContractPayloads>>,
    /// Diagnostics emitted during body checking.
    pub diagnostics: Vec<CompilerDiagnostic>,
}

/// Checks a component body with symbolic (or concrete) parameter types and returns its [`BodyCheckOutput`].
pub fn check_component_body(
    universe: &SemaUniverse<'_>,
    owner: OwnerId,
    _initial_param_types: &BTreeMap<String, TypeId>,
    wraps: Option<&WrappedControllerSummary>,
    verified_root: Option<NodeId>,
) -> BodyCheckOutput {
    let Some((snapshot, _, body)) = universe.body(owner) else {
        return BodyCheckOutput::default();
    };
    let mut checker = ExprChecker::new(universe, owner, snapshot, body, 0);
    let type_params = extract_type_params(body);
    let subst = schema_subst(&mut checker.resolver.types, owner, &type_params);
    checker.check_component_with_subst(&subst, wraps, verified_root);
    checker.finish()
}

// A folded value alone erases dimensional units.
// Type-check against the schema first, then let the resolver report E413 at
// the actual expression (which may belong to a different theme or file).
pub(super) fn valid_token_expr(
    universe: &SemaUniverse<'_>,
    owner: OwnerId,
    expr: ExprId,
    types: &TypeArena,
    expected: TypeId,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> bool {
    let Some((snapshot, _, body)) = universe.body(owner) else {
        return false;
    };
    let mut checker = ExprChecker::new(universe, owner, snapshot, body, 0);
    let target = checker
        .resolver
        .types
        .import(types, expected, &TypeSubst::new());
    checker.check_expr_assigned(expr, &LocalEnv::default(), target);
    let valid = checker.resolver.diagnostics.is_empty();
    diagnostics.extend(checker.resolver.diagnostics);
    valid
}

/// Checks a top-level `fn`, `const`, `state`, `computed`, `context`, `skin`, `keyframes`,
/// `keymap`, or `mod_override` body.
pub fn check_non_component_body(universe: &SemaUniverse<'_>, owner: OwnerId) -> BodyCheckOutput {
    let Some((snapshot, _, body)) = universe.body(owner) else {
        return BodyCheckOutput::default();
    };
    let mut checker = ExprChecker::new(universe, owner, snapshot, body, 0);
    match body.root().kind {
        ItemKind::Fn => checker.check_fn_decl(),
        ItemKind::Struct => {
            let params = extract_type_params(body);
            let subst = schema_subst(&mut checker.resolver.types, owner, &params);
            let env = LocalEnv {
                subst,
                ..LocalEnv::default()
            };
            for stmt in body.block(body.root().fields).unwrap_or_default() {
                if let HirStmt::Declare(Declaration::Field, b) = *stmt {
                    let fields = body.block(b).unwrap_or_default();
                    let ty = fields.iter().find_map(|s| {
                        if let HirStmt::Type(t) = s {
                            Some(*t)
                        } else {
                            None
                        }
                    });
                    let def = fields.iter().find_map(|s| {
                        if let HirStmt::Expr(e) = s {
                            Some(*e)
                        } else {
                            None
                        }
                    });
                    if let Some(e) = def {
                        let target = ty.and_then(|t| {
                            checker
                                .resolver
                                .resolve_hir_type(owner, body, t, &env.subst)
                                .ok()
                        });
                        if let Some(target) = target {
                            checker.check_expr_assigned(e, &env, target);
                        } else {
                            checker.check_expr(e, &env, None);
                        }
                    }
                }
            }
        }
        ItemKind::Const
        | ItemKind::PureAlias
        | ItemKind::State
        | ItemKind::Computed
        | ItemKind::Context => {
            checker.check_value_decl();
        }
        ItemKind::Skin => checker.check_skin_decl(),
        ItemKind::Keymap => {
            let env = LocalEnv::default();
            for (_, expr) in body.exprs().iter() {
                let HirExpr::Call { callee, args } = *expr else {
                    continue;
                };
                let Some(action) = body_path_string(body, callee)
                    .and_then(|name| universe.resolve(owner.file, &name))
                    .filter(|sym| sym.kind == ItemKind::Action)
                else {
                    continue;
                };
                let Some(fields) = checker.resolve_action_payload_fields(&action) else {
                    continue;
                };
                checker.check_payload_arguments(args, &env, Some(&fields), None, true);
            }
            checker.check_block_stmts(body.root().fields, &mut LocalEnv::default(), false);
        }
        ItemKind::Keyframes | ItemKind::ModOverride => {
            checker.check_block_stmts(body.root().fields, &mut LocalEnv::default(), false);
        }
        // Signatures and static values are checked by the module resolver.
        ItemKind::Enum
        | ItemKind::TypeAlias
        | ItemKind::Tokens
        | ItemKind::Theme
        | ItemKind::Bus
        | ItemKind::Action
        | ItemKind::Extern => {}
        // Component bodies, module scope and syntax recovery have separate owners.
        ItemKind::Component
        | ItemKind::Import
        | ItemKind::Reexport
        | ItemKind::Directive
        | ItemKind::Error => {}
    }
    checker.finish()
}

#[derive(Clone, Copy)]
enum PatternSite {
    Match,
    LoopItem { has_index: bool },
    LoopIndex,
}

#[derive(Debug, Clone)]
struct LocalBinding {
    controller_payload: bool,
    // Presence is a property of the channel. Readability also depends on flow facts.
    maybe_provided: bool,
    unbacked: bool,
    ty: TypeId,
    writable: bool,
    is_param: bool,
}

type Events = BTreeMap<String, Vec<(Option<String>, TypeId)>>;

// Preserve nominal identity across component boundaries without retaining unrelated
// expression temporaries in contracts or parsing display labels back into types.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Payloads {
    pub(crate) events: Events,
    pub(crate) slots: BTreeMap<String, Vec<(String, TypeId)>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ContractPayloads {
    pub(crate) types: TypeArena,
    pub(crate) fields: Payloads,
}

impl Payloads {
    fn copy_into(&self, src: &TypeArena, dst: &mut TypeArena) -> Self {
        let mut copy = |t| dst.import(src, t, &TypeSubst::new());
        Self {
            events: crate::collect_btree_map(self.events.iter().map(|(k, v)| {
                (
                    k.clone(),
                    v.iter().map(|(n, t)| (n.clone(), copy(*t))).collect(),
                )
            })),
            slots: crate::collect_btree_map(self.slots.iter().map(|(k, v)| {
                (
                    k.clone(),
                    v.iter().map(|(n, t)| (n.clone(), copy(*t))).collect(),
                )
            })),
        }
    }
}

// Keep the resolved terminal element for conditional properties as well as
// actuals. Direct native names are diagnosed by the node walk in hir_lint.
#[derive(Debug, Clone)]
struct PropertyTarget {
    tag: String,
    element: String,
    component_call: bool,
    forwarded: bool,
}

#[derive(Debug, Clone, Default)]
struct LocalEnv {
    locals: BTreeMap<String, LocalBinding>,
    subst: TypeSubst,
    text_content_node: Option<&'static str>,
    attached: Payloads,
    component_events: BTreeMap<String, Vec<(Option<String>, TypeId)>>,
    restrict_hud_scale: bool,
    in_pseudo: bool,
    in_skin_arg: bool,
    style_guard: skin::StyleGuard,
    property_target: Option<PropertyTarget>,
    native_node: Option<NodeId>,
    wrapped: Option<(NodeId, String)>,
    immutable: BTreeMap<String, ExprId>,
    scroll_guard: bool,
    scroll_axis: Option<String>,
    int_constants: BTreeMap<String, i64>,
}

impl LocalEnv {
    fn requires_forwarding(&self, name: &str) -> bool {
        self.locals.get(name).is_some_and(|l| l.maybe_provided)
    }

    fn bind(
        &mut self,
        name: String,
        ty: TypeId,
        writable: bool,
        _is_channel: bool,
        is_param: bool,
    ) {
        if name != "_" && !name.is_empty() {
            self.immutable.remove(&name);
            self.int_constants.remove(&name);
            self.locals.insert(
                name,
                LocalBinding {
                    controller_payload: false,
                    maybe_provided: false,
                    unbacked: false,
                    ty,
                    writable,
                    is_param,
                },
            );
        }
    }
}

struct ExprChecker<'a> {
    universe: &'a SemaUniverse<'a>,
    owner: OwnerId,
    snapshot: &'a ModuleSnapshot,
    body: &'a BodyHir,
    resolver: HirResolver<'a>,
    // Only evaluate guards when a constant would otherwise fault.
    operand_guards: Vec<(ExprId, Option<bool>, std::rc::Rc<LocalEnv>)>,
    expr_types: Vec<Option<TypeId>>,
    operand_types: Vec<Option<PrimitiveType>>,
    inset_sources: BTreeMap<ExprId, ExprId>,
    inset_fields: BTreeMap<ExprId, [Option<crate::hir::Symbol>; 4]>,
    token_units: BTreeMap<ExprId, &'a str>,
    message_fields: BTreeMap<usize, Vec<String>>,
    writable_reads: BTreeSet<ExprId>,
    binding_targets: BTreeMap<usize, BindingTarget>,
    payloads: Payloads,
    skin_operands: std::collections::HashSet<ExprId>,
    handle_nodes: std::collections::HashMap<crate::hir::Symbol, NodeId>,
    controller_relays: BTreeSet<String>,
    active_functions: BTreeSet<OwnerId>,
    inferred_values: Option<BTreeMap<OwnerId, TypeId>>,
    boolean_actuals: BTreeMap<String, bool>,
    instantiation_depth: usize,
    deferred_events: Vec<(NodeId, Vec<(HirStmt, LocalEnv)>)>,
    cursor_context: bool,
}

// Ordinary operands borrow the root scope. Flow refinements and match arms
// own one snapshot shared by all descendants of that branch.
#[derive(Clone)]
enum ExprScope<'e> {
    Root(&'e LocalEnv),
    Nested(std::rc::Rc<LocalEnv>),
}
impl std::ops::Deref for ExprScope<'_> {
    type Target = LocalEnv;
    fn deref(&self) -> &LocalEnv {
        match self {
            Self::Root(env) => env,
            Self::Nested(env) => env,
        }
    }
}
enum Statements {
    Block(Block),
    One(HirStmt),
}
type StatementFrame<'s, 'c, 'a> = crate::hir::worklist::Frame<
    's,
    'c,
    ExprChecker<'a>,
    (Statements, Box<LocalEnv>, bool),
    Box<LocalEnv>,
>;
type CheckFrame<'s, 'c, 'a, 'e> = crate::hir::worklist::Frame<
    's,
    'c,
    ExprChecker<'a>,
    (ExprId, ExprScope<'e>, Option<TypeId>),
    TypeId,
>;

impl<'a> ExprChecker<'a> {
    fn new(
        universe: &'a SemaUniverse<'a>,
        owner: OwnerId,
        snapshot: &'a ModuleSnapshot,
        body: &'a BodyHir,
        instantiation_depth: usize,
    ) -> Self {
        let len = body.exprs().len();
        Self {
            universe,
            owner,
            snapshot,
            body,
            resolver: HirResolver::new(universe),
            operand_guards: Vec::new(),
            expr_types: vec![None; len],
            operand_types: vec![None; len],
            inset_sources: BTreeMap::new(),
            inset_fields: BTreeMap::new(),
            token_units: BTreeMap::new(),
            message_fields: BTreeMap::new(),
            writable_reads: BTreeSet::new(),
            binding_targets: BTreeMap::new(),
            skin_operands: Default::default(),
            payloads: Payloads::default(),
            handle_nodes: body
                .nodes()
                .iter()
                .filter_map(|(id, n)| match body.exprs().get(n.handle?)? {
                    HirExpr::HandleRef(h) => Some((*h, id)),
                    _ => None,
                })
                .collect(),
            controller_relays: BTreeSet::new(),
            active_functions: BTreeSet::new(),
            inferred_values: None,
            boolean_actuals: BTreeMap::new(),
            instantiation_depth,
            deferred_events: Vec::new(),
            cursor_context: false,
        }
    }

    fn expr_span(&self, expr_id: ExprId) -> Option<(u32, u32)> {
        checked_span(self.snapshot, self.owner, expr_id)
    }

    fn push_error(&mut self, span: Option<(u32, u32)>, code: &str, message: impl Into<String>) {
        self.resolver.diagnostics.push(CompilerDiagnostic::error(
            code,
            self.universe.path(self.owner.file),
            span,
            message,
        ));
    }

    fn expr_error(&mut self, id: ExprId, code: &str, message: impl Into<String>) {
        self.push_error(self.expr_span(id), code, message);
    }

    fn expr_error_with_help(
        &mut self,
        id: ExprId,
        code: &str,
        message: impl Into<String>,
        help: impl Into<String>,
    ) {
        let mut diagnostic = CompilerDiagnostic::error(
            code,
            self.universe.path(self.owner.file),
            self.expr_span(id),
            message,
        );
        diagnostic.suggestion = Some(help.into());
        self.resolver.diagnostics.push(diagnostic);
    }
    fn finish(mut self) -> BodyCheckOutput {
        self.check_directives();
        self.check_static_styles();
        let payloads = if self.payloads.slots.is_empty() && self.payloads.events.is_empty() {
            None
        } else {
            let mut types = TypeArena::new();
            let fields = self.payloads.copy_into(&self.resolver.types, &mut types);
            Some(std::sync::Arc::new(ContractPayloads { types, fields }))
        };
        let slot_payload_types =
            crate::collect_btree_map(self.payloads.slots.into_iter().map(|(slot_name, fields)| {
                let mapped = fields
                    .into_iter()
                    .map(|(fname, ty)| (fname, self.resolver.types.label(ty)))
                    .collect();
                (slot_name, mapped)
            }));
        let diagnostics = std::mem::take(&mut self.resolver.diagnostics);
        BodyCheckOutput {
            typed: TypedBody {
                slot_wires: Default::default(),
                // Component diagnostics are reprojected by the component summary.
                // Keep its shared typed body position independent.
                emission_error: diagnostics
                    .iter()
                    .filter(|_| self.body.root().kind != ItemKind::Component)
                    .find(|d| d.severity == crate::Severity::Error)
                    .cloned()
                    .map(Box::new),
                operand_types: self.operand_types,
                types: std::sync::Arc::new(self.resolver.types),
                expr_types: self.expr_types,
                writable_reads: self.writable_reads,
                binding_targets: self.binding_targets,
                inset_sources: self.inset_sources,
                inset_fields: self.inset_fields,
                message_fields: self.message_fields,
            },
            slot_payload_types,
            payloads,
            controller_relays: self.controller_relays,
            diagnostics,
        }
    }
}

// Resolve unannotated aliases in dependency order, sharing one type arena.
// Cycles have no inferred type. The declaration pass diagnoses them separately.
pub(super) fn infer_initializer(
    universe: &SemaUniverse<'_>,
    owner: OwnerId,
    dst: &mut TypeArena,
) -> TypeId {
    let mut pending = vec![(owner, false)];
    let mut seen = BTreeSet::new();
    let mut values = BTreeMap::new();
    while let Some((current, finish)) = pending.pop() {
        let Some((snapshot, _, body)) = universe.body(current) else {
            continue;
        };
        if !finish {
            if !seen.insert(current) {
                continue;
            }
            pending.push((current, true));
            for (id, _) in body.exprs().iter() {
                if let Some(name) = body_path_string(body, id)
                    && let Some(sym) = universe.resolve(current.file, &name)
                    && sym.kind == ItemKind::PureAlias
                {
                    pending.push((sym.owner, false));
                }
            }
            continue;
        }
        let Some(e) = body
            .block(body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            })
        else {
            continue;
        };
        let mut checker = ExprChecker::new(universe, current, snapshot, body, 0);
        checker.inferred_values = Some(values);
        std::mem::swap(dst, &mut checker.resolver.types);
        let ty = checker.check_expr(e, &LocalEnv::default(), None);
        std::mem::swap(dst, &mut checker.resolver.types);
        values = checker.inferred_values.take().unwrap_or_default();
        values.insert(current, ty);
    }
    values.get(&owner).copied().unwrap_or_else(|| dst.unknown())
}

#[test]
fn sema_hints_cover_every_intrinsic_wire_domain() {
    use fret_loader::schema::{BuiltinProp, PropertyDomain as D};
    let mut types = TypeArena::new();
    for &prop in BuiltinProp::ALL {
        let hint = types.property_hint(prop.as_str());
        match prop.domain() {
            D::Tracks => assert!(hint.and_then(|t| types.list_elem(t)).is_some()),
            D::Shadows => {
                let layer = types.list_elem(hint.unwrap()).unwrap();
                for &(name, abi) in prop.record_fields().unwrap() {
                    assert_eq!(
                        types.field(layer, name).map(|(_, ty)| ty),
                        Some(types.type_from_abi_id(abi))
                    );
                }
            }
            D::NonPercentLength => {
                assert_eq!(hint, Some(types.primitive(PrimitiveType::NonPercentLength)))
            }
            D::Opacity => assert_eq!(hint, Some(types.primitive(PrimitiveType::Ratio))),
            D::Paint => assert_eq!(hint, Some(types.primitive(PrimitiveType::Color))),
            D::Toggle => assert_eq!(hint, Some(types.primitive(PrimitiveType::Bool))),
            D::UpperBound => assert_eq!(hint, Some(types.primitive(PrimitiveType::UpperBound))),
            _ => {
                assert_eq!(
                    hint,
                    prop.abi_type().map(|abi| types.type_from_abi_id(abi)),
                    "{prop:?}"
                );
                if let Some(ty) = hint {
                    assert!(!types.is_unknown(types.strip_option(ty)), "{prop:?}");
                    assert_eq!(types.is_option(ty), prop.nullable(), "{prop:?}");
                }
            }
        }
    }
}
