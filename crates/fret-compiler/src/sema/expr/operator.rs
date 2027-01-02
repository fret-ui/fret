//! Flow refinements and unary, binary and conditional operators.

use super::*;

impl<'a> ExprChecker<'a> {
    /// Requires unqualified branches to share a built-in keyword domain.
    pub(super) fn check_keyword_branches(
        &mut self,
        site: ExprId,
        values: impl IntoIterator<Item = ExprId>,
    ) {
        let Some(names) = values
            .into_iter()
            .map(|id| dot_member_name(self.body, unwrap_group(self.body, id)))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        if !names.is_empty()
            && !fret_loader::schema::BUILTIN_PROPERTY_KEYWORDS
                .iter()
                .any(|(_, domain)| names.iter().all(|n| domain.contains(n)))
        {
            self.expr_error(
                site,
                "E205",
                "annotate the result type or qualify an enum variant",
            );
        }
    }

    // Look only at result positions. Never choose an enum by searching for
    // a matching variant in the module or in its imports.
    pub(super) fn branch_hint(
        &mut self,
        values: impl IntoIterator<Item = ExprId>,
        env: &LocalEnv,
    ) -> Option<TypeId> {
        let mut work: Vec<_> = values.into_iter().collect();
        while let Some(id) = work.pop() {
            let id = unwrap_group(self.body, id);
            let ty = match *self.body.exprs().get(id)? {
                HirExpr::Ternary {
                    then_expr,
                    else_expr,
                    ..
                } => {
                    work.extend([then_expr, else_expr]);
                    continue;
                }
                HirExpr::Binary {
                    op: crate::hir::BinaryOp::Coalesce,
                    lhs,
                    rhs,
                } => {
                    work.extend([lhs, rhs]);
                    continue;
                }
                HirExpr::Match { arms, .. } => {
                    for stmt in self.body.block(arms).unwrap_or_default() {
                        if let HirStmt::ValueArm(arm) = *stmt
                            && let Some(HirStmt::Expr(v)) =
                                self.body.block(arm).and_then(|s| s.last())
                        {
                            work.push(*v);
                        }
                    }
                    continue;
                }
                HirExpr::Field { .. } | HirExpr::Ident(_) => {
                    let mut base = id;
                    let mut fields = Vec::new();
                    while let Some(&HirExpr::Field {
                        base: parent,
                        field,
                        ..
                    }) = self.body.exprs().get(base)
                    {
                        fields.push(self.body.text(field)?);
                        base = unwrap_group(self.body, parent);
                    }
                    let Some(HirExpr::Ident(s)) = self.body.exprs().get(base) else {
                        continue;
                    };
                    let name = self.body.text(*s)?;
                    env.locals
                        .get(name)
                        .map(|b| b.ty)
                        .or_else(|| {
                            let sym = self.universe.resolve(self.owner.file, name)?;
                            matches!(
                                sym.kind,
                                ItemKind::Extern
                                    | ItemKind::State
                                    | ItemKind::Computed
                                    | ItemKind::Context
                                    | ItemKind::Const
                            )
                            .then(|| self.resolve_decl_value_type(&sym))
                        })
                        .and_then(|ty| {
                            fields.into_iter().rev().try_fold(ty, |ty, field| {
                                self.resolver
                                    .types
                                    .field(self.resolver.types.strip_option(ty), field)
                                    .map(|(_, ty)| ty)
                            })
                        })
                }
                HirExpr::Path(_) | HirExpr::Call { .. } => {
                    let path = match self.body.exprs().get(id)? {
                        HirExpr::Call { callee, .. } => *callee,
                        _ => id,
                    };
                    let Some(path) = body_path_string(self.body, path) else {
                        continue;
                    };
                    if let Some(sym) = self.universe.resolve(self.owner.file, &path)
                        && let Some((_, _, body)) = self.universe.body(sym.owner)
                        && let Some(th) = body.block(body.root().fields)?.iter().find_map(|s| {
                            if let HirStmt::Type(t) = *s {
                                Some(t)
                            } else {
                                None
                            }
                        })
                    {
                        self.resolver
                            .resolve_hir_type(sym.owner, body, th, &env.subst)
                            .ok()
                    } else if let Some((owner, member)) = path.rsplit_once("::") {
                        let file = self.owner.file;
                        self.resolver
                            .resolve_named_type(file, owner, &[], &env.subst)
                            .ok()
                            .filter(|&t| self.resolver.types.variant(t, member).is_some())
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(ty) = ty {
                let ty = self.resolver.types.strip_option(ty);
                if self.resolver.types.is_enum(ty) {
                    return Some(ty);
                }
            }
        }
        None
    }

    pub(super) fn operand_reachable(&self) -> bool {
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

    pub(super) fn assume(&self, id: ExprId, truth: bool, env: &mut LocalEnv) {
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

    pub(super) fn reject_nullable_bool(&mut self, id: ExprId, ty: TypeId) {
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
    pub(super) async fn check_unary(
        &mut self,
        expr_id: ExprId,
        op: crate::hir::UnaryOp,
        sub: ExprId,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let want =
            want.filter(|&ty| self.resolver.types.as_primitive(ty) != Some(PrimitiveType::Ratio));
        let sub_ty = self.check_expr(sub, env, want).await;
        if sub_ty == TypeId::ERROR {
            return sub_ty;
        }
        match op {
            crate::hir::UnaryOp::Not
                if matches!(
                    self.resolver.types.get(sub_ty),
                    crate::sema::types::TypeKind::TypeParam { .. }
                ) =>
            {
                self.resolver.types.unknown()
            }
            crate::hir::UnaryOp::Not => {
                self.reject_nullable_bool(sub, sub_ty);
                self.prim(PrimitiveType::Bool)
            }
            crate::hir::UnaryOp::Negate => {
                if self.resolver.types.is_option(sub_ty) {
                    self.expr_error(
                        expr_id,
                        "E205",
                        "coalesce nullable operands before negation",
                    );
                    return TypeId::ERROR;
                }
                if self.resolver.types.as_primitive(sub_ty) == Some(PrimitiveType::U64) {
                    self.expr_error(expr_id, "E205", "u64 cannot be negated");
                }
                if self.resolver.types.as_primitive(sub_ty) == Some(PrimitiveType::Ratio) {
                    self.prim(PrimitiveType::Number)
                } else {
                    sub_ty
                }
            }
        }
    }
}

impl<'a> ExprChecker<'a> {
    pub(super) fn upper_bound(&self, ty: TypeId) -> bool {
        self.resolver.types.as_primitive(ty) == Some(PrimitiveType::UpperBound)
    }
    pub(super) fn bare_zero(&self, e: ExprId) -> bool {
        matches!(self.body.exprs().get(unwrap_group(self.body,e)), Some(HirExpr::Literal(Literal::Int(n))) if self.body.text(*n)==Some("0"))
    }
    /// Reports whether every value leaf in `expr` is a bare string literal or `null`
    /// (never an explicit `asset(...)` call or typed `AssetRef<Image>` binding).
    pub(super) fn is_untyped_string_literal_tree(&self, expr: ExprId) -> bool {
        let b = self.body;
        let leaves = domains::branches(b, expr);
        !leaves.is_empty()
            && leaves.into_iter().all(|leaf| match b.exprs().get(leaf) {
                Some(HirExpr::Literal(Literal::Str(_) | Literal::RawStr(_) | Literal::Null)) => {
                    true
                }
                Some(HirExpr::Binary {
                    op: crate::hir::BinaryOp::Coalesce,
                    lhs,
                    rhs,
                }) => {
                    self.is_untyped_string_literal_tree(*lhs)
                        && self.is_untyped_string_literal_tree(*rhs)
                }
                _ => false,
            })
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    pub(super) async fn check_binary(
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
            return if [l, r].contains(&TypeId::ERROR) {
                TypeId::ERROR
            } else {
                bool_ty
            };
        }
        // A quotient's result hint need not describe either operand.
        let left_hint = match op {
            Op::Equal
            | Op::NotEqual
            | Op::Less
            | Op::LessEqual
            | Op::Greater
            | Op::GreaterEqual => self.branch_hint([lhs, rhs], env),
            Op::Coalesce => want
                .or_else(|| self.branch_hint([lhs, rhs], env))
                .map(|t| self.resolver.types.option(t)),
            Op::Multiply | Op::Divide => None,
            Op::Add | Op::Subtract if want == Some(self.prim(PrimitiveType::Size)) => {
                Some(self.prim(PrimitiveType::Length))
            }
            _ => want,
        };
        let mut left_ty = self.check_expr(lhs, env, left_hint).await;
        let mut left_inner = self.resolver.types.strip_option(left_ty);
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
        if self.upper_bound(left_ty) && (op == Op::Coalesce || t.is_option(right_ty))
            || self.upper_bound(right_ty) && t.is_option(left_ty) && op != Op::Coalesce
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
            return self.prim(PrimitiveType::Bool);
        }

        let right_inner = self.resolver.types.strip_option(right_ty);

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
        if comparison {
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
                    TypeId::ERROR
                }
            }
        }
    }

    pub(super) async fn check_ternary(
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
        if !self.resolver.types.is_indeterminate(cty)
            && self.resolver.types.strip_option(cty) != bool_ty
        {
            self.expr_error(cond, "E205", "ternary condition must be Bool");
        }
        let want = want.or_else(|| self.branch_hint([then_expr, else_expr], env));
        if want.is_none() {
            self.check_keyword_branches(expr_id, [then_expr, else_expr]);
        }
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
        let want_asset_image = want.and_then(|t| self.resolver.types.as_primitive(t))
            == Some(PrimitiveType::AssetImage);
        let yes_inner = self.resolver.types.strip_option(yes);
        let hint = if want_asset_image
            && self.resolver.types.as_primitive(yes_inner) == Some(PrimitiveType::String)
        {
            Some(yes_inner)
        } else {
            want.or_else(|| {
                (self.resolver.types.as_primitive(yes) == Some(PrimitiveType::Size)).then_some(yes)
            })
        };
        let no = self
            .check_guarded_operand(
                (cond, Some(false)),
                else_expr,
                &ExprScope::Nested(std::rc::Rc::new(branch)),
                hint,
            )
            .await;
        let yes = if want_asset_image
            && self.resolver.types.as_primitive(yes_inner) == Some(PrimitiveType::AssetImage)
            && self
                .resolver
                .types
                .as_primitive(self.resolver.types.strip_option(no))
                == Some(PrimitiveType::String)
            && self.is_untyped_string_literal_tree(then_expr)
        {
            let string_ty = self.prim(PrimitiveType::String);
            let mut branch = (**env).clone();
            self.assume(cond, true, &mut branch);
            self.check_guarded_operand(
                (cond, Some(true)),
                then_expr,
                &ExprScope::Nested(std::rc::Rc::new(branch)),
                Some(string_ty),
            )
            .await
        } else {
            yes
        };
        if cty == TypeId::ERROR {
            return cty;
        }
        self.join_values(expr_id, yes, no)
    }
}
