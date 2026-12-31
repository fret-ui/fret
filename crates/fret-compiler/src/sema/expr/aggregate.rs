//! List, tuple, record and formatted string expressions.

use super::*;

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    pub(super) async fn check_list(
        &mut self,
        expr_id: ExprId,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let expected = want.and_then(|w| self.resolver.types.list_elem(w));
        let mut elem = expected;
        let mut poisoned = false;
        for arg in args.get(self.body.args()).unwrap_or_default() {
            let (site, ty) = match *arg {
                HirArg::Spread(e) => {
                    let st = self.check_expr(e, env, want).await;
                    if st == TypeId::ERROR {
                        poisoned = true;
                        continue;
                    }
                    if self.resolver.types.is_indeterminate(st) {
                        continue;
                    }
                    let Some(inner) = self
                        .resolver
                        .types
                        .list_elem(st)
                        .filter(|_| !self.resolver.types.is_option(st))
                    else {
                        self.expr_error(e, "E205", "spread requires a non-null list");
                        poisoned = true;
                        continue;
                    };
                    if let Some(target) = expected {
                        if target != inner && !self.resolver.types.is_indeterminate(inner) {
                            self.expr_error(
                                e,
                                "E205",
                                "list spread element type must match the destination",
                            );
                            poisoned = true;
                        }
                        continue;
                    }
                    (e, inner)
                }
                HirArg::Value(e) => {
                    if let Some(target) = expected {
                        poisoned |= self.check_expr_assigned(e, env, target).await == TypeId::ERROR;
                        continue;
                    }
                    (e, self.check_expr(e, env, None).await)
                }
                _ => continue,
            };
            elem = Some(elem.map_or(ty, |prev| self.join_values(site, prev, ty)));
        }
        if poisoned || elem == Some(TypeId::ERROR) {
            return TypeId::ERROR;
        }
        if (args.get(self.body.args()).is_some_and(|a| a.is_empty()) && elem.is_none())
            || elem.is_some_and(|ty| self.resolver.types.is_null(ty))
        {
            self.expr_error(expr_id, "E205", "list requires an expected element type");
            return TypeId::ERROR;
        }
        let elem_ty = elem.unwrap_or_else(|| self.resolver.types.unknown());
        self.resolver.types.list(elem_ty)
    }

    pub(super) async fn check_tuple(
        &mut self,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let want_items = want.and_then(|w| match self.resolver.types.get(w) {
            TypeKind::Tuple(items) => Some(items.clone()),
            _ => None,
        });
        let mut out = Vec::new();
        for (i, arg) in args
            .get(self.body.args())
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let HirArg::Value(e) = *arg {
                let hint = want_items.as_ref().and_then(|items| items.get(i).copied());
                let ty = self.check_expr(e, env, hint).await;
                out.push(if let Some(slot) = hint {
                    self.assign_value(e, ty, slot)
                } else {
                    ty
                });
            }
        }
        if out.contains(&TypeId::ERROR) {
            return TypeId::ERROR;
        }
        self.resolver.types.tuple(out)
    }

    pub(super) async fn check_record(
        &mut self,
        site: ExprId,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let want_fields: Option<Vec<(String, TypeId)>> =
            want.and_then(|w| match self.resolver.types.get(w) {
                TypeKind::Nominal(def) if def.kind == NominalKind::Struct => Some(
                    def.members
                        .iter()
                        .filter_map(|(n, t)| Some((n.clone(), (*t)?)))
                        .collect(),
                ),
                TypeKind::Record(fields) => Some(fields.clone()),
                _ => None,
            });
        let mut fields = BTreeMap::new();
        let mut spread_sources = BTreeMap::new();
        let mut spread_poisoned = false;
        let mut explicit = UniqueDeclTable::default();
        for (i, arg) in args
            .get(self.body.args())
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            match *arg {
                HirArg::Named(k, e) => {
                    if let Some(site) = self.argument_span(args.start() + i)
                        && let Some(first) = explicit.record(self.body.text(k), site)
                    {
                        let owner = self.owner;
                        self.resolver
                            .duplicate(owner, "E207", "record field", site, first);
                    }
                    let fname = self.body.text(k).unwrap_or_default().to_owned();
                    let hint = want_fields
                        .as_ref()
                        .and_then(|wf| wf.iter().find(|(n, _)| n == &fname).map(|(_, t)| *t));
                    let fty = match hint {
                        // Bracketed transform pivots have the same fixed arity as tuples.
                        Some(h)
                            if fname == "pivot"
                                && want.is_some_and(|t| {
                                    matches!(self.resolver.types.get(t), TypeKind::Record(_))
                                })
                                && matches!(self.resolver.types.get(h), TypeKind::Tuple(_))
                                && let Some(&HirExpr::List(items)) =
                                    self.body.exprs().get(unwrap_group(self.body, e))
                                && items.get(self.body.args()).is_some_and(|args| {
                                    args.iter().all(|a| matches!(a, HirArg::Value(_)))
                                }) =>
                        {
                            let ty = self.check_tuple(items, env, Some(h)).await;
                            self.assign_value(e, ty, h)
                        }
                        Some(h) => self.check_expr_assigned(e, env, h).await,
                        None => self.check_expr(e, env, None).await,
                    };
                    spread_sources.remove(&fname);
                    fields.insert(fname, fty);
                }
                HirArg::Spread(e) => {
                    explicit = UniqueDeclTable::default();
                    let st = self.check_expr(e, env, None).await;
                    if st == TypeId::ERROR {
                        spread_poisoned = true;
                        continue;
                    }
                    let types = &self.resolver.types;
                    let base = types.strip_option(st);
                    if types.opaque_style(st) {
                        self.expr_error(e, "E205", "TextStyle is opaque and cannot be spread");
                        spread_poisoned = true;
                        continue;
                    }
                    let mut insert = |name: &String, ty| {
                        spread_sources.insert(name.clone(), e);
                        fields.insert(name.clone(), ty);
                    };
                    match types.get(base) {
                        TypeKind::Nominal(def) if def.kind == NominalKind::Struct => {
                            for (name, ty) in &def.members {
                                if let Some(ty) = ty {
                                    insert(name, *ty);
                                }
                            }
                        }
                        TypeKind::Record(members) => {
                            for (name, ty) in members {
                                insert(name, *ty);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        if spread_poisoned {
            return TypeId::ERROR;
        }
        if let Some(w) = want
            && let Some(expected) = want_fields
        {
            for (name, expected_ty) in &expected {
                if let (Some(&spread), Some(&actual)) = (spread_sources.get(name), fields.get(name))
                {
                    self.assign_value(spread, actual, *expected_ty);
                }
            }
            if self.resolver.types.opaque_style(w) {
                for key in fields.keys() {
                    if !expected.iter().any(|(name, _)| name == key) {
                        self.expr_error(site, "E205", format!("unknown TextStyle field {key}"));
                    }
                }
            }
            if let TypeKind::Nominal(def) = self.resolver.types.get(w)
                && let Some(origin) = def.origin
                && let Some((_, _, decl)) = self.universe.body(origin.owner)
            {
                for key in fields.keys() {
                    if !expected.iter().any(|(name, _)| name == key) {
                        self.expr_error(site, "E205", format!("unknown record field {key}"));
                    }
                }
                for &s in decl.block(decl.root().fields).unwrap_or_default() {
                    let HirStmt::Declare(Declaration::Field, block) = s else {
                        continue;
                    };
                    let items = decl.block(block).unwrap_or_default();
                    if !items.iter().any(|s| matches!(s, HirStmt::Expr(_)))
                        && let Some(name) = items.iter().find_map(|s| match *s {
                            HirStmt::Binder(k) | HirStmt::Label(k) => decl.text(k),
                            _ => None,
                        })
                        && !fields.contains_key(name)
                    {
                        self.expr_error(site, "E205", format!("missing record field {name}"));
                    }
                }
            }
            return w;
        }
        self.resolver.types.record(fields.into_iter().collect())
    }

    pub(super) async fn check_fmt_string(
        &mut self,
        _expr_id: ExprId,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
    ) -> TypeId {
        for (index, arg) in args
            .get(self.body.args())
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if let HirArg::Interpolate(eid, precision) = *arg {
                let ty = self.check_expr(eid, env, None).await;
                if !self.resolver.types.is_indeterminate(ty) {
                    let prim = self.resolver.types.as_primitive(ty);
                    let valid_scalar =
                        matches!(self.resolver.types.get(ty), TypeKind::TypeParam { .. })
                            || matches!(
                                prim,
                                Some(
                                    PrimitiveType::String
                                        | PrimitiveType::Int
                                        | PrimitiveType::U64
                                        | PrimitiveType::Number
                                        | PrimitiveType::Ratio
                                        | PrimitiveType::Bool
                                )
                            );
                    let valid_prec = precision.is_none()
                        || matches!(prim, Some(PrimitiveType::Number | PrimitiveType::Ratio));
                    if self.resolver.types.is_option(ty) || !valid_scalar || !valid_prec {
                        let span = self
                            .snapshot
                            .item_id(self.owner.local)
                            .and_then(|item| {
                                self.snapshot
                                    .source_map()
                                    .argument(item, args.start() + index)
                            })
                            .map(|range| (range.start, range.end))
                            .or_else(|| self.expr_span(eid));
                        self.push_error(
                            span,
                            "E210",
                            "format requires a non-null scalar, with precision only on Number or Ratio",
                        );
                    }
                }
            }
        }
        self.prim(PrimitiveType::String)
    }
}
