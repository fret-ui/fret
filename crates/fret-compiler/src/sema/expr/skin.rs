//! Style rules, selectors and skin arguments.

use super::*;

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_rule(&mut self, rid: Handle<crate::hir::RuleArm>, env: &LocalEnv) {
        if let Some(rule) = self.body.rules().get(rid) {
            let mut branch_env = env.clone();
            for (condition, block) in crate::sema::rule_branches(self.body, rule) {
                let mut local = branch_env.clone();
                if let Some(e) = condition {
                    let mut guard = branch_env.clone();
                    guard.in_pseudo = true;
                    guard.container_query = provenance::any(
                        self.body,
                        e,
                        &guard,
                        |_, x| matches!(x, HirExpr::Field { base, .. } if body_path_string(self.body, base).as_deref() == Some("container")),
                    );
                    let boolean = self.prim(PrimitiveType::Bool);
                    let ty = self.check_expr(e, &guard, Some(boolean));
                    if !self.resolver.types.is_indeterminate(ty) && ty != boolean {
                        self.expr_error(e, "E205", "when guard must be Bool");
                    }
                    // Later arms also depend on the negation of this guard.
                    let restricted = guard.container_query
                        || provenance::any(self.body, e, &guard, |id, expr| match expr {
                            HirExpr::DotMember { name, .. } => {
                                self.body.text(name).is_some_and(|name| {
                                    crate::sema::lut::pseudo::<u32>(name).is_some()
                                        || matches!(
                                            name,
                                            "rtl" | "high_contrast" | "reduced_motion"
                                        )
                                })
                            }
                            HirExpr::Field { .. } => {
                                crate::sema::component::state_receiver(self.body, id).is_some()
                            }
                            _ => false,
                        });
                    local.restrict_hud_scale |= restricted;
                    branch_env.restrict_hud_scale |= restricted;
                    self.assume(e, true, &mut local);
                    self.assume(e, false, &mut branch_env);
                    local.scroll_guard |= self.reads_scroll(e, env);
                }
                self.check_block_stmts(block, &mut local, true).await;
            }
        }
    }
}

impl<'a> ExprChecker<'a> {
    pub(super) fn check_skin_spread(&mut self, block: Block, env: &LocalEnv) {
        let body = self.body;
        let Some(target) = body
            .block(block)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            })
        else {
            return;
        };
        let args = body.block_arguments(block).unwrap_or_default();
        let skin = body_path_string(body, target)
            .and_then(|name| self.universe.resolve(self.owner.file, &name))
            .filter(|sym| sym.kind == ItemKind::Skin)
            .and_then(|sym| {
                self.universe
                    .body(sym.owner)
                    .map(|(_, _, skin)| (sym.owner, skin))
            });
        let Some((owner, skin)) = skin else {
            if !body_path_string(body, target)
                .is_some_and(|name| self.unresolved_call(target, &name))
            {
                self.expr_error(target, "E416", "expected a skin spread target");
            }
            for e in args
                .get(body.args())
                .unwrap_or_default()
                .iter()
                .copied()
                .filter_map(actual)
            {
                self.check_expr(e, env, None);
            }
            return;
        };
        self.binding_targets.insert(
            target.index(),
            BindingTarget::Declaration(owner, ItemKind::Skin),
        );
        for (e, expected) in self.skin_arguments(target, args, owner, skin) {
            if matches!(body.exprs().get(e), Some(HirExpr::TokenRef(..))) {
                self.expr_error(
                    e,
                    "E416",
                    "skin spread arguments require discrete parameters or constants",
                );
            }
            let ty = self.check_expr(e, env, expected);
            self.check_skin_selector(owner, e, ty, expected);
        }
    }

    pub(super) fn skin_arguments(
        &mut self,
        call: ExprId,
        args: crate::hir::Slice<HirArg>,
        owner: OwnerId,
        skin: &BodyHir,
    ) -> Vec<(ExprId, Option<TypeId>)> {
        let params = skin.params().values();
        let bound = self.bind_arguments(call, args, owner, skin, params);
        // Skin annotations are closed over the declaration, even inside a generic component.
        let subst = TypeSubst::new();
        args.get(self.body.args())
            .unwrap_or_default()
            .iter()
            .zip(bound.actual_to_formal)
            .filter_map(|(&arg, formal)| {
                let e = actual(arg)?;
                let expected = formal
                    .and_then(|i| params[i].ty)
                    .and_then(|t| self.resolver.resolve_hir_type(owner, skin, t, &subst).ok());
                Some((e, expected))
            })
            .collect()
    }

    pub(super) fn check_skin_selector(
        &mut self,
        owner: OwnerId,
        e: ExprId,
        ty: TypeId,
        expected: Option<TypeId>,
    ) {
        if let Some(expected) = expected
            && !self.resolver.types.assignable_direct(ty, expected)
        {
            self.skin_argument_error(owner, self.expr_span(e), "invalid skin parameter");
        }
    }

    pub(super) fn skin_argument_error(
        &mut self,
        owner: OwnerId,
        site: Option<(u32, u32)>,
        message: impl Into<String>,
    ) {
        let mut diagnostic =
            CompilerDiagnostic::error("E416", self.universe.path(self.owner.file), site, message)
                .with_suggestion("Match the declared skin parameters by name and type. Use Bool or an enum without payloads for a variant axis.");
        if let Some((snapshot, _, _)) = self.universe.body(owner)
            && let Some(span) = owner_span(snapshot, owner)
        {
            diagnostic.related_spans = RelatedSpan {
                path: self.universe.path(owner.file).to_owned(),
                span,
                message: "skin declared here".into(),
            }
            .into();
        }
        self.resolver.diagnostics.push(diagnostic);
    }

    pub(super) fn check_skin_prop_expr(&mut self, eid: ExprId, env: &LocalEnv) -> TypeId {
        crate::hir::worklist::run(self, eid, async |mut frame, eid| {
            let eid = unwrap_group(frame.body, eid);
            let Some(expr) = frame.body.exprs().get(eid) else {
                return frame.resolver.types.unknown();
            };
            match *expr {
                HirExpr::List(args) => {
                    for arg in args.get(frame.body.args()).unwrap_or_default() {
                        if let HirArg::Value(e) = *arg {
                            frame.child(e).await;
                        }
                    }
                    frame.prim(PrimitiveType::U64)
                }
                HirExpr::Ternary {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    let bool_ty = frame.prim(PrimitiveType::Bool);
                    let cty = frame.check_expr(cond, env, Some(bool_ty));
                    frame.reject_nullable_bool(cond, cty);
                    frame.child(then_expr).await;
                    frame.child(else_expr).await;
                    frame.prim(PrimitiveType::U64)
                }
                _ => {
                    frame.check_skin_args(eid, env);
                    frame.check_expr(eid, env, None)
                }
            }
        })
    }
}
