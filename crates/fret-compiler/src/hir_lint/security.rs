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
        self.precision(typed, r);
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
                let input = b
                    .block(arms)
                    .and_then(|s| s.first())
                    .and_then(|s| match *s {
                        HirStmt::Expr(e) => label(e),
                        _ => None,
                    });
                self.arms(arms, input == Some("Bool"));
            }
        }
        for expr in b.exprs().values() {
            if let HirExpr::Match { arms, input } = *expr {
                self.arms(arms, label(input) == Some("Bool"));
            }
        }
    }
    fn arms(&mut self, arms: Block, is_bool: bool) {
        let b = self.b;
        let mut seen = std::collections::BTreeSet::new();
        let mut variants = std::collections::BTreeSet::new();
        let mut bools = [false; 2];
        let mut complete = false;
        for &stmt in b.block(arms).unwrap_or_default() {
            let (HirStmt::Control(Control::Arm, arm) | HirStmt::ValueArm(arm)) = stmt else {
                continue;
            };
            let mut pending = patterns(b, arm).rev().collect::<Vec<_>>();
            while let Some(p) = pending.pop() {
                let Some(&pattern) = b.patterns().get(p) else {
                    continue;
                };
                if let HirPattern::Alternative(block) = pattern {
                    pending.extend(patterns(b, block).rev());
                    continue;
                }
                let mut covered = complete;
                if let Some(key) = pattern_key(b, p) {
                    covered |= !seen.insert(key);
                }
                match pattern {
                    HirPattern::Bind(_) => complete = true,
                    HirPattern::Literal(Literal::Bool(v), _) => {
                        if v {
                            bools[1] = true;
                        } else {
                            bools[0] = true;
                        }
                        complete |= is_bool && bools == [true; 2];
                    }
                    HirPattern::Variant(path, payload, _) => {
                        if let Some(name) = variant_name(b, path) {
                            covered |= variants.contains(&name);
                            if patterns(b, payload).all(|p| wildcard(b, p)) {
                                variants.insert(name);
                            }
                        }
                    }
                    _ => {}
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

fn patterns(b: &BodyHir, block: Block) -> impl DoubleEndedIterator<Item = Handle<HirPattern>> + '_ {
    b.block(block)
        .unwrap_or_default()
        .iter()
        .filter_map(|s| match *s {
            HirStmt::Pattern(p) => Some(p),
            _ => None,
        })
}
fn wildcard(b: &BodyHir, id: Handle<HirPattern>) -> bool {
    match b.patterns().get(id) {
        Some(HirPattern::Bind(_) | HirPattern::Rest) => true,
        Some(HirPattern::Named(_, p)) => wildcard(b, *p),
        _ => false,
    }
}
fn variant_name(b: &BodyHir, path: ExprId) -> Option<String> {
    let name = sema::dot_member_name(b, path)
        .map(str::to_owned)
        .or_else(|| sema::body_path_string(b, path))?;
    Some(name.rsplit("::").next()?.to_owned())
}
#[derive(Eq, PartialEq, Ord, PartialOrd)]
enum PatternKey {
    Any,
    Literal(String),
    Tuple(Vec<Self>),
    Variant(String, Vec<Self>),
    Named(String, Box<Self>),
}
fn pattern_key(b: &BodyHir, id: Handle<HirPattern>) -> Option<PatternKey> {
    let children = |a| {
        patterns(b, a)
            .map(|p| pattern_key(b, p))
            .collect::<Option<Vec<_>>>()
    };
    Some(match *b.patterns().get(id)? {
        HirPattern::Bind(_) | HirPattern::Rest => PatternKey::Any,
        HirPattern::Named(k, p) => {
            PatternKey::Named(b.text(k)?.into(), Box::new(pattern_key(b, p)?))
        }
        HirPattern::Tuple(a) => PatternKey::Tuple(children(a)?),
        HirPattern::Variant(path, a, _) => {
            PatternKey::Variant(variant_name(b, path)?, children(a)?)
        }
        HirPattern::Literal(l, negative) => PatternKey::Literal(match l {
            Literal::Bool(v) => v.to_string(),
            Literal::Null => "null".into(),
            Literal::Str(k) | Literal::RawStr(k) => {
                format!("str:{}", sema::decode_literal_string(b.text(k)?)?)
            }
            Literal::Int(k)
            | Literal::U64(k)
            | Literal::Float(k)
            | Literal::Length(k)
            | Literal::Color(k) => format!("{negative}:{}", b.text(k)?.replace('_', "")),
        }),
        _ => return None,
    })
}

const PRECISION: &str = "int_to_number_precision_loss";
const LOSS: &str = "integer outside the exact range of Number (±2^53) may round during promotion";
fn large(b: &BodyHir, k: Symbol) -> bool {
    b.text(k)
        .and_then(|s| s.replace('_', "").parse::<u128>().ok())
        .is_some_and(|n| n > 1 << 53)
}
impl Walk<'_> {
    fn precision(&mut self, t: &sema::TypedBody, resolver: &HirResolver<'_>) {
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
                    if name == "oklch"
                        || resolver
                            .universe
                            .math_intrinsic(self.owner.file, &name)
                            .is_some()
                    {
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
