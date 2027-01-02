//! Node attributes, skin parts, spreads and conditional style arms.

use super::*;
use crate::model::nodes::NativeProperty;

type StyleArm = (Option<ExprId>, Option<Handle<HirPattern>>, Block);

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    /// Materialize local declarations at the use site when an enclosing disabled
    /// read changes the skin's meaning, or when the target is an inline/Mod body.
    /// Mod validation then sees the exact same properties as a handwritten override.
    pub(super) async fn expand_spread(&mut self, fields: Block) -> Result<()> {
        // Acyclic diamonds can still expand exponentially, even with empty
        // leaves. Charge each inline edge against the image's record budget.
        let limit = if self.kind == DagOwnerKind::ModOverride {
            self.image.profile.max_mod_bundle_bytes
        } else {
            self.image.profile.max_app_bundle_bytes
        };
        if self.image.expanded_spreads >= limit / 20 {
            return Err(CAP);
        }
        self.image.expanded_spreads += 1;
        let caller = self.origin;
        let body = self.body;
        let origin = sema::resolve::spread_owner(self.resolver.universe, caller.file, body, fields)
            .ok_or(INVALID)?;
        let (_, _, skin) = self.resolver.universe.body(origin).ok_or(INVALID)?;
        let args = body
            .block_arguments(fields)
            .and_then(|a| a.get(body.args()))
            .ok_or(INVALID)?;
        let values = self.skin_args(origin, args)?;
        let saved_lets = std::mem::take(&mut self.style.lets);
        let saved = std::mem::take(&mut self.locals);
        self.origin = origin;
        self.body = skin;
        for (index, param) in skin.params().values().iter().enumerate() {
            let value =
                if let Some((_, _, value)) = values.iter().find(|v| usize::from(v.0) == index) {
                    value.clone()
                } else {
                    let ty = param
                        .ty
                        .and_then(|t| self.image.annotations.get(&(origin, t)).copied());
                    self.expr(param.default.ok_or(INVALID)?, ty)?
                };
            self.locals
                .insert(skin.text(param.name).ok_or(INVALID)?.into(), value);
        }
        for sk in skin.skins().values() {
            self.child(RecordJob::Spread(sk.effects)).await?;
        }
        self.style.lets = saved_lets;
        self.locals = saved;
        self.body = body;
        self.origin = caller;
        Ok(())
    }
    pub(super) async fn skin_part(&mut self, fields: Block, tag: Tag) -> Result<()> {
        let b = self.body;
        let name = target(b, fields).ok_or(INVALID)?;
        let r = self.start(tag, Some(&name));
        self.block(nested(b, fields, Control::Scope)?, Tag::SkinLeafBody, None)
            .await?;
        self.end(r)
    }
}

impl Owner<'_, '_> {
    pub(super) fn skin_spread(&mut self, fields: Block) -> Result<()> {
        let b = self.body;
        let name = target(b, fields).ok_or(INVALID)?;
        let sym = self
            .resolver
            .universe
            .resolve(self.origin.file, &name)
            .ok_or(INVALID)?;
        let id = *self.image.skins.get(&sym.owner).ok_or(INVALID)?;
        let r = self.start(Tag::SkinSpread, None);
        self.rec_mut(r)?.payload.push(id);
        let args = b
            .block_arguments(fields)
            .and_then(|args| args.get(b.args()))
            .ok_or(INVALID)?;
        for (slot, key, value) in self.skin_args(sym.owner, args)? {
            let rec = self.start(Tag::Arg, key.as_deref());
            self.bind(rec, "skin_spread", value, Some(slot))?;
        }
        self.end(r)
    }

    pub(super) fn attribute(
        &mut self,
        a: Handle<HirAttr>,
        tag: Tag,
        node: &mut Option<NodeContext<'_>>,
    ) -> Result<()> {
        let b = self.body;
        if let Some(&HirAttr::Spread(caps)) = b.attrs().get(a) {
            let idx = self.start(Tag::RootSpread, None);
            if let SpreadCaps::Explicit(caps) = caps {
                let r = self.rec_mut(idx)?;
                r.flags = sema::resolve_caps(b, caps).0;
                for cap in caps.get(b.caps().values()).ok_or(INVALID)? {
                    let mask = b.text(cap.name).and_then(sema::cap_bit).ok_or(INVALID)?;
                    for &k in cap.exclusions.get(b.names()).ok_or(INVALID)? {
                        let name = b.text(k).ok_or(INVALID)?;
                        for key in sema::root_exclusion_keys(b, name, mask, true) {
                            r.symbols.push((r.payload.len(), key.to_owned()));
                            r.payload.push(0);
                        }
                    }
                }
            }
            return Ok(());
        }
        let (key, e, channel) = match *b.attrs().get(a).ok_or(INVALID)? {
            HirAttr::Property(k, e) => (k, Some(e), None),
            HirAttr::Binding(k, op, block) => (Some(k), None, Some((op, block))),
            _ => return Err(INVALID),
        };
        let key = key.and_then(|k| b.text(k));
        let label = key
            .or_else(|| {
                node.as_ref().map(|n| match n.0 {
                    "spacer" => "len",
                    "image" => "src",
                    other => other,
                })
            })
            .ok_or(INVALID)?;
        let actual = tag == Tag::Actuals;
        let r = self.start(
            if actual {
                Tag::Actual
            } else if tag == Tag::CommandContext {
                Tag::ContextEntry
            } else {
                Tag::Property
            },
            key,
        );
        let param = if actual {
            node.as_ref()
                .and_then(|(tag, _, _, _)| self.resolver.universe.resolve(self.origin.file, tag))
                .and_then(|sym| {
                    let (_, _, callee) = self.resolver.universe.body(sym.owner)?;
                    let ty = callee
                        .params()
                        .values()
                        .iter()
                        .find(|p| p.caps.is_none() && callee.text(p.name) == Some(label))?
                        .ty?;
                    if let Some(rank) = node.as_ref()?.3.callee_rank {
                        let annotations = &self.image.projections.get(&rank)?.annotations;
                        let index = annotations.binary_search_by_key(&ty, |&(h, _)| h).ok()?;
                        return annotations.get(index).map(|&(_, ty)| ty);
                    }
                    self.image.annotations.get(&(sym.owner, ty)).copied()
                })
        } else {
            None
        };
        let native = node
            .as_ref()
            .filter(|_| param.is_none())
            .and_then(|(tag, _, _, site)| {
                Controller::for_node_tag(tag)
                    .or_else(|| {
                        if !site.root {
                            return None;
                        }
                        Controller::for_tag(self.image.controllers.get(&self.origin)?)
                    })?
                    .property(label)
            });
        let keyword = match native {
            Some(NativeProperty::Keyword(c)) => {
                crate::model::nodes::controller_enum(label).map(|name| (name, c))
            }
            _ => None,
        };
        let expected = keyword
            .map(|(name, _)| self.image.prelude(name))
            .transpose()?;
        let hint = param.or(expected).or_else(|| {
            if tag == Tag::CommandContext {
                return None;
            }
            if let Some(native) = native {
                match native {
                    NativeProperty::Exact(ty @ (TY_LENGTH_ID | TY_DURATION_ID)) => {
                        Some(ty | NULLABLE_TYPE_BIT)
                    }
                    NativeProperty::Style => property_type(label),
                    _ => None,
                }
            } else if key.is_none() && label == "len" {
                Some(TY_SIZE_SPEC_ID)
            } else {
                let host = node.as_ref().map_or("", |(tag, _, _, _)| *tag);
                if let Some(prop) = fret_loader::schema::BuiltinProp::from_name(label) {
                    prop.for_host(host).abi_type()
                } else {
                    property_type(label)
                }
            }
        });
        let hint = if param.is_none() && label == "line_height" {
            None
        } else {
            hint
        };
        // Direction keywords share spelling with state predicates.
        let hint = hint.or_else(|| {
            (label == "direction" || matches!(native, Some(NativeProperty::Keyword(_))))
                .then_some(TY_U64_ID)
        });
        let hint = if param.is_none()
            && hint.map(|t| t & !NULLABLE_TYPE_BIT) == Some(TY_ASSET_IMAGE_ID)
            && e.and_then(|id| {
                let typed = self.typed_body(self.origin)?;
                let ty = typed.types.strip_option(typed.expr_type(id)?);
                Some(
                    typed.types.as_primitive(ty) == Some(crate::sema::types::PrimitiveType::String),
                )
            }) == Some(true)
        {
            Some(TY_STRING_ID | (hint.unwrap_or(0) & NULLABLE_TYPE_BIT))
        } else {
            hint
        };
        let ink = if param.is_none()
            && (matches!(label, "color" | "bg" | "fill" | "outline" | "tint")
                || label.ends_with("_color"))
        {
            e.and_then(|id| attachments::sentinel(b, id))
        } else {
            None
        };
        let mut expr = if ink.is_some() {
            Expr::new(TY_COLOR_ID, E::Constant(Constant::Color([0; 4])))
        } else if let Some((op, block)) = channel {
            let bind = self.start(Tag::Binding, None);
            let mut value = None;
            let mut flags = match op {
                BindOp::Writable => 2,
                BindOp::Forward => 3,
                BindOp::Value => 1,
            };
            for part in b.block(block).ok_or(INVALID)? {
                match *part {
                    HirStmt::Expr(e) => {
                        value = Some(if op == BindOp::Forward {
                            self.forward_value(e, hint)?
                        } else {
                            self.expr(e, hint)?
                        });
                    }
                    HirStmt::Control(Control::Place, path) => {
                        value = Some(self.writable(path)?.1);
                    }
                    HirStmt::Control(Control::Policy, p) => {
                        let mut key = None;
                        for item in b.block(p).ok_or(INVALID)? {
                            let HirStmt::Label(k) = *item else {
                                return Err(INVALID);
                            };
                            let choice = b.text(k).ok_or(INVALID)?;
                            key.get_or_insert(choice);
                            flags |= match choice {
                                "change" => 4,
                                "blur" => 8,
                                "enter" => 16,
                                _ => return Err(INVALID),
                            };
                        }
                        self.start(Tag::Policy, key);
                    }
                    _ => return Err(INVALID),
                }
            }
            self.rec_mut(bind)?.flags = flags;
            self.end(bind)?;
            value.ok_or(INVALID)?
        } else if param.is_none() && label == "skin" {
            self.skin_choice(e.ok_or(INVALID)?)?
        } else {
            let prev_cursor = std::mem::replace(
                &mut self.style.cursor_context,
                param.is_none() && label == "cursor",
            );
            let emitted = self.expr(e.ok_or(INVALID)?, hint);
            self.style.cursor_context = prev_cursor;
            emitted?
        };
        if param.is_none()
            && matches!(label, "texture" | "fallback_texture")
            && !matches!(
                expr.ty & !NULLABLE_TYPE_BIT,
                TY_ASSET_IMAGE_ID | TY_STRING_ID
            )
            && expr.ty != TY_NULL_LITERAL
        {
            self.image.diagnostic = Some(CompilerDiagnostic::error(
                "E205",
                self.resolver.universe.path(self.origin.file),
                None,
                "expression type must be AssetRef<Image>? or String?",
            ));
            return Err(INVALID);
        }
        if let Some((_, cases)) = keyword {
            if Some(expr.ty & !NULLABLE_TYPE_BIT) != expected {
                self.image.diagnostic = Some(CompilerDiagnostic::error(
                    "E205",
                    self.resolver.universe.path(self.origin.file),
                    None,
                    format!("{label} expects its controller enum"),
                ));
                return Err(INVALID);
            }
            expr = crate::model::nodes::native_keyword(expr, cases, label == "input_mode")
                .ok_or(INVALID)?;
        }
        if param.is_none() && matches!(label, "cols" | "rows") && expr.ty == TY_TRACK_SIZE_ID {
            expr = Expr::new(
                self.image.types.list(TY_TRACK_SIZE_ID).map_err(|_| CAP)?,
                E::Composite {
                    slots: vec![(0, expr)],
                },
            );
        }
        if param.is_none()
            && matches!(label, "shadow" | "box_shadow")
            && self
                .image
                .types
                .list_elem(expr.ty)
                .is_some_and(|ty| ty & NULLABLE_TYPE_BIT == 0)
        {
            let layer = self.image.record_layout(label, Vec::new())?;
            let list = self
                .image
                .types
                .list(layer | NULLABLE_TYPE_BIT)
                .map_err(|_| CAP)?;
            expr = self.shadow_layers(expr, list, layer)?;
        }
        if param.is_none() && label == "scroll_bounce" && expr.ty != TY_NULL_LITERAL {
            let fields = fret_loader::schema::scroll_bounce_record::FIELDS;
            let indices = fields
                .iter()
                .map(|(name, _)| {
                    self.image
                        .types
                        .field(expr.ty, name)
                        .map(|v| v.0)
                        .ok_or(INVALID)
                })
                .collect::<Result<Vec<_>>>()?;
            if indices.iter().copied().ne(0..short(fields.len())?) {
                let ty = self
                    .image
                    .types
                    .anonymous(
                        NominalTypeKind::Struct,
                        fields.map(|(name, t)| (name.to_owned(), t)).to_vec(),
                    )
                    .map_err(|_| CAP)?;
                expr = Expr::new(
                    ty | (expr.ty & NULLABLE_TYPE_BIT),
                    E::Reorder {
                        receiver: expr,
                        indices,
                    },
                );
            }
        }
        if matches!(expr.ty, TY_INT_ID | TY_RATIO_ID)
            && (hint.map(|t| t & !NULLABLE_TYPE_BIT) == Some(TY_NUMBER_ID)
                || matches!(native, Some(NativeProperty::Exact(TY_NUMBER_ID))))
        {
            expr = crate::model::tokens::fold(Expr::new(
                TY_NUMBER_ID,
                E::Unary {
                    opcode: OP_PURE_ARITH,
                    mode: dag::ARITH_NUMBER,
                    value: expr,
                },
            ));
        }
        if expr.ty == TY_LENGTH_ID && hint == Some(TY_SIZE_SPEC_ID) {
            expr = expression::as_size(expr);
        }
        let is_param = param.is_some();
        if !is_param
            && fret_loader::schema::BuiltinProp::from_name(label)
                .is_some_and(|p| p.domain() == fret_loader::schema::PropertyDomain::Insets)
        {
            expr = self.normalize_insets(label, e, expr)?;
        }
        if !is_param
            && expr.ty & !NULLABLE_TYPE_BIT == TY_LENGTH_ID
            && let Some((tag, _, _, _)) = node.as_ref()
        {
            let controller = Controller::for_node_tag(tag)
                .or_else(|| Controller::for_tag(self.image.controllers.get(&self.origin)?))
                .or_else(|| {
                    b.stmts().iter().find_map(|s| match *s {
                        HirStmt::Wraps(e, _) => Controller::for_tag(&sema::body_path_string(b, e)?),
                        _ => None,
                    })
                });
            if matches!(
                controller.and_then(|c| c.property(label)),
                Some(NativeProperty::ScalarOr(TY_LENGTH_ID) | NativeProperty::Exact(TY_LENGTH_ID))
            ) {
                let unit = match expr.kind {
                    E::Constant(Constant::Bits(n)) => Some(crate::model::expr::length_parts(n).0),
                    _ => None,
                };
                let both = matches!(unit, None | Some(LEN_TAG_VMIN | LEN_TAG_VMAX));
                for (needed, name, token) in [
                    (
                        unit.is_none_or(|u| u == LEN_TAG_REM),
                        "__controller_font_scale",
                        ".text_a11y_scale",
                    ),
                    (both || unit == Some(LEN_TAG_VW), "__controller_width", ".w"),
                    (
                        both || unit == Some(LEN_TAG_VH),
                        "__controller_height",
                        ".h",
                    ),
                ] {
                    if needed
                        && let Some(metric) = crate::model::tokens::builtin_token(
                            fret_loader::schema::QueryRoot::View,
                            token,
                        )
                    {
                        self.bind(r, name, metric, None)?;
                    }
                }
            }
        }
        if actual
            && !is_param
            && let Some(fields) = sema::border_fields(label)
            && node.as_ref().is_some_and(|(tag, _, _, _)| {
                self.resolver
                    .universe
                    .resolve(self.origin.file, tag)
                    .is_some_and(|s| s.kind == ItemKind::Component)
            })
        {
            // Width and ink travel through different root capabilities. Keep each
            // authored atomic field on exactly one forwarding path.
            let mut first = Some(r);
            for (name, key) in fields {
                let field = self.border_field(&expr, name)?;
                if field.ty == TY_NULL_LITERAL {
                    continue;
                }
                let idx = if let Some(idx) = first.take() {
                    self.rec_mut(idx)?.name = Some(key.to_owned());
                    idx
                } else {
                    self.start(Tag::Actual, Some(key))
                };
                self.bind_ex(idx, key, field, None, Some(key.to_owned()))?;
            }
            return Ok(());
        }
        if !is_param && crate::model::nodes::radius(label) {
            let mode = match e.and_then(|id| sema::dot_member_name(b, id)) {
                Some("concentric") => Some(RomCornerRadiusMode::Concentric),
                Some("parent_radius") => Some(RomCornerRadiusMode::ParentRadius),
                _ => None,
            };
            if let Some(mode) = mode {
                self.rec_mut(r)?.payload.push(mode as u32);
                expr = expression::constant(V::Int(0), Some(TY_LENGTH_ID))?;
            }
            let mut corners = sema::root_keys(label).skip(1);
            let pair = match (corners.next(), corners.next(), corners.next()) {
                (Some(a), Some(b), None) => Some([a, b]),
                _ => None,
            };
            if let Some([first, second]) = pair {
                self.rec_mut(r)?.name = Some(first.to_owned());
                self.bind_ex(r, first, expr.clone(), None, Some(first.into()))?;
                let other = self.start(self.rec(r)?.tag, Some(second));
                if let Some(mode) = mode {
                    self.rec_mut(other)?.payload.push(mode as u32);
                }
                self.bind_ex(other, second, expr, None, Some(second.into()))?;
                return Ok(());
            }
        }
        // Token-backed styles travel as a single address across each parameter boundary.
        // Keep direct property loads eligible for the static metric pool.
        if (is_param && param == self.image.text_style_ty
            || !is_param
                && label == "text_style"
                && !matches!(
                    expr.kind,
                    E::Load {
                        opcode: OP_LOAD_TOKEN,
                        ..
                    }
                ))
            && let Some(selection) = metrics::style_selection(&expr)
        {
            expr = selection;
        }
        let style_prop = (!is_param && key.is_some()).then(|| label.to_owned());
        let dag = if label == "transform" && !is_param {
            let fields = self
                .image
                .types
                .get(expr.ty)
                .ok_or(INVALID)?
                .members
                .clone();
            let first = count(self.image.dags.len())?;
            for (idx, (field, ty)) in fields.into_iter().enumerate() {
                let index = short(idx)?;
                let value = match &expr.kind {
                    E::Composite { slots } => slots
                        .iter()
                        .find(|(i, _)| *i == index)
                        .ok_or(INVALID)?
                        .1
                        .clone(),
                    _ => Expr::new(
                        ty,
                        E::Field {
                            receiver: expr.clone(),
                            index,
                            optional: false,
                        },
                    ),
                };
                self.bind(r, &field, value, None)?;
            }
            first
        } else {
            if tag == Tag::CommandContext {
                self.bind(r, &format!("@command_context:{label}"), expr, None)?
            } else {
                self.bind_ex(r, label, expr, None, style_prop)?
            }
        };
        if let Some(handle) = ink {
            self.image.static_refs.insert(dag, (3, handle));
        }
        if matches!(self.kind, DagOwnerKind::ModOverride | DagOwnerKind::ModSkin)
            && label == "box_shadow"
            && let Some(root_expr) = self.image.dags.get(dag as usize).map(|d| &d.root)
            && let E::Composite { slots } = &root_expr.kind
            && let Some((field, _)) = self.image.types.field(root_expr.ty, "blur")
            && slots.iter().any(|(slot, _)| *slot == field)
        {
            self.rec_mut(r)?.payload.push(u32::from(field));
        }
        if actual && key.is_some() {
            if channel.is_none() {
                let binding = self.start(Tag::Binding, None);
                self.rec_mut(binding)?.flags = 1;
            }
            if let Some(&HirExpr::HandleRef(k)) = e.and_then(|h| b.exprs().get(h)) {
                self.records.last_mut().ok_or(INVALID)?.handle = b.text(k).map(str::to_owned);
            }
            self.end(r)?;
        }
        if !actual && let Some(&HirExpr::HandleRef(k)) = e.and_then(|h| b.exprs().get(h)) {
            self.rec_mut(r)?.handle = b.text(k).map(str::to_owned);
        }
        if let Some((_, values, _, _)) = node {
            values.insert(label.to_string(), dag);
        }
        Ok(())
    }

    fn rule_arms(&self, st: HirStmt) -> Result<Vec<StyleArm>> {
        let b = self.body;
        Ok(match st {
            HirStmt::Rule(id) => sema::rule_branches(b, b.rules().get(id).ok_or(INVALID)?)
                .map(|(e, body)| (e, None, body))
                .collect::<Vec<_>>(),
            HirStmt::SkinMatch(id) => {
                let m = b.skin_matches().get(id).ok_or(INVALID)?;
                sema::rule_blocks(b, st)
                    .into_iter()
                    .map(|body| {
                        let p = b.block(body).and_then(|s| {
                            s.iter().find_map(|s| {
                                if let HirStmt::Pattern(p) = *s {
                                    Some(p)
                                } else {
                                    None
                                }
                            })
                        });
                        (
                            Some(m.input),
                            p,
                            nested(b, body, Control::Scope).unwrap_or(body),
                        )
                    })
                    .collect()
            }
            _ => return Err(INVALID),
        })
    }

    fn start_style_arm(
        &mut self,
        condition: Option<ExprId>,
        pattern: Option<Handle<HirPattern>>,
        ladder: bool,
        previous: &mut sema::lut::Cascade,
        remaining: &mut Option<Expr>,
    ) -> Result<usize> {
        let parent = self.style.cascade;
        let (value, cascade) = if let Some(e) = condition {
            if let Some(p) = pattern {
                let input = self.expr(e, None)?;
                (self.pattern(p, &input)?, parent)
            } else {
                let mut value = self.expr(e, Some(TY_BOOL_ID))?;
                let cascade = parent.child(
                    guards::axes(&value),
                    sema::lut::enabled_only(self.body, e, &self.style.lets),
                    sema::lut::preference_override(self.body, e, &self.style.lets),
                );
                self.style.gate_atoms(&mut value)?;
                (value, cascade)
            }
        } else {
            (guards::literal(true), parent.otherwise(*previous))
        };
        *previous = cascade;
        let value = if ladder {
            let next = guards::not(value.clone());
            if let Some(prev) = remaining.take() {
                *remaining = Some(guards::and(prev.clone(), next));
                guards::and(prev, value)
            } else {
                *remaining = Some(next);
                value
            }
        } else {
            value
        };
        for (name, mask) in std::mem::take(&mut self.style.watches) {
            self.style.count = self.style.count.checked_add(1).ok_or(CAP)?;
            self.leaf(
                Tag::StateScope,
                0,
                attachments::Leaf::Consumer(name, mask, false),
            )?;
        }
        let r = self.start(Tag::WhenBlock, None);
        self.rec_mut(r)?.flags = u16::from(cascade.tier);
        self.style.cascade = cascade;
        let dag = self.bind(r, "when", value, None)?;
        self.guards.push(dag);
        self.rec_mut(r)?.payload.push(dag);
        Ok(r)
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn style_rule(
        &mut self,
        st: HirStmt,
        node: &mut Option<NodeContext<'_>>,
    ) -> Result<()> {
        let arms = self.rule_arms(st)?;
        let ladder = arms.len() > 1;
        let mut remaining = None;
        let parent = self.style.cascade;
        let explicit = self.style.explicit.len();
        let mut previous = parent;
        for (condition, pattern, effects) in arms {
            let r =
                self.start_style_arm(condition, pattern, ladder, &mut previous, &mut remaining)?;
            let mut conditional = BTreeMap::new();
            let child_ctx = node
                .as_ref()
                .map(|(n, _, children, site)| (*n, &mut conditional, *children, *site));
            self.block(effects, Tag::WhenBlock, child_ctx).await?;
            if let Some((n, _, _, _)) = node
                && Controller::is_text_editor_tag(n)
                && conditional.contains_key("secret")
            {
                let u = &self.resolver.universe;
                self.image.diagnostic = Some(CompilerDiagnostic::error(
                    "E205",
                    u.path(self.origin.file),
                    None,
                    "text editor `secret` must be a static constant `Bool` on the node, not conditional",
                ));
                return Err(INVALID);
            }
            self.style.explicit.truncate(explicit);
            self.style.cascade = parent;
            self.end(r)?;
        }
        Ok(())
    }
}
