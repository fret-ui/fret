//! Typed HIR expression and statement resolution with ADR-0006 `Secret<T>` taint firewall.

use super::arguments::{BoundArguments, actual};
use super::declarations::UniqueDeclTable;
mod controllers;

pub(crate) fn visit_expr(b: &BodyHir, e: ExprId, visit: impl FnMut(ExprId, HirExpr) -> bool) {
    provenance::any(b, e, &LocalEnv::default(), visit);
}
mod directives;
pub(crate) use directives::hir_mod_track_peak;
pub(super) mod domains;
pub(crate) use domains::branches;
mod dimensions;
mod provenance;

use std::collections::{BTreeMap, BTreeSet};

use crate::model::Taint;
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
        split_numeric,
        taint::{Axes, Axis, BodyTaintFacts, TaintFirewall, TaintSink},
        token_key_segment,
        types::{NominalKind, PrimitiveType, TypeArena, TypeId, TypeKind, TypeSubst},
        unwrap_group,
    },
};
use fret_loader::schema::{AuthoringSchema, QueryRoot};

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
    /// The immutable arena owning all expression type handles in this body.
    pub types: std::sync::Arc<TypeArena>,
    /// Resolved expression types, indexed by expression handle.
    pub expr_types: Vec<Option<TypeId>>,
    /// Concrete scalar operands before any widening at the use site.
    pub(crate) operand_types: Vec<Option<PrimitiveType>>,
    /// Per-expression taint level indexed by `ExprId::index()`.
    pub expr_taints: Vec<Taint>,
    /// Resolved identifier/call binding targets keyed by `ExprId::index()`.
    pub binding_targets: BTreeMap<usize, BindingTarget>,
    // Retain the first hard diagnostic only on failed bodies for the ROM gate.
    pub(crate) emission_error: Option<Box<CompilerDiagnostic>>,
    pub(crate) inset_sources: BTreeMap<ExprId, ExprId>,
    pub(crate) inset_fields: BTreeMap<ExprId, [Option<crate::hir::Symbol>; 4]>,
    pub(crate) message_fields: BTreeMap<usize, Vec<String>>,
    /// Secret text layout requirements `(width_from_parent, height_from_parent)`.
    pub secret_layout_requirements: (bool, bool),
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

/// Complete output of checking one body (typed map + taint facts + diagnostics).
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct BodyCheckOutput {
    /// Expression types and binding targets.
    pub typed: TypedBody,
    /// Taint summary and locked secret hosts.
    pub taint: BodyTaintFacts,
    /// Typed slot payload fields `(slot_name => [(field_name, ty_label, taint)])`.
    pub slot_payload_types: BTreeMap<String, Vec<(String, String, Taint)>>,
    /// Worst-case parent axes at each slot site inside this component.
    pub slot_parent_axes: BTreeMap<String, Axes>,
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
    checker.check_component_with_subst(&subst, wraps, verified_root, (Axis::Parent, Axis::Parent));
    checker.finish()
}

// A folded value alone erases both dimensional units and Secret wrappers.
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
            events: self
                .events
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.iter().map(|(n, t)| (n.clone(), copy(*t))).collect(),
                    )
                })
                .collect(),
            slots: self
                .slots
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.iter().map(|(n, t)| (n.clone(), copy(*t))).collect(),
                    )
                })
                .collect(),
        }
    }
}

// Keep the resolved terminal element for conditional properties as well as
// actuals. Direct native names are diagnosed by the node walk in hir_lint.
#[derive(Debug, Clone)]
struct PropertyTarget {
    tag: String,
    element: String,
    forwarded: bool,
}

#[derive(Debug, Clone, Default)]
struct LocalEnv {
    locals: BTreeMap<String, LocalBinding>,
    subst: TypeSubst,
    parent_axes: Axes,
    secret_host_root: Option<(NodeId, bool)>,
    secret_axes: Option<(Axis, Axis)>,
    secret_sink_node: Option<&'static str>,
    attached: Payloads,
    attached_axes: BTreeMap<String, Axes>,
    component_events: BTreeMap<String, Vec<(Option<String>, TypeId)>>,
    in_pseudo: bool,
    container_query: bool,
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
    binding_targets: BTreeMap<usize, BindingTarget>,
    secret_hosts: Vec<crate::hir::OwnerQualified<HirNode>>,
    layout_requirements: (bool, bool),
    payloads: Payloads,
    slot_axes: BTreeMap<String, Axes>,
    controller_relays: BTreeSet<String>,
    active_functions: BTreeSet<OwnerId>,
    inferred_values: Option<BTreeMap<OwnerId, TypeId>>,
    instantiation_depth: usize,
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
            binding_targets: BTreeMap::new(),
            secret_hosts: Vec::new(),
            layout_requirements: (false, false),
            payloads: Payloads::default(),
            slot_axes: BTreeMap::new(),
            controller_relays: BTreeSet::new(),
            active_functions: BTreeSet::new(),
            inferred_values: None,
            instantiation_depth,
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
    fn check_sink(&mut self, id: ExprId, ty: TypeId, sink: TaintSink<'_>) -> bool {
        TaintFirewall::check_sink(
            &self.resolver.types,
            ty,
            sink,
            self.universe.path(self.owner.file),
            self.expr_span(id),
            &mut self.resolver.diagnostics,
        )
    }
    fn finish(mut self) -> BodyCheckOutput {
        self.check_directives();
        self.check_static_styles();
        let expr_taints: Vec<Taint> = self
            .expr_types
            .iter()
            .map(|t| t.map_or(Taint::Public, |ty| self.resolver.types.taint(ty)))
            .collect();
        let payloads = if self.payloads.slots.is_empty() && self.payloads.events.is_empty() {
            None
        } else {
            let mut types = TypeArena::new();
            let fields = self.payloads.copy_into(&self.resolver.types, &mut types);
            Some(std::sync::Arc::new(ContractPayloads { types, fields }))
        };
        let slot_payload_types = self
            .payloads
            .slots
            .into_iter()
            .map(|(slot_name, fields)| {
                let mapped = fields
                    .into_iter()
                    .map(|(fname, ty)| {
                        (
                            fname,
                            self.resolver.types.label(ty),
                            self.resolver.types.taint(ty),
                        )
                    })
                    .collect();
                (slot_name, mapped)
            })
            .collect();
        let diagnostics = std::mem::take(&mut self.resolver.diagnostics);
        BodyCheckOutput {
            typed: TypedBody {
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
                expr_taints: expr_taints.clone(),
                binding_targets: self.binding_targets,
                inset_sources: self.inset_sources,
                inset_fields: self.inset_fields,
                message_fields: self.message_fields,
                secret_layout_requirements: self.layout_requirements,
            },
            taint: BodyTaintFacts {
                expr_taints,
                secret_hosts: self.secret_hosts,
                layout_requirements: self.layout_requirements,
            },
            slot_payload_types,
            payloads,
            controller_relays: self.controller_relays,
            slot_parent_axes: self.slot_axes,
            diagnostics,
        }
    }

    fn check_fn_decl(&mut self) {
        // Walk declaration identities independently of type substitution or folding.
        let mut work = vec![(self.owner, false)];
        let mut active = BTreeSet::new();
        let mut done = BTreeSet::new();
        while let Some((owner, exit)) = work.pop() {
            if exit {
                active.remove(&owner);
                done.insert(owner);
                continue;
            }
            if done.contains(&owner) {
                continue;
            }
            let Some((_, _, body)) = self.universe.body(owner) else {
                continue;
            };
            active.insert(owner);
            work.push((owner, true));
            for (site, expr) in body.exprs().iter() {
                if let HirExpr::Call { callee, .. } = *expr
                    && let Some(name) = body_path_string(body, callee)
                    && let Some(sym) = self.universe.resolve(owner.file, &name)
                    && sym.kind == ItemKind::Fn
                {
                    if active.contains(&sym.owner) {
                        self.resolver
                            .error_at(owner, site, "E216", "cyclic function call");
                    } else {
                        work.push((sym.owner, false));
                    }
                }
            }
        }
        let type_params = extract_type_params(self.body);
        let subst = schema_subst(&mut self.resolver.types, self.owner, &type_params);
        self.active_functions.insert(self.owner);
        self.check_fn_with_subst(&subst);
    }

    fn check_fn_with_subst(&mut self, subst: &TypeSubst) -> Option<TypeId> {
        let mut env = LocalEnv {
            subst: subst.clone(),
            ..LocalEnv::default()
        };
        for param in extract_fn_params(self.body) {
            let pname = self.body.text(param.name).unwrap_or_default().to_owned();
            let ty = param
                .ty
                .and_then(|t| {
                    self.resolver
                        .resolve_hir_type(self.owner, self.body, t, subst)
                        .ok()
                })
                .unwrap_or_else(|| self.resolver.types.unknown());
            if let Some(def) = param.default {
                self.check_expr_assigned(def, &env, ty);
            }
            env.bind(pname, ty, false, false, true);
        }
        let ret_ty = self
            .body
            .block(self.body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(self.owner, self.body, t, subst)
                    .ok()
            });
        let body_expr = self
            .body
            .block(self.body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            });
        if let Some(expr_id) = body_expr {
            if let Some(expected) = ret_ty {
                self.check_expr_assigned(expr_id, &env, expected);
            } else {
                self.check_expr(expr_id, &env, None);
            }
        }
        ret_ty
    }

    fn check_value_decl(&mut self) {
        let env = LocalEnv::default();
        let stmts = self.body.block(self.body.root().fields).unwrap_or_default();
        let expected = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(self.owner, self.body, t, &env.subst)
                    .ok()
            });
        if let Some(expr_id) = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        }) {
            if let Some(ty) = expected {
                self.check_expr_assigned(expr_id, &env, ty);
            } else {
                self.check_expr(expr_id, &env, None);
            }
        }
    }

    fn check_skin_decl(&mut self) {
        let mut env = LocalEnv {
            in_pseudo: true,
            ..LocalEnv::default()
        };
        for stmt in self.body.block(self.body.root().fields).unwrap_or_default() {
            match *stmt {
                HirStmt::Param(pid) => {
                    if let Some(p) = self.body.params().get(pid) {
                        let pname = self.body.text(p.name).unwrap_or_default().to_owned();
                        let ty =
                            p.ty.and_then(|t| {
                                self.resolver
                                    .resolve_hir_type(self.owner, self.body, t, &env.subst)
                                    .ok()
                            })
                            .unwrap_or_else(|| self.resolver.types.unknown());
                        if let Some(def) = p.default {
                            self.check_expr_assigned(def, &env, ty);
                        }
                        env.bind(pname, ty, false, false, true);
                    }
                }
                HirStmt::Skin(sid) => {
                    if let Some(skin) = self.body.skins().get(sid) {
                        self.check_block_stmts(skin.effects, &mut env, true);
                    }
                }
                _ => {}
            }
        }
    }

    fn check_component_with_subst(
        &mut self,
        subst: &TypeSubst,
        wraps: Option<&WrappedControllerSummary>,
        verified_root: Option<NodeId>,
        parent_axes: Axes,
    ) {
        let mut env = LocalEnv {
            subst: subst.clone(),
            parent_axes,
            ..LocalEnv::default()
        };
        if let (Some(w), Some(root)) = (wraps, verified_root) {
            env.wrapped = Some((root, w.path.clone()));
        }
        let mut accepts_secret = false;
        for (_, param) in extract_param_handles(self.body) {
            if is_root_props_param(&param) {
                continue;
            }
            let pname = self.body.text(param.name).unwrap_or_default().to_owned();
            let ty = param
                .ty
                .and_then(|t| {
                    self.resolver
                        .resolve_hir_type(self.owner, self.body, t, subst)
                        .ok()
                })
                .unwrap_or_else(|| self.resolver.types.unknown());
            if self.resolver.types.taint(ty) != Taint::Public {
                accepts_secret = true;
            }
            if let Some(def) = param.state_initializer.or(param.default) {
                self.check_expr_assigned(def, &env, ty);
                if param.state_initializer.is_some() && !self.static_value(def, &env, false, true) {
                    self.push_error(
                        self.expr_span(def),
                        "E413",
                        "state initializer must be pure and static",
                    );
                }
            }
            let channel = param.inout.is_some();
            env.bind(pname.clone(), ty, channel, channel, true);
            if let Some(mode) = param.inout
                && mode != crate::hir::InoutMode::Required
                && let Some(local) = env.locals.get_mut(&pname)
            {
                local.maybe_provided = true;
                local.unbacked = mode == crate::hir::InoutMode::PureRelay;
            }
        }

        if let Some(w) = wraps
            && w.is_text_input
            && accepts_secret
            && let Some(root_id) = verified_root
        {
            env.secret_host_root = Some((root_id, w.is_single_line_input));
        }

        let Some(comp_body) = component_body_block(self.body) else {
            return;
        };

        // Pre-register component events and state/computed/out declarations so forward references work.
        for stmt in self.body.block(comp_body).unwrap_or_default() {
            if let HirStmt::Declare(Declaration::Event, eblock) = *stmt {
                let estmts = self.body.block(eblock).unwrap_or_default();
                let ename = estmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Binder(sym) => self.body.text(sym).map(str::to_owned),
                        _ => None,
                    })
                    .unwrap_or_default();
                let fields = self.resolve_event_payload_types(estmts, subst);
                self.payloads.events.insert(ename.clone(), fields.clone());
                if env.component_events.insert(ename, fields).is_some() {
                    self.resolver
                        .error_owner(self.owner, "E207", "duplicate event declaration");
                }
            }
        }

        self.check_output_dependencies(comp_body);
        self.check_block_stmts(comp_body, &mut env, false);
    }

    fn resolve_event_payload_types(
        &mut self,
        estmts: &[HirStmt],
        subst: &TypeSubst,
    ) -> Vec<(Option<String>, TypeId)> {
        let Some(pblock) = estmts.iter().find_map(|s| match *s {
            HirStmt::Declare(Declaration::Payload, b) => Some(b),
            _ => None,
        }) else {
            return Vec::new();
        };
        let pstmts = self.body.block(pblock).unwrap_or_default();
        if let Some(pos_ty) = pstmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        }) {
            let ty = self
                .resolver
                .resolve_hir_type_reported(self.owner, self.body, pos_ty, subst);
            return vec![(None, ty)];
        }
        let mut fields = Vec::new();
        for stmt in pstmts {
            if let HirStmt::Declare(Declaration::Field, fblock) = *stmt {
                let fstmts = self.body.block(fblock).unwrap_or_default();
                let fname = fstmts.iter().find_map(|s| match *s {
                    HirStmt::Label(sym) | HirStmt::Binder(sym) => {
                        self.body.text(sym).map(str::to_owned)
                    }
                    _ => None,
                });
                let ty = fstmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    })
                    .map(|t| {
                        self.resolver
                            .resolve_hir_type_reported(self.owner, self.body, t, subst)
                    })
                    .unwrap_or_else(|| self.resolver.types.unknown());
                fields.push((fname, ty));
            }
        }
        fields
    }

    fn check_block_stmts(&mut self, block: Block, env: &mut LocalEnv, in_style: bool) {
        self.check_statements(Statements::Block(block), env, in_style);
    }
    fn check_stmt(&mut self, stmt: HirStmt, env: &mut LocalEnv, in_style: bool) {
        self.check_statements(Statements::One(stmt), env, in_style);
    }
    fn check_statements(&mut self, stmts: Statements, env: &mut LocalEnv, in_style: bool) {
        let root = (stmts, Box::new(std::mem::take(env)), in_style);
        *env =
            *crate::hir::worklist::run(self, root, async |mut frame, (stmts, mut scope, style)| {
                let items = match &stmts {
                    Statements::Block(b) => frame.body.block(*b).unwrap_or_default(),
                    Statements::One(s) => std::slice::from_ref(s),
                };
                for &stmt in items {
                    frame.reduce_stmt(stmt, &mut scope, style).await;
                }
                scope
            });
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_block_stmts(&mut self, block: Block, env: &mut LocalEnv, style: bool) {
        *env = *self
            .child((
                Statements::Block(block),
                Box::new(std::mem::take(env)),
                style,
            ))
            .await;
    }
    async fn check_stmt(&mut self, stmt: HirStmt, env: &mut LocalEnv, style: bool) {
        *env = *self
            .child((Statements::One(stmt), Box::new(std::mem::take(env)), style))
            .await;
    }
    async fn reduce_stmt(&mut self, stmt: HirStmt, env: &mut LocalEnv, in_style: bool) {
        match stmt {
            HirStmt::Declare(Declaration::Let, b) => self.check_let(b, env),
            HirStmt::Declare(
                kind @ (Declaration::State | Declaration::Computed | Declaration::Output),
                b,
            ) => self.check_declaration(kind, b, env),
            HirStmt::Node(nid) => self.check_node(nid, env).await,
            HirStmt::Slot(sid) => self.check_slot_stmt(sid, env).await,
            HirStmt::Forward(fid) => self.check_forward_stmt(fid, env).await,
            HirStmt::Control(Control::Fill(parens), fb) => {
                self.check_fill_stmt(fb, env, parens).await
            }
            HirStmt::Control(Control::If, ib) => self.check_if_stmt(ib, env, in_style).await,
            HirStmt::Control(Control::Match, mb) => self.check_match_stmt(mb, env, in_style).await,
            HirStmt::Control(Control::For, fb) => self.check_for_stmt(fb, env).await,
            HirStmt::Control(Control::Provide(op), pb) => self.check_provide_stmt(op, pb, env),
            HirStmt::Control(Control::Consume(is_inout), cb) => {
                self.check_consume_stmt(is_inout, cb, env);
            }
            HirStmt::Control(Control::On(_), ob) => self.check_on_stmt(ob, env).await,
            HirStmt::Control(Control::WriteIntent, _)
                if self.body.root().kind == ItemKind::Keyframes =>
            {
                let owner = self.owner;
                self.resolver
                    .error_owner(owner, "E504", "keyframes cannot emit events")
            }
            HirStmt::Control(Control::Emit, eb) => self.check_emit_stmt(eb, env),
            HirStmt::Control(Control::WriteIntent, wb) => self.check_write_intent_stmt(wb, env),
            HirStmt::Control(Control::Set, sb) => self.check_set_stmt(sb, env),
            HirStmt::Control(Control::CommandContext, cb) => {
                for s in self.body.block(cb).unwrap_or_default() {
                    if let HirStmt::Attr(aid) = *s
                        && let Some(HirAttr::Property(_, eid)) = self.body.attrs().get(aid)
                    {
                        let ty = self.check_expr(*eid, env, None);
                        self.check_sink(*eid, ty, TaintSink::CommandContext);
                    }
                }
            }
            HirStmt::Control(Control::Spread(_), sc) if self.body.root().kind == ItemKind::Skin => {
                self.check_skin_spread(sc, env);
            }
            HirStmt::SkinMatch(id) => {
                if let Some(m) = self.body.skin_matches().get(id) {
                    self.check_match_arms(m.arms, Some(m.input), env, true, true)
                        .await;
                }
            }
            HirStmt::Rule(rid) => self.check_rule(rid, env).await,
            HirStmt::Attr(aid) => self.check_attr(aid, env, in_style),
            HirStmt::Control(
                Control::Override
                | Control::Part
                | Control::Scope
                | Control::Handler
                | Control::ExportGroup(_),
                b,
            ) => self.check_nested_block(b, env, in_style).await,
            HirStmt::Motion(crate::hir::Motion::Frame, b) => {
                let mut props = UniqueDeclTable::default();
                let owner = self.owner;
                for stmt in self.body.block(b).unwrap_or_default() {
                    if let HirStmt::Attr(id) = *stmt
                        && let Some(HirAttr::Property(Some(k), _)) = self.body.attrs().get(id)
                        && let Some(site) = checked_span(self.snapshot, owner, id)
                        && let Some(first) = props.record(self.body.text(*k), site)
                    {
                        self.resolver.duplicate(
                            owner,
                            "E_DUPLICATE_PROP",
                            "keyframe property",
                            site,
                            first,
                        );
                    }
                }
                self.check_block_stmts(b, env, true).await
            }
            HirStmt::Motion(crate::hir::Motion::Choreography, cb) => {
                for s in self.body.block(cb).unwrap_or_default() {
                    if let HirStmt::Expr(eid) = *s {
                        let ty = self.check_expr(eid, env, None);
                        self.check_sink(
                            eid,
                            ty,
                            TaintSink::DiscriminantOrNullCheck("a choreography scrutinee"),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn check_let(&mut self, b: Block, env: &mut LocalEnv) {
        let stmts = self.body.block(b).unwrap_or_default();
        let pat = stmts.iter().find_map(|s| match *s {
            HirStmt::Pattern(p) => Some(p),
            _ => None,
        });
        let expected = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(self.owner, self.body, t, &env.subst)
                    .ok()
            });
        let expr_id = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        if let Some(eid) = expr_id {
            let ty = match expected {
                Some(exp) => self.check_expr_assigned(eid, env, exp),
                None => self.check_expr(eid, env, None),
            };
            if let Some(p) = pat {
                let projections = self.projected_values(eid, env);
                let value = domains::integer(self.body, eid, env).or_else(|| {
                    let first = domains::integer(self.body, *projections.first()?, env)?;
                    projections
                        .iter()
                        .all(|v| domains::integer(self.body, *v, env) == Some(first))
                        .then_some(first)
                });
                self.bind_pattern(p, ty, env);
                if let Some(HirPattern::Bind(n)) = self.body.patterns().get(p)
                    && let Some(name) = self.body.text(*n)
                {
                    env.immutable.insert(name.into(), eid);
                    if let Some(i) = value {
                        env.int_constants.insert(name.into(), i);
                    }
                }
            }
        }
    }

    fn check_declaration(&mut self, kind: Declaration, b: Block, env: &mut LocalEnv) {
        let stmts = self.body.block(b).unwrap_or_default();
        let name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Binder(sym) => self.body.text(sym).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        let expected = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(self.owner, self.body, t, &env.subst)
                    .ok()
            });
        let init = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        let ty = if let Some(eid) = init {
            match expected {
                Some(exp) => self.check_expr_assigned(eid, env, exp),
                None => self.check_expr(eid, env, None),
            }
        } else {
            expected.unwrap_or_else(|| self.resolver.types.unknown())
        };
        env.bind(name.clone(), ty, kind == Declaration::State, false, false);
        if kind == Declaration::Computed
            && let Some(init) = init
        {
            env.immutable.insert(name, init);
        }
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_rule(&mut self, rid: Handle<crate::hir::RuleArm>, env: &LocalEnv) {
        if let Some(rule) = self.body.rules().get(rid) {
            let mut branch_env = env.clone();
            for (condition, block) in super::rule_branches(self.body, rule) {
                let mut local = branch_env.clone();
                if let Some(e) = condition {
                    let mut guard = branch_env.clone();
                    guard.in_pseudo = true;
                    guard.container_query = provenance::any(
                        self.body,
                        e,
                        &guard,
                        |_, x| matches!(x, HirExpr::Field { base, .. } if body_path_string(self.body, base).as_deref() == Some("container")),
                    );
                    let boolean = self.prim(PrimitiveType::Bool);
                    let ty = self.check_expr(e, &guard, Some(boolean));
                    self.check_sink(e, ty, TaintSink::ControlFlowCondition);
                    if self.resolver.types.taint(ty) == Taint::Public
                        && !self.resolver.types.is_indeterminate(ty)
                        && ty != boolean
                    {
                        self.expr_error(e, "E205", "when guard must be Bool");
                    }
                    self.assume(e, true, &mut local);
                    self.assume(e, false, &mut branch_env);
                    local.scroll_guard |= self.reads_scroll(e, env);
                }
                self.check_block_stmts(block, &mut local, true).await;
            }
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn check_skin_spread(&mut self, block: Block, env: &LocalEnv) {
        let body = self.body;
        let Some(target) = body
            .block(block)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            })
        else {
            return;
        };
        let args = body.block_arguments(block).unwrap_or_default();
        let skin = body_path_string(body, target)
            .and_then(|name| self.universe.resolve(self.owner.file, &name))
            .filter(|sym| sym.kind == ItemKind::Skin)
            .and_then(|sym| {
                self.universe
                    .body(sym.owner)
                    .map(|(_, _, skin)| (sym.owner, skin))
            });
        let Some((owner, skin)) = skin else {
            self.expr_error(target, "E416", "expected a skin spread target");
            for e in args
                .get(body.args())
                .unwrap_or_default()
                .iter()
                .copied()
                .filter_map(actual)
            {
                let ty = self.check_expr(e, env, None);
                self.check_sink(e, ty, TaintSink::SkinSelector);
            }
            return;
        };
        self.binding_targets.insert(
            target.index(),
            BindingTarget::Declaration(owner, ItemKind::Skin),
        );
        for (e, expected) in self.skin_arguments(target, args, owner, skin) {
            if matches!(body.exprs().get(e), Some(HirExpr::TokenRef(..))) {
                self.expr_error(
                    e,
                    "E416",
                    "skin spread arguments require discrete parameters or constants",
                );
            }
            let ty = self.check_expr(e, env, expected);
            self.check_skin_selector(owner, e, ty, expected);
        }
    }

    fn skin_arguments(
        &mut self,
        call: ExprId,
        args: crate::hir::Slice<HirArg>,
        owner: OwnerId,
        skin: &BodyHir,
    ) -> Vec<(ExprId, Option<TypeId>)> {
        let params = skin.params().values();
        let bound = self.bind_arguments(call, args, owner, skin, params);
        // Skin annotations are closed over the declaration, even inside a generic component.
        let subst = TypeSubst::new();
        args.get(self.body.args())
            .unwrap_or_default()
            .iter()
            .zip(bound.actual_to_formal)
            .filter_map(|(&arg, formal)| {
                let e = actual(arg)?;
                let expected = formal
                    .and_then(|i| params[i].ty)
                    .and_then(|t| self.resolver.resolve_hir_type(owner, skin, t, &subst).ok());
                Some((e, expected))
            })
            .collect()
    }

    fn check_skin_selector(
        &mut self,
        owner: OwnerId,
        e: ExprId,
        ty: TypeId,
        expected: Option<TypeId>,
    ) {
        if let Some(expected) = expected
            && !self.resolver.types.assignable_direct(ty, expected)
        {
            self.skin_argument_error(owner, self.expr_span(e), "invalid skin parameter");
        }
        self.check_sink(e, ty, TaintSink::SkinSelector);
    }

    fn skin_argument_error(
        &mut self,
        owner: OwnerId,
        site: Option<(u32, u32)>,
        message: impl Into<String>,
    ) {
        let mut diagnostic =
            CompilerDiagnostic::error("E416", self.universe.path(self.owner.file), site, message);
        if let Some((snapshot, _, _)) = self.universe.body(owner)
            && let Some(span) = owner_span(snapshot, owner)
        {
            diagnostic.related_spans = RelatedSpan {
                path: self.universe.path(owner.file).to_owned(),
                span,
                message: "skin declared here".into(),
            }
            .into();
        }
        self.resolver.diagnostics.push(diagnostic);
    }

    fn bind_arguments(
        &mut self,
        call: ExprId,
        args: crate::hir::Slice<HirArg>,
        owner: OwnerId,
        callee: &BodyHir,
        params: &[crate::hir::HirParam],
    ) -> BoundArguments {
        let actuals = args.get(self.body.args()).unwrap_or_default();
        let bound = BoundArguments::bind(self.body, actuals, callee, params);
        let skin = callee.root().kind == ItemKind::Skin;
        let mut unknown = UniqueDeclTable::default();
        for (i, &formal) in bound.actual_to_formal.iter().enumerate() {
            let site = self.argument_span(args.start() + i);
            if let Some(j) = formal {
                if let Some(first) = bound.supplied[j]
                    && first != i
                    && let (Some(site), Some(first)) =
                        (site, self.argument_span(args.start() + first))
                {
                    self.resolver
                        .duplicate(self.owner, "E207", "call argument", site, first);
                    if skin {
                        self.skin_argument_error(
                            owner,
                            Some(site),
                            "a skin selector must have a single value",
                        );
                    }
                }
            } else {
                if bound.positional_after_named(i, actuals[i]) {
                    self.push_error(site, "E205", "positional argument after a named argument");
                    continue;
                }
                if let HirArg::Named(k, _) = actuals[i]
                    && let Some(site) = site
                    && let Some(first) = unknown.record(self.body.text(k), site)
                {
                    self.resolver
                        .duplicate(self.owner, "E207", "call argument", site, first);
                }
                if skin {
                    self.skin_argument_error(owner, site, "unknown or excess skin argument");
                } else {
                    self.push_error(site, "E205", "unknown or excess function argument");
                }
            }
        }
        for i in bound.missing(params) {
            let name = callee.text(params[i].name).unwrap_or_default();
            if skin {
                self.skin_argument_error(
                    owner,
                    self.expr_span(call),
                    format!("missing skin parameter {name}"),
                );
            } else {
                self.expr_error(call, "E205", format!("missing function parameter {name}"));
            }
        }
        bound
    }

    fn argument_span(&self, index: usize) -> Option<(u32, u32)> {
        let item = self.snapshot.item_id(self.owner.local)?;
        let span = self.snapshot.source_map().argument(item, index)?;
        Some((span.start, span.end))
    }

    fn check_attr(&mut self, aid: Handle<HirAttr>, env: &LocalEnv, in_style: bool) {
        if let Some(HirAttr::Property(key, eid)) = self.body.attrs().get(aid) {
            let prop = key.and_then(|s| self.body.text(s)).unwrap_or_default();
            let sink_ty = env.secret_sink_node.and_then(|node_name| {
                secret_sink_type_for(node_name, prop, &mut self.resolver.types)
            });
            if let Some(expected) = sink_ty {
                let ty = self.check_expr(*eid, env, Some(expected));
                self.check_secret_sink_type(*eid, ty, expected);
                if self.resolver.types.taint(ty) == Taint::OuterSecret
                    && let Some(axes) = env.secret_axes
                    && let Some((w, h)) = TaintFirewall::require_secret_axes(
                        axes,
                        self.universe.path(self.owner.file),
                        self.expr_span(*eid),
                        &mut self.resolver.diagnostics,
                    )
                {
                    self.layout_requirements.0 |= w;
                    self.layout_requirements.1 |= h;
                }
            } else {
                let ty =
                    self.check_domain(env.property_target.as_ref(), aid, prop, *eid, env, in_style);
                TaintFirewall::check_sink(
                    &self.resolver.types,
                    ty,
                    TaintSink::StyleOrGeometryProp(prop),
                    self.universe.path(self.owner.file),
                    checked_span(self.snapshot, self.owner, *eid),
                    &mut self.resolver.diagnostics,
                );
            }
        }
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_nested_block(&mut self, b: Block, env: &LocalEnv, in_style: bool) {
        let mut nested = env.clone();
        self.check_block_stmts(b, &mut nested, in_style).await;
    }

    async fn check_node(&mut self, nid: NodeId, env: &LocalEnv) {
        if let Some((block, ref mut child)) = self.check_node_header(nid, env) {
            self.check_block_stmts(block, child, false).await;
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn check_node_header(&mut self, nid: NodeId, env: &LocalEnv) -> Option<(Block, LocalEnv)> {
        let node = self.body.nodes().get(nid)?;
        let tag = nominal_name(self.body, node.tag).unwrap_or_default();
        if tag == "host_slot" {
            let key = crate::sema::component::node_prop_expr(self.body, node, "key");
            if !matches!(key.and_then(|id|self.body.exprs().get(id)), Some(HirExpr::Literal(Literal::Str(v)|Literal::RawStr(v))) if self.body.text(*v).and_then(crate::sema::decode_literal_string).is_some_and(|s|!s.is_empty()))
                || crate::sema::component::node_prop_expr(self.body, node, "id").is_some()
            {
                self.resolver.error_at(
                    self.owner,
                    nid,
                    "E205",
                    "host_slot requires a nonempty literal key",
                );
            }
        }
        for stmt in crate::sema::component::structure::node_items(self.body, node) {
            if let HirStmt::Attach(id) = stmt
                && let Some(a) = self.body.attachments().get(id)
            {
                if let Some(p) = a.patch {
                    self.patch(p, env);
                }
                let crate::hir::AttachmentKind::Directive(d) = a.kind else {
                    continue;
                };
                for &arg in a.args.get(self.body.args()).unwrap_or_default() {
                    let HirArg::Named(n, e) = arg else { continue };
                    let Some(field) = self.body.text(n) else {
                        continue;
                    };
                    if !matches!(
                        (d.name(), field),
                        ("focus", "request") | ("animation", "restart" | "delay")
                    ) {
                        continue;
                    }
                    let ty = self.check_expr(e, env, None);
                    let t = &self.resolver.types;
                    let inner = t.strip_option(ty);
                    if t.taint(ty) != Taint::Public {
                        self.push_error(
                            self.expr_span(e),
                            "E501",
                            "secret values cannot drive an impulse",
                        );
                    } else if field == "delay" {
                        if !t.is_indeterminate(ty)
                            && t.as_primitive(ty) != Some(PrimitiveType::Duration)
                        {
                            self.push_error(self.expr_span(e), "E205", "delay expects Duration");
                        }
                    } else if !t.is_indeterminate(ty)
                        && !(t.is_enum(inner)
                            || matches!(
                                t.as_primitive(inner),
                                Some(
                                    PrimitiveType::Int
                                        | PrimitiveType::U64
                                        | PrimitiveType::String
                                        | PrimitiveType::Bool
                                )
                            ))
                    {
                        self.push_error(
                            self.expr_span(e),
                            "E205",
                            format!("{field} expects a discrete value"),
                        );
                    }
                }
            }
        }
        let mut handlers = BTreeSet::new();
        for stmt in crate::sema::component::structure::node_items(self.body, node) {
            if let HirStmt::Control(Control::On(_), block) = stmt
                && let Some(event) =
                    self.body
                        .block(block)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Label(k) => self.body.text(k),
                            _ => None,
                        })
                && !handlers.insert(event)
            {
                self.resolver.error_at(
                    self.owner,
                    nid,
                    "E207",
                    format!("duplicate event handler for {event}"),
                );
            }
        }
        let callee_sym = self
            .universe
            .resolve(self.owner.file, &tag)
            .filter(|s| s.kind == ItemKind::Component);
        let callee_owner = callee_sym.as_ref().map(|s| s.owner);

        let contract = callee_owner.and_then(|o| self.universe.component_contracts.get(&o));
        let native_tag = env
            .wrapped
            .as_ref()
            .filter(|(id, _)| *id == nid)
            .map(|(_, t)| t.clone())
            .or_else(|| {
                contract.and_then(|c| {
                    c.wraps
                        .as_ref()
                        .map(|w| w.path.clone())
                        .or_else(|| c.forwarded_root.as_ref().map(|r| r.tag.clone()))
                })
            })
            .unwrap_or_else(|| tag.clone());
        let target = PropertyTarget {
            tag: native_tag,
            element: if crate::sema::component::node_prop_expr(self.body, node, "role")
                .and_then(|e| dot_member_name(self.body, e))
                == Some("scroll_view")
            {
                "scroll_view".to_owned()
            } else {
                contract
                    .and_then(|c| c.forwarded_root.as_ref())
                    .map_or_else(|| tag.clone(), |r| r.tag.clone())
            },
            forwarded: callee_owner.is_some()
                || (env.wrapped.is_none()
                    && crate::sema::component::node_has_root_spread(self.body, node)),
        };
        let control = if callee_owner.is_none() {
            self.universe.control(self.owner.file, &tag)
        } else {
            None
        };
        if let Some(c) = contract
            && !c.events.is_empty()
            && c.wraps.is_none()
        {
            for event in handlers {
                if !c.events.contains_key(event) {
                    self.resolver.error_at(
                        self.owner,
                        nid,
                        "E408",
                        format!("unknown component event {event}"),
                    );
                }
            }
        }
        self.forwarded_modes(nid, node, contract, env);
        // Prepare callee parameter info & generic substitution.
        let mut callee_params = BTreeMap::new();
        let mut callee_generics = Vec::new();
        let mut callee_subst = TypeSubst::new();
        let mut callee_body_ref: Option<&BodyHir> = None;

        if let Some(c_owner) = callee_owner
            && let Some((_, _, c_body)) = self.universe.body(c_owner)
        {
            callee_body_ref = Some(c_body);
            callee_generics = extract_type_params(c_body);
            let explicit_args = nominal_type_args(self.body, node.tag);
            for (gname, arg_ty_h) in callee_generics.iter().zip(explicit_args) {
                if let Ok(resolved) = self
                    .resolver
                    .resolve_hir_type(self.owner, self.body, arg_ty_h, &env.subst)
                {
                    callee_subst.insert(gname.clone(), resolved);
                }
            }
            for (_, p) in extract_param_handles(c_body) {
                if is_root_props_param(&p) {
                    continue;
                }
                let pname = c_body.text(p.name).unwrap_or_default().to_owned();
                callee_params.insert(pname, (p.ty, p.inout));
            }
        }

        if let Some(c_body) = callee_body_ref {
            let mut supplied = BTreeMap::new();
            let mut written = UniqueDeclTable::default();
            if let Some(a) = node_actuals_block(self.body, node) {
                for s in self.body.block(a).unwrap_or_default() {
                    if let HirStmt::Attr(id) = *s {
                        let (key, op) = match self.body.attrs().get(id) {
                            Some(HirAttr::Property(None, _)) => {
                                self.resolver.error_at(
                                    self.owner,
                                    id,
                                    "E408",
                                    "component arguments must be named",
                                );
                                continue;
                            }
                            Some(HirAttr::Property(Some(k), _)) => (*k, BindOp::Value),
                            Some(HirAttr::Binding(k, op, _)) => (*k, *op),
                            _ => continue,
                        };
                        let key = self.body.text(key).unwrap_or_default();
                        supplied.entry(key).or_insert(op);
                        if callee_params.contains_key(key)
                            && let Some(site) = checked_span(self.snapshot, self.owner, id)
                            && let Some(first) = written.record(key, site)
                        {
                            self.resolver.duplicate(
                                self.owner,
                                "E207",
                                "component argument",
                                site,
                                first,
                            );
                        }
                    }
                }
            }
            if !extract_param_handles(c_body)
                .into_iter()
                .any(|(_, p)| is_root_props_param(&p))
            {
                for &arg in supplied.keys() {
                    if !callee_params.contains_key(arg)
                        && !matches!(arg, "key" | "skin")
                        && !crate::model::nodes::NodeProperties::STYLES.accepts(arg)
                        && contract.is_none_or(|c| c.wraps.is_none())
                    {
                        self.resolver.error_at(
                            self.owner,
                            nid,
                            "E408",
                            format!("unknown argument `{arg}`"),
                        );
                    }
                }
            }
            for (_, p) in extract_param_handles(c_body) {
                if is_root_props_param(&p) {
                    continue;
                }
                let key = c_body.text(p.name).unwrap_or_default();
                let actual = supplied.get(key).copied();
                if p.inout == Some(crate::hir::InoutMode::Required)
                    && actual != Some(BindOp::Writable)
                {
                    self.resolver.error_at(
                        self.owner,
                        nid,
                        "E407",
                        format!("{key} requires a writable binding"),
                    );
                } else if p.inout.is_none() && p.default.is_none() && actual.is_none() {
                    self.resolver.error_at(
                        self.owner,
                        nid,
                        "E408",
                        format!("missing required property {key}"),
                    );
                }
            }
        }
        // Check node actuals.
        let mut seen_props: BTreeMap<String, (ExprId, TypeId)> = BTreeMap::new();
        let mut saw_secret_text_prop = false;
        let single_line_input = matches!(tag.as_str(), "TextInput" | "text_input");
        let secret_sink_node = match tag.as_str() {
            "text" => Some("text"),
            "rich_text" => Some("rich_text"),
            "TextInput" | "text_input" => Some("text_input"),
            "TextArea" | "text_area" => Some("text_area"),
            _ => None,
        };

        if let Some(actuals) = node_actuals_block(self.body, node) {
            let mut items =
                std::borrow::Cow::Borrowed(self.body.block(actuals).unwrap_or_default());
            // Source segments govern duplicates. The effective values below
            // survive spreads and may be visited in generic inference order.
            let mut direct = UniqueDeclTable::default();
            for stmt in items.iter() {
                let HirStmt::Attr(aid) = *stmt else { continue };
                let k = match self.body.attrs().get(aid) {
                    Some(HirAttr::Spread(_)) => {
                        direct = UniqueDeclTable::default();
                        continue;
                    }
                    Some(HirAttr::Property(key, _)) => key
                        .and_then(|s| self.body.text(s))
                        .or_else(|| control?.positional.as_deref())
                        .unwrap_or_else(|| positional_prop_name(&tag)),
                    Some(HirAttr::Binding(key, _, _)) => self.body.text(*key).unwrap_or_default(),
                    _ => continue,
                };
                if !callee_params.contains_key(k)
                    && let Some(site) = checked_span(self.snapshot, self.owner, aid)
                    && let Some(first) = direct.record(k, site)
                {
                    self.resolver.duplicate(
                        self.owner,
                        "E_DUPLICATE_PROP",
                        &format!("property {k}"),
                        site,
                        first,
                    );
                }
            }
            if !callee_generics.is_empty() {
                items.to_mut().sort_by_key(|stmt| {
                    let HirStmt::Attr(aid) = *stmt else { return false; };
                    matches!(self.body.attrs().get(aid), Some(HirAttr::Property(_,e)) if self.bare_zero(*e))
                });
            }
            for stmt in items.iter() {
                if let HirStmt::Attr(aid) = *stmt
                    && let Some(attr) = self.body.attrs().get(aid)
                {
                    match *attr {
                        HirAttr::Property(key_sym, eid) => {
                            let k = key_sym
                                .and_then(|s| self.body.text(s))
                                .or_else(|| control?.positional.as_deref())
                                .unwrap_or_else(|| positional_prop_name(&tag))
                                .to_owned();
                            let ty = if let (Some(c_owner), Some(c_body), Some(&(param_ty_h, _))) =
                                (callee_owner, callee_body_ref, callee_params.get(&k))
                            {
                                if let Some(th) = param_ty_h
                                    && !callee_generics.is_empty()
                                {
                                    let hint = self
                                        .resolver
                                        .resolve_hir_type(c_owner, c_body, th, &callee_subst)
                                        .ok();
                                    let inferred = self.check_expr(eid, env, hint);
                                    self.resolver.infer_hir_type_args(
                                        c_owner.file,
                                        c_body,
                                        th,
                                        inferred,
                                        &callee_generics,
                                        &mut callee_subst,
                                    );
                                    if let Ok(expected) = self.resolver.resolve_hir_type(
                                        c_owner,
                                        c_body,
                                        th,
                                        &callee_subst,
                                    ) {
                                        self.assign_value(eid, inferred, expected)
                                    } else {
                                        inferred
                                    }
                                } else if let Some(th) = param_ty_h {
                                    if let Ok(expected) = self.resolver.resolve_hir_type(
                                        c_owner,
                                        c_body,
                                        th,
                                        &callee_subst,
                                    ) {
                                        self.check_expr_assigned(eid, env, expected)
                                    } else {
                                        self.check_expr(eid, env, None)
                                    }
                                } else {
                                    self.check_expr(eid, env, None)
                                }
                            } else if let Some(sink_ty) = secret_sink_node
                                .and_then(|n| secret_sink_type_for(n, &k, &mut self.resolver.types))
                            {
                                self.reject_scroll(eid, env);
                                let ty = self.check_expr(eid, env, Some(sink_ty));
                                self.check_secret_sink_type(eid, ty, sink_ty);
                                if self.resolver.types.taint(ty) == Taint::OuterSecret {
                                    saw_secret_text_prop = true;
                                }
                                ty
                            } else if k == "skin" {
                                self.check_skin_prop_expr(eid, env)
                            } else {
                                let ty = if let Some(control) = control {
                                    self.catalog_property(control, aid, &k, eid, env)
                                } else {
                                    self.check_domain(Some(&target), aid, &k, eid, env, false)
                                };
                                TaintFirewall::check_sink(
                                    &self.resolver.types,
                                    ty,
                                    TaintSink::StyleOrGeometryProp(&k),
                                    self.universe.path(self.owner.file),
                                    checked_span(self.snapshot, self.owner, eid),
                                    &mut self.resolver.diagnostics,
                                );
                                ty
                            };
                            if let Some(root) = contract
                                && let Some(mask) = root.root_capability_mask
                                && !callee_params.contains_key(&k)
                                && !matches!(k.as_str(), "key" | "skin")
                                && {
                                    let caps = crate::sema::root_property_caps(self.body, &k, eid);
                                    if caps != 0 {
                                        caps & !root
                                            .forwarded_root
                                            .as_ref()
                                            .map_or(mask, |r| r.capability_mask & mask)
                                            != 0
                                    } else {
                                        !target.accepts_non_visual(
                                            &k,
                                            root.forwarded_root
                                                .as_ref()
                                                .and_then(|r| r.controller.as_ref())
                                                .map(|c| c.0.as_str()),
                                        )
                                    }
                                }
                            {
                                self.resolver.error_at(
                                    self.owner,
                                    aid,
                                    "E412",
                                    format!("root does not grant {k}"),
                                );
                            }
                            seen_props.insert(k, (eid, ty));
                        }
                        HirAttr::Binding(key_sym, op, bblock) => {
                            let k = self.body.text(key_sym).unwrap_or_default().to_owned();
                            if callee_owner.is_some()
                                && !matches!(
                                    (callee_params.get(&k).and_then(|p| p.1), op),
                                    (Some(_), BindOp::Writable)
                                        | (
                                            Some(
                                                crate::hir::InoutMode::PureRelay
                                                    | crate::hir::InoutMode::LocalState(_)
                                            ),
                                            BindOp::Forward
                                        )
                                )
                            {
                                self.resolver.error_at(
                                    self.owner,
                                    aid,
                                    "E205",
                                    format!("{k} requires a compatible inout parameter"),
                                );
                            }
                            if tag == "render_slot" && k == "id" {
                                self.resolver.error_at(
                                    self.owner,
                                    aid,
                                    "E205",
                                    "render_slot id is read-only",
                                );
                            }
                            let read_only = match control {
                                Some(catalog) => match catalog.property(&k) {
                                    Some(property) => {
                                        !property.modes.contains(&crate::catalog::Mode::Write)
                                    }
                                    None => catalog.outputs.iter().any(|output| output.key == k),
                                },
                                None => {
                                    callee_owner.is_none()
                                        && crate::model::nodes::Controller::for_tag(&target.tag)
                                            .and_then(|controller| controller.projected_output(&k))
                                            .is_some()
                                }
                            };
                            if matches!(op, BindOp::Writable | BindOp::Forward) && read_only {
                                self.resolver.error_at(
                                    self.owner,
                                    aid,
                                    "E205",
                                    format!("unsupported binding mode for {k}"),
                                );
                            }
                            let expected =
                                if let (Some(c_owner), Some(c_body), Some(&(Some(th), _))) =
                                    (callee_owner, callee_body_ref, callee_params.get(&k))
                                {
                                    if !callee_generics.is_empty() {
                                        let actual = self
                                            .body
                                            .block(bblock)
                                            .unwrap_or_default()
                                            .iter()
                                            .find_map(|stmt| match *stmt {
                                                HirStmt::Expr(e) => {
                                                    Some(self.channel_operand(e, env, None).0)
                                                }
                                                HirStmt::Control(Control::Place, b) => {
                                                    Some(self.check_place_block(b, env))
                                                }
                                                _ => None,
                                            });
                                        if let Some(ty) = actual {
                                            self.resolver.infer_hir_type_args(
                                                c_owner.file,
                                                c_body,
                                                th,
                                                ty,
                                                &callee_generics,
                                                &mut callee_subst,
                                            );
                                        }
                                    }
                                    self.resolver
                                        .resolve_hir_type(c_owner, c_body, th, &callee_subst)
                                        .ok()
                                } else {
                                    None
                                };
                            self.check_channel_binding_block(op, bblock, env, expected);
                        }
                        HirAttr::Spread(_) => {}
                    }
                }
            }
        }

        if let Some(control) = control {
            for prop in &control.properties {
                if prop.required
                    && !seen_props
                        .keys()
                        .any(|k| control.property(k).is_some_and(|p| p.key == prop.key))
                {
                    self.resolver.error_at(
                        self.owner,
                        nid,
                        "E205",
                        format!("`{tag}` requires property `{}`", prop.key),
                    );
                }
            }
        }
        let wrapped = env
            .wrapped
            .as_ref()
            .filter(|(root, _)| *root == nid)
            .and_then(|(_, path)| {
                let pkg = self.universe.scope(self.owner.file)?.package;
                let (catalogs, index) = self.universe.catalogs?.get(pkg)?;
                catalogs.resolve_wrapper(index, path)
            });
        if let Some(control) = control
            .or(wrapped)
            .filter(|control| control.package != "fret-base")
        {
            let tag = &control.key;
            let mut counts = BTreeMap::new();
            let mut deferred = false;
            let mut pending = vec![node.children];
            while let Some(block) = pending.pop() {
                for &stmt in self.body.block(block).unwrap_or_default() {
                    match stmt {
                        HirStmt::Node(id) => {
                            let Some(child) = self.body.nodes().get(id) else {
                                continue;
                            };
                            for &item in self.body.block(child.children).unwrap_or_default() {
                                if let HirStmt::Part(id) = item
                                    && let Some(name) = self
                                        .body
                                        .parts()
                                        .get(id)
                                        .and_then(|p| self.body.text(p.name))
                                {
                                    *counts.entry(name).or_insert(0usize) += 1;
                                }
                            }
                            let Some(name) = nominal_name(self.body, child.tag) else {
                                continue;
                            };
                            if self
                                .universe
                                .resolve(self.owner.file, &name)
                                .is_some_and(|sym| sym.kind == ItemKind::Component)
                            {
                                deferred = true;
                            } else if crate::model::nodes::Controller::for_node_tag(&name).is_none()
                                && self.universe.control(self.owner.file, &name).is_none()
                            {
                                pending.push(child.children);
                            }
                        }
                        // Only the mounted tree can determine the number of parts
                        // contributed by dynamic branches and slot contents.
                        HirStmt::Control(
                            Control::If | Control::For | Control::Match | Control::Fill(_),
                            _,
                        )
                        | HirStmt::Slot(_) => deferred = true,
                        HirStmt::Control(Control::Scope, inner) => pending.push(inner),
                        _ => {}
                    }
                }
            }
            let count = |id: &str| {
                counts
                    .get(crate::catalog::source_key(id).as_str())
                    .copied()
                    .unwrap_or_default()
            };
            for part in &control.parts {
                if part.placement == crate::catalog::Placement::Root {
                    continue;
                }
                let actual = count(&part.id);
                let required = part
                    .required_when
                    .as_deref()
                    .is_none_or(|id| id == "root" || count(id) > 0);
                let message = if !deferred && required && actual < part.min {
                    format!("`{tag}` requires part `{}`", part.id)
                } else if part.max.is_some_and(|max| actual > max) {
                    format!("`{tag}` has too many `{}` parts", part.id)
                } else {
                    continue;
                };
                self.resolver.error_at(self.owner, nid, "E205", message);
            }
        }
        // Compute axes of this node for child/secret-text containment.
        let (parent_w, parent_h) = env.parent_axes;
        let axis_for = |prop_key: &str, parent: Axis, this: &ExprChecker<'_>| -> Axis {
            seen_props
                .get(prop_key)
                .or_else(|| seen_props.get("size"))
                .map_or(Axis::Intrinsic, |&(eid, ty)| {
                    // A token default cannot prove containment across theme changes.
                    let folded = body_path_string(this.body, eid)
                        .filter(|name| !env.locals.contains_key(name))
                        .and_then(|name| this.universe.resolve(this.owner.file, &name))
                        .filter(|sym| matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias))
                        .and_then(|sym| this.resolver.axis_constant(sym.owner));
                    TaintFirewall::classify_axis_expr(
                        this.body,
                        eid,
                        ty,
                        folded.as_ref(),
                        &this.resolver.types,
                        parent,
                    )
                })
        };
        let width = axis_for("w", parent_w, self);
        let height = axis_for("h", parent_h, self);

        // Check generic or concrete callee component!
        let mut attached = Payloads::default();
        let mut attached_axes = BTreeMap::new();
        if let Some(c_owner) = callee_owner {
            let instantiate = !callee_generics.is_empty() && !callee_subst.is_empty();
            if instantiate && self.instantiation_depth >= 8 {
                self.resolver.error_at(
                    self.owner,
                    nid,
                    "E216",
                    "generic instantiation depth exceeded",
                );
            } else if instantiate && let Some((c_snap, _, c_body)) = self.universe.body(c_owner) {
                // Re-check generic component body with concrete substituted types so
                // generics can NEVER launder `Secret<T>`!
                let mut sub = ExprChecker::new(
                    self.universe,
                    c_owner,
                    c_snap,
                    c_body,
                    self.instantiation_depth + 1,
                );
                let c_wraps = self
                    .universe
                    .component_contracts
                    .get(&c_owner)
                    .and_then(|c| c.wraps.clone());
                let mut sub_subst = TypeSubst::new();
                for (k, &v) in &callee_subst {
                    let copied =
                        sub.resolver
                            .types
                            .import(&self.resolver.types, v, &TypeSubst::new());
                    sub_subst.insert(k.clone(), copied);
                }
                sub.check_component_with_subst(
                    &sub_subst,
                    c_wraps.as_ref(),
                    component_body_block(c_body)
                        .and_then(|sc| c_body.block(sc))
                        .and_then(|ss| {
                            ss.iter().find_map(|s| match *s {
                                HirStmt::Node(id) => Some(id),
                                _ => None,
                            })
                        }),
                    (Axis::Parent, Axis::Parent),
                );
                attached = sub
                    .payloads
                    .copy_into(&sub.resolver.types, &mut self.resolver.types);
                attached_axes = sub.slot_axes;
                self.resolver.diagnostics.extend(sub.resolver.diagnostics);
                self.propagate_callee_secret_axes(nid, sub.layout_requirements, env.parent_axes);
            } else if let Some(contract) = self.universe.component_contracts.get(&c_owner) {
                if let Some(payloads) = &contract.payloads {
                    attached = payloads
                        .fields
                        .copy_into(&payloads.types, &mut self.resolver.types);
                }
                attached_axes.clone_from(&contract.slot_parent_axes);
                self.propagate_callee_secret_axes(
                    nid,
                    contract.taint_surface.secret_layout_requirements,
                    env.parent_axes,
                );
            }
        }

        // Check secret text / wrapped TextInput containment on this node.
        let wrapped_secret = env.secret_host_root.filter(|&(root_id, _)| root_id == nid);
        let one_line = match seen_props.get("max_lines") {
            Some(&(eid, ty)) if !self.resolver.types.is_null(ty) => {
                matches!(
                    self.body.exprs().get(unwrap_group(self.body, eid)),
                    Some(HirExpr::Literal(Literal::Int(s))) if self.body.text(*s) == Some("1")
                )
            }
            _ => {
                single_line_input
                    || wrapped_secret.is_some_and(|(_, sl)| sl)
                    || seen_props.get("truncate").is_some_and(|&(eid, _)| {
                        matches!(
                            self.body.exprs().get(unwrap_group(self.body, eid)),
                            Some(HirExpr::Literal(Literal::Bool(true)))
                        )
                    })
            }
        };
        if saw_secret_text_prop || wrapped_secret.is_some() {
            let eff_h = if one_line { Axis::Extrinsic } else { height };
            if let Some((req_w, req_h)) = TaintFirewall::require_secret_axes(
                (width, eff_h),
                self.universe.path(self.owner.file),
                checked_span(self.snapshot, self.owner, nid),
                &mut self.resolver.diagnostics,
            ) {
                self.layout_requirements.0 |= req_w;
                self.layout_requirements.1 |= req_h;
                if let Some(q) = self.owner.qualify(self.snapshot, nid) {
                    self.secret_hosts.push(q);
                }
            }
        }

        let body_b = node_body_block(self.body, node)?;
        let mut child_env = env.clone();
        if matches!(tag.as_str(), "scroll_view" | "scroll") {
            child_env.scroll_axis = Some(
                seen_props
                    .get("axis")
                    .map_or("y", |(e, _)| {
                        dot_member_name(self.body, *e).unwrap_or("dynamic")
                    })
                    .into(),
            );
        }
        child_env.native_node = Some(nid);
        child_env.property_target = Some(target);
        child_env.secret_sink_node = secret_sink_node;
        child_env.secret_axes = Some((width, if one_line { Axis::Extrinsic } else { height }));
        child_env.attached = attached;
        child_env.attached_axes = attached_axes
            .into_iter()
            .map(|(k, axes)| (k, combine_slot_axes(axes, env.parent_axes)))
            .collect();
        child_env.parent_axes = if callee_owner.is_some() {
            child_env
                .attached_axes
                .get("")
                .copied()
                .unwrap_or(env.parent_axes)
        } else {
            TaintFirewall::child_axes(
                &tag,
                self.body,
                seen_props.get("display").map(|&(e, _)| e),
                seen_props.get("wrap").map(|&(e, _)| e),
                seen_props.get("dir").map(|&(e, _)| e),
                (width, height),
                env.parent_axes,
            )
        };
        Some((body_b, child_env))
    }

    fn propagate_callee_secret_axes(&mut self, nid: NodeId, req: (bool, bool), parent_axes: Axes) {
        if !req.0 && !req.1 {
            return;
        }
        let check = (
            if req.0 {
                parent_axes.0
            } else {
                Axis::Extrinsic
            },
            if req.1 {
                parent_axes.1
            } else {
                Axis::Extrinsic
            },
        );
        if let Some((rw, rh)) = TaintFirewall::require_secret_axes(
            check,
            self.universe.path(self.owner.file),
            checked_span(self.snapshot, self.owner, nid),
            &mut self.resolver.diagnostics,
        ) {
            self.layout_requirements.0 |= rw;
            self.layout_requirements.1 |= rh;
        }
    }

    fn check_secret_sink_type(&mut self, eid: ExprId, ty: TypeId, sink_ty: TypeId) {
        if self.resolver.types.is_indeterminate(ty) {
            return;
        }
        let inner = self.resolver.types.secret_inner(ty).unwrap_or(ty);
        let is_rich = self.resolver.types.as_primitive(sink_ty) == Some(PrimitiveType::RichText);
        let inner_is_str = self.resolver.types.as_primitive(inner) == Some(PrimitiveType::String);
        if self.resolver.types.is_any_nullable(ty)
            || (inner != sink_ty && !(is_rich && inner_is_str))
        {
            self.push_error(
                self.expr_span(eid),
                "E205",
                "text content has an incompatible or nullable type",
            );
        }
    }

    fn check_skin_prop_expr(&mut self, eid: ExprId, env: &LocalEnv) -> TypeId {
        crate::hir::worklist::run(self, eid, async |mut frame, eid| {
            let eid = unwrap_group(frame.body, eid);
            let Some(expr) = frame.body.exprs().get(eid) else {
                return frame.resolver.types.unknown();
            };
            match *expr {
                HirExpr::List(args) => {
                    for arg in args.get(frame.body.args()).unwrap_or_default() {
                        if let HirArg::Value(e) = *arg {
                            frame.child(e).await;
                        }
                    }
                    frame.prim(PrimitiveType::U64)
                }
                HirExpr::Ternary {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    let bool_ty = frame.prim(PrimitiveType::Bool);
                    let cty = frame.check_expr(cond, env, Some(bool_ty));
                    frame.reject_nullable_bool(cond, cty);
                    frame.check_sink(cond, cty, TaintSink::ControlFlowCondition);
                    frame.child(then_expr).await;
                    frame.child(else_expr).await;
                    frame.prim(PrimitiveType::U64)
                }
                _ => {
                    frame.check_skin_args(eid, env);
                    frame.check_expr(eid, env, None)
                }
            }
        })
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_slot_stmt(&mut self, sid: crate::hir::SlotId, env: &LocalEnv) {
        let Some(slot) = self.body.slots().get(sid) else {
            return;
        };
        let slot_name = slot
            .name
            .and_then(|n| self.body.text(n))
            .unwrap_or_default()
            .to_owned();
        let payload = self.slot_fields(slot.contract, env).await;
        self.record_slot(slot_name, env.parent_axes, payload);
    }

    async fn slot_fields(&mut self, contract: Block, env: &LocalEnv) -> Vec<(String, TypeId)> {
        let mut payload = Vec::new();
        for stmt in self.body.block(contract).unwrap_or_default() {
            match *stmt {
                HirStmt::Control(Control::Payload(true), args_b) => {
                    for arg_stmt in self.body.block(args_b).unwrap_or_default() {
                        if let HirStmt::Control(Control::Payload(false), item_b) = *arg_stmt {
                            let stmts = self.body.block(item_b).unwrap_or_default();
                            let key = stmts.iter().find_map(|s| match *s {
                                HirStmt::Label(sym) | HirStmt::Binder(sym) => self.body.text(sym),
                                _ => None,
                            });
                            if let (Some(k), Some(eid)) = (
                                key,
                                stmts.iter().find_map(|s| match *s {
                                    HirStmt::Expr(e) => Some(e),
                                    _ => None,
                                }),
                            ) {
                                if matches!(k, "anchor" | "handle" | "part" | "relay") {
                                    self.check_expr(eid, env, None);
                                    continue;
                                }
                                if let Some(HirExpr::Ident(symbol)) = self.body.exprs().get(eid)
                                    && let Some(name) = self.body.text(*symbol)
                                    && !env.locals.contains_key(name)
                                    && self.universe.resolve(self.owner.file, name).is_none()
                                {
                                    self.expr_error(
                                        eid,
                                        "E202",
                                        format!("unknown slot payload value {name}"),
                                    );
                                }
                                let ty = self.check_expr(eid, env, None);
                                payload.push((k.to_owned(), ty));
                            }
                        }
                    }
                }
                HirStmt::Control(Control::Scope, fb_b) => {
                    let mut fb_env = env.clone();
                    self.check_block_stmts(fb_b, &mut fb_env, false).await;
                }
                _ => {}
            }
        }
        payload
    }
}

impl<'a> ExprChecker<'a> {
    fn record_slot(&mut self, name: String, axes: Axes, payload: Vec<(String, TypeId)>) {
        self.slot_axes
            .entry(name.clone())
            .and_modify(|prev| {
                prev.0 = prev.0.worst(axes.0);
                prev.1 = prev.1.worst(axes.1);
            })
            .or_insert(axes);
        if payload.is_empty() {
            return;
        }
        let fields = self.payloads.slots.entry(name).or_default();
        for (key, ty) in payload {
            if let Some((_, previous)) = fields.iter_mut().find(|(k, _)| *k == key) {
                if let Some(joined) = self.resolver.types.merge_branch_types(*previous, ty) {
                    *previous = joined;
                } else {
                    self.resolver.error_owner(
                        self.owner,
                        "E410",
                        "incompatible slot payload fields",
                    );
                }
            } else {
                fields.push((key, ty));
            }
        }
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_forward_stmt(&mut self, fid: Handle<crate::hir::Forward>, env: &LocalEnv) {
        let Some(fwd) = self.body.forwards().get(fid) else {
            return;
        };
        let inner = fwd
            .inner
            .and_then(|s| self.body.text(s))
            .unwrap_or_default();
        let outer = fwd
            .effective_outer
            .and_then(|s| self.body.text(s))
            .unwrap_or(inner);
        if fwd.kind == ForwardKind::Event {
            let Some(fields) = env
                .attached
                .events
                .get(inner)
                .cloned()
                .or_else(|| self.controller_event(env, inner))
            else {
                let owner = self.owner;
                self.resolver
                    .error_at(owner, fid, "E408", format!("unknown event {inner}"));
                return;
            };
            if self
                .payloads
                .events
                .get(outer)
                .is_some_and(|prev| prev != &fields)
            {
                let owner = self.owner;
                self.resolver.error_at(owner,fid,"E408",format!("forwarded event {outer} must match payload names, types and Secret qualifiers"));
            }
            self.payloads
                .events
                .insert(outer.to_owned(), fields.clone());
        }
        if fwd.kind != ForwardKind::Slot {
            return;
        }
        let stmts = self.body.block(fwd.payload).unwrap_or_default();
        let fill_env = self.fill_environment(env, inner, stmts);
        let mut payload = env.attached.slots.get(inner).cloned().unwrap_or_default();
        for stmt in stmts {
            if let HirStmt::Control(Control::Scope, block) = *stmt {
                let explicit = self.slot_fields(block, &fill_env).await;
                if !explicit.is_empty() {
                    payload = explicit;
                }
            }
        }
        self.record_slot(outer.to_owned(), fill_env.parent_axes, payload);
    }
}

impl<'a> ExprChecker<'a> {
    fn fill_environment(&mut self, env: &LocalEnv, fill_name: &str, stmts: &[HirStmt]) -> LocalEnv {
        let mut fill_env = env.clone();
        let callee_fields = env
            .attached
            .slots
            .get(fill_name)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if let Some(&axes) = env.attached_axes.get(fill_name) {
            fill_env.parent_axes = axes;
        }

        // Bind fill arguments.
        self.check_fill_fields(fill_name, callee_fields, stmts);
        let mut pos_idx = 0usize;
        for s in stmts {
            if let HirStmt::Control(Control::Bind(is_relay), arg_b) = *s {
                if is_relay {
                    continue;
                }
                let astmts = self.body.block(arg_b).unwrap_or_default();
                let key = astmts.iter().find_map(|x| match *x {
                    HirStmt::Label(sym) => self.body.text(sym),
                    _ => None,
                });
                let binder = astmts.iter().find_map(|x| match *x {
                    HirStmt::Binder(sym) => self.body.text(sym),
                    _ => None,
                });
                let ty = if let Some(k) = key {
                    callee_fields
                        .iter()
                        .find(|(fnm, _)| fnm == k)
                        .map(|(_, t)| *t)
                } else {
                    callee_fields.get(pos_idx).map(|(_, t)| *t)
                }
                .unwrap_or_else(|| self.resolver.types.unknown());
                pos_idx += 1;
                if let Some(bname) = binder {
                    fill_env.bind(bname.to_owned(), ty, false, false, false);
                }
            }
        }

        fill_env
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_fill_stmt(&mut self, fb: Block, env: &LocalEnv, parens: bool) {
        let stmts = self.body.block(fb).unwrap_or_default();
        let fill_name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(sym) => self.body.text(sym),
                _ => None,
            })
            .unwrap_or_default();

        // Omitting the binder list ignores the payload. An explicit list,
        // including the relay form, must account for its declared arity.
        if parens
            && !stmts
                .iter()
                .any(|s| matches!(s, HirStmt::Control(Control::Bind(_), _)))
        {
            let owner = self.owner;
            self.resolver.error_owner(
                owner,
                "E410",
                "an explicit fill binder list cannot be empty",
            );
        }
        let mut fill_env = self.fill_environment(env, fill_name, stmts);
        for s in stmts {
            if let HirStmt::Control(Control::Scope, body_b) = *s {
                self.check_block_stmts(body_b, &mut fill_env, false).await;
            }
        }
    }

    async fn check_if_stmt(&mut self, ib: Block, env: &LocalEnv, in_style: bool) {
        let stmts = self.body.block(ib).unwrap_or_default();
        let scopes: Vec<Block> = stmts
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Control(Control::Scope, sc) => Some(sc),
                _ => None,
            })
            .collect();
        let mut yes_env = env.clone();
        let mut no_env = env.clone();
        if let Some(&cond_b) = scopes.first() {
            for cs in self.body.block(cond_b).unwrap_or_default() {
                match *cs {
                    HirStmt::Expr(eid) => {
                        let bool_ty = self.prim(PrimitiveType::Bool);
                        let ty = self.check_expr(eid, env, Some(bool_ty));
                        if self.resolver.types.taint(ty) == Taint::Public
                            && (self.resolver.types.is_option(ty)
                                || self
                                    .resolver
                                    .types
                                    .as_primitive(ty)
                                    .is_some_and(|p| p != PrimitiveType::Bool))
                        {
                            self.expr_error(eid, "E205", "if condition must be Bool");
                        }
                        self.reject_scroll(eid, env);
                        self.assume(eid, true, &mut yes_env);
                        self.assume(eid, false, &mut no_env);
                        self.check_sink(eid, ty, TaintSink::ControlFlowCondition);
                    }
                    HirStmt::Control(Control::IfLet, ilb) => {
                        let ilstmts = self.body.block(ilb).unwrap_or_default();
                        let pat = ilstmts.iter().find_map(|x| match *x {
                            HirStmt::Pattern(p) => Some(p),
                            _ => None,
                        });
                        let expr = ilstmts.iter().find_map(|x| match *x {
                            HirStmt::Expr(e) => Some(e),
                            _ => None,
                        });
                        // Scrutinee is evaluated in outer `env` BEFORE introducing pattern binders!
                        if let Some(eid) = expr {
                            let scr_ty = self.check_expr(eid, env, None);
                            if self.check_sink(
                                eid,
                                scr_ty,
                                TaintSink::DiscriminantOrNullCheck("an if let scrutinee"),
                            ) && let Some(p) = pat
                            {
                                let bare = matches!(self.body.patterns().get(p),Some(HirPattern::Bind(name)) if self.body.text(*name)!=Some("_"));
                                if !self.resolver.types.is_indeterminate(scr_ty)
                                    && !(bare && self.resolver.types.is_option(scr_ty))
                                    && self.patterns_cover(scr_ty, &[p])
                                {
                                    self.expr_error(eid, "E206", "irrefutable if let pattern");
                                }
                                let unwrapped = if self.resolver.types.is_option(scr_ty) {
                                    self.resolver.types.strip_option(scr_ty)
                                } else {
                                    scr_ty
                                };
                                self.bind_match_pattern(p, unwrapped, &mut yes_env);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(&then_b) = scopes.get(1) {
            self.check_block_stmts(then_b, &mut yes_env, in_style).await;
        }
        for s in stmts {
            if let HirStmt::Control(Control::Else, eb) = *s {
                for es in self.body.block(eb).unwrap_or_default() {
                    match *es {
                        HirStmt::Control(Control::Scope | Control::Handler, body_b) => {
                            self.check_block_stmts(body_b, &mut no_env, in_style).await;
                        }
                        HirStmt::Control(Control::If, _) => {
                            self.check_stmt(*es, &mut no_env, in_style).await;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    async fn check_match_stmt(&mut self, mb: Block, env: &LocalEnv, in_style: bool) {
        let stmts = self.body.block(mb).unwrap_or_default();
        let scrutinee_id = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        self.check_match_arms(mb, scrutinee_id, env, in_style, false)
            .await;
    }
    async fn check_match_arms(
        &mut self,
        mb: Block,
        scrutinee_id: Option<ExprId>,
        env: &LocalEnv,
        in_style: bool,
        skin: bool,
    ) {
        let stmts = self.body.block(mb).unwrap_or_default();
        let scr_ty = match scrutinee_id {
            Some(eid) => {
                self.reject_scroll(eid, env);
                let ty = self.check_expr(eid, env, None);
                self.check_sink(
                    eid,
                    ty,
                    TaintSink::DiscriminantOrNullCheck("a match scrutinee"),
                );
                ty
            }
            None => self.resolver.types.unknown(),
        };

        if skin && let Some(input) = scrutinee_id {
            let b = self.body;
            let mut domain = vec![scr_ty];
            let mut discrete = true;
            while let Some(ty) = domain.pop() {
                match self.resolver.types.get(ty) {
                    TypeKind::Tuple(items) => domain.extend(items),
                    TypeKind::Option(t) => domain.push(*t),
                    TypeKind::Primitive(PrimitiveType::Bool) => {}
                    TypeKind::Nominal(def)
                        if self.resolver.types.is_enum(ty)
                            && def.members.iter().all(|(_, p)| p.is_none()) => {}
                    _ => discrete = false,
                }
            }
            if !discrete
                || provenance::any(b, input, env, |id, x| match x {
                    HirExpr::Ident(n) => b.text(n).is_none_or(|k| {
                        !env.locals.get(k).is_some_and(|v| v.is_param)
                            && !self.universe.resolve(self.owner.file, k).is_some_and(|s| {
                                matches!(s.kind, ItemKind::Const | ItemKind::PureAlias)
                            })
                    }),
                    HirExpr::Path(_) => body_path_string(b, id)
                        .and_then(|n| self.universe.resolve(self.owner.file, &n))
                        .is_none_or(|s| !matches!(s.kind, ItemKind::Const | ItemKind::PureAlias)),
                    HirExpr::TokenRef(..) | HirExpr::HandleRef(_) | HirExpr::Field { .. } => true,
                    _ => false,
                })
            {
                self.expr_error(
                    input,
                    "E416",
                    "skin match requires discrete parameters or constants",
                );
            }
        }
        let mut arm_pats = Vec::new();
        for s in stmts {
            if let HirStmt::Control(Control::Arm, ab) = *s {
                let mut arm_env = env.clone();
                let astmts = self.body.block(ab).unwrap_or_default();
                if let Some(pat) = astmts.iter().find_map(|x| match *x {
                    HirStmt::Pattern(p) => Some(p),
                    _ => None,
                }) {
                    if skin && !self.valid_skin_pattern(pat, scr_ty) {
                        let owner = self.owner;
                        self.resolver
                            .error_at(owner, pat, "E205", "invalid discrete skin pattern");
                    }
                    arm_pats.push(pat);
                    self.bind_match_pattern(pat, scr_ty, &mut arm_env);
                }
                for item in astmts {
                    if !matches!(item, HirStmt::Pattern(_)) {
                        self.check_stmt(*item, &mut arm_env, in_style).await;
                    }
                }
            }
        }
        if let Some(eid) = scrutinee_id {
            self.check_match_exhaustiveness(eid, scr_ty, &arm_pats);
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn valid_skin_pattern(&self, p: Handle<HirPattern>, ty: TypeId) -> bool {
        let t = &self.resolver.types;
        let b = self.body;
        let mut work = vec![(p, ty)];
        while let Some((p, ty)) = work.pop() {
            let base = t.strip_option(ty);
            let children = |block| {
                b.block(block)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|s| match *s {
                        HirStmt::Pattern(h) => Some(h),
                        _ => None,
                    })
            };
            let valid = match b.patterns().get(p).copied() {
                Some(HirPattern::Bind(n)) => b.text(n) == Some("_"),
                Some(HirPattern::Literal(Literal::Bool(_), _)) => {
                    t.as_primitive(base) == Some(PrimitiveType::Bool)
                }
                Some(HirPattern::Literal(Literal::Null, _)) => t.is_option(ty),
                Some(HirPattern::Variant(e, _, false)) => dot_member_name(b, e)
                    .or_else(|| {
                        let HirExpr::Path(path) = b.exprs().get(e)? else {
                            return None;
                        };
                        b.text(*path.get(b.names())?.last()?)
                    })
                    .is_some_and(|n| t.variant(base, n).is_some()),
                Some(HirPattern::Tuple(a)) => {
                    let TypeKind::Tuple(ts) = t.get(base) else {
                        return false;
                    };
                    if children(a).count() != ts.len() {
                        return false;
                    }
                    work.extend(children(a).zip(ts.iter().copied()));
                    true
                }
                Some(HirPattern::Alternative(a)) => {
                    work.extend(children(a).map(|p| (p, ty)));
                    true
                }
                _ => false,
            };
            if !valid {
                return false;
            }
        }
        true
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_for_stmt(&mut self, fb: Block, env: &LocalEnv) {
        let stmts = self.body.block(fb).unwrap_or_default();
        let patterns: Vec<Handle<HirPattern>> = stmts
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Pattern(p) => Some(p),
                _ => None,
            })
            .collect();
        let mut elem_ty = self.resolver.types.unknown();
        let mut two_dim_virtual = false;
        let mut key_expr = None;

        if let Some(src_b) = stmts.iter().find_map(|s| match *s {
            HirStmt::Control(Control::Source, sb) => Some(sb),
            _ => None,
        }) {
            let sstmts = self.body.block(src_b).unwrap_or_default();
            let mut expr_iter = sstmts.iter().filter_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            });
            let virtual_att = sstmts.iter().find_map(|s| match *s {
                HirStmt::Attach(aid) => self.body.attachments().get(aid),
                _ => None,
            });
            let iter_expr = if let Some(att) = virtual_att {
                for arg in att.args.get(self.body.args()).unwrap_or_default() {
                    if let HirArg::Named(k, x) = *arg
                        && self.body.text(k) == Some("when")
                    {
                        let ty = self.check_expr(x, env, None);
                        self.check_sink(x, ty, TaintSink::ControlFlowCondition);
                    }
                    if let HirArg::Named(k, x) = *arg
                        && matches!(self.body.text(k), Some("rows" | "cols"))
                    {
                        let count = self.prim(PrimitiveType::Int);
                        self.check_expr_assigned(x, env, count);
                    }
                }
                let two = att.args.get(self.body.args()).unwrap_or_default().iter().any(|x| {
                    matches!(x,HirArg::Named(k,_) if matches!(self.body.text(*k),Some("row_extent"|"col_extent")))
                });
                two_dim_virtual = two;
                if let Some(axis) = env.scroll_axis.as_deref()
                    && axis != "dynamic"
                    && two != (axis == "both")
                {
                    let owner = self.owner;
                    self.resolver.error_owner(
                        owner,
                        "E307",
                        "virtual extent must match static viewport axes",
                    );
                }
                att.args
                    .get(self.body.args())
                    .unwrap_or_default()
                    .iter()
                    .find_map(|a| match *a {
                        HirArg::Value(e) => Some(e),
                        _ => None,
                    })
            } else {
                expr_iter.next()
            };
            key_expr = expr_iter.next();
            if let Some(eid) = iter_expr {
                self.reject_scroll(eid, env);
                let iter_ty = self.check_expr(eid, env, None);
                if virtual_att.is_some()
                    && !self.resolver.types.is_indeterminate(iter_ty)
                    && !self.resolver.types.is_virtual_adapter(iter_ty)
                {
                    self.expr_error(eid, "E205", "@virtual expects a VirtualAdapter");
                }
                if self.check_sink(eid, iter_ty, TaintSink::CollectionStructure("iteration"))
                    && let Some(el) = self.resolver.types.list_elem(iter_ty)
                {
                    elem_ty = if two_dim_virtual {
                        self.resolver.types.virtual_cell(el)
                    } else {
                        el
                    };
                }
            }
        }

        let mut loop_env = env.clone();
        if let Some(&item_pat) = patterns.first() {
            self.bind_pattern(item_pat, elem_ty, &mut loop_env);
        }
        if let Some(&idx_pat) = patterns.get(1) {
            let int_ty = self.prim(PrimitiveType::Int);
            let idx_ty = if two_dim_virtual {
                self.resolver.types.tuple(vec![int_ty, int_ty])
            } else {
                int_ty
            };
            self.bind_pattern(idx_pat, idx_ty, &mut loop_env);
        }
        if let Some(keid) = key_expr {
            let kty = self.check_expr(keid, &loop_env, None);
            if self.resolver.types.as_primitive(kty) == Some(PrimitiveType::Bool) {
                self.expr_error(keid, "E205", "a retained list key cannot be Bool");
            }
            self.check_sink(keid, kty, TaintSink::KeyOrIndex("a retained list key"));
        }
        for s in stmts {
            if let HirStmt::Control(Control::Scope, body_b) = *s {
                self.check_block_stmts(body_b, &mut loop_env, false).await;
            }
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn check_provide_stmt(&mut self, op: BindOp, pb: Block, env: &LocalEnv) {
        let stmts = self.body.block(pb).unwrap_or_default();
        let ctx_name = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => body_path_string(self.body, e),
            HirStmt::Binder(sym) => self.body.text(sym).map(str::to_owned),
            _ => None,
        });
        let expected_ty = ctx_name
            .as_deref()
            .and_then(|n| self.resolve_context_type(n));
        match op {
            BindOp::Writable => {
                if let Some(pblock) = stmts.iter().find_map(|s| match *s {
                    HirStmt::Control(Control::Place, b) => Some(b),
                    _ => None,
                }) {
                    let place_ty = self.check_place_block(pblock, env);
                    if let Some(exp) = expected_ty {
                        TaintFirewall::check_channel_taint(
                            &self.resolver.types,
                            place_ty,
                            exp,
                            self.universe.path(self.owner.file),
                            owner_span(self.snapshot, self.owner),
                            &mut self.resolver.diagnostics,
                        );
                    }
                }
            }
            BindOp::Forward => {
                // In `provide ctx <=>? expr`, the context name may be the first expr (if path)
                // and the forwarded expression is the last expr.
                let val_expr = stmts.iter().rev().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                });
                if let Some(eid) = val_expr {
                    self.check_forward_channel_expr(eid, env, expected_ty);
                }
            }
            BindOp::Value => {
                let val_expr = stmts.iter().rev().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                });
                if let Some(eid) = val_expr {
                    if let Some(exp) = expected_ty {
                        self.check_expr_assigned(eid, env, exp);
                    } else {
                        self.check_expr(eid, env, None);
                    }
                }
            }
        }
    }

    fn check_consume_stmt(&mut self, is_inout: bool, cb: Block, env: &mut LocalEnv) {
        let stmts = self.body.block(cb).unwrap_or_default();
        let mut names = Vec::new();
        for s in stmts {
            match *s {
                HirStmt::Binder(sym) => {
                    if let Some(t) = self.body.text(sym) {
                        names.push(t.to_owned());
                    }
                }
                HirStmt::Expr(e) if names.is_empty() => {
                    if let Some(p) = body_path_string(self.body, e) {
                        names.push(p);
                    }
                }
                _ => {}
            }
        }
        let ctx_name = names.first().map(String::as_str).unwrap_or_default();
        let local_name = names.get(1).cloned().unwrap_or_else(|| ctx_name.to_owned());
        let ctx_ty = self
            .resolve_context_type(ctx_name)
            .unwrap_or_else(|| self.resolver.types.unknown());
        if let Some(ann_h) = stmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        }) && let Ok(ann_ty) = self
            .resolver
            .resolve_hir_type(self.owner, self.body, ann_h, &env.subst)
        {
            TaintFirewall::check_channel_taint(
                &self.resolver.types,
                ann_ty,
                ctx_ty,
                self.universe.path(self.owner.file),
                checked_span(self.snapshot, self.owner, ann_h),
                &mut self.resolver.diagnostics,
            );
        }
        if let Some(def_e) = stmts
            .iter()
            .rev()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            })
            .filter(|&e| body_path_string(self.body, e).as_deref() != Some(ctx_name))
        {
            self.check_expr_assigned(def_e, env, ctx_ty);
        }
        env.bind(local_name.clone(), ctx_ty, is_inout, true, false);
        if is_inout
            && let Some(sym) = self.universe.resolve(self.owner.file, ctx_name)
            && let Some((_, _, ctx)) = self.universe.body(sym.owner)
            && !ctx
                .block(ctx.root().fields)
                .unwrap_or_default()
                .iter()
                .any(|s| matches!(s, HirStmt::Expr(_)))
            && let Some(local) = env.locals.get_mut(&local_name)
        {
            local.maybe_provided = true;
            local.unbacked = true;
        }
    }

    fn resolve_context_type(&mut self, name: &str) -> Option<TypeId> {
        let sym = self
            .universe
            .resolve(self.owner.file, name)
            .filter(|s| s.kind == ItemKind::Context)?;
        let (_, _, body) = self.universe.body(sym.owner)?;
        let th = body
            .block(body.root().fields)?
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })?;
        self.resolver
            .resolve_hir_type(sym.owner, body, th, &TypeSubst::new())
            .ok()
    }

    fn check_channel_binding_block(
        &mut self,
        op: BindOp,
        bblock: Block,
        env: &LocalEnv,
        expected: Option<TypeId>,
    ) {
        let stmts = self.body.block(bblock).unwrap_or_default();
        match op {
            BindOp::Writable => {
                if let Some(pb) = stmts.iter().find_map(|s| match *s {
                    HirStmt::Control(Control::Place, b) => Some(b),
                    _ => None,
                }) {
                    if self.place_may_be_omitted(pb, env) {
                        self.resolver.error_owner(
                            self.owner,
                            "E407",
                            "a potentially read-only port requires a forwarding binding",
                        );
                    }
                    let place_ty = self.check_place_block(pb, env);
                    if let Some(exp) = expected {
                        TaintFirewall::check_channel_taint(
                            &self.resolver.types,
                            place_ty,
                            exp,
                            self.universe.path(self.owner.file),
                            owner_span(self.snapshot, self.owner),
                            &mut self.resolver.diagnostics,
                        );
                    }
                }
            }
            BindOp::Forward => {
                if let Some(eid) = stmts.iter().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                }) {
                    self.check_forward_channel_expr(eid, env, expected);
                }
            }
            BindOp::Value => {
                if let Some(eid) = stmts.iter().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                }) {
                    if let Some(exp) = expected {
                        self.check_expr_assigned(eid, env, exp);
                    } else {
                        self.check_expr(eid, env, None);
                    }
                }
            }
        }
    }

    fn check_forward_channel_expr(
        &mut self,
        eid: ExprId,
        env: &LocalEnv,
        expected: Option<TypeId>,
    ) {
        // Forwarding operands are channel references. Only a final fallback is a value read.
        let mut pending = vec![eid];
        while let Some(id) = pending.pop() {
            let id = unwrap_group(self.body, id);
            if let Some(HirExpr::Binary {
                op: crate::hir::BinaryOp::Coalesce,
                lhs,
                rhs,
            }) = self.body.exprs().get(id)
            {
                pending.extend([*rhs, *lhs]);
                continue;
            }
            let (ty, maybe_provided) = self.channel_operand(id, env, expected);
            if !pending.is_empty() && !maybe_provided {
                self.push_error(
                    self.expr_span(id),
                    "E407",
                    "an unconditional place must end the forwarding chain",
                );
            }
            if let Some(exp) = expected {
                if self.is_writable_expr(id, env) || maybe_provided {
                    TaintFirewall::check_channel_taint(
                        &self.resolver.types,
                        ty,
                        exp,
                        self.universe.path(self.owner.file),
                        self.expr_span(id),
                        &mut self.resolver.diagnostics,
                    );
                } else {
                    self.assign_value(id, ty, exp);
                }
            }
        }
    }

    fn channel_operand(
        &mut self,
        id: ExprId,
        env: &LocalEnv,
        hint: Option<TypeId>,
    ) -> (TypeId, bool) {
        let mut root = unwrap_group(self.body, id);
        while let Some(HirExpr::Field { base, .. } | HirExpr::Index { base, .. }) =
            self.body.exprs().get(root)
        {
            root = unwrap_group(self.body, *base);
        }
        if let Some(n) = body_path_string(self.body, root)
            && env.requires_forwarding(&n)
        {
            if env.locals.get(&n).is_some_and(|l| !l.unbacked) {
                return (self.check_expr(id, env, hint), true);
            }
            let mut channel_env = env.clone();
            if let Some(l) = channel_env.locals.get_mut(&n) {
                l.unbacked = false;
            }
            (self.check_expr(id, &channel_env, hint), true)
        } else {
            (self.check_expr(id, env, hint), false)
        }
    }

    fn is_writable_expr(&self, eid: ExprId, env: &LocalEnv) -> bool {
        let mut eid = unwrap_group(self.body, eid);
        while let Some(HirExpr::Field {
            base,
            optional: false,
            ..
        }) = self.body.exprs().get(eid)
        {
            eid = unwrap_group(self.body, *base);
        }
        matches!(self.body.exprs().get(eid),Some(HirExpr::Ident(sym)) if self.body.text(*sym).and_then(|n| env.locals.get(n)).is_some_and(|l|l.writable))
    }

    fn place_may_be_omitted(&self, b: Block, env: &LocalEnv) -> bool {
        self.body
            .block(b)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => body_path_string(self.body, e),
                _ => None,
            })
            .is_some_and(|n| env.requires_forwarding(&n))
    }

    fn check_place_block(&mut self, pblock: Block, env: &LocalEnv) -> TypeId {
        let stmts = self.body.block(pblock).unwrap_or_default();
        let root_expr = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        let mut ty = match root_expr {
            Some(e) => {
                if let Some(name) = body_path_string(self.body, e)
                    && !env.locals.contains_key(&name)
                    && self.universe.resolve(self.owner.file, &name).is_none()
                {
                    self.push_error(
                        self.expr_span(e),
                        "E407",
                        format!("unknown writable place `{name}`"),
                    );
                }
                if let Some(name) = body_path_string(self.body, e)
                    && env.locals.get(&name).is_some_and(|l| !l.writable)
                {
                    self.push_error(
                        self.expr_span(e),
                        "E407",
                        "expected a writable place, this binding is read-only",
                    );
                }
                if let Some(name) = body_path_string(self.body, e)
                    && !env.locals.contains_key(&name)
                    && let Some(sym) = self.universe.resolve(self.owner.file, &name)
                    && sym.kind == ItemKind::Extern
                    && let Some((_, _, body)) = self.universe.body(sym.owner)
                    && body.block(body.root().fields).unwrap_or_default().iter().any(|s| matches!(*s, HirStmt::Modifier(k) if body.text(k) == Some("readonly")))
                {
                    self.push_error(self.expr_span(e), "E407", format!("cannot write through readonly extern `{name}`"));
                }
                self.channel_operand(e, env, None).0
            }
            None => self.resolver.types.unknown(),
        };
        for s in stmts {
            match *s {
                HirStmt::Control(Control::Field, fb) => {
                    if let Some(base) = root_expr
                        && let Some(member) = self
                            .body
                            .block(fb)
                            .unwrap_or_default()
                            .iter()
                            .find_map(|s| match *s {
                                HirStmt::Modifier(n) => self.body.text(n),
                                _ => None,
                            })
                    {
                        self.check_bus_dot(base, member, env);
                    }
                    if let Some(member) =
                        self.body
                            .block(fb)
                            .unwrap_or_default()
                            .iter()
                            .find_map(|x| match *x {
                                HirStmt::Modifier(sym)
                                | HirStmt::Label(sym)
                                | HirStmt::Binder(sym) => self.body.text(sym),
                                _ => None,
                            })
                        && let Some((_, field_ty)) = self
                            .resolver
                            .types
                            .field(self.resolver.types.secret_inner(ty).unwrap_or(ty), member)
                    {
                        ty = TaintFirewall::project_field_type(
                            &mut self.resolver.types,
                            ty,
                            field_ty,
                        )
                        .unwrap_or(field_ty);
                    }
                }
                HirStmt::Control(Control::Index, ib) => {
                    if let Some(idx_e) =
                        self.body
                            .block(ib)
                            .unwrap_or_default()
                            .iter()
                            .find_map(|x| match *x {
                                HirStmt::Expr(e) => Some(e),
                                _ => None,
                            })
                    {
                        let idx_ty = self.check_expr(idx_e, env, None);
                        TaintFirewall::check_sink(
                            &self.resolver.types,
                            idx_ty,
                            TaintSink::KeyOrIndex("a list index"),
                            self.universe.path(self.owner.file),
                            checked_span(self.snapshot, self.owner, idx_e),
                            &mut self.resolver.diagnostics,
                        );
                    }
                    if let Some(el) = self.resolver.types.list_elem(ty) {
                        ty = el;
                    }
                }
                _ => {}
            }
        }
        ty
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_on_stmt(&mut self, ob: Block, env: &LocalEnv) {
        let stmts = self.body.block(ob).unwrap_or_default();
        let event_name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(sym) => self.body.text(sym),
                _ => None,
            })
            .unwrap_or_default();

        let has_binders = stmts
            .iter()
            .any(|s| matches!(s, HirStmt::Control(Control::Bind(false), _)));
        let native = if has_binders && !env.attached.events.contains_key(event_name) {
            self.controller_event(env, event_name)
        } else {
            None
        };
        let fields = env
            .attached
            .events
            .get(event_name)
            .or(native.as_ref())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut handler_env = env.clone();
        let mut pos_idx = 0usize;
        for s in stmts {
            if let HirStmt::Control(Control::Bind(is_rest), bb) = *s {
                if is_rest {
                    continue;
                }
                let bstmts = self.body.block(bb).unwrap_or_default();
                let key = bstmts.iter().find_map(|x| match *x {
                    HirStmt::Label(sym) => self.body.text(sym),
                    _ => None,
                });
                let binder = bstmts.iter().find_map(|x| match *x {
                    HirStmt::Binder(sym) => self.body.text(sym),
                    _ => None,
                });
                if (native.is_some() || env.attached.events.contains_key(event_name))
                    && key.map_or(pos_idx >= fields.len(), |k| {
                        !fields.iter().any(|(n, _)| n.as_deref() == Some(k))
                    })
                {
                    let owner = self.owner;
                    self.resolver
                        .error_owner(owner, "E205", "unknown event payload field");
                }
                let ty = if let Some(k) = key {
                    fields
                        .iter()
                        .find(|(fnm, _)| fnm.as_deref() == Some(k))
                        .map(|(_, t)| *t)
                } else {
                    fields.get(pos_idx).map(|(_, t)| *t)
                }
                .unwrap_or_else(|| self.resolver.types.unknown());
                pos_idx += 1;
                if let Some(bname) = binder {
                    handler_env.bind(bname.to_owned(), ty, false, false, false);
                    if matches!(event_name, "change" | "select")
                        && env
                            .wrapped
                            .as_ref()
                            .is_some_and(|(id, _)| Some(*id) == env.native_node)
                        && let Some(local) = handler_env.locals.get_mut(bname)
                    {
                        local.controller_payload = true;
                    }
                }
            }
        }
        for s in stmts {
            if !matches!(s, HirStmt::Label(_) | HirStmt::Control(Control::Bind(_), _)) {
                self.check_stmt(*s, &mut handler_env, false).await;
            }
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn resolve_foreign_event_fields(
        &mut self,
        c_owner: OwnerId,
        c_body: &BodyHir,
        estmts: &[HirStmt],
        c_subst: &TypeSubst,
    ) -> Vec<(Option<String>, TypeId)> {
        let Some(pblock) = estmts.iter().find_map(|s| match *s {
            HirStmt::Declare(Declaration::Payload, b) => Some(b),
            _ => None,
        }) else {
            return Vec::new();
        };
        let pstmts = c_body.block(pblock).unwrap_or_default();
        if let Some(pos_ty) = pstmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        }) {
            let ty = self
                .resolver
                .resolve_hir_type(c_owner, c_body, pos_ty, c_subst)
                .unwrap_or_else(|_| self.resolver.types.unknown());
            return vec![(None, ty)];
        }
        let mut out = Vec::new();
        for s in pstmts {
            if let HirStmt::Declare(Declaration::Field, fb) = *s {
                let fstmts = c_body.block(fb).unwrap_or_default();
                let fname = fstmts.iter().find_map(|x| match *x {
                    HirStmt::Label(sym) | HirStmt::Binder(sym) => {
                        c_body.text(sym).map(str::to_owned)
                    }
                    _ => None,
                });
                let ty = fstmts
                    .iter()
                    .find_map(|x| match *x {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    })
                    .and_then(|t| {
                        self.resolver
                            .resolve_hir_type(c_owner, c_body, t, c_subst)
                            .ok()
                    })
                    .unwrap_or_else(|| self.resolver.types.unknown());
                out.push((fname, ty));
            }
        }
        out
    }

    fn check_emit_stmt(&mut self, eb: Block, env: &LocalEnv) {
        let stmts = self.body.block(eb).unwrap_or_default();
        let target_name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => body_path_string(self.body, e),
                _ => None,
            })
            .unwrap_or_default();

        if self.body.root().kind == ItemKind::Keyframes
            && (self
                .universe
                .resolve(self.owner.file, &target_name)
                .is_none_or(|s| s.kind != ItemKind::Action)
                || stmts.iter().any(|s| {
                    let HirStmt::Argument(id) = *s else {
                        return false;
                    };
                    let Some(&(HirArg::Value(e) | HirArg::Named(_, e))) =
                        self.body.args().get(id.index())
                    else {
                        return true;
                    };
                    self.resolver
                        .eval_const_expr(self.owner, self.body, e, &Default::default(), None)
                        .is_none()
                }))
        {
            self.resolver.error_owner(
                self.owner,
                "E504",
                "keyframe emit requires a top-level action and constant arguments",
            );
        }
        // Resolve host action or component event payload fields.
        let action = self
            .universe
            .resolve(self.owner.file, &target_name)
            .filter(|s| s.kind == ItemKind::Action);
        let event = target_name.strip_prefix("self::");
        let fields = if let Some(sym) = &action {
            self.resolve_action_payload_fields(sym)
        } else {
            env.component_events
                .get(event.unwrap_or(&target_name))
                .cloned()
        };
        if let Some(args) = self.body.block_arguments(eb) {
            self.check_payload_arguments(args, env, fields.as_deref(), event, action.is_some());
        }
    }

    fn check_payload_arguments(
        &mut self,
        args: crate::hir::Slice<HirArg>,
        env: &LocalEnv,
        fields: Option<&[(Option<String>, TypeId)]>,
        event: Option<&str>,
        host_action: bool,
    ) {
        let actuals = args.get(self.body.args()).unwrap_or_default();
        let bound = BoundArguments::bind_by(actuals, fields.map_or(0, <[_]>::len), |k| {
            fields?
                .iter()
                .position(|(name, _)| name.as_deref() == self.body.text(k))
        });
        for (i, &arg) in actuals.iter().enumerate() {
            let Some(eid) = actual(arg) else { continue };
            let site = self.argument_span(args.start() + i);
            let Some((idx, expected)) =
                bound.actual_to_formal[i].and_then(|idx| Some((idx, fields?.get(idx)?.1)))
            else {
                if bound.positional_after_named(i, arg) {
                    self.push_error(site, "E205", "positional argument after a named argument");
                } else if fields.is_some() {
                    self.expr_error(eid, "E205", "unknown action or event payload argument");
                }
                self.check_expr(eid, env, None);
                continue;
            };
            if let Some(first) = bound.supplied[idx]
                && first != i
                && let (Some(site), Some(first)) = (site, self.argument_span(args.start() + first))
            {
                self.resolver.duplicate(
                    self.owner,
                    "E207",
                    "action or event payload argument",
                    site,
                    first,
                );
            }
            // Retain only direct payload relays. A wrapper may declare
            // unrelated single-field events with independent types.
            if let Some(event) = event
                && body_path_string(self.body, eid)
                    .and_then(|n| env.locals.get(&n))
                    .is_some_and(|local| local.controller_payload)
            {
                self.controller_relays.insert(event.to_owned());
            }
            self.check_expr_assigned(eid, env, expected);
            if host_action {
                self.host_size(eid, env);
            }
        }
    }

    fn resolve_action_payload_fields(
        &mut self,
        sym: &ResolvedSymbol,
    ) -> Option<Vec<(Option<String>, TypeId)>> {
        let (_, _, body) = self.universe.body(sym.owner)?;
        let stmts = if let Some(member) = &sym.bus_member {
            // Find `Declare(Action, b)` inside the bus whose binder matches `member`.
            body.block(body.root().fields)?
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Declare(Declaration::Action, b) => {
                        let bstmts = body.block(b)?;
                        let bname = bstmts.iter().find_map(|x| match *x {
                            HirStmt::Binder(n) => body.text(n),
                            _ => None,
                        })?;
                        (bname == member).then_some(bstmts)
                    }
                    _ => None,
                })?
        } else {
            body.block(body.root().fields)?
        };
        Some(self.resolve_foreign_event_fields(sym.owner, body, stmts, &TypeSubst::new()))
    }

    fn check_write_intent_stmt(&mut self, wb: Block, env: &LocalEnv) {
        let stmts = self.body.block(wb).unwrap_or_default();
        let mut first_ty = None;
        let mut unconditional = false;
        for s in stmts {
            if let HirStmt::Control(Control::Targets, tb) = *s {
                for ts in self.body.block(tb).unwrap_or_default() {
                    if let HirStmt::Control(Control::Place, pb) = *ts {
                        if unconditional {
                            self.resolver.error_owner(
                                self.owner,
                                "E407",
                                "an unconditional place must end the write_intent chain",
                            );
                        }
                        unconditional = !self.place_may_be_omitted(pb, env);
                        let ty = self.check_place_block(pb, env);
                        if let Some(expected) = first_ty {
                            TaintFirewall::check_channel_taint(
                                &self.resolver.types,
                                ty,
                                expected,
                                self.universe.path(self.owner.file),
                                owner_span(self.snapshot, self.owner),
                                &mut self.resolver.diagnostics,
                            );
                        } else {
                            first_ty = Some(ty);
                        }
                    }
                }
            }
        }
        for s in stmts {
            if let HirStmt::Expr(eid) = *s {
                if let Some(exp) = first_ty {
                    self.check_expr_assigned(eid, env, exp);
                } else {
                    self.check_expr(eid, env, None);
                }
            }
        }
    }

    fn check_set_stmt(&mut self, sb: Block, env: &LocalEnv) {
        let stmts = self.body.block(sb).unwrap_or_default();
        let place_ty = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Control(Control::Place, pb) => Some(pb),
                _ => None,
            })
            .map(|pb| self.check_place_block(pb, env));
        if let Some(eid) = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        }) {
            if let Some(exp) = place_ty {
                self.check_expr_assigned(eid, env, exp);
            } else {
                self.check_expr(eid, env, None);
            }
        }
    }

    fn prim(&mut self, p: PrimitiveType) -> TypeId {
        self.resolver.types.primitive(p)
    }

    fn check_expr_assigned(&mut self, expr_id: ExprId, env: &LocalEnv, expected: TypeId) -> TypeId {
        let ty = self.check_expr(expr_id, env, Some(expected));
        self.assign_value(expr_id, ty, expected)
    }

    fn assign_value(&mut self, expr_id: ExprId, source: TypeId, slot: TypeId) -> TypeId {
        if source == TypeId::ERROR || slot == TypeId::ERROR {
            return TypeId::ERROR;
        }
        if self.resolver.types.assignable_direct(source, slot) {
            return slot;
        }
        let dest_base = self.resolver.types.strip_option(slot);
        // Secret auto-lifting (`T` -> `Secret<T>` when `T` is not OuterSecret).
        if self.resolver.types.secret_inner(dest_base).is_some()
            && self.resolver.types.taint(source) != Taint::OuterSecret
            && !self.resolver.types.is_null(source)
            && let Ok(lifted) = self.resolver.types.lift_secret(source)
            && lifted == dest_base
        {
            return slot;
        }
        // Standard numeric / length coercions (`Int|Ratio -> Number`, `Length -> Size|TrackSize`).
        if !self.resolver.types.is_option(source) {
            let s_inner = self.resolver.types.secret_inner(source).unwrap_or(source);
            let d_inner = self
                .resolver
                .types
                .secret_inner(dest_base)
                .unwrap_or(dest_base);
            let can_coerce = matches!(
                (
                    self.resolver.types.as_primitive(s_inner),
                    self.resolver.types.as_primitive(d_inner)
                ),
                (
                    Some(PrimitiveType::Int | PrimitiveType::Ratio),
                    Some(PrimitiveType::Number)
                ) | (
                    Some(PrimitiveType::NonPercentLength),
                    Some(PrimitiveType::Length)
                ) | (
                    Some(PrimitiveType::Length | PrimitiveType::NonPercentLength),
                    Some(
                        PrimitiveType::Size | PrimitiveType::UpperBound | PrimitiveType::TrackSize
                    )
                )
            );
            if can_coerce && (source == s_inner || dest_base != d_inner) {
                return slot;
            }
        }
        // Check taint firewall rejection: secret flowing into a public destination!
        if self.resolver.types.taint(source) != Taint::Public
            && self.resolver.types.taint(slot) == Taint::Public
        {
            TaintFirewall::check_sink(
                &self.resolver.types,
                source,
                TaintSink::PublicDestination,
                self.universe.path(self.owner.file),
                checked_span(self.snapshot, self.owner, expr_id),
                &mut self.resolver.diagnostics,
            );
            return slot;
        }
        self.push_error(
            self.expr_span(expr_id),
            "E205",
            format!(
                "expression type does not match its destination: expected {}, found {}",
                self.resolver.types.label(slot),
                self.resolver.types.label(source)
            ),
        );
        TypeId::ERROR
    }

    fn join_values(&mut self, site: ExprId, left: TypeId, right: TypeId) -> TypeId {
        if let Some(ty) = self.resolver.types.merge_branch_types(left, right) {
            return ty;
        }
        self.push_error(
            self.expr_span(site),
            "E205",
            format!(
                "incompatible types {} and {}",
                self.resolver.types.label(left),
                self.resolver.types.label(right)
            ),
        );
        TypeId::ERROR
    }

    fn check_expr(&mut self, id: ExprId, env: &LocalEnv, expected: Option<TypeId>) -> TypeId {
        crate::hir::worklist::run(
            self,
            (id, ExprScope::Root(env), expected),
            async |mut frame, (id, scope, hint)| frame.reduce_expr(id, &scope, hint).await,
        )
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    async fn check_expr(
        &mut self,
        id: ExprId,
        env: &ExprScope<'e>,
        expected: Option<TypeId>,
    ) -> TypeId {
        self.child((id, env.clone(), expected)).await
    }
    async fn check_guarded_operand(
        &mut self,
        guard: (ExprId, Option<bool>),
        id: ExprId,
        env: &ExprScope<'e>,
        expected: Option<TypeId>,
    ) -> TypeId {
        // A match pattern in the operand may rebind a name read by the guard.
        let scope = match env {
            ExprScope::Root(local) => std::rc::Rc::new((**local).clone()),
            ExprScope::Nested(local) => local.clone(),
        };
        self.operand_guards.push((guard.0, guard.1, scope));
        let ty = self.check_expr(id, env, expected).await;
        self.operand_guards.pop();
        ty
    }

    async fn check_expr_assigned(
        &mut self,
        id: ExprId,
        env: &ExprScope<'e>,
        expected: TypeId,
    ) -> TypeId {
        let source = self.check_expr(id, env, Some(expected)).await;
        self.assign_value(id, source, expected)
    }
    async fn reduce_expr(
        &mut self,
        expr_id: ExprId,
        env: &ExprScope<'e>,
        expected: Option<TypeId>,
    ) -> TypeId {
        let want = expected.map(|ty| {
            let inner = self.resolver.types.secret_inner(ty).unwrap_or(ty);
            self.resolver.types.strip_option(inner)
        });
        let Some(&expr) = self.body.exprs().get(expr_id) else {
            return self.resolver.types.unknown();
        };
        let before = self.resolver.diagnostics.len();
        if let HirExpr::Literal(Literal::Length(n)) = expr
            && let Some((_, unit)) = self.body.text(n).and_then(split_numeric)
        {
            if !matches!(
                unit,
                "dp" | "px"
                    | "rem"
                    | "vw"
                    | "vh"
                    | "vmin"
                    | "vmax"
                    | "%"
                    | "fr"
                    | "ms"
                    | "s"
                    | "deg"
                    | "rad"
                    | "turn"
                    | "x"
            ) {
                self.expr_error(expr_id, "E104", format!("unknown numeric unit {unit}"));
            }
            if self.body.root().kind == ItemKind::ModOverride
                && matches!(unit, "vw" | "vh" | "vmin" | "vmax")
            {
                self.expr_error(expr_id, "E613", "viewport units are forbidden in Mods");
            }
        }
        let ty = match expr {
            HirExpr::Error => TypeId::ERROR,
            HirExpr::Group(inner) => self.check_expr(inner, env, expected).await,
            HirExpr::Literal(lit) => self.check_literal(lit, want),
            HirExpr::Ident(sym) => self.check_ident(expr_id, sym, env),
            HirExpr::Path(_) | HirExpr::Specialized(_) => self.check_path_expr(expr_id, env),
            HirExpr::TokenRef(segs, ns) => {
                if self.body.root().kind == ItemKind::Fn
                    && ns == 0
                    && matches!(
                        segs.get(self.body.names())
                            .and_then(|s| s.first())
                            .and_then(|k| self.body.text(*k)),
                        Some("env" | "view")
                    )
                {
                    self.expr_error(expr_id, "E205", "pure functions cannot read ambient tokens");
                }
                if self.body.root().kind == ItemKind::Computed {
                    self.expr_error(
                        expr_id,
                        "E413",
                        "module computed values cannot read scoped theme tokens",
                    );
                }
                self.check_token_ref(expr_id, segs, ns)
            }
            HirExpr::HandleRef(_) => self.prim(PrimitiveType::U64),
            HirExpr::DotMember {
                name,
                args,
                has_argument_list,
            } => {
                if has_argument_list
                    && matches!(self.body.text(name), Some("transparent" | "inherit"))
                {
                    self.expr_error(expr_id, "E205", "ink sentinels take no argument list");
                }
                if matches!(
                    self.body.text(name),
                    Some("high_contrast" | "reduced_motion")
                ) && (!env.in_pseudo
                    || args.get(self.body.args()).is_some_and(|a| !a.is_empty()))
                {
                    self.expr_error(
                        expr_id,
                        "E211",
                        "environment preferences require an argumentless when condition",
                    );
                }
                self.check_dot_member(name, args, env, want).await
            }
            HirExpr::Unary { op, expr: sub } => self.check_unary(expr_id, op, sub, env, want).await,
            HirExpr::Binary { op, lhs, rhs } => {
                self.check_binary(expr_id, op, lhs, rhs, env, want).await
            }
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                self.check_ternary(expr_id, cond, then_expr, else_expr, env, want)
                    .await
            }
            HirExpr::Field { base, field, .. } => self.check_field(expr_id, base, field, env).await,
            HirExpr::Index { base, index, .. } => self.check_index(expr_id, base, index, env).await,
            HirExpr::List(args) => self.check_list(expr_id, args, env, want).await,
            HirExpr::Tuple(args) => self.check_tuple(args, env, want).await,
            HirExpr::Record(args) => self.check_record(expr_id, args, env, want).await,
            HirExpr::FmtString(args) => self.check_fmt_string(expr_id, args, env).await,
            HirExpr::Call { callee, args } => {
                self.check_call(expr_id, callee, args, env, want).await
            }
            HirExpr::Match { input, arms } => self.check_match_expr(input, arms, env, want).await,
            HirExpr::Block(block) => self.check_expr_block(block, env, expected).await,
            HirExpr::Lambda { body: body_e, .. } => self.check_expr(body_e, env, want).await,
        };
        if self.resolver.types.is_option(ty)
            && self
                .resolver
                .types
                .as_primitive(self.resolver.types.strip_option(ty))
                == Some(PrimitiveType::UpperBound)
        {
            self.expr_error(
                expr_id,
                "E205",
                "UpperBound? cannot distinguish null from .unbounded",
            );
        }
        let ty = if self.resolver.diagnostics[before..]
            .iter()
            .any(|d| d.severity == crate::Severity::Error)
        {
            TypeId::ERROR
        } else {
            ty
        };
        // Preserve the destination of a widened length in the expression map.
        // Host payload validation inspects the complete signed sum at this site,
        // while its individual operands must remain scalar for arithmetic.
        self.operand_types[expr_id.index()] = self.resolver.types.as_primitive(ty);
        let recorded = match want {
            Some(size)
                if self.resolver.types.as_primitive(size) == Some(PrimitiveType::Size)
                    && self.resolver.types.as_primitive(ty) == Some(PrimitiveType::Length) =>
            {
                size
            }
            _ => ty,
        };
        if let Some(slot) = self.expr_types.get_mut(expr_id.index()) {
            *slot = Some(recorded);
        }
        ty
    }

    async fn check_expr_block(
        &mut self,
        block: Block,
        env: &ExprScope<'e>,
        expected: Option<TypeId>,
    ) -> TypeId {
        let mut inner = (**env).clone();
        let mut last = None;
        for &stmt in self.body.block(block).unwrap_or_default() {
            if let HirStmt::Expr(e) = stmt {
                last = Some(e);
            } else {
                self.check_stmt(stmt, &mut inner, false);
            }
        }
        match last {
            Some(e) => {
                self.check_expr(e, &ExprScope::Nested(std::rc::Rc::new(inner)), expected)
                    .await
            }
            None => self.resolver.types.unknown(),
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn check_literal(&mut self, lit: Literal, want: Option<TypeId>) -> TypeId {
        let want_prim = want.and_then(|t| self.resolver.types.as_primitive(t));
        match lit {
            Literal::Bool(_) => self.prim(PrimitiveType::Bool),
            Literal::Null => self.prim(PrimitiveType::Null),
            Literal::Color(_) => self.prim(PrimitiveType::Color),
            Literal::U64(_) => self.prim(PrimitiveType::U64),
            Literal::Str(_) | Literal::RawStr(_) => {
                if let Some(
                    p @ (PrimitiveType::AssetIcon
                    | PrimitiveType::AssetImage
                    | PrimitiveType::AssetCue
                    | PrimitiveType::AssetFont
                    | PrimitiveType::AssetCursor),
                ) = want_prim
                {
                    self.prim(p)
                } else {
                    self.prim(PrimitiveType::String)
                }
            }
            Literal::Float(_) => {
                if want_prim == Some(PrimitiveType::Ratio) {
                    self.prim(PrimitiveType::Ratio)
                } else {
                    self.prim(PrimitiveType::Number)
                }
            }
            Literal::Int(sym) => {
                let zero = self.body.text(sym) == Some("0");
                match want_prim {
                    Some(PrimitiveType::UpperBound) if zero => self.prim(PrimitiveType::Length),
                    Some(PrimitiveType::U64) => self.prim(PrimitiveType::U64),
                    Some(PrimitiveType::Number) => self.prim(PrimitiveType::Number),
                    Some(PrimitiveType::Ratio) if zero => self.prim(PrimitiveType::Ratio),
                    Some(
                        p @ (PrimitiveType::Length
                        | PrimitiveType::NonPercentLength
                        | PrimitiveType::Size
                        | PrimitiveType::TrackSize
                        | PrimitiveType::Duration
                        | PrimitiveType::Angle),
                    ) if zero => self.prim(p),
                    _ => self.prim(PrimitiveType::Int),
                }
            }
            Literal::Length(sym) => {
                let suffix = self
                    .body
                    .text(sym)
                    .and_then(split_numeric)
                    .map_or("", |(_, s)| s);
                match suffix {
                    "x" => self.prim(PrimitiveType::RatioScale),
                    "ms" | "s" => self.prim(PrimitiveType::Duration),
                    "deg" | "rad" | "turn" => self.prim(PrimitiveType::Angle),
                    "fr" => {
                        if want_prim == Some(PrimitiveType::TrackSize) {
                            self.prim(PrimitiveType::TrackSize)
                        } else {
                            self.prim(PrimitiveType::Size)
                        }
                    }
                    "%" if want_prim == Some(PrimitiveType::Ratio) => {
                        self.prim(PrimitiveType::Ratio)
                    }
                    _ => match want_prim {
                        Some(PrimitiveType::Size) => self.prim(PrimitiveType::Length),
                        Some(PrimitiveType::TrackSize) => self.prim(PrimitiveType::TrackSize),
                        Some(PrimitiveType::NonPercentLength) if suffix != "%" => {
                            self.prim(PrimitiveType::NonPercentLength)
                        }
                        _ => self.prim(PrimitiveType::Length),
                    },
                }
            }
        }
    }

    fn operand_reachable(&self) -> bool {
        use crate::sema::types::ConstValue;
        for (condition, required, scope) in &self.operand_guards {
            match (*required, self.immutable_constant(*condition, scope)) {
                (Some(truth), Some(ConstValue::Bool(actual))) if actual != truth => return false,
                (None, Some(value)) if value != ConstValue::Null => return false,
                _ => {}
            }
        }
        true
    }

    fn assume(&self, id: ExprId, truth: bool, env: &mut LocalEnv) {
        use crate::hir::{BinaryOp, UnaryOp};
        let mut pending = vec![(id, truth)];
        while let Some((id, truth)) = pending.pop() {
            match self.body.exprs().get(unwrap_group(self.body, id)).copied() {
                Some(HirExpr::Unary {
                    op: UnaryOp::Not,
                    expr,
                }) => pending.push((expr, !truth)),
                Some(HirExpr::Binary { op, lhs, rhs })
                    if matches!((op, truth), (BinaryOp::And, true) | (BinaryOp::Or, false)) =>
                {
                    pending.push((rhs, truth));
                    pending.push((lhs, truth));
                }
                Some(HirExpr::Call { callee, args })
                    if truth
                        && body_path_string(self.body, callee).as_deref()
                            == Some("is_provided") =>
                {
                    if let Some([HirArg::Value(e)]) = args.get(self.body.args())
                        && let Some(n) = body_path_string(self.body, *e)
                        && let Some(l) = env.locals.get_mut(&n)
                    {
                        l.unbacked = false;
                    }
                }
                _ => {}
            }
        }
    }

    fn check_ident(&mut self, expr_id: ExprId, sym: crate::hir::Symbol, env: &LocalEnv) -> TypeId {
        let Some(name) = self.body.text(sym) else {
            return self.resolver.types.unknown();
        };
        if let Some(local) = env.locals.get(name) {
            if local.unbacked {
                self.expr_error(
                    expr_id,
                    "E415",
                    format!("guard the unbacked inout parameter `{name}` with is_provided"),
                );
            }
            self.binding_targets.insert(
                expr_id.index(),
                if local.is_param {
                    BindingTarget::Param(name.to_owned())
                } else {
                    BindingTarget::Local(name.to_owned())
                },
            );
            return local.ty;
        }
        self.resolve_global_value(expr_id, name, env)
    }

    fn check_path_expr(&mut self, expr_id: ExprId, env: &LocalEnv) -> TypeId {
        let Some(name) = body_path_string(self.body, expr_id) else {
            return self.resolver.types.unknown();
        };
        self.resolve_global_value(expr_id, &name, env)
    }

    fn resolve_global_value(&mut self, expr_id: ExprId, name: &str, env: &LocalEnv) -> TypeId {
        if let Some(sym) = self.universe.resolve(self.owner.file, name) {
            if let Some((_, _, declaration)) = self.universe.body(sym.owner) {
                for &stmt in declaration
                    .block(declaration.root().fields)
                    .unwrap_or_default()
                {
                    if let HirStmt::Suffix(id) = stmt
                        && let Some(suffix) = declaration.attachments().get(id)
                        && suffix.kind
                            == crate::hir::AttachmentKind::Directive(
                                fret_syntax::BuiltinDirective::Deprecated,
                            )
                    {
                        for &arg in suffix.args.get(declaration.args()).unwrap_or_default() {
                            if let HirArg::Named(k, e) = arg
                                && declaration.text(k) == Some("note")
                                && let Some(HirExpr::Literal(
                                    Literal::Str(text) | Literal::RawStr(text),
                                )) = declaration.exprs().get(e)
                                && let Some(message) = declaration
                                    .text(*text)
                                    .and_then(crate::sema::decode_literal_string)
                            {
                                self.resolver.diagnostics.push(CompilerDiagnostic {
                                    code: "deprecated".into(),
                                    severity: crate::Severity::Warning,
                                    path: self.universe.path(self.owner.file).to_owned(),
                                    span: self.expr_span(expr_id),
                                    message,
                                    suggestion: None,
                                    related_spans: Default::default(),
                                });
                            }
                        }
                    }
                }
            }
            if matches!(
                sym.kind,
                ItemKind::Extern | ItemKind::State | ItemKind::Computed | ItemKind::Context
            ) && matches!(self.body.root().kind, ItemKind::Keyframes | ItemKind::Skin)
            {
                self.expr_error(
                    expr_id,
                    if self.body.root().kind == ItemKind::Skin {
                        "E416"
                    } else {
                        "E417"
                    },
                    "a mutable binding is forbidden in static styles",
                );
            }
            self.binding_targets.insert(
                expr_id.index(),
                BindingTarget::Declaration(sym.owner, sym.kind),
            );
            if matches!(self.body.root().kind, ItemKind::Fn | ItemKind::Const)
                && matches!(
                    sym.kind,
                    ItemKind::Action
                        | ItemKind::Extern
                        | ItemKind::Computed
                        | ItemKind::State
                        | ItemKind::Context
                )
            {
                self.expr_error(expr_id, "E205", "pure functions cannot read host bindings");
            }
            return match sym.kind {
                ItemKind::Skin | ItemKind::Tokens | ItemKind::Theme | ItemKind::Keyframes => {
                    self.prim(PrimitiveType::U64)
                }
                ItemKind::Const
                | ItemKind::PureAlias
                | ItemKind::State
                | ItemKind::Computed
                | ItemKind::Context
                | ItemKind::Extern => self.resolve_decl_value_type(&sym),
                ItemKind::Component
                | ItemKind::Struct
                | ItemKind::Enum
                | ItemKind::TypeAlias
                | ItemKind::Fn
                | ItemKind::Bus
                | ItemKind::Action
                | ItemKind::Keymap
                | ItemKind::ModOverride
                | ItemKind::Import
                | ItemKind::Reexport
                | ItemKind::Directive
                | ItemKind::Error => self.resolver.types.unknown(),
            };
        }
        let file = self.owner.file;
        if let Some((owner_name, variant_name)) = name.rsplit_once("::")
            && let Ok(ty) = self
                .resolver
                .resolve_named_type(file, owner_name, &[], &env.subst)
            && self.resolver.types.variant(ty, variant_name).is_some()
        {
            self.binding_targets.insert(
                expr_id.index(),
                BindingTarget::EnumVariant(owner_name.to_owned(), variant_name.to_owned()),
            );
            return ty;
        }
        self.resolver.types.unknown()
    }

    fn resolve_decl_value_type(&mut self, sym: &ResolvedSymbol) -> TypeId {
        let Some((_, _, body)) = self.universe.body(sym.owner) else {
            return self.resolver.types.unknown();
        };
        let stmts = if let Some(member) = &sym.bus_member {
            let found = body
                .block(body.root().fields)
                .unwrap_or_default()
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Declare(Declaration::Extern, b) => {
                        let bstmts = body.block(b)?;
                        let bname = bstmts.iter().find_map(|x| match *x {
                            HirStmt::Binder(n) => body.text(n),
                            _ => None,
                        })?;
                        (bname == member).then_some(bstmts)
                    }
                    _ => None,
                });
            match found {
                Some(s) => s,
                None => return self.resolver.types.unknown(),
            }
        } else {
            body.block(body.root().fields).unwrap_or_default()
        };
        let is_secret_mod = stmts
            .iter()
            .any(|s| matches!(*s, HirStmt::Modifier(m) if body.text(m) == Some("secret")));
        if let Some(th) = stmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        }) && let Ok(ty) = self
            .resolver
            .resolve_hir_type(sym.owner, body, th, &TypeSubst::new())
        {
            return if is_secret_mod {
                self.resolver.types.secret(ty).unwrap_or(ty)
            } else {
                ty
            };
        }
        if sym.kind == ItemKind::PureAlias {
            if let Some(values) = &self.inferred_values {
                return values
                    .get(&sym.owner)
                    .copied()
                    .unwrap_or_else(|| self.resolver.types.unknown());
            }
            return infer_initializer(self.universe, sym.owner, &mut self.resolver.types);
        }
        self.resolver.types.unknown()
    }

    fn check_token_ref(
        &mut self,
        expr_id: ExprId,
        segs: crate::hir::Slice<crate::hir::Symbol>,
        ns: u16,
    ) -> TypeId {
        let Some(names) = segs.get(self.body.names()) else {
            return self.resolver.types.unknown();
        };
        let head_len = usize::from(ns) + 1;
        let mut schema_name = String::new();
        for (i, &sym) in names.iter().take(head_len).enumerate() {
            if i > 0 {
                schema_name.push_str("::");
            }
            if let Some(t) = self.body.text(sym) {
                schema_name.push_str(t);
            }
        }
        let mut key = String::new();
        for &sym in names.iter().skip(head_len) {
            if let Some(t) = self.body.text(sym) {
                key.push_str(&token_key_segment(t));
            }
        }
        if matches!(schema_name.as_str(), "view" | "env") {
            let root = if schema_name == "view" {
                QueryRoot::View
            } else {
                QueryRoot::Env
            };
            if root == QueryRoot::Env && key == ".color_scheme" {
                let cs = self
                    .resolver
                    .types
                    .prelude_enum("ColorScheme")
                    .unwrap_or_else(|| self.resolver.types.unknown());
                return self.resolver.types.option(cs);
            }
            if let Some(field) = key
                .strip_prefix('.')
                .and_then(|k| AuthoringSchema::query_field(root, k))
            {
                return self.type_from_abi_id(field.type_id);
            }
            return self.resolver.types.unknown();
        }
        let Some(sym) = self
            .universe
            .resolve(self.owner.file, &schema_name)
            .filter(|s| s.kind == ItemKind::Tokens)
        else {
            self.expr_error(
                expr_id,
                "E413",
                format!("unknown token schema `{schema_name}`"),
            );
            return self.resolver.types.unknown();
        };
        self.binding_targets.insert(
            expr_id.index(),
            BindingTarget::Declaration(sym.owner, sym.kind),
        );
        let Some((_, _, schema_body)) = self.universe.body(sym.owner) else {
            return self.resolver.types.unknown();
        };
        let mut fields = BTreeMap::new();
        crate::sema::resolve::collect_token_fields(
            schema_body,
            schema_body.root().fields,
            "",
            &mut fields,
        );
        if let Some(&(th, value)) = fields.get(&key) {
            if let Some((_, unit)) = domains::number(schema_body, value) {
                self.token_units.insert(expr_id, unit);
            }
            self.resolver
                .resolve_hir_type(sym.owner, schema_body, th, &TypeSubst::new())
                .unwrap_or_else(|_| self.resolver.types.unknown())
        } else {
            self.expr_error(
                expr_id,
                "E413",
                format!("unknown token slot `${schema_name}{key}`"),
            );
            self.resolver.types.unknown()
        }
    }

    fn type_from_abi_id(&mut self, abi: u16) -> TypeId {
        self.resolver.types.type_from_abi_id(abi)
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    async fn check_dot_member(
        &mut self,
        name: crate::hir::Symbol,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let member = self.body.text(name).unwrap_or_default();
        if let Some(ty) = want
            && self.resolver.types.is_enum(ty)
            && let Some((_, payload_ty)) = self.resolver.types.variant(ty, member)
        {
            for arg in args.get(self.body.args()).unwrap_or_default() {
                match *arg {
                    HirArg::Value(e) => {
                        if let Some(pt) = payload_ty {
                            self.check_expr_assigned(e, env, pt).await;
                        } else {
                            self.check_expr(e, env, None).await;
                        }
                    }
                    HirArg::Named(k, e) => {
                        let hint = payload_ty.and_then(|pt| {
                            self.resolver
                                .types
                                .field(pt, self.body.text(k).unwrap_or_default())
                                .map(|(_, ft)| ft)
                        });
                        if let Some(h) = hint {
                            self.check_expr_assigned(e, env, h).await;
                        } else {
                            self.check_expr(e, env, None).await;
                        }
                    }
                    _ => {}
                }
            }
            return ty;
        }
        if matches!(member, "transparent" | "inherit")
            && want == Some(self.prim(PrimitiveType::Color))
        {
            return self.prim(PrimitiveType::Color);
        }
        if matches!(member, "high_contrast" | "reduced_motion")
            && (env.in_pseudo || want == Some(self.prim(PrimitiveType::Bool)))
        {
            return self.prim(PrimitiveType::Bool);
        }
        if (member == "rtl" || super::lut::pseudo::<u32>(member).is_some())
            && (env.in_pseudo || want == Some(self.prim(PrimitiveType::Bool)))
        {
            return self.prim(PrimitiveType::Bool);
        }
        if want == Some(self.prim(PrimitiveType::TrackSize)) && member == "fit" {
            return self.prim(PrimitiveType::TrackSize);
        }
        if member == "unbounded"
            && args
                .get(self.body.args())
                .is_some_and(|args| args.is_empty())
        {
            return self.prim(PrimitiveType::UpperBound);
        }
        if want == Some(self.prim(PrimitiveType::Size))
            && matches!(member, "fit" | "fill" | "auto" | "split_lead")
        {
            return self.prim(PrimitiveType::Size);
        }
        for arg in args.get(self.body.args()).unwrap_or_default() {
            match *arg {
                HirArg::Value(e) | HirArg::Named(_, e) => {
                    self.check_expr(e, env, None).await;
                }
                _ => {}
            }
        }
        self.prim(PrimitiveType::U64)
    }
}

impl<'a> ExprChecker<'a> {
    fn reject_nullable_bool(&mut self, id: ExprId, ty: TypeId) {
        let types = &self.resolver.types;
        if types.is_option(ty)
            && types.as_primitive(types.strip_option(ty)) == Some(PrimitiveType::Bool)
        {
            self.expr_error(
                id,
                "E205",
                "expected Bool, found Bool?; coalesce the nullable value explicitly",
            );
        }
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    async fn check_unary(
        &mut self,
        expr_id: ExprId,
        op: crate::hir::UnaryOp,
        sub: ExprId,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let sub_ty = self.check_expr(sub, env, want).await;
        if sub_ty == TypeId::ERROR {
            return sub_ty;
        }
        let secret = self.resolver.types.secret_inner(sub_ty);
        let inner = secret.unwrap_or(sub_ty);
        let out = match op {
            crate::hir::UnaryOp::Not
                if matches!(
                    self.resolver.types.get(inner),
                    crate::sema::types::TypeKind::TypeParam { .. }
                ) =>
            {
                self.resolver.types.unknown()
            }
            crate::hir::UnaryOp::Not => {
                self.reject_nullable_bool(sub, inner);
                self.prim(PrimitiveType::Bool)
            }
            crate::hir::UnaryOp::Negate => {
                if self.resolver.types.is_option(inner) {
                    self.expr_error(
                        expr_id,
                        "E205",
                        "coalesce nullable operands before negation",
                    );
                    return TypeId::ERROR;
                }
                if self.resolver.types.as_primitive(inner) == Some(PrimitiveType::U64) {
                    self.expr_error(expr_id, "E205", "u64 cannot be negated");
                }
                if self.resolver.types.as_primitive(inner) == Some(PrimitiveType::Ratio) {
                    self.prim(PrimitiveType::Number)
                } else {
                    inner
                }
            }
        };
        if secret.is_some() {
            match self.resolver.types.lift_secret(out) {
                Ok(t) => t,
                Err(err) => {
                    self.expr_error(expr_id, err.code(), err.message());
                    out
                }
            }
        } else {
            out
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn upper_bound(&self, ty: TypeId) -> bool {
        let t = &self.resolver.types;
        t.as_primitive(t.secret_inner(ty).unwrap_or(ty)) == Some(PrimitiveType::UpperBound)
    }
    fn bare_zero(&self, e: ExprId) -> bool {
        matches!(self.body.exprs().get(unwrap_group(self.body,e)), Some(HirExpr::Literal(Literal::Int(n))) if self.body.text(*n)==Some("0"))
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    async fn check_binary(
        &mut self,
        expr_id: ExprId,
        op: crate::hir::BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        use crate::hir::BinaryOp as Op;
        if matches!(op, Op::And | Op::Or) {
            let bool_ty = self.prim(PrimitiveType::Bool);
            let l = self.check_expr(lhs, env, Some(bool_ty)).await;
            self.check_sink(lhs, l, TaintSink::ControlFlowCondition);
            let mut right_env = (**env).clone();
            self.assume(lhs, op == Op::And, &mut right_env);
            let r = self
                .check_guarded_operand(
                    (lhs, Some(op == Op::And)),
                    rhs,
                    &ExprScope::Nested(std::rc::Rc::new(right_env)),
                    Some(bool_ty),
                )
                .await;
            self.reject_nullable_bool(lhs, l);
            self.reject_nullable_bool(rhs, r);
            self.check_sink(rhs, r, TaintSink::ControlFlowCondition);
            return if [l, r].contains(&TypeId::ERROR) {
                TypeId::ERROR
            } else {
                bool_ty
            };
        }
        // A quotient's result hint need not describe either operand.
        let left_hint = match op {
            Op::Multiply | Op::Divide => None,
            Op::Add | Op::Subtract if want == Some(self.prim(PrimitiveType::Size)) => {
                Some(self.prim(PrimitiveType::Length))
            }
            _ => want,
        };
        let mut left_ty = self.check_expr(lhs, env, left_hint).await;
        let mut left_inner = self
            .resolver
            .types
            .strip_option(self.resolver.types.secret_inner(left_ty).unwrap_or(left_ty));
        let right_hint = if left_ty != TypeId::ERROR
            && !self.resolver.types.is_null(left_ty)
            && !matches!(op, Op::Multiply | Op::Divide | Op::Remainder)
        {
            Some(left_inner)
        } else if op == Op::Coalesce {
            want
        } else {
            None
        };
        let right_ty = if op == Op::Coalesce {
            self.check_guarded_operand((lhs, None), rhs, env, right_hint)
                .await
        } else {
            self.check_expr(rhs, env, right_hint).await
        };

        if [left_ty, right_ty].contains(&TypeId::ERROR) {
            return TypeId::ERROR;
        }
        let t = &self.resolver.types;
        if self.upper_bound(left_ty) && (op == Op::Coalesce || t.is_any_nullable(right_ty))
            || self.upper_bound(right_ty) && t.is_any_nullable(left_ty) && op != Op::Coalesce
        {
            self.expr_error(expr_id, "E205", "UpperBound cannot be tested for null");
            return TypeId::ERROR;
        }
        if !matches!(op, Op::Coalesce | Op::Equal | Op::NotEqual)
            && (t.is_option(left_ty) || t.is_option(right_ty))
        {
            self.expr_error(
                expr_id,
                "E205",
                "coalesce nullable operands before arithmetic or ordering",
            );
            return TypeId::ERROR;
        }
        if matches!(
            op,
            Op::Add
                | Op::Subtract
                | Op::Equal
                | Op::NotEqual
                | Op::Less
                | Op::LessEqual
                | Op::Greater
                | Op::GreaterEqual
        ) && self.bare_zero(lhs)
            && t.as_primitive(right_ty)
                .is_some_and(PrimitiveType::is_dimensional)
        {
            left_ty = self.check_expr(lhs, env, Some(right_ty)).await;
            left_inner = left_ty;
        }
        if op == Op::Coalesce {
            if !self.check_sink(
                expr_id,
                left_ty,
                TaintSink::DiscriminantOrNullCheck("the null check of ??"),
            ) {
                return self.resolver.types.unknown();
            }
            if !self.resolver.types.is_option(left_ty) {
                return left_ty;
            }
            if self.resolver.types.is_null(left_ty) {
                return right_ty;
            }
            let present = self.resolver.types.strip_option(left_ty);
            return self.join_values(expr_id, present, right_ty);
        }

        // Null comparison (`x == null` / `x != null`).
        if matches!(op, Op::Equal | Op::NotEqual)
            && (self.resolver.types.is_null(left_ty) || self.resolver.types.is_null(right_ty))
        {
            let target = if self.resolver.types.is_null(left_ty) {
                right_ty
            } else {
                left_ty
            };
            self.check_sink(
                expr_id,
                target,
                TaintSink::DiscriminantOrNullCheck("a null check"),
            );
            return self.prim(PrimitiveType::Bool);
        }

        let secret = self.resolver.types.taint(left_ty) != Taint::Public
            || self.resolver.types.taint(right_ty) != Taint::Public;
        let right_inner = self.resolver.types.strip_option(
            self.resolver
                .types
                .secret_inner(right_ty)
                .unwrap_or(right_ty),
        );

        let comparison = matches!(
            op,
            Op::Equal | Op::NotEqual | Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual
        );
        let lengths = [left_inner, right_inner].iter().all(|&ty| {
            matches!(
                self.resolver.types.as_primitive(ty),
                Some(PrimitiveType::Length | PrimitiveType::NonPercentLength)
            )
        });
        if lengths
            && (comparison || op == Op::Divide)
            && !self.valid_length_pair(lhs, rhs, env, op == Op::Divide)
        {
            self.expr_error(
                expr_id,
                "E205",
                if comparison {
                    "Length comparison requires linear non-percent operands"
                } else {
                    "Length division requires commensurable non-percent units"
                },
            );
            return TypeId::ERROR;
        }
        let out = if comparison {
            use PrimitiveType as P;
            let t = &self.resolver.types;
            if let (Some(a), Some(b)) = (t.as_primitive(left_inner), t.as_primitive(right_inner)) {
                let bound = |p| matches!(p, P::Length | P::NonPercentLength | P::UpperBound);
                if a != b
                    && !(a.is_ordinary_numeric() && b.is_ordinary_numeric() || bound(a) && bound(b))
                {
                    self.expr_error(expr_id, "E205", "incompatible comparison operands");
                    return TypeId::ERROR;
                }
            }
            self.prim(PrimitiveType::Bool)
        } else {
            let lp = self.resolver.types.as_primitive(left_inner);
            let rp = self.resolver.types.as_primitive(right_inner);
            if matches!(
                self.resolver.types.get(left_inner),
                TypeKind::TypeParam { .. }
            ) && matches!(
                self.resolver.types.get(right_inner),
                TypeKind::TypeParam { .. }
            ) {
                self.expr_error(
                    expr_id,
                    "E205",
                    "arithmetic requires concrete operand types",
                );
            }
            if [lp, rp]
                .iter()
                .any(|p| matches!(p, Some(PrimitiveType::Size | PrimitiveType::UpperBound)))
                || [lhs, rhs].iter().any(|&e| {
                    matches!(
                        dot_member_name(self.body, unwrap_group(self.body, e)),
                        Some("fit" | "fill" | "auto" | "unbounded")
                    )
                })
            {
                self.expr_error(
                    expr_id,
                    "E205",
                    "intrinsic sizes cannot participate in arithmetic",
                );
                return TypeId::ERROR;
            }
            match (lp, rp, op) {
                (Some(a), Some(b), _) if a.is_ordinary_numeric() && b.is_ordinary_numeric() => {
                    if a == PrimitiveType::Int && b == PrimitiveType::Int && op != Op::Divide {
                        self.prim(PrimitiveType::Int)
                    } else {
                        self.prim(PrimitiveType::Number)
                    }
                }
                (Some(PrimitiveType::U64), Some(PrimitiveType::U64), _) => {
                    self.prim(PrimitiveType::U64)
                }
                (Some(a), Some(b), Op::Add | Op::Subtract) if a == b && a.is_dimensional() => {
                    self.prim(a)
                }
                (Some(a), Some(b), Op::Multiply | Op::Divide)
                    if a.is_dimensional() && b.is_ordinary_numeric() =>
                {
                    self.prim(a)
                }
                (Some(a), Some(b), Op::Multiply)
                    if a.is_ordinary_numeric() && b.is_dimensional() =>
                {
                    self.prim(b)
                }
                (Some(a), Some(b), Op::Divide) if lengths || a == b && a.is_dimensional() => {
                    self.prim(PrimitiveType::Number)
                }
                (
                    Some(PrimitiveType::Length | PrimitiveType::NonPercentLength),
                    Some(PrimitiveType::Length | PrimitiveType::NonPercentLength),
                    Op::Add | Op::Subtract,
                ) => self.prim(PrimitiveType::Length),
                _ if [left_inner, right_inner].iter().any(|&ty| {
                    self.resolver.types.is_indeterminate(ty)
                        || matches!(self.resolver.types.get(ty), TypeKind::TypeParam { .. })
                }) =>
                {
                    self.resolver.types.unknown()
                }
                _ => {
                    self.expr_error(expr_id, "E205", "incompatible arithmetic operands");
                    return TypeId::ERROR;
                }
            }
        };

        if secret {
            self.resolver.types.lift_secret(out).unwrap_or(out)
        } else {
            out
        }
    }

    async fn check_ternary(
        &mut self,
        expr_id: ExprId,
        cond: ExprId,
        then_expr: ExprId,
        else_expr: ExprId,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let bool_ty = self.prim(PrimitiveType::Bool);
        let cty = self.check_expr(cond, env, Some(bool_ty)).await;
        self.reject_nullable_bool(cond, cty);
        self.check_sink(cond, cty, TaintSink::ControlFlowCondition);
        let mut branch = (**env).clone();
        self.assume(cond, true, &mut branch);
        let yes = self
            .check_guarded_operand(
                (cond, Some(true)),
                then_expr,
                &ExprScope::Nested(std::rc::Rc::new(branch)),
                want,
            )
            .await;
        let mut branch = (**env).clone();
        self.assume(cond, false, &mut branch);
        let hint = want.or_else(|| {
            (self.resolver.types.as_primitive(yes) == Some(PrimitiveType::Size)).then_some(yes)
        });
        let no = self
            .check_guarded_operand(
                (cond, Some(false)),
                else_expr,
                &ExprScope::Nested(std::rc::Rc::new(branch)),
                hint,
            )
            .await;
        if cty == TypeId::ERROR {
            return cty;
        }
        self.join_values(expr_id, yes, no)
    }
}

impl<'a> ExprChecker<'a> {
    fn check_receiver(&mut self, site: ExprId, ty: TypeId) -> bool {
        if !self.resolver.types.is_any_nullable(ty) {
            return true;
        }
        // Optional projection extends across consecutive postfixes, but stops
        // at grouping or any other expression boundary.
        let mut current = site;
        while let Some(
            HirExpr::Field { base, optional, .. } | HirExpr::Index { base, optional, .. },
        ) = self.body.exprs().get(current)
        {
            if *optional {
                return true;
            }
            current = *base;
        }
        self.expr_error(site, "E205", "nullable receiver requires optional chaining");
        false
    }

    fn check_bus_dot(&mut self, base: ExprId, member: &str, env: &LocalEnv) -> bool {
        if let Some(path) = body_path_string(self.body, base)
            && !env.locals.contains_key(&path)
            && self
                .universe
                .resolve(self.owner.file, &path)
                .is_some_and(|s| s.kind == ItemKind::Bus)
        {
            self.resolver.diagnostics.push(
                CompilerDiagnostic::error(
                    "E202",
                    self.universe.path(self.owner.file),
                    self.expr_span(base),
                    "a bus is a namespace",
                )
                .with_suggestion(&format!(
                    "Use `{path}::{member}` (with `::`) to access a `bus` member."
                )),
            );
            return false;
        }
        true
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    async fn check_field(
        &mut self,
        expr_id: ExprId,
        base: ExprId,
        field_sym: crate::hir::Symbol,
        env: &ExprScope<'e>,
    ) -> TypeId {
        let member = self.body.text(field_sym).unwrap_or_default();
        if let Some(receiver) = super::component::state_receiver(self.body, expr_id)
            && (self.body.state_receiver(expr_id).is_some()
                || (!env.locals.contains_key("scope")
                    && self.universe.resolve(self.owner.file, "scope").is_none()))
        {
            if let crate::hir::StateReceiver::Handle(h) = receiver
                && self.body.nodes().values().iter().any(|n| {
                    n.handle.and_then(|e| self.body.exprs().get(e)) == Some(&HirExpr::HandleRef(h))
                        && nominal_name(self.body, n.tag).is_some_and(|tag| {
                            self.universe
                                .control(self.owner.file, &tag)
                                .is_some_and(|c| c.outputs.iter().any(|o| o.key == member))
                        })
                })
            {
                return self.controller_output(h, member, env);
            }
            if super::lut::pseudo::<u32>(member).is_some() {
                if self.body.root().kind != ItemKind::Component {
                    self.expr_error(expr_id, "E310", "state receivers require a component tree");
                    return TypeId::ERROR;
                }
                return self.prim(PrimitiveType::Bool);
            }
            if matches!(receiver, crate::hir::StateReceiver::Scope(_)) {
                self.expr_error(expr_id, "E205", format!("unknown scope state {member}"));
                return TypeId::ERROR;
            }
        }
        if !self.check_bus_dot(base, member, env) {
            return TypeId::ERROR;
        }
        if let Some(HirExpr::Ident(sym)) = self.body.exprs().get(unwrap_group(self.body, base)) {
            match self.body.text(*sym) {
                Some("scroll") => {
                    if let Some(f) = AuthoringSchema::query_field(QueryRoot::Scroll, member) {
                        return self.type_from_abi_id(f.type_id);
                    }
                    self.expr_error(expr_id, "E202", format!("unknown scroll field {member}"));
                    return TypeId::ERROR;
                }
                Some("container") => {
                    if let Some(f) = AuthoringSchema::query_field(QueryRoot::Container, member) {
                        return self.type_from_abi_id(f.type_id);
                    }
                    return self.resolver.types.unknown();
                }
                _ => {}
            }
        }
        if let Some(HirExpr::HandleRef(sym)) = self.body.exprs().get(unwrap_group(self.body, base))
        {
            if matches!(member, "width" | "height" | "x" | "y")
                && self.body.nodes().values().iter().any(|n| {
                    n.handle.and_then(|e| self.body.exprs().get(e))
                        == Some(&HirExpr::HandleRef(*sym))
                        && nominal_name(self.body, n.tag)
                            .and_then(|tag| self.universe.resolve(self.owner.file, &tag))
                            .and_then(|s| self.universe.component_contracts.get(&s.owner))
                            .is_some_and(|c| !c.outputs.contains_key(member))
                })
            {
                self.expr_error(
                    expr_id,
                    "E202",
                    format!("unknown component output {member}"),
                );
                return TypeId::ERROR;
            }
            return self.controller_output(*sym, member, env);
        }
        let mut recv_ty = self.check_expr(base, env, None).await;
        if recv_ty == TypeId::ERROR {
            return recv_ty;
        }
        if !self.check_receiver(expr_id, recv_ty) {
            return TypeId::ERROR;
        }
        for seg in member.split('.') {
            let inner = self.resolver.types.secret_inner(recv_ty).unwrap_or(recv_ty);
            if self.resolver.types.opaque_style(recv_ty) {
                self.expr_error(
                    expr_id,
                    "E205",
                    "TextStyle is opaque, use a node-local typography override",
                );
                return TypeId::ERROR;
            }
            if let Some((_, field_ty)) = self.resolver.types.field(inner, seg) {
                recv_ty = match TaintFirewall::project_field_type(
                    &mut self.resolver.types,
                    recv_ty,
                    field_ty,
                ) {
                    Ok(TypeId::ERROR) => return TypeId::ERROR,
                    Ok(ty) => ty,
                    Err(err) => {
                        self.expr_error(expr_id, err.code(), err.message());
                        return TypeId::ERROR;
                    }
                };
            } else {
                if (self.body.root().kind == ItemKind::Fn
                    || matches!(self.resolver.types.get(inner), TypeKind::Nominal(def) if def.kind == NominalKind::Struct))
                    && !self.resolver.types.is_indeterminate(inner)
                {
                    self.expr_error(expr_id, "E205", format!("unknown field `{seg}`"));
                    return TypeId::ERROR;
                }
                return self.resolver.types.unknown();
            }
        }
        recv_ty
    }

    async fn check_index(
        &mut self,
        expr_id: ExprId,
        base: ExprId,
        index: ExprId,
        env: &ExprScope<'e>,
    ) -> TypeId {
        let list_ty = self.check_expr(base, env, None).await;
        let idx_ty = self.check_expr(index, env, None).await;
        if [list_ty, idx_ty].contains(&TypeId::ERROR) {
            return TypeId::ERROR;
        }
        let list_ok = self.check_sink(
            expr_id,
            list_ty,
            TaintSink::CollectionStructure("a list index operation"),
        );
        let idx_ok = self.check_sink(expr_id, idx_ty, TaintSink::KeyOrIndex("a list index"));
        let receiver_ok = self.check_receiver(expr_id, list_ty);
        if idx_ok
            && !self.resolver.types.is_indeterminate(idx_ty)
            && !matches!(
                self.resolver.types.as_primitive(idx_ty),
                Some(PrimitiveType::Int | PrimitiveType::U64)
            )
        {
            self.expr_error(index, "E205", "list index must be Int or u64");
            return TypeId::ERROR;
        }
        if !receiver_ok || !list_ok || !idx_ok {
            return TypeId::ERROR;
        }
        let Some(elem) = self.resolver.types.list_elem(list_ty) else {
            if !self.resolver.types.is_indeterminate(list_ty) {
                self.expr_error(expr_id, "E205", "indexing requires a list");
                return TypeId::ERROR;
            }
            return self.resolver.types.unknown();
        };
        if self.resolver.types.is_option(list_ty) {
            self.resolver.types.option(elem)
        } else {
            elem
        }
    }

    async fn check_list(
        &mut self,
        expr_id: ExprId,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let expected = want.and_then(|w| self.resolver.types.list_elem(w));
        let mut elem = expected;
        let mut poisoned = false;
        for arg in args.get(self.body.args()).unwrap_or_default() {
            let (site, ty) = match *arg {
                HirArg::Spread(e) => {
                    let st = self.check_expr(e, env, want).await;
                    if st == TypeId::ERROR
                        || !self.check_sink(e, st, TaintSink::CollectionStructure("a list spread"))
                    {
                        poisoned = true;
                        continue;
                    }
                    if self.resolver.types.is_indeterminate(st) {
                        continue;
                    }
                    let Some(inner) = self
                        .resolver
                        .types
                        .list_elem(st)
                        .filter(|_| !self.resolver.types.is_option(st))
                    else {
                        self.expr_error(e, "E205", "spread requires a non-null list");
                        poisoned = true;
                        continue;
                    };
                    if let Some(target) = expected {
                        if target != inner && !self.resolver.types.is_indeterminate(inner) {
                            let code = if self.resolver.types.taint(inner)
                                != self.resolver.types.taint(target)
                            {
                                "E501"
                            } else {
                                "E205"
                            };
                            self.expr_error(
                                e,
                                code,
                                "list spread element type must match the destination",
                            );
                            poisoned = true;
                        }
                        continue;
                    }
                    (e, inner)
                }
                HirArg::Value(e) => {
                    if let Some(target) = expected {
                        poisoned |= self.check_expr_assigned(e, env, target).await == TypeId::ERROR;
                        continue;
                    }
                    (e, self.check_expr(e, env, None).await)
                }
                _ => continue,
            };
            elem = Some(elem.map_or(ty, |prev| self.join_values(site, prev, ty)));
        }
        if poisoned || elem == Some(TypeId::ERROR) {
            return TypeId::ERROR;
        }
        if (args.get(self.body.args()).is_some_and(|a| a.is_empty()) && elem.is_none())
            || elem.is_some_and(|ty| self.resolver.types.is_null(ty))
        {
            self.expr_error(expr_id, "E205", "list requires an expected element type");
            return TypeId::ERROR;
        }
        let elem_ty = elem.unwrap_or_else(|| self.resolver.types.unknown());
        self.resolver.types.list(elem_ty)
    }

    async fn check_tuple(
        &mut self,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let want_items = want.and_then(|w| match self.resolver.types.get(w) {
            TypeKind::Tuple(items) => Some(items.clone()),
            _ => None,
        });
        let mut out = Vec::new();
        for (i, arg) in args
            .get(self.body.args())
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let HirArg::Value(e) = *arg {
                let hint = want_items.as_ref().and_then(|items| items.get(i).copied());
                let ty = self.check_expr(e, env, hint).await;
                out.push(if let Some(slot) = hint {
                    self.assign_value(e, ty, slot)
                } else {
                    ty
                });
            }
        }
        if out.contains(&TypeId::ERROR) {
            return TypeId::ERROR;
        }
        self.resolver.types.tuple(out)
    }

    async fn check_record(
        &mut self,
        site: ExprId,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let want_fields: Option<Vec<(String, TypeId)>> =
            want.and_then(|w| match self.resolver.types.get(w) {
                TypeKind::Nominal(def) if def.kind == NominalKind::Struct => Some(
                    def.members
                        .iter()
                        .filter_map(|(n, t)| Some((n.clone(), (*t)?)))
                        .collect(),
                ),
                TypeKind::Record(fields) => Some(fields.clone()),
                _ => None,
            });
        let mut fields = BTreeMap::new();
        let mut spread_sources = BTreeMap::new();
        let mut spread_poisoned = false;
        let mut explicit = UniqueDeclTable::default();
        for (i, arg) in args
            .get(self.body.args())
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            match *arg {
                HirArg::Named(k, e) => {
                    if let Some(site) = self.argument_span(args.start() + i)
                        && let Some(first) = explicit.record(self.body.text(k), site)
                    {
                        let owner = self.owner;
                        self.resolver
                            .duplicate(owner, "E207", "record field", site, first);
                    }
                    let fname = self.body.text(k).unwrap_or_default().to_owned();
                    let hint = want_fields
                        .as_ref()
                        .and_then(|wf| wf.iter().find(|(n, _)| n == &fname).map(|(_, t)| *t));
                    let fty = match hint {
                        // Bracketed transform pivots have the same fixed arity as tuples.
                        Some(h)
                            if fname == "pivot"
                                && want.is_some_and(|t| {
                                    matches!(self.resolver.types.get(t), TypeKind::Record(_))
                                })
                                && matches!(self.resolver.types.get(h), TypeKind::Tuple(_))
                                && let Some(&HirExpr::List(items)) =
                                    self.body.exprs().get(unwrap_group(self.body, e))
                                && items.get(self.body.args()).is_some_and(|args| {
                                    args.iter().all(|a| matches!(a, HirArg::Value(_)))
                                }) =>
                        {
                            let ty = self.check_tuple(items, env, Some(h)).await;
                            self.assign_value(e, ty, h)
                        }
                        Some(h) => self.check_expr_assigned(e, env, h).await,
                        None => self.check_expr(e, env, None).await,
                    };
                    spread_sources.remove(&fname);
                    fields.insert(fname, fty);
                }
                HirArg::Spread(e) => {
                    explicit = UniqueDeclTable::default();
                    let st = self.check_expr(e, env, None).await;
                    if st == TypeId::ERROR
                        || !self.check_sink(
                            e,
                            st,
                            TaintSink::CollectionStructure("a record spread"),
                        )
                    {
                        spread_poisoned = true;
                        continue;
                    }
                    let types = &self.resolver.types;
                    let base = types.strip_option(types.secret_inner(st).unwrap_or(st));
                    if types.opaque_style(st) {
                        self.expr_error(e, "E205", "TextStyle is opaque and cannot be spread");
                        spread_poisoned = true;
                        continue;
                    }
                    let mut insert = |name: &String, ty| {
                        spread_sources.insert(name.clone(), e);
                        fields.insert(name.clone(), ty);
                    };
                    match types.get(base) {
                        TypeKind::Nominal(def) if def.kind == NominalKind::Struct => {
                            for (name, ty) in &def.members {
                                if let Some(ty) = ty {
                                    insert(name, *ty);
                                }
                            }
                        }
                        TypeKind::Record(members) => {
                            for (name, ty) in members {
                                insert(name, *ty);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        if spread_poisoned {
            return TypeId::ERROR;
        }
        if let Some(w) = want
            && let Some(expected) = want_fields
        {
            for (name, expected_ty) in &expected {
                if let (Some(&spread), Some(&actual)) = (spread_sources.get(name), fields.get(name))
                {
                    self.assign_value(spread, actual, *expected_ty);
                }
            }
            if self.resolver.types.opaque_style(w) {
                for key in fields.keys() {
                    if !expected.iter().any(|(name, _)| name == key) {
                        self.expr_error(site, "E205", format!("unknown TextStyle field {key}"));
                    }
                }
            }
            if let TypeKind::Nominal(def) = self.resolver.types.get(w)
                && let Some(origin) = def.origin
                && let Some((_, _, decl)) = self.universe.body(origin.owner)
            {
                for key in fields.keys() {
                    if !expected.iter().any(|(name, _)| name == key) {
                        self.expr_error(site, "E205", format!("unknown record field {key}"));
                    }
                }
                for &s in decl.block(decl.root().fields).unwrap_or_default() {
                    let HirStmt::Declare(Declaration::Field, block) = s else {
                        continue;
                    };
                    let items = decl.block(block).unwrap_or_default();
                    if !items.iter().any(|s| matches!(s, HirStmt::Expr(_)))
                        && let Some(name) = items.iter().find_map(|s| match *s {
                            HirStmt::Binder(k) | HirStmt::Label(k) => decl.text(k),
                            _ => None,
                        })
                        && !fields.contains_key(name)
                    {
                        self.expr_error(site, "E205", format!("missing record field {name}"));
                    }
                }
            }
            return w;
        }
        self.resolver.types.record(fields.into_iter().collect())
    }

    async fn check_fmt_string(
        &mut self,
        expr_id: ExprId,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
    ) -> TypeId {
        let mut any_secret = false;
        for (index, arg) in args
            .get(self.body.args())
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let HirArg::Interpolate(eid, precision) = *arg {
                let ty = self.check_expr(eid, env, None).await;
                if !self.resolver.types.is_indeterminate(ty) {
                    let inner = self.resolver.types.secret_inner(ty).unwrap_or(ty);
                    let prim = self.resolver.types.as_primitive(inner);
                    let valid_scalar =
                        matches!(self.resolver.types.get(inner), TypeKind::TypeParam { .. })
                            || matches!(
                                prim,
                                Some(
                                    PrimitiveType::String
                                        | PrimitiveType::Int
                                        | PrimitiveType::U64
                                        | PrimitiveType::Number
                                        | PrimitiveType::Ratio
                                        | PrimitiveType::Bool
                                )
                            );
                    let valid_prec = precision.is_none()
                        || matches!(prim, Some(PrimitiveType::Number | PrimitiveType::Ratio));
                    if self.resolver.types.is_option(ty)
                        || self.resolver.types.is_option(inner)
                        || !valid_scalar
                        || !valid_prec
                    {
                        let span = self
                            .snapshot
                            .item_id(self.owner.local)
                            .and_then(|item| {
                                self.snapshot
                                    .source_map()
                                    .argument(item, args.start() + index)
                            })
                            .map(|range| (range.start, range.end))
                            .or_else(|| self.expr_span(eid));
                        self.push_error(span,
                            "E210",
                            "format requires a non-null scalar, with precision only on Number or Ratio",
                        );
                    }
                }
                if self.resolver.types.taint(ty) == Taint::OuterSecret {
                    any_secret = true;
                }
            }
        }
        let str_ty = self.prim(PrimitiveType::String);
        if any_secret {
            self.resolver.types.secret(str_ty).unwrap_or_else(|err| {
                self.expr_error(expr_id, err.code(), err.message());
                str_ty
            })
        } else {
            str_ty
        }
    }

    async fn check_call(
        &mut self,
        expr_id: ExprId,
        callee: ExprId,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let name = body_path_string(self.body, callee).unwrap_or_default();
        let arg_slice: Vec<HirArg> = args.get(self.body.args()).unwrap_or_default().to_vec();

        // Intrinsics and variant constructors also accept named arguments.
        // Formal collisions for declared functions and skins are handled below.
        let symbol = self.universe.resolve(self.owner.file, &name);
        if !symbol
            .as_ref()
            .is_some_and(|s| matches!(s.kind, ItemKind::Fn | ItemKind::Skin))
        {
            let mut names = UniqueDeclTable::default();
            for (i, arg) in arg_slice.iter().enumerate() {
                if let HirArg::Named(k, _) = *arg
                    && let Some(site) = self.argument_span(args.start() + i)
                    && let Some(first) = names.record(self.body.text(k), site)
                {
                    let owner = self.owner;
                    self.resolver
                        .duplicate(owner, "E207", "call argument", site, first);
                }
            }
        }
        // Special built-in calls.
        match name.as_str() {
            "is_provided" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                return self.prim(PrimitiveType::Bool);
            }
            "secret" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                if let Some(HirArg::Value(e)) = arg_slice.first() {
                    let ty = self.check_expr(*e, env, None).await;
                    return self.resolver.types.lift_secret(ty).unwrap_or(ty);
                }
                return self.resolver.types.unknown();
            }
            "span" => return self.check_span_call(expr_id, &arg_slice, env).await,
            "rich" => return self.check_rich_call(expr_id, &arg_slice, env).await,
            "t" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                for arg in &arg_slice {
                    if let HirArg::Value(e) | HirArg::Named(_, e) = *arg {
                        let ty = self.check_expr(e, env, None).await;
                        // Preserve lexical resolution, including shadowing and defaulted struct fields.
                        if let HirArg::Named(..) = *arg {
                            use crate::sema::types::TypeKind;
                            let fields = match self.resolver.types.get(ty) {
                                TypeKind::Nominal(def) => {
                                    def.members.iter().map(|(name, _)| name.clone()).collect()
                                }
                                TypeKind::Record(fields) => {
                                    fields.iter().map(|(name, _)| name.clone()).collect()
                                }
                                _ => Vec::new(),
                            };
                            if !fields.is_empty() {
                                self.message_fields.insert(e.index(), fields);
                            }
                        }
                        self.check_sink(e, ty, TaintSink::StyleOrGeometryProp(
                                "localization. A `.ftl` translation can choose what to display based on its inputs. Pass only public values to `t(...)`",
                            ));
                    }
                }
                return self.prim(PrimitiveType::String);
            }
            "input_prompt" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                return self.prim(PrimitiveType::RichText);
            }
            "asset" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                let target = want.unwrap_or_else(|| self.prim(PrimitiveType::AssetImage));
                if let Some(HirArg::Value(e)) = arg_slice.first() {
                    return self.check_expr(*e, env, Some(target)).await;
                }
                return target;
            }
            "lookup" => {
                let [HirArg::Value(table), HirArg::Value(key)] = arg_slice.as_slice() else {
                    self.expr_error(expr_id, "E205", "lookup expects a table and a key");
                    return TypeId::ERROR;
                };
                let table_ty = self.check_expr(*table, env, None).await;
                if table_ty == TypeId::ERROR {
                    return TypeId::ERROR;
                }
                let types = &self.resolver.types;
                let TypeKind::KeyedTable(k, v) = *types.get(types.strip_option(table_ty)) else {
                    self.expr_error(*table, "E205", "lookup expects a KeyedTable");
                    return TypeId::ERROR;
                };
                let actual = self.check_expr(*key, env, Some(k)).await;
                if actual == TypeId::ERROR
                    || !self.check_sink(*key, actual, TaintSink::KeyOrIndex("lookup"))
                {
                    return TypeId::ERROR;
                }
                if actual != k {
                    self.expr_error(*key, "E205", "lookup key must match the table key type");
                    return TypeId::ERROR;
                }
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                return self.resolver.types.option(v);
            }
            "find_key" | "contains" => {
                return self
                    .check_bounded_lookup(expr_id, &name, &arg_slice, env, want)
                    .await;
            }
            _ => {}
        }

        // Module/imported `fn` or `skin` resolution (NOT shadowed by local parameter names!).
        if let Some(sym) = symbol {
            self.binding_targets.insert(
                expr_id.index(),
                BindingTarget::Declaration(sym.owner, sym.kind),
            );
            if sym.kind == ItemKind::Fn {
                return self
                    .check_user_fn_call(expr_id, callee, &sym, args, env)
                    .await;
            }
            if sym.kind == ItemKind::Skin
                && let Some((_, _, skin)) = self.universe.body(sym.owner)
            {
                for (e, expected) in self.skin_arguments(expr_id, args, sym.owner, skin) {
                    let ty = self.check_expr(e, env, expected).await;
                    self.check_skin_selector(sym.owner, e, ty, expected);
                }
                return self.prim(PrimitiveType::U64);
            }
        }

        // Qualified enum variant constructor (`Enum::Variant(...)`).
        let file = self.owner.file;
        if let Some((owner_name, variant_name)) = name.rsplit_once("::")
            && let Ok(ty) = self
                .resolver
                .resolve_named_type(file, owner_name, &[], &env.subst)
            && self.resolver.types.is_enum(ty)
        {
            if arg_slice.is_empty()
                && matches!(
                    self.resolver.types.variant(ty, variant_name),
                    Some((_, Some(_)))
                )
            {
                self.expr_error(expr_id, "E205", "missing enum variant payload");
            }
            for arg in &arg_slice {
                if let HirArg::Value(e) | HirArg::Named(_, e) = *arg {
                    self.check_expr(e, env, None).await;
                }
            }
            self.binding_targets.insert(
                expr_id.index(),
                BindingTarget::EnumVariant(owner_name.to_owned(), variant_name.to_owned()),
            );
            return ty;
        }

        // Built-in prelude math/color/size/track functions.
        self.check_prelude_call(expr_id, &name, &arg_slice, env, want)
            .await
    }

    async fn check_property(&mut self, prop: &str, e: ExprId, env: &ExprScope<'e>) -> TypeId {
        let hint = self.property_hint(prop);
        if let Some(expected) = self.assigned_property_type(hint) {
            self.check_expr_assigned(e, env, expected).await
        } else {
            self.check_expr(e, env, hint).await
        }
    }

    async fn check_span_call(
        &mut self,
        expr_id: ExprId,
        args: &[HirArg],
        env: &ExprScope<'e>,
    ) -> TypeId {
        let mut text_ty = None;
        let mut seen = BTreeSet::new();
        for (i, arg) in args.iter().enumerate() {
            let (key, eid) = match *arg {
                HirArg::Named(k, e) => (self.body.text(k).unwrap_or_default(), e),
                HirArg::Value(e) => (if i == 0 { "text" } else { "" }, e),
                _ => continue,
            };
            if key != "text" && !fret_loader::schema::rich_span_fields::STYLE_KEYS.contains(&key) {
                self.expr_error(eid, "E205", format!("unknown span field `{key}`"));
            } else if !seen.insert(key) {
                self.expr_error(
                    eid,
                    "E_DUPLICATE_PROP",
                    format!("duplicate span field `{key}`"),
                );
            }
            if key == "text" {
                let ty = self.check_expr(eid, env, None).await;
                let inner = self.resolver.types.secret_inner(ty).unwrap_or(ty);
                if !self.resolver.types.is_indeterminate(ty)
                    && (self.resolver.types.is_any_nullable(ty)
                        || self.resolver.types.as_primitive(inner) != Some(PrimitiveType::String))
                {
                    self.expr_error(expr_id, "E205", "span requires non-null String text");
                }
                text_ty = Some(ty);
            } else {
                let ty = self.check_property(key, eid, env).await;
                self.check_sink(eid, ty, TaintSink::StyleOrGeometryProp(key));
            }
        }
        let span_ty = self.prim(PrimitiveType::RichSpan);
        if text_ty.is_some_and(|t| self.resolver.types.taint(t) != Taint::Public) {
            self.resolver.types.secret(span_ty).unwrap_or(span_ty)
        } else {
            span_ty
        }
    }

    async fn check_rich_call(
        &mut self,
        expr_id: ExprId,
        args: &[HirArg],
        env: &ExprScope<'e>,
    ) -> TypeId {
        let rich_ty = self.prim(PrimitiveType::RichText);
        let Some(HirArg::Value(arg_e)) = args.first() else {
            return rich_ty;
        };
        let unwrapped = unwrap_group(self.body, *arg_e);
        if let Some(HirExpr::List(list_args)) = self.body.exprs().get(unwrapped) {
            let mut any_secret = false;
            for item in list_args.get(self.body.args()).unwrap_or_default() {
                if let HirArg::Value(e) = *item {
                    let ty = self.check_expr(e, env, None).await;
                    let inner = self.resolver.types.secret_inner(ty).unwrap_or(ty);
                    if !self.resolver.types.is_indeterminate(ty)
                        && (self.resolver.types.is_any_nullable(ty)
                            || self.resolver.types.as_primitive(inner)
                                != Some(PrimitiveType::RichSpan))
                    {
                        self.expr_error(
                            expr_id,
                            "E205",
                            "rich requires a list of non-null RichSpan",
                        );
                    }
                    if self.resolver.types.taint(ty) == Taint::OuterSecret {
                        any_secret = true;
                    }
                }
            }
            return if any_secret {
                self.resolver.types.secret(rich_ty).unwrap_or(rich_ty)
            } else {
                rich_ty
            };
        }
        let ty = self.check_expr(*arg_e, env, None).await;
        if self.resolver.types.taint(ty) != Taint::Public {
            self.resolver.types.secret(rich_ty).unwrap_or(rich_ty)
        } else {
            rich_ty
        }
    }

    async fn check_bounded_lookup(
        &mut self,
        expr_id: ExprId,
        name: &str,
        args: &[HirArg],
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let span = self.expr_span(expr_id);
        if matches!(
            self.body.root().kind,
            ItemKind::Skin | ItemKind::Keyframes | ItemKind::ModOverride
        ) {
            self.push_error(span, "E610", format!("{name} requires an App component"));
            return TypeId::ERROR;
        }
        let (list, selector, target) = match (name, args) {
            ("contains", [HirArg::Value(l), HirArg::Value(k)]) => (*l, None, *k),
            ("find_key", [HirArg::Value(l), HirArg::Value(s), HirArg::Value(k)]) => {
                (*l, Some(*s), *k)
            }
            _ => {
                self.push_error(span, "E205", format!("invalid arguments for {name}"));
                return TypeId::ERROR;
            }
        };
        let empty = matches!(self.body.exprs().get(unwrap_group(self.body,list)),Some(HirExpr::List(a)) if a.get(self.body.args()).is_some_and(<[_]>::is_empty));
        let inferred = if empty && selector.is_none() {
            Some(self.check_expr(target, env, None).await)
        } else {
            None
        };
        if inferred == Some(TypeId::ERROR) {
            return TypeId::ERROR;
        }
        let hint = empty.then(|| inferred.or(want)).flatten().map(|t| {
            let elem = self.resolver.types.strip_option(t);
            self.resolver.types.list(elem)
        });
        let list_ty = self.check_expr(list, env, hint).await;
        if list_ty == TypeId::ERROR
            || !self.check_sink(
                list,
                list_ty,
                TaintSink::CollectionStructure("bounded lookup"),
            )
        {
            return TypeId::ERROR;
        }
        let Some(elem) = self
            .resolver
            .types
            .list_elem(list_ty)
            .filter(|_| !self.resolver.types.is_option(list_ty))
        else {
            self.expr_error(list, "E205", "bounded lookup requires a non-null list");
            return TypeId::ERROR;
        };
        let key = if let Some(s) = selector {
            if self.resolver.types.taint(elem) == Taint::OuterSecret {
                self.expr_error(s, "E501", "find_key cannot inspect a secret record");
                return TypeId::ERROR;
            }
            let field = match self.body.exprs().get(unwrap_group(self.body, s)) {
                Some(HirExpr::DotMember {
                    name,
                    has_argument_list: false,
                    ..
                }) if !self.resolver.types.is_option(elem) => self
                    .body
                    .text(*name)
                    .and_then(|n| self.resolver.types.field(elem, n)),
                _ => None,
            };
            let Some((_, key)) = field else {
                self.expr_error(s, "E205", "find_key requires a field of a non-null record");
                return TypeId::ERROR;
            };
            key
        } else {
            elem
        };
        let actual = match inferred {
            Some(t) => t,
            None => self.check_expr(target, env, Some(key)).await,
        };
        if actual == TypeId::ERROR {
            return TypeId::ERROR;
        }
        if self.resolver.types.taint(key) != Taint::Public
            || self.resolver.types.taint(actual) != Taint::Public
        {
            self.push_error(span, "E501", "a bounded lookup key must be public");
            return TypeId::ERROR;
        } else if actual != key || !self.resolver.types.is_discrete_key(key) {
            self.push_error(
                span,
                "E205",
                "lookup keys must match and be non-null Int, u64, String, or unit enum values",
            );
            return TypeId::ERROR;
        }
        if selector.is_some() {
            self.resolver.types.option(elem)
        } else {
            self.prim(PrimitiveType::Bool)
        }
    }

    async fn check_user_fn_call(
        &mut self,
        expr_id: ExprId,
        callee: ExprId,
        sym: &ResolvedSymbol,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
    ) -> TypeId {
        if self.active_functions.contains(&sym.owner) {
            let owner = self.owner;
            self.resolver
                .error_at(owner, expr_id, "E216", "cyclic function call");
        }
        let Some((fn_snap, _, fn_body)) = self.universe.body(sym.owner) else {
            return self.resolver.types.unknown();
        };
        let generics = extract_type_params(fn_body);
        let params = extract_fn_params(fn_body);
        let bound = self.bind_arguments(expr_id, args, sym.owner, fn_body, &params);
        let args = args.get(self.body.args()).unwrap_or_default();
        let mut subst = TypeSubst::new();
        let (owner, body) = (self.owner, self.body);
        for (g, th) in generics.iter().zip(path_type_args(body, callee)) {
            if let Ok(t) = self.resolver.resolve_hir_type(owner, body, th, &env.subst) {
                subst.insert(g.clone(), t);
            }
        }
        let mut poisoned = false;
        let mut zeros = Vec::new();
        for (arg, formal) in args.iter().zip(&bound.actual_to_formal) {
            let Some(eid) = actual(*arg) else { continue };
            let param = formal.map(|i| &params[i]);
            let hint = param.and_then(|p| p.ty).and_then(|th| {
                self.resolver
                    .resolve_hir_type(sym.owner, fn_body, th, &subst)
                    .ok()
            });
            let val_ty = self.check_expr(eid, env, hint).await;
            if val_ty == TypeId::ERROR {
                poisoned = true;
                continue;
            }
            if let Some(p) = param
                && let Some(th) = p.ty
            {
                // A bare zero supplies no unit constraint. Only its contextual
                // conversion must wait for the other arguments to infer units.
                if !generics.is_empty() && self.bare_zero(eid) {
                    zeros.push((eid, th));
                    continue;
                }
                if !generics.is_empty() {
                    self.resolver.infer_hir_type_args(
                        sym.owner.file,
                        fn_body,
                        th,
                        val_ty,
                        &generics,
                        &mut subst,
                    );
                }
                if let Ok(expected) = self
                    .resolver
                    .resolve_hir_type(sym.owner, fn_body, th, &subst)
                {
                    self.assign_value(eid, val_ty, expected);
                }
            }
        }
        for (eid, th) in zeros {
            if let Ok(expected) = self
                .resolver
                .resolve_hir_type(sym.owner, fn_body, th, &subst)
            {
                self.check_expr_assigned(eid, env, expected).await;
            }
        }
        if poisoned || self.active_functions.contains(&sym.owner) {
            return TypeId::ERROR;
        }
        // Re-check instantiated generic function body with concrete types so generics
        // cannot launder `Secret<T>`!
        if !generics.is_empty() && !subst.is_empty() && self.instantiation_depth < 8 {
            let mut sub = ExprChecker::new(
                self.universe,
                sym.owner,
                fn_snap,
                fn_body,
                self.instantiation_depth + 1,
            );
            // Copy concrete substituted types into sub's arena.
            let mut sub_subst = TypeSubst::new();
            for (k, &v) in &subst {
                let copied = sub
                    .resolver
                    .types
                    .import(&self.resolver.types, v, &TypeSubst::new());
                sub_subst.insert(k.clone(), copied);
            }
            sub.inferred_values = self.inferred_values.as_ref().map(|_| BTreeMap::new());
            sub.active_functions.clone_from(&self.active_functions);
            sub.active_functions.insert(sym.owner);
            sub.check_fn_with_subst(&sub_subst);
            let out = sub.finish();
            self.resolver.diagnostics.extend(out.diagnostics);
        }
        fn_body
            .block(fn_body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(sym.owner, fn_body, t, &subst)
                    .ok()
            })
            .unwrap_or_else(|| self.resolver.types.unknown())
    }

    async fn check_prelude_call(
        &mut self,
        expr_id: ExprId,
        name: &str,
        args: &[HirArg],
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        use PrimitiveType as P;
        let size = want == Some(self.prim(P::Size));
        let desired = want.and_then(|ty| self.resolver.types.as_primitive(ty));
        let length_hint = match desired {
            Some(P::NonPercentLength) => want,
            Some(P::Length | P::UpperBound | P::Size) => Some(self.prim(P::Length)),
            _ => None,
        };
        let signature = match name {
            "min" | "max" => Some((2, 0..2)),
            "clamp" => Some((3, 0..3)),
            "lerp" => Some((3, 0..2)),
            "remap" => Some((5, 3..5)),
            _ => None,
        };
        let mut val_tys = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            if let HirArg::Value(e) | HirArg::Named(_, e) = *arg {
                let hint = match (name, i) {
                    ("lerp", 0 | 1) | ("remap", 0..=4) if !self.bare_zero(e) => {
                        Some(self.prim(P::NonPercentLength))
                    }
                    ("clamp", 1) if size && !self.bare_zero(e) => want,
                    ("clamp", 2)
                        if length_hint.is_some() && desired != Some(P::NonPercentLength) =>
                    {
                        Some(self.prim(P::UpperBound))
                    }
                    _ if signature.as_ref().is_some_and(|(_, r)| r.contains(&i)) => length_hint,
                    _ => None,
                };
                val_tys.push(self.check_expr(e, env, hint).await);
            }
        }
        let math = fret_loader::MathIntrinsic::by_name(name);
        if let Some(math) = math {
            let signature = math.signature();
            let arity = signature.arity();
            if args.len() != arity || !args.iter().all(|a| matches!(a, HirArg::Value(_))) {
                self.expr_error(
                    expr_id,
                    "E205",
                    format!("{name} expects {arity} positional operands"),
                );
                return TypeId::ERROR;
            }
            for (arg, &ty) in args.iter().zip(&val_tys) {
                let HirArg::Value(e) = *arg else { continue };
                let types = &self.resolver.types;
                let inner = types.secret_inner(ty).unwrap_or(ty);
                if types.is_indeterminate(inner) {
                    continue;
                }
                let wire = types.as_primitive(inner).map(PrimitiveType::abi);
                if !wire.is_some_and(|id| signature.input_types().contains(&id)) {
                    let expected = if signature.input_types().contains(&fret_loader::TY_ANGLE_ID) {
                        "Int, Number, Ratio or Angle"
                    } else {
                        "Int, Number or Ratio"
                    };
                    self.expr_error(
                        e,
                        "E205",
                        format!("invalid {name} operand, expected {expected}"),
                    );
                } else if math.mode() == fret_loader::ARITH_SQRT
                    && self
                        .immutable_constant(e, env)
                        .and_then(|value| value.as_f64())
                        .is_some_and(|v| v < 0.0)
                    && self.operand_reachable()
                {
                    self.expr_error(e, "E205", "sqrt requires a non-negative operand");
                }
            }
        }
        let mut result_length = None;
        if let Some((arity, outputs)) = signature {
            if args.len() != arity || !args.iter().all(|a| matches!(a, HirArg::Value(_))) {
                self.expr_error(
                    expr_id,
                    "E205",
                    format!("{name} expects {arity} positional operands"),
                );
                return TypeId::ERROR;
            }
            let primitive = |ty| self.resolver.types.as_primitive(ty);
            let dimensional = |ty| {
                matches!(
                    primitive(ty),
                    Some(P::Length | P::NonPercentLength | P::Size | P::UpperBound)
                )
            };
            let output_length =
                length_hint.is_some() || val_tys[outputs.clone()].iter().copied().any(dimensional);
            let input_length = name == "remap" && val_tys[..3].iter().copied().any(dimensional);
            for (i, arg) in args.iter().enumerate() {
                if let HirArg::Value(e) = *arg
                    && self.bare_zero(e)
                    && if outputs.contains(&i) {
                        output_length
                    } else {
                        input_length
                    }
                {
                    let hint = self.prim(
                        if matches!(name, "lerp" | "remap") || desired == Some(P::NonPercentLength)
                        {
                            P::NonPercentLength
                        } else {
                            P::Length
                        },
                    );
                    val_tys[i] = self.check_expr(e, env, Some(hint)).await;
                }
            }
            let primitive = |ty| self.resolver.types.as_primitive(ty);
            let mut non_percent = true;
            let mut invalid = Vec::new();
            let fit = matches!(args.get(1), Some(HirArg::Value(e)) if dot_member_name(self.body,unwrap_group(self.body,*e))==Some("fit"));
            for (i, (&ty, arg)) in val_tys.iter().zip(args).enumerate() {
                let HirArg::Value(e) = *arg else { continue };
                if self.resolver.types.is_indeterminate(ty)
                    || self.resolver.types.taint(ty) != Taint::Public
                {
                    continue;
                }
                let p = primitive(ty);
                let output = outputs.contains(&i);
                if output
                    && p != Some(P::NonPercentLength)
                    && dot_member_name(self.body, unwrap_group(self.body, e)) != Some("unbounded")
                {
                    non_percent = false;
                }
                let valid = if (output && output_length) || (!output && input_length) {
                    match p {
                        Some(P::Length) => !matches!(name, "lerp" | "remap"),
                        Some(P::NonPercentLength) => true,
                        Some(P::UpperBound) => name == "clamp" && i == 2,
                        Some(P::Size) if size && name == "clamp" => match i {
                            1 => !provenance::any(self.body, e, env, |_, x| match x {
                                HirExpr::DotMember { name, .. } => {
                                    matches!(self.body.text(name), Some("auto" | "split_lead"))
                                }
                                HirExpr::Call { callee, .. } => {
                                    body_path_string(self.body, callee).as_deref()
                                        == Some("flex_fit")
                                }
                                _ => false,
                            }),
                            2 => fit && self.one_fr(e, env),
                            _ => false,
                        },
                        _ => false,
                    }
                } else if name == "lerp" && i == 2 {
                    matches!(p, Some(P::Number | P::Int | P::Ratio))
                } else {
                    true
                };
                if !valid {
                    invalid.push((e, i));
                }
            }
            if output_length {
                result_length = Some(
                    if size && name == "clamp" && primitive(val_tys[1]) == Some(P::Size) {
                        P::Size
                    } else if non_percent {
                        P::NonPercentLength
                    } else {
                        P::Length
                    },
                );
            }
            for (e, i) in invalid {
                let expected = match (name, i) {
                    ("clamp", 2) => "UpperBound",
                    ("lerp", 2) => "Number",
                    ("lerp" | "remap", _) => "NonPercentLength",
                    _ => "Length",
                };
                self.expr_error(
                    e,
                    "E205",
                    format!("invalid {name} operand, expected {expected}"),
                );
            }
            if name == "clamp"
                && let [HirArg::Value(lo), HirArg::Value(mid), HirArg::Value(hi)] = args
            {
                if size
                    && self.resolver.types.as_primitive(val_tys[1]) == Some(P::Size)
                    && !self.simple_size(*mid, env)
                {
                    self.expr_error(
                        *mid,
                        "E611",
                        "nested Size clamp requires a provably simple operand",
                    );
                }
                let lower = self.clamp_constant(*lo, env);
                let preferred = self.clamp_constant(*mid, env);
                let upper = self.clamp_constant(*hi, env);
                let compare = |e, bound: Option<(f64, Option<u32>)>| {
                    let (x, u) = bound?;
                    let (y, v) = upper?;
                    (u == v || self.bare_zero(e) || self.bare_zero(*hi)).then_some(x > y)
                };
                let swap = if compare(*lo, lower) == Some(true) {
                    Some((
                        "clamp minimum exceeds maximum",
                        "Swap the first and third arguments of clamp.",
                    ))
                } else if lower.is_none() && compare(*mid, preferred) == Some(false) {
                    Some((
                        "clamp expects minimum, value, maximum",
                        "Swap the first and second arguments of clamp.",
                    ))
                } else {
                    None
                };
                if let Some((message, fix)) = swap {
                    let diagnostic = CompilerDiagnostic::error(
                        "E215",
                        self.universe.path(self.owner.file),
                        self.expr_span(expr_id),
                        message,
                    )
                    .with_suggestion(fix);
                    self.resolver.diagnostics.push(diagnostic);
                }
            }
        }
        if val_tys.contains(&TypeId::ERROR) {
            return TypeId::ERROR;
        }
        let any_tainted = val_tys
            .iter()
            .any(|&t| self.resolver.types.taint(t) != Taint::Public);
        let first = val_tys.first().copied();
        let inner_first = first.map(|t| self.resolver.types.secret_inner(t).unwrap_or(t));

        let is_layout_or_paint = matches!(
            name,
            "linear_rgba"
                | "srgba"
                | "oklch"
                | "with_alpha"
                | "mix_color"
                | "linear_gradient"
                | "radial_gradient"
                | "conic_gradient"
                | "fr"
                | "flex_fit"
                | "fit_content"
                | "minmax"
                | "repeat"
        ) || (name == "clamp"
            && (want == Some(self.prim(PrimitiveType::Size))
                || val_tys
                    .iter()
                    .any(|&t| self.resolver.types.as_primitive(t) == Some(PrimitiveType::Size))));

        if is_layout_or_paint && any_tainted {
            let tainted_ty = val_tys
                .iter()
                .copied()
                .find(|&t| self.resolver.types.taint(t) != Taint::Public)
                .unwrap_or_else(|| self.resolver.types.unknown());
            self.check_sink(expr_id, tainted_ty, TaintSink::LayoutOrPaintConstructor);
            return self.resolver.types.unknown();
        }

        let base_out = if let Some(p) = result_length {
            self.prim(p)
        } else {
            match name {
                "ratio" => self.prim(PrimitiveType::Ratio),
                "abs" | "min" | "max" => {
                    if inner_first.is_some_and(|ty| {
                        matches!(
                            self.resolver.types.as_primitive(ty),
                            Some(PrimitiveType::Bool | PrimitiveType::String)
                        )
                    }) {
                        self.expr_error(expr_id, "E205", "expected a numeric argument");
                    }
                    inner_first.unwrap_or_else(|| self.prim(PrimitiveType::Number))
                }
                "round" | "floor" | "ceil" | "inverse_lerp" => self.prim(P::Number),
                _ if let Some(math) = math => self.prim(match math.signature().return_type() {
                    fret_loader::TY_ANGLE_ID => P::Angle,
                    _ => P::Number,
                }),
                "lerp" => inner_first.unwrap_or_else(|| self.prim(PrimitiveType::Number)),
                "remap" => val_tys[3],
                "clamp" => {
                    if want == Some(self.prim(PrimitiveType::Size)) {
                        self.prim(PrimitiveType::Size)
                    } else {
                        inner_first.unwrap_or_else(|| self.prim(PrimitiveType::Number))
                    }
                }
                "fr" => {
                    if want == Some(self.prim(PrimitiveType::TrackSize)) {
                        self.prim(PrimitiveType::TrackSize)
                    } else {
                        self.prim(PrimitiveType::Size)
                    }
                }
                "flex_fit" => self.prim(PrimitiveType::Size),
                "pct" => self.prim(PrimitiveType::Length),
                "fit_content" | "minmax" | "repeat" => self.prim(PrimitiveType::TrackSize),
                "linear_rgba" | "srgba" | "oklch" | "with_alpha" | "mix_color" => {
                    self.prim(PrimitiveType::Color)
                }
                "linear_gradient" | "radial_gradient" | "conic_gradient" => {
                    self.prim(PrimitiveType::Gradient)
                }
                "key_chord_caption" | "key_chord_aria" | "key_chord_spoken" => {
                    let string = self.prim(PrimitiveType::String);
                    self.resolver.types.option(string)
                }
                "len" => {
                    let int_ty = self.prim(PrimitiveType::Int);
                    return if first
                        .is_some_and(|t| self.resolver.types.taint(t) == Taint::OuterSecret)
                    {
                        self.resolver.types.secret(int_ty).unwrap_or(int_ty)
                    } else {
                        int_ty
                    };
                }
                _ => return self.resolver.types.unknown(),
            }
        };
        if any_tainted {
            self.resolver
                .types
                .lift_secret(base_out)
                .unwrap_or(base_out)
        } else {
            base_out
        }
    }

    async fn check_match_expr(
        &mut self,
        input: ExprId,
        arms: Block,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let scr_ty = self.check_expr(input, env, None).await;
        if matches!(self.resolver.types.get(scr_ty), TypeKind::TypeParam { .. }) {
            self.expr_error(input, "E205", "cannot destructure an opaque type parameter");
        }
        self.check_sink(
            input,
            scr_ty,
            TaintSink::DiscriminantOrNullCheck("a match scrutinee"),
        );
        let mut joined: Option<TypeId> = None;
        let mut arm_pats = Vec::new();
        for stmt in self.body.block(arms).unwrap_or_default() {
            if let HirStmt::ValueArm(ab) = *stmt {
                let astmts = self.body.block(ab).unwrap_or_default();
                let mut arm_env = (**env).clone();
                if let Some(HirStmt::Pattern(p)) = astmts.first() {
                    arm_pats.push(*p);
                    self.bind_match_pattern(*p, scr_ty, &mut arm_env);
                }
                if let Some(HirStmt::Expr(val_e)) = astmts.get(1) {
                    let vty = self
                        .check_expr(*val_e, &ExprScope::Nested(std::rc::Rc::new(arm_env)), want)
                        .await;
                    joined = match joined {
                        None => Some(vty),
                        Some(prev) => Some(self.join_values(*val_e, prev, vty)),
                    };
                }
            }
        }
        if scr_ty == TypeId::ERROR {
            return TypeId::ERROR;
        }
        self.check_match_exhaustiveness(input, scr_ty, &arm_pats);
        joined.unwrap_or_else(|| self.resolver.types.unknown())
    }
}

impl<'a> ExprChecker<'a> {
    fn check_match_exhaustiveness(
        &mut self,
        scrutinee: ExprId,
        scr_ty: TypeId,
        pats: &[Handle<HirPattern>],
    ) {
        if !self.resolver.types.is_indeterminate(scr_ty) && !self.patterns_cover(scr_ty, pats) {
            self.expr_error(
                scrutinee,
                "E213",
                self.missing_pattern(scr_ty, pats).map_or_else(
                    || "non-exhaustive match: add a catch-all arm".into(),
                    |p| format!("non-exhaustive match: missing {p}"),
                ),
            );
        }
    }

    fn missing_pattern(&self, ty: TypeId, pats: &[Handle<HirPattern>]) -> Option<String> {
        let TypeKind::Nominal(def) = self.resolver.types.get(ty) else {
            return None;
        };
        for (name, payload) in &def.members {
            let mut fields = Vec::new();
            for &p in pats {
                match self.body.patterns().get(p)? {
                    HirPattern::Variant(e, b, _)
                        if dot_member_name(self.body, *e) == Some(name) =>
                    {
                        fields.push(self.pattern_args(*b))
                    }
                    HirPattern::Variant(..) => {}
                    _ => return None,
                }
            }
            if fields.is_empty() {
                return Some(format!(".{name}"));
            }
            if payload
                .is_some_and(|t| self.resolver.types.as_primitive(t) == Some(PrimitiveType::Bool))
            {
                for v in [false, true] {
                    if !fields.iter().any(|fs| match fs.first() {
                        Some(HirPattern::Literal(Literal::Bool(b), _)) => *b == v,
                        _ => true,
                    }) {
                        return Some(format!(".{name}({v})"));
                    }
                }
            }
        }
        None
    }

    fn pattern_args(&self, block: Block) -> Vec<HirPattern> {
        self.body
            .block(block)
            .unwrap_or_default()
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Pattern(p) => self.body.patterns().get(p).copied(),
                _ => None,
            })
            .collect()
    }

    // Specialize one column per constructor, keeping the other columns attached
    // to their row so correlations between tuple and payload fields are preserved.
    fn patterns_cover(&self, ty: TypeId, pats: &[Handle<HirPattern>]) -> bool {
        use HirPattern as P;
        enum Case<'b> {
            Null,
            Present,
            Bool(bool),
            Tuple,
            Variant(&'b str),
            Open,
        }
        let types = &self.resolver.types;
        let rows: Vec<_> = pats
            .iter()
            .filter_map(|&p| self.body.patterns().get(p).map(|&p| vec![p]))
            .collect();
        let mut work = vec![(vec![ty], rows)];
        let mut budget = 65536usize;
        let wild = |p: &P| matches!(p, P::Bind(_) | P::Rest);
        while let Some((mut columns, mut rows)) = work.pop() {
            if rows.is_empty() {
                return false;
            }
            if rows.iter().any(|row| row.iter().all(wild)) {
                continue;
            }
            let Some(head) = columns.pop() else {
                continue;
            };
            let mut expanded = Vec::new();
            while let Some(mut row) = rows.pop() {
                let Some(next) = budget.checked_sub(1) else {
                    return false;
                };
                budget = next;
                if let Some(P::Alternative(b)) = row.last().copied() {
                    row.pop();
                    for p in self.pattern_args(b) {
                        let mut alt = row.clone();
                        alt.push(p);
                        rows.push(alt);
                    }
                } else {
                    expanded.push(row);
                }
            }
            if expanded.iter().all(|r| r.last().is_some_and(wild)) {
                for row in &mut expanded {
                    row.pop();
                }
                work.push((columns, expanded));
                continue;
            }
            let cases = match types.get(head) {
                TypeKind::Option(inner) => {
                    vec![(Case::Null, vec![]), (Case::Present, vec![*inner])]
                }
                TypeKind::Primitive(PrimitiveType::Bool) => {
                    vec![(Case::Bool(false), vec![]), (Case::Bool(true), vec![])]
                }
                TypeKind::Tuple(ts) => vec![(Case::Tuple, ts.clone())],
                TypeKind::Nominal(def)
                    if matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum)
                        && !def
                            .origin
                            .zip(self.universe.scope(self.owner.file))
                            .is_some_and(|(o, s)| o.package != s.package) =>
                {
                    def.members
                        .iter()
                        .map(|(name, t)| (Case::Variant(name), t.iter().copied().collect()))
                        .collect()
                }
                _ => vec![(Case::Open, vec![])],
            };
            for (case, mut fields) in cases {
                let named = if let [t] = fields.as_slice()
                    && let TypeKind::Record(fs) = types.get(*t)
                {
                    Some(fs)
                } else {
                    None
                };
                if let Some(fs) = named {
                    fields = fs.iter().map(|(_, t)| *t).collect();
                }
                let mut specialized = Vec::new();
                for row in &expanded {
                    let Some((&pat, tail)) = row.split_last() else {
                        continue;
                    };
                    let args = match (&case, pat) {
                        (_, p) if wild(&p) => vec![P::Rest; fields.len()],
                        (Case::Null, P::Literal(Literal::Null, _)) => vec![],
                        (Case::Present, P::Literal(Literal::Null, _)) => continue,
                        (Case::Present, p) => vec![p],
                        (Case::Bool(b), P::Literal(Literal::Bool(v), _)) if v == *b => vec![],
                        (Case::Tuple, P::Tuple(b)) => {
                            let Some(pairs) = super::tuple_patterns(self.body, b, fields.len())
                            else {
                                continue;
                            };
                            let mut args = vec![P::Rest; fields.len()];
                            for (index, pat) in pairs {
                                args[index] = *self.body.patterns().get(pat).unwrap_or(&P::Error);
                            }
                            args
                        }
                        (Case::Variant(name), P::Variant(e, b, _)) => {
                            let path = body_path_string(self.body, e);
                            if dot_member_name(self.body, e)
                                .or_else(|| path.as_deref()?.rsplit("::").next())
                                != Some(*name)
                            {
                                continue;
                            }
                            let args = self.pattern_args(b);
                            if let Some(fs) = named {
                                fs.iter()
                                    .map(|(n, _)| {
                                        args.iter()
                                            .find_map(|p| match *p {
                                                P::Named(k, id) if self.body.text(k) == Some(n) => {
                                                    self.body.patterns().get(id).copied()
                                                }
                                                _ => None,
                                            })
                                            .unwrap_or(P::Rest)
                                    })
                                    .collect()
                            } else {
                                args
                            }
                        }
                        _ => continue,
                    };
                    if args.len() == fields.len() {
                        let mut row = tail.to_vec();
                        row.extend(args);
                        specialized.push(row);
                    }
                }
                if specialized.is_empty() {
                    return false;
                }
                let mut next = columns.clone();
                next.extend(fields);
                work.push((next, specialized));
            }
        }
        true
    }

    fn bind_pattern(&mut self, pat_id: Handle<HirPattern>, ty: TypeId, env: &mut LocalEnv) {
        if matches!(
            self.body.patterns().get(pat_id),
            Some(HirPattern::Bind(_) | HirPattern::Tuple(_))
        ) {
            self.bind_match_pattern(pat_id, ty, env);
        }
    }

    fn bind_match_pattern(
        &mut self,
        pat_id: Handle<HirPattern>,
        scr_ty: TypeId,
        env: &mut LocalEnv,
    ) {
        struct PatternBindings<'r, 'a> {
            checker: &'r mut ExprChecker<'a>,
            bindings: BTreeMap<String, TypeId>,
        }
        impl PatternBindings<'_, '_> {
            fn missing_child(&mut self, parent: TypeId) -> TypeId {
                if parent == TypeId::ERROR {
                    TypeId::ERROR
                } else {
                    self.checker.resolver.types.unknown()
                }
            }
        }
        let mut context = PatternBindings {
            checker: self,
            bindings: BTreeMap::new(),
        };
        crate::hir::worklist::run(
            &mut context,
            (pat_id, scr_ty),
            async |mut frame, (pat_id, scr_ty)| {
                let Some(pat) = frame.checker.body.patterns().get(pat_id) else {
                    return;
                };
                match *pat {
                    HirPattern::Bind(sym) => {
                        if let Some(name) = frame.checker.body.text(sym)
                            && name != "_"
                        {
                            frame.bindings.insert(name.to_owned(), scr_ty);
                        }
                    }
                    HirPattern::Tuple(block) => {
                        let types = &frame.checker.resolver.types;
                        let ty = types.secret_inner(scr_ty).unwrap_or(scr_ty);
                        let pairs = match types.get(types.strip_option(ty)) {
                            TypeKind::Tuple(fields) => {
                                super::tuple_patterns(frame.checker.body, block, fields.len())
                            }
                            _ => None,
                        };
                        let elems = pairs.unwrap_or_else(|| {
                            frame
                                .checker
                                .body
                                .block(block)
                                .unwrap_or_default()
                                .iter()
                                .enumerate()
                                .filter_map(|(index, s)| match *s {
                                    HirStmt::Pattern(p) => Some((index, p)),
                                    _ => None,
                                })
                                .collect()
                        });
                        for (i, p) in elems {
                            let field_ty = frame
                                .checker
                                .resolver
                                .types
                                .field(
                                    frame
                                        .checker
                                        .resolver
                                        .types
                                        .secret_inner(scr_ty)
                                        .unwrap_or(scr_ty),
                                    &i.to_string(),
                                )
                                .map(|(_, ft)| {
                                    TaintFirewall::project_field_type(
                                        &mut frame.checker.resolver.types,
                                        scr_ty,
                                        ft,
                                    )
                                    .unwrap_or(ft)
                                })
                                .unwrap_or_else(|| frame.missing_child(scr_ty));
                            frame.child((p, field_ty)).await;
                        }
                    }

                    HirPattern::Literal(Literal::Null, _) if frame.checker.upper_bound(scr_ty) => {
                        let owner = frame.checker.owner;
                        frame.checker.resolver.error_at(
                            owner,
                            pat_id,
                            "E205",
                            "UpperBound cannot be tested for null",
                        );
                    }
                    HirPattern::Alternative(block) => {
                        let outer = std::mem::take(&mut frame.bindings);
                        let mut common: Option<BTreeMap<String, TypeId>> = None;
                        for s in frame.checker.body.block(block).unwrap_or_default() {
                            if let HirStmt::Pattern(p) = *s {
                                frame.child((p, scr_ty)).await;
                                let trial = std::mem::take(&mut frame.bindings);
                                if let Some(first) = &mut common {
                                    let owner = frame.checker.owner;
                                    if first.keys().ne(trial.keys()) {
                                        frame.checker.resolver.error_at(
                                            owner,
                                            p,
                                            "E101",
                                            "or-pattern alternatives must bind identical names",
                                        );
                                        continue;
                                    }
                                    let types = &mut frame.checker.resolver.types;
                                    let mut mismatch = false;
                                    for (ty, other) in first.values_mut().zip(trial.into_values()) {
                                        if types.is_indeterminate(*ty)
                                            || types.is_indeterminate(other)
                                        {
                                            *ty = types
                                                .merge_branch_types(*ty, other)
                                                .unwrap_or(TypeId::ERROR);
                                        } else if *ty != other {
                                            mismatch = true;
                                            *ty = TypeId::ERROR;
                                        }
                                    }
                                    if mismatch {
                                        frame.checker.resolver.error_at(
                                            owner,
                                            p,
                                            "E205",
                                            "or-pattern bindings must have the same types",
                                        );
                                    }
                                } else {
                                    common = Some(trial);
                                }
                            }
                        }
                        frame.bindings = outer;
                        if let Some(common) = common {
                            frame.bindings.extend(common);
                        }
                    }
                    HirPattern::Variant(eid, args_b, _) => {
                        let variant_name = dot_member_name(frame.checker.body, eid)
                            .map(str::to_owned)
                            .or_else(|| {
                                body_path_string(frame.checker.body, eid)
                                    .map(|p| p.rsplit("::").next().unwrap_or(&p).to_owned())
                            });
                        let payload_ty = variant_name
                            .as_deref()
                            .and_then(|v| frame.checker.resolver.types.variant(scr_ty, v))
                            .and_then(|(_, p)| p);
                        for s in frame.checker.body.block(args_b).unwrap_or_default() {
                            if let HirStmt::Pattern(arg_p) = *s {
                                match frame.checker.body.patterns().get(arg_p).copied() {
                                    Some(HirPattern::Named(field_sym, inner_p)) => {
                                        let fname =
                                            frame.checker.body.text(field_sym).unwrap_or_default();
                                        let fty = payload_ty
                                            .and_then(|pt| {
                                                frame.checker.resolver.types.field(pt, fname)
                                            })
                                            .map(|(_, t)| t)
                                            .unwrap_or_else(|| {
                                                frame.missing_child(payload_ty.unwrap_or(scr_ty))
                                            });
                                        frame.child((inner_p, fty)).await;
                                    }
                                    Some(HirPattern::Rest) => {}
                                    Some(_) => {
                                        let fty = payload_ty
                                            .unwrap_or_else(|| frame.missing_child(scr_ty));
                                        frame.child((arg_p, fty)).await;
                                    }
                                    None => {}
                                }
                            }
                        }
                    }
                    _ => {}
                }
            },
        );
        for (name, ty) in context.bindings {
            env.bind(name, ty, false, false, false);
        }
    }

    fn check_property(&mut self, prop: &str, id: ExprId, env: &LocalEnv) -> TypeId {
        let hint = self.property_hint(prop);
        if let Some(expected) = self.assigned_property_type(hint) {
            self.check_expr_assigned(id, env, expected)
        } else {
            self.check_expr(id, env, hint)
        }
    }

    fn assigned_property_type(&self, hint: Option<TypeId>) -> Option<TypeId> {
        hint.filter(|&id| {
            matches!(
                self.resolver.types.as_primitive(id),
                Some(
                    PrimitiveType::NonPercentLength
                        | PrimitiveType::AssetIcon
                        | PrimitiveType::AssetImage
                )
            )
        })
    }

    fn property_hint(&mut self, prop: &str) -> Option<TypeId> {
        if matches!(prop, "radial_fill" | "visible_ratio") {
            Some(self.prim(PrimitiveType::Ratio))
        } else {
            self.resolver.types.property_hint(prop)
        }
    }
}

impl TypeArena {
    pub(super) fn type_from_abi_id(&mut self, abi: u16) -> TypeId {
        use fret_loader::*;
        let is_opt = abi & NULLABLE_TYPE_BIT != 0;
        let base = abi & !NULLABLE_TYPE_BIT;
        let prim = match base {
            TY_ASSET_CUE_ID => PrimitiveType::AssetCue,
            TY_ASSET_FONT_ID => PrimitiveType::AssetFont,
            TY_ASSET_CURSOR_ID => PrimitiveType::AssetCursor,
            TY_ASSET_IMAGE_ID => PrimitiveType::AssetImage,
            TY_ASSET_ICON_ID => PrimitiveType::AssetIcon,
            TY_BOOL_ID => PrimitiveType::Bool,
            TY_INT_ID => PrimitiveType::Int,
            TY_U64_ID => PrimitiveType::U64,
            TY_NUMBER_ID => PrimitiveType::Number,
            TY_RATIO_ID => PrimitiveType::Ratio,
            TY_RATIO_SCALE_ID => PrimitiveType::RatioScale,
            TY_LENGTH_ID => PrimitiveType::Length,
            TY_ANGLE_ID => PrimitiveType::Angle,
            TY_DURATION_ID => PrimitiveType::Duration,
            TY_COLOR_ID => PrimitiveType::Color,
            TY_GRADIENT_ID => PrimitiveType::Gradient,
            TY_STRING_ID => PrimitiveType::String,
            TY_RICH_SPAN_ID => PrimitiveType::RichSpan,
            TY_RICH_TEXT_ID => PrimitiveType::RichText,
            TY_SIZE_SPEC_ID => PrimitiveType::Size,
            TY_TRACK_SIZE_ID => PrimitiveType::TrackSize,
            _ => return self.unknown(),
        };
        let ty = self.primitive(prim);
        if is_opt { self.option(ty) } else { ty }
    }

    fn property_hint(&mut self, prop: &str) -> Option<TypeId> {
        use fret_loader::schema::{BuiltinProp, PropertyDomain};
        let domain = BuiltinProp::from_name(prop).map(BuiltinProp::domain);
        if domain == Some(PropertyDomain::Tracks) || prop == "columns" {
            let track = self.primitive(PrimitiveType::TrackSize);
            return Some(self.list(track));
        }
        if domain == Some(PropertyDomain::Shadows) {
            let fields = BuiltinProp::BoxShadow
                .record_fields()?
                .iter()
                .map(|&(name, abi)| (name.to_owned(), self.type_from_abi_id(abi)))
                .collect();
            let shadow = self.record(fields);
            return Some(self.list(shadow));
        }
        let prim = match domain {
            Some(PropertyDomain::Opacity) => PrimitiveType::Ratio,
            Some(PropertyDomain::NonPercentLength) => PrimitiveType::NonPercentLength,
            Some(PropertyDomain::Paint) => PrimitiveType::Color,
            Some(PropertyDomain::UpperBound) => PrimitiveType::UpperBound,
            Some(PropertyDomain::Toggle) => PrimitiveType::Bool,
            _ if prop == "bg_gradient" => {
                return Some(self.type_from_abi_id(
                    fret_loader::TY_GRADIENT_ID | fret_loader::NULLABLE_TYPE_BIT,
                ));
            }
            _ => {
                return crate::model::expr::property_type(prop).map(|id| self.type_from_abi_id(id));
            }
        };
        Some(self.primitive(prim))
    }
}

fn positional_prop_name(tag: &str) -> &'static str {
    match tag {
        "text" => "text",
        "rich_text" => "rich_text",
        "icon" => "icon",
        "image" => "src",
        "spacer" => "len",
        _ => "",
    }
}

fn secret_sink_type_for(node_name: &str, prop: &str, types: &mut TypeArena) -> Option<TypeId> {
    match (node_name, prop) {
        ("text", "text" | "value" | "content") => Some(types.primitive(PrimitiveType::String)),
        ("rich_text", "rich_text" | "text" | "value" | "content") => {
            Some(types.primitive(PrimitiveType::RichText))
        }
        ("text_input" | "text_area", "value" | "text") => {
            Some(types.primitive(PrimitiveType::String))
        }
        _ => None,
    }
}

fn combine_slot_axes(slot_axes: Axes, call_parent: Axes) -> Axes {
    let resolve_axis = |slot_ax: Axis, parent: Axis| -> Axis {
        match slot_ax {
            Axis::Extrinsic => Axis::Extrinsic,
            Axis::Intrinsic => Axis::Intrinsic,
            Axis::Parent => parent,
        }
    };
    (
        resolve_axis(slot_axes.0, call_parent.0),
        resolve_axis(slot_axes.1, call_parent.1),
    )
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
