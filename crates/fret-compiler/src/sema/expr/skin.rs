//! Style rules, selectors and skin arguments.

use super::*;

// Match only axes supplied by this node. A block-axis host can still
// query an enclosing inline-axis host and vice versa.
pub(in crate::sema) fn container_axes(body: &BodyHir, id: Option<NodeId>) -> u8 {
    let Some(node) = id.and_then(|id| body.nodes().get(id)) else {
        return 0;
    };
    let axis = crate::sema::component::structure::node_items(body, node).find_map(|stmt| {
        let HirStmt::Attach(id) = stmt else {
            return None;
        };
        let attachment = body.attachments().get(id)?;
        if !matches!(
            attachment.kind,
            crate::hir::AttachmentKind::Directive(fret_syntax::BuiltinDirective::Container)
        ) {
            return None;
        }
        attachment
            .args
            .get(body.args())?
            .iter()
            .find_map(|arg| match *arg {
                HirArg::Named(name, value) if body.text(name) == Some("axis") => {
                    dot_member_name(body, unwrap_group(body, value))
                }
                _ => None,
            })
    });
    match axis {
        Some("inline") => 1,
        Some("block") => 2,
        Some("size" | "both") => 3,
        _ => 0,
    }
}

pub(in crate::sema) fn container_query_axes(body: &BodyHir, expr: HirExpr) -> u8 {
    let HirExpr::Field { base, field, .. } = expr else {
        return 0;
    };
    if !matches!(body.exprs().get(unwrap_group(body, base)), Some(HirExpr::Ident(s)) if body.text(*s) == Some("container"))
    {
        return 0;
    }
    match body.text(field) {
        Some("w") => 1,
        Some("h") => 2,
        Some("size") => 3,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct StyleGuard {
    axes: u8,
    interactive: bool,
}
impl StyleGuard {
    pub(super) fn queries_container(self) -> bool {
        self.axes != 0
    }
    fn add_axes(&mut self, body: &BodyHir, env: &LocalEnv, e: ExprId) {
        provenance::any(body, e, env, |_, expr| {
            self.axes |= container_query_axes(body, expr);
            false
        });
    }
    fn invalid(self) -> bool {
        self.queries_container() && self.interactive
    }
    fn changes_box(self, axes: u8, property: Option<fret_loader::schema::BuiltinProp>) -> bool {
        self.axes & axes != 0 && property.is_some_and(|p| p.changes_container_box())
    }
}

impl LocalEnv {
    pub(super) fn changes_queried_box(
        &self,
        body: &BodyHir,
        prop: Option<fret_loader::schema::BuiltinProp>,
    ) -> bool {
        self.style_guard.queries_container()
            && self
                .style_guard
                .changes_box(container_axes(body, self.native_node), prop)
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_rule(&mut self, rid: Handle<crate::hir::RuleArm>, env: &LocalEnv) {
        if let Some(rule) = self.body.rules().get(rid) {
            let mut branch_env = env.clone();

            for (condition, block) in crate::sema::rule_branches(self.body, rule) {
                let mut local = branch_env.clone();
                if let Some(e) = condition {
                    let guard = self.resolve_style_guard(&branch_env, e);
                    if guard.style_guard.invalid() {
                        self.expr_error(
                            e,
                            "E308",
                            "container queries require non-interactive guards",
                        );
                    }
                    local.style_guard = guard.style_guard;
                    branch_env.style_guard = guard.style_guard;
                    // Later arms also depend on the negation of this guard.
                    local.restrict_hud_scale |= guard.restrict_hud_scale;
                    branch_env.restrict_hud_scale |= guard.restrict_hud_scale;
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
    fn resolve_style_guard(&mut self, env: &LocalEnv, e: ExprId) -> LocalEnv {
        let mut guard = env.clone();
        guard.in_pseudo = true;
        // Axes determine the dimensional comparison rules. Dot members must
        // wait until typing distinguishes enum variants from predicates.
        guard.style_guard.add_axes(self.body, env, e);
        let boolean = self.prim(PrimitiveType::Bool);
        let ty = self.check_expr(e, &guard, Some(boolean));
        if !self.resolver.types.is_indeterminate(ty) && ty != boolean {
            self.expr_error(e, "E205", "when guard must be Bool");
        }
        guard.restrict_hud_scale |= guard.style_guard.queries_container();
        provenance::any(self.body, e, env, |id, expr| {
            match expr {
                HirExpr::DotMember { name, .. } if self.expr_types[id.index()] == Some(boolean) => {
                    let name = self.body.text(name).unwrap_or_default();
                    let read = match name {
                        "high_contrast" | "reduced_motion" => Some((0, true)),
                        "rtl" => {
                            crate::sema::lut::pseudo::<u16>(name).map(|m| (u32::from(m), false))
                        }
                        _ => crate::sema::lut::pseudo::<u32>(name).map(|m| (m, true)),
                    };
                    if let Some((mask, wide)) = read {
                        guard.restrict_hud_scale = true;
                        guard.style_guard.interactive |=
                            !fret_loader::PseudoStateMask::allowed_in_container(mask, wide);
                    }
                }
                HirExpr::Field { .. } if self.body.state_receiver(id).is_some() => {
                    guard.restrict_hud_scale = true;
                    guard.style_guard.interactive = true;
                }
                _ => {}
            }
            false
        });
        guard
    }

    // Only selector leaves can resolve a skin symbol in a value expression.
    // Spread heads are resolved separately by check_skin_spread.
    pub(super) fn check_skin_operand(&mut self, id: ExprId) {
        if !self.skin_operands.contains(&id) {
            self.expr_error(
                id,
                "E416",
                "skins are static symbols and cannot be used as runtime values",
            );
        }
    }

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
        self.check_expanded_guard(target, owner, env);
        self.binding_targets.insert(
            target.index(),
            BindingTarget::Declaration(owner, ItemKind::Skin),
        );
        let locals = env.locals.keys().map(String::as_str).collect();
        for (e, expected) in self.skin_arguments(target, args, owner, skin) {
            let parameter = body.root().kind == ItemKind::Skin
                && matches!(body.exprs().get(unwrap_group(body,e)),Some(HirExpr::Ident(id)) if body.text(*id).and_then(|n|env.locals.get(n)).is_some_and(|v|v.is_param));
            let is_enum = expected.is_some_and(|ty| {
                let types=&self.resolver.types;
                matches!(types.get(types.strip_option(ty)),TypeKind::Nominal(d) if matches!(d.kind,NominalKind::Enum|NominalKind::PreludeEnum))
            });
            if !parameter
                && !super::directives::is_constant_discrete_arg(
                    self.universe,
                    self.owner.file,
                    body,
                    e,
                    is_enum,
                    &locals,
                )
                && (provenance::any(body, e, env, |_, expr| {
                    matches!(expr,HirExpr::DotMember {name,..}
                    if body.text(name).is_some_and(|n|crate::sema::lut::pseudo::<u32>(n).is_some() || matches!(n,"high_contrast"|"reduced_motion"|"rtl")))
                }) || self.immutable_constant(e, env).is_none())
            {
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
                HirExpr::Binary {
                    op: crate::hir::BinaryOp::Coalesce,
                    lhs,
                    rhs,
                } => {
                    frame.child(lhs).await;
                    frame.child(rhs).await;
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
                    let leaves = super::domains::branches(frame.body, eid);
                    frame.skin_operands.extend(leaves.iter().copied());
                    let ty = frame.check_expr(eid, env, None);
                    for leaf in leaves {
                        if let Some(owner) = frame.check_skin_args(leaf, env) {
                            frame.check_expanded_guard(leaf, owner, env);
                        }
                    }
                    ty
                }
            }
        })
    }
}

impl ExprChecker<'_> {
    // Follow spreads with the caller's guard, but resolve names in each skin's
    // own module. Visiting each (skin, guard) once bounds diamonds and cycles.
    fn check_expanded_guard(&mut self, site: ExprId, owner: OwnerId, env: &LocalEnv) {
        use fret_loader::schema::BuiltinProp;
        let axes = container_axes(self.body, env.native_node);
        if axes == 0 && env.style_guard == StyleGuard::default() {
            return;
        }
        let mut seen = BTreeSet::new();
        let mut pending = vec![(owner, env.style_guard)];
        while let Some((owner, guard)) = pending.pop() {
            if !seen.insert((owner, guard)) {
                continue;
            }
            let Some((snapshot, _, body)) = self.universe.body(owner) else {
                continue;
            };
            let mut skin_checker = None;
            let mut blocks: Vec<_> = body
                .skins()
                .values()
                .iter()
                .map(|skin| (skin.effects, guard))
                .collect();
            while let Some((block, guard)) = blocks.pop() {
                for &stmt in body.block(block).unwrap_or_default() {
                    match stmt {
                        HirStmt::Rule(id) => {
                            let Some(rule) = body.rules().get(id) else {
                                continue;
                            };
                            let mut branch = guard;
                            for (condition, child) in crate::sema::rule_branches(body, rule) {
                                if let Some(e) = condition {
                                    let (checker, scope) = skin_checker.get_or_insert_with(|| {
                                        let mut checker = ExprChecker::new(
                                            self.universe,
                                            owner,
                                            snapshot,
                                            body,
                                            0,
                                        );
                                        let scope = checker.skin_scope();
                                        (checker, scope)
                                    });
                                    scope.style_guard = branch;
                                    branch = checker.resolve_style_guard(scope, e).style_guard;
                                }
                                if branch.invalid() {
                                    self.expr_error(
                                        site,
                                        "E308",
                                        "container queries require non-interactive guards",
                                    );
                                    return;
                                }
                                blocks.push((child, branch));
                            }
                        }
                        HirStmt::SkinMatch(_) => blocks.extend(
                            crate::sema::rule_blocks(body, stmt)
                                .into_iter()
                                .map(|child| (child, guard)),
                        ),
                        HirStmt::Control(Control::Scope, child) => blocks.push((child, guard)),
                        HirStmt::Control(Control::Spread(_), child) => {
                            for &item in body.block(child).unwrap_or_default() {
                                if let HirStmt::Expr(e) = item
                                    && let Some(name) = body_path_string(body, e)
                                    && let Some(sym) = self.universe.resolve(owner.file, &name)
                                    && sym.kind == ItemKind::Skin
                                {
                                    pending.push((sym.owner, guard));
                                }
                            }
                        }
                        HirStmt::Attr(id) => {
                            if let Some(HirAttr::Property(Some(key), _)) = body.attrs().get(id)
                                && guard.changes_box(
                                    axes,
                                    body.text(*key).and_then(BuiltinProp::from_name),
                                )
                            {
                                self.expr_error(
                                    site,
                                    "E304",
                                    "a container query cannot change its own outer box",
                                );
                                return;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}
