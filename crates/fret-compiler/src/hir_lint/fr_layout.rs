//! Fractional flex main-axis and unclipped fractional text overflow analysis.
//!
//! Aligns with `docs/fret-language-spec.md` §2.2–§2.3 and `fret-core`'s `AxisSizing` / `TextOverflow`
//! projection: evaluates conditional `when`/skin rules over `Styles`'s 64-bit truth table, resolves
//! component root defaults/post-spread locks with call-site parameter substitution, propagates
//! `AxisSupply` (`Definite`, `Intrinsic`, `DependsOnParent`) across `%` / cross-axis `Fr` / stretched
//! `.auto` / `slot` hosts, and honors `max_lines`, `overflow_wrap`, `typography_boundary: .reset`,
//! `display: .none`, `@portal`, `display: .contents`, and `spacer()` / `spacer(len: ...)`.

use super::*;
use crate::LintLevel;
use cascade::Bindings;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Axis {
    #[default]
    X,
    Y,
}

impl Axis {
    pub(super) const fn pick<T: Copy>(self, pair: [T; 2]) -> T {
        match self {
            Self::X => pair[0],
            Self::Y => pair[1],
        }
    }

    const fn other(self) -> Self {
        match self {
            Self::X => Self::Y,
            Self::Y => Self::X,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum FlexKind {
    #[default]
    None,
    Row,
    Col,
    Flow,
    GridLanes,
}

impl FlexKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Row => "row",
            Self::Col => "col",
            Self::Flow => "flow",
            Self::GridLanes => "grid_lanes",
            Self::None => "container",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum IntrinsicCause {
    #[default]
    None,
    ImplicitAuto,
    ExplicitIntrinsic,
    InheritedFromParent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RawAxisSupply {
    Definite,
    BoundedFitPositiveMin,
    Intrinsic,
    DependsOnParent,
    Auto,
}

#[derive(Clone, Copy, Default)]
pub(super) struct FrContext {
    pub(super) hidden: bool,
    pub(super) has_parent: bool,
    pub(super) layout_parent_node: Option<NodeId>,
    pub(super) flex_kind: FlexKind,
    pub(super) flex_main_masks: [u64; 2],
    pub(super) nowrap_mask: u64,
    pub(super) stretch_masks: [u64; 2],
    pub(super) intrinsic_masks: [u64; 2],
    pub(super) flex_intrinsic_masks: [u64; 2],
    pub(super) intrinsic_causes: [IntrinsicCause; 2],
    pub(super) size_exprs: [Option<ExprId>; 2],
    pub(super) size_expr_parent_intrinsic: [bool; 2],
    pub(super) unclipped_fr_w: bool,
    pub(super) overflow_wrap_anywhere: bool,
    pub(super) context_scope: Option<usize>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ContextVal {
    Bool(bool),
    Dot(String),
    Null,
    Dynamic,
}

pub(super) type ContextEnv = BTreeMap<OwnerId, ContextVal>;

#[derive(Clone, Default)]
pub(super) struct EvalEnvs<'a> {
    pub(super) params: BTreeMap<OwnerId, ParamEnv<'a>>,
    pub(super) contexts: ContextEnv,
}

#[derive(Clone)]
pub(super) struct CallSiteFr<'a> {
    pub(super) env: ParamEnv<'a>,
    pub(super) contexts: ContextEnv,
    pub(super) styles: Styles<'a>,
    pub(super) spread_axis: [bool; 2],
    pub(super) parent_fr: FrContext,
    pub(super) caller_node: Option<NodeId>,
    pub(super) caller_same_body: bool,
}

#[derive(Clone)]
pub(super) enum BoundValue<'a> {
    Bool(bool),
    Dot(String),
    Null,
    Expr {
        owner: OwnerId,
        b: &'a BodyHir,
        e: ExprId,
        negated: bool,
    },
}

pub(super) type ParamEnv<'a> = BTreeMap<String, BoundValue<'a>>;

pub(super) struct ResolvedRoot<'a> {
    pub(super) tag: String,
    pub(super) styles: Styles<'a>,
    pub(super) env: EvalEnvs<'a>,
    pub(super) root_owner: OwnerId,
    pub(super) root_b: &'a BodyHir,
    pub(super) root_node: &'a HirNode,
    pub(super) spread_axis: [bool; 2],
}

#[derive(Clone, Copy)]
pub(super) struct NodeFrSummary {
    pub(super) hidden: bool,
    pub(super) is_contents: bool,
    pub(super) is_portal: bool,
    pub(super) flex_kind: FlexKind,
    pub(super) flex_main_masks: [u64; 2],
    pub(super) nowrap_mask: u64,
    pub(super) stretch_masks: [u64; 2],
    pub(super) intrinsic_masks: [u64; 2],
    pub(super) flex_intrinsic_masks: [u64; 2],
    pub(super) intrinsic_causes: [IntrinsicCause; 2],
    pub(super) size_exprs: [Option<ExprId>; 2],
    pub(super) size_expr_parent_intrinsic: [bool; 2],
    pub(super) clipped_x_mask: u64,
    pub(super) overflow_wrap_anywhere_mask: u64,
}

pub(super) fn lint_severity_rank(level: Option<LintLevel>) -> u8 {
    match level {
        None | Some(LintLevel::Allow) => 0,
        Some(LintLevel::Warn) => 1,
        Some(LintLevel::Deny) => 2,
        Some(LintLevel::Forbid) => 3,
    }
}

/// Returns disjoint `(effective_mask, Value)` winning entries in cascade order plus `unset_mask`.
pub(super) fn effective_prop_states<'a>(
    styles: &Styles<'a>,
    mut matches: impl FnMut(&Prop<'a>) -> bool,
) -> (Vec<(u64, Value<'a>)>, u64) {
    let mut remaining = u64::MAX;
    let mut out = Vec::new();
    for p in styles.props.iter().rev() {
        if remaining == 0 {
            break;
        }
        if !matches(p) {
            continue;
        }
        let eff = p.mask & remaining;
        if eff != 0 {
            out.push((eff, p.val));
            remaining &= !p.mask;
        }
    }
    (out, remaining)
}

/// Exact SAT check for whether `p_mask` (in `p_styles`) and `c_mask` (in `c_styles`)
/// can be simultaneously active over all shared guard axes (`<= 6` axes -> `<= 64` states).
pub(super) fn masks_jointly_satisfiable(
    p_styles: &Styles<'_>,
    p_mask: u64,
    c_styles: &Styles<'_>,
    c_mask: u64,
) -> bool {
    if p_mask == 0 || c_mask == 0 {
        return false;
    }
    if p_mask == u64::MAX || c_mask == u64::MAX || p_styles.uncertain || c_styles.uncertain {
        return true;
    }
    let mut shared = Vec::new();
    for (k, &pm) in &p_styles.axes {
        if let Some(&cm) = c_styles.axes.get(k) {
            shared.push((pm, cm));
        }
    }
    if shared.is_empty() {
        return true;
    }
    if shared.len() > 6 {
        return true;
    }
    let project = |mask: u64, axis_masks: &[u64]| -> u64 {
        let mut reachable = 0u64;
        for state in 0..64u32 {
            if (mask >> state) & 1 == 0 {
                continue;
            }
            let mut key = 0u32;
            for (idx, &am) in axis_masks.iter().enumerate() {
                if (am >> state) & 1 != 0 {
                    key |= 1u32 << idx;
                }
            }
            reachable |= 1u64 << key;
        }
        reachable
    };
    let p_axes: Vec<u64> = shared.iter().map(|&(pm, _)| pm).collect();
    let c_axes: Vec<u64> = shared.iter().map(|&(_, cm)| cm).collect();
    (project(p_mask, &p_axes) & project(c_mask, &c_axes)) != 0
}

/// Projects a parent truth-table mask into the child's `Styles` truth table.
/// Returns `c_mask` covering every child state compatible with at least one state in `p_mask`.
fn project_parent_mask_to_child(
    p_styles: Option<&Styles<'_>>,
    p_mask: u64,
    c_styles: &Styles<'_>,
) -> u64 {
    if p_mask == 0 {
        return 0;
    }
    if p_mask == u64::MAX {
        return u64::MAX;
    }
    let Some(ps) = p_styles else {
        return u64::MAX;
    };
    if ps.uncertain || c_styles.uncertain {
        return u64::MAX;
    }
    let mut shared = Vec::new();
    for (k, &pm) in &ps.axes {
        if let Some(&cm) = c_styles.axes.get(k) {
            shared.push((pm, cm));
        }
    }
    if shared.is_empty() || shared.len() > 6 {
        return u64::MAX;
    }
    let mut p_reach = 0u64;
    for state in 0..64u32 {
        if (p_mask >> state) & 1 == 0 {
            continue;
        }
        let mut key = 0u32;
        for (idx, &(pm, _)) in shared.iter().enumerate() {
            if (pm >> state) & 1 != 0 {
                key |= 1u32 << idx;
            }
        }
        p_reach |= 1u64 << key;
    }
    let mut out = 0u64;
    for state in 0..64u32 {
        let mut key = 0u32;
        for (idx, &(_, cm)) in shared.iter().enumerate() {
            if (cm >> state) & 1 != 0 {
                key |= 1u32 << idx;
            }
        }
        if (p_reach >> key) & 1 != 0 {
            out |= 1u64 << state;
        }
    }
    out
}

pub(super) fn channel_stmt(
    b: &BodyHir,
    block: Block,
) -> Option<(String, Option<String>, Option<ExprId>)> {
    let mut name = None;
    let mut local = None;
    let mut value = None;
    for &stmt in b.block(block)? {
        match stmt {
            HirStmt::Binder(k) if name.is_none() => name = Some(b.text(k)?.to_owned()),
            HirStmt::Binder(k) => local = Some(b.text(k)?.to_owned()),
            HirStmt::Expr(e) if name.is_none() => name = sema::body_path_string(b, e),
            HirStmt::Expr(e) => value = Some(e),
            _ => {}
        }
    }
    Some((name?, local, value))
}

fn consumed_context_name(b: &BodyHir, local_name: &str) -> Option<String> {
    b.stmts().iter().find_map(|&s| {
        let HirStmt::Control(Control::Consume(_), block) = s else {
            return None;
        };
        let (chan, alias, _) = channel_stmt(b, block)?;
        let bound_as = alias.as_deref().unwrap_or(&chan);
        (bound_as == local_name).then_some(chan)
    })
}

pub(super) fn bound_to_context_val(v: Option<BoundValue<'_>>) -> ContextVal {
    match v {
        Some(BoundValue::Bool(b)) => ContextVal::Bool(b),
        Some(BoundValue::Dot(d)) => ContextVal::Dot(d),
        Some(BoundValue::Null) => ContextVal::Null,
        _ => ContextVal::Dynamic,
    }
}

pub(super) fn collect_block_provides(
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
    b: &BodyHir,
    block: Block,
    env: &ParamEnv<'_>,
    ctx_env: &ContextEnv,
    out: &mut ContextEnv,
) {
    let mut work: Vec<_> = b
        .block(block)
        .unwrap_or_default()
        .iter()
        .rev()
        .copied()
        .collect();
    while let Some(stmt) = work.pop() {
        match stmt {
            HirStmt::Control(Control::Scope, inner) => {
                work.extend(b.block(inner).unwrap_or_default().iter().rev().copied());
            }
            HirStmt::Control(Control::Provide(_), pb) => {
                if let Some((name, _, val_expr)) = channel_stmt(b, pb)
                    && let Some(sym) = u.resolve(owner.file, &name)
                    && sym.kind == ItemKind::Context
                {
                    let val =
                        val_expr.and_then(|e| eval_bound_expr(u, owner, b, e, env, ctx_env, 0));
                    out.insert(sym.owner, bound_to_context_val(val));
                }
            }
            _ => {}
        }
    }
}

pub(super) fn eval_bound_expr<'a>(
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
    b: &'a BodyHir,
    e: ExprId,
    env: &ParamEnv<'a>,
    ctx_env: &ContextEnv,
    depth: u8,
) -> Option<BoundValue<'a>> {
    if depth >= 8 {
        return None;
    }
    let e = sema::unwrap_group(b, e);
    match *b.exprs().get(e)? {
        HirExpr::Literal(Literal::Bool(v)) => Some(BoundValue::Bool(v)),
        HirExpr::Literal(Literal::Null) => Some(BoundValue::Null),
        HirExpr::DotMember { name, .. } => Some(BoundValue::Dot(b.text(name)?.to_owned())),
        HirExpr::Ident(k) => {
            let name = b.text(k)?;
            if let Some(bound) = env.get(name) {
                return Some(bound.clone());
            }
            if let Some(val) = local_value(b, name)
                && let Some(resolved) = eval_bound_expr(u, owner, b, val, env, ctx_env, depth + 1)
            {
                return Some(resolved);
            }
            if let Some(chan) = consumed_context_name(b, name)
                && let Some(sym) = u.resolve(owner.file, &chan)
                && sym.kind == ItemKind::Context
            {
                if let Some(provided) = ctx_env.get(&sym.owner) {
                    return match provided {
                        ContextVal::Bool(v) => Some(BoundValue::Bool(*v)),
                        ContextVal::Dot(d) => Some(BoundValue::Dot(d.clone())),
                        ContextVal::Null => Some(BoundValue::Null),
                        ContextVal::Dynamic => Some(BoundValue::Expr {
                            owner,
                            b,
                            e,
                            negated: false,
                        }),
                    };
                }
                if let Some((_, _, ctx_b)) = u.body(sym.owner)
                    && let Some(def_e) = result(ctx_b, ctx_b.root().fields)
                    && let Some(resolved) = eval_bound_expr(
                        u,
                        sym.owner,
                        ctx_b,
                        def_e,
                        &ParamEnv::new(),
                        ctx_env,
                        depth + 1,
                    )
                {
                    match resolved {
                        BoundValue::Bool(v) => return Some(BoundValue::Bool(v)),
                        BoundValue::Dot(d) => return Some(BoundValue::Dot(d)),
                        BoundValue::Null => return Some(BoundValue::Null),
                        BoundValue::Expr { .. } => {}
                    }
                }
            }
            Some(BoundValue::Expr {
                owner,
                b,
                e,
                negated: false,
            })
        }
        HirExpr::Unary {
            op: UnaryOp::Not,
            expr,
        } => match eval_bound_expr(u, owner, b, expr, env, ctx_env, depth + 1)? {
            BoundValue::Bool(v) => Some(BoundValue::Bool(!v)),
            BoundValue::Expr {
                owner,
                b,
                e,
                negated,
            } => Some(BoundValue::Expr {
                owner,
                b,
                e,
                negated: !negated,
            }),
            BoundValue::Dot(_) | BoundValue::Null => None,
        },
        HirExpr::Binary {
            op: BinaryOp::Coalesce,
            lhs,
            rhs,
        } => match eval_bound_expr(u, owner, b, lhs, env, ctx_env, depth + 1) {
            Some(BoundValue::Null) => eval_bound_expr(u, owner, b, rhs, env, ctx_env, depth + 1),
            Some(v @ (BoundValue::Bool(_) | BoundValue::Dot(_))) => Some(v),
            _ => Some(BoundValue::Expr {
                owner,
                b,
                e,
                negated: false,
            }),
        },
        HirExpr::Binary {
            op: BinaryOp::And,
            lhs,
            rhs,
        } => {
            let l = eval_bound_expr(u, owner, b, lhs, env, ctx_env, depth + 1);
            let r = eval_bound_expr(u, owner, b, rhs, env, ctx_env, depth + 1);
            match (l, r) {
                (Some(BoundValue::Bool(false)), _) | (_, Some(BoundValue::Bool(false))) => {
                    Some(BoundValue::Bool(false))
                }
                (Some(BoundValue::Bool(true)), other) | (other, Some(BoundValue::Bool(true))) => {
                    other
                }
                _ => Some(BoundValue::Expr {
                    owner,
                    b,
                    e,
                    negated: false,
                }),
            }
        }
        HirExpr::Binary {
            op: BinaryOp::Or,
            lhs,
            rhs,
        } => {
            let l = eval_bound_expr(u, owner, b, lhs, env, ctx_env, depth + 1);
            let r = eval_bound_expr(u, owner, b, rhs, env, ctx_env, depth + 1);
            match (l, r) {
                (Some(BoundValue::Bool(true)), _) | (_, Some(BoundValue::Bool(true))) => {
                    Some(BoundValue::Bool(true))
                }
                (Some(BoundValue::Bool(false)), other) | (other, Some(BoundValue::Bool(false))) => {
                    other
                }
                _ => Some(BoundValue::Expr {
                    owner,
                    b,
                    e,
                    negated: false,
                }),
            }
        }
        HirExpr::Binary {
            op: op @ (BinaryOp::Equal | BinaryOp::NotEqual),
            lhs,
            rhs,
        } => {
            let l = eval_bound_expr(u, owner, b, lhs, env, ctx_env, depth + 1);
            let r = eval_bound_expr(u, owner, b, rhs, env, ctx_env, depth + 1);
            match (l, r) {
                (Some(BoundValue::Bool(a)), Some(BoundValue::Bool(z))) => {
                    Some(BoundValue::Bool((a == z) == (op == BinaryOp::Equal)))
                }
                (Some(BoundValue::Dot(a)), Some(BoundValue::Dot(z))) => {
                    Some(BoundValue::Bool((a == z) == (op == BinaryOp::Equal)))
                }
                (Some(BoundValue::Null), Some(BoundValue::Null)) => {
                    Some(BoundValue::Bool(op == BinaryOp::Equal))
                }
                (Some(BoundValue::Null), Some(BoundValue::Bool(_) | BoundValue::Dot(_)))
                | (Some(BoundValue::Bool(_) | BoundValue::Dot(_)), Some(BoundValue::Null)) => {
                    Some(BoundValue::Bool(op == BinaryOp::NotEqual))
                }
                _ => Some(BoundValue::Expr {
                    owner,
                    b,
                    e,
                    negated: false,
                }),
            }
        }
        _ => Some(BoundValue::Expr {
            owner,
            b,
            e,
            negated: false,
        }),
    }
}

fn param_env_to_bindings(env: &ParamEnv<'_>) -> Bindings {
    let mut out = Bindings::new();
    for (k, v) in env {
        match v {
            BoundValue::Bool(b) => {
                out.insert(k.clone(), b.to_string());
            }
            BoundValue::Dot(d) => {
                out.insert(k.clone(), format!(".{d}"));
            }
            BoundValue::Null => {
                out.insert(k.clone(), "null".to_owned());
            }
            BoundValue::Expr { b, e, negated, .. } => {
                if !*negated && let Some(path) = sema::body_path_string(b, *e) {
                    out.insert(k.clone(), path);
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_call_param_env<'a>(
    u: &sema::SemaUniverse<'_>,
    caller_owner: OwnerId,
    caller_b: &'a BodyHir,
    caller_node: &HirNode,
    caller_env: &ParamEnv<'a>,
    ctx_env: &ContextEnv,
    callee_owner: OwnerId,
    callee_b: &'a BodyHir,
    contract: Option<&sema::ComponentContract>,
) -> ParamEnv<'a> {
    let mut next = ParamEnv::new();
    // 1. Bind explicit call-site named arguments matching callee parameters.
    if let Some(actuals) =
        sema::component::node_actuals_block(caller_b, caller_node).and_then(|a| caller_b.block(a))
    {
        for &stmt in actuals {
            if let HirStmt::Attr(h) = stmt
                && let Some(&HirAttr::Property(Some(k), e)) = caller_b.attrs().get(h)
                && let Some(name) = caller_b.text(k)
                && contract.is_none_or(|c| c.parameters.contains_key(name))
                && let Some(bound) =
                    eval_bound_expr(u, caller_owner, caller_b, e, caller_env, ctx_env, 0)
            {
                next.insert(name.to_owned(), bound);
            }
        }
    }
    // 2. Fill omitted callee parameters from their declared defaults.
    for p in callee_b.params().values() {
        if let Some(name) = callee_b.text(p.name)
            && !next.contains_key(name)
            && let Some(def) = p.default
            && let Some(bound) = eval_bound_expr(u, callee_owner, callee_b, def, &next, ctx_env, 0)
        {
            next.insert(name.to_owned(), bound);
        }
    }
    next
}

pub(super) fn node_spread_axes(
    b: &BodyHir,
    n: &HirNode,
    styles: &Styles<'_>,
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
) -> [bool; 2] {
    let spread_idx = spread_layout_attr_index(b, n, u, owner);
    [Axis::X, Axis::Y].map(|axis| {
        let key = match axis {
            Axis::X => "w",
            Axis::Y => "h",
        };
        spread_idx.is_some_and(|sp| {
            !has_post_spread_lock(styles, owner, sp, |p| {
                p.key == key || p.key == "size" && p.val.dot() != Some("Icon")
            })
        })
    })
}

/// Resolves a node's effective root styles across component calls (including defaults,
/// `...root` spread ordering, post-spread locks, and call-site parameter substitution).
pub(super) fn resolve_effective_root<'a>(
    u: &sema::SemaUniverse<'a>,
    owner: OwnerId,
    b: &'a BodyHir,
    n: &'a HirNode,
    initial_env: &ParamEnv<'a>,
    contexts: &ContextEnv,
) -> ResolvedRoot<'a> {
    resolve_effective_root_with_call(u, owner, b, n, initial_env, contexts, None)
}

/// Like `resolve_effective_root`, but when analyzing inside a component body for a known
/// `call_site`, splices `call_site.styles` into any node that forwards `...root` and intersects
/// `spread_axis` with `call_site.spread_axis`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_effective_root_with_call<'a>(
    u: &sema::SemaUniverse<'a>,
    mut owner: OwnerId,
    mut b: &'a BodyHir,
    mut n: &'a HirNode,
    initial_env: &ParamEnv<'a>,
    contexts: &ContextEnv,
    call_site: Option<&CallSiteFr<'a>>,
) -> ResolvedRoot<'a> {
    let mut tag = sema::nominal_name(b, n.tag).unwrap_or_default();
    let mut styles = Styles::collect_with_env(
        u,
        owner,
        b,
        n.children,
        sema::component::node_prop_expr(b, n, "skin"),
        &param_env_to_bindings(initial_env),
    );
    let mut spread_axis = node_spread_axes(b, n, &styles, u, owner);
    if let Some(cs) = call_site
        && let Some(spread_idx) = spread_layout_attr_index(b, n, u, owner)
    {
        let i = styles
            .props
            .iter()
            .position(|p| p.val.owner == owner && p.id.index() > spread_idx)
            .unwrap_or(styles.props.len());
        styles.splice_props(i, cs.styles.clone());
        spread_axis = [
            spread_axis[0] && cs.spread_axis[0],
            spread_axis[1] && cs.spread_axis[1],
        ];
    }
    let mut env_by_owner = BTreeMap::new();
    if !initial_env.is_empty() {
        env_by_owner.insert(owner, initial_env.clone());
    }
    let mut cur_env = initial_env.clone();
    let mut cur_contexts = contexts.clone();
    for _ in 0..12 {
        let Some(sym) = u.resolve(owner.file, &tag) else {
            break;
        };
        if sym.kind != ItemKind::Component {
            break;
        }
        let callee_owner = sym.owner;
        let Some((_, _, callee_b)) = u.body(callee_owner) else {
            break;
        };
        let Some(callee_root) = root_node(callee_b) else {
            break;
        };
        let contract = u.component_contract(callee_owner);
        let next_env = collect_call_param_env(
            u,
            owner,
            b,
            n,
            &cur_env,
            &cur_contexts,
            callee_owner,
            callee_b,
            contract,
        );
        let bindings = param_env_to_bindings(&next_env);
        let mut inner = Styles::collect_with_env(
            u,
            callee_owner,
            callee_b,
            callee_root.children,
            sema::component::node_prop_expr(callee_b, callee_root, "skin"),
            &bindings,
        );
        let inner_spread_axis = node_spread_axes(callee_b, callee_root, &inner, u, callee_owner);
        if let Some(spread_idx) = spread_layout_attr_index(callee_b, callee_root, u, callee_owner) {
            let i = inner
                .props
                .iter()
                .position(|p| p.val.owner == callee_owner && p.id.index() > spread_idx)
                .unwrap_or(inner.props.len());
            inner.splice_props(i, styles);
        }
        spread_axis = [
            spread_axis[0] && inner_spread_axis[0],
            spread_axis[1] && inner_spread_axis[1],
        ];
        styles = inner;
        owner = callee_owner;
        b = callee_b;
        n = callee_root;
        tag = sema::nominal_name(b, n.tag).unwrap_or_default();
        cur_env = next_env;
        collect_block_provides(
            u,
            owner,
            b,
            b.root().fields,
            &cur_env,
            &cur_contexts.clone(),
            &mut cur_contexts,
        );
        if !cur_env.is_empty() {
            env_by_owner.insert(owner, cur_env.clone());
        }
    }
    ResolvedRoot {
        tag,
        styles,
        env: EvalEnvs {
            params: env_by_owner,
            contexts: cur_contexts,
        },
        root_owner: owner,
        root_b: b,
        root_node: n,
        spread_axis,
    }
}

/// Builds a `CallSiteFr` for stepping into a component call `callee_owner` from `(owner, b, node)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_call_site_fr<'a>(
    u: &sema::SemaUniverse<'a>,
    owner: OwnerId,
    b: &'a BodyHir,
    node: &'a HirNode,
    caller_env: &ParamEnv<'a>,
    caller_contexts: &ContextEnv,
    outer_call_site: Option<&CallSiteFr<'a>>,
    callee_owner: OwnerId,
    parent_fr: FrContext,
    caller_node: Option<NodeId>,
    caller_same_body: bool,
) -> Option<CallSiteFr<'a>> {
    let (_, _, callee_b) = u.body(callee_owner)?;
    let contract = u.component_contract(callee_owner);
    let env = collect_call_param_env(
        u,
        owner,
        b,
        node,
        caller_env,
        caller_contexts,
        callee_owner,
        callee_b,
        contract,
    );
    let mut styles = Styles::collect_with_env(
        u,
        owner,
        b,
        node.children,
        sema::component::node_prop_expr(b, node, "skin"),
        &param_env_to_bindings(caller_env),
    );
    let mut spread_axis = node_spread_axes(b, node, &styles, u, owner);
    if let Some(cs) = outer_call_site
        && let Some(spread_idx) = spread_layout_attr_index(b, node, u, owner)
    {
        let i = styles
            .props
            .iter()
            .position(|p| p.val.owner == owner && p.id.index() > spread_idx)
            .unwrap_or(styles.props.len());
        styles.splice_props(i, cs.styles.clone());
        spread_axis = [
            spread_axis[0] && cs.spread_axis[0],
            spread_axis[1] && cs.spread_axis[1],
        ];
    }
    Some(CallSiteFr {
        env,
        contexts: caller_contexts.clone(),
        styles,
        spread_axis,
        parent_fr,
        caller_node,
        caller_same_body,
    })
}

/// Evaluates `Value` branches respecting bound boolean parameters and contexts in `envs`.
pub(super) fn value_variants_in_env<'a>(
    u: &sema::SemaUniverse<'_>,
    v: Value<'a>,
    envs: &EvalEnvs<'a>,
) -> Vec<Value<'a>> {
    let empty = ParamEnv::new();
    let env = envs.params.get(&v.owner).unwrap_or(&empty);
    let mut out = Vec::new();
    let mut stack = vec![v.e];
    let mut guard = 0usize;
    while let Some(id) = stack.pop() {
        guard += 1;
        if guard > 64 {
            out.push(Value { e: id, ..v });
            continue;
        }
        let id = sema::unwrap_group(v.b, id);
        match v.b.exprs().get(id) {
            Some(&HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            }) => match eval_bound_expr(u, v.owner, v.b, cond, env, &envs.contexts, 0) {
                Some(BoundValue::Bool(true)) => stack.push(then_expr),
                Some(BoundValue::Bool(false)) => stack.push(else_expr),
                _ => stack.extend([else_expr, then_expr]),
            },
            Some(&HirExpr::Match { arms, .. }) => stack.extend(
                v.b.block(arms)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|s| match *s {
                        HirStmt::ValueArm(a) => result(v.b, a),
                        _ => None,
                    }),
            ),
            Some(&HirExpr::Binary {
                op: BinaryOp::Coalesce,
                lhs,
                rhs,
            }) => match eval_bound_expr(u, v.owner, v.b, lhs, env, &envs.contexts, 0) {
                Some(BoundValue::Null) => stack.push(rhs),
                Some(BoundValue::Bool(_) | BoundValue::Dot(_)) => stack.push(lhs),
                _ => stack.extend([rhs, lhs]),
            },
            Some(&HirExpr::Block(a)) => stack.extend(result(v.b, a)),
            _ => out.push(Value { e: id, ..v }),
        }
    }
    out
}

pub(super) fn spread_layout_attr_index(
    b: &BodyHir,
    n: &HirNode,
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
) -> Option<usize> {
    sema::component::node_actuals_block(b, n)
        .and_then(|a| b.block(a))
        .and_then(|args| {
            args.iter().find_map(|s| {
                let HirStmt::Attr(h) = *s else { return None };
                let carries_layout = match b.attrs().get(h) {
                    Some(HirAttr::Spread(SpreadCaps::Whole)) => {
                        u.component_contract(owner).is_none_or(|c| {
                            c.root_capability_mask
                                .is_none_or(|m| m & fret_loader::schema::CAP_PLACEMENT != 0)
                        })
                    }
                    Some(HirAttr::Spread(SpreadCaps::Explicit(slice))) => slice
                        .get(b.caps().values())
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|cap| b.text(cap.name).and_then(sema::cap_bit))
                        .any(|mask| mask & fret_loader::schema::CAP_PLACEMENT != 0),
                    _ => false,
                };
                carries_layout.then_some(h.index())
            })
        })
}

fn has_post_spread_lock(
    styles: &Styles<'_>,
    owner: OwnerId,
    spread_idx: usize,
    mut matches: impl FnMut(&Prop<'_>) -> bool,
) -> bool {
    let mut locked = 0u64;
    for p in &styles.props {
        if p.val.owner == owner && p.id.index() > spread_idx && matches(p) {
            locked |= p.mask;
        }
    }
    locked == u64::MAX
}

pub(super) fn is_flex_fit(v: Value<'_>) -> bool {
    matches!(
        v.b.exprs().get(sema::unwrap_group(v.b, v.e)),
        Some(HirExpr::Call { callee, .. })
            if sema::body_path_string(v.b, *callee).as_deref() == Some("flex_fit")
    )
}

pub(super) fn is_fr_call(v: Value<'_>) -> bool {
    matches!(
        v.b.exprs().get(sema::unwrap_group(v.b, v.e)),
        Some(HirExpr::Call { callee, .. })
            if sema::body_path_string(v.b, *callee).as_deref() == Some("fr")
    )
}

fn is_pct_call(v: Value<'_>) -> bool {
    matches!(
        v.b.exprs().get(sema::unwrap_group(v.b, v.e)),
        Some(HirExpr::Call { callee, .. })
            if sema::body_path_string(v.b, *callee).as_deref() == Some("pct")
    )
}

/// P2-2: Only known-zero literals, const-folded zero lengths/numbers, zero tokens,
/// or non-empty `max`/`min` of known zeros return `true`. Unknown function calls
/// (including zero-arg `minimum()`) return `false`.
pub(super) fn is_zero_length(
    v: Value<'_>,
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> bool {
    crate::hir::worklist::run(resolver, v, async |mut frame, v| {
        let e = sema::unwrap_group(v.b, v.e);
        if v.number().is_some_and(|(n, _)| n == 0.) {
            return true;
        }
        if let Some(folded) = frame.eval_const_expr(v.owner, v.b, e, &BTreeMap::new(), None) {
            match folded {
                V::Length { value_bits, .. } => return f32::from_bits(value_bits) == 0.0,
                V::Int(0) => return true,
                V::FloatBits(bits) => return f64::from_bits(bits) == 0.0,
                _ => return false,
            }
        }
        if let Some(&HirExpr::TokenRef(keys, n)) = v.b.exprs().get(e)
            && let Some(vals) = resolve_token_values(v.b, v.owner, keys, n, lut, &frame)
        {
            return !vals.is_empty()
                && vals.iter().all(|tv| {
                    matches!(
                        tv,
                        V::Length { value_bits, .. } if f32::from_bits(*value_bits) == 0.0
                    )
                });
        }
        if let Some(&HirExpr::Call { callee, args }) = v.b.exprs().get(e)
            && let Some(name) = sema::body_path_string(v.b, callee)
        {
            let items: Vec<ExprId> = args
                .get(v.b.args())
                .unwrap_or_default()
                .iter()
                .filter_map(arg_value)
                .collect();
            if items.is_empty() {
                return false;
            }
            let all = match name.as_str() {
                "max" => true,
                "min" => false,
                _ => return false,
            };
            for sub in items {
                if frame.child(Value { e: sub, ..v }).await != all {
                    return !all;
                }
            }
            return all;
        }
        false
    })
}

fn resolve_token_values<'a>(
    b: &BodyHir,
    owner: OwnerId,
    keys: Slice<Symbol>,
    n: u16,
    lut: &'a ThemeSkinLut<u32>,
    resolver: &HirResolver<'_>,
) -> Option<Vec<&'a V>> {
    let segs = keys.get(b.names())?;
    let schema_name = segs
        .iter()
        .take(n as usize + 1)
        .filter_map(|k| b.text(*k))
        .collect::<Vec<_>>()
        .join("::");
    let sym = resolver.universe.resolve(owner.file, &schema_name)?;
    let key = segs
        .iter()
        .skip(n as usize + 1)
        .filter_map(|k| b.text(*k))
        .collect::<Vec<_>>()
        .join(".");
    let mut found = Vec::new();
    for ((_, tok_owner), values) in &lut.tokens {
        if *tok_owner != sym.owner {
            continue;
        }
        for (k, val) in values {
            if k.trim_start_matches('.') == key {
                found.push(val);
            }
        }
    }
    (!found.is_empty()).then_some(found)
}

/// P2-1 & P1-5: Recognizes definite non-percentage lengths including literals, const-folded
/// expressions, `.split_lead`, and non-percentage `$Token` references.
pub(super) fn is_definite_non_percent(
    v: Value<'_>,
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> bool {
    let e = sema::unwrap_group(v.b, v.e);
    if v.dot() == Some("split_lead") {
        return true;
    }
    if v.number()
        .is_some_and(|(_, u)| matches!(u, "dp" | "px" | "rem" | "vw" | "vh" | "vmin" | "vmax"))
    {
        return true;
    }
    if let Some([lo, mid, hi]) = v.clamp() {
        let Some(mid) = mid else { return false };
        let mid_raw = classify_single_axis_value(mid, lut, resolver);
        return mid_raw == RawAxisSupply::Definite
            && !lo.is_some_and(|v| expr_contains_percent(v.b, v.e))
            && !expr_contains_percent(mid.b, mid.e)
            && !hi.is_some_and(|v| expr_contains_percent(v.b, v.e));
    }
    if let Some(folded) = resolver.eval_const_expr(v.owner, v.b, e, &BTreeMap::new(), None) {
        return matches!(
            folded,
            V::Length {
                unit_tag: fret_loader::LEN_TAG_PX
                    | fret_loader::LEN_TAG_DP
                    | fret_loader::LEN_TAG_REM
                    | fret_loader::LEN_TAG_VW
                    | fret_loader::LEN_TAG_VH
                    | fret_loader::LEN_TAG_VMIN
                    | fret_loader::LEN_TAG_VMAX,
                ..
            }
        );
    }
    if let Some(&HirExpr::TokenRef(keys, n)) = v.b.exprs().get(e)
        && let Some(vals) = resolve_token_values(v.b, v.owner, keys, n, lut, resolver)
    {
        return vals.iter().all(|tv| {
            matches!(
                tv,
                V::Length {
                    unit_tag: fret_loader::LEN_TAG_PX
                        | fret_loader::LEN_TAG_DP
                        | fret_loader::LEN_TAG_REM
                        | fret_loader::LEN_TAG_VW
                        | fret_loader::LEN_TAG_VH
                        | fret_loader::LEN_TAG_VMIN
                        | fret_loader::LEN_TAG_VMAX,
                    ..
                }
            )
        });
    }
    false
}

fn expr_contains_percent(b: &BodyHir, root: ExprId) -> bool {
    descendants(b, root).into_iter().any(|id| {
        let id = sema::unwrap_group(b, id);
        numeric(b, id).is_some_and(|(_, u)| u == "%")
            || matches!(
                b.exprs().get(id),
                Some(HirExpr::Call { callee, .. })
                    if sema::body_path_string(b, *callee).as_deref() == Some("pct")
            )
    })
}

pub(super) fn is_fr_variant(
    v: Value<'_>,
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> bool {
    fr_variant(v, |lo| is_zero_length(lo, lut, resolver))
}

fn is_any_fr_variant(v: Value<'_>) -> bool {
    fr_variant(v, |_| true)
}

fn fr_variant(mut v: Value<'_>, mut accept_min: impl FnMut(Value<'_>) -> bool) -> bool {
    loop {
        if v.dot() == Some("fill") || v.number().is_some_and(|(_, u)| u == "fr") || is_fr_call(v) {
            return true;
        }
        let Some([lo, Some(mid), _]) = v.clamp() else {
            return false;
        };
        if !lo.is_none_or(&mut accept_min) {
            return false;
        }
        v = mid;
    }
}

/// P1-5: Classifies a single resolved variant of an axis sizing expression into
/// `Definite`, `Intrinsic`, `DependsOnParent`, or `Auto`.
fn classify_single_axis_value(
    v: Value<'_>,
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> RawAxisSupply {
    if v.dot() == Some("auto") {
        return RawAxisSupply::Auto;
    }
    if v.dot() == Some("fit") || is_flex_fit(v) {
        return RawAxisSupply::Intrinsic;
    }
    if let Some([lo, mid, hi]) = v.clamp() {
        if mid.is_none_or(|m| m.dot() == Some("fit")) {
            return if lo.is_none_or(|l| is_zero_length(l, lut, resolver)) {
                RawAxisSupply::Intrinsic
            } else {
                RawAxisSupply::BoundedFitPositiveMin
            };
        }
        let Some(mid) = mid else {
            return RawAxisSupply::Intrinsic;
        };
        if is_any_fr_variant(mid)
            || lo.is_some_and(|v| expr_contains_percent(v.b, v.e))
            || expr_contains_percent(mid.b, mid.e)
            || hi.is_some_and(|v| expr_contains_percent(v.b, v.e))
        {
            return RawAxisSupply::DependsOnParent;
        }
        return RawAxisSupply::Definite;
    }
    if v.dot() == Some("fill")
        || v.number().is_some_and(|(_, u)| matches!(u, "fr" | "%"))
        || is_fr_call(v)
        || is_pct_call(v)
        || expr_contains_percent(v.b, v.e)
    {
        return RawAxisSupply::DependsOnParent;
    }
    if is_definite_non_percent(v, lut, resolver) {
        return RawAxisSupply::Definite;
    }
    // Opaque dynamic `Size` parameters default optimistically to `Definite` to avoid false positives.
    RawAxisSupply::Definite
}

/// P2-3: Structural equivalence for guard correlation, including lengths, numbers, strings,
/// token references (`$view.w`, `$env.*`), and calls.
pub(super) fn same_simple_expr(b: &BodyHir, a: ExprId, z: ExprId) -> bool {
    same_simple_expr_cross(b, a, b, z, 0)
}

fn same_simple_expr_cross(b1: &BodyHir, a: ExprId, b2: &BodyHir, z: ExprId, depth: u8) -> bool {
    if depth >= 12 {
        return false;
    }
    let a = sema::unwrap_group(b1, a);
    let z = sema::unwrap_group(b2, z);
    if std::ptr::eq(b1, b2) && a == z {
        return true;
    }
    match (b1.exprs().get(a), b2.exprs().get(z)) {
        (Some(HirExpr::Ident(k1)), Some(HirExpr::Ident(k2))) => b1.text(*k1) == b2.text(*k2),
        (
            Some(HirExpr::Field {
                base: bs1,
                field: f1,
                ..
            }),
            Some(HirExpr::Field {
                base: bs2,
                field: f2,
                ..
            }),
        ) => b1.text(*f1) == b2.text(*f2) && same_simple_expr_cross(b1, *bs1, b2, *bs2, depth + 1),
        (Some(HirExpr::Unary { op: o1, expr: e1 }), Some(HirExpr::Unary { op: o2, expr: e2 })) => {
            o1 == o2 && same_simple_expr_cross(b1, *e1, b2, *e2, depth + 1)
        }
        (
            Some(HirExpr::Binary {
                op: o1,
                lhs: l1,
                rhs: r1,
            }),
            Some(HirExpr::Binary {
                op: o2,
                lhs: l2,
                rhs: r2,
            }),
        ) => {
            o1 == o2
                && same_simple_expr_cross(b1, *l1, b2, *l2, depth + 1)
                && same_simple_expr_cross(b1, *r1, b2, *r2, depth + 1)
        }
        (Some(HirExpr::DotMember { name: n1, .. }), Some(HirExpr::DotMember { name: n2, .. })) => {
            b1.text(*n1) == b2.text(*n2)
        }
        (Some(HirExpr::Literal(Literal::Bool(v1))), Some(HirExpr::Literal(Literal::Bool(v2)))) => {
            v1 == v2
        }
        (
            Some(HirExpr::Literal(
                Literal::Length(k1)
                | Literal::Float(k1)
                | Literal::Int(k1)
                | Literal::Str(k1)
                | Literal::RawStr(k1),
            )),
            Some(HirExpr::Literal(
                Literal::Length(k2)
                | Literal::Float(k2)
                | Literal::Int(k2)
                | Literal::Str(k2)
                | Literal::RawStr(k2),
            )),
        ) => b1.text(*k1) == b2.text(*k2),
        (Some(&HirExpr::TokenRef(s1, _)), Some(&HirExpr::TokenRef(s2, _))) => {
            let iter1 = s1
                .get(b1.names())
                .unwrap_or_default()
                .iter()
                .map(|&k| b1.text(k));
            let iter2 = s2
                .get(b2.names())
                .unwrap_or_default()
                .iter()
                .map(|&k| b2.text(k));
            iter1.eq(iter2)
        }
        (
            Some(&HirExpr::Call {
                callee: c1,
                args: a1,
            }),
            Some(&HirExpr::Call {
                callee: c2,
                args: a2,
            }),
        ) => {
            sema::body_path_string(b1, c1) == sema::body_path_string(b2, c2) && {
                let s1 = a1.get(b1.args()).unwrap_or_default();
                let s2 = a2.get(b2.args()).unwrap_or_default();
                s1.len() == s2.len()
                    && s1.iter().zip(s2.iter()).all(|(x1, x2)| {
                        match (arg_value(x1), arg_value(x2)) {
                            (Some(e1), Some(e2)) => {
                                same_simple_expr_cross(b1, e1, b2, e2, depth + 1)
                            }
                            _ => false,
                        }
                    })
            }
        }
        _ => false,
    }
}

pub(super) fn negated_simple_expr(b: &BodyHir, a: ExprId, z: ExprId) -> bool {
    let a = sema::unwrap_group(b, a);
    let z = sema::unwrap_group(b, z);
    match (b.exprs().get(a), b.exprs().get(z)) {
        (
            Some(HirExpr::Unary {
                op: UnaryOp::Not,
                expr,
            }),
            _,
        ) => same_simple_expr(b, *expr, z),
        (
            _,
            Some(HirExpr::Unary {
                op: UnaryOp::Not,
                expr,
            }),
        ) => same_simple_expr(b, a, *expr),
        _ => false,
    }
}

fn bound_cond_relation(
    u: &sema::SemaUniverse<'_>,
    p: (Value<'_>, &ParamEnv<'_>, &ContextEnv),
    c: (Value<'_>, &ParamEnv<'_>, &ContextEnv),
) -> Option<bool> {
    let pv = eval_bound_expr(u, p.0.owner, p.0.b, p.0.e, p.1, p.2, 0)?;
    let cv = eval_bound_expr(u, c.0.owner, c.0.b, c.0.e, c.1, c.2, 0)?;
    match (pv, cv) {
        (
            BoundValue::Expr {
                owner: o1,
                b: b1,
                e: e1,
                negated: n1,
            },
            BoundValue::Expr {
                owner: o2,
                b: b2,
                e: e2,
                negated: n2,
            },
        ) if o1 == o2 => {
            if same_simple_expr_cross(b1, e1, b2, e2, 0) {
                Some(n1 == n2)
            } else if std::ptr::eq(b1, b2) && negated_simple_expr(b1, e1, e2) {
                Some(n1 != n2)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn correlated_intrinsic_fr<'a>(
    p_owner: OwnerId,
    p_b: &'a BodyHir,
    p_e: ExprId,
    p_parent_intrinsic: bool,
    p_envs: &EvalEnvs<'a>,
    c_val: Value<'a>,
    c_envs: &EvalEnvs<'a>,
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
    depth: u8,
) -> bool {
    let empty = ParamEnv::new();
    let p_env = p_envs.params.get(&p_owner).unwrap_or(&empty);
    let c_env = c_envs.params.get(&c_val.owner).unwrap_or(&empty);
    let pe = sema::unwrap_group(p_b, p_e);
    let ce = sema::unwrap_group(c_val.b, c_val.e);

    if depth < 6
        && let (
            Some(&HirExpr::Ternary {
                cond: c1,
                then_expr: t1,
                else_expr: e1,
            }),
            Some(&HirExpr::Ternary {
                cond: c2,
                then_expr: t2,
                else_expr: e2,
            }),
        ) = (p_b.exprs().get(pe), c_val.b.exprs().get(ce))
        && let Some(same) = bound_cond_relation(
            resolver.universe,
            (
                Value {
                    owner: p_owner,
                    b: p_b,
                    e: c1,
                },
                p_env,
                &p_envs.contexts,
            ),
            (Value { e: c2, ..c_val }, c_env, &c_envs.contexts),
        )
    {
        return if same {
            correlated_intrinsic_fr(
                p_owner,
                p_b,
                t1,
                p_parent_intrinsic,
                p_envs,
                Value { e: t2, ..c_val },
                c_envs,
                lut,
                resolver,
                depth + 1,
            ) || correlated_intrinsic_fr(
                p_owner,
                p_b,
                e1,
                p_parent_intrinsic,
                p_envs,
                Value { e: e2, ..c_val },
                c_envs,
                lut,
                resolver,
                depth + 1,
            )
        } else {
            correlated_intrinsic_fr(
                p_owner,
                p_b,
                t1,
                p_parent_intrinsic,
                p_envs,
                Value { e: e2, ..c_val },
                c_envs,
                lut,
                resolver,
                depth + 1,
            ) || correlated_intrinsic_fr(
                p_owner,
                p_b,
                e1,
                p_parent_intrinsic,
                p_envs,
                Value { e: t2, ..c_val },
                c_envs,
                lut,
                resolver,
                depth + 1,
            )
        };
    }

    // P2-3: Even at depth limit, check whether an actual intrinsic/Fr pair exists.
    let p_variants = value_variants_in_env(
        resolver.universe,
        Value {
            owner: p_owner,
            b: p_b,
            e: pe,
        },
        p_envs,
    );
    let c_variants = value_variants_in_env(resolver.universe, Value { e: ce, ..c_val }, c_envs);
    let p_intrinsic =
        p_variants
            .into_iter()
            .any(|x| match classify_single_axis_value(x, lut, resolver) {
                RawAxisSupply::Intrinsic
                | RawAxisSupply::BoundedFitPositiveMin
                | RawAxisSupply::Auto => true,
                RawAxisSupply::DependsOnParent => p_parent_intrinsic,
                RawAxisSupply::Definite => false,
            });
    let c_fr = c_variants
        .into_iter()
        .any(|x| is_fr_variant(x, lut, resolver));
    p_intrinsic && c_fr
}

fn is_nowrap_variant(v: Value<'_>) -> bool {
    matches!(
        v.b.exprs().get(sema::unwrap_group(v.b, v.e)),
        Some(HirExpr::Literal(Literal::Bool(false)))
    ) || v.dot() == Some("nowrap")
}

/// Evaluates `text_style` for an explicit `overflow_wrap` field (record literal or LUT token).
/// Returns `Some(true)` for `.anywhere`, `Some(false)` for `.normal`, `None` when omitted.
fn text_style_overflow_wrap(
    v: Value<'_>,
    lut: &ThemeSkinLut<u32>,
    resolver: &HirResolver<'_>,
) -> Option<bool> {
    let e = sema::unwrap_group(v.b, v.e);
    if let Some(ow) = states::field(v.b, e, "overflow_wrap") {
        let dot = sema::dot_member_name(v.b, ow)?;
        return match dot {
            "anywhere" => Some(true),
            "normal" => Some(false),
            _ => None,
        };
    }
    if let Some(&HirExpr::TokenRef(keys, n)) = v.b.exprs().get(e)
        && let Some(vals) = resolve_token_values(v.b, v.owner, keys, n, lut, resolver)
    {
        let mut saw_any = false;
        let mut all_anywhere = true;
        for tv in vals {
            if let V::Record(fields) = tv
                && let Some(ow) = fields.get("overflow_wrap")
            {
                saw_any = true;
                match ow {
                    V::Enum { name, .. } if name == "anywhere" => {}
                    _ => all_anywhere = false,
                }
            }
        }
        if saw_any {
            return Some(all_anywhere);
        }
    }
    None
}

/// P2-4: Computes `overflow_wrap: .anywhere` mask respecting cascade order of `overflow_wrap`,
/// `text_style` (`overflow_wrap: .normal` resets!), `typography_boundary: .reset`, and `@portal`.
pub(super) fn compute_overflow_wrap_anywhere_mask(
    styles: &Styles<'_>,
    inherited_anywhere: bool,
    is_portal: bool,
    envs: &EvalEnvs<'_>,
    lut: &ThemeSkinLut<u32>,
    resolver: &HirResolver<'_>,
) -> u64 {
    let u = resolver.universe;
    let (tb_entries, _) = effective_prop_states(styles, |p| p.key == "typography_boundary");
    let mut reset_mask = if is_portal { u64::MAX } else { 0u64 };
    for (eff, val) in tb_entries {
        if value_variants_in_env(u, val, envs)
            .into_iter()
            .any(|x| x.dot() == Some("reset"))
        {
            reset_mask |= eff;
        }
    }
    let inherited_mask = if inherited_anywhere {
        !reset_mask
    } else {
        0u64
    };
    let mut remaining = u64::MAX;
    let mut anywhere_mask = 0u64;
    for p in styles.props.iter().rev() {
        if remaining == 0 {
            break;
        }
        if p.key == "overflow_wrap" {
            let eff = p.mask & remaining;
            if eff != 0 {
                let all_anywhere = value_variants_in_env(u, p.val, envs)
                    .into_iter()
                    .all(|x| x.dot() == Some("anywhere"));
                if all_anywhere {
                    anywhere_mask |= eff;
                }
                remaining &= !p.mask;
            }
        } else if p.key == "text_style" {
            let eff = p.mask & remaining;
            if eff != 0 {
                let variants = value_variants_in_env(u, p.val, envs);
                let mut specifies = false;
                let mut all_anywhere = true;
                for x in variants {
                    if let Some(is_anywhere) = text_style_overflow_wrap(x, lut, resolver) {
                        specifies = true;
                        if !is_anywhere {
                            all_anywhere = false;
                        }
                    }
                }
                if specifies {
                    if all_anywhere {
                        anywhere_mask |= eff;
                    }
                    remaining &= !p.mask;
                }
            }
        }
    }
    anywhere_mask | (inherited_mask & remaining)
}

pub(super) fn styles_clip_x_mask(
    u: &sema::SemaUniverse<'_>,
    styles: &Styles<'_>,
    envs: &EvalEnvs<'_>,
) -> u64 {
    let (entries, _) =
        effective_prop_states(styles, |p| matches!(p.key, "overflow" | "overflow_x"));
    let mut covered = 0u64;
    for (eff, val) in entries {
        if value_variants_in_env(u, val, envs)
            .into_iter()
            .all(|x| matches!(x.dot(), Some("clip" | "hidden" | "scroll" | "auto")))
        {
            covered |= eff;
        }
    }
    covered
}

/// P2-7: Recognizes effective `max_lines` (>= 1, non-null) as horizontal clip protection
/// when the text box is constrained inside the fractional container (`text_scratch.rs:76-82`).
fn styles_max_lines_clip_mask(
    styles: &Styles<'_>,
    envs: &EvalEnvs<'_>,
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> u64 {
    // Only protect when the text leaf's own width does not force an unconstrained fixed/fit box.
    let (w_entries, _) = effective_prop_states(styles, |p| {
        p.key == "w" || p.key == "size" && p.val.dot() != Some("Icon")
    });
    let mut unconstrained_w_mask = 0u64;
    for (eff, val) in w_entries {
        let unconstrained = value_variants_in_env(resolver.universe, val, envs)
            .into_iter()
            .any(|x| {
                x.dot() == Some("fit")
                    || is_definite_non_percent(x, lut, resolver)
                    || x.clamp().is_some_and(|[lo, mid, hi]| {
                        mid.is_none_or(|m| m.dot() == Some("fit"))
                            && hi.is_none_or(|h| {
                                h.dot() != Some("fill")
                                    && !h.number().is_some_and(|(_, u)| u == "fr")
                            })
                            && lo.is_some_and(|l| !is_zero_length(l, lut, resolver))
                    })
            });
        if unconstrained {
            unconstrained_w_mask |= eff;
        }
    }
    let (ml_entries, _) = effective_prop_states(styles, |p| p.key == "max_lines");
    let mut covered = 0u64;
    for (eff, val) in ml_entries {
        let positive = value_variants_in_env(resolver.universe, val, envs)
            .into_iter()
            .all(|x| {
                let e = sema::unwrap_group(x.b, x.e);
                if matches!(x.b.exprs().get(e), Some(HirExpr::Literal(Literal::Null))) {
                    return false;
                }
                if let Some((n, _)) = x.number() {
                    return n >= 1.0;
                }
                match resolver.eval_const_expr(x.owner, x.b, e, &BTreeMap::new(), None) {
                    Some(V::Null) => false,
                    Some(v) => v.as_f64().is_none_or(|n| n >= 1.0),
                    None => true,
                }
            });
        if positive {
            covered |= eff & !unconstrained_w_mask;
        }
    }
    covered
}

/// P2-4, P2-5, P2-7: Checks whether every reachable state of a `text` leaf has horizontal
/// overflow protection (`overflow: .clip`, `truncate: true`, `overflow_wrap: .anywhere`,
/// constrained `max_lines >= 1`, or complementary dynamic `truncate`/`overflow_wrap` guards
/// without higher-priority `when { truncate: false }` holes).
pub(super) fn text_has_safe_overflow_policy(
    owner: OwnerId,
    styles: &Styles<'_>,
    clipped_x_mask: u64,
    wrap_anywhere_mask: u64,
    envs: &EvalEnvs<'_>,
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> bool {
    let (trunc_entries, _) = effective_prop_states(styles, |p| p.key == "truncate");
    let mut truncate_true_mask = 0u64;
    for &(eff, val) in &trunc_entries {
        if value_variants_in_env(resolver.universe, val, envs)
            .into_iter()
            .all(|x| {
                matches!(
                    x.b.exprs().get(sema::unwrap_group(x.b, x.e)),
                    Some(HirExpr::Literal(Literal::Bool(true)))
                ) || matches!(x.dot(), Some("ellipsis" | "middle"))
            })
        {
            truncate_true_mask |= eff;
        }
    }
    let max_lines_mask = styles_max_lines_clip_mask(styles, envs, lut, resolver);
    let mut covered = clipped_x_mask | truncate_true_mask | wrap_anywhere_mask | max_lines_mask;
    if covered == u64::MAX {
        return true;
    }

    // P2-5: Check complementary dynamic `truncate` + `overflow_wrap` ONLY over active
    // effective entries intersecting the uncovered mask (so a higher-priority `when { truncate: false }`
    // overrides `truncate` on its mask and stays uncovered!).
    let (ow_entries, _) = effective_prop_states(styles, |p| p.key == "overflow_wrap");
    for &(eff_t, tv) in &trunc_entries {
        let relevant = eff_t & !covered;
        if relevant == 0 || tv.owner != owner {
            continue;
        }
        for &(eff_w, wv) in &ow_entries {
            let overlap = relevant & eff_w;
            if overlap == 0 || wv.owner != owner {
                continue;
            }
            if let Some(&HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            }) = wv.b.exprs().get(sema::unwrap_group(wv.b, wv.e))
            {
                let then_anywhere = sema::dot_member_name(wv.b, then_expr) == Some("anywhere");
                let else_anywhere = sema::dot_member_name(wv.b, else_expr) == Some("anywhere");
                if then_anywhere && negated_simple_expr(tv.b, tv.e, cond)
                    || else_anywhere && same_simple_expr(tv.b, tv.e, cond)
                {
                    covered |= overlap;
                }
            }
        }
    }
    covered == u64::MAX
}

/// Evaluates `self_align_x` / `self_align_y` / `self_align` / `self_cross_align` / `anchor`
/// returning `(explicit_stretch_mask, explicit_non_stretch_mask, unset_mask)` (P2-1).
fn self_stretch_masks(
    u: &sema::SemaUniverse<'_>,
    styles: &Styles<'_>,
    axis: Axis,
    parent_flex_main_masks: [u64; 2],
    envs: &EvalEnvs<'_>,
) -> (u64, u64, u64) {
    let cross_for_this_axis = match axis {
        Axis::X => parent_flex_main_masks[1] != 0,
        Axis::Y => parent_flex_main_masks[0] != 0,
    };
    let (entries, unset) = effective_prop_states(styles, |p| match axis {
        Axis::X => {
            matches!(p.key, "self_align_x" | "self_align" | "anchor")
                || cross_for_this_axis && p.key == "self_cross_align"
        }
        Axis::Y => {
            matches!(p.key, "self_align_y" | "self_align" | "anchor")
                || cross_for_this_axis && p.key == "self_cross_align"
        }
    });
    let mut stretch_mask = 0u64;
    let mut non_stretch_mask = 0u64;
    for (eff, val) in entries {
        let variants = value_variants_in_env(u, val, envs);
        let can_stretch = variants.iter().any(|&x| match x.dot() {
            Some("stretch" | "fill") => true,
            Some("top" | "bottom") if axis == Axis::X => true,
            Some("start" | "end" | "left" | "right") if axis == Axis::Y => true,
            _ => false,
        });
        let can_non_stretch = variants.iter().any(|&x| match x.dot() {
            Some("stretch" | "fill") => false,
            Some("top" | "bottom") if axis == Axis::X => false,
            Some("start" | "end" | "left" | "right") if axis == Axis::Y => false,
            _ => true,
        });
        if can_stretch {
            stretch_mask |= eff;
        }
        if can_non_stretch {
            non_stretch_mask |= eff;
        }
    }
    (stretch_mask, non_stretch_mask, unset)
}

/// Core shared node layout analysis used by both `Walk::layout` and `slot_placement`.
#[allow(clippy::too_many_arguments)]
pub(super) fn analyze_node_layout<'a>(
    owner: OwnerId,
    b: &'a BodyHir,
    node: &HirNode,
    tag: &str,
    styles: &Styles<'a>,
    spread_axis: [bool; 2],
    envs: &EvalEnvs<'a>,
    parent: &FrContext,
    parent_styles: Option<&Styles<'a>>,
    scroll: [bool; 2],
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> NodeFrSummary {
    let u = resolver.universe;
    let (disp_entries, disp_unset) = effective_prop_states(styles, |p| p.key == "display");
    let always_none = disp_unset == 0
        && disp_entries.iter().all(|&(_, v)| {
            value_variants_in_env(u, v, envs)
                .into_iter()
                .all(|x| x.dot() == Some("none"))
        });
    let is_contents = disp_unset == 0
        && disp_entries.iter().all(|&(_, v)| {
            value_variants_in_env(u, v, envs)
                .into_iter()
                .all(|x| x.dot() == Some("contents"))
        });
    let is_portal =
        sema::component::node_has_directive(b, node, fret_syntax::BuiltinDirective::Portal);
    let hidden = parent.hidden || always_none;

    let eff_parent_present = parent.has_parent && !is_portal;
    let eff_parent_flex_main = if is_portal {
        [0; 2]
    } else {
        parent.flex_main_masks
    };
    let eff_parent_stretch = if is_portal {
        [0; 2]
    } else {
        [
            project_parent_mask_to_child(parent_styles, parent.stretch_masks[0], styles),
            project_parent_mask_to_child(parent_styles, parent.stretch_masks[1], styles),
        ]
    };
    let eff_parent_not_stretch = if is_portal {
        [u64::MAX; 2]
    } else {
        [
            project_parent_mask_to_child(parent_styles, !parent.stretch_masks[0], styles),
            project_parent_mask_to_child(parent_styles, !parent.stretch_masks[1], styles),
        ]
    };
    let eff_parent_intrinsic = if is_portal {
        [0; 2]
    } else {
        [
            project_parent_mask_to_child(parent_styles, parent.intrinsic_masks[0], styles),
            project_parent_mask_to_child(parent_styles, parent.intrinsic_masks[1], styles),
        ]
    };

    // P2-1: aspect_ratio with definite non-% perpendicular axis (literals, consts, tokens).
    let (ar_entries, _) = effective_prop_states(styles, |p| p.key == "aspect_ratio");
    let mut ar_mask = 0u64;
    for (eff, val) in ar_entries {
        if value_variants_in_env(u, val, envs).into_iter().all(|x| {
            x.number().is_some_and(|(n, _)| n > 0.)
                || resolver
                    .eval_const_expr(x.owner, x.b, x.e, &BTreeMap::new(), None)
                    .and_then(|cv| cv.as_f64())
                    .is_some_and(|n| n > 0.)
        }) {
            ar_mask |= eff;
        }
    }

    // Compute per-axis definite non-% mask (needed for aspect_ratio derivation).
    let axis_entries = [Axis::X, Axis::Y].map(|axis| {
        let key = match axis {
            Axis::X => "w",
            Axis::Y => "h",
        };
        effective_prop_states(styles, |p| {
            p.key == key || p.key == "size" && p.val.dot() != Some("Icon")
        })
    });
    let (size_exprs, size_expr_parent_intrinsic) = if is_contents {
        (parent.size_exprs, parent.size_expr_parent_intrinsic)
    } else {
        let exprs = [Axis::X, Axis::Y].map(|axis| {
            let (entries, unset) = match axis {
                Axis::X => &axis_entries[0],
                Axis::Y => &axis_entries[1],
            };
            if *unset == 0
                && let [(u64::MAX, val)] = entries.as_slice()
                && val.owner == owner
                && matches!(
                    val.b.exprs().get(sema::unwrap_group(val.b, val.e)),
                    Some(HirExpr::Ternary { .. })
                )
            {
                Some(val.e)
            } else {
                None
            }
        });
        (
            exprs,
            [eff_parent_intrinsic[0] != 0, eff_parent_intrinsic[1] != 0],
        )
    };
    let definite_non_pct_masks = [Axis::X, Axis::Y].map(|axis| {
        let (entries, _) = match axis {
            Axis::X => &axis_entries[0],
            Axis::Y => &axis_entries[1],
        };
        let mut mask = 0u64;
        for &(eff, val) in entries {
            if value_variants_in_env(u, val, envs)
                .into_iter()
                .all(|x| is_definite_non_percent(x, lut, resolver))
            {
                mask |= eff;
            }
        }
        mask
    });

    // Compute per-axis intrinsic mask & cause.
    // `intrinsic_masks` tracks zero-collapsible intrinsic supply propagated to descendants
    // (for `%` / cross-axis `Fr` / stretched `.auto`), while `own_main_intrinsic_masks` also
    // includes `BoundedFitPositiveMin` (`clamp(176dp, .fit, 320dp)`), because a Flex container's
    // own main-axis `1fr` still collapses to 0 when siblings consume the positive floor.
    let mut intrinsic_masks = [0u64; 2];
    let mut own_main_intrinsic_masks = [0u64; 2];
    let mut intrinsic_causes = [IntrinsicCause::None; 2];
    if is_contents {
        intrinsic_masks = eff_parent_intrinsic;
        own_main_intrinsic_masks = eff_parent_intrinsic;
        intrinsic_causes = parent.intrinsic_causes;
    } else {
        for axis in [Axis::X, Axis::Y] {
            if axis.pick(spread_axis) {
                // Inside a component accepting `...root` without a post-spread lock on this axis,
                // caller may provide a definite size.
                continue;
            }
            let (entries, unset) = match axis {
                Axis::X => &axis_entries[0],
                Axis::Y => &axis_entries[1],
            };
            let other_def_mask = axis.other().pick(definite_non_pct_masks);
            let aspect_derived_mask = ar_mask & other_def_mask;
            let (self_str, self_nonstr, self_unset) =
                self_stretch_masks(u, styles, axis, eff_parent_flex_main, envs);
            let p_str = axis.pick(eff_parent_stretch);
            let p_not_str = axis.pick(eff_parent_not_stretch);
            let p_intr = axis.pick(eff_parent_intrinsic);

            // Mask of states where an `Auto` value on this axis is intrinsic.
            let auto_intrinsic_mask = if !eff_parent_present {
                0u64
            } else {
                // Unstretched states: explicitly non-stretch OR (unset self_align & parent doesn't stretch).
                let unstretched = self_nonstr | (self_unset & p_not_str);
                // Stretched states depend on parent's axis supply (P1-5).
                let stretched_intrinsic = (self_str | (self_unset & p_str)) & p_intr;
                (unstretched | stretched_intrinsic) & !aspect_derived_mask
            };

            let mut intr = 0u64;
            let mut own_main_intr = 0u64;
            let mut explicit_intr = false;
            let mut inherited_intr = false;
            let mut implicit_auto_intr = false;

            if *unset != 0 {
                let m = *unset & auto_intrinsic_mask;
                if m != 0 {
                    intr |= m;
                    own_main_intr |= m;
                    let unstretched = self_nonstr | (self_unset & p_not_str);
                    if (m & unstretched) != 0 {
                        implicit_auto_intr = true;
                    } else {
                        inherited_intr = true;
                    }
                }
            }
            for &(eff, val) in entries {
                for x in value_variants_in_env(u, val, envs) {
                    match classify_single_axis_value(x, lut, resolver) {
                        RawAxisSupply::Definite => {}
                        RawAxisSupply::BoundedFitPositiveMin => {
                            own_main_intr |= eff;
                            explicit_intr = true;
                        }
                        RawAxisSupply::Intrinsic => {
                            intr |= eff;
                            own_main_intr |= eff;
                            explicit_intr = true;
                        }
                        RawAxisSupply::DependsOnParent => {
                            let m = eff & p_intr;
                            if m != 0 {
                                intr |= m;
                                own_main_intr |= m;
                                inherited_intr = true;
                            }
                        }
                        RawAxisSupply::Auto => {
                            let m = eff & auto_intrinsic_mask;
                            if m != 0 {
                                intr |= m;
                                own_main_intr |= m;
                                let unstretched = self_nonstr | (self_unset & p_not_str);
                                if (m & unstretched) != 0 {
                                    implicit_auto_intr = true;
                                } else {
                                    inherited_intr = true;
                                }
                            }
                        }
                    }
                }
            }
            let cause = if explicit_intr {
                IntrinsicCause::ExplicitIntrinsic
            } else if implicit_auto_intr {
                IntrinsicCause::ImplicitAuto
            } else if inherited_intr {
                IntrinsicCause::InheritedFromParent
            } else {
                IntrinsicCause::None
            };
            match axis {
                Axis::X => {
                    intrinsic_masks[0] = intr;
                    own_main_intrinsic_masks[0] = own_main_intr;
                    intrinsic_causes[0] = cause;
                }
                Axis::Y => {
                    intrinsic_masks[1] = intr;
                    own_main_intrinsic_masks[1] = own_main_intr;
                    intrinsic_causes[1] = cause;
                }
            }
        }
    }

    // Flex kind & main-axis masks (including conditional `flow` `dir` and `grid_lanes` stacking axis).
    let (flex_kind, flex_main_masks) = if is_contents {
        (parent.flex_kind, parent.flex_main_masks)
    } else {
        match tag {
            "row" => (FlexKind::Row, [u64::MAX, 0]),
            "col" => (FlexKind::Col, [0, u64::MAX]),
            "flow" => {
                let (dir_entries, dir_unset) = effective_prop_states(styles, |p| p.key == "dir");
                let mut row_mask = dir_unset;
                let mut col_mask = 0u64;
                for (eff, val) in dir_entries {
                    for x in value_variants_in_env(u, val, envs) {
                        if matches!(x.dot(), Some("col" | "col_reverse")) {
                            col_mask |= eff;
                        } else {
                            row_mask |= eff;
                        }
                    }
                }
                (FlexKind::Flow, [row_mask, col_mask])
            }
            "grid_lanes" => {
                // Match `fret_core::layout::grid` stacking axis:
                // - `dir: .row` -> horizontal stacking (X)
                // - `dir: .col` -> vertical stacking (Y)
                // - `dir: .normal` / unset -> X iff `rows:` is declared without `cols:`, else Y.
                let (dir_entries, dir_unset) = effective_prop_states(styles, |p| p.key == "dir");
                let has_cols = styles.props.iter().any(|p| p.key == "cols");
                let has_rows = styles.props.iter().any(|p| p.key == "rows");
                let normal_is_x = has_rows && !has_cols;
                let mut stack_x_mask = if normal_is_x { dir_unset } else { 0u64 };
                let mut stack_y_mask = if normal_is_x { 0u64 } else { dir_unset };
                for (eff, val) in dir_entries {
                    for x in value_variants_in_env(u, val, envs) {
                        match x.dot() {
                            Some("row") => stack_x_mask |= eff,
                            Some("col") => stack_y_mask |= eff,
                            _ => {
                                if normal_is_x {
                                    stack_x_mask |= eff;
                                } else {
                                    stack_y_mask |= eff;
                                }
                            }
                        }
                    }
                }
                // `grid_lanes` always supplies an intrinsic size along its masonry stacking axis.
                if stack_x_mask != 0 {
                    intrinsic_masks[0] |= stack_x_mask;
                    own_main_intrinsic_masks[0] |= stack_x_mask;
                    intrinsic_causes[0] = IntrinsicCause::ExplicitIntrinsic;
                }
                if stack_y_mask != 0 {
                    intrinsic_masks[1] |= stack_y_mask;
                    own_main_intrinsic_masks[1] |= stack_y_mask;
                    intrinsic_causes[1] = IntrinsicCause::ExplicitIntrinsic;
                }
                (FlexKind::GridLanes, [stack_x_mask, stack_y_mask])
            }
            _ => (FlexKind::None, [0, 0]),
        }
    };

    // Wrap / nowrap mask (P1-1 & P2-6).
    let nowrap_mask = if is_contents {
        parent.nowrap_mask
    } else {
        let (wrap_entries, wrap_unset) = effective_prop_states(styles, |p| p.key == "wrap");
        let mut nowrap = if tag == "flow" { 0u64 } else { wrap_unset };
        for (eff, val) in wrap_entries {
            if value_variants_in_env(u, val, envs)
                .into_iter()
                .any(is_nowrap_variant)
            {
                nowrap |= eff;
            }
        }
        nowrap
    };

    // Stretch masks (P1-1 conditional align_x / align_y / cross_stretch).
    let stretch_masks = if is_contents {
        eff_parent_stretch
    } else {
        let align_stretch = |axis: Axis| -> u64 {
            let key = match axis {
                Axis::X => "align_x",
                Axis::Y => "align_y",
            };
            let (entries, _) = effective_prop_states(styles, |p| p.key == key || p.key == "align");
            let mut m = 0u64;
            for (eff, val) in entries {
                if value_variants_in_env(u, val, envs)
                    .into_iter()
                    .all(|x| x.dot() == Some("stretch"))
                {
                    m |= eff;
                }
            }
            m
        };
        let (cs_entries, _) = effective_prop_states(styles, |p| p.key == "cross_stretch");
        let mut cross_stretch = 0u64;
        for (eff, val) in cs_entries {
            if value_variants_in_env(u, val, envs).into_iter().all(|x| {
                matches!(
                    x.b.exprs().get(sema::unwrap_group(x.b, x.e)),
                    Some(HirExpr::Literal(Literal::Bool(true)))
                )
            }) {
                cross_stretch |= eff;
            }
        }
        let ax = align_stretch(Axis::X);
        let ay = align_stretch(Axis::Y);
        match tag {
            "row" => [0, nowrap_mask & (ay | cross_stretch)],
            "col" => [nowrap_mask & (ax | cross_stretch), 0],
            "flow" => [
                flex_main_masks[1] & nowrap_mask & (ax | cross_stretch),
                flex_main_masks[0] & nowrap_mask & (ay | cross_stretch),
            ],
            "scroll_view" => [
                if scroll[0] { 0 } else { ax },
                if scroll[1] { 0 } else { ay },
            ],
            "grid_lanes" => [ax & !flex_main_masks[0], ay & !flex_main_masks[1]],
            _ => [ax, ay],
        }
    };

    let flex_intrinsic_masks = if is_contents {
        parent.flex_intrinsic_masks
    } else {
        [
            flex_main_masks[0] & own_main_intrinsic_masks[0],
            flex_main_masks[1] & own_main_intrinsic_masks[1],
        ]
    };

    let clipped_x_mask = if tag == "scroll_view" {
        u64::MAX
    } else {
        styles_clip_x_mask(u, styles, envs)
    };
    let overflow_wrap_anywhere_mask = compute_overflow_wrap_anywhere_mask(
        styles,
        parent.overflow_wrap_anywhere,
        is_portal,
        envs,
        lut,
        resolver,
    );

    NodeFrSummary {
        hidden,
        is_contents,
        is_portal,
        flex_kind,
        flex_main_masks,
        nowrap_mask,
        stretch_masks,
        intrinsic_masks,
        flex_intrinsic_masks,
        intrinsic_causes,
        size_exprs,
        size_expr_parent_intrinsic,
        clipped_x_mask,
        overflow_wrap_anywhere_mask,
    }
}

/// Computes the bitmask (in `child_styles`) where the child has a `Fr`/`.fill`/zero-min `ClampFr`
/// sizing on `axis` (also accounting for `spacer()` default `1fr` and `spacer(len: ...)` — P2-8).
#[allow(clippy::too_many_arguments)]
pub(super) fn child_fr_mask_on_axis<'a>(
    tag: &str,
    b: &'a BodyHir,
    node: &HirNode,
    get: &dyn Fn(&str) -> Option<ExprId>,
    child_owner: OwnerId,
    child_styles: &Styles<'a>,
    child_envs: &EvalEnvs<'a>,
    axis: Axis,
    eff_parent_flex_main: [u64; 2],
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> (u64, Vec<(u64, Value<'a>)>) {
    let key = match axis {
        Axis::X => "w",
        Axis::Y => "h",
    };
    let (entries, unset) = effective_prop_states(child_styles, |p| {
        p.key == key || p.key == "size" && p.val.dot() != Some("Icon")
    });
    let mut fr_mask = 0u64;
    let mut fr_values = Vec::new();
    for &(eff, val) in &entries {
        if value_variants_in_env(resolver.universe, val, child_envs)
            .into_iter()
            .any(|x| is_fr_variant(x, lut, resolver))
        {
            fr_mask |= eff;
            fr_values.push((eff, val));
        }
    }
    // P2-8: `spacer()` defaults to `1fr` on the effective flex main axis; `spacer(len: ...)`
    // and positional `spacer(1fr)` project onto the effective flex main axis.
    if tag == "spacer" && unset != 0 && axis.pick(eff_parent_flex_main) != 0 {
        let arg_expr = first_arg(b, node).or_else(|| get("len"));
        match arg_expr {
            Some(e) => {
                let val = Value {
                    owner: child_owner,
                    b,
                    e,
                };
                if value_variants_in_env(resolver.universe, val, child_envs)
                    .into_iter()
                    .any(|x| is_fr_variant(x, lut, resolver))
                {
                    fr_mask |= unset;
                    fr_values.push((unset, val));
                }
            }
            None => {
                // Bare `spacer()` defaults to `1fr` on the flex main axis.
                fr_mask |= unset;
            }
        }
    }
    (fr_mask, fr_values)
}

/// P2-10: Builds axis-, tag-, and source-accurate diagnostic message and suggestion for
/// `unbounded_fr_in_intrinsic_flex`.
pub(super) fn unbounded_fr_diagnostic_text(
    flex_kind: FlexKind,
    axis: Axis,
    cause: IntrinsicCause,
) -> (String, String) {
    let parent_name = flex_kind.label();
    let (dim_word, prop_name, stretch_hint) = match axis {
        Axis::X => ("width", "w", "align_x: .stretch on the enclosing col"),
        Axis::Y => ("height", "h", "align_y: .stretch on the enclosing row"),
    };
    if flex_kind == FlexKind::GridLanes {
        let msg = format!(
            "fractional {dim_word} on a grid_lanes stacking axis collapses or overflows content"
        );
        let suggestion = format!(
            "give the item a definite or intrinsic {dim_word} on the grid_lanes stacking axis (e.g., {prop_name}: .fit or {prop_name}: 160dp)"
        );
        return (msg, suggestion);
    }
    let msg = format!(
        "fractional {dim_word} on an intrinsic flex {parent_name} collapses or overflows content"
    );
    let suggestion = match cause {
        IntrinsicCause::ImplicitAuto => format!(
            "give the parent {parent_name} a definite or stretched {dim_word} (e.g., {prop_name}: 100% / {prop_name}: .fill, or {stretch_hint}), or use {prop_name}: flex_fit(1) to keep intrinsic minimum {dim_word}"
        ),
        IntrinsicCause::ExplicitIntrinsic => format!(
            "replace the parent {parent_name}'s intrinsic {dim_word} with a definite or stretched size (e.g., {prop_name}: 100% / {prop_name}: .fill), or use {prop_name}: flex_fit(1) to keep intrinsic minimum {dim_word}"
        ),
        IntrinsicCause::InheritedFromParent | IntrinsicCause::None => format!(
            "give the parent {parent_name} (or its intrinsic ancestor) a definite {dim_word} (e.g., {prop_name}: 320dp / {prop_name}: 100% inside a bounded parent), or use {prop_name}: flex_fit(1) to keep intrinsic minimum {dim_word}"
        ),
    };
    (msg, suggestion)
}

/// Steps `FrContext` across one node inside a callee component during `slot_placement` (P1-3).
#[allow(clippy::too_many_arguments)]
pub(super) fn step_slot_node_fr<'a>(
    u: &sema::SemaUniverse<'a>,
    owner: OwnerId,
    b: &'a BodyHir,
    n: &'a HirNode,
    call_site: Option<&CallSiteFr<'a>>,
    contexts: &ContextEnv,
    at_root: bool,
    pos: FrContext,
    scroll: [bool; 2],
    lut: &ThemeSkinLut<u32>,
    resolver: &mut HirResolver<'_>,
) -> FrContext {
    let empty = ParamEnv::new();
    let env = call_site.map_or(&empty, |c| &c.env);
    let resolved = resolve_effective_root_with_call(u, owner, b, n, env, contexts, call_site);
    let parent_fr = if at_root && let Some(cs) = call_site {
        cs.parent_fr
    } else {
        pos
    };
    let summary = analyze_node_layout(
        resolved.root_owner,
        resolved.root_b,
        resolved.root_node,
        &resolved.tag,
        &resolved.styles,
        resolved.spread_axis,
        &resolved.env,
        &parent_fr,
        None,
        scroll,
        lut,
        resolver,
    );
    if summary.is_contents {
        let mut next = parent_fr;
        next.hidden |= summary.hidden;
        next.overflow_wrap_anywhere = summary.overflow_wrap_anywhere_mask == u64::MAX;
        return next;
    }
    let uses_call_styles = at_root
        && call_site.is_some_and(|cs| {
            cs.caller_same_body && spread_layout_attr_index(b, n, u, owner).is_some()
        });
    FrContext {
        hidden: summary.hidden,
        has_parent: true,
        layout_parent_node: if uses_call_styles {
            call_site.and_then(|cs| cs.caller_node)
        } else {
            None
        },
        flex_kind: summary.flex_kind,
        flex_main_masks: summary.flex_main_masks,
        nowrap_mask: summary.nowrap_mask,
        stretch_masks: summary.stretch_masks,
        intrinsic_masks: summary.intrinsic_masks,
        flex_intrinsic_masks: summary.flex_intrinsic_masks,
        intrinsic_causes: summary.intrinsic_causes,
        size_exprs: [None; 2],
        size_expr_parent_intrinsic: [false; 2],
        // Do not leak a component's internal `1fr` container into caller-supplied slot fills.
        unclipped_fr_w: false,
        overflow_wrap_anywhere: summary.overflow_wrap_anywhere_mask == u64::MAX,
        context_scope: pos.context_scope,
    }
}
