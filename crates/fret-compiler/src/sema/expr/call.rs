//! Call targets, argument binding and result types for declared and built-in functions.

use super::*;

impl<'a> ExprChecker<'a> {
    // A qualified path cannot fall back to a Prelude intrinsic. Resolve the
    // prefix separately so a misspelled export does not suggest a second import.
    pub(super) fn unresolved_call(&mut self, callee: ExprId, name: &str) -> bool {
        let Some((alias, _)) = name.split_once("::") else {
            return false;
        };
        let imported = self
            .universe
            .scope(self.owner.file)
            .and_then(|scope| scope.resolve_binding(alias))
            .is_some();
        let (message, help) = if imported {
            (
                format!("cannot resolve callable `{name}`"),
                format!(
                    "Check the spelling and visibility of the function, skin or enum variant exported by `{alias}`."
                ),
            )
        } else {
            (
                format!("unknown module alias `{alias}` in call to `{name}`"),
                format!(
                    "Import the module before using it, e.g. `import \"./module.fret\" as {alias}`."
                ),
            )
        };
        let diagnostic = CompilerDiagnostic::error(
            "E202",
            self.universe.path(self.owner.file),
            self.expr_span(callee),
            message,
        )
        .with_suggestion(&help);
        self.resolver.diagnostics.push(diagnostic);
        true
    }

    pub(super) fn bind_arguments(
        &mut self,
        call: ExprId,
        args: crate::hir::Slice<HirArg>,
        owner: OwnerId,
        callee: &BodyHir,
        params: &[crate::hir::HirParam],
    ) -> BoundArguments {
        let actuals = args.get(self.body.args()).unwrap_or_default();
        let bound = BoundArguments::bind(self.body, actuals, callee, params);
        let skin = callee.root().kind == ItemKind::Skin;
        let mut unknown = UniqueDeclTable::default();
        for (i, &formal) in bound.actual_to_formal.iter().enumerate() {
            let site = self.argument_span(args.start() + i);
            if let Some(j) = formal {
                if let Some(first) = bound.supplied[j]
                    && first != i
                    && let (Some(site), Some(first)) =
                        (site, self.argument_span(args.start() + first))
                {
                    self.resolver
                        .duplicate(self.owner, "E207", "call argument", site, first);
                    if skin {
                        self.skin_argument_error(
                            owner,
                            Some(site),
                            "a skin selector must have a single value",
                        );
                    }
                }
            } else {
                if bound.positional_after_named(i, actuals[i]) {
                    self.push_error(site, "E205", "positional argument after a named argument");
                    continue;
                }
                if let HirArg::Named(k, _) = actuals[i]
                    && let Some(site) = site
                    && let Some(first) = unknown.record(self.body.text(k), site)
                {
                    self.resolver
                        .duplicate(self.owner, "E207", "call argument", site, first);
                }
                if skin {
                    self.skin_argument_error(owner, site, "unknown or excess skin argument");
                } else {
                    self.push_error(site, "E205", "unknown or excess function argument");
                }
            }
        }
        for i in bound.missing(params) {
            let name = callee.text(params[i].name).unwrap_or_default();
            if skin {
                self.skin_argument_error(
                    owner,
                    self.expr_span(call),
                    format!("missing skin parameter {name}"),
                );
            } else {
                self.expr_error(call, "E205", format!("missing function parameter {name}"));
            }
        }
        bound
    }

    pub(super) fn argument_span(&self, index: usize) -> Option<(u32, u32)> {
        let item = self.snapshot.item_id(self.owner.local)?;
        let span = self.snapshot.source_map().argument(item, index)?;
        Some((span.start, span.end))
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    pub(super) async fn check_call(
        &mut self,
        expr_id: ExprId,
        callee: ExprId,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let name = body_path_string(self.body, callee).unwrap_or_default();
        let arg_slice: Vec<HirArg> = args.get(self.body.args()).unwrap_or_default().to_vec();

        // Intrinsics and variant constructors also accept named arguments.
        // Formal collisions for declared functions and skins are handled below.
        let symbol = self.universe.resolve(self.owner.file, &name);
        if !symbol
            .as_ref()
            .is_some_and(|s| matches!(s.kind, ItemKind::Fn | ItemKind::Skin))
        {
            let mut names = UniqueDeclTable::default();
            for (i, arg) in arg_slice.iter().enumerate() {
                if let HirArg::Named(k, _) = *arg
                    && let Some(site) = self.argument_span(args.start() + i)
                    && let Some(first) = names.record(self.body.text(k), site)
                {
                    let owner = self.owner;
                    self.resolver
                        .duplicate(owner, "E207", "call argument", site, first);
                }
            }
        }
        // Special built-in calls.
        match name.as_str() {
            "is_provided" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                return self.prim(PrimitiveType::Bool);
            }
            "has_slot" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                if self.body.root().kind != ItemKind::Component {
                    self.expr_error(
                        expr_id,
                        "E205",
                        "has_slot is only valid inside a component body",
                    );
                    return self.prim(PrimitiveType::Bool);
                }
                let requested = match arg_slice.as_slice() {
                    [] => Some(None),
                    [HirArg::Value(arg)] => {
                        let inner = unwrap_group(self.body, *arg);
                        if let Some(&HirExpr::Ident(sym)) = self.body.exprs().get(inner) {
                            Some(self.body.text(sym))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match requested {
                    None => {
                        self.expr_error(
                            expr_id,
                            "E205",
                            "has_slot expects zero arguments or a declared slot name",
                        );
                    }
                    Some(slot_name) => {
                        let declared = self
                            .body
                            .slots()
                            .values()
                            .iter()
                            .any(|slot| slot.name.and_then(|n| self.body.text(n)) == slot_name)
                            || self.body.forwards().values().iter().any(|forward| {
                                forward.kind == crate::hir::ForwardKind::Slot
                                    && forward.effective_outer.and_then(|n| self.body.text(n))
                                        == slot_name
                            });
                        if !declared {
                            let label = slot_name.unwrap_or("default");
                            self.expr_error(
                                expr_id,
                                "E205",
                                format!("unknown slot `{label}` in has_slot(...)"),
                            );
                        }
                    }
                }
                return self.prim(PrimitiveType::Bool);
            }
            "span" => return self.check_span_call(expr_id, &arg_slice, env).await,
            "rich" => return self.check_rich_call(expr_id, &arg_slice, env).await,
            "t" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                for arg in &arg_slice {
                    if let HirArg::Value(e) | HirArg::Named(_, e) = *arg {
                        let ty = self.check_expr(e, env, None).await;
                        // Preserve lexical resolution, including shadowing and defaulted struct fields.
                        if let HirArg::Named(key, _) = *arg {
                            let key = self.body.text(key).unwrap_or_default();
                            if !matches!(key, "args" | "inline") {
                                let diagnostic = CompilerDiagnostic::error("E607", self.universe.path(self.owner.file),
                                    self.expr_span(expr_id), format!("unexpected localization argument `{key}`"))
                                    .with_suggestion(&format!("Group message variables in `args`, e.g. `t(\"msg\", args: {{ {key}: x }})`."));
                                self.resolver.diagnostics.push(diagnostic);
                            }
                            use crate::sema::types::TypeKind;
                            let fields = match self.resolver.types.get(ty) {
                                TypeKind::Nominal(def) => {
                                    def.members.iter().map(|(name, _)| name.clone()).collect()
                                }
                                TypeKind::Record(fields) => {
                                    fields.iter().map(|(name, _)| name.clone()).collect()
                                }
                                _ => Vec::new(),
                            };
                            if !fields.is_empty() {
                                self.message_fields.insert(e.index(), fields);
                            }
                        }
                    }
                }
                return self.prim(PrimitiveType::String);
            }
            "input_prompt" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                return self.prim(PrimitiveType::RichText);
            }
            "asset" => {
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                let target = want
                    .filter(|&ty| {
                        matches!(
                            self.resolver
                                .types
                                .as_primitive(self.resolver.types.strip_option(ty)),
                            Some(
                                PrimitiveType::AssetIcon
                                    | PrimitiveType::AssetImage
                                    | PrimitiveType::AssetCue
                                    | PrimitiveType::AssetFont
                                    | PrimitiveType::AssetCursor
                            )
                        )
                    })
                    .unwrap_or_else(|| {
                        let prim = if self.cursor_context {
                            PrimitiveType::AssetCursor
                        } else {
                            PrimitiveType::AssetImage
                        };
                        self.prim(prim)
                    });
                if let Some(HirArg::Value(e)) = arg_slice.first() {
                    return self.check_expr(*e, env, Some(target)).await;
                }
                return target;
            }
            "lookup" => {
                let [HirArg::Value(table), HirArg::Value(key)] = arg_slice.as_slice() else {
                    self.expr_error(expr_id, "E205", "lookup expects a table and a key");
                    return TypeId::ERROR;
                };
                let table_ty = self.check_expr(*table, env, None).await;
                if table_ty == TypeId::ERROR {
                    return TypeId::ERROR;
                }
                let types = &self.resolver.types;
                let TypeKind::KeyedTable(k, v) = *types.get(types.strip_option(table_ty)) else {
                    self.expr_error(*table, "E205", "lookup expects a KeyedTable");
                    return TypeId::ERROR;
                };
                let actual = self.check_expr(*key, env, Some(k)).await;
                if actual == TypeId::ERROR {
                    return TypeId::ERROR;
                }
                if actual != k {
                    self.expr_error(*key, "E205", "lookup key must match the table key type");
                    return TypeId::ERROR;
                }
                self.binding_targets
                    .insert(expr_id.index(), BindingTarget::Builtin(name));
                return self.resolver.types.option(v);
            }
            "find_key" | "contains" => {
                return self
                    .check_bounded_lookup(expr_id, &name, &arg_slice, env, want)
                    .await;
            }
            _ => {}
        }

        // Module/imported `fn` or `skin` resolution (NOT shadowed by local parameter names!).
        if let Some(sym) = symbol {
            self.binding_targets.insert(
                expr_id.index(),
                BindingTarget::Declaration(sym.owner, sym.kind),
            );
            if sym.kind == ItemKind::Fn {
                return self
                    .check_user_fn_call(expr_id, callee, &sym, args, env)
                    .await;
            }
            if sym.kind == ItemKind::Skin
                && let Some((_, _, skin)) = self.universe.body(sym.owner)
            {
                self.check_skin_operand(expr_id);
                let mut local = (**env).clone();
                local.in_skin_arg = true;
                let arg_env = ExprScope::Nested(std::rc::Rc::new(local));
                for (e, expected) in self.skin_arguments(expr_id, args, sym.owner, skin) {
                    let ty = self.check_expr(e, &arg_env, expected).await;
                    self.check_skin_selector(sym.owner, e, ty, expected);
                }
                return self.prim(PrimitiveType::U64);
            }
        }

        // Qualified enum variant constructor (`Enum::Variant(...)`).
        let file = self.owner.file;
        if let Some((owner_name, variant_name)) = name.rsplit_once("::")
            && let Ok(ty) = self
                .resolver
                .resolve_named_type(file, owner_name, &[], &env.subst)
            && self.resolver.types.is_enum(ty)
            && self.resolver.types.variant(ty, variant_name).is_some()
        {
            if arg_slice.is_empty()
                && matches!(
                    self.resolver.types.variant(ty, variant_name),
                    Some((_, Some(_)))
                )
            {
                self.expr_error(expr_id, "E205", "missing enum variant payload");
            }
            for arg in &arg_slice {
                if let HirArg::Value(e) | HirArg::Named(_, e) = *arg {
                    self.check_expr(e, env, None).await;
                }
            }
            self.binding_targets.insert(
                expr_id.index(),
                BindingTarget::EnumVariant(owner_name.to_owned(), variant_name.to_owned()),
            );
            return ty;
        }

        if self.unresolved_call(callee, &name) {
            return TypeId::ERROR;
        }

        // Built-in prelude math/color/size/track functions.
        self.check_prelude_call(expr_id, &name, &arg_slice, env, want)
            .await
    }

    async fn check_property(&mut self, prop: &str, e: ExprId, env: &ExprScope<'e>) -> TypeId {
        let hint = self.property_hint(prop);
        if let Some(expected) = self.assigned_property_type(hint) {
            self.check_expr_assigned(e, env, expected).await
        } else {
            self.check_expr(e, env, hint).await
        }
    }

    async fn check_span_call(
        &mut self,
        expr_id: ExprId,
        args: &[HirArg],
        env: &ExprScope<'e>,
    ) -> TypeId {
        let mut seen = BTreeSet::new();
        for (i, arg) in args.iter().enumerate() {
            let (key, eid) = match *arg {
                HirArg::Named(k, e) => (self.body.text(k).unwrap_or_default(), e),
                HirArg::Value(e) => (if i == 0 { "text" } else { "" }, e),
                _ => continue,
            };
            if key != "text" && !fret_loader::schema::rich_span_fields::STYLE_KEYS.contains(&key) {
                self.expr_error(eid, "E205", format!("unknown span field `{key}`"));
            } else if !seen.insert(key) {
                self.expr_error(
                    eid,
                    "E_DUPLICATE_PROP",
                    format!("duplicate span field `{key}`"),
                );
            }
            if key == "text" {
                let ty = self.check_expr(eid, env, None).await;
                if !self.resolver.types.is_indeterminate(ty)
                    && (self.resolver.types.is_option(ty)
                        || self.resolver.types.as_primitive(ty) != Some(PrimitiveType::String))
                {
                    self.expr_error(expr_id, "E205", "span requires non-null String text");
                }
            } else {
                self.check_property(key, eid, env).await;
            }
        }
        self.prim(PrimitiveType::RichSpan)
    }

    async fn check_rich_call(
        &mut self,
        expr_id: ExprId,
        args: &[HirArg],
        env: &ExprScope<'e>,
    ) -> TypeId {
        let rich_ty = self.prim(PrimitiveType::RichText);
        let Some(HirArg::Value(arg_e)) = args.first() else {
            return rich_ty;
        };
        let unwrapped = unwrap_group(self.body, *arg_e);
        if let Some(HirExpr::List(list_args)) = self.body.exprs().get(unwrapped) {
            for item in list_args.get(self.body.args()).unwrap_or_default() {
                if let HirArg::Value(e) = *item {
                    let ty = self.check_expr(e, env, None).await;
                    if !self.resolver.types.is_indeterminate(ty)
                        && (self.resolver.types.is_option(ty)
                            || self.resolver.types.as_primitive(ty)
                                != Some(PrimitiveType::RichSpan))
                    {
                        self.expr_error(
                            expr_id,
                            "E205",
                            "rich requires a list of non-null RichSpan",
                        );
                    }
                }
            }
            return rich_ty;
        }
        self.check_expr(*arg_e, env, None).await;
        rich_ty
    }

    async fn check_bounded_lookup(
        &mut self,
        expr_id: ExprId,
        name: &str,
        args: &[HirArg],
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let span = self.expr_span(expr_id);
        if matches!(
            self.body.root().kind,
            ItemKind::Skin | ItemKind::Keyframes | ItemKind::ModOverride
        ) {
            self.push_error(span, "E610", format!("{name} requires an App component"));
            return TypeId::ERROR;
        }
        let (list, selector, target) = match (name, args) {
            ("contains", [HirArg::Value(l), HirArg::Value(k)]) => (*l, None, *k),
            ("find_key", [HirArg::Value(l), HirArg::Value(s), HirArg::Value(k)]) => {
                (*l, Some(*s), *k)
            }
            _ => {
                self.push_error(span, "E205", format!("invalid arguments for {name}"));
                return TypeId::ERROR;
            }
        };
        let empty = matches!(self.body.exprs().get(unwrap_group(self.body,list)),Some(HirExpr::List(a)) if a.get(self.body.args()).is_some_and(<[_]>::is_empty));
        let inferred = if empty && selector.is_none() {
            Some(self.check_expr(target, env, None).await)
        } else {
            None
        };
        if inferred == Some(TypeId::ERROR) {
            return TypeId::ERROR;
        }
        let hint = empty.then(|| inferred.or(want)).flatten().map(|t| {
            let elem = self.resolver.types.strip_option(t);
            self.resolver.types.list(elem)
        });
        let list_ty = self.check_expr(list, env, hint).await;
        if list_ty == TypeId::ERROR {
            return TypeId::ERROR;
        }
        let Some(elem) = self
            .resolver
            .types
            .list_elem(list_ty)
            .filter(|_| !self.resolver.types.is_option(list_ty))
        else {
            self.expr_error(list, "E205", "bounded lookup requires a non-null list");
            return TypeId::ERROR;
        };
        let key = if let Some(s) = selector {
            let field = match self.body.exprs().get(unwrap_group(self.body, s)) {
                Some(HirExpr::DotMember {
                    name,
                    has_argument_list: false,
                    ..
                }) if !self.resolver.types.is_option(elem) => self
                    .body
                    .text(*name)
                    .and_then(|n| self.resolver.types.field(elem, n)),
                _ => None,
            };
            let Some((_, key)) = field else {
                self.expr_error(s, "E205", "find_key requires a field of a non-null record");
                return TypeId::ERROR;
            };
            key
        } else {
            elem
        };
        let actual = match inferred {
            Some(t) => t,
            None => self.check_expr(target, env, Some(key)).await,
        };
        if actual == TypeId::ERROR {
            return TypeId::ERROR;
        }
        if actual != key || !self.resolver.types.is_discrete_key(key) {
            self.push_error(
                span,
                "E205",
                "lookup keys must match and be non-null Int, u64, String, or unit enum values",
            );
            return TypeId::ERROR;
        }
        if selector.is_some() {
            self.resolver.types.option(elem)
        } else {
            self.prim(PrimitiveType::Bool)
        }
    }

    async fn check_user_fn_call(
        &mut self,
        expr_id: ExprId,
        callee: ExprId,
        sym: &ResolvedSymbol,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
    ) -> TypeId {
        if self.active_functions.contains(&sym.owner) {
            let owner = self.owner;
            self.resolver
                .error_at(owner, expr_id, "E216", "cyclic function call");
        }
        let Some((fn_snap, _, fn_body)) = self.universe.body(sym.owner) else {
            return self.resolver.types.unknown();
        };
        let generics = extract_type_params(fn_body);
        let params = extract_fn_params(fn_body);
        let bound = self.bind_arguments(expr_id, args, sym.owner, fn_body, &params);
        let args = args.get(self.body.args()).unwrap_or_default();
        let mut subst = TypeSubst::new();
        let (owner, body) = (self.owner, self.body);
        for (g, th) in generics.iter().zip(path_type_args(body, callee)) {
            if let Ok(t) = self.resolver.resolve_hir_type(owner, body, th, &env.subst) {
                subst.insert(g.clone(), t);
            }
        }
        let mut poisoned = false;
        let mut zeros = Vec::new();
        for (arg, formal) in args.iter().zip(&bound.actual_to_formal) {
            let Some(eid) = actual(*arg) else { continue };
            let param = formal.map(|i| &params[i]);
            let hint = param.and_then(|p| p.ty).and_then(|th| {
                self.resolver
                    .resolve_hir_type(sym.owner, fn_body, th, &subst)
                    .ok()
            });
            let val_ty = self.check_expr(eid, env, hint).await;
            if val_ty == TypeId::ERROR {
                poisoned = true;
                continue;
            }
            if let Some(p) = param
                && let Some(th) = p.ty
            {
                // A bare zero supplies no unit constraint. Only its contextual
                // conversion must wait for the other arguments to infer units.
                if !generics.is_empty() && self.bare_zero(eid) {
                    zeros.push((eid, th));
                    continue;
                }
                if !generics.is_empty() {
                    self.resolver.infer_hir_type_args(
                        sym.owner.file,
                        fn_body,
                        th,
                        val_ty,
                        &generics,
                        &mut subst,
                    );
                }
                if let Ok(expected) = self
                    .resolver
                    .resolve_hir_type(sym.owner, fn_body, th, &subst)
                {
                    self.assign_value(eid, val_ty, expected);
                }
            }
        }
        for (eid, th) in zeros {
            if let Ok(expected) = self
                .resolver
                .resolve_hir_type(sym.owner, fn_body, th, &subst)
            {
                self.check_expr_assigned(eid, env, expected).await;
            }
        }
        if poisoned || self.active_functions.contains(&sym.owner) {
            return TypeId::ERROR;
        }
        // Re-check instantiated generic function body with concrete types.
        if !generics.is_empty() && !subst.is_empty() && self.instantiation_depth < 8 {
            let mut sub = ExprChecker::new(
                self.universe,
                sym.owner,
                fn_snap,
                fn_body,
                self.instantiation_depth + 1,
            );
            // Copy concrete substituted types into sub's arena.
            let mut sub_subst = TypeSubst::new();
            for (k, &v) in &subst {
                let copied = sub
                    .resolver
                    .types
                    .import(&self.resolver.types, v, &TypeSubst::new());
                sub_subst.insert(k.clone(), copied);
            }
            sub.inferred_values = self.inferred_values.as_ref().map(|_| BTreeMap::new());
            sub.active_functions.clone_from(&self.active_functions);
            sub.active_functions.insert(sym.owner);
            sub.check_fn_with_subst(&sub_subst);
            let out = sub.finish();
            self.resolver.diagnostics.extend(out.diagnostics);
        }
        fn_body
            .block(fn_body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(sym.owner, fn_body, t, &subst)
                    .ok()
            })
            .unwrap_or_else(|| self.resolver.types.unknown())
    }

    async fn check_prelude_call(
        &mut self,
        expr_id: ExprId,
        name: &str,
        args: &[HirArg],
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        use PrimitiveType as P;
        if name == "calc" {
            let [HirArg::Value(value)] = args else {
                self.expr_error(expr_id, "E205", "calc expects one length expression");
                return TypeId::ERROR;
            };
            let length = self.prim(P::Length);
            self.check_expr_assigned(*value, env, length).await;
            return length;
        }
        let sizing = want == Some(self.prim(P::Size));
        if matches!(name, "at_least" | "at_most") || (name == "clamp" && sizing) {
            let Some(bounds @ [lo, mid, hi]) = crate::sema::size_clamp(name, args) else {
                self.expr_error(expr_id, "E205", "invalid sizing clamp arguments");
                return TypeId::ERROR;
            };
            let length = self.prim(P::Length);
            let size = self.prim(P::Size);
            let upper = self.prim(P::UpperBound);
            if let Some(e) = lo {
                self.check_expr_assigned(e, env, length).await;
            }
            let fit = mid.is_none_or(|e| {
                dot_member_name(self.body, unwrap_group(self.body, e)) == Some("fit")
            });
            let mut mid_is_size = mid.is_none();
            if let Some(e) = mid {
                let hint = if self.bare_zero(e) { length } else { size };
                let ty = self.check_expr(e, env, Some(hint)).await;
                self.assign_value(e, ty, size);
                mid_is_size = self.resolver.types.as_primitive(ty) == Some(P::Size);
                if ty != TypeId::ERROR
                    && provenance::any(self.body, e, env, |_, x| match x {
                        HirExpr::DotMember { name, .. } => {
                            matches!(self.body.text(name), Some("auto" | "split_lead"))
                        }
                        HirExpr::Call { callee, .. } => {
                            body_path_string(self.body, callee).as_deref() == Some("flex_fit")
                        }
                        _ => false,
                    })
                {
                    self.expr_error(
                        e,
                        "E205",
                        "expected a simple length, percentage, .fit or fraction",
                    );
                } else if mid_is_size && !self.simple_size(e, env) {
                    self.expr_error(
                        e,
                        "E611",
                        "nested Size clamp requires a provably simple operand",
                    );
                }
            }
            let mut hi_is_upper_bound = hi.is_none();
            if let Some(e) = hi {
                let ty = self.check_expr(e, env, Some(upper)).await;
                hi_is_upper_bound = self.resolver.types.as_primitive(ty) == Some(P::UpperBound);
                if !(fit && self.one_fr(e, env)) {
                    self.assign_value(e, ty, upper);
                }
            }
            self.check_clamp_order(expr_id, bounds, env);
            return if matches!(name, "at_least" | "at_most") || mid_is_size || hi_is_upper_bound {
                size
            } else {
                length
            };
        }
        if name == "ratio_div" {
            let [
                HirArg::Value(num),
                HirArg::Value(den),
                HirArg::Value(fallback),
            ] = args
            else {
                self.expr_error(
                    expr_id,
                    "E205",
                    "ratio_div expects a numerator, denominator and Ratio fallback",
                );
                return TypeId::ERROR;
            };
            for id in [*num, *den] {
                let ty = self.check_expr(id, env, None).await;
                if !matches!(
                    self.resolver.types.as_primitive(ty),
                    Some(P::Int | P::Number)
                ) {
                    self.expr_error(id, "E205", "ratio_div requires an Int or Number operand");
                }
            }
            let ratio = self.prim(P::Ratio);
            self.check_expr_assigned(*fallback, env, ratio).await;
            return ratio;
        }
        let desired = want.and_then(|ty| self.resolver.types.as_primitive(ty));
        let length_hint = match desired {
            Some(P::NonPercentLength) => want,
            Some(P::Length | P::UpperBound | P::Size) => Some(self.prim(P::Length)),
            _ => None,
        };
        let signature = match name {
            "min" | "max" => Some((2, 0..2)),
            "clamp" => Some((3, 0..3)),
            "lerp" => Some((3, 0..2)),
            "remap" => Some((5, 3..5)),
            _ => None,
        };
        let stops_hint = matches!(
            name,
            "linear_gradient" | "radial_gradient" | "conic_gradient"
        )
        .then(|| {
            let color = self.prim(P::Color);
            let unknown = self.resolver.types.unknown();
            let stop = self.resolver.types.tuple(vec![color, unknown]);
            self.resolver.types.list(stop)
        });
        let color_hint = matches!(name, "with_alpha" | "mix_color").then(|| self.prim(P::Color));
        let mut val_tys = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            if let HirArg::Value(e) | HirArg::Named(_, e) = *arg {
                let arg_name = match *arg {
                    HirArg::Named(sym, _) => self.body.text(sym),
                    _ => None,
                };
                let is_stops = matches!(
                    (name, arg_name, i),
                    (
                        "linear_gradient" | "radial_gradient" | "conic_gradient",
                        Some("stops"),
                        _
                    ) | ("linear_gradient", None, 1)
                        | ("radial_gradient", None, 0)
                ) || (name == "conic_gradient"
                    && arg_name.is_none()
                    && i == 0
                    && !matches!(
                        self.body.exprs().get(unwrap_group(self.body, e)),
                        Some(HirExpr::Tuple(_))
                    ));
                let is_color = matches!((name, i), ("with_alpha", 0) | ("mix_color", 0 | 1));
                let hint = match (name, i) {
                    ("lerp", 0 | 1) | ("remap", 0..=4) if !self.bare_zero(e) => {
                        Some(self.prim(P::NonPercentLength))
                    }
                    ("clamp", 2)
                        if length_hint.is_some() && desired != Some(P::NonPercentLength) =>
                    {
                        Some(self.prim(P::UpperBound))
                    }
                    _ if is_color => color_hint,
                    _ if is_stops => stops_hint,
                    _ if signature.as_ref().is_some_and(|(_, r)| r.contains(&i)) => length_hint,
                    _ => None,
                };
                if is_color {
                    self.reject_inherit_color_value(e, name);
                } else if is_stops {
                    self.reject_inherit_in_gradient_stops(e, name);
                }
                val_tys.push(self.check_expr(e, env, hint).await);
            }
        }
        let math = fret_loader::MathIntrinsic::by_name(name);
        if let Some(math) = math {
            let signature = math.signature();
            let arity = signature.arity();
            if args.len() != arity || !args.iter().all(|a| matches!(a, HirArg::Value(_))) {
                self.expr_error(
                    expr_id,
                    "E205",
                    format!("{name} expects {arity} positional operands"),
                );
                return TypeId::ERROR;
            }
            for (arg, &ty) in args.iter().zip(&val_tys) {
                let HirArg::Value(e) = *arg else { continue };
                let types = &self.resolver.types;
                if types.is_indeterminate(ty) {
                    continue;
                }
                let wire = types.as_primitive(ty).map(PrimitiveType::abi);
                if !wire.is_some_and(|id| signature.input_types().contains(&id)) {
                    let expected = if signature.input_types().contains(&fret_loader::TY_ANGLE_ID) {
                        "Int, Number, Ratio or Angle"
                    } else {
                        "Int, Number or Ratio"
                    };
                    self.expr_error(
                        e,
                        "E205",
                        format!("invalid {name} operand, expected {expected}"),
                    );
                } else if math.mode() == fret_loader::ARITH_SQRT
                    && self
                        .immutable_constant(e, env)
                        .and_then(|value| value.as_f64())
                        .is_some_and(|v| v < 0.0)
                    && self.operand_reachable()
                {
                    self.expr_error(e, "E205", "sqrt requires a non-negative operand");
                }
            }
        }
        let mut result_length = None;
        if let Some((arity, outputs)) = signature {
            if args.len() != arity || !args.iter().all(|a| matches!(a, HirArg::Value(_))) {
                self.expr_error(
                    expr_id,
                    "E205",
                    format!("{name} expects {arity} positional operands"),
                );
                return TypeId::ERROR;
            }
            let primitive = |ty| self.resolver.types.as_primitive(ty);
            let dimensional = |ty| {
                matches!(
                    primitive(ty),
                    Some(P::Length | P::NonPercentLength | P::Size | P::UpperBound)
                )
            };
            let output_length =
                length_hint.is_some() || val_tys[outputs.clone()].iter().copied().any(dimensional);
            let input_length = name == "remap" && val_tys[..3].iter().copied().any(dimensional);
            for (i, arg) in args.iter().enumerate() {
                if let HirArg::Value(e) = *arg
                    && self.bare_zero(e)
                    && if outputs.contains(&i) {
                        output_length
                    } else {
                        input_length
                    }
                {
                    let hint = self.prim(
                        if matches!(name, "lerp" | "remap") || desired == Some(P::NonPercentLength)
                        {
                            P::NonPercentLength
                        } else {
                            P::Length
                        },
                    );
                    val_tys[i] = self.check_expr(e, env, Some(hint)).await;
                }
            }
            let primitive = |ty| self.resolver.types.as_primitive(ty);
            let mut non_percent = true;
            let mut invalid = Vec::new();
            for (i, (&ty, arg)) in val_tys.iter().zip(args).enumerate() {
                let HirArg::Value(e) = *arg else { continue };
                if self.resolver.types.is_indeterminate(ty) {
                    continue;
                }
                let p = primitive(ty);
                let output = outputs.contains(&i);
                if output
                    && p != Some(P::NonPercentLength)
                    && dot_member_name(self.body, unwrap_group(self.body, e)) != Some("unbounded")
                {
                    non_percent = false;
                }
                let valid = if (output && output_length) || (!output && input_length) {
                    match p {
                        Some(P::Length) => !matches!(name, "lerp" | "remap"),
                        Some(P::NonPercentLength) => true,
                        Some(P::UpperBound) => name == "clamp" && i == 2,
                        _ => false,
                    }
                } else if name == "lerp" && i == 2 {
                    matches!(p, Some(P::Number | P::Int | P::Ratio))
                } else {
                    true
                };
                if !valid {
                    invalid.push((e, i));
                }
            }
            if output_length {
                result_length = Some(if non_percent {
                    P::NonPercentLength
                } else {
                    P::Length
                });
            }
            for (e, i) in invalid {
                let expected = match (name, i) {
                    ("clamp", 2) => "UpperBound",
                    ("lerp", 2) => "Number",
                    ("lerp" | "remap", _) => "NonPercentLength",
                    _ => "Length",
                };
                self.expr_error(
                    e,
                    "E205",
                    format!("invalid {name} operand, expected {expected}"),
                );
            }
            if let Some(bounds) = crate::sema::size_clamp(name, args) {
                self.check_clamp_order(expr_id, bounds, env);
            }
        }
        if val_tys.contains(&TypeId::ERROR) {
            return TypeId::ERROR;
        }
        let first = val_tys.first().copied();

        if let Some(p) = result_length {
            self.prim(p)
        } else {
            match name {
                "ratio" => self.prim(PrimitiveType::Ratio),
                "abs" | "min" | "max" => {
                    if first.is_some_and(|ty| {
                        matches!(
                            self.resolver.types.as_primitive(ty),
                            Some(PrimitiveType::Bool | PrimitiveType::String)
                        )
                    }) {
                        self.expr_error(expr_id, "E205", "expected a numeric argument");
                    }
                    first.unwrap_or_else(|| self.prim(PrimitiveType::Number))
                }
                "round" | "floor" | "ceil" | "inverse_lerp" => self.prim(P::Number),
                _ if let Some(math) = math => self.prim(match math.signature().return_type() {
                    fret_loader::TY_ANGLE_ID => P::Angle,
                    _ => P::Number,
                }),
                "lerp" => first.unwrap_or_else(|| self.prim(PrimitiveType::Number)),
                "remap" => val_tys[3],
                "clamp" => {
                    if want == Some(self.prim(PrimitiveType::Size)) {
                        self.prim(PrimitiveType::Size)
                    } else {
                        first.unwrap_or_else(|| self.prim(PrimitiveType::Number))
                    }
                }
                "fr" => {
                    if want == Some(self.prim(PrimitiveType::TrackSize)) {
                        self.prim(PrimitiveType::TrackSize)
                    } else {
                        self.prim(PrimitiveType::Size)
                    }
                }
                "flex_fit" => self.prim(PrimitiveType::Size),
                "pct" => self.prim(PrimitiveType::Length),
                "fit_content" | "minmax" | "repeat" => self.prim(PrimitiveType::TrackSize),
                "linear_rgba" | "srgba" | "oklch" | "with_alpha" | "mix_color" => {
                    self.prim(PrimitiveType::Color)
                }
                "linear_gradient" | "radial_gradient" | "conic_gradient" => {
                    self.prim(PrimitiveType::Gradient)
                }
                "key_chord_caption" | "key_chord_aria" | "key_chord_spoken" => {
                    let string = self.prim(PrimitiveType::String);
                    self.resolver.types.option(string)
                }
                "len" => self.prim(PrimitiveType::Int),
                _ => self.resolver.types.unknown(),
            }
        }
    }

    fn reject_inherit_color_value(&mut self, expr_id: ExprId, intrinsic: &str) {
        let mut stack = vec![expr_id];
        while let Some(id) = stack.pop() {
            let id = unwrap_group(self.body, id);
            match self.body.exprs().get(id) {
                Some(HirExpr::DotMember { name, .. })
                    if self.body.text(*name) == Some("inherit") =>
                {
                    self.expr_error(
                        id,
                        "E205",
                        format!("`.inherit` is not a concrete color value inside `{intrinsic}`"),
                    );
                }
                Some(HirExpr::Ternary {
                    then_expr,
                    else_expr,
                    ..
                }) => {
                    stack.push(*then_expr);
                    stack.push(*else_expr);
                }
                _ => {}
            }
        }
    }

    fn reject_inherit_in_gradient_stops(&mut self, expr_id: ExprId, intrinsic: &str) {
        let mut stack = vec![expr_id];
        while let Some(id) = stack.pop() {
            let id = unwrap_group(self.body, id);
            match self.body.exprs().get(id) {
                Some(HirExpr::List(items)) => {
                    for arg in items.get(self.body.args()).unwrap_or_default() {
                        if let HirArg::Value(item) = *arg
                            && let Some(HirExpr::Tuple(elems)) =
                                self.body.exprs().get(unwrap_group(self.body, item))
                            && let Some(HirArg::Value(color_expr)) =
                                elems.get(self.body.args()).and_then(|slice| slice.first())
                        {
                            self.reject_inherit_color_value(*color_expr, intrinsic);
                        }
                    }
                }
                Some(HirExpr::Ternary {
                    then_expr,
                    else_expr,
                    ..
                }) => {
                    stack.push(*then_expr);
                    stack.push(*else_expr);
                }
                _ => {}
            }
        }
    }
}

impl ExprChecker<'_> {
    fn check_clamp_order(
        &mut self,
        expr_id: ExprId,
        [lo, mid, hi]: [Option<ExprId>; 3],
        env: &LocalEnv,
    ) {
        let lower = lo.map_or(Some((0., Some(fret_loader::LEN_TAG_DP))), |e| {
            self.clamp_constant(e, env)
        });
        let preferred = mid.and_then(|e| self.clamp_constant(e, env));
        let upper = hi.and_then(|e| self.clamp_constant(e, env));
        let compare = |e: Option<ExprId>, bound: Option<(f64, Option<u32>)>| {
            let (x, u) = bound?;
            let (y, v) = upper?;
            (u == v
                || e.is_some_and(|id| self.bare_zero(id))
                || hi.is_some_and(|id| self.bare_zero(id)))
            .then_some(x > y)
        };
        let swap = if compare(lo, lower) == Some(true) {
            Some((
                "clamp minimum exceeds maximum",
                "Swap the first and third arguments of clamp.",
            ))
        } else if lower.is_none() && compare(mid, preferred) == Some(false) {
            Some((
                "clamp expects minimum, value, maximum",
                "Swap the first and second arguments of clamp.",
            ))
        } else {
            None
        };
        if let Some((message, fix)) = swap {
            let diagnostic = CompilerDiagnostic::error(
                "E215",
                self.universe.path(self.owner.file),
                self.expr_span(expr_id),
                message,
            )
            .with_suggestion(fix);
            self.resolver.diagnostics.push(diagnostic);
        }
    }
}
