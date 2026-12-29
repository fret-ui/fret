//! Track edited input paths and distinguish historical payloads from new values.
use super::*;
const INPUTS: &[&str] = &[
    "value",
    "text",
    "checked",
    "selected",
    "selection",
    "query",
    "page",
    "key",
    "keys",
];
fn path(b: &BodyHir, mut e: ExprId) -> Option<String> {
    let mut fields = Vec::new();
    loop {
        match *b.exprs().get(sema::unwrap_group(b, e))? {
            HirExpr::Ident(k) => {
                fields.push(b.text(k)?);
                fields.reverse();
                return Some(fields.join("."));
            }
            HirExpr::Field { base, field, .. } => {
                fields.push(b.text(field)?);
                e = base;
            }
            _ => return None,
        }
    }
}
fn stale(b: &BodyHir, e: ExprId, old: &str, history: bool) -> bool {
    let mut work = vec![e];
    while let Some(e) = work.pop() {
        for i in branches(b, e) {
            match b.exprs().get(i) {
                Some(HirExpr::Record(args) | HirExpr::Tuple(args)) => {
                    work.extend(args.get(b.args()).unwrap_or_default().iter().filter(|arg| {
                        !(history && matches!(**arg,HirArg::Named(k,_) if b.text(k)==Some("previous")))
                    }).filter_map(arg_value));
                }
                _ if path(b, i).as_deref() == Some(old) => return true,
                _ => {}
            }
        }
    }
    false
}
impl Walk<'_> {
    pub(super) fn edits(
        &mut self,
        node: &HirNode,
        callee: Option<&sema::ComponentContract>,
        r: &HirResolver<'_>,
    ) {
        let b = self.b;
        let Some(body) = sema::component::node_body_block(b, node).and_then(|a| b.block(a)) else {
            return;
        };
        for stmt in body {
            let HirStmt::Control(Control::On(_), block) = *stmt else {
                continue;
            };
            let Some(event) = block_name(b, block) else {
                continue;
            };
            if !matches!(event, "change" | "input" | "select" | "complete" | "submit") {
                continue;
            }
            let payload = callee.and_then(|c| c.events.get(event));
            if payload.is_some_and(|fs| {
                !fs.iter()
                    .any(|f| INPUTS.contains(&f.name.as_deref().unwrap_or("value")))
            }) || payload.is_none() && event == "submit"
            {
                continue;
            }
            let old = INPUTS
                .iter()
                .find_map(|k| sema::component::node_prop_expr(b, node, k))
                .and_then(|e| path(b, e))
                .unwrap_or_else(|| "value".into());
            let root = old.split('.').next();
            let parameter = b
                .params()
                .values()
                .iter()
                .any(|p| b.text(p.name) == root && p.inout.is_none());
            let shadowed = b.block(block).unwrap_or_default().iter().any(|s| {
                let HirStmt::Control(Control::Bind(_), a) = *s else {
                    return false;
                };
                b.block(a)
                    .unwrap_or_default()
                    .iter()
                    .any(|s| matches!(*s,HirStmt::Binder(k) if b.text(k)==root))
            });
            if !parameter || shadowed {
                continue;
            }
            let mut stack = vec![block];
            while let Some(a) = stack.pop() {
                for s in b.block(a).unwrap_or_default() {
                    match *s {
                        HirStmt::Control(
                            op @ (Control::Emit | Control::Set | Control::WriteIntent),
                            op_block,
                        ) => {
                            let fields = b.block(op_block).unwrap_or_default();
                            let emitted = fields.iter().find_map(|s| match *s {
                                HirStmt::Expr(e) => sema::body_path_string(b, e),
                                _ => None,
                            });
                            let signature = emitted.as_deref().and_then(|name| {
                                r.universe
                                    .component_contract(self.owner)?
                                    .events
                                    .get(name.trim_start_matches("self::"))
                            });
                            let args = fields.iter().filter_map(|s| {
                                if let HirStmt::Argument(h) = *s {
                                    b.args().get(h.index())
                                } else {
                                    None
                                }
                            });
                            for (index, arg) in args.enumerate() {
                                let label = match *arg {
                                    HirArg::Named(k, _) => b.text(k),
                                    _ => signature
                                        .and_then(|f| f.get(index))
                                        .and_then(|f| f.name.as_deref()),
                                };
                                if label != Some("previous")
                                    && let Some(e) = arg_value(arg)
                                    && stale(b, e, &old, op == Control::Emit)
                                {
                                    self.stale(e)
                                }
                            }
                            if op != Control::Emit
                                && let Some(e) = result(b, op_block)
                                && stale(b, e, &old, false)
                            {
                                self.stale(e)
                            }
                        }
                        HirStmt::Control(_, inner) => stack.push(inner),
                        _ => {}
                    }
                }
            }
        }
    }
    fn stale(&mut self, e: ExprId) {
        self.lint(e,"stale_change_prop_emit","bind and forward the event payload instead of the enclosing component's previous input");
    }
    pub(super) fn shadow_state(&mut self) {
        let b = self.b;
        for p in b.params().values().iter().filter(|p| p.inout.is_some()) {
            let (Some(default), Some(name)) = (p.state_initializer.or(p.default), b.text(p.name))
            else {
                continue;
            };
            for stmt in b.stmts() {
                let HirStmt::Declare(Declaration::State, a) = *stmt else {
                    continue;
                };
                let (Some(local), Some(init)) = (block_name(b, a), result(b, a)) else {
                    continue;
                };
                let refers = |e, k: &str| path(b, e).as_deref() == Some(k);
                if !refers(init, name) && b.exprs().get(init) != b.exprs().get(default) {
                    continue;
                }
                let pair = |x, y| refers(x, name) && refers(y, local);
                let fallback = |e: &HirExpr| matches!(*e,HirExpr::Binary{op:BinaryOp::Coalesce,lhs,rhs} if pair(lhs,rhs));
                let selected = |e: &HirExpr| matches!(*e,HirExpr::Ternary{then_expr,else_expr,..} if pair(then_expr,else_expr)||pair(else_expr,then_expr));
                let independent = |e| {
                    descendants(b, e)
                        .iter()
                        .any(|&e| refers(e, local) || refers(e, name))
                };
                let selection = |e| {
                    b.exprs()
                        .get(sema::unwrap_group(b, e))
                        .is_some_and(|e| fallback(e) || selected(e))
                };
                let separate_property = b.attrs().values().iter().any(
                    |a| matches!(*a,HirAttr::Property(_,e) if !selection(e) && independent(e)),
                );
                let separate_state=b.stmts().iter().any(|s|{
                    matches!(*s,HirStmt::Declare(Declaration::State,other) if other!=a && result(b,other).is_some_and(independent))
                });
                if separate_property || separate_state {
                    continue;
                }
                let set = b.stmts().iter().find_map(|s| {
                    let HirStmt::Control(Control::Set, a) = *s else {
                        return None;
                    };
                    let writes_local = b.block(a)?.iter().any(|x| {
                        let HirStmt::Control(Control::Place, z) = *x else {
                            return false;
                        };
                        block_name(b, z) == Some(local)
                            || result(b, z).is_some_and(|e| refers(e, local))
                    });
                    if writes_local { result(b, a) } else { None }
                });
                let intent = b.stmts().iter().find_map(|s| match *s {
                    HirStmt::Control(Control::WriteIntent, a) => result(b, a).or_else(|| {
                        b.block(a)?.iter().find_map(|x| match *x {
                            HirStmt::Argument(h) => arg_value(b.args().get(h.index())?),
                            _ => None,
                        })
                    }),
                    _ => None,
                });
                let selected = b.exprs().values().iter().any(selected);
                let fallback = b.exprs().values().iter().any(fallback);
                let guarded = selected
                    && b.stmts()
                        .iter()
                        .any(|s| matches!(s, HirStmt::Control(Control::If, _)));
                if selected && fallback
                    || set
                        .zip(intent)
                        .is_some_and(|(x, y)| guarded || b.exprs().get(x) == b.exprs().get(y))
                {
                    self.report.diagnostics.extend(Diagnostic::from_lint(self.levels,"W_REDUNDANT_INOUT_SHADOW_STATE",self.path,self.statement_span(stmt),format!("state '{local}' duplicates the fallback of defaulted inout '{name}'. Remove the state and read, forward, or write the inout directly")));
                }
            }
        }
    }
}
