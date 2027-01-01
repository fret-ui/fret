//! Directive attachments, material parameters and track records.

use super::*;

fn collect_static_strings(expr: &Expr, out: &mut BTreeSet<String>, allow_null: bool) -> bool {
    let mut pending = vec![(expr, allow_null)];
    let mut seen = std::collections::HashSet::new();
    while let Some((expr, allow_null)) = pending.pop() {
        if !seen.insert((expr.id(), allow_null)) {
            continue;
        }
        match &expr.kind {
            _ if expr.ty == TY_NULL_LITERAL && allow_null => {}
            _ if expr.ty == TY_NULL_LITERAL => return false,
            E::Constant(Constant::String(s)) if !s.is_empty() => {
                out.insert(s.clone());
            }
            E::Branch { yes, no, .. } => pending.extend([(no, allow_null), (yes, allow_null)]),
            E::Coalesce { left, right } => pending.extend([(right, allow_null), (left, true)]),
            _ => return false,
        }
    }
    true
}

impl Owner<'_, '_> {
    fn material_error(&mut self, id: Handle<Attachment>, message: String) {
        let u = self.resolver.universe;
        self.image.diagnostic = Some(CompilerDiagnostic::error(
            "E205",
            u.path(self.origin.file),
            u.snapshots
                .get(&self.origin.file)
                .and_then(|snap| sema::checked_span(snap, self.origin, id)),
            message,
        ));
    }
    fn mod_material_params(&mut self, value: Expr) -> Result<Expr> {
        let Some(members) = self
            .image
            .types
            .get(value.ty)
            .filter(|record| {
                value.ty & NULLABLE_TYPE_BIT == 0
                    && record.kind == NominalTypeKind::Struct
                    && !record.adapter
            })
            .map(|r| r.members.clone())
        else {
            return Ok(value);
        };
        if members.is_sorted_by(|l, r| l.0 < r.0) {
            return Ok(value);
        }
        let mut indexed: Vec<_> = members.into_iter().enumerate().collect();
        indexed.sort_unstable_by(|(_, l), (_, r)| l.0.cmp(&r.0));
        let ty = self
            .image
            .types
            .anonymous(
                NominalTypeKind::Struct,
                indexed.iter().map(|(_, field)| field.clone()).collect(),
            )
            .map_err(|_| CAP)?;
        let mut slots = Vec::with_capacity(indexed.len());
        for (new_idx, (old_idx, (_, field_ty))) in indexed.into_iter().enumerate() {
            let old_slot = short(old_idx)?;
            let field_expr = match &value.kind {
                E::Composite { slots } => slots
                    .iter()
                    .find(|(s, _)| *s == old_slot)
                    .map(|(_, e)| e.clone())
                    .ok_or(INVALID)?,
                _ => Expr::new(
                    field_ty,
                    E::Field {
                        receiver: value.clone(),
                        index: old_slot,
                        optional: false,
                    },
                ),
            };
            slots.push((short(new_idx)?, field_expr));
        }
        Ok(Expr::new(ty, E::Composite { slots }))
    }

    pub(super) fn directive(&mut self, id: Handle<Attachment>) -> Result<()> {
        use fret_syntax::BuiltinDirective as D;
        let b = self.body;
        let a = b.attachments().get(id).ok_or(INVALID)?;
        let d = match a.kind {
            AttachmentKind::Directive(d) => d,
            AttachmentKind::ThemeApply(_) => D::Theme,
            _ => return Err(INVALID),
        };
        if let Some(w) = a.wire {
            return self.wire(w);
        }
        if d == D::Wire {
            let &[HirArg::Value(e)] = a.args.get(b.args()).ok_or(INVALID)? else {
                return Err(INVALID);
            };
            return self.nominal_wire(&sema::body_path_string(b, e).ok_or(INVALID)?);
        }
        if d == D::ItemGroup {
            let node = self
                .records
                .iter_mut()
                .rev()
                .find(|r| r.tag == Tag::Node && r.size == 1)
                .ok_or(INVALID)?;
            node.flags |= ROM_NODE_ITEM_GROUP;
            return Ok(());
        }
        if let Some(patch) = a.patch {
            self.patch(patch)?;
            if !matches!(a.kind, AttachmentKind::ThemeApply(_)) {
                return Ok(());
            }
        }
        let key = d.name();
        // A node-level portal is hoisted out of its body and attaches directly to the node.
        let wrap = (a.container == Container::Standalone && d != D::Portal)
            .then(|| self.start(Tag::Directive, None));
        let idx = self.start(Tag::DirectiveAttachment, Some(key));
        let payload = self.start(Tag::DirectivePayload, None);
        if key == "shortcut" {
            for (i, &arg) in a.args.get(b.args()).ok_or(INVALID)?.iter().enumerate() {
                let (field, e) = match arg {
                    HirArg::Named(k, e) => (b.text(k), e),
                    HirArg::Value(e) => (None, e),
                    _ => return Err(INVALID),
                };
                self.start(Tag::Arg, field);
                let mut payloads = Vec::new();
                let (name, value) = match i {
                    0 => ("chord", self.expr(e, Some(TY_STRING_ID))?),
                    1 => {
                        let (target, args) = match b.exprs().get(e) {
                            Some(HirExpr::Call { callee, args }) => {
                                (*callee, args.get(b.args()).ok_or(INVALID)?)
                            }
                            _ => (e, &[][..]),
                        };
                        let path = sema::body_path_string(b, target).ok_or(INVALID)?;
                        let sym = self
                            .resolver
                            .universe
                            .resolve(self.origin.file, &path)
                            .ok_or(INVALID)?;
                        let (host, signature) = self
                            .image
                            .actions
                            .get(&(sym.owner, sym.bus_member.clone()))
                            .cloned()
                            .ok_or(INVALID)?;
                        let mut written = BTreeSet::new();
                        for (pos, arg) in args.iter().enumerate() {
                            let (index, value) = match *arg {
                                HirArg::Value(e) => (pos, e),
                                HirArg::Named(k, e) => (
                                    signature
                                        .iter()
                                        .position(|(n, _)| n.as_deref() == b.text(k))
                                        .ok_or(INVALID)?,
                                    e,
                                ),
                                _ => return Err(INVALID),
                            };
                            if !written.insert(index) {
                                return Err(INVALID);
                            }
                            let (key, ty) = signature.get(index).ok_or(INVALID)?;
                            let key = key.as_ref().map_or_else(
                                || "positional".to_owned(),
                                |k| format!("argument:{k}"),
                            );
                            payloads.push((key, self.expr(value, Some(*ty))?));
                        }
                        if written.len() != signature.len() {
                            return Err(INVALID);
                        }
                        (
                            "action",
                            Expr::new(TY_STRING_ID, E::Constant(Constant::String(host.clone()))),
                        )
                    }
                    _ => (
                        field.ok_or(INVALID)?,
                        self.expr(e, property_type(field.unwrap_or_default()))?,
                    ),
                };
                self.bind(idx, name, value, None)?;
                for (key, value) in payloads {
                    self.bind(idx, &key, value, None)?;
                }
            }
            self.end(payload)?;
            self.end(idx)?;
            if let Some(r) = wrap {
                let refs = self.rec(idx)?.refs.clone();
                self.rec_mut(r)?.refs = refs;
                self.end(r)?;
            }
            return Ok(());
        }
        if key == "scroll_scope" {
            self.bind(
                payload,
                "@scroll_scope:",
                Expr::new(TY_BOOL_ID, E::Constant(Constant::Bits(1))),
                None,
            )?;
        }
        if !matches!(d, D::Transition | D::Flip | D::Animation) {
            let mut material_names = BTreeSet::new();
            let mut material_params_ty = None;
            for &arg in a.args.get(b.args()).ok_or(INVALID)? {
                let (field, e) = match arg {
                    HirArg::Named(k, e) => (b.text(k), e),
                    HirArg::Value(_) if d == D::Virtual => continue,
                    HirArg::Value(e) => (None, e),
                    _ => return Err(INVALID),
                };
                let rec = self.start(
                    if d == D::Virtual {
                        Tag::VirtualOpt
                    } else {
                        Tag::Arg
                    },
                    field,
                );
                let field = field.unwrap_or_default();
                if let Some(HirExpr::HandleRef(k)) = b.exprs().get(e) {
                    self.rec_mut(rec)?.handle = b.text(*k).map(str::to_owned);
                }
                let alias = match (key, field, sema::dot_member_name(b, e)) {
                    ("container", "axis", Some("size")) => Some("both"),
                    ("portal_host", "clip", Some("host")) => Some("panel"),
                    ("portal_host", "modal", Some("host")) => Some("local"),
                    ("portal_host", "clip" | "modal", Some("surface")) => Some("viewport"),
                    ("anchor_to", "offscreen", Some("clamp")) => Some("clamp_rect"),
                    ("anchor_to", "offscreen", Some("keep")) => Some("visible"),
                    _ => None,
                };
                let mut value = if key == "visual_from"
                    && let Some(n) = sema::dot_member_name(b, e)
                {
                    Expr::new(
                        TY_U64_ID,
                        E::Constant(Constant::Bits(blake3_64(n.as_bytes()))),
                    )
                } else if let Some(n) = alias {
                    Expr::new(
                        TY_U64_ID,
                        E::Constant(Constant::Bits(blake3_64(n.as_bytes()))),
                    )
                } else if key == "anchor_to" && field == "size" {
                    use fret_loader::schema::AnchorSizeKeyword;
                    let keyword =
                        |id| sema::dot_member_name(b, id).and_then(AnchorSizeKeyword::from_name);
                    let flags = if let Some(HirExpr::List(choices)) =
                        b.exprs().get(sema::unwrap_group(b, e))
                    {
                        choices
                            .get(b.args())
                            .ok_or(INVALID)?
                            .iter()
                            .try_fold(0, |flags, item| {
                                let HirArg::Value(id) = *item else {
                                    return None;
                                };
                                keyword(id)?.combine(flags)
                            })
                            .ok_or(INVALID)?
                    } else {
                        keyword(e).ok_or(INVALID)?.flags()
                    };
                    Expr::new(TY_U64_ID, E::Constant(Constant::Bits(flags)))
                } else if key == "material" && field.is_empty() {
                    let v = self.expr(e, Some(TY_STRING_ID))?;
                    let folded = crate::model::tokens::fold(v.clone());
                    if !collect_static_strings(&folded, &mut material_names, false) {
                        self.material_error(
                            id,
                            "@material requires statically resolvable, nonempty shader names"
                                .into(),
                        );
                        return Err(INVALID);
                    }
                    v
                } else if key == "material" && field == "params" {
                    let v = self.material_value(e)?;
                    material_params_ty = Some(v.ty);
                    if matches!(self.kind, DagOwnerKind::ModOverride | DagOwnerKind::ModSkin) {
                        self.mod_material_params(v)?
                    } else {
                        v
                    }
                } else {
                    self.expr(
                        e,
                        if key == "bounded" && field == "max" {
                            Some(TY_INT_ID)
                        } else {
                            property_type(field)
                        },
                    )?
                };
                if key == "input_seat"
                    && matches!(field, "" | "seat")
                    && let Some(role_name) = sema::dot_member_name(b, e)
                {
                    value = Expr::new(
                        TY_STRING_ID,
                        E::Constant(Constant::String(role_name.to_owned())),
                    );
                }
                self.bind(rec, &format!("@{key}:{field}"), value, None)?;
            }
            if key == "material" && !material_names.is_empty() {
                let layout = if let Some(ty) = material_params_ty {
                    if ty & NULLABLE_TYPE_BIT != 0
                        || !self
                            .image
                            .types
                            .get(ty)
                            .is_some_and(|r| r.kind == NominalTypeKind::Struct && !r.adapter)
                    {
                        return Err(INVALID);
                    }
                    let byte_size =
                        crate::model::wire_layout::wire_layout(&self.image.types, ty, 0)
                            .and_then(|(size, _)| size.checked_next_multiple_of(16))
                            .filter(|&size| size <= MAX_MATERIAL_PARAM_BYTES)
                            .ok_or(LoadError::ModPolicyOrBoundsViolation)?;
                    MaterialParamLayout {
                        material_name_hash: 0,
                        param_schema_hash: self.image.types.abi_hash(ty),
                        byte_size,
                        flags: 0,
                    }
                } else {
                    MaterialParamLayout {
                        material_name_hash: 0,
                        param_schema_hash: 0,
                        byte_size: 0,
                        flags: 0,
                    }
                };
                for shader_name in material_names {
                    if let Some(existing) = self.image.bus.materials.get(&shader_name) {
                        if *existing != layout {
                            self.material_error(id,format!("material `{shader_name}` uses incompatible parameter signatures"));
                            return Err(INVALID);
                        }
                    } else {
                        self.image.bus.materials.insert(shader_name.clone(), layout);
                    }
                    self.image.material_sites.push((
                        shader_name,
                        material_params_ty,
                        self.origin,
                        id,
                    ));
                }
            }
            self.end(payload)?;
            self.end(idx)?;
            if let Some(r) = wrap {
                self.end(r)?;
            }
            return Ok(());
        }
        let is_mod = matches!(self.kind, DagOwnerKind::ModOverride | DagOwnerKind::ModSkin);
        let mut duration_present = false;
        let mut track_present = false;
        let mut timing = [0.0f32, 0., 1.];
        let mut refs = [u32::MAX; 5];
        let mut hash = 0u64;
        let mut frames = u16::MAX;
        let mut fill = None;
        let mut flags = match d {
            D::Transition => ROM_MOTION_TRANSITION,
            D::Flip => ROM_MOTION_FLIP,
            D::Animation => 0,
            _ => return Err(INVALID),
        };
        for &arg in a.args.get(b.args()).ok_or(INVALID)? {
            let HirArg::Named(k, e) = arg else {
                return Err(INVALID);
            };
            let field = b.text(k).ok_or(INVALID)?;
            let rec = self.start(Tag::Arg, Some(field));
            let member = sema::dot_member_name(b, e);
            let mut value = self.expr(e, property_type(field))?;
            if is_mod {
                let invalid = LoadError::ModPolicyOrBoundsViolation;
                match field {
                    "phase" | "reduced_motion" if member.is_none() => return Err(invalid),
                    "iterations" if member == Some("infinite") => {}
                    "duration" | "delay" | "iterations" => {
                        duration_present |= field == "duration";
                        value = crate::model::tokens::fold(value);
                        if !matches!(value.kind, E::Constant(Constant::Bits(_)))
                            || !matches!(
                                value.ty,
                                TY_DURATION_ID | TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID
                            )
                        {
                            return Err(invalid);
                        }
                    }
                    "track" if d == D::Animation => {
                        value = crate::model::tokens::fold(value);
                        if !matches!(&value.kind, E::Constant(Constant::String(s)) if !s.is_empty())
                        {
                            return Err(invalid);
                        }
                        track_present = true;
                    }
                    _ => {}
                }
            }
            match field {
                "frames" => {
                    let path = sema::body_path_string(b, e).ok_or(INVALID)?;
                    let definition = self
                        .resolver
                        .universe
                        .resolve(self.origin.file, &path)
                        .ok_or(INVALID)?;
                    frames = *self.image.owners.get(&definition.owner).ok_or(INVALID)?;
                }
                "prop" => hash = blake3_64(format!(".{}", member.ok_or(INVALID)?).as_bytes()),
                "key" | "track" => {
                    if let E::Constant(Constant::String(ref s)) = value.kind {
                        hash = blake3_64(s.as_bytes());
                    }
                }
                "fill" => {
                    fill = Some(match member {
                        Some("forwards") => 1,
                        Some("backwards") => 2,
                        Some("both") => 3,
                        _ => 0,
                    })
                }
                "direction" => {
                    flags |= match member {
                        Some("reverse") => 1,
                        Some("alternate") => 2,
                        Some("alternate_reverse") => 3,
                        _ => 0,
                    } << ROM_MOTION_DIRECTION_SHIFT
                }
                "reduced_motion" if member == Some("keep") => flags |= ROM_MOTION_KEEP,
                "iterations" if member == Some("infinite") => flags |= ROM_MOTION_INFINITE,
                "mode" if d == D::Flip && member == Some("scale") => flags |= ROM_MOTION_FLIP_SCALE,
                "phase" => {
                    flags |= match member {
                        Some("enter") => ROM_MOTION_ENTER,
                        Some("exit") => ROM_MOTION_EXIT,
                        _ => 0,
                    }
                }
                _ => {}
            }
            let number = match value.kind {
                E::Constant(Constant::Bits(bits))
                    if matches!(
                        value.ty,
                        TY_DURATION_ID | TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID
                    ) =>
                {
                    Some(if value.ty == TY_INT_ID {
                        (bits as i64) as f32
                    } else {
                        f64::from_bits(bits) as f32
                    })
                }
                _ => None,
            };
            let dag = self.bind(rec, &format!("@{key}:{field}"), value, None)?;
            if let Some(n) = ["duration", "delay", "iterations", "curve", "restart"]
                .iter()
                .position(|&f| f == field)
            {
                if let Some(slot) = refs.get_mut(n) {
                    *slot = dag;
                }
                if let Some(dst) = timing.get_mut(n)
                    && let Some(v) = number
                {
                    *dst = v;
                }
            }
        }
        self.end(payload)?;
        self.end(idx)?;
        if let Some(index) = wrap {
            self.end(index)?;
        }
        if is_mod {
            if !duration_present || (d == D::Animation && !track_present) {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
            verify_mod_motion_timing(
                timing[0],
                timing[1],
                timing[2],
                flags & ROM_MOTION_EXIT != 0,
                flags & ROM_MOTION_INFINITE != 0,
                flags & ROM_MOTION_KEEP != 0,
            )?;
        }
        flags |= fill.unwrap_or(match flags & (ROM_MOTION_ENTER | ROM_MOTION_EXIT) {
            ROM_MOTION_ENTER => 2,
            ROM_MOTION_EXIT => 1,
            _ => 0,
        }) << ROM_MOTION_FILL_SHIFT;
        let bytes = &mut self.image.tracks;
        words(bytes, timing.map(f32::to_bits));
        halves(bytes, [flags, self.id]);
        bytes.extend(hash.to_le_bytes());
        halves(bytes, [frames, 0]);
        words(bytes, [count(idx)?]);
        words(bytes, refs);
        Ok(())
    }
}

#[test]
fn shared_dag_strings_recheck_null_in_required_positions() {
    let null = Expr::new(TY_NULL_LITERAL, E::Constant(Constant::Bits(0)));
    let expr = Expr::new(
        TY_STRING_ID,
        E::Coalesce {
            left: null.clone(),
            right: null,
        },
    );
    assert!(!collect_static_strings(&expr, &mut BTreeSet::new(), false));
}
