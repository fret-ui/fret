//! Expression worklist, expected types and branch joins.

use super::*;

impl<'a> ExprChecker<'a> {
    pub(super) fn prim(&mut self, p: PrimitiveType) -> TypeId {
        self.resolver.types.primitive(p)
    }

    pub(super) fn check_expr_assigned(
        &mut self,
        expr_id: ExprId,
        env: &LocalEnv,
        expected: TypeId,
    ) -> TypeId {
        let ty = self.check_expr(expr_id, env, Some(expected));
        self.assign_value(expr_id, ty, expected)
    }

    pub(super) fn assign_value(&mut self, expr_id: ExprId, source: TypeId, slot: TypeId) -> TypeId {
        if source == TypeId::ERROR || slot == TypeId::ERROR {
            return TypeId::ERROR;
        }
        if self.resolver.types.assignable_direct(source, slot) {
            return slot;
        }
        let dest_base = self.resolver.types.strip_option(slot);
        // Standard numeric / length coercions (`Int|Ratio -> Number`, `Length -> Size|TrackSize`).
        if !self.resolver.types.is_option(source) {
            let can_coerce = matches!(
                (
                    self.resolver.types.as_primitive(source),
                    self.resolver.types.as_primitive(dest_base)
                ),
                (
                    Some(PrimitiveType::Int | PrimitiveType::Ratio),
                    Some(PrimitiveType::Number)
                ) | (
                    Some(PrimitiveType::NonPercentLength),
                    Some(PrimitiveType::Length)
                ) | (
                    Some(PrimitiveType::Length | PrimitiveType::NonPercentLength),
                    Some(
                        PrimitiveType::Size | PrimitiveType::UpperBound | PrimitiveType::TrackSize
                    )
                )
            );
            if can_coerce {
                return slot;
            }
        }
        let types = &self.resolver.types;
        let expected = types.label(slot);
        let help = if types.is_enum(dest_base) {
            "Use a variant of the expected enum, e.g. `.horizontal` for an orientation, without quotes."
        } else if types.is_option(source) && !types.is_option(slot) {
            "Supply a non-null fallback with `value ?? fallback`."
        } else if matches!(
            types.as_primitive(dest_base),
            Some(PrimitiveType::Length | PrimitiveType::NonPercentLength | PrimitiveType::Size)
        ) {
            "Use an explicit length such as `8dp` or `1rem`."
        } else {
            "Check the destination declaration and pass a value of the expected type."
        };
        let diagnostic = CompilerDiagnostic::error(
            "E205",
            self.universe.path(self.owner.file),
            self.expr_span(expr_id),
            format!(
                "expression type does not match its destination: expected {expected}, found {}",
                types.label(source)
            ),
        )
        .with_suggestion(help);
        self.resolver.diagnostics.push(diagnostic);
        TypeId::ERROR
    }

    pub(super) fn join_values(&mut self, site: ExprId, left: TypeId, right: TypeId) -> TypeId {
        if let Some(ty) = self.resolver.types.merge_branch_types(left, right) {
            return ty;
        }
        self.push_error(
            self.expr_span(site),
            "E205",
            format!(
                "incompatible types {} and {}",
                self.resolver.types.label(left),
                self.resolver.types.label(right)
            ),
        );
        TypeId::ERROR
    }

    pub(super) fn check_expr(
        &mut self,
        id: ExprId,
        env: &LocalEnv,
        expected: Option<TypeId>,
    ) -> TypeId {
        crate::hir::worklist::run(
            self,
            (id, ExprScope::Root(env), expected),
            async |mut frame, (id, scope, hint)| frame.reduce_expr(id, &scope, hint).await,
        )
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    pub(super) async fn check_expr(
        &mut self,
        id: ExprId,
        env: &ExprScope<'e>,
        expected: Option<TypeId>,
    ) -> TypeId {
        self.child((id, env.clone(), expected)).await
    }
    pub(super) async fn check_guarded_operand(
        &mut self,
        guard: (ExprId, Option<bool>),
        id: ExprId,
        env: &ExprScope<'e>,
        expected: Option<TypeId>,
    ) -> TypeId {
        // A match pattern in the operand may rebind a name read by the guard.
        let scope = match env {
            ExprScope::Root(local) => std::rc::Rc::new((**local).clone()),
            ExprScope::Nested(local) => local.clone(),
        };
        self.operand_guards.push((guard.0, guard.1, scope));
        let ty = self.check_expr(id, env, expected).await;
        self.operand_guards.pop();
        ty
    }

    pub(super) async fn check_expr_assigned(
        &mut self,
        id: ExprId,
        env: &ExprScope<'e>,
        expected: TypeId,
    ) -> TypeId {
        let source = self.check_expr(id, env, Some(expected)).await;
        self.assign_value(id, source, expected)
    }
    async fn reduce_expr(
        &mut self,
        expr_id: ExprId,
        env: &ExprScope<'e>,
        expected: Option<TypeId>,
    ) -> TypeId {
        let want = expected.map(|ty| self.resolver.types.strip_option(ty));
        let Some(&expr) = self.body.exprs().get(expr_id) else {
            return self.resolver.types.unknown();
        };
        // A line-height target constrains result arms, never arithmetic inputs.
        let height = want
            .filter(|&t| self.resolver.types.as_primitive(t) == Some(PrimitiveType::LineHeight));
        let want = want.filter(|_| {
            height.is_none() || matches!(expr, HirExpr::Ternary { .. } | HirExpr::Match { .. })
        });
        let before = self.resolver.diagnostics.len();
        if let HirExpr::Literal(Literal::Length(n)) = expr
            && let Some((_, unit)) = self.body.text(n).and_then(split_numeric)
        {
            if !matches!(
                unit,
                "dp" | "px"
                    | "rem"
                    | "vw"
                    | "vh"
                    | "vmin"
                    | "vmax"
                    | "%"
                    | "fr"
                    | "ms"
                    | "s"
                    | "deg"
                    | "rad"
                    | "turn"
                    | "x"
            ) {
                self.expr_error(expr_id, "E104", format!("unknown numeric unit {unit}"));
            }
            if self.body.root().kind == ItemKind::ModOverride
                && matches!(unit, "vw" | "vh" | "vmin" | "vmax")
            {
                self.expr_error(expr_id, "E613", "viewport units are forbidden in Mods");
            }
        }
        let ty = match expr {
            HirExpr::Error => TypeId::ERROR,
            HirExpr::Group(inner) => self.check_expr(inner, env, expected).await,
            HirExpr::Literal(lit) => self.check_literal(lit, want),
            HirExpr::Ident(sym) => self.check_ident(expr_id, sym, env),
            HirExpr::Path(_) | HirExpr::Specialized(_) => self.check_path_expr(expr_id, env),
            HirExpr::TokenRef(segs, ns) => {
                if self.body.root().kind == ItemKind::Fn
                    && ns == 0
                    && matches!(
                        segs.get(self.body.names())
                            .and_then(|s| s.first())
                            .and_then(|k| self.body.text(*k)),
                        Some("env" | "view")
                    )
                {
                    self.expr_error(expr_id, "E205", "pure functions cannot read ambient tokens");
                }
                if self.body.root().kind == ItemKind::Computed {
                    self.expr_error(
                        expr_id,
                        "E413",
                        "module computed values cannot read scoped theme tokens",
                    );
                }
                self.check_token_ref(expr_id, segs, ns)
            }
            HirExpr::HandleRef(_) => self.prim(PrimitiveType::U64),
            HirExpr::DotMember {
                name,
                args,
                has_argument_list,
            } => {
                if has_argument_list
                    && matches!(self.body.text(name), Some("transparent" | "inherit"))
                {
                    self.expr_error(expr_id, "E205", "ink sentinels take no argument list");
                }
                if matches!(
                    self.body.text(name),
                    Some("high_contrast" | "reduced_motion")
                ) && (!env.in_pseudo
                    || args.get(self.body.args()).is_some_and(|a| !a.is_empty()))
                {
                    self.expr_error(
                        expr_id,
                        "E211",
                        "environment preferences require an argumentless when condition",
                    );
                }
                self.check_dot_member(expr_id, name, args, env, want).await
            }
            HirExpr::Unary { op, expr: sub } => self.check_unary(expr_id, op, sub, env, want).await,
            HirExpr::Binary { op, lhs, rhs } => {
                self.check_binary(expr_id, op, lhs, rhs, env, want).await
            }
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                self.check_ternary(expr_id, cond, then_expr, else_expr, env, want)
                    .await
            }
            HirExpr::Field { base, field, .. } => self.check_field(expr_id, base, field, env).await,
            HirExpr::Index { base, index, .. } => self.check_index(expr_id, base, index, env).await,
            HirExpr::List(args) => self.check_list(expr_id, args, env, want).await,
            HirExpr::Tuple(args) => self.check_tuple(args, env, want).await,
            HirExpr::Record(args) => self.check_record(expr_id, args, env, want).await,
            HirExpr::FmtString(args) => self.check_fmt_string(expr_id, args, env).await,
            HirExpr::Call { callee, args } => {
                self.check_call(expr_id, callee, args, env, want).await
            }
            HirExpr::Match { input, arms } => self.check_match_expr(input, arms, env, want).await,
            HirExpr::Block(block) => self.check_expr_block(block, env, expected).await,
            HirExpr::Lambda { body: body_e, .. } => self.check_expr(body_e, env, want).await,
        };
        if self.resolver.types.is_option(ty)
            && self
                .resolver
                .types
                .as_primitive(self.resolver.types.strip_option(ty))
                == Some(PrimitiveType::UpperBound)
        {
            self.expr_error(
                expr_id,
                "E205",
                "UpperBound? cannot distinguish null from .unbounded",
            );
        }
        let ty = if self.resolver.diagnostics[before..]
            .iter()
            .any(|d| d.severity == crate::Severity::Error)
        {
            TypeId::ERROR
        } else {
            ty
        };
        // Preserve the destination of a widened length in the expression map.
        // Host payload validation inspects the complete signed sum at this site,
        // while its individual operands must remain scalar for arithmetic.
        self.operand_types[expr_id.index()] = self.resolver.types.as_primitive(ty);
        let recorded = match want {
            Some(size)
                if self.resolver.types.as_primitive(size) == Some(PrimitiveType::Size)
                    && self.resolver.types.as_primitive(ty) == Some(PrimitiveType::Length) =>
            {
                size
            }
            _ => ty,
        };
        if let Some(slot) = self.expr_types.get_mut(expr_id.index()) {
            *slot = Some(recorded);
        }
        if let Some(height) = height
            && !self.resolver.types.is_option(ty)
            && self.valid_line_height(expr_id, env, ty)
        {
            return height;
        }
        ty
    }

    async fn check_expr_block(
        &mut self,
        block: Block,
        env: &ExprScope<'e>,
        expected: Option<TypeId>,
    ) -> TypeId {
        let mut inner = (**env).clone();
        let mut last = None;
        for &stmt in self.body.block(block).unwrap_or_default() {
            if let HirStmt::Expr(e) = stmt {
                last = Some(e);
            } else {
                self.check_stmt(stmt, &mut inner, false);
            }
        }
        match last {
            Some(e) => {
                self.check_expr(e, &ExprScope::Nested(std::rc::Rc::new(inner)), expected)
                    .await
            }
            None => self.resolver.types.unknown(),
        }
    }
}
