//! Context providers, channel bindings and writable places.

use super::*;

impl<'a> ExprChecker<'a> {
    pub(super) fn check_provide_stmt(&mut self, op: BindOp, pb: Block, env: &LocalEnv) {
        let stmts = self.body.block(pb).unwrap_or_default();
        let ctx_name = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => body_path_string(self.body, e),
            HirStmt::Binder(sym) => self.body.text(sym).map(str::to_owned),
            _ => None,
        });
        let expected_ty = ctx_name
            .as_deref()
            .and_then(|n| self.resolve_context_type(n));
        match op {
            BindOp::Writable => {
                if let Some(pblock) = stmts.iter().find_map(|s| match *s {
                    HirStmt::Control(Control::Place, b) => Some(b),
                    _ => None,
                }) {
                    let place_ty = self.check_place_block(pblock, env);
                    if let Some(exp) = expected_ty {
                        self.check_channel_type(
                            place_ty,
                            exp,
                            owner_span(self.snapshot, self.owner),
                        );
                    }
                }
            }
            BindOp::Forward => {
                // In `provide ctx <=>? expr`, the context name may be the first expr (if path)
                // and the forwarded expression is the last expr.
                let val_expr = stmts.iter().rev().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                });
                if let Some(eid) = val_expr {
                    self.check_forward_channel_expr(eid, env, expected_ty);
                }
            }
            BindOp::Value => {
                let val_expr = stmts.iter().rev().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                });
                if let Some(eid) = val_expr {
                    if let Some(exp) = expected_ty {
                        self.check_expr_assigned(eid, env, exp);
                    } else {
                        self.check_expr(eid, env, None);
                    }
                }
            }
        }
    }

    pub(super) fn check_consume_stmt(&mut self, is_inout: bool, cb: Block, env: &mut LocalEnv) {
        let stmts = self.body.block(cb).unwrap_or_default();
        let mut names = Vec::new();
        for s in stmts {
            match *s {
                HirStmt::Binder(sym) => {
                    if let Some(t) = self.body.text(sym) {
                        names.push(t.to_owned());
                    }
                }
                HirStmt::Expr(e) if names.is_empty() => {
                    if let Some(p) = body_path_string(self.body, e) {
                        names.push(p);
                    }
                }
                _ => {}
            }
        }
        let ctx_name = names.first().map(String::as_str).unwrap_or_default();
        let local_name = names.get(1).cloned().unwrap_or_else(|| ctx_name.to_owned());
        let ctx_ty = self
            .resolve_context_type(ctx_name)
            .unwrap_or_else(|| self.resolver.types.unknown());
        if let Some(ann_h) = stmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        }) && let Ok(ann_ty) = self
            .resolver
            .resolve_hir_type(self.owner, self.body, ann_h, &env.subst)
        {
            self.check_channel_type(
                ann_ty,
                ctx_ty,
                checked_span(self.snapshot, self.owner, ann_h),
            );
        }
        if let Some(def_e) = stmts
            .iter()
            .rev()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            })
            .filter(|&e| body_path_string(self.body, e).as_deref() != Some(ctx_name))
        {
            self.check_expr_assigned(def_e, env, ctx_ty);
        }
        env.bind(local_name.clone(), ctx_ty, is_inout, true, false);
        if is_inout
            && let Some(sym) = self.universe.resolve(self.owner.file, ctx_name)
            && let Some((_, _, ctx)) = self.universe.body(sym.owner)
            && !ctx
                .block(ctx.root().fields)
                .unwrap_or_default()
                .iter()
                .any(|s| matches!(s, HirStmt::Expr(_)))
            && let Some(local) = env.locals.get_mut(&local_name)
        {
            local.maybe_provided = true;
            local.unbacked = true;
        }
    }

    fn resolve_context_type(&mut self, name: &str) -> Option<TypeId> {
        let sym = self
            .universe
            .resolve(self.owner.file, name)
            .filter(|s| s.kind == ItemKind::Context)?;
        let (_, _, body) = self.universe.body(sym.owner)?;
        let th = body
            .block(body.root().fields)?
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })?;
        self.resolver
            .resolve_hir_type(sym.owner, body, th, &TypeSubst::new())
            .ok()
    }

    pub(super) fn check_channel_binding_block(
        &mut self,
        op: BindOp,
        bblock: Block,
        env: &LocalEnv,
        expected: Option<TypeId>,
    ) {
        let stmts = self.body.block(bblock).unwrap_or_default();
        match op {
            BindOp::Writable => {
                if let Some(pb) = stmts.iter().find_map(|s| match *s {
                    HirStmt::Control(Control::Place, b) => Some(b),
                    _ => None,
                }) {
                    if self.place_may_be_omitted(pb, env) {
                        self.resolver.error_owner(
                            self.owner,
                            "E407",
                            "a potentially read-only port requires a forwarding binding",
                        );
                    }
                    let place_ty = self.check_place_block(pb, env);
                    if let Some(exp) = expected {
                        self.check_channel_type(
                            place_ty,
                            exp,
                            owner_span(self.snapshot, self.owner),
                        );
                    }
                }
            }
            BindOp::Forward => {
                if let Some(eid) = stmts.iter().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                }) {
                    self.check_forward_channel_expr(eid, env, expected);
                }
            }
            BindOp::Value => {
                if let Some(eid) = stmts.iter().find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                }) {
                    if let Some(exp) = expected {
                        self.check_expr_assigned(eid, env, exp);
                    } else {
                        self.check_expr(eid, env, None);
                    }
                }
            }
        }
    }

    fn check_forward_channel_expr(
        &mut self,
        eid: ExprId,
        env: &LocalEnv,
        expected: Option<TypeId>,
    ) {
        // Forwarding operands are channel references. Only a final fallback is a value read.
        let mut pending = vec![eid];
        while let Some(id) = pending.pop() {
            let id = unwrap_group(self.body, id);
            if let Some(HirExpr::Binary {
                op: crate::hir::BinaryOp::Coalesce,
                lhs,
                rhs,
            }) = self.body.exprs().get(id)
            {
                pending.extend([*rhs, *lhs]);
                continue;
            }
            let (ty, maybe_provided) = self.channel_operand(id, env, expected);
            if !pending.is_empty() && !maybe_provided {
                self.push_error(
                    self.expr_span(id),
                    "E407",
                    "an unconditional place must end the forwarding chain",
                );
            }
            if let Some(exp) = expected {
                if self.is_writable_expr(id, env) || maybe_provided {
                    self.check_channel_type(ty, exp, self.expr_span(id));
                } else {
                    self.assign_value(id, ty, exp);
                }
            }
        }
    }

    pub(super) fn check_channel_type(
        &mut self,
        actual: TypeId,
        expected: TypeId,
        span: Option<(u32, u32)>,
    ) {
        if actual == expected
            || self.resolver.types.is_indeterminate(actual)
            || self.resolver.types.is_indeterminate(expected)
        {
            return;
        }
        self.push_error(
            span,
            "E407",
            "a writable channel must match the exact declared type",
        );
    }

    pub(super) fn channel_operand(
        &mut self,
        id: ExprId,
        env: &LocalEnv,
        hint: Option<TypeId>,
    ) -> (TypeId, bool) {
        let mut root = unwrap_group(self.body, id);
        while let Some(HirExpr::Field { base, .. } | HirExpr::Index { base, .. }) =
            self.body.exprs().get(root)
        {
            root = unwrap_group(self.body, *base);
        }
        if let Some(n) = body_path_string(self.body, root)
            && env.requires_forwarding(&n)
        {
            if env.locals.get(&n).is_some_and(|l| !l.unbacked) {
                return (self.check_expr(id, env, hint), true);
            }
            let mut channel_env = env.clone();
            if let Some(l) = channel_env.locals.get_mut(&n) {
                l.unbacked = false;
            }
            (self.check_expr(id, &channel_env, hint), true)
        } else {
            (self.check_expr(id, env, hint), false)
        }
    }

    fn is_writable_expr(&self, eid: ExprId, env: &LocalEnv) -> bool {
        let mut eid = unwrap_group(self.body, eid);
        while let Some(HirExpr::Field {
            base,
            optional: false,
            ..
        }) = self.body.exprs().get(eid)
        {
            eid = unwrap_group(self.body, *base);
        }
        matches!(self.body.exprs().get(eid),Some(HirExpr::Ident(sym)) if self.body.text(*sym).and_then(|n| env.locals.get(n)).is_some_and(|l|l.writable))
    }

    pub(super) fn place_may_be_omitted(&self, b: Block, env: &LocalEnv) -> bool {
        self.body
            .block(b)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => body_path_string(self.body, e),
                _ => None,
            })
            .is_some_and(|n| env.requires_forwarding(&n))
    }

    pub(super) fn check_place_block(&mut self, pblock: Block, env: &LocalEnv) -> TypeId {
        let stmts = self.body.block(pblock).unwrap_or_default();
        let root_expr = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        let mut ty = match root_expr {
            Some(e) => {
                if let Some(name) = body_path_string(self.body, e)
                    && !env.locals.contains_key(&name)
                    && self.universe.resolve(self.owner.file, &name).is_none()
                {
                    self.push_error(
                        self.expr_span(e),
                        "E407",
                        format!("unknown writable place `{name}`"),
                    );
                    TypeId::ERROR
                } else {
                    if let Some(name) = body_path_string(self.body, e)
                        && env.locals.get(&name).is_some_and(|l| !l.writable)
                    {
                        self.push_error(
                            self.expr_span(e),
                            "E407",
                            "expected a writable place, this binding is read-only",
                        );
                    }
                    if let Some(name) = body_path_string(self.body, e)
                        && !env.locals.contains_key(&name)
                        && let Some(sym) = self.universe.resolve(self.owner.file, &name)
                        && sym.kind == ItemKind::Extern
                        && let Some((_, _, body)) = self.universe.body(sym.owner)
                        && body
                            .block(body.root().fields)
                            .unwrap_or_default()
                            .iter()
                            .any(|s| matches!(*s, HirStmt::Modifier(k) if body.text(k) == Some("readonly")))
                    {
                        self.push_error(
                            self.expr_span(e),
                            "E407",
                            format!("cannot write through readonly extern `{name}`"),
                        );
                    }
                    self.channel_operand(e, env, None).0
                }
            }
            None => self.resolver.types.unknown(),
        };
        for s in stmts {
            match *s {
                HirStmt::Control(Control::Field, fb) => {
                    if let Some(base) = root_expr
                        && let Some(member) = self
                            .body
                            .block(fb)
                            .unwrap_or_default()
                            .iter()
                            .find_map(|s| match *s {
                                HirStmt::Modifier(n) => self.body.text(n),
                                _ => None,
                            })
                    {
                        self.check_bus_dot(base, member, env);
                    }
                    if let Some(member) =
                        self.body
                            .block(fb)
                            .unwrap_or_default()
                            .iter()
                            .find_map(|x| match *x {
                                HirStmt::Modifier(sym)
                                | HirStmt::Label(sym)
                                | HirStmt::Binder(sym) => self.body.text(sym),
                                _ => None,
                            })
                        && let Some((_, field_ty)) = self.resolver.types.field(ty, member)
                    {
                        ty = field_ty;
                    }
                }
                HirStmt::Control(Control::Index, ib) => {
                    if let Some(idx_e) =
                        self.body
                            .block(ib)
                            .unwrap_or_default()
                            .iter()
                            .find_map(|x| match *x {
                                HirStmt::Expr(e) => Some(e),
                                _ => None,
                            })
                    {
                        self.check_expr(idx_e, env, None);
                    }
                    if let Some(el) = self.resolver.types.list_elem(ty) {
                        ty = el;
                    }
                }
                _ => {}
            }
        }
        ty
    }
}
