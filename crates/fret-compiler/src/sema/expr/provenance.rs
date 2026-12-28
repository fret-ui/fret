//! Follow immutable HIR values without expanding shared initializers repeatedly.
use super::*;
use crate::hir::BinaryOp;
use domains::number;

fn children(b: &BodyHir, e: ExprId, env: &LocalEnv) -> Vec<ExprId> {
    let mut out = Vec::new();
    match b.exprs().get(e).copied() {
        Some(HirExpr::Ident(s)) => {
            out.extend(b.text(s).and_then(|n| env.immutable.get(n)).copied())
        }
        Some(
            HirExpr::Field { base, .. } | HirExpr::Group(base) | HirExpr::Unary { expr: base, .. },
        ) => out.push(base),
        Some(
            HirExpr::Index { base, index, .. }
            | HirExpr::Binary {
                lhs: base,
                rhs: index,
                ..
            },
        ) => out.extend([base, index]),
        Some(HirExpr::Ternary {
            cond,
            then_expr,
            else_expr,
        }) => out.extend([cond, then_expr, else_expr]),
        Some(HirExpr::Match { input, .. }) => {
            out.push(input);
            out.extend(domains::branches(b, e));
        }
        Some(
            HirExpr::Call { args, .. }
            | HirExpr::DotMember { args, .. }
            | HirExpr::List(args)
            | HirExpr::Tuple(args)
            | HirExpr::Record(args)
            | HirExpr::FmtString(args),
        ) => {
            for arg in args.get(b.args()).unwrap_or_default() {
                if let HirArg::Named(_, x)
                | HirArg::Value(x)
                | HirArg::Spread(x)
                | HirArg::Interpolate(x, _) = *arg
                {
                    out.push(x);
                }
            }
        }
        _ => {}
    }
    out
}
pub(super) fn any(
    b: &BodyHir,
    e: ExprId,
    env: &LocalEnv,
    mut predicate: impl FnMut(ExprId, HirExpr) -> bool,
) -> bool {
    let mut pending = vec![e];
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if visited.insert(id)
            && let Some(x) = b.exprs().get(id)
        {
            if predicate(id, *x) {
                return true;
            }
            pending.extend(children(b, id, env));
        }
    }
    false
}
impl ExprChecker<'_> {
    pub(super) fn reads_scroll(&self, e: ExprId, env: &LocalEnv) -> bool {
        let b = self.body;
        any(
            b,
            e,
            env,
            |_, x| matches!(x,HirExpr::Field{base,..} if body_path_string(b,base).as_deref()==Some("scroll")),
        )
    }
    pub(super) fn reject_scroll(&mut self, e: ExprId, env: &LocalEnv) {
        if env.scroll_guard || self.reads_scroll(e, env) {
            self.push_error(
                self.expr_span(e),
                "E205",
                "scroll queries can only drive paint, composite, transform, or material properties",
            );
        }
    }
    // Trace a match arm returning a payload binder to its possible source
    // values. Keep unrelated fields of the same constructor out of the domain.
    pub(super) fn projected_values(&self, e: ExprId, env: &LocalEnv) -> Vec<ExprId> {
        let b = self.body;
        let mut values = Vec::new();
        let Some(HirExpr::Match { input, arms }) = b.exprs().get(unwrap_group(b, e)) else {
            return values;
        };
        let origin = body_path_string(b, *input)
            .and_then(|n| env.immutable.get(&n))
            .copied()
            .unwrap_or(*input);
        let origins = domains::branches(b, origin);
        for arm in b.block(*arms).unwrap_or_default() {
            let HirStmt::ValueArm(sc) = *arm else {
                continue;
            };
            let Some([HirStmt::Pattern(p), HirStmt::Expr(v)]) = b.block(sc) else {
                continue;
            };
            let (Some(HirPattern::Variant(tag, payload, _)), Some(HirExpr::Ident(result))) =
                (b.patterns().get(*p), b.exprs().get(*v))
            else {
                values.push(*v);
                continue;
            };
            for (i, p) in self.pattern_args(*payload).into_iter().enumerate() {
                let field = match p {
                    HirPattern::Bind(n) if n == *result => None,
                    HirPattern::Named(k, id)
                        if b.patterns().get(id) == Some(&HirPattern::Bind(*result)) =>
                    {
                        Some(k)
                    }
                    _ => continue,
                };
                for &x in &origins {
                    if let Some(HirExpr::DotMember { args, .. }) = b.exprs().get(x)
                        && dot_member_name(b, x) == dot_member_name(b, *tag)
                    {
                        for (j, arg) in args.get(b.args()).unwrap_or_default().iter().enumerate() {
                            match *arg {
                                HirArg::Value(e) if field.is_none() && i == j => values.push(e),
                                HirArg::Named(k, e) if field == Some(k) => values.push(e),
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        values
    }
    pub(super) fn invalid_display(&self, e: ExprId, env: &LocalEnv) -> bool {
        self.projected_values(e, env).iter().any(|v| {
            dot_member_name(self.body, *v)
                .is_some_and(|s| !matches!(s, "auto" | "none" | "contents"))
        })
    }
    pub(super) fn nested_size(&self, e: ExprId, env: &LocalEnv) -> bool {
        let b = self.body;
        any(b, e, env, |_, x| {
            if let HirExpr::Call { callee, args } = x {
                let name = body_path_string(b, callee).unwrap_or_default();
                if name == "clamp" {
                    return matches!(args.get(b.args()).and_then(|a|a.get(1)),Some(HirArg::Value(v)) if matches!(number(b,*v),Some((_,"fr"))) || dot_member_name(b,*v).is_some());
                }
                let Some((_, _, function)) = self
                    .universe
                    .resolve(self.owner.file, &name)
                    .filter(|s| s.kind == ItemKind::Fn)
                    .and_then(|s| self.universe.body(s.owner))
                else {
                    return false;
                };
                let fields = function.block(function.root().fields).unwrap_or_default();
                let returns_size = fields.iter().any(|stmt| {
                    let HirStmt::Type(ty) = *stmt else { return false; };
                    matches!(function.types().get(ty),Some(HirType::Named{path,..}) if nominal_name(function,*path).as_deref()==Some("Size"))
                });
                returns_size && fields.iter().any(|stmt| {
                    let HirStmt::Expr(value) = *stmt else { return false; };
                    any(function,value,&LocalEnv::default(),|_,expr| {
                        matches!(expr,HirExpr::Call{callee,..} if body_path_string(function,callee).as_deref()==Some("clamp"))
                    })
                })
            } else {
                false
            }
        })
    }
    pub(super) fn host_size(&mut self, e: ExprId, env: &LocalEnv) {
        let b = self.body;
        let mut pending = vec![e];
        let mut seen = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            }) = b.exprs().get(id)
                && let Some(HirExpr::Literal(Literal::Bool(flag))) = b.exprs().get(*cond)
            {
                pending.push(if *flag { *then_expr } else { *else_expr });
                continue;
            }
            if matches!(b.exprs().get(id), Some(HirExpr::Call {callee,..}) if matches!(body_path_string(b,*callee).as_deref(),Some("fr"|"flex_fit")))
                || matches!(
                    self.expr_types
                        .get(id.index())
                        .copied()
                        .flatten()
                        .and_then(|t| self.resolver.types.as_primitive(t)),
                    Some(
                        PrimitiveType::Size
                            | PrimitiveType::UpperBound
                            | PrimitiveType::Length
                            | PrimitiveType::NonPercentLength
                    )
                )
            {
                let mut portable = portable_size(b, id);
                if let Some(HirExpr::Field { base, field, .. }) = b.exprs().get(id)
                    && let Some(t) = self.expr_types.get(base.index()).copied().flatten()
                    && let TypeKind::Nominal(d) = self.resolver.types.get(t)
                    && let Some(origin) = d.origin
                    && let Some((_, _, decl)) = self.universe.body(origin.owner)
                {
                    for s in decl.block(decl.root().fields).unwrap_or_default() {
                        if let HirStmt::Declare(Declaration::Field, sc) = *s
                            && crate::sema::resolve::first_binder_in_block(decl, sc).as_deref()
                                == b.text(*field)
                        {
                            for f in decl.block(sc).unwrap_or_default() {
                                if let HirStmt::Expr(v) = *f {
                                    portable = portable_size(decl, v);
                                }
                            }
                        }
                    }
                }
                if !portable {
                    self.push_error(
                        self.expr_span(id),
                        "E205",
                        "non-portable Size in a host action payload",
                    );
                    return;
                }
            }
            // A signed sum is represented by its net unit coefficients. Testing
            // each intermediate sum would reject cancelled terms.
            if !matches!(
                b.exprs().get(id),
                Some(HirExpr::Binary {
                    op: BinaryOp::Add | BinaryOp::Subtract,
                    ..
                })
            ) {
                pending.extend(children(b, id, env));
            }
        }
    }
}
fn portable_size(b: &BodyHir, e: ExprId) -> bool {
    match b.exprs().get(unwrap_group(b, e)) {
        Some(HirExpr::DotMember { name, .. }) => b.text(*name) == Some("auto"),
        Some(HirExpr::Call { callee, .. }) => !matches!(
            body_path_string(b, *callee).as_deref(),
            Some("fr" | "flex_fit" | "clamp")
        ),
        Some(HirExpr::Binary {
            op: BinaryOp::Add | BinaryOp::Subtract,
            ..
        }) => {
            let mut units = BTreeMap::new();
            let mut stack = vec![(e, 1.0)];
            while let Some((id, sign)) = stack.pop() {
                match b.exprs().get(unwrap_group(b, id)) {
                    Some(HirExpr::Binary {
                        op: op @ (BinaryOp::Add | BinaryOp::Subtract),
                        lhs,
                        rhs,
                    }) => stack.extend([
                        (*lhs, sign),
                        (*rhs, if *op == BinaryOp::Add { sign } else { -sign }),
                    ]),
                    _ => {
                        if let Some((v, u)) = number(b, id) {
                            *units.entry(if u == "dp" { "px" } else { u }).or_insert(0.0) +=
                                v * sign;
                        }
                    }
                }
            }
            units.values().filter(|&&v| v != 0.0).count() <= 1
        }
        _ => !matches!(number(b, e), Some((_, "fr"))),
    }
}

impl ExprChecker<'_> {
    // Presence conditions and input expressions both participate in the output graph.
    pub(super) fn check_output_dependencies(&mut self, root: Block) {
        let b = self.body;
        let mut edges: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        let mut siblings = BTreeSet::new();
        let mut pending = vec![(root, None, Vec::new(), LocalEnv::default())];
        while let Some((block, parent, guards, mut env)) = pending.pop() {
            for &stmt in b.block(block).unwrap_or_default() {
                match stmt {
                    HirStmt::Declare(Declaration::Computed | Declaration::Let, decl) => {
                        let fields = b.block(decl).unwrap_or_default();
                        let name = fields.iter().find_map(|s| match *s {
                            HirStmt::Binder(k) => b.text(k),
                            HirStmt::Pattern(p) => match b.patterns().get(p)? {
                                HirPattern::Bind(k) => b.text(*k),
                                _ => None,
                            },
                            _ => None,
                        });
                        if let (Some(key), Some(value)) = (
                            name,
                            fields.iter().find_map(|s| {
                                if let HirStmt::Expr(e) = *s {
                                    Some(e)
                                } else {
                                    None
                                }
                            }),
                        ) {
                            env.immutable.insert(key.into(), value);
                        }
                    }
                    HirStmt::Node(id) => {
                        let Some(node) = b.nodes().get(id) else {
                            continue;
                        };
                        if let Some(reference) = node.handle
                            && let Some(HirExpr::HandleRef(handle)) = b.exprs().get(reference)
                        {
                            if !siblings.insert((parent, *handle)) {
                                self.resolver.error_at(
                                    self.owner,
                                    reference,
                                    "E202",
                                    format!(
                                        "duplicate sibling handle {}",
                                        b.text(*handle).unwrap_or_default()
                                    ),
                                );
                            }
                            let reads = edges.entry(*handle).or_default();
                            for expr in guards.iter().copied().chain(
                                node_actuals_block(b, node)
                                    .into_iter()
                                    .flat_map(|a| b.block(a).unwrap_or_default())
                                    .filter_map(|s| {
                                        let HirStmt::Attr(a) = *s else { return None };
                                        match b.attrs().get(a)? {
                                            HirAttr::Property(_, e) => Some(*e),
                                            _ => None,
                                        }
                                    }),
                            ) {
                                let mut queue = vec![expr];
                                let mut seen = BTreeSet::new();
                                while let Some(e) = queue.pop() {
                                    if !seen.insert(e) {
                                        continue;
                                    }
                                    if let Some(HirExpr::Field { base, .. }) = b.exprs().get(e)
                                        && let Some(HirExpr::HandleRef(h)) = b.exprs().get(*base)
                                    {
                                        reads.insert(*h);
                                    }
                                    queue.extend(children(b, e, &env));
                                }
                            }
                            if !guards.is_empty()
                                && let Some(sym) = nominal_name(b, node.tag)
                                    .and_then(|n| self.universe.resolve(self.owner.file, &n))
                                && let Some(c) = self.universe.component_contracts.get(&sym.owner)
                            {
                                for (e, x) in b.exprs().iter() {
                                    if let HirExpr::Field { base, field, .. } = x
                                        && b.exprs().get(*base)
                                            == Some(&HirExpr::HandleRef(*handle))
                                        && b.text(*field)
                                            .and_then(|k| c.outputs.get(k))
                                            .is_some_and(|out| !out.ty_label.ends_with('?'))
                                        && !b
                                            .block(block)
                                            .unwrap_or_default()
                                            .iter()
                                            .any(|s| matches!(*s,HirStmt::Expr(v) if v==e))
                                    {
                                        self.resolver.error_at(
                                            self.owner,
                                            e,
                                            "E216",
                                            "conditionally absent output must be nullable",
                                        );
                                    }
                                }
                            }
                        }
                        if let Some(scope) = crate::sema::component::node_body_block(b, node) {
                            pending.push((scope, Some(id), guards.clone(), env.clone()));
                        }
                    }
                    HirStmt::Control(
                        kind @ (Control::If
                        | Control::Match
                        | Control::Arm
                        | Control::Else
                        | Control::Scope),
                        inner,
                    ) => {
                        let mut nested = guards.clone();
                        if matches!(kind, Control::If | Control::Match) {
                            if kind == Control::If
                                && let Some(HirStmt::Control(Control::Scope, condition)) =
                                    b.block(inner).and_then(|s| s.first())
                            {
                                nested.extend(
                                    b.block(*condition).unwrap_or_default().iter().filter_map(
                                        |s| {
                                            if let HirStmt::Expr(e) = *s {
                                                Some(e)
                                            } else {
                                                None
                                            }
                                        },
                                    ),
                                );
                            }
                            nested.extend(b.block(inner).unwrap_or_default().iter().filter_map(
                                |s| match *s {
                                    HirStmt::Expr(e) => Some(e),
                                    _ => None,
                                },
                            ));
                        }
                        pending.push((inner, parent, nested, env.clone()));
                    }
                    _ => {}
                }
            }
        }
        for (&key, refs) in &edges {
            let mut todo = refs.iter().copied().collect::<Vec<_>>();
            let mut seen = BTreeSet::new();
            while let Some(dep) = todo.pop() {
                if dep == key {
                    self.resolver.error_owner(
                        self.owner,
                        "E216",
                        "cyclic component output dependency",
                    );
                    return;
                }
                if seen.insert(dep)
                    && let Some(next) = edges.get(&dep)
                {
                    todo.extend(next);
                }
            }
        }
    }
}
