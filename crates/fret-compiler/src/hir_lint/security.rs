//! Security and type ergonomics checks use the precomputed expression types.
use super::*;
use sema::{TypeKind, types::NominalKind};
impl Walk<'_> {
    pub(super) fn security(&mut self, r: &mut HirResolver<'_>) {
        let b = self.b;
        let Some(typed) = self.inputs.typed.get(&self.owner) else {
            return;
        };
        let mut channels = std::collections::BTreeSet::new();
        for attr in b.attrs().values() {
            if let HirAttr::Binding(_, BindOp::Forward, items) = *attr {
                for s in b.block(items).unwrap_or_default() {
                    if let HirStmt::Expr(e) = *s {
                        channels.insert(e);
                    }
                }
            }
        }
        let label = |e: ExprId| {
            typed
                .expr_type_labels
                .get(e.index())
                .and_then(Option::as_deref)
        };
        let nonnull =
            |e| label(e).is_some_and(|n| !n.ends_with('?') && !n.starts_with('<') && n != "null");
        for (t, ty) in b.types().iter() {
            if let HirType::Named { path, .. } = *ty
                && sema::nominal_name(b, path).as_deref() == Some("Secret")
                && let Ok(wrapper) = r.resolve_hir_type(self.owner, b, t, &BTreeMap::new())
                && let Some(inner) = r.types.secret_inner(wrapper)
                && let TypeKind::Nominal(def) = r.types.get(r.types.strip_option(inner))
                && def.kind == NominalKind::Struct
                && def.members.len() > 1
            {
                self.lint(
                    t,
                    "overbroad_secret_struct",
                    "declare Secret on individual fields when the other fields can stay public",
                );
            }
        }
        self.precision(typed);
        for (id, &e) in b.exprs().iter() {
            let redundant = match e {
                HirExpr::Binary {
                    op: BinaryOp::Coalesce,
                    lhs,
                    ..
                } if !channels.contains(&id) && nonnull(lhs) => Some("left operand cannot be null"),
                HirExpr::Field {
                    base,
                    optional: true,
                    ..
                } if nonnull(base) => Some("receiver cannot be null"),
                HirExpr::Index {
                    base,
                    optional: true,
                    ..
                } if nonnull(base) => Some("list cannot be null"),
                HirExpr::Call { callee, args }
                    if sema::body_path_string(b, callee).as_deref() == Some("secret") =>
                {
                    if let Some([HirArg::Value(value)]) = args.get(b.args())
                        && label(*value).is_some_and(|ty| ty.starts_with("Secret<"))
                    {
                        self.lint(
                            id,
                            "redundant_secret_wrap",
                            "the value is already outer-secret",
                        );
                    }
                    None
                }
                _ => None,
            };
            if let Some(msg) = redundant {
                self.lint(id, "redundant_coalesce_or_opt_chain", msg);
            }
        }
        for stmt in b.stmts() {
            if let HirStmt::Control(Control::Match, arms) = *stmt {
                self.arms(arms);
            }
        }
        for expr in b.exprs().values() {
            if let HirExpr::Match { arms, .. } = *expr {
                self.arms(arms);
            }
        }
    }
    fn arms(&mut self, arms: Block) {
        let b = self.b;
        let mut seen = std::collections::HashSet::new();
        let mut seen_variants = std::collections::BTreeSet::new();
        let mut complete = false;
        for &stmt in b.block(arms).unwrap_or_default() {
            let (HirStmt::Control(Control::Arm, arm) | HirStmt::ValueArm(arm)) = stmt else {
                continue;
            };
            for &st in b.block(arm).unwrap_or_default() {
                let HirStmt::Pattern(p) = st else { continue };
                let Some(pattern) = b.patterns().get(p) else {
                    continue;
                };
                if complete
                    || !matches!(pattern, HirPattern::Bind(_) | HirPattern::Error)
                        && !seen.insert(*pattern)
                {
                    self.lint(
                        p,
                        "unreachable_match_arm",
                        "an earlier pattern already covers this arm",
                    );
                }
                complete |= matches!(pattern, HirPattern::Bind(_));
                if let HirPattern::Variant(path, payload, _) = *pattern {
                    let name = sema::dot_member_name(b, path)
                        .map(str::to_owned)
                        .or_else(|| sema::body_path_string(b, path));
                    let Some(name) = name else { continue };
                    let covered = seen_variants.contains(&name);
                    if b.block(payload)
                        .unwrap_or_default()
                        .iter()
                        .all(|s| match *s {
                            HirStmt::Pattern(id) => matches!(
                                b.patterns().get(id),
                                Some(HirPattern::Bind(_) | HirPattern::Rest)
                            ),
                            _ => true,
                        })
                    {
                        seen_variants.insert(name);
                    }
                    if covered {
                        self.lint(
                            p,
                            "unreachable_match_arm",
                            "an earlier pattern already covers this arm",
                        );
                    }
                }
            }
        }
    }
}

const PRECISION: &str = "int_to_number_precision_loss";
const LOSS: &str = "integer outside the exact range of Number (±2^53) may round during promotion";
fn large(b: &BodyHir, k: Symbol) -> bool {
    b.text(k)
        .and_then(|s| s.replace('_', "").parse::<u128>().ok())
        .is_some_and(|n| n > 1 << 53)
}
impl Walk<'_> {
    fn precision(&mut self, t: &sema::TypedBody) {
        let b = self.b;
        let number = |e: ExprId| {
            t.expr_type_labels
                .get(e.index())
                .and_then(Option::as_deref)
                .is_some_and(|s| matches!(s, "Number" | "Secret<Number>"))
        };
        let mut work = Vec::new();
        for stmt in b.stmts() {
            if let HirStmt::Declare(
                Declaration::Let | Declaration::State | Declaration::Computed,
                a,
            ) = *stmt
                && let Some(e) = result(b, a)
                && number_type(b, a)
            {
                work.push(e)
            }
        }
        for (id, e) in b.exprs().iter() {
            if number(id) {
                work.push(id)
            }
            match *e {
                HirExpr::Match { input, arms } if number(input) => {
                    for s in b.block(arms).unwrap_or_default() {
                        if let HirStmt::ValueArm(a) = *s {
                            for stmt in b.block(a).unwrap_or_default() {
                                if let HirStmt::Pattern(p) = *stmt
                                    && let Some(&HirPattern::Literal(Literal::Int(k), _)) =
                                        b.patterns().get(p)
                                    && large(b, k)
                                {
                                    self.lint(p, PRECISION, LOSS);
                                }
                            }
                        }
                    }
                }
                HirExpr::Call { callee, args } => {
                    let name = sema::body_path_string(b, callee).unwrap_or_default();
                    let args = args.get(b.args()).unwrap_or_default();
                    if name == "oklch" {
                        work.extend(args.iter().filter_map(arg_value));
                    }
                    if name == "clamp"
                        && let [lo, _, hi] = args
                    {
                        let integer = |a: &HirArg| match *b.exprs().get(arg_value(a)?)? {
                            HirExpr::Literal(Literal::Int(k)) => {
                                b.text(k)?.replace('_', "").parse::<i128>().ok()
                            }
                            _ => None,
                        };
                        if integer(lo).zip(integer(hi)).is_some_and(|(l, h)| l > h) {
                            self.report.diagnostics.push(Diagnostic::error(
                                "E215",
                                self.path,
                                sema::checked_span(self.snapshot, self.owner, id),
                                "clamp minimum exceeds maximum",
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        while let Some(id) = work.pop() {
            if !seen.insert(id) {
                continue;
            }
            match b.exprs().get(id) {
                Some(&HirExpr::Literal(Literal::Int(k) | Literal::U64(k))) if large(b, k) => {
                    self.lint(id, PRECISION, LOSS)
                }
                Some(&HirExpr::Ident(k)) => work.extend(b.text(k).and_then(|n| local_value(b, n))),
                Some(&HirExpr::Unary { expr, .. } | &HirExpr::Group(expr)) => work.push(expr),
                Some(&HirExpr::Binary { lhs, rhs, .. }) => work.extend([lhs, rhs]),
                Some(HirExpr::Ternary { .. } | HirExpr::Match { .. } | HirExpr::Block(_)) => {
                    work.extend(branches(b, id))
                }
                _ => {}
            }
        }
    }
}

fn number_type(b: &BodyHir, a: Block) -> bool {
    b.block(a).unwrap_or_default().iter().any(|s| {
        let HirStmt::Type(h) = *s else { return false };
        let Some(&HirType::Named { path, args, .. }) = b.types().get(h) else {
            return false;
        };
        match sema::nominal_name(b, path).as_deref() {
            Some("Number") => true,
            Some("Secret") => number_type(b, args),
            _ => false,
        }
    })
}
