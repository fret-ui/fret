//! Value paths shared by the component, token and layout checks.
use super::*;

pub(super) fn arg_value(a: &HirArg) -> Option<ExprId> {
    match *a {
        HirArg::Named(_, e) | HirArg::Value(e) | HirArg::Spread(e) | HirArg::Interpolate(e, _) => {
            Some(e)
        }
        _ => None,
    }
}
pub(super) fn block_name(b: &BodyHir, block: Block) -> Option<&str> {
    b.block(block)?.iter().find_map(|s| match *s {
        HirStmt::Binder(k) | HirStmt::Label(k) => b.text(k),
        HirStmt::Pattern(p) => match *b.patterns().get(p)? {
            HirPattern::Bind(k) => b.text(k),
            _ => None,
        },
        _ => None,
    })
}
pub(super) fn result(b: &BodyHir, block: Block) -> Option<ExprId> {
    b.block(block)?.iter().rev().find_map(|s| match *s {
        HirStmt::Expr(e) => Some(e),
        _ => None,
    })
}
pub(super) fn local_value(b: &BodyHir, name: &str) -> Option<ExprId> {
    b.stmts().iter().find_map(|s| match *s {
        HirStmt::Declare(Declaration::Let | Declaration::Computed, block)
            if block_name(b, block) == Some(name) =>
        {
            result(b, block)
        }
        _ => None,
    })
}
pub(super) fn branches(b: &BodyHir, e: ExprId) -> Vec<ExprId> {
    let mut out = Vec::new();
    let mut stack = vec![e];
    while let Some(id) = stack.pop() {
        let id = sema::unwrap_group(b, id);
        match b.exprs().get(id) {
            Some(&HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            }) => match b.exprs().get(sema::unwrap_group(b, cond)) {
                Some(HirExpr::Literal(Literal::Bool(v))) => {
                    stack.push(if *v { then_expr } else { else_expr })
                }
                _ => stack.extend([else_expr, then_expr]),
            },
            Some(&HirExpr::Match { arms, .. }) => stack.extend(
                b.block(arms)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|s| match *s {
                        HirStmt::ValueArm(a) => result(b, a),
                        _ => None,
                    }),
            ),
            Some(&HirExpr::Binary {
                op: BinaryOp::Coalesce,
                lhs,
                rhs,
            }) => stack.extend([rhs, lhs]),
            Some(&HirExpr::Block(a)) => stack.extend(result(b, a)),
            _ => out.push(id),
        }
    }
    out
}
pub(super) fn descendants(b: &BodyHir, e: ExprId) -> Vec<ExprId> {
    let mut out = Vec::new();
    let mut pending = vec![e];
    while let Some(id) = pending.pop() {
        out.push(id);
        match b.exprs().get(id) {
            Some(
                &HirExpr::Group(e)
                | &HirExpr::Unary { expr: e, .. }
                | &HirExpr::Field { base: e, .. },
            ) => pending.push(e),
            Some(&HirExpr::Binary { lhs, rhs, .. }) => pending.extend([lhs, rhs]),
            Some(&HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            }) => pending.extend([then_expr, else_expr]),
            Some(HirExpr::Match { .. } | HirExpr::Block(_)) => pending.extend(branches(b, id)),
            Some(
                &HirExpr::Call { args, .. }
                | &HirExpr::Tuple(args)
                | &HirExpr::Record(args)
                | &HirExpr::List(args)
                | &HirExpr::FmtString(args),
            ) => pending.extend(
                args.get(b.args())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(arg_value),
            ),
            _ => {}
        }
    }
    out
}
pub(super) fn numeric(b: &BodyHir, e: ExprId) -> Option<(f64, &str)> {
    match *b.exprs().get(sema::unwrap_group(b, e))? {
        HirExpr::Literal(Literal::Length(k) | Literal::Float(k) | Literal::Int(k)) => {
            let (n, u) = sema::split_numeric(b.text(k)?)?;
            Some((n.replace('_', "").parse().ok()?, u))
        }
        HirExpr::Unary { expr, op } => {
            let (n, u) = numeric(b, expr)?;
            Some((if op == UnaryOp::Negate { -n } else { n }, u))
        }
        _ => None,
    }
}
pub(super) fn body_nodes(b: &BodyHir, n: &HirNode) -> Vec<NodeId> {
    sema::component::node_body_block(b, n)
        .and_then(|s| b.block(s))
        .unwrap_or_default()
        .iter()
        .filter_map(|s| match *s {
            HirStmt::Node(id) => Some(id),
            _ => None,
        })
        .collect()
}
fn flow(r: &HirResolver<'_>, owner: OwnerId, name: &str, depth: u8) -> Option<&'static str> {
    if depth >= 8 {
        return None;
    }
    let (_, _, b) = r.universe.body(owner)?;
    let mut tracked = std::collections::BTreeSet::from([name]);
    let reads = |e, tracked: &std::collections::BTreeSet<&str>| {
        descendants(b,e).into_iter().any(|i|matches!(b.exprs().get(i),Some(HirExpr::Ident(k)) if b.text(*k).is_some_and(|n|tracked.contains(n))))
    };
    for s in b.stmts() {
        if let HirStmt::Declare(Declaration::Let, block) = *s
            && let Some(alias) = block_name(b, block)
            && result(b, block).is_some_and(|e| reads(e, &tracked))
        {
            tracked.insert(alias);
        }
    }
    let mut paint = false;
    for (id, a) in b.attrs().iter() {
        let HirAttr::Property(Some(k), e) = *a else {
            continue;
        };
        if !reads(e, &tracked) {
            continue;
        }
        let prop = b.text(k)?;
        if let Some(n) = b.nodes().values().iter().find(|n| {
            sema::component::node_actuals_block(b, n)
                .and_then(|a| b.block(a))
                .is_some_and(|stmts| stmts.contains(&HirStmt::Attr(id)))
        }) && let Some(sym) = r
            .universe
            .resolve(owner.file, &sema::nominal_name(b, n.tag)?)
            && r.universe
                .component_contract(sym.owner)
                .is_some_and(|c| c.parameters.contains_key(prop))
        {
            if let Some(k) = flow(r, sym.owner, prop, depth + 1) {
                return Some(k);
            }
            continue;
        }
        if prop == "font_size" {
            return Some("font_size");
        }
        if prop.starts_with("radius") {
            return Some("radius");
        }
        paint |= matches!(
            prop,
            "bg" | "color" | "skin" | "gradient" | "shadow" | "outline"
        ) || prop.contains("color")
            || prop.starts_with("border");
    }
    paint.then_some("color")
}
impl Walk<'_> {
    pub(super) fn param_value<T: BodyRecord + Mapped>(
        &mut self,
        id: Handle<T>,
        owner: OwnerId,
        name: &str,
        e: ExprId,
        r: &HirResolver<'_>,
    ) {
        if !descendants(self.b, e).iter().any(|&i| {
            matches!(
                self.b.exprs().get(i),
                Some(
                    HirExpr::Literal(Literal::Color(_) | Literal::Length(_)) | HirExpr::Call { .. }
                )
            )
        }) {
            return;
        }
        let Some((_, _, callee)) = r.universe.body(owner) else {
            return;
        };
        if owner != self.owner {
            let color = |ty| matches!(callee.types().get(ty),Some(HirType::Named{path,..}) if sema::nominal_name(callee,*path).as_deref()==Some("Color"));
            if !callee
                .params()
                .values()
                .iter()
                .any(|p| callee.text(p.name) == Some(name) && p.ty.is_some_and(color))
                || callee
                    .stmts()
                    .iter()
                    .any(|s| matches!(*s, HirStmt::Declare(Declaration::Event, _)))
                    && callee.types().iter().filter(|(t, _)| color(*t)).count() > 1
            {
                return;
            }
        }
        if let Some(prop) = flow(r, owner, name, 0) {
            self.design_value(id, prop, e)
        }
    }
    pub(super) fn design_value<T: BodyRecord + Mapped>(
        &mut self,
        id: Handle<T>,
        name: &str,
        e: ExprId,
    ) {
        let b = self.b;
        let values = descendants(b, e);
        if values.iter().any(|&v| match b.exprs().get(v) {
            Some(&HirExpr::Literal(Literal::Color(k))) => b
                .text(k)
                .and_then(sema::parse_color_literal)
                .is_some_and(|c| c[3] != 0),
            Some(&HirExpr::Call { callee, args }) => {
                sema::body_path_string(b, callee).is_some_and(|n| {
                    matches!(n.as_str(), "oklch" | "linear_rgba" | "srgba")
                        && self
                            .inputs
                            .scopes
                            .get(&self.owner.file)
                            .is_none_or(|s| s.resolve(&n).is_none())
                        && args.get(b.args()).is_some_and(|a| {
                            !a.is_empty()
                                && a.iter()
                                    .all(|arg| arg_value(arg).and_then(|e| numeric(b, e)).is_some())
                                && a.get(3)
                                    .and_then(arg_value)
                                    .and_then(|e| numeric(b, e))
                                    .is_none_or(|(n, _)| n != 0.)
                        })
                })
            }
            _ => false,
        }) {
            self.lint(
                id,
                "no_raw_color",
                "use a color token for component and skin paint",
            );
        }
        if values.iter().any(|&v| {
            numeric(b, v).is_some_and(|(n, u)| {
                matches!(u, "dp" | "px" | "rem" | "vw" | "vh" | "vmin" | "vmax")
                    && (n != 0. || name == "font_size")
            })
        }) {
            if name == "font_size" {
                self.lint(
                    id,
                    "no_raw_font_size",
                    "use a typography token for font_size",
                );
            }
            if name == "radius" || name.starts_with("radius_") {
                self.lint(
                    id,
                    "no_raw_radius",
                    "use a radius token or zero for corner geometry",
                );
            }
        }
    }
}

pub(super) fn part<'a>(b: &'a BodyHir, n: &HirNode) -> Option<&'a str> {
    sema::component::structure::node_items(b, n)
        .find_map(|s| {
            let HirStmt::Attach(id) = s else {
                return None;
            };
            Some(b.attachments().get(id)?.wire?.spec()?.name)
        })
        .or_else(|| {
            b.block(n.children)?.iter().find_map(|s| {
                if let HirStmt::Part(h) = *s {
                    b.text(b.parts().get(h)?.name)
                } else {
                    None
                }
            })
        })
}
pub(super) fn is_root(b: &BodyHir, id: NodeId) -> bool {
    sema::component::component_body_block(b)
        .and_then(|a| b.block(a))
        .is_some_and(|s| s.contains(&HirStmt::Node(id)))
}

pub(super) fn first_arg(b: &BodyHir, n: &HirNode) -> Option<ExprId> {
    b.block(sema::component::node_actuals_block(b, n)?)?
        .iter()
        .find_map(|s| match *s {
            HirStmt::Attr(h) => match *b.attrs().get(h)? {
                HirAttr::Property(None, e) => Some(e),
                _ => None,
            },
            _ => None,
        })
}
pub(super) fn root_node(b: &BodyHir) -> Option<&HirNode> {
    b.block(sema::component::component_body_block(b)?)?
        .iter()
        .find_map(|s| {
            if let HirStmt::Node(h) = *s {
                b.nodes().get(h)
            } else {
                None
            }
        })
}
pub(super) struct Effective<'a> {
    pub tag: String,
    pub styles: Styles<'a>,
}
// Apply wrapper defaults and locks in the order in which the root spread was authored.
pub(super) fn effective_node<'a>(
    u: &sema::SemaUniverse<'a>,
    mut owner: OwnerId,
    b: &'a BodyHir,
    n: &HirNode,
) -> Effective<'a> {
    let mut tag = sema::nominal_name(b, n.tag).unwrap_or_default();
    let mut styles = Styles::collect(
        u,
        owner,
        b,
        n.children,
        sema::component::node_prop_expr(b, n, "skin"),
    );
    for _ in 0..12 {
        let Some(sym) = u.resolve(owner.file, &tag) else {
            break;
        };
        if sym.kind != ItemKind::Component {
            break;
        }
        owner = sym.owner;
        let Some((_, _, b)) = u.body(owner) else {
            break;
        };
        let Some(n) = root_node(b) else { break };
        let mut inner = Styles::collect(
            u,
            owner,
            b,
            n.children,
            sema::component::node_prop_expr(b, n, "skin"),
        );
        if let Some(spread) = sema::component::node_actuals_block(b, n)
            .and_then(|a| b.block(a))
            .and_then(|args| {
                args.iter().find_map(|s| match *s {
                    HirStmt::Attr(h) if matches!(b.attrs().get(h), Some(HirAttr::Spread(_))) => {
                        Some(h.index())
                    }
                    _ => None,
                })
            })
        {
            let i = inner
                .props
                .iter()
                .position(|p| p.val.owner == owner && p.id.index() > spread)
                .unwrap_or(inner.props.len());
            inner.props.splice(i..i, styles.props);
        }
        styles = inner;
        tag = sema::nominal_name(b, n.tag).unwrap_or_default();
    }
    Effective { tag, styles }
}

pub(super) fn forwards_props(b: &BodyHir, n: &HirNode) -> bool {
    sema::component::node_actuals_block(b, n)
        .and_then(|a| b.block(a))
        .is_some_and(|args| {
            args.iter().any(|s| {
                let HirStmt::Attr(h) = *s else { return false };
                matches!(b.attrs().get(h), Some(HirAttr::Spread(_)))
            })
        })
}
