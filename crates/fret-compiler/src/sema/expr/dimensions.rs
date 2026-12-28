//! Result provenance for the scalar VM and the single-level Size constructor.
use super::*;
use crate::hir::BinaryOp as Op;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape<'a> {
    Unit(&'a str),
    // A linear sum or a choice between different units can be compared, but
    // cannot supply a statically commensurable quotient or deferred selection.
    Linear,
    // External inputs have no static unit. Keep the VM's checked conversion
    // for dynamic unit probes (including nullable quotients).
    Dynamic,
    Scalar,
    Scale,
    Scaled(&'a str),
    Atom,
    Null,
    Invalid,
}

use Shape::*;
impl Shape<'_> {
    fn length(self) -> bool {
        matches!(self, Unit(_) | Scaled(_) | Linear | Dynamic)
    }
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Null, x) | (x, Null) => x,
            (a, b) if a == b => a,
            (Atom, x) | (x, Atom) if x.length() => Atom,
            (Scaled(a), Unit(b)) | (Unit(b), Scaled(a)) if a == b => Scaled(a),
            (a, b) if a.length() && b.length() => Linear,
            _ => Invalid,
        }
    }
}

struct Proof<'a, 'b> {
    checker: &'b ExprChecker<'a>,
    size: bool,
    quotient: bool,
    owner: OwnerId,
    body: &'a BodyHir,
    env: &'b LocalEnv,
    params: BTreeMap<&'a str, Shape<'a>>,
    memo: BTreeMap<ExprId, Shape<'a>>,
}

impl<'a, 'b> Proof<'a, 'b> {
    fn new(checker: &'b ExprChecker<'a>, env: &'b LocalEnv) -> Self {
        Self {
            checker,
            size: false,
            quotient: false,
            owner: checker.owner,
            body: checker.body,
            env,
            params: BTreeMap::new(),
            memo: BTreeMap::new(),
        }
    }

    fn shape(&mut self, id: ExprId, depth: usize) -> Shape<'a> {
        let id = unwrap_group(self.body, id);
        if let Some(&shape) = self.memo.get(&id) {
            return shape;
        }
        // Stop cyclic aliases and recursive declarations even on invalid HIR.
        if depth == 0 {
            return Invalid;
        }
        self.memo.insert(id, Invalid);
        let shape = self.compute(id, depth - 1).unwrap_or(Invalid);
        self.memo.insert(id, shape);
        shape
    }

    fn compute(&mut self, id: ExprId, depth: usize) -> Option<Shape<'a>> {
        let b = self.body;
        let local = self.owner == self.checker.owner;
        let ty = local
            .then(|| self.checker.operand_types[id.index()])
            .flatten();
        if self.size && local {
            let types = &self.checker.resolver.types;
            if self.checker.expr_types[id.index()].is_some_and(|t| {
                matches!(
                    types.as_primitive(types.strip_option(t)),
                    Some(PrimitiveType::Length | PrimitiveType::NonPercentLength)
                )
            }) {
                return Some(Atom);
            }
        }
        if ty.is_some_and(PrimitiveType::is_ordinary_numeric) {
            return Some(if domains::number(b, id).is_some() {
                Scalar
            } else {
                Scale
            });
        }
        Some(match *b.exprs().get(id)? {
            HirExpr::Literal(Literal::Null) => Null,
            HirExpr::Literal(_) => match domains::number(b, id)? {
                (_, "%") if self.size => Atom,
                (_, "%") => Invalid,
                (_, "fr") => Atom,
                (_, "")
                    if matches!(
                        ty,
                        Some(PrimitiveType::Length | PrimitiveType::NonPercentLength)
                    ) =>
                {
                    Unit("px")
                }
                (_, "") => Scalar,
                (_, unit) => Unit(unit),
            },
            HirExpr::DotMember { .. } if matches!(dot_member_name(b, id), Some("fit" | "fill")) => {
                Atom
            }
            HirExpr::Unary { expr, .. } => self.shape(expr, depth),
            HirExpr::Binary { op, lhs, rhs } => {
                let a = self.shape(lhs, depth);
                let b = self.shape(rhs, depth);
                match (op, a, b) {
                    (Op::Multiply, Scale, Unit(u))
                    | (Op::Multiply | Op::Divide, Unit(u), Scale) => Scaled(u),
                    (Op::Multiply, Scalar | Scale, x)
                    | (Op::Multiply | Op::Divide, x, Scalar | Scale) => x,
                    (Op::Coalesce, Dynamic, x) if x.length() => x,
                    (Op::Add | Op::Subtract | Op::Coalesce, _, _) => a.join(b),
                    _ => Invalid,
                }
            }
            HirExpr::Ternary { .. } | HirExpr::Match { .. } => domains::branches(b, id)
                .into_iter()
                .map(|v| self.shape(v, depth))
                .reduce(Shape::join)?,
            HirExpr::Block(block) => {
                let HirStmt::Expr(value) = *b.block(block)?.last()? else {
                    return None;
                };
                self.shape(value, depth)
            }
            // The VM checks live theme overrides against the same unit rules.
            HirExpr::TokenRef(..) => {
                match self.checker.token_units.get(&id).copied().filter(|_| local) {
                    Some("%") => Invalid,
                    Some("fr") => Atom,
                    Some(unit) => Unit(unit),
                    None if self.size => Invalid,
                    None => Dynamic,
                }
            }
            HirExpr::Field { base, field, .. } => {
                let name = b.text(field)?;
                if body_path_string(b, base).as_deref() == Some("container") {
                    return Some(Unit("px"));
                }
                self.project(base, Some(name), depth)?
            }
            HirExpr::Index { base, index, .. } => {
                let index = domains::integer(b, index, self.env).map(|i| i.to_string());
                self.project(base, index.as_deref(), depth)?
            }
            HirExpr::Ident(_) | HirExpr::Path(_) | HirExpr::Call { .. } => {
                let (callee, args) = match *b.exprs().get(id)? {
                    HirExpr::Call { callee, args } => (callee, args.get(b.args())?),
                    _ => (id, &[][..]),
                };
                let name = body_path_string(b, callee)?;
                if callee == id {
                    if let Some(&shape) = self.params.get(name.as_str()) {
                        return Some(shape);
                    }
                    if let Some(&init) = self.env.immutable.get(&name) {
                        return Some(self.shape(init, depth));
                    }
                    if self.env.locals.contains_key(&name) {
                        return Some(if self.size { Invalid } else { Dynamic });
                    }
                }
                if let Some(symbol) = self.checker.universe.resolve(self.owner.file, &name) {
                    if matches!(
                        symbol.kind,
                        ItemKind::Extern | ItemKind::State | ItemKind::Context
                    ) {
                        return (!self.size).then_some(Dynamic);
                    }
                    let (_, _, body) = self.checker.universe.body(symbol.owner)?;
                    let result = body.block(body.root().fields)?.iter().find_map(|s| {
                        if let HirStmt::Expr(v) = *s {
                            Some(v)
                        } else {
                            None
                        }
                    })?;
                    let mut params = BTreeMap::new();
                    for (i, param) in extract_fn_params(body).iter().enumerate() {
                        let key = body.text(param.name)?;
                        let value = args.iter().enumerate().find_map(|(j, a)| match *a {
                            HirArg::Named(k, v) if b.text(k) == Some(key) => Some(v),
                            HirArg::Value(v) if i == j => Some(v),
                            _ => None,
                        });
                        if let Some(v) = value {
                            params.insert(key, self.shape(v, depth));
                        }
                    }
                    let mut sub = Proof {
                        checker: self.checker,
                        size: self.size,
                        quotient: self.quotient,
                        owner: symbol.owner,
                        body,
                        env: &LocalEnv::default(),
                        params,
                        memo: BTreeMap::new(),
                    };
                    return Some(sub.shape(result, depth));
                }
                match name.as_str() {
                    "fr" => Atom,
                    "pct" if self.size => Atom,
                    "clamp" if self.size => Invalid,
                    "abs" | "min" | "max" | "clamp" | "lerp" | "remap" => {
                        let outputs = match name.as_str() {
                            "lerp" => args.get(..2)?,
                            "remap" => args.get(3..)?,
                            _ => args,
                        };
                        let quotient = self.quotient;
                        let shape = outputs
                            .iter()
                            .map(|a| match *a {
                                HirArg::Value(v) => self.shape(v, depth),
                                _ => Invalid,
                            })
                            .reduce(|a, b| match (a, b) {
                                (Dynamic | Scaled(_), x) | (x, Dynamic | Scaled(_))
                                    if !quotient && x.length() =>
                                {
                                    Dynamic
                                }
                                _ => a.join(b),
                            })?;
                        // Container conditions are evaluated with layout metrics. Mixed-unit
                        // selections there resolve immediately and can be compared as pixels.
                        if matches!(shape, Unit(_) | Scaled(_) | Scalar | Dynamic)
                            || (self.env.container_query && !self.quotient
                                || matches!(name.as_str(), "abs" | "lerp" | "remap"))
                                && shape == Linear
                        {
                            shape
                        } else {
                            Invalid
                        }
                    }
                    _ => Invalid,
                }
            }
            _ => Invalid,
        })
    }

    fn project(&mut self, base: ExprId, key: Option<&str>, depth: usize) -> Option<Shape<'a>> {
        let b = self.body;
        let mut result = Null;
        for source in domains::leaves(b, base, self.env) {
            let args = match *b.exprs().get(source)? {
                HirExpr::Record(args) | HirExpr::List(args) | HirExpr::Tuple(args) => {
                    args.get(b.args())?
                }
                HirExpr::Ident(_) | HirExpr::Field { .. } if !self.size => {
                    result = result.join(Dynamic);
                    continue;
                }
                _ => return None,
            };
            let mut selected = None;
            for (i, arg) in args.iter().enumerate() {
                match *arg {
                    HirArg::Named(k, v) if b.text(k) == key => {
                        selected = Some(self.shape(v, depth))
                    }
                    HirArg::Value(v) if key.is_none_or(|s| s.parse::<usize>() == Ok(i)) => {
                        selected = Some(selected.unwrap_or(Null).join(self.shape(v, depth)))
                    }
                    HirArg::Spread(_) => selected = None,
                    _ => {}
                }
            }
            result = result.join(selected?);
        }
        Some(result)
    }
}

impl ExprChecker<'_> {
    pub(super) fn valid_length_pair(
        &self,
        lhs: ExprId,
        rhs: ExprId,
        env: &LocalEnv,
        divide: bool,
    ) -> bool {
        let mut proof = Proof::new(self, env);
        proof.quotient = divide;
        let a = proof.shape(lhs, 64);
        let b = proof.shape(rhs, 64);
        if divide {
            matches!(
                (a, b),
                (Unit(_) | Scaled(_), Dynamic) | (Dynamic, Unit(_) | Scaled(_))
            ) || matches!((a,b),(Unit(x) | Scaled(x),Unit(y) | Scaled(y)) if x==y)
        } else {
            a.length() && b.length()
        }
    }
    pub(super) fn simple_size(&self, e: ExprId, env: &LocalEnv) -> bool {
        let mut proof = Proof::new(self, env);
        proof.size = true;
        let shape = proof.shape(e, 64);
        shape == Atom || shape.length()
    }
    pub(super) fn one_fr(&self, e: ExprId, env: &LocalEnv) -> bool {
        let b = self.body;
        let values = domains::leaves(b, e, env);
        !values.is_empty()
            && values.into_iter().all(|value| {
                let Some(HirExpr::Call { callee, args }) = b.exprs().get(value) else {
                    return matches!(domains::number(b, value), Some((1.0, "fr")));
                };
                if body_path_string(b, *callee).as_deref() != Some("fr")
                    || matches!(
                        self.binding_targets.get(&value.index()),
                        Some(BindingTarget::Declaration(..))
                    )
                {
                    return false;
                }
                let Some([HirArg::Value(n)]) = args.get(b.args()) else {
                    return false;
                };
                domains::number(b, *n) == Some((1., ""))
            })
    }
}
