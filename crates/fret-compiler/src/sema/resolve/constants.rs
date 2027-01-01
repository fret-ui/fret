//! Worklist evaluation of constant expressions, pure function calls and token references.

use super::values::{enum_payload, eval_binary_const};
use super::*;
use crate::hir::UnaryOp;
use crate::sema::lut::Predicate;
use std::rc::Rc;

impl<'a> HirResolver<'a> {
    /// Evaluates a constant HIR expression (literals, operators, `$Token.path`, `const`, pure `fn`).
    pub fn eval_const_expr(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        expr_id: ExprId,
        locals: &BTreeMap<String, ConstValue>,
        want: Option<TypeId>,
    ) -> Option<ConstValue> {
        self.eval_constant(ConstJob::Expr(
            owner,
            body,
            expr_id,
            ConstScope::Borrowed(locals),
            want,
        ))
    }

    // Static proofs must never reuse cached values evaluated with a theme.
    pub(in crate::sema) fn without_token_defaults(&self) -> Self {
        let mut evaluator = Self::new(self.universe);
        evaluator.reject_token_defaults = true;
        evaluator
    }

    /// Evaluates a top-level `const` or `let` pure-alias declaration with cycle detection (`E216`).
    pub fn eval_const_item(&mut self, owner: OwnerId) -> Option<ConstValue> {
        self.eval_constant(ConstJob::Item(owner))
    }

    /// Evaluates one token slot in `schema_owner` (honoring any active theme overlay) with cycle detection (`E409`).
    pub fn eval_token_slot(
        &mut self,
        schema_owner: OwnerId,
        key: &str,
        call_site: Option<(OwnerId, ExprId)>,
    ) -> Option<ConstValue> {
        self.eval_constant(ConstJob::Token(schema_owner, key, call_site))
    }

    pub(in crate::sema) fn eval_predicate(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        id: ExprId,
        probe: Predicate<'_>,
    ) -> Option<ConstValue> {
        self.eval_constant(ConstJob::Expr(
            owner,
            body,
            id,
            ConstScope::Predicate(Rc::new(probe)),
            None,
        ))
    }

    pub(super) fn eval_constant(&mut self, root: ConstJob<'_>) -> Option<ConstValue> {
        crate::hir::worklist::run(self, root, async |mut frame, job| match job {
            ConstJob::Expr(owner, body, id, scope, want) => {
                frame.reduce_const(owner, body, id, &scope, want).await
            }
            ConstJob::Item(owner) => frame.eval_const_item(owner).await,
            ConstJob::Slot(schema, ty, owner, expr) => {
                frame.eval_slot_value(schema, ty, owner, expr).await
            }
            ConstJob::Token(owner, key, site) => frame.eval_token_slot(owner, key, site).await,
        })
    }
}

static EMPTY_CONST_LOCALS: ConstLocals = BTreeMap::new();
type ConstLocals = BTreeMap<String, ConstValue>;
#[derive(Clone)]
pub(super) enum ConstScope<'d> {
    Borrowed(&'d ConstLocals),
    Shared(Rc<ConstLocals>),
    Predicate(Rc<Predicate<'d>>),
}
impl std::ops::Deref for ConstScope<'_> {
    type Target = ConstLocals;
    fn deref(&self) -> &ConstLocals {
        match self {
            Self::Borrowed(env) => env,
            Self::Shared(env) => env,
            Self::Predicate(probe) => &probe.args,
        }
    }
}
impl<'d> ConstScope<'d> {
    fn probe(&self) -> Option<&Predicate<'d>> {
        if let Self::Predicate(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn bind(&mut self, name: String, value: Option<ConstValue>) {
        if let Self::Predicate(p) = self {
            Rc::make_mut(p).locals.insert(name, value);
        } else if let Some(value) = value {
            if let Self::Borrowed(env) = self {
                *self = Self::Shared(Rc::new((**env).clone()));
            }
            if let Self::Shared(env) = self {
                Rc::make_mut(env).insert(name, value);
            }
        }
    }

    fn shadow_pattern(&mut self, body: &BodyHir, pat: Handle<HirPattern>) -> Option<()> {
        let mut pending = vec![pat];
        while let Some(p) = pending.pop() {
            match *body.patterns().get(p)? {
                HirPattern::Bind(k) => {
                    let name = body.text(k)?;
                    if name != "_" {
                        self.bind(name.to_owned(), None);
                    }
                }
                HirPattern::Named(_, p) => pending.push(p),
                HirPattern::Tuple(block)
                | HirPattern::Alternative(block)
                | HirPattern::Variant(_, block, _) => {
                    pending.extend(body.block(block)?.iter().filter_map(|st| match *st {
                        HirStmt::Pattern(p) => Some(p),
                        _ => None,
                    }));
                }
                _ => {}
            }
        }
        Some(())
    }
}
pub(super) enum ConstJob<'d> {
    Expr(OwnerId, &'d BodyHir, ExprId, ConstScope<'d>, Option<TypeId>),
    Item(OwnerId),
    Slot(OwnerId, Handle<HirType>, OwnerId, ExprId),
    Token(OwnerId, &'d str, Option<(OwnerId, ExprId)>),
}
impl<'d, 'a: 'd>
    crate::hir::worklist::Frame<'_, '_, HirResolver<'a>, ConstJob<'d>, Option<ConstValue>>
{
    async fn eval_const_expr(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        expr_id: ExprId,
        locals: &ConstScope<'d>,
        want: Option<TypeId>,
    ) -> Option<ConstValue> {
        self.child(ConstJob::Expr(owner, body, expr_id, locals.clone(), want))
            .await
    }
    // During mask collection an unknown argument invalidates the value, but
    // later siblings still contribute dependencies to the same guard.
    async fn eval_args(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        args: &[HirArg],
        locals: &ConstScope<'d>,
        payload: Option<TypeId>,
    ) -> Option<Vec<ConstValue>> {
        let collecting = locals.probe().is_some_and(Predicate::collecting);
        let mut values = Some(Vec::with_capacity(args.len()));
        for &arg in args {
            let (id, hint) = match arg {
                HirArg::Text(_) | HirArg::Escape(_) => continue,
                HirArg::Value(e) => (e, payload),
                HirArg::Interpolate(e, _) | HirArg::Spread(e) => (e, None),
                HirArg::Named(k, e) => (
                    e,
                    payload.and_then(|ty| self.types.field(ty, body.text(k)?).map(|(_, ty)| ty)),
                ),
            };
            match self.eval_const_expr(owner, body, id, locals, hint).await {
                Some(v) => {
                    if let Some(out) = &mut values {
                        out.push(v);
                    }
                }
                None if collecting => values = None,
                None => return None,
            }
        }
        values
    }

    async fn reduce_const(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        expr_id: ExprId,
        locals: &ConstScope<'d>,
        want: Option<TypeId>,
    ) -> Option<ConstValue> {
        let expr_id = unwrap_group(body, expr_id);
        let expr = *body.exprs().get(expr_id)?;
        let probe = locals.probe();
        let collecting = probe.is_some_and(Predicate::collecting);
        match expr {
            HirExpr::Literal(lit) => self.eval_literal(body, lit, false, want),
            HirExpr::Ident(sym) => {
                let name = body.text(sym)?;
                if let Some(binding) = probe.and_then(|p| p.locals.get(name)) {
                    return binding.clone();
                }
                if let Some(p) = probe
                    && let Some(pos) = p.lets.iter().rposition(|(n, _, _)| n == name)
                {
                    let (_, annotation, init) = p.lets[pos];
                    let hint = annotation.and_then(|t| {
                        self.resolve_hir_type(owner, body, t, &TypeSubst::new())
                            .ok()
                    });
                    let mut prefix = p.clone();
                    prefix.locals.clear();
                    prefix.lets.to_mut().truncate(pos);
                    return self
                        .eval_const_expr(
                            owner,
                            body,
                            init,
                            &ConstScope::Predicate(Rc::new(prefix)),
                            hint.or(want),
                        )
                        .await;
                }
                if let Some(val) = locals.get(name) {
                    return Some(val.clone());
                }
                if probe.is_some_and(|p| p.param_types.contains_key(name)) {
                    return None;
                }
                self.eval_named_value(owner.file, name).await
            }
            HirExpr::Path(_) | HirExpr::Specialized(_) => {
                let name = body_path_string(body, expr_id)?;
                self.eval_named_value(owner.file, &name).await
            }
            HirExpr::TokenRef(path, _) if let Some(p) = probe => {
                p.token(body, path);
                None
            }
            HirExpr::TokenRef(..) if self.reject_token_defaults => None,
            HirExpr::TokenRef(segs, ns) => {
                self.eval_token_ref(owner, body, expr_id, segs, ns).await
            }
            HirExpr::DotMember {
                name,
                args,
                has_argument_list,
            } => {
                let member = body.text(name)?;
                let variant = want.and_then(|ty| self.types.variant(ty, member));
                if has_argument_list {
                    let args = args.get(body.args())?;
                    let values = self
                        .eval_args(owner, body, args, locals, variant.and_then(|(_, ty)| ty))
                        .await?;
                    let (tag, Some(_)) = variant? else {
                        return None;
                    };
                    return enum_payload(body, member, tag, args, values);
                }
                let variant = if want.is_some_and(|ty| self.types.is_enum(ty)) {
                    let (tag, None) = variant? else { return None };
                    tag
                } else if member == "transparent"
                    && want.is_some_and(|ty| {
                        self.types.as_primitive(self.types.strip_option(ty))
                            == Some(PrimitiveType::Color)
                    })
                {
                    return Some(ConstValue::Color([0; 4]));
                } else if let Some(p) = probe {
                    return p.member(member);
                } else {
                    0
                };
                Some(ConstValue::Enum {
                    variant,
                    name: member.to_owned(),
                    payload: None,
                })
            }
            HirExpr::Unary { op, expr } => {
                let expr = unwrap_group(body, expr);
                if op == UnaryOp::Negate
                    && let HirExpr::Literal(Literal::Int(k)) = *body.exprs().get(expr)?
                {
                    return self.eval_literal(body, Literal::Int(k), true, want);
                }
                let val = self
                    .eval_const_expr(owner, body, expr, locals, want)
                    .await?;
                match (op, val) {
                    (UnaryOp::Not, ConstValue::Bool(b)) => Some(ConstValue::Bool(!b)),
                    (UnaryOp::Negate, ConstValue::Int(i)) => i.checked_neg().map(ConstValue::Int),
                    (UnaryOp::Negate, ConstValue::FloatBits(bits)) => {
                        Some(ConstValue::float(-f64::from_bits(bits)))
                    }
                    (
                        UnaryOp::Negate,
                        ConstValue::Length {
                            unit_tag,
                            value_bits,
                        },
                    ) => Some(ConstValue::Length {
                        unit_tag,
                        value_bits: (-f32::from_bits(value_bits)).to_bits(),
                    }),
                    _ => None,
                }
            }
            HirExpr::Binary { op, lhs, rhs } => {
                use crate::hir::BinaryOp;
                use ConstValue as V;
                let (left_hint, right_hint) = if let Some(p) = probe
                    && matches!(
                        op,
                        BinaryOp::Equal | BinaryOp::NotEqual | BinaryOp::Coalesce
                    ) {
                    let left = p
                        .infer(self, owner, body, lhs)
                        .filter(|&t| self.types.is_enum(t));
                    let right = p
                        .infer(self, owner, body, rhs)
                        .filter(|&t| self.types.is_enum(t));
                    (left.or(right).or(want), right.or(left).or(want))
                } else if matches!(
                    op,
                    BinaryOp::Equal | BinaryOp::NotEqual | BinaryOp::Coalesce
                ) {
                    let dot = |id| {
                        matches!(
                            body.exprs().get(unwrap_group(body, id)),
                            Some(HirExpr::DotMember { .. })
                        )
                    };
                    let hint = if dot(rhs) {
                        self.declared_value_type(owner, body, lhs)
                            .filter(|&ty| self.types.is_enum(ty))
                    } else if dot(lhs) {
                        self.declared_value_type(owner, body, rhs)
                            .filter(|&ty| self.types.is_enum(ty))
                    } else {
                        None
                    };
                    (hint.or(want), hint.or(want))
                } else {
                    (want, want)
                };
                let left = self
                    .eval_const_expr(owner, body, lhs, locals, left_hint)
                    .await;
                if left.is_none() && probe.is_none() {
                    return None;
                }
                let skip = matches!(
                    (op, &left),
                    (BinaryOp::And, Some(V::Bool(false))) | (BinaryOp::Or, Some(V::Bool(true)))
                ) || (op == BinaryOp::Coalesce
                    && left.as_ref().is_some_and(|v| *v != V::Null));
                if skip && !collecting {
                    return left;
                }
                let right = self
                    .eval_const_expr(owner, body, rhs, locals, right_hint)
                    .await;
                if skip {
                    return left;
                }
                match (op, &right) {
                    (BinaryOp::And, Some(V::Bool(false))) | (BinaryOp::Or, Some(V::Bool(true))) => {
                        right
                    }
                    _ => eval_binary_const(op, left?, right?),
                }
            }
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let hint = want
                    .or_else(|| probe?.infer(self, owner, body, then_expr))
                    .or_else(|| probe?.infer(self, owner, body, else_expr));
                let cond = self.eval_const_expr(owner, body, cond, locals, None).await;
                if !collecting && let Some(ConstValue::Bool(b)) = cond {
                    return self
                        .eval_const_expr(
                            owner,
                            body,
                            if b { then_expr } else { else_expr },
                            locals,
                            hint,
                        )
                        .await;
                }
                probe?;
                let yes = self
                    .eval_const_expr(owner, body, then_expr, locals, hint)
                    .await;
                let no = self
                    .eval_const_expr(owner, body, else_expr, locals, hint)
                    .await;
                match cond {
                    Some(ConstValue::Bool(true)) => yes,
                    Some(ConstValue::Bool(false)) => no,
                    _ if yes == no => yes,
                    _ => None,
                }
            }
            HirExpr::List(args) | HirExpr::Tuple(args) | HirExpr::Record(args) => {
                let args = args.get(body.args())?;
                let values = self.eval_args(owner, body, args, locals, None).await?;
                if matches!(expr, HirExpr::Tuple(_)) {
                    return Some(ConstValue::Tuple(values));
                }
                if matches!(expr, HirExpr::List(_)) {
                    let mut out = Vec::new();
                    for (arg, mut value) in args.iter().zip(values) {
                        match (arg, &mut value) {
                            (HirArg::Value(_), _) => out.push(value),
                            (HirArg::Spread(_), ConstValue::List(items)) => out.append(items),
                            _ => return None,
                        }
                    }
                    return Some(ConstValue::List(out));
                }
                let mut fields = BTreeMap::new();
                for (arg, mut value) in args.iter().zip(values) {
                    match (arg, &mut value) {
                        (HirArg::Named(key, _), _) => {
                            fields.insert(body.text(*key)?.to_owned(), value);
                        }
                        (HirArg::Spread(_), ConstValue::Record(r)) => fields.append(r),
                        _ => return None,
                    }
                }
                Some(ConstValue::Record(fields))
            }
            HirExpr::Index {
                base,
                index,
                optional,
            } => {
                let value = self.eval_const_expr(owner, body, base, locals, None).await;
                let null = optional && matches!(value, Some(ConstValue::Null));
                if !collecting && !matches!(value, Some(ConstValue::List(_))) {
                    return null.then_some(ConstValue::Null);
                }
                let index = self.eval_const_expr(owner, body, index, locals, None).await;
                if null {
                    return Some(ConstValue::Null);
                }
                let (ConstValue::List(items), ConstValue::Int(idx)) = (&value?, index?) else {
                    return None;
                };
                items.get(usize::try_from(idx).ok()?).cloned()
            }
            HirExpr::Field { base, field, .. } => {
                let target = self.eval_const_expr(owner, body, base, locals, None).await;
                let member = body.text(field)?;
                match &target? {
                    ConstValue::Record(fields) => fields.get(member).cloned(),
                    ConstValue::Tuple(items) => items.get(member.parse::<usize>().ok()?).cloned(),
                    _ => None,
                }
            }
            HirExpr::Block(block) => {
                let mut env = locals.clone();
                let mut tail = None;
                for stmt in body.block(block)? {
                    match *stmt {
                        HirStmt::Declare(Declaration::Let, let_block) => {
                            let stmts = body.block(let_block)?;
                            let pat = stmts.iter().find_map(|s| match *s {
                                HirStmt::Pattern(p) => Some(p),
                                _ => None,
                            });
                            let expr = stmts.iter().find_map(|s| match *s {
                                HirStmt::Expr(e) => Some(e),
                                _ => None,
                            });
                            if let (Some(p), Some(e)) = (pat, expr) {
                                let hint = stmts.iter().find_map(|s| match *s {
                                    HirStmt::Type(t) => self
                                        .resolve_hir_type(owner, body, t, &TypeSubst::new())
                                        .ok(),
                                    _ => None,
                                });
                                let v = self.eval_const_expr(owner, body, e, &env, hint).await;
                                let mut bindings = BTreeMap::new();
                                let matched = v.as_ref().and_then(|v| {
                                    match_const_pattern(body, p, v, None, &mut bindings)
                                });
                                if matched == Some(true) {
                                    for (name, value) in bindings {
                                        env.bind(name, Some(value));
                                    }
                                } else if collecting || (probe.is_some() && v.is_none()) {
                                    env.shadow_pattern(body, p)?;
                                } else {
                                    return None;
                                }
                            }
                        }
                        HirStmt::Expr(e) => tail = Some(e),
                        _ => {}
                    }
                }
                self.eval_const_expr(owner, body, tail?, &env, want).await
            }
            HirExpr::Match { input, arms } => {
                let hint = probe
                    .and_then(|p| p.infer(self, owner, body, input))
                    .filter(|&t| self.types.is_enum(t));
                let value = self.eval_const_expr(owner, body, input, locals, hint).await;
                let mut chosen = None;
                for stmt in body.block(arms)? {
                    let HirStmt::ValueArm(arm) = *stmt else {
                        continue;
                    };
                    let [HirStmt::Pattern(p), HirStmt::Expr(e)] = *body.block(arm)? else {
                        return None;
                    };
                    let mut bindings = BTreeMap::new();
                    let selected = if chosen.is_none()
                        && let Some(v) = &value
                    {
                        match match_const_pattern(
                            body,
                            p,
                            v,
                            hint.map(|ty| (&self.types, self.types.strip_option(ty))),
                            &mut bindings,
                        ) {
                            Some(matched) => matched,
                            None if collecting => {
                                chosen = Some(None);
                                false
                            }
                            None => return None,
                        }
                    } else {
                        false
                    };
                    if selected || collecting {
                        let mut scope = locals.clone();
                        if selected {
                            for (name, value) in bindings {
                                scope.bind(name, Some(value));
                            }
                        } else {
                            scope.shadow_pattern(body, p)?;
                        }
                        let result = self.eval_const_expr(owner, body, e, &scope, want).await;
                        if selected {
                            if !collecting {
                                return result;
                            }
                            chosen = Some(result);
                        }
                    }
                }
                chosen.flatten()
            }
            HirExpr::Call { callee, args } => {
                // Module/imported function calls never get shadowed by local parameters!
                let name = body_path_string(body, callee)?;
                let arg_slice = args.get(body.args()).unwrap_or_default();
                if let Some(sym) = self.universe.resolve(owner.file, &name)
                    && sym.kind == ItemKind::Fn
                {
                    let (_, _, callee) = self.universe.body(sym.owner)?;
                    let params = extract_fn_params(callee);
                    let bound = crate::sema::arguments::BoundArguments::bind(
                        body, arg_slice, callee, &params,
                    );
                    if !bound.valid(&params) {
                        return None;
                    }
                    let mut evaluated = Vec::with_capacity(arg_slice.len());
                    let mut scope = match probe {
                        Some(p) => ConstScope::Predicate(Rc::new(p.function_scope())),
                        None => ConstScope::Shared(Rc::new(BTreeMap::new())),
                    };
                    for (&arg, formal) in arg_slice.iter().zip(bound.actual_to_formal) {
                        let index = formal?;
                        let hint = params[index].ty.and_then(|t| {
                            self.resolve_hir_type(sym.owner, callee, t, &TypeSubst::new())
                                .ok()
                        });
                        if let Some(t) = hint
                            && let ConstScope::Predicate(p) = &mut scope
                        {
                            Rc::make_mut(p)
                                .param_types
                                .to_mut()
                                .insert(callee.text(params[index].name)?.to_owned(), t);
                        }
                        let e = crate::sema::arguments::actual(arg)?;
                        let value = self.eval_const_expr(owner, body, e, locals, hint).await;
                        if value.is_none() && !collecting {
                            return None;
                        }
                        evaluated.push(value);
                    }
                    return self
                        .eval_function(
                            (owner, expr_id),
                            sym.owner,
                            callee,
                            params.iter().zip(bound.supplied),
                            evaluated,
                            scope,
                        )
                        .await;
                }
                let variant = name.rsplit_once("::").and_then(|(ty, member)| {
                    let ty = self
                        .resolve_named_type(owner.file, ty, &[], &TypeSubst::new())
                        .ok()?;
                    let (tag, payload) = self.types.variant(ty, member)?;
                    Some((member, tag, payload?))
                });
                if name == "ratio_div"
                    && let [num, den, last] = arg_slice
                {
                    let ratio = self.types.primitive(PrimitiveType::Ratio);
                    let mut args = self
                        .eval_args(owner, body, &[*num, *den], locals, None)
                        .await?;
                    args.extend(
                        self.eval_args(owner, body, &[*last], locals, Some(ratio))
                            .await?,
                    );
                    return self.eval_const_call(owner, expr_id, &name, &args);
                }
                let evaluated = self
                    .eval_args(owner, body, arg_slice, locals, variant.map(|(_, _, ty)| ty))
                    .await?;
                if let Some((member, tag, _)) = variant {
                    return enum_payload(body, member, tag, arg_slice, evaluated);
                }
                self.eval_const_call(owner, expr_id, &name, &evaluated)
            }
            HirExpr::Group(inner) => self.eval_const_expr(owner, body, inner, locals, want).await,
            HirExpr::FmtString(args) => {
                let args = args.get(body.args())?;
                let mut values = self
                    .eval_args(owner, body, args, locals, None)
                    .await?
                    .into_iter();
                let mut out = String::new();
                for arg in args {
                    match *arg {
                        HirArg::Text(s) => out.push_str(body.text(s)?),
                        HirArg::Escape(s) => {
                            let raw = body.text(s)?;
                            match raw {
                                "{{" => out.push('{'),
                                "}}" => out.push('}'),
                                other => {
                                    out.push_str(&fret_syntax::decode_cooked_string_body(other)?);
                                }
                            }
                        }
                        HirArg::Interpolate(_, precision) => {
                            let v = values.next()?;
                            if let Some(p) = precision {
                                let digits = body
                                    .text(p)?
                                    .trim_start_matches([':', '.'])
                                    .parse::<usize>()
                                    .ok()
                                    .filter(|&digits| {
                                        digits <= usize::from(fret_loader::FMT_MAX_PRECISION)
                                    })?;
                                let ConstValue::FloatBits(bits) = v else {
                                    return None;
                                };
                                let n = f64::from_bits(bits);
                                if !n.is_finite() {
                                    return None;
                                }
                                out.push_str(&format!("{n:.digits$}"));
                                continue;
                            }
                            match v {
                                ConstValue::String(ref s) => out.push_str(s),
                                ConstValue::Int(i) => out.push_str(&i.to_string()),
                                ConstValue::U64(u) => out.push_str(&u.to_string()),
                                ConstValue::Bool(b) => out.push_str(&b.to_string()),
                                ConstValue::FloatBits(bits) => {
                                    out.push_str(&f64::from_bits(bits).to_string());
                                }
                                _ => return None,
                            }
                        }
                        _ => return None,
                    }
                }
                Some(ConstValue::String(out))
            }
            _ => None,
        }
    }

    async fn eval_named_value(&mut self, file: FileId, name: &str) -> Option<ConstValue> {
        if let Some(sym) = self.universe.resolve(file, name)
            && matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias)
        {
            return self.eval_const_item(sym.owner).await;
        }
        if let Some((owner_name, variant_name)) = name.rsplit_once("::")
            && let Ok(ty) = self.resolve_named_type(file, owner_name, &[], &TypeSubst::new())
            && let Some((variant, None)) = self.types.variant(ty, variant_name)
        {
            return Some(ConstValue::Enum {
                variant,
                name: variant_name.to_owned(),
                payload: None,
            });
        }
        None
    }

    async fn eval_const_item(&mut self, owner: OwnerId) -> Option<ConstValue> {
        if self.token_overlay.is_none()
            && let Some(cached) = self.const_cache.get(&owner)
        {
            return cached.clone();
        }
        if self.active_consts.len() >= 128 || !self.active_consts.insert(owner) {
            self.error_owner(owner, "E216", "cyclic global value definition");
            return None;
        }
        let result = if let Some((_, _, body)) = self.universe.body(owner) {
            let stmts = body.block(body.root().fields).unwrap_or_default();
            let want = stmts
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Type(t) => Some(t),
                    _ => None,
                })
                .and_then(|t| {
                    self.resolve_hir_type(owner, body, t, &TypeSubst::new())
                        .ok()
                });
            if let Some(e) = stmts.iter().find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            }) {
                self.eval_const_expr(
                    owner,
                    body,
                    e,
                    &ConstScope::Borrowed(&EMPTY_CONST_LOCALS),
                    want,
                )
                .await
            } else {
                None
            }
        } else {
            None
        };
        self.active_consts.remove(&owner);
        if self.token_overlay.is_none() {
            self.const_cache.insert(owner, result.clone());
        }
        result
    }

    fn eval_const_call(
        &mut self,
        owner: OwnerId,
        site: ExprId,
        name: &str,
        args: &[ConstValue],
    ) -> Option<ConstValue> {
        if let Some(math) = self.universe.math_intrinsic(owner.file, name) {
            return crate::model::tokens::fold_math(math.mode(), args, ConstValue::as_f64)
                .map(ConstValue::float);
        }
        // Built-in pure math helpers.
        match (name, args) {
            ("calc", [value @ ConstValue::Length { .. }]) => return Some(value.clone()),
            ("abs", [ConstValue::Int(v)]) => return v.checked_abs().map(ConstValue::Int),
            ("abs", [ConstValue::FloatBits(b)]) => {
                return Some(ConstValue::float(f64::from_bits(*b).abs()));
            }
            ("min", [ConstValue::Int(a), ConstValue::Int(b)]) => {
                return Some(ConstValue::Int((*a).min(*b)));
            }
            ("max", [ConstValue::Int(a), ConstValue::Int(b)]) => {
                return Some(ConstValue::Int((*a).max(*b)));
            }
            ("clamp", [ConstValue::Int(lo), ConstValue::Int(v), ConstValue::Int(hi)]) => {
                if lo > hi {
                    self.error_at(owner, site, "E215", "clamp minimum exceeds maximum");
                    return None;
                }
                return Some(ConstValue::Int((*v).clamp(*lo, *hi)));
            }
            ("len", [ConstValue::List(items)]) => {
                return Some(ConstValue::Int(items.len() as i64));
            }
            ("ratio_div", [num, den, fallback]) => {
                return Some(ConstValue::float(ratio_div(
                    num.as_f64()?,
                    den.as_f64()?,
                    fallback.as_f64()?,
                )));
            }
            ("ratio", [v]) => {
                return v
                    .as_f64()
                    .filter(|n| n.is_finite())
                    .map(|n| ConstValue::float(n.clamp(0.0, 1.0)));
            }
            ("linear_rgba" | "srgba", [r, g, b, a]) => {
                let (r, g, b, a) = (r.as_f64()?, g.as_f64()?, b.as_f64()?, a.as_f64()?);
                let alpha = a.clamp(0.0, 1.0) as f32;
                let srgb = |c: f32| {
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                };
                let convert = |x: f64| {
                    let x = x as f32;
                    if name == "srgba" {
                        srgb(x.clamp(0.0, 1.0))
                    } else {
                        x.max(0.0)
                    }
                };
                let lanes = [
                    convert(r) * alpha,
                    convert(g) * alpha,
                    convert(b) * alpha,
                    alpha,
                ];
                return lanes
                    .into_iter()
                    .all(f32::is_finite)
                    .then(|| ConstValue::LinearColor(lanes.map(f32::to_bits)));
            }
            ("with_alpha", [color, a]) => {
                let [r, g, b, old_alpha] = color.as_linear_rgba()?;
                let alpha = a.as_f64()?.clamp(0.0, 1.0) as f32;
                let lanes = if old_alpha > 0.0 {
                    let unpremul = |c: f32| if old_alpha == 1.0 { c } else { c / old_alpha };
                    [
                        unpremul(r) * alpha,
                        unpremul(g) * alpha,
                        unpremul(b) * alpha,
                        alpha,
                    ]
                } else {
                    [0.0, 0.0, 0.0, alpha]
                };
                return lanes
                    .into_iter()
                    .all(f32::is_finite)
                    .then(|| ConstValue::LinearColor(lanes.map(f32::to_bits)));
            }
            ("mix_color", [a, b, t]) => {
                let t = t.as_f64()?.clamp(0.0, 1.0);
                let [ar, ag, ab, aa] = a.as_linear_rgba()?.map(f64::from);
                let [br, bg, bb, ba] = b.as_linear_rgba()?.map(f64::from);
                let mix = |a: f64, b: f64| (a + (b - a) * t) as f32;
                let lanes = [mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba)];
                return lanes
                    .into_iter()
                    .all(f32::is_finite)
                    .then(|| ConstValue::LinearColor(lanes.map(f32::to_bits)));
            }
            ("oklch", [l, c, h]) => {
                let (l, c, h) = (l.as_f64()?, c.as_f64()?, h.as_f64()?);
                let (a, b) = (c * h.cos(), c * h.sin());
                let lms_l = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
                let lms_m = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
                let lms_s = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
                let lanes = [
                    (4.0767416621 * lms_l - 3.3077115913 * lms_m + 0.2309699292 * lms_s).max(0.0)
                        as f32,
                    (-1.2684380046 * lms_l + 2.6097574011 * lms_m - 0.3413193965 * lms_s).max(0.0)
                        as f32,
                    (-0.0041960863 * lms_l - 0.7034186147 * lms_m + 1.7076147010 * lms_s).max(0.0)
                        as f32,
                    1.0,
                ];
                return lanes
                    .into_iter()
                    .all(f32::is_finite)
                    .then(|| ConstValue::LinearColor(lanes.map(f32::to_bits)));
            }
            _ => {}
        }
        None
    }

    async fn eval_function<'p>(
        &mut self,
        (owner, site): (OwnerId, ExprId),
        target: OwnerId,
        body: &'d BodyHir,
        params: impl Iterator<Item = (&'p HirParam, Option<usize>)>,
        mut args: Vec<Option<ConstValue>>,
        mut locals: ConstScope<'d>,
    ) -> Option<ConstValue> {
        if self.active_functions.len() >= 32 || !self.active_functions.insert(target) {
            self.error_at(owner, site, "E216", "recursive constant function call");
            return None;
        }
        let result = async {
            let mut known = true;
            for (param, actual) in params {
                let name = body.text(param.name)?;
                let value = if let Some(index) = actual {
                    args[index].take()
                } else {
                    let hint = param.ty.and_then(|t| {
                        self.resolve_hir_type(target, body, t, &TypeSubst::new())
                            .ok()
                    });
                    if let Some(t) = hint
                        && let ConstScope::Predicate(p) = &mut locals
                    {
                        Rc::make_mut(p)
                            .param_types
                            .to_mut()
                            .insert(name.to_owned(), t);
                    }
                    self.eval_const_expr(target, body, param.default?, &locals, hint)
                        .await
                };
                if let Some(value) = value {
                    if let ConstScope::Predicate(p) = &mut locals {
                        Rc::make_mut(p).args.to_mut().insert(name.to_owned(), value);
                    } else {
                        locals.bind(name.to_owned(), Some(value));
                    }
                } else if locals.probe().is_some_and(Predicate::collecting) {
                    locals.bind(name.to_owned(), None);
                    known = false;
                } else {
                    return None;
                }
            }
            let body_expr = body
                .block(body.root().fields)
                .unwrap_or_default()
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                })?;
            let result = self
                .eval_const_expr(target, body, body_expr, &locals, None)
                .await;
            if known { result } else { None }
        }
        .await;
        self.active_functions.remove(&target);
        result
    }

    async fn eval_token_ref(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        expr_id: ExprId,
        segs: crate::hir::Slice<crate::hir::Symbol>,
        ns: u16,
    ) -> Option<ConstValue> {
        let names = segs.get(body.names())?;
        let head_len = usize::from(ns) + 1;
        let mut schema_name = String::new();
        for (i, &sym) in names.iter().take(head_len).enumerate() {
            if i > 0 {
                schema_name.push_str("::");
            }
            schema_name.push_str(body.text(sym)?);
        }
        if matches!(schema_name.as_str(), "view" | "env") {
            return None;
        }
        let mut key = String::new();
        for &sym in names.iter().skip(head_len) {
            key.push_str(&token_key_segment(body.text(sym)?));
        }
        let Some(sym) = self.universe.resolve(owner.file, &schema_name) else {
            self.error_at(
                owner,
                expr_id,
                "E413",
                format!("unknown token schema `{schema_name}`"),
            );
            return None;
        };
        if sym.kind != ItemKind::Tokens {
            self.error_at(
                owner,
                expr_id,
                "E413",
                format!("unknown token schema `{schema_name}`"),
            );
            return None;
        }
        self.eval_token_slot(sym.owner, &key, Some((owner, expr_id)))
            .await
    }

    async fn eval_token_slot(
        &mut self,
        schema_owner: OwnerId,
        key: &str,
        call_site: Option<(OwnerId, ExprId)>,
    ) -> Option<ConstValue> {
        if let Some(theme) = self.specialized
            && theme.schema_owner == Some(schema_owner)
        {
            return theme.values.get(key).cloned();
        }
        let cache_key = (schema_owner, key.to_owned());
        if self.token_overlay.is_none()
            && let Some(cached) = self.token_cache.get(&cache_key)
        {
            return cached.clone();
        }
        if self.active_tokens.len() >= 128 || !self.active_tokens.insert(cache_key.clone()) {
            if let Some((site_owner, site_expr)) = call_site {
                self.error_at(
                    site_owner,
                    site_expr,
                    "E409",
                    "cyclic token expression dependency",
                );
            } else {
                self.error_owner(schema_owner, "E409", "cyclic token expression dependency");
            }
            return None;
        }

        let overlay_expr = self
            .token_overlay
            .as_ref()
            .filter(|(s, _)| *s == schema_owner)
            .and_then(|(_, map)| map.get(key).copied());

        self.overlay_read |= overlay_expr.is_some();
        let slot_entry = self.find_token_slot_in_schema(schema_owner, key);
        let result = match (overlay_expr, slot_entry) {
            (overlay, Some((slot_ty, default))) => {
                let (owner, expr) = overlay.unwrap_or((schema_owner, default));
                self.eval_slot_value(schema_owner, slot_ty, owner, expr)
                    .await
            }
            _ => {
                if let Some((site_owner, site_expr)) = call_site {
                    self.error_at(
                        site_owner,
                        site_expr,
                        "E413",
                        format!("unknown token slot `{key}`"),
                    );
                }
                None
            }
        };

        self.active_tokens.remove(&cache_key);
        if self.token_overlay.is_none() {
            self.token_cache.insert(cache_key, result.clone());
        }
        result
    }

    async fn eval_slot_value(
        &mut self,
        schema: OwnerId,
        slot: Handle<HirType>,
        owner: OwnerId,
        expr: ExprId,
    ) -> Option<ConstValue> {
        use ConstValue as V;
        use PrimitiveType as P;
        let expected = self.resolve_slot_type_hint(schema, slot)?;
        let (_, _, body) = self.universe.body(owner)?;
        let value = self
            .eval_const_expr(
                owner,
                body,
                expr,
                &ConstScope::Borrowed(&EMPTY_CONST_LOCALS),
                Some(expected),
            )
            .await;
        let valid = match (self.types.get(expected), &value) {
            (TypeKind::Primitive(p), Some(v)) => {
                matches!(
                    (p, v),
                    (P::Bool, V::Bool(_))
                        | (P::Int, V::Int(_))
                        | (P::U64, V::U64(_))
                        | (P::Number, V::Int(_))
                        | (
                            P::Number | P::Ratio | P::RatioScale | P::Angle | P::Duration,
                            V::FloatBits(_)
                        )
                        | (P::Color, V::Color(_) | V::LinearColor(_))
                        | (
                            P::String
                                | P::AssetIcon
                                | P::AssetImage
                                | P::AssetCue
                                | P::AssetFont
                                | P::AssetCursor,
                            V::String(_)
                        )
                        | (P::Size, V::Length { .. } | V::Enum { .. })
                        | (P::Length | P::NonPercentLength, V::Length { .. })
                ) && (!matches!(p, P::Length | P::NonPercentLength) || !v.contains_percent_length())
            }
            (TypeKind::Nominal(def), Some(V::Enum { name, .. })) => {
                def.members.iter().any(|(n, _)| n == name)
            }
            (TypeKind::Nominal(def), Some(V::Record(_))) => def.name == "TextStyle",
            _ => false,
        };
        let well_typed = self.check_slot_expr(owner, expr, expected);
        if !valid && well_typed {
            let label = self.types.label(expected);
            self.error_at(
                owner,
                expr,
                "E413",
                format!("invalid token value for {label}"),
            );
            return None;
        }
        value.filter(|_| well_typed)
    }
}

use crate::model::tokens::ratio_div;

#[test]
fn ratio_div_preserves_fallback_and_signed_zero_bits() {
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for fallback in [-1_f64, 0.25, 2.] {
            let expected = fallback.clamp(0., 1.).to_bits();
            assert_eq!(ratio_div(invalid, 1., fallback).to_bits(), expected);
            assert_eq!(ratio_div(1., invalid, fallback).to_bits(), expected);
        }
    }
    for (n, d, expected) in [
        (1., -0., 0.75_f64),
        (2., 3., 2. / 3.),
        (-1., 2., 0.),
        (-0., 3., -0.),
        (f64::MAX, 0.5, 1.),
    ] {
        assert_eq!(ratio_div(n, d, 0.75).to_bits(), expected.to_bits());
    }
}
