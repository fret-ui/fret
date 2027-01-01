//! Node headers, properties, text content and deferred event handlers.

use super::*;

impl<'a> ExprChecker<'a> {
    fn border_exceeds_grant(
        &self,
        value: ExprId,
        fields: [(&str, &str); 3],
        mask: u16,
        excluded: &BTreeSet<String>,
    ) -> bool {
        let denied = |atom: &str| {
            crate::sema::root_caps(atom) & !mask != 0
                || crate::sema::root_keys(atom).any(|k| excluded.contains(k))
        };
        let record_denied = |id: ExprId| {
            let ty = self.expr_types.get(id.index()).copied().flatten();
            fields.iter().any(|&(field, atom)| {
                denied(atom) && ty.is_none_or(|ty| self.resolver.types.field(ty, field).is_some())
            })
        };
        // Literal records are widened to the canonical layout, so only their
        // authored fields count. Other receivers expose their inferred shape.
        domains::branches(self.body, value).into_iter().any(|leaf| {
            let Some(HirExpr::Record(args)) = self.body.exprs().get(leaf) else {
                return record_denied(leaf);
            };
            args.get(self.body.args())
                .unwrap_or_default()
                .iter()
                .any(|arg| match *arg {
                    HirArg::Named(key, _) => fields
                        .iter()
                        .any(|&(name, atom)| self.body.text(key) == Some(name) && denied(atom)),
                    HirArg::Spread(source) => record_denied(source),
                    _ => false,
                })
        })
    }

    pub(super) fn check_attr(&mut self, aid: Handle<HirAttr>, env: &LocalEnv, in_style: bool) {
        if let Some(HirAttr::Property(key, eid)) = self.body.attrs().get(aid) {
            let prop = key.and_then(|s| self.body.text(s)).unwrap_or_default();
            let content_ty = env.text_content_node.and_then(|node_name| {
                text_content_type_for(node_name, prop, &mut self.resolver.types)
            });
            if let Some(expected) = content_ty {
                let ty = self.check_expr(*eid, env, Some(expected));
                self.check_text_content_type(*eid, ty, expected);
            } else {
                self.check_domain(env.property_target.as_ref(), aid, prop, *eid, env, in_style);
            }
        }
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_node(&mut self, nid: NodeId, env: &LocalEnv) {
        if let Some((block, ref mut child)) = self.check_node_header(nid, env) {
            self.deferred_events.push((nid, Vec::new()));
            self.check_block_stmts(block, child, false).await;
            let (_, deferred) = self.deferred_events.pop().unwrap_or((nid, Vec::new()));
            for (stmt, mut site_env) in deferred {
                self.check_stmt(stmt, &mut site_env, false).await;
            }
        }
    }

    pub(super) fn defer_node_event_stmt(&self, stmt: HirStmt) -> bool {
        match stmt {
            HirStmt::Control(Control::On(_), _) => true,
            HirStmt::Forward(fid) => self
                .body
                .forwards()
                .get(fid)
                .is_some_and(|f| f.kind == ForwardKind::Event),
            _ => false,
        }
    }
}

impl<'a> ExprChecker<'a> {
    fn check_node_header(&mut self, nid: NodeId, env: &LocalEnv) -> Option<(Block, LocalEnv)> {
        let node = self.body.nodes().get(nid)?;
        let tag = nominal_name(self.body, node.tag).unwrap_or_default();
        if tag == "host_slot" {
            let key = crate::sema::component::node_prop_expr(self.body, node, "key");
            if !matches!(key.and_then(|id|self.body.exprs().get(id)), Some(HirExpr::Literal(Literal::Str(v)|Literal::RawStr(v))) if self.body.text(*v).and_then(crate::sema::decode_literal_string).is_some_and(|s|!s.is_empty()))
                || crate::sema::component::node_prop_expr(self.body, node, "id").is_some()
            {
                self.resolver.error_at(
                    self.owner,
                    nid,
                    "E205",
                    "host_slot requires a nonempty literal key",
                );
            }
        }
        for stmt in crate::sema::component::structure::node_items(self.body, node) {
            if let HirStmt::Attach(id) = stmt
                && let Some(a) = self.body.attachments().get(id)
            {
                if let Some(p) = a.patch {
                    self.patch(p, env);
                }
                let crate::hir::AttachmentKind::Directive(d) = a.kind else {
                    continue;
                };
                for &arg in a.args.get(self.body.args()).unwrap_or_default() {
                    let HirArg::Named(n, e) = arg else { continue };
                    let Some(field) = self.body.text(n) else {
                        continue;
                    };
                    if !matches!(
                        (d.name(), field),
                        ("focus", "request") | ("animation", "restart" | "delay")
                    ) {
                        continue;
                    }
                    let ty = self.check_expr(e, env, None);
                    let t = &self.resolver.types;
                    let inner = t.strip_option(ty);
                    if field == "delay" {
                        if !t.is_indeterminate(ty)
                            && t.as_primitive(ty) != Some(PrimitiveType::Duration)
                        {
                            self.push_error(self.expr_span(e), "E205", "delay expects Duration");
                        }
                    } else if !t.is_indeterminate(ty)
                        && !(t.is_enum(inner)
                            || matches!(
                                t.as_primitive(inner),
                                Some(
                                    PrimitiveType::Int
                                        | PrimitiveType::U64
                                        | PrimitiveType::String
                                        | PrimitiveType::Bool
                                )
                            ))
                    {
                        self.push_error(
                            self.expr_span(e),
                            "E205",
                            format!("{field} expects a discrete value"),
                        );
                    }
                }
            }
        }
        let mut handlers = BTreeSet::new();
        for stmt in crate::sema::component::structure::node_items(self.body, node) {
            if let HirStmt::Control(Control::On(_), block) = stmt
                && let Some(event) =
                    self.body
                        .block(block)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Label(k) => self.body.text(k),
                            _ => None,
                        })
                && !handlers.insert(event)
            {
                self.resolver.error_at(
                    self.owner,
                    nid,
                    "E207",
                    format!("duplicate event handler for {event}"),
                );
            }
        }
        let callee_sym = self
            .universe
            .resolve(self.owner.file, &tag)
            .filter(|s| s.kind == ItemKind::Component);
        let callee_owner = callee_sym.as_ref().map(|s| s.owner);

        let contract = callee_owner.and_then(|o| self.universe.component_contracts.get(&o));
        let native_tag = env
            .wrapped
            .as_ref()
            .filter(|(id, _)| *id == nid)
            .map(|(_, t)| t.clone())
            .or_else(|| {
                contract.and_then(|c| {
                    c.wraps
                        .as_ref()
                        .map(|w| w.path.clone())
                        .or_else(|| c.forwarded_root.as_ref().map(|r| r.tag.clone()))
                })
            })
            .unwrap_or_else(|| tag.clone());
        let target = PropertyTarget {
            tag: native_tag,
            component_call: callee_owner.is_some(),
            element: if crate::sema::component::node_prop_expr(self.body, node, "role")
                .and_then(|e| dot_member_name(self.body, e))
                == Some("scroll_view")
            {
                "scroll_view".to_owned()
            } else {
                contract
                    .and_then(|c| c.forwarded_root.as_ref())
                    .map_or_else(|| tag.clone(), |r| r.tag.clone())
            },
            forwarded: callee_owner.is_some()
                || (env.wrapped.is_none()
                    && crate::sema::component::node_has_root_spread(self.body, node)),
        };
        let control = if callee_owner.is_none() {
            self.universe.control(self.owner.file, &tag)
        } else {
            None
        };
        if let Some(c) = contract
            && !c.events.is_empty()
            && c.wraps.is_none()
        {
            for event in handlers {
                if !c.events.contains_key(event) {
                    self.resolver.error_at(
                        self.owner,
                        nid,
                        "E408",
                        format!("unknown component event {event}"),
                    );
                }
            }
        }
        self.forwarded_modes(nid, node, contract, env);
        // Prepare callee parameter info & generic substitution.
        let mut callee_params = BTreeMap::new();
        let mut callee_generics = Vec::new();
        let mut callee_subst = TypeSubst::new();
        let mut callee_body_ref: Option<&BodyHir> = None;

        if let Some(c_owner) = callee_owner
            && let Some((_, _, c_body)) = self.universe.body(c_owner)
        {
            callee_body_ref = Some(c_body);
            callee_generics = extract_type_params(c_body);
            let explicit_args = nominal_type_args(self.body, node.tag);
            for (gname, arg_ty_h) in callee_generics.iter().zip(explicit_args) {
                if let Ok(resolved) = self
                    .resolver
                    .resolve_hir_type(self.owner, self.body, arg_ty_h, &env.subst)
                {
                    callee_subst.insert(gname.clone(), resolved);
                }
            }
            for (_, p) in extract_param_handles(c_body) {
                if is_root_props_param(&p) {
                    continue;
                }
                let pname = c_body.text(p.name).unwrap_or_default().to_owned();
                callee_params.insert(pname, (p.ty, p.inout));
            }
        }

        if let Some(c_body) = callee_body_ref {
            let mut supplied = BTreeMap::new();
            let mut written = UniqueDeclTable::default();
            if let Some(a) = node_actuals_block(self.body, node) {
                for s in self.body.block(a).unwrap_or_default() {
                    if let HirStmt::Attr(id) = *s {
                        let (key, op) = match self.body.attrs().get(id) {
                            Some(HirAttr::Property(None, _)) => {
                                self.resolver.error_at(
                                    self.owner,
                                    id,
                                    "E408",
                                    "component arguments must be named",
                                );
                                continue;
                            }
                            Some(HirAttr::Property(Some(k), _)) => (*k, BindOp::Value),
                            Some(HirAttr::Binding(k, op, _)) => (*k, *op),
                            _ => continue,
                        };
                        let key = self.body.text(key).unwrap_or_default();
                        supplied.entry(key).or_insert(op);
                        if callee_params.contains_key(key)
                            && let Some(site) = checked_span(self.snapshot, self.owner, id)
                            && let Some(first) = written.record(key, site)
                        {
                            self.resolver.duplicate(
                                self.owner,
                                "E207",
                                "component argument",
                                site,
                                first,
                            );
                        }
                    }
                }
            }
            if !extract_param_handles(c_body)
                .into_iter()
                .any(|(_, p)| is_root_props_param(&p))
            {
                for &arg in supplied.keys() {
                    if !callee_params.contains_key(arg)
                        && !matches!(arg, "key" | "skin")
                        && !crate::model::nodes::NodeProperties::STYLES.accepts(arg)
                        && contract.is_none_or(|c| c.wraps.is_none())
                    {
                        self.resolver.error_at(
                            self.owner,
                            nid,
                            "E408",
                            format!("unknown argument `{arg}`"),
                        );
                    }
                }
            }
            for (_, p) in extract_param_handles(c_body) {
                if is_root_props_param(&p) {
                    continue;
                }
                let key = c_body.text(p.name).unwrap_or_default();
                let actual = supplied.get(key).copied();
                if p.inout == Some(crate::hir::InoutMode::Required)
                    && actual != Some(BindOp::Writable)
                {
                    self.resolver.error_at(
                        self.owner,
                        nid,
                        "E407",
                        format!("{key} requires a writable binding"),
                    );
                } else if p.inout.is_none() && p.default.is_none() && actual.is_none() {
                    self.resolver.error_at(
                        self.owner,
                        nid,
                        "E408",
                        format!("missing required property {key}"),
                    );
                }
            }
        }
        // Check node actuals.
        let mut seen_props: BTreeMap<String, (ExprId, TypeId)> = BTreeMap::new();
        let text_content_node = match tag.as_str() {
            "text" => Some("text"),
            "rich_text" => Some("rich_text"),
            "TextInput" | "text_input" | "text-input" => Some("text_input"),
            "TextArea" | "text_area" | "text-area" => Some("text_area"),
            _ => None,
        };

        if let Some(actuals) = node_actuals_block(self.body, node) {
            let mut items =
                std::borrow::Cow::Borrowed(self.body.block(actuals).unwrap_or_default());
            // Source segments govern duplicates. The effective values below
            // survive spreads and may be visited in generic inference order.
            let mut direct = UniqueDeclTable::default();
            for stmt in items.iter() {
                let HirStmt::Attr(aid) = *stmt else { continue };
                let k = match self.body.attrs().get(aid) {
                    Some(HirAttr::Spread(_)) => {
                        direct = UniqueDeclTable::default();
                        continue;
                    }
                    Some(HirAttr::Property(key, _)) => key
                        .and_then(|s| self.body.text(s))
                        .or_else(|| control?.positional.as_deref())
                        .unwrap_or_else(|| positional_prop_name(&tag)),
                    Some(HirAttr::Binding(key, _, _)) => self.body.text(*key).unwrap_or_default(),
                    _ => continue,
                };
                if !callee_params.contains_key(k) {
                    self.record_direct_property(&mut direct, aid, k);
                }
            }
            if !callee_generics.is_empty() {
                items.to_mut().sort_by_key(|stmt| {
                    let HirStmt::Attr(aid) = *stmt else { return false; };
                    matches!(self.body.attrs().get(aid), Some(HirAttr::Property(_,e)) if self.bare_zero(*e))
                });
            }
            for stmt in items.iter() {
                if let HirStmt::Attr(aid) = *stmt
                    && let Some(attr) = self.body.attrs().get(aid)
                {
                    match *attr {
                        HirAttr::Property(key_sym, eid) => {
                            let k = key_sym
                                .and_then(|s| self.body.text(s))
                                .or_else(|| control?.positional.as_deref())
                                .unwrap_or_else(|| positional_prop_name(&tag))
                                .to_owned();
                            let ty = if let (Some(c_owner), Some(c_body), Some(&(param_ty_h, _))) =
                                (callee_owner, callee_body_ref, callee_params.get(&k))
                            {
                                if let Some(th) = param_ty_h
                                    && !callee_generics.is_empty()
                                {
                                    let hint = self
                                        .resolver
                                        .resolve_hir_type(c_owner, c_body, th, &callee_subst)
                                        .ok();
                                    let inferred = self.check_expr(eid, env, hint);
                                    self.resolver.infer_hir_type_args(
                                        c_owner.file,
                                        c_body,
                                        th,
                                        inferred,
                                        &callee_generics,
                                        &mut callee_subst,
                                    );
                                    if let Ok(expected) = self.resolver.resolve_hir_type(
                                        c_owner,
                                        c_body,
                                        th,
                                        &callee_subst,
                                    ) {
                                        self.assign_value(eid, inferred, expected)
                                    } else {
                                        inferred
                                    }
                                } else if let Some(th) = param_ty_h {
                                    if let Ok(expected) = self.resolver.resolve_hir_type(
                                        c_owner,
                                        c_body,
                                        th,
                                        &callee_subst,
                                    ) {
                                        self.check_expr_assigned(eid, env, expected)
                                    } else {
                                        self.check_expr(eid, env, None)
                                    }
                                } else {
                                    self.check_expr(eid, env, None)
                                }
                            } else if let Some(content_ty) = text_content_node.and_then(|n| {
                                text_content_type_for(n, &k, &mut self.resolver.types)
                            }) {
                                self.reject_scroll(eid, env);
                                let ty = self.check_expr(eid, env, Some(content_ty));
                                self.check_text_content_type(eid, ty, content_ty);
                                ty
                            } else if k == "skin" {
                                let mut skin_env = env.clone();
                                skin_env.native_node = Some(nid);
                                self.check_skin_prop_expr(eid, &skin_env)
                            } else if let Some(control) = control {
                                if k == "secret"
                                    && crate::model::nodes::Controller::is_text_editor_tag(
                                        &control.key,
                                    )
                                    && !matches!(
                                        self.resolver.eval_const_expr(
                                            self.owner,
                                            self.body,
                                            eid,
                                            &BTreeMap::new(),
                                            None
                                        ),
                                        Some(crate::sema::ConstValue::Bool(_))
                                    )
                                {
                                    self.resolver.error_at(
                                        self.owner,
                                        aid,
                                        "E205",
                                        "`secret` on text editors requires a compile-time constant `Bool`",
                                    );
                                }
                                self.catalog_property(control, aid, &k, eid, env)
                            } else {
                                self.check_domain(Some(&target), aid, &k, eid, env, false)
                            };
                            if let Some(root) = contract
                                && let Some(mask) = root.root_capability_mask
                                && !callee_params.contains_key(&k)
                                && !matches!(k.as_str(), "key" | "skin")
                                && {
                                    let mask = root
                                        .forwarded_root
                                        .as_ref()
                                        .map_or(mask, |r| r.capability_mask & mask);
                                    let caps = crate::sema::root_caps(&k);
                                    if let Some(fields) = crate::sema::border_fields(&k) {
                                        self.border_exceeds_grant(
                                            eid,
                                            fields,
                                            mask,
                                            &root.root_exclusions,
                                        )
                                    } else if caps != 0 {
                                        caps & !mask != 0
                                    } else {
                                        !target.accepts_non_visual(
                                            &k,
                                            root.forwarded_root
                                                .as_ref()
                                                .and_then(|r| r.controller.as_ref())
                                                .map(|c| c.0.as_str()),
                                        )
                                    }
                                }
                            {
                                self.resolver.error_at(
                                    self.owner,
                                    aid,
                                    "E412",
                                    format!("root does not grant {k}"),
                                );
                            }
                            seen_props.insert(k, (eid, ty));
                        }
                        HirAttr::Binding(key_sym, op, bblock) => {
                            let k = self.body.text(key_sym).unwrap_or_default().to_owned();
                            if callee_owner.is_some()
                                && !matches!(
                                    (callee_params.get(&k).and_then(|p| p.1), op),
                                    (Some(_), BindOp::Writable)
                                        | (
                                            Some(
                                                crate::hir::InoutMode::PureRelay
                                                    | crate::hir::InoutMode::LocalState(_)
                                            ),
                                            BindOp::Forward
                                        )
                                )
                            {
                                self.resolver.error_at(
                                    self.owner,
                                    aid,
                                    "E205",
                                    format!("{k} requires a compatible inout parameter"),
                                );
                            }
                            if tag == "render_slot" && k == "id" {
                                self.resolver.error_at(
                                    self.owner,
                                    aid,
                                    "E205",
                                    "render_slot id is read-only",
                                );
                            }
                            let read_only = match control {
                                Some(catalog) => match catalog.property(&k) {
                                    Some(property) => {
                                        !property.modes.contains(&crate::catalog::Mode::Write)
                                    }
                                    None => catalog.outputs.iter().any(|output| output.key == k),
                                },
                                None => {
                                    callee_owner.is_none()
                                        && crate::model::nodes::Controller::for_tag(&target.tag)
                                            .and_then(|controller| controller.projected_output(&k))
                                            .is_some()
                                }
                            };
                            if matches!(op, BindOp::Writable | BindOp::Forward) && read_only {
                                self.resolver.error_at(
                                    self.owner,
                                    aid,
                                    "E205",
                                    format!("unsupported binding mode for {k}"),
                                );
                            }
                            let expected =
                                if let (Some(c_owner), Some(c_body), Some(&(Some(th), _))) =
                                    (callee_owner, callee_body_ref, callee_params.get(&k))
                                {
                                    if !callee_generics.is_empty() {
                                        let actual = self
                                            .body
                                            .block(bblock)
                                            .unwrap_or_default()
                                            .iter()
                                            .find_map(|stmt| match *stmt {
                                                HirStmt::Expr(e) => {
                                                    Some(self.channel_operand(e, env, None).0)
                                                }
                                                HirStmt::Control(Control::Place, b) => {
                                                    Some(self.check_place_block(b, env))
                                                }
                                                _ => None,
                                            });
                                        if let Some(ty) = actual {
                                            self.resolver.infer_hir_type_args(
                                                c_owner.file,
                                                c_body,
                                                th,
                                                ty,
                                                &callee_generics,
                                                &mut callee_subst,
                                            );
                                        }
                                    }
                                    self.resolver
                                        .resolve_hir_type(c_owner, c_body, th, &callee_subst)
                                        .ok()
                                } else {
                                    None
                                };
                            self.check_channel_binding_block(op, bblock, env, expected);
                        }
                        HirAttr::Spread(_) => {}
                    }
                }
            }
            if callee_owner.is_none()
                && crate::model::nodes::Controller::is_text_editor_tag(&tag)
                && seen_props.get("secret").is_some_and(|&(eid, _)| {
                    matches!(
                        self.resolver.eval_const_expr(
                            self.owner,
                            self.body,
                            eid,
                            &BTreeMap::new(),
                            None,
                        ),
                        Some(crate::sema::ConstValue::Bool(true))
                    )
                })
            {
                for stmt in items.iter() {
                    if let HirStmt::Attr(aid) = *stmt
                        && let Some(HirAttr::Binding(_, op, bblock)) = self.body.attrs().get(aid)
                        && matches!(op, BindOp::Writable | BindOp::Forward)
                    {
                        let has_projection = self
                            .body
                            .block(*bblock)
                            .unwrap_or_default()
                            .iter()
                            .any(|s| match *s {
                                HirStmt::Expr(e) => matches!(
                                    self.body.exprs().get(unwrap_group(self.body, e)),
                                    Some(HirExpr::Field { .. } | HirExpr::Index { .. })
                                ),
                                HirStmt::Control(Control::Place, b) => {
                                    self.body.block(b).unwrap_or_default().iter().any(
                                        |p| match *p {
                                            HirStmt::Control(
                                                Control::Field | Control::Index,
                                                _,
                                            ) => true,
                                            HirStmt::Expr(e) => matches!(
                                                self.body.exprs().get(unwrap_group(self.body, e)),
                                                Some(HirExpr::Field { .. } | HirExpr::Index { .. })
                                            ),
                                            _ => false,
                                        },
                                    )
                                }
                                _ => false,
                            });
                        if has_projection {
                            self.resolver.error_at(
                                self.owner,
                                aid,
                                "E410",
                                "secret text editor cannot bind a composite field projection; bind a dedicated string state or host path",
                            );
                        }
                    }
                }
            }
        }

        if let Some(control) = control {
            for prop in &control.properties {
                if prop.required
                    && !seen_props
                        .keys()
                        .any(|k| control.property(k).is_some_and(|p| p.key == prop.key))
                {
                    self.resolver.error_at(
                        self.owner,
                        nid,
                        "E205",
                        format!("`{tag}` requires property `{}`", prop.key),
                    );
                }
            }
        }
        let wrapped = env
            .wrapped
            .as_ref()
            .filter(|(root, _)| *root == nid)
            .and_then(|(_, path)| {
                let pkg = self.universe.scope(self.owner.file)?.package;
                let (catalogs, index) = self.universe.catalogs?.get(pkg)?;
                catalogs.resolve_wrapper(index, path)
            });
        if let Some(control) = control
            .or(wrapped)
            .filter(|control| control.package != "fret-base")
        {
            let tag = &control.key;
            let mut counts = BTreeMap::new();
            let mut deferred = false;
            let mut pending = vec![node.children];
            while let Some(block) = pending.pop() {
                for &stmt in self.body.block(block).unwrap_or_default() {
                    match stmt {
                        HirStmt::Node(id) => {
                            let Some(child) = self.body.nodes().get(id) else {
                                continue;
                            };
                            for &item in self.body.block(child.children).unwrap_or_default() {
                                if let HirStmt::Part(id) = item
                                    && let Some(name) = self
                                        .body
                                        .parts()
                                        .get(id)
                                        .and_then(|p| self.body.text(p.name))
                                {
                                    *counts.entry(name).or_insert(0usize) += 1;
                                }
                            }
                            let Some(name) = nominal_name(self.body, child.tag) else {
                                continue;
                            };
                            if self
                                .universe
                                .resolve(self.owner.file, &name)
                                .is_some_and(|sym| sym.kind == ItemKind::Component)
                            {
                                deferred = true;
                            } else if crate::model::nodes::Controller::for_node_tag(&name).is_none()
                                && self.universe.control(self.owner.file, &name).is_none()
                            {
                                pending.push(child.children);
                            }
                        }
                        // Only the mounted tree can determine the number of parts
                        // contributed by dynamic branches and slot contents.
                        HirStmt::Control(
                            Control::If | Control::For | Control::Match | Control::Fill(_),
                            _,
                        )
                        | HirStmt::Slot(_) => deferred = true,
                        HirStmt::Control(Control::Scope, inner) => pending.push(inner),
                        _ => {}
                    }
                }
            }
            let count = |id: &str| {
                counts
                    .get(crate::catalog::source_key(id).as_str())
                    .copied()
                    .unwrap_or_default()
            };
            for part in &control.parts {
                if part.placement == crate::catalog::Placement::Root {
                    continue;
                }
                let actual = count(&part.id);
                let required = part
                    .required_when
                    .as_deref()
                    .is_none_or(|id| id == "root" || count(id) > 0);
                let message = if !deferred && required && actual < part.min {
                    format!("`{tag}` requires part `{}`", part.id)
                } else if part.max.is_some_and(|max| actual > max) {
                    format!("`{tag}` has too many `{}` parts", part.id)
                } else {
                    continue;
                };
                self.resolver.error_at(self.owner, nid, "E205", message);
            }
        }
        // Check generic or concrete callee component!
        let mut attached = Payloads::default();
        if let Some(c_owner) = callee_owner {
            let instantiate = !callee_generics.is_empty() && !callee_subst.is_empty();
            if instantiate && self.instantiation_depth >= 8 {
                self.resolver.error_at(
                    self.owner,
                    nid,
                    "E216",
                    "generic instantiation depth exceeded",
                );
            } else if instantiate && let Some((c_snap, _, c_body)) = self.universe.body(c_owner) {
                let mut sub = ExprChecker::new(
                    self.universe,
                    c_owner,
                    c_snap,
                    c_body,
                    self.instantiation_depth + 1,
                );
                let c_wraps = self
                    .universe
                    .component_contracts
                    .get(&c_owner)
                    .and_then(|c| c.wraps.clone());
                let mut sub_subst = TypeSubst::new();
                for (k, &v) in &callee_subst {
                    let copied =
                        sub.resolver
                            .types
                            .import(&self.resolver.types, v, &TypeSubst::new());
                    sub_subst.insert(k.clone(), copied);
                }
                for (name, (expr, _)) in &seen_props {
                    if let Some(mode) = controllers::flag(self.body, *expr, env).or_else(|| {
                        body_path_string(self.body, *expr)
                            .and_then(|key| self.boolean_actuals.get(&key).copied())
                    }) {
                        sub.boolean_actuals.insert(name.clone(), mode);
                    }
                }
                sub.check_component_with_subst(
                    &sub_subst,
                    c_wraps.as_ref(),
                    component_body_block(c_body)
                        .and_then(|sc| c_body.block(sc))
                        .and_then(|ss| {
                            ss.iter().find_map(|s| match *s {
                                HirStmt::Node(id) => Some(id),
                                _ => None,
                            })
                        }),
                );
                attached = sub
                    .payloads
                    .copy_into(&sub.resolver.types, &mut self.resolver.types);
                self.resolver.diagnostics.extend(sub.resolver.diagnostics);
            } else if let Some(contract) = self.universe.component_contracts.get(&c_owner)
                && let Some(payloads) = &contract.payloads
            {
                attached = payloads
                    .fields
                    .copy_into(&payloads.types, &mut self.resolver.types);
            }
        }

        let body_b = node_body_block(self.body, node)?;
        let mut child_env = env.clone();
        if matches!(tag.as_str(), "scroll_view" | "scroll") {
            child_env.scroll_axis = Some(
                seen_props
                    .get("axis")
                    .map_or("y", |(e, _)| {
                        dot_member_name(self.body, *e).unwrap_or("dynamic")
                    })
                    .into(),
            );
        }
        child_env.native_node = Some(nid);
        child_env.property_target = Some(target);
        child_env.text_content_node = text_content_node;
        child_env.attached = attached;
        Some((body_b, child_env))
    }

    fn check_text_content_type(&mut self, eid: ExprId, ty: TypeId, content_ty: TypeId) {
        if self.resolver.types.is_indeterminate(ty) {
            return;
        }
        let is_rich = self.resolver.types.as_primitive(content_ty) == Some(PrimitiveType::RichText);
        let is_str = self.resolver.types.as_primitive(ty) == Some(PrimitiveType::String);
        if self.resolver.types.is_option(ty) || (ty != content_ty && !(is_rich && is_str)) {
            self.push_error(
                self.expr_span(eid),
                "E205",
                "text content has an incompatible or nullable type",
            );
        }
    }
}

fn positional_prop_name(tag: &str) -> &'static str {
    match tag {
        "text" => "text",
        "rich_text" => "rich_text",
        "icon" => "icon",
        "image" => "src",
        "spacer" => "len",
        _ => "",
    }
}

fn text_content_type_for(node_name: &str, prop: &str, types: &mut TypeArena) -> Option<TypeId> {
    match (node_name, prop) {
        ("text", "text" | "value" | "content") => Some(types.primitive(PrimitiveType::String)),
        ("rich_text", "rich_text" | "text" | "value" | "content") => {
            Some(types.primitive(PrimitiveType::RichText))
        }
        ("text_input" | "text_area", "value" | "text") => {
            Some(types.primitive(PrimitiveType::String))
        }
        _ => None,
    }
}

impl ExprChecker<'_> {
    /// Records a property under its canonical spelling and reports the first collision.
    pub(super) fn record_direct_property<'k>(
        &mut self,
        direct: &mut UniqueDeclTable<&'k str>,
        aid: Handle<HirAttr>,
        k: &'k str,
    ) {
        if let Some(site) = checked_span(self.snapshot, self.owner, aid)
            && let Some(first) = direct.record(
                fret_loader::schema::BuiltinProp::from_name(k).map_or(k, |p| p.as_str()),
                site,
            )
        {
            self.resolver.duplicate(
                self.owner,
                "E_DUPLICATE_PROP",
                &format!("property {k}"),
                site,
                first,
            );
        }
    }
}
