//! Literal types, name resolution, token references and member access.

use super::*;

impl<'a> ExprChecker<'a> {
    pub(super) fn check_literal(&mut self, lit: Literal, want: Option<TypeId>) -> TypeId {
        let want_prim = want.and_then(|t| self.resolver.types.as_primitive(t));
        match lit {
            Literal::Bool(_) => self.prim(PrimitiveType::Bool),
            Literal::Null => self.prim(PrimitiveType::Null),
            Literal::Color(_) => self.prim(PrimitiveType::Color),
            Literal::U64(_) => self.prim(PrimitiveType::U64),
            Literal::Str(_) | Literal::RawStr(_) => {
                if let Some(
                    p @ (PrimitiveType::AssetIcon
                    | PrimitiveType::AssetImage
                    | PrimitiveType::AssetCue
                    | PrimitiveType::AssetFont
                    | PrimitiveType::AssetCursor),
                ) = want_prim
                {
                    self.prim(p)
                } else {
                    self.prim(PrimitiveType::String)
                }
            }
            Literal::Float(_) => {
                if want_prim == Some(PrimitiveType::Ratio) {
                    self.prim(PrimitiveType::Ratio)
                } else {
                    self.prim(PrimitiveType::Number)
                }
            }
            Literal::Int(sym) => {
                let zero = self.body.text(sym) == Some("0");
                match want_prim {
                    Some(PrimitiveType::UpperBound) if zero => self.prim(PrimitiveType::Length),
                    Some(PrimitiveType::U64) => self.prim(PrimitiveType::U64),
                    Some(PrimitiveType::Number) => self.prim(PrimitiveType::Number),
                    Some(PrimitiveType::Ratio) if zero || self.body.text(sym) == Some("1") => {
                        self.prim(PrimitiveType::Ratio)
                    }
                    Some(
                        p @ (PrimitiveType::Length
                        | PrimitiveType::NonPercentLength
                        | PrimitiveType::Size
                        | PrimitiveType::TrackSize
                        | PrimitiveType::Duration
                        | PrimitiveType::Angle),
                    ) if zero => self.prim(p),
                    _ => self.prim(PrimitiveType::Int),
                }
            }
            Literal::Length(sym) => {
                let suffix = self
                    .body
                    .text(sym)
                    .and_then(split_numeric)
                    .map_or("", |(_, s)| s);
                match suffix {
                    "x" => self.prim(PrimitiveType::RatioScale),
                    "ms" | "s" => self.prim(PrimitiveType::Duration),
                    "deg" | "rad" | "turn" => self.prim(PrimitiveType::Angle),
                    "fr" => {
                        if want_prim == Some(PrimitiveType::TrackSize) {
                            self.prim(PrimitiveType::TrackSize)
                        } else {
                            self.prim(PrimitiveType::Size)
                        }
                    }
                    "%" if want_prim == Some(PrimitiveType::Ratio) => {
                        self.prim(PrimitiveType::Ratio)
                    }
                    _ => match want_prim {
                        Some(PrimitiveType::Size) => self.prim(PrimitiveType::Length),
                        Some(PrimitiveType::TrackSize) => self.prim(PrimitiveType::TrackSize),
                        Some(PrimitiveType::NonPercentLength) if suffix != "%" => {
                            self.prim(PrimitiveType::NonPercentLength)
                        }
                        _ => self.prim(PrimitiveType::Length),
                    },
                }
            }
        }
    }

    pub(super) fn check_ident(
        &mut self,
        expr_id: ExprId,
        sym: crate::hir::Symbol,
        env: &LocalEnv,
    ) -> TypeId {
        let Some(name) = self.body.text(sym) else {
            return self.resolver.types.unknown();
        };
        if let Some(local) = env.locals.get(name) {
            if local.writable {
                self.writable_reads.insert(expr_id);
            }
            if local.unbacked {
                self.expr_error(
                    expr_id,
                    "E415",
                    format!("guard the unbacked inout parameter `{name}` with is_provided"),
                );
            }
            self.binding_targets.insert(
                expr_id.index(),
                if local.is_param {
                    BindingTarget::Param(name.to_owned())
                } else {
                    BindingTarget::Local(name.to_owned())
                },
            );
            return local.ty;
        }
        self.resolve_global_value(expr_id, name, env)
    }

    pub(super) fn check_path_expr(&mut self, expr_id: ExprId, env: &LocalEnv) -> TypeId {
        let Some(name) = body_path_string(self.body, expr_id) else {
            return self.resolver.types.unknown();
        };
        self.resolve_global_value(expr_id, &name, env)
    }

    fn resolve_global_value(&mut self, expr_id: ExprId, name: &str, env: &LocalEnv) -> TypeId {
        if let Some(sym) = self.universe.resolve(self.owner.file, name) {
            if let Some((_, _, declaration)) = self.universe.body(sym.owner) {
                if sym.kind==ItemKind::Extern && !declaration.block(declaration.root().fields).unwrap_or_default().iter().any(|s|matches!(*s,HirStmt::Modifier(k) if declaration.text(k)==Some("readonly"))) {
                    self.writable_reads.insert(expr_id);
                }
                for &stmt in declaration
                    .block(declaration.root().fields)
                    .unwrap_or_default()
                {
                    if let HirStmt::Suffix(id) = stmt
                        && let Some(suffix) = declaration.attachments().get(id)
                        && suffix.kind
                            == crate::hir::AttachmentKind::Directive(
                                fret_syntax::BuiltinDirective::Deprecated,
                            )
                    {
                        for &arg in suffix.args.get(declaration.args()).unwrap_or_default() {
                            if let HirArg::Named(k, e) = arg
                                && declaration.text(k) == Some("note")
                                && let Some(HirExpr::Literal(
                                    Literal::Str(text) | Literal::RawStr(text),
                                )) = declaration.exprs().get(e)
                                && let Some(message) = declaration
                                    .text(*text)
                                    .and_then(crate::sema::decode_literal_string)
                            {
                                self.resolver.diagnostics.push(CompilerDiagnostic {
                                    code: "deprecated".into(),
                                    severity: crate::Severity::Warning,
                                    path: self.universe.path(self.owner.file).to_owned(),
                                    span: self.expr_span(expr_id),
                                    message,
                                    suggestion: None,
                                    related_spans: Default::default(),
                                });
                            }
                        }
                    }
                }
            }
            if matches!(
                sym.kind,
                ItemKind::Extern | ItemKind::State | ItemKind::Computed | ItemKind::Context
            ) && matches!(self.body.root().kind, ItemKind::Keyframes | ItemKind::Skin)
            {
                self.expr_error(
                    expr_id,
                    if self.body.root().kind == ItemKind::Skin {
                        "E416"
                    } else {
                        "E417"
                    },
                    "a mutable binding is forbidden in static styles",
                );
            }
            self.binding_targets.insert(
                expr_id.index(),
                BindingTarget::Declaration(sym.owner, sym.kind),
            );
            if matches!(self.body.root().kind, ItemKind::Fn | ItemKind::Const)
                && matches!(
                    sym.kind,
                    ItemKind::Action
                        | ItemKind::Extern
                        | ItemKind::Computed
                        | ItemKind::State
                        | ItemKind::Context
                )
            {
                self.expr_error(expr_id, "E205", "pure functions cannot read host bindings");
            }
            return match sym.kind {
                ItemKind::Skin => {
                    self.check_skin_operand(expr_id);
                    self.prim(PrimitiveType::U64)
                }
                ItemKind::Tokens | ItemKind::Theme | ItemKind::Keyframes => {
                    self.prim(PrimitiveType::U64)
                }
                ItemKind::Const
                | ItemKind::PureAlias
                | ItemKind::State
                | ItemKind::Computed
                | ItemKind::Context
                | ItemKind::Extern => self.resolve_decl_value_type(&sym),
                ItemKind::Component
                | ItemKind::Struct
                | ItemKind::Enum
                | ItemKind::TypeAlias
                | ItemKind::Fn
                | ItemKind::Bus
                | ItemKind::Action
                | ItemKind::Keymap
                | ItemKind::ModOverride
                | ItemKind::Import
                | ItemKind::Reexport
                | ItemKind::Directive
                | ItemKind::Error => self.resolver.types.unknown(),
            };
        }
        let file = self.owner.file;
        if let Some((owner_name, variant_name)) = name.rsplit_once("::")
            && let Ok(ty) = self
                .resolver
                .resolve_named_type(file, owner_name, &[], &env.subst)
            && self.resolver.types.variant(ty, variant_name).is_some()
        {
            self.binding_targets.insert(
                expr_id.index(),
                BindingTarget::EnumVariant(owner_name.to_owned(), variant_name.to_owned()),
            );
            return ty;
        }
        self.expr_error(expr_id, "E202", format!("unresolved value `{name}`"));
        TypeId::ERROR
    }

    /// Resolves a declared value type for both branch hints and ordinary reads.
    pub(super) fn resolve_decl_value_type(&mut self, sym: &ResolvedSymbol) -> TypeId {
        let Some((_, _, body)) = self.universe.body(sym.owner) else {
            return self.resolver.types.unknown();
        };
        let stmts = if let Some(member) = &sym.bus_member {
            let found = body
                .block(body.root().fields)
                .unwrap_or_default()
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Declare(Declaration::Extern, b) => {
                        let bstmts = body.block(b)?;
                        let bname = bstmts.iter().find_map(|x| match *x {
                            HirStmt::Binder(n) => body.text(n),
                            _ => None,
                        })?;
                        (bname == member).then_some(bstmts)
                    }
                    _ => None,
                });
            match found {
                Some(s) => s,
                None => return self.resolver.types.unknown(),
            }
        } else {
            body.block(body.root().fields).unwrap_or_default()
        };
        if let Some(th) = stmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        }) && let Ok(ty) = self
            .resolver
            .resolve_hir_type(sym.owner, body, th, &TypeSubst::new())
        {
            return ty;
        }
        if sym.kind == ItemKind::PureAlias {
            if let Some(values) = &self.inferred_values {
                return values
                    .get(&sym.owner)
                    .copied()
                    .unwrap_or_else(|| self.resolver.types.unknown());
            }
            return infer_initializer(self.universe, sym.owner, &mut self.resolver.types);
        }
        self.resolver.types.unknown()
    }

    pub(super) fn check_token_ref(
        &mut self,
        expr_id: ExprId,
        segs: crate::hir::Slice<crate::hir::Symbol>,
        ns: u16,
    ) -> TypeId {
        let Some(names) = segs.get(self.body.names()) else {
            return self.resolver.types.unknown();
        };
        let head_len = usize::from(ns) + 1;
        let mut schema_name = String::new();
        for (i, &sym) in names.iter().take(head_len).enumerate() {
            if i > 0 {
                schema_name.push_str("::");
            }
            if let Some(t) = self.body.text(sym) {
                schema_name.push_str(t);
            }
        }
        let mut key = String::new();
        for &sym in names.iter().skip(head_len) {
            if let Some(t) = self.body.text(sym) {
                key.push_str(&token_key_segment(t));
            }
        }
        if matches!(schema_name.as_str(), "view" | "env") {
            let root = if schema_name == "view" {
                QueryRoot::View
            } else {
                QueryRoot::Env
            };
            if root == QueryRoot::Env && key == ".color_scheme" {
                let cs = self
                    .resolver
                    .types
                    .prelude_enum("ColorScheme")
                    .unwrap_or_else(|| self.resolver.types.unknown());
                return self.resolver.types.option(cs);
            }
            if let Some(field) = key
                .strip_prefix('.')
                .and_then(|k| AuthoringSchema::query_field(root, k))
            {
                return self.type_from_abi_id(field.type_id());
            }
            return self.resolver.types.unknown();
        }
        let Some(sym) = self
            .universe
            .resolve(self.owner.file, &schema_name)
            .filter(|s| s.kind == ItemKind::Tokens)
        else {
            self.expr_error(
                expr_id,
                "E413",
                format!("unknown token schema `{schema_name}`"),
            );
            return self.resolver.types.unknown();
        };
        self.binding_targets.insert(
            expr_id.index(),
            BindingTarget::Declaration(sym.owner, sym.kind),
        );
        let Some((_, _, schema_body)) = self.universe.body(sym.owner) else {
            return self.resolver.types.unknown();
        };
        let mut fields = BTreeMap::new();
        crate::sema::resolve::collect_token_fields(
            schema_body,
            schema_body.root().fields,
            "",
            &mut fields,
        );
        if !fields.contains_key(&key)
            && let Some((parent, member)) = key.rsplit_once('.')
            && let Some(&(th, _)) = fields.get(parent)
            && let Ok(ty) =
                self.resolver
                    .resolve_hir_type(sym.owner, schema_body, th, &TypeSubst::new())
            && self.resolver.types.opaque_style(ty)
            && member == fret_loader::schema::BuiltinProp::LineHeight.as_str()
        {
            return self.prim(PrimitiveType::LineHeight);
        }
        if let Some(&(th, value)) = fields.get(&key) {
            if let Some((_, unit)) = domains::number(schema_body, value) {
                self.token_units.insert(expr_id, unit);
            }
            self.resolver
                .resolve_hir_type(sym.owner, schema_body, th, &TypeSubst::new())
                .unwrap_or_else(|_| self.resolver.types.unknown())
        } else {
            self.expr_error(
                expr_id,
                "E413",
                format!("unknown token slot `${schema_name}{key}`"),
            );
            self.resolver.types.unknown()
        }
    }

    pub(super) fn type_from_abi_id(&mut self, abi: u16) -> TypeId {
        self.resolver.types.type_from_abi_id(abi)
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    pub(super) async fn check_dot_member(
        &mut self,
        expr_id: ExprId,
        name: crate::hir::Symbol,
        args: crate::hir::Slice<HirArg>,
        env: &ExprScope<'e>,
        want: Option<TypeId>,
    ) -> TypeId {
        let member = self.body.text(name).unwrap_or_default();
        if let Some(ty) = want
            && self.resolver.types.is_enum(ty)
            && let Some((_, payload_ty)) = self.resolver.types.variant(ty, member)
        {
            for arg in args.get(self.body.args()).unwrap_or_default() {
                match *arg {
                    HirArg::Value(e) => {
                        if let Some(pt) = payload_ty {
                            self.check_expr_assigned(e, env, pt).await;
                        } else {
                            self.check_expr(e, env, None).await;
                        }
                    }
                    HirArg::Named(k, e) => {
                        let hint = payload_ty.and_then(|pt| {
                            self.resolver
                                .types
                                .field(pt, self.body.text(k).unwrap_or_default())
                                .map(|(_, ft)| ft)
                        });
                        if let Some(h) = hint {
                            self.check_expr_assigned(e, env, h).await;
                        } else {
                            self.check_expr(e, env, None).await;
                        }
                    }
                    _ => {}
                }
            }
            return ty;
        }
        if matches!(member, "transparent" | "inherit")
            && want == Some(self.prim(PrimitiveType::Color))
        {
            return self.prim(PrimitiveType::Color);
        }
        if matches!(member, "high_contrast" | "reduced_motion")
            && (env.in_pseudo || want == Some(self.prim(PrimitiveType::Bool)))
        {
            return self.prim(PrimitiveType::Bool);
        }
        if (member == "rtl" || crate::sema::lut::pseudo::<u32>(member).is_some())
            && (env.in_pseudo || env.in_skin_arg || want == Some(self.prim(PrimitiveType::Bool)))
        {
            if !env.in_pseudo && !env.in_skin_arg {
                self.expr_error_with_help(
                    expr_id,
                    "E211",
                    format!("visual pseudo-state `.{member}` requires a `when` guard"),
                    format!(
                        "Move `.{member}` into `when .{member} {{ ... }}` (or pass it as a Bool skin parameter)."
                    ),
                );
                return TypeId::ERROR;
            }
            if args.get(self.body.args()).is_some_and(|a| !a.is_empty()) {
                self.expr_error(
                    expr_id,
                    "E211",
                    format!(
                        "visual pseudo-state `.{member}` requires an argumentless when condition"
                    ),
                );
                return TypeId::ERROR;
            }
            return self.prim(PrimitiveType::Bool);
        }
        if want == Some(self.prim(PrimitiveType::TrackSize)) && member == "fit" {
            return self.prim(PrimitiveType::TrackSize);
        }
        if member == "unbounded"
            && args
                .get(self.body.args())
                .is_some_and(|args| args.is_empty())
        {
            return self.prim(PrimitiveType::UpperBound);
        }
        if want == Some(self.prim(PrimitiveType::Size))
            && matches!(member, "fit" | "fill" | "auto" | "split_lead")
        {
            return self.prim(PrimitiveType::Size);
        }
        for arg in args.get(self.body.args()).unwrap_or_default() {
            match *arg {
                HirArg::Value(e) | HirArg::Named(_, e) => {
                    self.check_expr(e, env, None).await;
                }
                _ => {}
            }
        }
        self.prim(PrimitiveType::U64)
    }
}

impl<'a> ExprChecker<'a> {
    fn check_receiver(&mut self, site: ExprId, ty: TypeId) -> bool {
        if !self.resolver.types.is_option(ty) {
            return true;
        }
        // Optional projection extends across consecutive postfixes, but stops
        // at grouping or any other expression boundary.
        let mut current = site;
        while let Some(
            HirExpr::Field { base, optional, .. } | HirExpr::Index { base, optional, .. },
        ) = self.body.exprs().get(current)
        {
            if *optional {
                return true;
            }
            current = *base;
        }
        self.expr_error(site, "E205", "nullable receiver requires optional chaining");
        false
    }

    pub(super) fn check_bus_dot(&mut self, base: ExprId, member: &str, env: &LocalEnv) -> bool {
        if let Some(path) = body_path_string(self.body, base)
            && !env.locals.contains_key(&path)
            && self
                .universe
                .resolve(self.owner.file, &path)
                .is_some_and(|s| s.kind == ItemKind::Bus)
        {
            self.resolver.diagnostics.push(
                CompilerDiagnostic::error(
                    "E202",
                    self.universe.path(self.owner.file),
                    self.expr_span(base),
                    "a bus is a namespace",
                )
                .with_suggestion(&format!(
                    "Use `{path}::{member}` (with `::`) to access a `bus` member."
                )),
            );
            return false;
        }
        true
    }
}

impl<'a, 'e> CheckFrame<'_, '_, 'a, 'e> {
    pub(super) async fn check_field(
        &mut self,
        expr_id: ExprId,
        base: ExprId,
        field_sym: crate::hir::Symbol,
        env: &ExprScope<'e>,
    ) -> TypeId {
        let member = self.body.text(field_sym).unwrap_or_default();
        if !env.locals.contains_key("scope")
            && self.universe.resolve(self.owner.file, "scope").is_none()
            && crate::sema::lut::pseudo::<u32>(member).is_some()
            && let Some(HirExpr::Field {
                base: root,
                field,
                optional: false,
                ..
            }) = self.body.exprs().get(base)
            && body_path_string(self.body, *root).as_deref() == Some("scope")
        {
            let name = self.body.text(*field).unwrap_or_default();
            self.expr_error(
                expr_id,
                "E310",
                format!("use scope::{name}.{member} for a state scope read"),
            );
            return TypeId::ERROR;
        }
        if let Some(receiver) = self.body.state_receiver(expr_id) {
            if let crate::hir::StateReceiver::Handle(h) = receiver
                && (self.handle_has_data_output(h, member, env)
                    || (!env.in_pseudo && self.is_catalog_control_handle(h)))
            {
                return self.controller_output(h, member, env);
            }
            if crate::sema::lut::pseudo::<u32>(member).is_some() {
                if self.body.root().kind != ItemKind::Component {
                    self.expr_error(expr_id, "E310", "state receivers require a component tree");
                    return TypeId::ERROR;
                }
                if !env.in_pseudo {
                    match receiver {
                        crate::hir::StateReceiver::Handle(h) => {
                            if self.handle_nodes.contains_key(&h) {
                                let handle = self.body.text(h).unwrap_or_default().to_owned();
                                self.expr_error_with_help(
                                    expr_id,
                                    "E211",
                                    format!(
                                        "visual pseudo-state `&{handle}.{member}` requires a `when` guard"
                                    ),
                                    format!(
                                        "Move `&{handle}.{member}` into `when &{handle}.{member} {{ ... }}`, or project it with `@visual_from(&{handle}, .{member})` and style via `when .{member} {{ ... }}`."
                                    ),
                                );
                            }
                        }
                        crate::hir::StateReceiver::Scope(s) => {
                            let scope = self.body.text(s).unwrap_or_default().to_owned();
                            self.expr_error_with_help(
                                expr_id,
                                "E211",
                                format!(
                                    "state scope pseudo-state `scope::{scope}.{member}` requires a `when` guard"
                                ),
                                format!(
                                    "Move `scope::{scope}.{member}` into `when scope::{scope}.{member} {{ ... }}`."
                                ),
                            );
                        }
                    }
                    return TypeId::ERROR;
                }
                return self.prim(PrimitiveType::Bool);
            }
            if matches!(receiver, crate::hir::StateReceiver::Scope(_)) {
                self.expr_error(expr_id, "E205", format!("unknown scope state {member}"));
                return TypeId::ERROR;
            }
        }
        if !self.check_bus_dot(base, member, env) {
            return TypeId::ERROR;
        }
        if let Some(HirExpr::Ident(sym)) = self.body.exprs().get(unwrap_group(self.body, base)) {
            match self.body.text(*sym) {
                Some("scroll") => {
                    if let Some(f) = AuthoringSchema::query_field(QueryRoot::Scroll, member) {
                        return self.type_from_abi_id(f.type_id());
                    }
                    self.expr_error(expr_id, "E202", format!("unknown scroll field {member}"));
                    return TypeId::ERROR;
                }
                Some("container") => {
                    if let Some(f) = AuthoringSchema::query_field(QueryRoot::Container, member) {
                        // Skin DAGs have no container input. Keep checking the
                        // expression so applied rules can report self feedback.
                        if self.body.root().kind == ItemKind::Skin {
                            self.expr_error(
                                expr_id,
                                "E308",
                                "container measurements require a node-local rule",
                            );
                        }
                        return self.type_from_abi_id(f.type_id());
                    }
                    return self.resolver.types.unknown();
                }
                _ => {}
            }
        }
        if let Some(HirExpr::HandleRef(sym)) = self.body.exprs().get(unwrap_group(self.body, base))
        {
            if matches!(member, "width" | "height" | "x" | "y")
                && self.body.nodes().values().iter().any(|n| {
                    n.handle.and_then(|e| self.body.exprs().get(e))
                        == Some(&HirExpr::HandleRef(*sym))
                        && nominal_name(self.body, n.tag)
                            .and_then(|tag| self.universe.resolve(self.owner.file, &tag))
                            .and_then(|s| self.universe.component_contracts.get(&s.owner))
                            .is_some_and(|c| !c.outputs.contains_key(member))
                })
            {
                self.expr_error(
                    expr_id,
                    "E202",
                    format!("unknown component output {member}"),
                );
                return TypeId::ERROR;
            }
            return self.controller_output(*sym, member, env);
        }
        let mut recv_ty = self.check_expr(base, env, None).await;
        if recv_ty == TypeId::ERROR {
            return recv_ty;
        }
        if !self.check_receiver(expr_id, recv_ty) {
            return TypeId::ERROR;
        }
        for seg in member.split('.') {
            if self.resolver.types.opaque_style(recv_ty) {
                self.expr_error(
                    expr_id,
                    "E205",
                    "TextStyle is opaque, use a node-local typography override",
                );
                return TypeId::ERROR;
            }
            if let Some((_, field_ty)) = self.resolver.types.field(recv_ty, seg) {
                recv_ty = if self.resolver.types.is_option(recv_ty) {
                    self.resolver.types.option(field_ty)
                } else {
                    field_ty
                };
            } else {
                if (self.body.root().kind == ItemKind::Fn
                    || matches!(self.resolver.types.get(recv_ty), TypeKind::Nominal(def) if def.kind == NominalKind::Struct))
                    && !self.resolver.types.is_indeterminate(recv_ty)
                {
                    self.expr_error(expr_id, "E205", format!("unknown field `{seg}`"));
                    return TypeId::ERROR;
                }
                return self.resolver.types.unknown();
            }
        }
        recv_ty
    }

    pub(super) async fn check_index(
        &mut self,
        expr_id: ExprId,
        base: ExprId,
        index: ExprId,
        env: &ExprScope<'e>,
    ) -> TypeId {
        let list_ty = self.check_expr(base, env, None).await;
        let idx_ty = self.check_expr(index, env, None).await;
        if [list_ty, idx_ty].contains(&TypeId::ERROR) {
            return TypeId::ERROR;
        }
        let receiver_ok = self.check_receiver(expr_id, list_ty);
        if !self.resolver.types.is_indeterminate(idx_ty)
            && !matches!(
                self.resolver.types.as_primitive(idx_ty),
                Some(PrimitiveType::Int | PrimitiveType::U64)
            )
        {
            self.expr_error(index, "E205", "list index must be Int or u64");
            return TypeId::ERROR;
        }
        if !receiver_ok {
            return TypeId::ERROR;
        }
        let Some(elem) = self.resolver.types.list_elem(list_ty) else {
            if !self.resolver.types.is_indeterminate(list_ty) {
                self.expr_error(expr_id, "E205", "indexing requires a list");
                return TypeId::ERROR;
            }
            return self.resolver.types.unknown();
        };
        if self.resolver.types.is_option(list_ty) {
            self.resolver.types.option(elem)
        } else {
            elem
        }
    }
}
