//! Result provenance for the scalar VM and the single-level Size constructor.
use super::*;
use crate::hir::BinaryOp as Op;
use rustc_hash::FxHashMap;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Projection<'a> {
    Field(&'a str),
    Index(Option<i64>),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Mode {
    Comparison,
    Quotient,
    Size,
    NonPercent,
    LineHeight,
}

type Arguments<'a> = Rc<BTreeMap<&'a str, Shape<'a>>>;
#[derive(Clone, PartialEq, Eq, Hash)]
struct State<'a> {
    owner: OwnerId,
    expr: ExprId,
    mode: Mode,
    args: Arguments<'a>,
    path: usize,
}

// One mode per proof. Both operands and every call frame share the budget.
#[derive(Default)]
struct Work<'a> {
    steps: usize,
    // Zero is empty. Interned tails give equal selector paths equal memo keys.
    paths: Vec<(usize, Projection<'a>)>,
    path_ids: FxHashMap<(usize, Projection<'a>), usize>,
    memo: FxHashMap<State<'a>, Shape<'a>>,
}

struct Proof<'a, 'b> {
    checker: &'b ExprChecker<'a>,
    mode: Mode,
    owner: OwnerId,
    body: &'a BodyHir,
    env: &'b LocalEnv,
    empty: LocalEnv,
    in_call: bool,
    params: Arguments<'a>,
    work: &'b mut Work<'a>,
}

impl<'a, 'b> Proof<'a, 'b> {
    fn new(
        checker: &'b ExprChecker<'a>,
        env: &'b LocalEnv,
        work: &'b mut Work<'a>,
        mode: Mode,
    ) -> Self {
        Self {
            checker,
            mode,
            owner: checker.owner,
            body: checker.body,
            env,
            empty: LocalEnv::default(),
            in_call: false,
            params: Default::default(),
            work,
        }
    }

    fn shape(&mut self, id: ExprId, depth: usize) -> Shape<'a> {
        crate::hir::worklist::run(
            self,
            (id, 0, depth),
            async |mut frame, (id, path, depth)| frame.reduce(id, path, depth).await,
        )
    }
    fn scope(&self) -> &LocalEnv {
        if self.in_call { &self.empty } else { self.env }
    }
}

type ProofFrame<'s, 'c, 'a, 'b> =
    crate::hir::worklist::Frame<'s, 'c, Proof<'a, 'b>, (ExprId, usize, usize), Shape<'a>>;
impl<'a> ProofFrame<'_, '_, 'a, '_> {
    async fn shape(&mut self, id: ExprId, depth: usize) -> Shape<'a> {
        self.child((id, 0, depth)).await
    }
    async fn select(
        &mut self,
        id: ExprId,
        parent: usize,
        key: Projection<'a>,
        depth: usize,
    ) -> Shape<'a> {
        let work = &mut *self.work;
        let path = *work.path_ids.entry((parent, key)).or_insert_with(|| {
            work.paths.push((parent, key));
            work.paths.len()
        });
        self.visit(id, path, depth).await
    }
    async fn visit(&mut self, id: ExprId, path: usize, depth: usize) -> Shape<'a> {
        self.child((id, path, depth)).await
    }

    async fn reduce(&mut self, id: ExprId, path: usize, depth: usize) -> Shape<'a> {
        // Charge every edge, including hits, so wide or recursive input cannot
        // bypass the budget by repeatedly requesting the same substitution.
        const MAX_STEPS: usize = 16_384;
        if self.work.steps >= MAX_STEPS {
            return Invalid;
        }
        self.work.steps += 1;
        let id = unwrap_group(self.body, id);
        let state = State {
            owner: self.owner,
            expr: id,
            mode: self.mode,
            args: self.params.clone(),
            path,
        };
        if let Some(&shape) = self.work.memo.get(&state) {
            return shape;
        }
        // Pending states fail closed on cycles. Also bound recursion that changes arguments.
        if depth == 0 {
            return Invalid;
        }
        #[cfg(test)]
        crate::MAX_PROOF_VISITS.set(crate::MAX_PROOF_VISITS.get().max(self.work.memo.len() + 1));
        self.work.memo.insert(state.clone(), Invalid);
        let shape = if path == 0 {
            self.compute(id, depth - 1).await
        } else {
            self.project(id, path, depth - 1).await
        }
        .unwrap_or(Invalid);
        self.work.memo.insert(state, shape);
        shape
    }

    async fn compute(&mut self, id: ExprId, depth: usize) -> Option<Shape<'a>> {
        let b = self.body;
        let local = self.owner == self.checker.owner;
        let ty = local
            .then(|| self.checker.operand_types[id.index()])
            .flatten();
        if self.mode == Mode::Size && local {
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
                (_, "%") if self.mode == Mode::Size => Atom,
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
            HirExpr::Unary { expr, .. } => self.shape(expr, depth).await,
            HirExpr::Binary { op, lhs, rhs } => {
                let a = self.shape(lhs, depth).await;
                let b = self.shape(rhs, depth).await;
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
            HirExpr::Ternary { .. } | HirExpr::Match { .. } => {
                let mut values = domains::branches(b, id).into_iter();
                let mut shape = self.shape(values.next()?, depth).await;
                for v in values {
                    shape = shape.join(self.shape(v, depth).await);
                }
                shape
            }
            HirExpr::Block(block) => {
                let HirStmt::Expr(value) = *b.block(block)?.last()? else {
                    return None;
                };
                self.shape(value, depth).await
            }
            // The VM checks live theme overrides against the same unit rules.
            HirExpr::TokenRef(..) => {
                match self.checker.token_units.get(&id).copied().filter(|_| local) {
                    Some("%") => Invalid,
                    Some("fr") => Atom,
                    Some(unit) => Unit(unit),
                    None if self.mode == Mode::Size => Invalid,
                    None => Dynamic,
                }
            }
            HirExpr::Field { base, field, .. } => {
                let name = b.text(field)?;
                if body_path_string(b, base).as_deref() == Some("container") {
                    return Some(Unit("px"));
                }
                self.select(base, 0, Projection::Field(name), depth).await
            }
            HirExpr::Index { base, index, .. } => {
                self.select(
                    base,
                    0,
                    Projection::Index(domains::integer(b, index, self.scope())),
                    depth,
                )
                .await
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
                    if let Some(&init) = self.scope().immutable.get(&name) {
                        return Some(self.shape(init, depth).await);
                    }
                    if let Some(binding) = self.scope().locals.get(&name) {
                        if self.mode == Mode::LineHeight && binding.is_param {
                            let types = &self.checker.resolver.types;
                            if types.as_primitive(types.strip_option(binding.ty))
                                == Some(PrimitiveType::Length)
                            {
                                return Some(Invalid);
                            }
                        }
                        return Some(if self.mode == Mode::Size {
                            Invalid
                        } else {
                            Dynamic
                        });
                    }
                }
                if let Some(symbol) = self.checker.universe.resolve(self.owner.file, &name) {
                    if matches!(
                        symbol.kind,
                        ItemKind::Extern | ItemKind::State | ItemKind::Context
                    ) {
                        return (self.mode != Mode::Size).then_some(Dynamic);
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
                            params.insert(key, self.shape(v, depth).await);
                        }
                    }
                    let caller = (self.owner, self.body, self.params.clone(), self.in_call);
                    self.owner = symbol.owner;
                    self.body = body;
                    self.params = Rc::new(params);
                    self.in_call = true;
                    let value = self.shape(result, depth).await;
                    (self.owner, self.body, self.params, self.in_call) = caller;
                    return Some(value);
                }
                match name.as_str() {
                    "calc" => match args {
                        [HirArg::Value(value)] => self.shape(*value, depth).await,
                        _ => Invalid,
                    },
                    "fr" => Atom,
                    "pct" if self.mode == Mode::Size => Atom,
                    "clamp" | "at_least" | "at_most" if self.mode == Mode::Size => Invalid,
                    "abs" | "min" | "max" | "clamp" | "lerp" | "remap" => {
                        let outputs = match name.as_str() {
                            "lerp" => args.get(..2)?,
                            "remap" => args.get(3..)?,
                            _ => args,
                        };
                        let quotient = self.mode == Mode::Quotient;
                        let mut joined = None;
                        for &arg in outputs {
                            let value = match arg {
                                HirArg::Value(v) => self.shape(v, depth).await,
                                _ => Invalid,
                            };
                            joined = Some(match (joined, value) {
                                (None, x) => x,
                                (Some(Dynamic | Scaled(_)), x) | (Some(x), Dynamic | Scaled(_))
                                    if !quotient && x.length() =>
                                {
                                    Dynamic
                                }
                                (Some(a), b) => a.join(b),
                            });
                        }
                        let shape = joined?;
                        // Container conditions are evaluated with layout metrics. Mixed-unit
                        // selections there resolve immediately and can be compared as pixels.
                        if matches!(shape, Unit(_) | Scaled(_) | Scalar | Dynamic)
                            || (matches!(self.mode, Mode::NonPercent | Mode::LineHeight)
                                || self.scope().style_guard.queries_container()
                                    && self.mode != Mode::Quotient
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

    // Collect selectors outside in, consuming them in reverse at constructors.
    async fn project(&mut self, id: ExprId, path: usize, depth: usize) -> Option<Shape<'a>> {
        let b = self.body;
        let &(rest, key) = self.work.paths.get(path.checked_sub(1)?)?;
        let mut result = Null;
        for source in domains::leaves(b, id, self.scope()) {
            let selected = match *b.exprs().get(source)? {
                HirExpr::Field { base, field, .. } => {
                    self.select(base, path, Projection::Field(b.text(field)?), depth)
                        .await
                }
                HirExpr::Index { base, index, .. } => {
                    self.select(
                        base,
                        path,
                        Projection::Index(domains::integer(b, index, self.scope())),
                        depth,
                    )
                    .await
                }
                HirExpr::Record(args) => {
                    let Projection::Field(name) = key else {
                        return None;
                    };
                    let mut found = None;
                    for arg in args.get(b.args())?.iter().rev() {
                        found = match *arg {
                            HirArg::Named(k, v) if b.text(k) == Some(name) => {
                                Some(self.visit(v, rest, depth).await)
                            }
                            HirArg::Spread(v)
                                if self.owner == self.checker.owner
                                    && self.checker.expr_types[v.index()].is_some_and(|ty| {
                                        self.checker.resolver.types.field(ty, name).is_some()
                                    }) =>
                            {
                                Some(self.visit(v, path, depth).await)
                            }
                            _ => continue,
                        };
                        break;
                    }
                    found?
                }
                HirExpr::List(args) | HirExpr::Tuple(args) => {
                    let Projection::Index(index) = key else {
                        return None;
                    };
                    let mut found = None;
                    for (i, arg) in args.get(b.args())?.iter().enumerate() {
                        let HirArg::Value(v) = *arg else { return None };
                        if index.is_none_or(|n| usize::try_from(n) == Ok(i)) {
                            found =
                                Some(found.unwrap_or(Null).join(self.visit(v, rest, depth).await));
                        }
                    }
                    found?
                }
                HirExpr::Ident(name) if self.mode != Mode::Size => {
                    if self.mode == Mode::LineHeight
                        && self
                            .scope()
                            .locals
                            .get(b.text(name)?)
                            .is_some_and(|local| local.is_param)
                    {
                        Invalid
                    } else {
                        Dynamic
                    }
                }
                _ => return None,
            };
            result = result.join(selected);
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
        let mut work = Work::default();
        let mode = if divide {
            Mode::Quotient
        } else {
            Mode::Comparison
        };
        let mut proof = Proof::new(self, env, &mut work, mode);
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
    pub(super) fn valid_line_height(&self, e: ExprId, env: &LocalEnv, ty: TypeId) -> bool {
        match self.resolver.types.as_primitive(ty) {
            Some(
                PrimitiveType::LineHeight
                | PrimitiveType::RatioScale
                | PrimitiveType::NonPercentLength,
            ) => true,
            Some(PrimitiveType::Length) => {
                // Follow only value-producing edges, including projections and coalescing.
                Proof::new(self, env, &mut Work::default(), Mode::LineHeight)
                    .shape(e, 64)
                    .length()
            }
            _ => false,
        }
    }
    pub(super) fn non_percent_length(&self, e: ExprId, env: &LocalEnv) -> bool {
        if self.expr_types[e.index()].is_some_and(|ty| {
            self.resolver.types.as_primitive(ty) == Some(PrimitiveType::NonPercentLength)
        }) {
            return true;
        }
        let mut work = Work::default();
        // Opaque host inputs remain checked at runtime. Authored percent
        // constructors (including those behind aliases) never yield Dynamic.
        Proof::new(self, env, &mut work, Mode::NonPercent)
            .shape(e, 64)
            .length()
    }

    pub(super) fn simple_size(&self, e: ExprId, env: &LocalEnv) -> bool {
        let mut work = Work::default();
        let mut proof = Proof::new(self, env, &mut work, Mode::Size);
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
