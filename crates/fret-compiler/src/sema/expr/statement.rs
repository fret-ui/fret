//! Statement worklist, local declarations and control flow.

use super::*;

impl<'a> ExprChecker<'a> {
    pub(super) fn check_block_stmts(&mut self, block: Block, env: &mut LocalEnv, in_style: bool) {
        self.check_statements(Statements::Block(block), env, in_style);
    }
    pub(super) fn check_stmt(&mut self, stmt: HirStmt, env: &mut LocalEnv, in_style: bool) {
        self.check_statements(Statements::One(stmt), env, in_style);
    }
    fn check_statements(&mut self, stmts: Statements, env: &mut LocalEnv, in_style: bool) {
        let root = (stmts, Box::new(std::mem::take(env)), in_style);
        *env =
            *crate::hir::worklist::run(self, root, async |mut frame, (stmts, mut scope, style)| {
                let items = match &stmts {
                    Statements::Block(b) => frame.body.block(*b).unwrap_or_default(),
                    Statements::One(s) => std::slice::from_ref(s),
                };
                if matches!(stmts, Statements::Block(_)) {
                    frame.check_style_declarations(items);
                }
                for &stmt in items {
                    frame.reduce_stmt(stmt, &mut scope, style).await;
                }
                scope
            });
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_block_stmts(
        &mut self,
        block: Block,
        env: &mut LocalEnv,
        style: bool,
    ) {
        *env = *self
            .child((
                Statements::Block(block),
                Box::new(std::mem::take(env)),
                style,
            ))
            .await;
    }
    pub(super) async fn check_stmt(&mut self, stmt: HirStmt, env: &mut LocalEnv, style: bool) {
        *env = *self
            .child((Statements::One(stmt), Box::new(std::mem::take(env)), style))
            .await;
    }
    async fn reduce_stmt(&mut self, stmt: HirStmt, env: &mut LocalEnv, in_style: bool) {
        if self.defer_node_event_stmt(stmt)
            && let Some((active, queue)) = self.deferred_events.last_mut()
            && env.native_node == Some(*active)
        {
            queue.push((stmt, env.clone()));
            return;
        }
        match stmt {
            HirStmt::Declare(Declaration::Let, b) => self.check_let(b, env),
            HirStmt::Declare(
                kind @ (Declaration::State | Declaration::Computed | Declaration::Output),
                b,
            ) => self.check_declaration(kind, b, env),
            HirStmt::Node(nid) => self.check_node(nid, env).await,
            HirStmt::Slot(sid) => self.check_slot_stmt(sid, env).await,
            HirStmt::Forward(fid) => self.check_forward_stmt(fid, env).await,
            HirStmt::Control(Control::Fill(parens), fb) => {
                self.check_fill_stmt(fb, env, parens).await
            }
            HirStmt::Control(Control::If, ib) => self.check_if_stmt(ib, env, in_style).await,
            HirStmt::Control(Control::Match, mb) => self.check_match_stmt(mb, env, in_style).await,
            HirStmt::Control(Control::For, fb) => self.check_for_stmt(fb, env).await,
            HirStmt::Control(Control::Provide(op), pb) => self.check_provide_stmt(op, pb, env),
            HirStmt::Control(Control::Consume(is_inout), cb) => {
                self.check_consume_stmt(is_inout, cb, env);
            }
            HirStmt::Control(Control::On(_), ob) => self.check_on_stmt(ob, env).await,
            HirStmt::Control(Control::WriteIntent, _)
                if self.body.root().kind == ItemKind::Keyframes =>
            {
                let owner = self.owner;
                self.resolver
                    .error_owner(owner, "E504", "keyframes cannot emit events")
            }
            HirStmt::Control(Control::Emit, eb) => self.check_emit_stmt(eb, env),
            HirStmt::Control(Control::WriteIntent, wb) => self.check_write_intent_stmt(wb, env),
            HirStmt::Control(Control::Set, sb) => self.check_set_stmt(sb, env),
            HirStmt::Control(Control::CommandContext, cb) => {
                for s in self.body.block(cb).unwrap_or_default() {
                    if let HirStmt::Attr(aid) = *s
                        && let Some(HirAttr::Property(_, eid)) = self.body.attrs().get(aid)
                    {
                        self.check_expr(*eid, env, None);
                    }
                }
            }
            HirStmt::Control(Control::Spread(_), sc) if self.body.root().kind == ItemKind::Skin => {
                self.check_skin_spread(sc, env);
            }
            HirStmt::SkinMatch(id) => {
                if let Some(m) = self.body.skin_matches().get(id) {
                    self.check_match_arms(m.arms, Some(m.input), env, true, true)
                        .await;
                }
            }
            HirStmt::Rule(rid) => self.check_rule(rid, env).await,
            HirStmt::Attr(aid) => self.check_attr(aid, env, in_style),
            HirStmt::Control(Control::Override | Control::Part, block) => {
                let mut nested = env.clone();
                nested.restrict_hud_scale = true;
                self.check_block_stmts(block, &mut nested, in_style).await;
            }
            HirStmt::Control(Control::Scope | Control::Handler | Control::ExportGroup(_), b) => {
                self.check_nested_block(b, env, in_style).await
            }
            HirStmt::Motion(crate::hir::Motion::Frame, b) => {
                self.check_block_stmts(b, env, true).await
            }
            HirStmt::Motion(crate::hir::Motion::Choreography, cb) => {
                for s in self.body.block(cb).unwrap_or_default() {
                    if let HirStmt::Expr(eid) = *s {
                        let ty = self.check_expr(eid, env, None);
                        self.check_observer_states(cb, eid, ty, env);
                    }
                }
            }
            _ => {}
        }
    }
}

impl<'a> ExprChecker<'a> {
    /// Checks direct declarations within each cascade segment.
    pub(super) fn check_style_declarations(&mut self, items: &[HirStmt]) {
        let mut direct = UniqueDeclTable::default();
        for &stmt in items {
            let HirStmt::Attr(id) = stmt else {
                if matches!(
                    stmt,
                    HirStmt::Control(Control::Spread(_), _)
                        | HirStmt::Rule(_)
                        | HirStmt::SkinMatch(_)
                ) {
                    direct = UniqueDeclTable::default();
                }
                continue;
            };
            match self.body.attrs().get(id) {
                Some(HirAttr::Property(Some(k), _)) => {
                    if let Some(key) = self.body.text(*k) {
                        self.record_direct_property(&mut direct, id, key);
                    }
                }
                Some(HirAttr::Spread(_)) => direct = UniqueDeclTable::default(),
                _ => {}
            }
        }
    }
    fn check_let(&mut self, b: Block, env: &mut LocalEnv) {
        let stmts = self.body.block(b).unwrap_or_default();
        let pat = stmts.iter().find_map(|s| match *s {
            HirStmt::Pattern(p) => Some(p),
            _ => None,
        });
        let expected = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(self.owner, self.body, t, &env.subst)
                    .ok()
            });
        let expr_id = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        if let Some(eid) = expr_id {
            let ty = match expected {
                Some(exp) => self.check_expr_assigned(eid, env, exp),
                None => self.check_expr(eid, env, None),
            };
            if let Some(p) = pat {
                let projections = self.projected_values(eid, env);
                let value = domains::integer(self.body, eid, env).or_else(|| {
                    let first = domains::integer(self.body, *projections.first()?, env)?;
                    projections
                        .iter()
                        .all(|v| domains::integer(self.body, *v, env) == Some(first))
                        .then_some(first)
                });
                self.bind_pattern(p, ty, env);
                if let Some(HirPattern::Bind(n)) = self.body.patterns().get(p)
                    && let Some(name) = self.body.text(*n)
                {
                    env.immutable.insert(name.into(), eid);
                    if let Some(i) = value {
                        env.int_constants.insert(name.into(), i);
                    }
                }
            }
        }
    }

    fn check_declaration(&mut self, kind: Declaration, b: Block, env: &mut LocalEnv) {
        let stmts = self.body.block(b).unwrap_or_default();
        let name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Binder(sym) => self.body.text(sym).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        let expected = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(self.owner, self.body, t, &env.subst)
                    .ok()
            });
        let init = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        let ty = if let Some(eid) = init {
            match expected {
                Some(exp) => self.check_expr_assigned(eid, env, exp),
                None => self.check_expr(eid, env, None),
            }
        } else {
            expected.unwrap_or_else(|| self.resolver.types.unknown())
        };
        env.bind(name.clone(), ty, kind == Declaration::State, false, false);
        if kind == Declaration::Computed
            && let Some(init) = init
        {
            env.immutable.insert(name, init);
        }
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    async fn check_nested_block(&mut self, b: Block, env: &LocalEnv, in_style: bool) {
        let mut nested = env.clone();
        self.check_block_stmts(b, &mut nested, in_style).await;
    }

    async fn check_if_stmt(&mut self, ib: Block, env: &LocalEnv, in_style: bool) {
        let stmts = self.body.block(ib).unwrap_or_default();
        let scopes: Vec<Block> = stmts
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Control(Control::Scope | Control::Handler, sc) => Some(sc),
                _ => None,
            })
            .collect();
        let mut yes_env = env.clone();
        let mut no_env = env.clone();
        if let Some(&cond_b) = scopes.first() {
            for cs in self.body.block(cond_b).unwrap_or_default() {
                match *cs {
                    HirStmt::Expr(eid) => {
                        let bool_ty = self.prim(PrimitiveType::Bool);
                        let ty = self.check_expr(eid, env, Some(bool_ty));
                        if self.resolver.types.is_option(ty)
                            || self
                                .resolver
                                .types
                                .as_primitive(ty)
                                .is_some_and(|p| p != PrimitiveType::Bool)
                        {
                            self.expr_error(eid, "E205", "if condition must be Bool");
                        }
                        self.reject_scroll(eid, env);
                        self.assume(eid, true, &mut yes_env);
                        self.assume(eid, false, &mut no_env);
                    }
                    HirStmt::Control(Control::IfLet, ilb) => {
                        let ilstmts = self.body.block(ilb).unwrap_or_default();
                        let pat = ilstmts.iter().find_map(|x| match *x {
                            HirStmt::Pattern(p) => Some(p),
                            _ => None,
                        });
                        let expr = ilstmts.iter().find_map(|x| match *x {
                            HirStmt::Expr(e) => Some(e),
                            _ => None,
                        });
                        // Scrutinee is evaluated in outer `env` BEFORE introducing pattern binders!
                        if let Some(eid) = expr {
                            let scr_ty = self.check_expr(eid, env, None);
                            if let Some(p) = pat {
                                let bare = matches!(self.body.patterns().get(p),Some(HirPattern::Bind(name)) if self.body.text(*name)!=Some("_"));
                                if !self.resolver.types.is_indeterminate(scr_ty)
                                    && !(bare && self.resolver.types.is_option(scr_ty))
                                    && self.patterns_cover(scr_ty, &[p])
                                {
                                    self.expr_error(eid, "E206", "irrefutable if let pattern");
                                }
                                let unwrapped = if self.resolver.types.is_option(scr_ty) {
                                    self.resolver.types.strip_option(scr_ty)
                                } else {
                                    scr_ty
                                };
                                self.bind_match_pattern(p, unwrapped, &mut yes_env);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(&then_b) = scopes.get(1) {
            self.check_block_stmts(then_b, &mut yes_env, in_style).await;
        }
        for s in stmts {
            if let HirStmt::Control(Control::Else, eb) = *s {
                for es in self.body.block(eb).unwrap_or_default() {
                    match *es {
                        HirStmt::Control(Control::Scope | Control::Handler, body_b) => {
                            self.check_block_stmts(body_b, &mut no_env, in_style).await;
                        }
                        HirStmt::Control(Control::If, _) => {
                            self.check_stmt(*es, &mut no_env, in_style).await;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    async fn check_for_stmt(&mut self, fb: Block, env: &LocalEnv) {
        let stmts = self.body.block(fb).unwrap_or_default();
        let patterns: Vec<Handle<HirPattern>> = stmts
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Pattern(p) => Some(p),
                _ => None,
            })
            .collect();
        let mut elem_ty = self.resolver.types.unknown();
        let mut two_dim_virtual = false;
        let mut key_expr = None;

        if let Some(src_b) = stmts.iter().find_map(|s| match *s {
            HirStmt::Control(Control::Source, sb) => Some(sb),
            _ => None,
        }) {
            let sstmts = self.body.block(src_b).unwrap_or_default();
            let mut expr_iter = sstmts.iter().filter_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            });
            let virtual_att = sstmts.iter().find_map(|s| match *s {
                HirStmt::Attach(aid) => self.body.attachments().get(aid),
                _ => None,
            });
            let iter_expr = if let Some(att) = virtual_att {
                for arg in att.args.get(self.body.args()).unwrap_or_default() {
                    if let HirArg::Named(k, x) = *arg
                        && self.body.text(k) == Some("when")
                    {
                        self.check_expr(x, env, None);
                    }
                    if let HirArg::Named(k, x) = *arg
                        && matches!(self.body.text(k), Some("rows" | "cols"))
                    {
                        let count = self.prim(PrimitiveType::Int);
                        self.check_expr_assigned(x, env, count);
                    }
                }
                let two = att.args.get(self.body.args()).unwrap_or_default().iter().any(|x| {
                    matches!(x,HirArg::Named(k,_) if matches!(self.body.text(*k),Some("row_extent"|"col_extent")))
                });
                two_dim_virtual = two;
                if let Some(axis) = env.scroll_axis.as_deref()
                    && axis != "dynamic"
                    && two != (axis == "both")
                {
                    let owner = self.owner;
                    self.resolver.error_owner(
                        owner,
                        "E307",
                        "virtual extent must match static viewport axes",
                    );
                }
                att.args
                    .get(self.body.args())
                    .unwrap_or_default()
                    .iter()
                    .find_map(|a| match *a {
                        HirArg::Value(e) => Some(e),
                        _ => None,
                    })
            } else {
                expr_iter.next()
            };
            key_expr = expr_iter.next();
            if let Some(eid) = iter_expr {
                self.reject_scroll(eid, env);
                let iter_ty = self.check_expr(eid, env, None);
                if virtual_att.is_some()
                    && !self.resolver.types.is_indeterminate(iter_ty)
                    && !self.resolver.types.is_virtual_adapter(iter_ty)
                {
                    self.expr_error(eid, "E205", "@virtual expects a VirtualAdapter");
                }
                if let Some(el) = self.resolver.types.list_elem(iter_ty) {
                    elem_ty = if two_dim_virtual {
                        self.resolver.types.virtual_cell(el)
                    } else {
                        el
                    };
                }
            }
        }

        let mut loop_env = env.clone();
        if let Some(&item_pat) = patterns.first() {
            self.bind_pattern_in(
                item_pat,
                elem_ty,
                &mut loop_env,
                PatternSite::LoopItem {
                    has_index: patterns.len() > 1,
                },
            );
        }
        if let Some(&idx_pat) = patterns.get(1) {
            let int_ty = self.prim(PrimitiveType::Int);
            let idx_ty = if two_dim_virtual {
                self.resolver.types.tuple(vec![int_ty, int_ty])
            } else {
                int_ty
            };
            self.bind_pattern_in(idx_pat, idx_ty, &mut loop_env, PatternSite::LoopIndex);
        }
        if let Some(keid) = key_expr {
            let kty = self.check_expr(keid, &loop_env, None);
            if self.resolver.types.as_primitive(kty) == Some(PrimitiveType::Bool) {
                self.expr_error(keid, "E205", "a retained list key cannot be Bool");
            }
        }
        for s in stmts {
            if let HirStmt::Control(Control::Scope, body_b) = *s {
                self.check_block_stmts(body_b, &mut loop_env, false).await;
            }
        }
    }
}

impl ExprChecker<'_> {
    fn check_observer_states(&mut self, block: Block, site: ExprId, ty: TypeId, env: &LocalEnv) {
        use crate::hir::Motion;
        let base = self.resolver.types.strip_option(ty);
        let boolean = self.resolver.types.as_primitive(base) == Some(PrimitiveType::Bool);
        if !boolean && !self.resolver.types.is_unit_enum(base) {
            self.expr_error(
                site,
                "E205",
                "choreography observes a Bool or a unit enum, optionally nullable",
            );
            return;
        }
        let variants = match self.resolver.types.get(base) {
            TypeKind::Nominal(def) => def.members.len(),
            _ => 2,
        };
        if fret_loader::choreography_slots(variants, base != ty).is_none() {
            self.expr_error(
                site,
                "E205",
                "choreography exceeds 128 states including null",
            );
            return;
        }
        let mut pending = vec![block];
        while let Some(block) = pending.pop() {
            for &stmt in self.body.block(block).unwrap_or_default() {
                match stmt {
                    HirStmt::Motion(Motion::Transition | Motion::States, child) => {
                        pending.push(child)
                    }
                    HirStmt::Motion(Motion::State, state) => {
                        let Some(name) =
                            self.body.block(state).unwrap_or_default().iter().find_map(
                                |s| match *s {
                                    HirStmt::Modifier(k)
                                    | HirStmt::Label(k)
                                    | HirStmt::Binder(k) => self.body.text(k).map(str::to_owned),
                                    HirStmt::Expr(e) => body_path_string(self.body, e),
                                    _ => None,
                                },
                            )
                        else {
                            continue;
                        };
                        let valid = match name.as_str() {
                            "true" | "false" => boolean,
                            "null" => self.resolver.types.is_option(ty),
                            _ => {
                                let (path, member) = name
                                    .rsplit_once("::")
                                    .map_or((None, name.as_str()), |(p, m)| (Some(p), m));
                                !boolean
                                    && self.resolver.types.variant(base, member).is_some()
                                    && path.is_none_or(|p| {
                                        self.resolver
                                            .resolve_named_type(self.owner.file, p, &[], &env.subst)
                                            .ok()
                                            == Some(base)
                                    })
                            }
                        };
                        if !valid {
                            self.expr_error(
                                site,
                                "E205",
                                format!("edge state {name} does not belong to the observed type"),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
