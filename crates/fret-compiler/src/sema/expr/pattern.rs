//! Match arms, exhaustiveness and pattern bindings for matches and loops.

use super::*;

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_match_stmt(&mut self, mb: Block, env: &LocalEnv, in_style: bool) {
        let stmts = self.body.block(mb).unwrap_or_default();
        let scrutinee_id = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        self.check_match_arms(mb, scrutinee_id, env, in_style, false)
            .await;
    }
    pub(super) async fn check_match_arms(
        &mut self,
        mb: Block,
        scrutinee_id: Option<ExprId>,
        env: &LocalEnv,
        in_style: bool,
        skin: bool,
    ) {
        let stmts = self.body.block(mb).unwrap_or_default();
        let scr_ty = match scrutinee_id {
            Some(eid) => {
                self.reject_scroll(eid, env);
                self.check_expr(eid, env, None)
            }
            None => self.resolver.types.unknown(),
        };

        if skin && let Some(input) = scrutinee_id {
            let b = self.body;
            let mut domain = vec![scr_ty];
            let mut discrete = true;
            while let Some(ty) = domain.pop() {
                match self.resolver.types.get(ty) {
                    TypeKind::Tuple(items) => domain.extend(items),
                    TypeKind::Option(t) => domain.push(*t),
                    TypeKind::Primitive(PrimitiveType::Bool) => {}
                    TypeKind::Nominal(def)
                        if self.resolver.types.is_enum(ty)
                            && def.members.iter().all(|(_, p)| p.is_none()) => {}
                    _ => discrete = false,
                }
            }
            if !discrete
                || provenance::any(b, input, env, |id, x| match x {
                    HirExpr::Ident(n) => b.text(n).is_none_or(|k| {
                        !env.locals.get(k).is_some_and(|v| v.is_param)
                            && !self.universe.resolve(self.owner.file, k).is_some_and(|s| {
                                matches!(s.kind, ItemKind::Const | ItemKind::PureAlias)
                            })
                    }),
                    HirExpr::Path(_) => body_path_string(b, id)
                        .and_then(|n| self.universe.resolve(self.owner.file, &n))
                        .is_none_or(|s| !matches!(s.kind, ItemKind::Const | ItemKind::PureAlias)),
                    HirExpr::TokenRef(..) | HirExpr::HandleRef(_) | HirExpr::Field { .. } => true,
                    _ => false,
                })
            {
                self.expr_error(
                    input,
                    "E416",
                    "skin match requires discrete parameters or constants",
                );
            }
        }
        let mut arm_pats = Vec::new();
        for s in stmts {
            if let HirStmt::Control(Control::Arm, ab) = *s {
                let mut arm_env = env.clone();
                let astmts = self.body.block(ab).unwrap_or_default();
                if let Some(pat) = astmts.iter().find_map(|x| match *x {
                    HirStmt::Pattern(p) => Some(p),
                    _ => None,
                }) {
                    if skin && !self.valid_skin_pattern(pat, scr_ty) {
                        let owner = self.owner;
                        self.resolver
                            .error_at(owner, pat, "E205", "invalid discrete skin pattern");
                    }
                    arm_pats.push(pat);
                    self.bind_match_pattern(pat, scr_ty, &mut arm_env);
                }
                self.check_style_declarations(astmts);
                for item in astmts {
                    if !matches!(item, HirStmt::Pattern(_)) {
                        self.check_stmt(*item, &mut arm_env, in_style).await;
                    }
                }
            }
        }
        if let Some(eid) = scrutinee_id {
            self.check_match_exhaustiveness(eid, scr_ty, &arm_pats);
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn valid_skin_pattern(&self, p: Handle<HirPattern>, ty: TypeId) -> bool {
        let t = &self.resolver.types;
        let b = self.body;
        let mut work = vec![(p, ty)];
        while let Some((p, ty)) = work.pop() {
            let base = t.strip_option(ty);
            let children = |block| {
                b.block(block)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|s| match *s {
                        HirStmt::Pattern(h) => Some(h),
                        _ => None,
                    })
            };
            let valid = match b.patterns().get(p).copied() {
                Some(HirPattern::Bind(n)) => b.text(n) == Some("_"),
                Some(HirPattern::Literal(Literal::Bool(_), _)) => {
                    t.as_primitive(base) == Some(PrimitiveType::Bool)
                }
                Some(HirPattern::Literal(Literal::Null, _)) => t.is_option(ty),
                Some(HirPattern::Variant(e, _, false)) => dot_member_name(b, e)
                    .or_else(|| {
                        let HirExpr::Path(path) = b.exprs().get(e)? else {
                            return None;
                        };
                        b.text(*path.get(b.names())?.last()?)
                    })
                    .is_some_and(|n| t.variant(base, n).is_some()),
                Some(HirPattern::Tuple(a)) => {
                    let TypeKind::Tuple(ts) = t.get(base) else {
                        return false;
                    };
                    if children(a).count() != ts.len() {
                        return false;
                    }
                    work.extend(children(a).zip(ts.iter().copied()));
                    true
                }
                Some(HirPattern::Alternative(a)) => {
                    work.extend(children(a).map(|p| (p, ty)));
                    true
                }
                _ => false,
            };
            if !valid {
                return false;
            }
        }
        true
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    pub(super) async fn check_match_expr(
        &mut self,
        input: ExprId,
        arms: Block,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let scr_ty = self.check_expr(input, env, None).await;
        if matches!(self.resolver.types.get(scr_ty), TypeKind::TypeParam { .. }) {
            self.expr_error(input, "E205", "cannot destructure an opaque type parameter");
        }
        let body = self.body;
        let results = || {
            body.block(arms).unwrap_or_default().iter().filter_map(|s| {
                let HirStmt::ValueArm(ab) = *s else {
                    return None;
                };
                let HirStmt::Expr(id) = *body.block(ab)?.get(1)? else {
                    return None;
                };
                Some(id)
            })
        };
        let want = want.or_else(|| self.branch_hint(results(), env));
        if want.is_none() {
            self.check_keyword_branches(input, results());
        }
        let want_asset_image = want.and_then(|t| {
            self.resolver
                .types
                .as_primitive(self.resolver.types.strip_option(t))
        }) == Some(PrimitiveType::AssetImage);
        let mut arm_want = want;
        let mut saw_string = false;
        let mut checked_arms: Vec<(ExprId, std::rc::Rc<LocalEnv>, TypeId)> = Vec::new();
        let mut joined: Option<TypeId> = None;
        let mut arm_pats = Vec::new();
        for stmt in self.body.block(arms).unwrap_or_default() {
            if let HirStmt::ValueArm(ab) = *stmt {
                let astmts = self.body.block(ab).unwrap_or_default();
                let mut arm_env = (**env).clone();
                if let Some(HirStmt::Pattern(p)) = astmts.first() {
                    arm_pats.push(*p);
                    self.bind_match_pattern(*p, scr_ty, &mut arm_env);
                }
                if let Some(HirStmt::Expr(val_e)) = astmts.get(1) {
                    let scope = std::rc::Rc::new(arm_env);
                    let vty = self
                        .check_expr(*val_e, &ExprScope::Nested(scope.clone()), arm_want)
                        .await;
                    if want_asset_image {
                        let inner = self.resolver.types.strip_option(vty);
                        if self.resolver.types.as_primitive(inner) == Some(PrimitiveType::String) {
                            saw_string = true;
                            arm_want = Some(inner);
                        }
                        checked_arms.push((*val_e, scope, vty));
                    } else {
                        joined = match joined {
                            None => Some(vty),
                            Some(prev) => Some(self.join_values(*val_e, prev, vty)),
                        };
                    }
                }
            }
        }
        if want_asset_image {
            let string_ty = saw_string.then(|| self.prim(PrimitiveType::String));
            for (val_e, scope, mut vty) in checked_arms {
                if let Some(string_ty) = string_ty
                    && self
                        .resolver
                        .types
                        .as_primitive(self.resolver.types.strip_option(vty))
                        == Some(PrimitiveType::AssetImage)
                    && self.is_untyped_string_literal_tree(val_e)
                {
                    vty = self
                        .check_expr(val_e, &ExprScope::Nested(scope), Some(string_ty))
                        .await;
                }
                joined = match joined {
                    None => Some(vty),
                    Some(prev) => Some(self.join_values(val_e, prev, vty)),
                };
            }
        }
        if scr_ty == TypeId::ERROR {
            return TypeId::ERROR;
        }
        self.check_match_exhaustiveness(input, scr_ty, &arm_pats);
        joined.unwrap_or_else(|| self.resolver.types.unknown())
    }
}

impl<'a> ExprChecker<'a> {
    pub(super) fn check_match_exhaustiveness(
        &mut self,
        scrutinee: ExprId,
        scr_ty: TypeId,
        pats: &[Handle<HirPattern>],
    ) {
        if !self.resolver.types.is_indeterminate(scr_ty) && !self.patterns_cover(scr_ty, pats) {
            self.expr_error(
                scrutinee,
                "E213",
                self.missing_pattern(scr_ty, pats).map_or_else(
                    || "non-exhaustive match: add a catch-all arm".into(),
                    |p| format!("non-exhaustive match: missing {p}"),
                ),
            );
        }
    }

    fn missing_pattern(&self, ty: TypeId, pats: &[Handle<HirPattern>]) -> Option<String> {
        let TypeKind::Nominal(def) = self.resolver.types.get(ty) else {
            return None;
        };
        for (name, payload) in &def.members {
            let mut fields = Vec::new();
            for &p in pats {
                match self.body.patterns().get(p)? {
                    HirPattern::Variant(e, b, _)
                        if dot_member_name(self.body, *e) == Some(name) =>
                    {
                        fields.push(self.pattern_args(*b))
                    }
                    HirPattern::Variant(..) => {}
                    _ => return None,
                }
            }
            if fields.is_empty() {
                return Some(format!(".{name}"));
            }
            if payload
                .is_some_and(|t| self.resolver.types.as_primitive(t) == Some(PrimitiveType::Bool))
            {
                for v in [false, true] {
                    if !fields.iter().any(|fs| match fs.first() {
                        Some(HirPattern::Literal(Literal::Bool(b), _)) => *b == v,
                        _ => true,
                    }) {
                        return Some(format!(".{name}({v})"));
                    }
                }
            }
        }
        None
    }

    pub(super) fn pattern_args(&self, block: Block) -> Vec<HirPattern> {
        self.body
            .block(block)
            .unwrap_or_default()
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Pattern(p) => self.body.patterns().get(p).copied(),
                _ => None,
            })
            .collect()
    }

    // Specialize one column per constructor, keeping the other columns attached
    // to their row so correlations between tuple and payload fields are preserved.
    pub(super) fn patterns_cover(&self, ty: TypeId, pats: &[Handle<HirPattern>]) -> bool {
        use HirPattern as P;
        enum Case<'b> {
            Null,
            Present,
            Bool(bool),
            Tuple,
            Variant(&'b str),
            Open,
        }
        let types = &self.resolver.types;
        let rows: Vec<_> = pats
            .iter()
            .filter_map(|&p| self.body.patterns().get(p).map(|&p| vec![p]))
            .collect();
        let mut work = vec![(vec![ty], rows)];
        let mut budget = 65536usize;
        let wild = |p: &P| matches!(p, P::Bind(_) | P::Rest);
        while let Some((mut columns, mut rows)) = work.pop() {
            if rows.is_empty() {
                return false;
            }
            if rows.iter().any(|row| row.iter().all(wild)) {
                continue;
            }
            let Some(head) = columns.pop() else {
                continue;
            };
            let mut expanded = Vec::new();
            while let Some(mut row) = rows.pop() {
                let Some(next) = budget.checked_sub(1) else {
                    return false;
                };
                budget = next;
                if let Some(P::Alternative(b)) = row.last().copied() {
                    row.pop();
                    for p in self.pattern_args(b) {
                        let mut alt = row.clone();
                        alt.push(p);
                        rows.push(alt);
                    }
                } else {
                    expanded.push(row);
                }
            }
            if expanded.iter().all(|r| r.last().is_some_and(wild)) {
                for row in &mut expanded {
                    row.pop();
                }
                work.push((columns, expanded));
                continue;
            }
            let cases = match types.get(head) {
                TypeKind::Option(inner) => {
                    vec![(Case::Null, vec![]), (Case::Present, vec![*inner])]
                }
                TypeKind::Primitive(PrimitiveType::Bool) => {
                    vec![(Case::Bool(false), vec![]), (Case::Bool(true), vec![])]
                }
                TypeKind::Tuple(ts) => vec![(Case::Tuple, ts.clone())],
                TypeKind::Nominal(def)
                    if matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum)
                        && !def
                            .origin
                            .zip(self.universe.scope(self.owner.file))
                            .is_some_and(|(o, s)| o.package != s.package) =>
                {
                    def.members
                        .iter()
                        .map(|(name, t)| (Case::Variant(name), t.iter().copied().collect()))
                        .collect()
                }
                _ => vec![(Case::Open, vec![])],
            };
            for (case, mut fields) in cases {
                let named = if let [t] = fields.as_slice()
                    && let TypeKind::Record(fs) = types.get(*t)
                {
                    Some(fs)
                } else {
                    None
                };
                if let Some(fs) = named {
                    fields = fs.iter().map(|(_, t)| *t).collect();
                }
                let mut specialized = Vec::new();
                for row in &expanded {
                    let Some((&pat, tail)) = row.split_last() else {
                        continue;
                    };
                    let args = match (&case, pat) {
                        (_, p) if wild(&p) => vec![P::Rest; fields.len()],
                        (Case::Null, P::Literal(Literal::Null, _)) => vec![],
                        (Case::Present, P::Literal(Literal::Null, _)) => continue,
                        (Case::Present, p) => vec![p],
                        (Case::Bool(b), P::Literal(Literal::Bool(v), _)) if v == *b => vec![],
                        (Case::Tuple, P::Tuple(b)) => {
                            let Some(pairs) =
                                crate::sema::tuple_patterns(self.body, b, fields.len())
                            else {
                                continue;
                            };
                            let mut args = vec![P::Rest; fields.len()];
                            for (index, pat) in pairs {
                                args[index] = *self.body.patterns().get(pat).unwrap_or(&P::Error);
                            }
                            args
                        }
                        (Case::Variant(name), P::Variant(e, b, _)) => {
                            let path = body_path_string(self.body, e);
                            if dot_member_name(self.body, e)
                                .or_else(|| path.as_deref()?.rsplit("::").next())
                                != Some(*name)
                            {
                                continue;
                            }
                            let args = self.pattern_args(b);
                            if let Some(fs) = named {
                                fs.iter()
                                    .map(|(n, _)| {
                                        args.iter()
                                            .find_map(|p| match *p {
                                                P::Named(k, id) if self.body.text(k) == Some(n) => {
                                                    self.body.patterns().get(id).copied()
                                                }
                                                _ => None,
                                            })
                                            .unwrap_or(P::Rest)
                                    })
                                    .collect()
                            } else {
                                args
                            }
                        }
                        _ => continue,
                    };
                    if args.len() == fields.len() {
                        let mut row = tail.to_vec();
                        row.extend(args);
                        specialized.push(row);
                    }
                }
                if specialized.is_empty() {
                    return false;
                }
                let mut next = columns.clone();
                next.extend(fields);
                work.push((next, specialized));
            }
        }
        true
    }

    pub(super) fn bind_pattern(&mut self, pat: Handle<HirPattern>, ty: TypeId, env: &mut LocalEnv) {
        if matches!(
            self.body.patterns().get(pat),
            Some(HirPattern::Bind(_) | HirPattern::Tuple(_))
        ) {
            self.bind_match_pattern(pat, ty, env);
        }
    }

    pub(super) fn bind_match_pattern(
        &mut self,
        pat: Handle<HirPattern>,
        ty: TypeId,
        env: &mut LocalEnv,
    ) {
        self.bind_pattern_in(pat, ty, env, PatternSite::Match);
    }

    pub(super) fn bind_pattern_in(
        &mut self,
        pat_id: Handle<HirPattern>,
        scr_ty: TypeId,
        env: &mut LocalEnv,
        site: PatternSite,
    ) {
        let root = pat_id;
        struct PatternBindings<'r, 'a> {
            checker: &'r mut ExprChecker<'a>,
            bindings: BTreeMap<String, TypeId>,
        }
        impl PatternBindings<'_, '_> {
            fn missing_child(&mut self, parent: TypeId) -> TypeId {
                if parent == TypeId::ERROR {
                    TypeId::ERROR
                } else {
                    self.checker.resolver.types.unknown()
                }
            }
        }
        let mut context = PatternBindings {
            checker: self,
            bindings: BTreeMap::new(),
        };
        crate::hir::worklist::run(
            &mut context,
            (pat_id, scr_ty),
            async |mut frame, (pat_id, scr_ty)| {
                let Some(pat) = frame.checker.body.patterns().get(pat_id) else {
                    return;
                };
                match *pat {
                    HirPattern::Bind(sym) => {
                        if let Some(name) = frame.checker.body.text(sym)
                            && name != "_"
                        {
                            frame.bindings.insert(name.to_owned(), scr_ty);
                        }
                    }
                    HirPattern::Tuple(block) => {
                        let types = &frame.checker.resolver.types;
                        let pairs = match types.get(types.strip_option(scr_ty)) {
                            TypeKind::Tuple(fields) => {
                                crate::sema::tuple_patterns(frame.checker.body, block, fields.len())
                            }
                            _ => None,
                        };
                        // A loop's first pattern destructures one element. Only
                        // the second pattern binds its index (a pair for a 2D viewport).
                        if pairs.is_none()
                            && !types.is_indeterminate(scr_ty)
                            && matches!(site, PatternSite::LoopItem { .. } | PatternSite::LoopIndex)
                        {
                            let help = if matches!(site, PatternSite::LoopItem { has_index: false })
                                && pat_id == root
                                && !matches!(
                                    types.get(types.strip_option(scr_ty)),
                                    TypeKind::Tuple(_)
                                ) {
                                "To bind an item and its index, remove the parentheses: for item, index in ..."
                            } else {
                                "Use a single name or a tuple pattern matching the value's arity."
                            };
                            let message = format!(
                                "loop tuple pattern cannot destructure `{}`",
                                types.label(scr_ty)
                            );
                            let owner = frame.checker.owner;
                            frame.checker.resolver.error_at_with_help(
                                owner,
                                pat_id,
                                "E205",
                                message,
                                Some(help),
                            );
                        }
                        let elems = pairs.unwrap_or_else(|| {
                            frame
                                .checker
                                .body
                                .block(block)
                                .unwrap_or_default()
                                .iter()
                                .enumerate()
                                .filter_map(|(index, s)| match *s {
                                    HirStmt::Pattern(p) => Some((index, p)),
                                    _ => None,
                                })
                                .collect()
                        });
                        for (i, p) in elems {
                            let field_ty = frame
                                .checker
                                .resolver
                                .types
                                .field(scr_ty, &i.to_string())
                                .map(|(_, ft)| {
                                    if frame.checker.resolver.types.is_option(scr_ty) {
                                        frame.checker.resolver.types.option(ft)
                                    } else {
                                        ft
                                    }
                                })
                                .unwrap_or_else(|| frame.missing_child(scr_ty));
                            frame.child((p, field_ty)).await;
                        }
                    }

                    HirPattern::Literal(Literal::Null, _) if frame.checker.upper_bound(scr_ty) => {
                        let owner = frame.checker.owner;
                        frame.checker.resolver.error_at(
                            owner,
                            pat_id,
                            "E205",
                            "UpperBound cannot be tested for null",
                        );
                    }
                    HirPattern::Alternative(block) => {
                        let outer = std::mem::take(&mut frame.bindings);
                        let mut common: Option<BTreeMap<String, TypeId>> = None;
                        for s in frame.checker.body.block(block).unwrap_or_default() {
                            if let HirStmt::Pattern(p) = *s {
                                frame.child((p, scr_ty)).await;
                                let trial = std::mem::take(&mut frame.bindings);
                                if let Some(first) = &mut common {
                                    let owner = frame.checker.owner;
                                    if first.keys().ne(trial.keys()) {
                                        frame.checker.resolver.error_at(
                                            owner,
                                            p,
                                            "E101",
                                            "or-pattern alternatives must bind identical names",
                                        );
                                        continue;
                                    }
                                    let types = &mut frame.checker.resolver.types;
                                    let mut mismatch = false;
                                    for (ty, other) in first.values_mut().zip(trial.into_values()) {
                                        if types.is_indeterminate(*ty)
                                            || types.is_indeterminate(other)
                                        {
                                            *ty = types
                                                .merge_branch_types(*ty, other)
                                                .unwrap_or(TypeId::ERROR);
                                        } else if *ty != other {
                                            mismatch = true;
                                            *ty = TypeId::ERROR;
                                        }
                                    }
                                    if mismatch {
                                        frame.checker.resolver.error_at(
                                            owner,
                                            p,
                                            "E205",
                                            "or-pattern bindings must have the same types",
                                        );
                                    }
                                } else {
                                    common = Some(trial);
                                }
                            }
                        }
                        frame.bindings = outer;
                        if let Some(common) = common {
                            frame.bindings.extend(common);
                        }
                    }
                    HirPattern::Variant(eid, args_b, _) => {
                        let variant_name = dot_member_name(frame.checker.body, eid)
                            .map(str::to_owned)
                            .or_else(|| {
                                body_path_string(frame.checker.body, eid)
                                    .map(|p| p.rsplit("::").next().unwrap_or(&p).to_owned())
                            });
                        let payload_ty = variant_name
                            .as_deref()
                            .and_then(|v| frame.checker.resolver.types.variant(scr_ty, v))
                            .and_then(|(_, p)| p);
                        for s in frame.checker.body.block(args_b).unwrap_or_default() {
                            if let HirStmt::Pattern(arg_p) = *s {
                                match frame.checker.body.patterns().get(arg_p).copied() {
                                    Some(HirPattern::Named(field_sym, inner_p)) => {
                                        let fname =
                                            frame.checker.body.text(field_sym).unwrap_or_default();
                                        let fty = payload_ty
                                            .and_then(|pt| {
                                                frame.checker.resolver.types.field(pt, fname)
                                            })
                                            .map(|(_, t)| t)
                                            .unwrap_or_else(|| {
                                                frame.missing_child(payload_ty.unwrap_or(scr_ty))
                                            });
                                        frame.child((inner_p, fty)).await;
                                    }
                                    Some(HirPattern::Rest) => {}
                                    Some(_) => {
                                        let fty = payload_ty
                                            .unwrap_or_else(|| frame.missing_child(scr_ty));
                                        frame.child((arg_p, fty)).await;
                                    }
                                    None => {}
                                }
                            }
                        }
                    }
                    _ => {}
                }
            },
        );
        for (name, ty) in context.bindings {
            env.bind(name, ty, false, false, false);
        }
    }
}
