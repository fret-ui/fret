//! Owner headers, entry ports, parameters and context channels.

use super::*;

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn emit_owner(
        &mut self,
        name: &str,
        entries: &[String],
        public: bool,
    ) -> Result<()> {
        let owner = &mut **self;
        let skin = owner.origin.local.kind == ItemKind::Skin;
        owner.index_guards();
        let reflect_parameters = !entries.is_empty();
        let ports = if public { entries } else { &[] };
        let host_entry = !ports.is_empty();
        let first_dag = owner.image.dags.len();
        let mut param_reflections: Vec<(u16, usize, String, u16)> = Vec::new();
        let root = owner.start(
            if skin {
                Tag::Skin
            } else if owner.origin.local.kind == ItemKind::Keyframes {
                Tag::Keyframes
            } else {
                Tag::Component
            },
            Some(name),
        );
        for name in ports {
            for &stmt in owner.body.stmts() {
                let HirStmt::Declare(Declaration::Output, block) = stmt else {
                    continue;
                };
                let Some(output) = target(owner.body, block) else {
                    continue;
                };
                let ty = owner
                    .body
                    .block(block)
                    .ok_or(INVALID)?
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Type(t) => owner.image.annotations.get(&(owner.origin, t)),
                        _ => None,
                    });
                if let Some(&ty) = ty {
                    owner.image.bus.entry_ports.insert(
                        (name.clone(), output),
                        EntryPortDesc {
                            comp_name_hash: 0,
                            port_name_hash: 0,
                            type_layout_hash: owner.image.types.abi_hash(ty),
                            port_kind: EntryPortKind::Out,
                            flags: 0,
                            port_id: 0,
                        },
                    );
                }
            }
            let matching_events: Vec<(String, Payload)> = owner
                .image
                .events
                .iter()
                .filter(|((origin, _), _)| *origin == owner.origin)
                .map(|((_, event), fields)| (event.clone(), fields.clone()))
                .collect();
            for (event, fields) in matching_events {
                let ty = match fields.as_slice() {
                    [] => None,
                    [(None, t)] => Some(*t),
                    _ => Some(
                        owner
                            .image
                            .types
                            .anonymous(
                                NominalTypeKind::Struct,
                                fields
                                    .iter()
                                    .map(|(n, t)| Ok((n.clone().ok_or(INVALID)?, *t)))
                                    .collect::<Result<_>>()?,
                            )
                            .map_err(|_| CAP)?,
                    ),
                };
                owner.image.bus.entry_ports.insert(
                    (name.clone(), event),
                    EntryPortDesc {
                        comp_name_hash: 0,
                        port_name_hash: 0,
                        type_layout_hash: ty.map_or(0, |t| owner.image.types.abi_hash(t)),
                        port_kind: EntryPortKind::Event,
                        flags: 0,
                        port_id: 0,
                    },
                );
            }
        }
        owner.rec_mut(root)?.entries = if entries.is_empty() {
            owner
                .image
                .row_entries
                .get(&owner.origin)
                .cloned()
                .into_iter()
                .collect()
        } else {
            entries.to_vec()
        };
        for &stmt in self.body.block(self.body.root().fields).ok_or(INVALID)? {
            match stmt {
                HirStmt::Declare(Declaration::Parameter, block) => {
                    let type_parameters = self
                        .body
                        .block(block)
                        .unwrap_or_default()
                        .iter()
                        .all(|s| !matches!(s, HirStmt::Param(_)))
                        && !sema::resolve::extract_type_params(self.body).is_empty()
                        && self.records.len() == 1;
                    let index = self.start(
                        if type_parameters {
                            Tag::TypeParams
                        } else {
                            Tag::CompParams
                        },
                        None,
                    );
                    for &s in self.body.block(block).ok_or(INVALID)? {
                        if let HirStmt::Param(p) = s
                            && let Some((slot, pidx, pname, ty)) = self.param(p, ports, false)?
                            && reflect_parameters
                            && (crate::model::types::base(ty) >= FIRST_NOMINAL_TYPE_ID
                                || !host_entry)
                        {
                            param_reflections.push((slot, pidx, pname, ty));
                        }
                    }
                    self.end(index)?;
                }
                HirStmt::Param(p) => {
                    let _ = self.param(p, &[], skin)?;
                }
                HirStmt::Wraps(_, Some(_)) => {}
                HirStmt::Wraps(e, None) => {
                    let path = sema::body_path_string(self.body, e);
                    self.start(Tag::WrapsClause, path.as_deref());
                }
                HirStmt::Motion(Motion::Frame, block) => {
                    let b = self.body;
                    let pos = b
                        .block(block)
                        .ok_or(INVALID)?
                        .iter()
                        .find_map(|st| {
                            if let HirStmt::Modifier(k) = *st {
                                b.text(k)
                            } else {
                                None
                            }
                        })
                        .ok_or(INVALID)?;
                    let pos = match pos {
                        "from" => 0.,
                        "to" => 1.,
                        text => {
                            (text
                                .strip_suffix('%')
                                .ok_or(INVALID)?
                                .replace('_', "")
                                .parse::<f64>()
                                .map_err(|_| INVALID)?
                                / 100.) as f32
                        }
                    };
                    if !(0.0..=1.0).contains(&pos) {
                        return Err(INVALID);
                    }
                    let record = self.records.len();
                    self.block(block, Tag::Frame, None).await?;
                    let emits = self
                        .records
                        .get(record + 1..)
                        .ok_or(INVALID)?
                        .iter()
                        .any(|item| item.tag == Tag::EmitOp);
                    if emits && self.kind == DagOwnerKind::ModSkin {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                    let id = self.id;
                    self.image.frames.push((id, count(record)?, pos, emits));
                }
                HirStmt::Control(Control::Scope, block) => {
                    self.block(block, Tag::ComponentBody, None).await?
                }
                HirStmt::Skin(s) => {
                    let effects = self.body.skins().get(s).ok_or(INVALID)?.effects;
                    if self.kind == DagOwnerKind::ModSkin
                        && !sema::expr::hir_mod_track_peak(
                            self.body,
                            self.origin,
                            effects,
                            self.resolver,
                        )
                        .is_ok_and(|peak| peak <= 4)
                    {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                    self.block(effects, Tag::SkinBody, None).await?;
                }
                HirStmt::Declare(Declaration::MaxDepth, fields) => {
                    let remaining = self
                        .image
                        .max_depths
                        .get(&self.origin)
                        .and_then(|bound| bound.limit.checked_sub(1)?.checked_sub(self.depth))
                        .unwrap_or(0);
                    for stmt in self.body.block(fields).ok_or(INVALID)? {
                        if let HirStmt::Binder(k) = *stmt {
                            let key = self.body.text(k).ok_or(INVALID)?;
                            self.locals.insert(
                                key.into(),
                                Expr::new(
                                    TY_INT_ID,
                                    E::Constant(Constant::Bits(u64::from(remaining))),
                                ),
                            );
                        }
                    }
                }
                HirStmt::Visibility(_)
                | HirStmt::Binder(_)
                | HirStmt::Label(_)
                | HirStmt::Suffix(_) => {}
                _ => return Err(INVALID),
            }
        }
        if !param_reflections.is_empty() {
            let referenced: BTreeSet<u16> = self
                .image
                .dags
                .get(first_dag..)
                .unwrap_or_default()
                .iter()
                .filter(|dag| dag.owner_id == self.id)
                .flat_map(|dag| dag.root.preorder())
                .filter_map(|expr| match expr.kind {
                    E::Load {
                        opcode: OP_LOAD_PARAM,
                        a,
                        ..
                    } => Some(a),
                    _ => None,
                })
                .collect();
            for (slot, pidx, pname, ty) in param_reflections {
                if !referenced.contains(&slot) {
                    self.bind(
                        pidx,
                        &pname,
                        Expr::new(
                            ty,
                            E::Load {
                                opcode: OP_LOAD_PARAM,
                                a: slot,
                                b: 0,
                            },
                        ),
                        None,
                    )?;
                }
            }
        }
        let owner = &mut **self;
        for r in &mut owner.records {
            for (at, handle, field) in std::mem::take(&mut r.output_patches) {
                if let Some(&(slot, _)) = owner
                    .image
                    .outputs
                    .get(&(owner.origin, handle))
                    .and_then(|m| m.get(&field))
                {
                    *r.payload.get_mut(at).ok_or(INVALID)? = u32::from(slot);
                }
            }
        }
        self.end(root)
    }
}

impl Owner<'_, '_> {
    pub(in crate::hir_emit) fn context(&mut self, name: &str) -> Result<()> {
        if self.origin.local.kind == ItemKind::Keymap {
            let root = self.start(Tag::Keymap, Some(name));
            for &s in self.body.stmts() {
                if let HirStmt::Attach(id) = s {
                    self.directive(id)?;
                }
            }
            return self.end(root);
        }
        let &(slot, ty, init) = self.image.contexts.get(&self.origin).ok_or(INVALID)?;
        let tag = match self.origin.local.kind {
            ItemKind::Computed => Tag::Computed,
            ItemKind::State => Tag::State,
            _ => Tag::ContextDecl,
        };
        let root = self.start(tag, Some(name));
        if tag == Tag::State {
            self.survivor(root, name, ty, slot)?;
        }
        let value = self.expr(init.ok_or(INVALID)?, Some(ty))?;
        self.bind(root, name, value, Some(slot))?;
        Ok(())
    }

    pub(super) fn context_mask(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let key = target(b, block)
            .or_else(|| block_modifier(b, block).map(str::to_owned))
            .ok_or(INVALID)?;
        let r = self.start(Tag::ContextMask, Some(&key));
        self.bind(
            r,
            &format!("@command_mask:{key}"),
            Expr::new(TY_BOOL_ID, E::Constant(Constant::Bits(1))),
            None,
        )?;
        Ok(())
    }

    pub(super) fn channel(&mut self, block: Block, control: Control) -> Result<()> {
        let (name, local, expr) = projection::channel(self.body, block).ok_or(INVALID)?;
        let sym = self
            .resolver
            .universe
            .resolve(self.origin.file, &name)
            .ok_or(INVALID)?;
        let &(_, ty, init) = self.image.contexts.get(&sym.owner).ok_or(INVALID)?;
        let &channel = self.image.channels.get(&sym.owner).ok_or(INVALID)?;
        let (tag, flags) = match control {
            Control::Provide(op) => (
                Tag::Provide,
                match op {
                    BindOp::Value => 1,
                    BindOp::Writable => 2,
                    BindOp::Forward => 3,
                },
            ),
            Control::Consume(writable) => (Tag::Consume, u16::from(writable)),
            _ => return Err(INVALID),
        };
        let idx = self.start(tag, Some(&name));
        self.rec_mut(idx)?.flags = flags;
        self.rec_mut(idx)?.payload.push(channel.into());
        if tag == Tag::Provide {
            let value = if control == Control::Provide(BindOp::Writable) {
                self.writable(nested(self.body, block, Control::Place)?)?.1
            } else if control == Control::Provide(BindOp::Forward) {
                self.forward_value(expr.ok_or(INVALID)?, Some(ty))?
            } else {
                self.expr(expr.ok_or(INVALID)?, Some(ty))?
            };
            self.bind(idx, &name, value, None)?;
        } else {
            let slot = self.image.next_slot;
            self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
            self.rec_mut(idx)?.payload.push(slot.into());
            let default = if let Some(e) = expr {
                Some(self.expr(e, Some(ty))?)
            } else if let Some(e) = init {
                Some(self.declared_expr(sym.owner, e, ty)?)
            } else {
                None
            };
            if let Some(value) = default {
                self.bind(idx, &name, value, Some(slot))?;
            }
            self.locals.insert(
                local.unwrap_or(name),
                Expr::new(
                    ty,
                    E::Load {
                        opcode: OP_LOAD_CONTEXT,
                        a: slot,
                        b: 0,
                    },
                ),
            );
        }
        Ok(())
    }

    fn param(
        &mut self,
        p: Handle<HirParam>,
        entries: &[String],
        skin: bool,
    ) -> Result<Option<(u16, usize, String, u16)>> {
        let b = self.body;
        let p = b.params().get(p).ok_or(INVALID)?;
        let name = b.text(p.name).ok_or(INVALID)?;
        if let Some(caps) = p.caps {
            let r = self.start(Tag::Param, Some(name));
            self.rec_mut(r)?.flags = 3;
            let first = caps
                .get(b.caps().values())
                .ok_or(INVALID)?
                .first()
                .and_then(|cap| b.text(cap.name));
            self.start(Tag::TypeArgs, first);
            self.end(r)?;
            return Ok(None);
        }
        let ty = *self
            .image
            .annotations
            .get(&(self.origin, p.ty.ok_or(INVALID)?))
            .ok_or(INVALID)?;
        let slot = self.image.next_slot;
        self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
        self.params.push((slot, ty));
        let idx = self.start(if skin { Tag::SkinParam } else { Tag::Param }, Some(name));
        if !skin {
            self.rec_mut(idx)?.flags = (u16::from(p.default.is_some()) << 2)
                | match p.inout {
                    None => 0,
                    Some(crate::hir::InoutMode::Required) => 2,
                    _ => 1,
                };
            self.rec_mut(idx)?.payload.push(slot.into());
        }
        for entry in entries {
            let flags = (u8::from(
                p.default.is_none()
                    && (p.inout.is_none() || p.inout == Some(crate::hir::InoutMode::Required)),
            ) * ENTRY_PORT_FLAG_REQUIRED)
                | (u8::from(p.inout.is_some()) * ENTRY_PORT_FLAG_INOUT);
            self.image.bus.entry_ports.insert(
                (entry.clone(), name.into()),
                EntryPortDesc {
                    comp_name_hash: 0,
                    port_name_hash: 0,
                    type_layout_hash: self.image.types.abi_hash(ty),
                    port_kind: EntryPortKind::CompParam,
                    flags,
                    port_id: 0,
                },
            );
        }
        if let Some(e) = p.state_initializer.or(p.default) {
            let mut value = self.default_value(e, ty)?;
            if Some(ty) == self.image.text_style_ty
                && let Some(handle) = metrics::style_selection(&value)
            {
                value = handle;
            }
            // Preserve the declared nullable backing type separately from the
            // initializer. Null is a singleton in the expression ABI.
            if p.state_initializer.is_some() && ty & NULLABLE_TYPE_BIT != 0 {
                let rec = self.rec_mut(idx)?;
                rec.type_patches.push((rec.payload.len(), ty));
                rec.payload.push(0);
            }
            self.bind(idx, name, value, Some(slot))?;
        }
        self.locals.insert(
            name.into(),
            Expr::new(
                ty,
                E::Load {
                    opcode: OP_LOAD_PARAM,
                    a: slot,
                    b: 0,
                },
            ),
        );
        Ok(Some((slot, idx, name.to_owned(), ty)))
    }
}
