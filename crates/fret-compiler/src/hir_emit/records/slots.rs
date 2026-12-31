//! Forwarded declarations, export groups, slot arguments and fills.

use super::*;

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn export_group(
        &mut self,
        block: Block,
        node: Option<&NodeContext<'_>>,
    ) -> Result<()> {
        let b = self.body;
        for s in b.block(block).ok_or(INVALID)? {
            let HirStmt::Forward(h) = *s else {
                return Err(INVALID);
            };
            self.forward(h, node).await?;
        }
        Ok(())
    }
}

impl Owner<'_, '_> {
    pub(super) fn forward_value(&mut self, e: ExprId, hint: Option<u16>) -> Result<Expr> {
        let b = self.body;
        let (mut e, mut hint) = (e, hint);
        let mut pending = Vec::new();
        while let Some(&HirExpr::Binary {
            op: BinaryOp::Coalesce,
            lhs,
            rhs,
        }) = b.exprs().get(sema::unwrap_group(b, e))
        {
            let yes = self.expr(lhs, hint)?;
            let mut base = &yes;
            while let E::Field { receiver, .. } = &base.kind {
                base = receiver;
            }
            let E::Load { a, .. } = base.kind else {
                return Err(INVALID);
            };
            hint = Some(yes.ty);
            pending.push((a, yes));
            e = rhs;
        }
        let mut value = self.expr(e, hint)?;
        while let Some((a, yes)) = pending.pop() {
            let provided = Expr::new(
                TY_BOOL_ID,
                E::Load {
                    opcode: OP_IS_PROVIDED,
                    a,
                    b: 0,
                },
            );
            value = expression::branch(provided, yes, value);
        }
        Ok(value)
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn forward(
        &mut self,
        h: Handle<Forward>,
        node: Option<&NodeContext<'_>>,
    ) -> Result<()> {
        let tag = node.map(|n| n.0);
        let b = self.body;
        let f = b.forwards().get(h).ok_or(INVALID)?;
        let inner = f.inner.and_then(|n| b.text(n));
        let outer = f.effective_outer.and_then(|n| b.text(n));
        match f.kind {
            ForwardKind::Part => {
                let r = self.start(Tag::ExportPart, outer);
                self.rec_mut(r)?.flags = 1;
                self.rec_mut(r)?
                    .symbols
                    .push((0, inner.ok_or(INVALID)?.to_owned()));
                self.rec_mut(r)?.payload.push(0);
                if let Some(caps) = f.caps {
                    let cap = caps
                        .get(b.caps().values())
                        .and_then(|c| c.first())
                        .and_then(|c| b.text(c.name));
                    self.start(Tag::TypeArgs, cap);
                }
                self.end(r)
            }
            ForwardKind::Slot => {
                let r = self.start(Tag::FillSlot, inner);
                let old = self.locals.clone();
                if f.has_binder_list {
                    self.fill_args(f.payload, r, inner, tag)?;
                }
                let fields = if f.has_binder_list {
                    Vec::new()
                } else {
                    tag.and_then(|tag| self.resolver.universe.resolve(self.origin.file, tag))
                        .and_then(|c| {
                            self.image
                                .slot_fields
                                .get(&(c.owner, inner.unwrap_or_default().to_owned()))
                        })
                        .cloned()
                        .unwrap_or_default()
                };
                let mut args = Vec::new();
                for (i, (_, ty)) in fields.into_iter().enumerate() {
                    let slot = self.image.next_slot;
                    self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
                    let arg = self.start(Tag::FillArg, None);
                    self.rec_mut(arg)?
                        .payload
                        .extend([count(i)?, u32::from(slot)]);
                    args.push(Expr::new(
                        ty,
                        E::Load {
                            opcode: OP_LOAD_PARAM,
                            a: slot,
                            b: 0,
                        },
                    ));
                }
                let slot = self.start(Tag::Slot, outer);
                let payload = nested(b, f.payload, Control::Scope).unwrap_or(f.payload);
                if nested(b, payload, Control::Payload(true)).is_ok() {
                    self.slot_args(payload, outer)?;
                } else if !args.is_empty() {
                    let head = self.start(Tag::SlotArgs, None);
                    for (i, value) in args.into_iter().enumerate() {
                        let rec = self.start(Tag::SlotHeadArg, None);
                        self.bind(rec, "slot", value, Some(short(i)?))?;
                    }
                    self.end(head)?;
                }
                if let Ok(body) = nested(b, payload, Control::Scope) {
                    self.block(body, Tag::Body, None).await?;
                }
                self.rec_mut(r)?.flags = ROM_FILL_RELAY;
                self.locals = old;
                self.end(slot)?;
                self.end(r)
            }
            ForwardKind::Event => {
                let r = self.start(Tag::On, inner);
                let signature = tag
                    .and_then(|tag| self.resolver.universe.resolve(self.origin.file, tag))
                    .and_then(|c| {
                        self.image
                            .call_event(c.owner, node.and_then(|n| n.3.callee_rank), inner?)
                    })
                    .or_else(|| self.image.events.get(&(self.origin, outer?.to_owned())))
                    .cloned()
                    .unwrap_or_default();
                let mut args = Vec::new();
                for (i, (key, ty)) in signature.into_iter().enumerate() {
                    let arg = self.start(Tag::BindField, None);
                    let slot = self.image.next_slot;
                    self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
                    self.rec_mut(arg)?
                        .payload
                        .extend([count(i)?, u32::from(slot)]);
                    args.push((
                        key,
                        Expr::new(
                            ty,
                            E::Load {
                                opcode: OP_LOAD_PARAM,
                                a: slot,
                                b: 0,
                            },
                        ),
                    ));
                }
                let body = self.start(Tag::Handler, None);
                let emit = self.start(Tag::EmitOp, outer);
                self.rec_mut(emit)?.flags =
                    u16::from(args.first().is_some_and(|(k, _)| k.is_some())) << 1;
                for (i, (key, v)) in args.into_iter().enumerate() {
                    let dag = self.bind(emit, outer.ok_or(INVALID)?, v, Some(short(i)?))?;
                    if let Some(key) = key {
                        self.rec_mut(emit)?.symbols.push((i * 3 + 2, key));
                    }
                    self.rec_mut(emit)?
                        .payload
                        .extend([dag, count(i)?, u32::MAX]);
                }
                self.end(body)?;
                self.end(r)
            }
        }
    }

    pub(super) async fn fill(&mut self, block: Block, tag: Option<&str>) -> Result<()> {
        let b = self.body;
        let name = b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(k) | HirStmt::Binder(k) => b.text(k),
                _ => None,
            });
        let r = self.start(Tag::FillSlot, name);
        let outer = self.locals.clone();
        self.fill_args(block, r, name, tag)?;
        self.block(nested(b, block, Control::Scope)?, Tag::Body, None)
            .await?;
        self.locals = outer;
        self.end(r)
    }
}

impl Owner<'_, '_> {
    fn fill_args(
        &mut self,
        block: Block,
        r: usize,
        name: Option<&str>,
        tag: Option<&str>,
    ) -> Result<()> {
        let b = self.body;
        let mut position = 0usize;
        for s in b.block(block).ok_or(INVALID)? {
            let HirStmt::Control(Control::Bind(relay), args) = *s else {
                continue;
            };
            let mut field = None;
            let mut binder = None;
            for part in b.block(args).ok_or(INVALID)? {
                match *part {
                    HirStmt::Label(k) => field = b.text(k),
                    HirStmt::Binder(k) => binder = b.text(k),
                    _ => {}
                }
            }
            let arg = self.start(Tag::FillArg, field);
            if relay {
                self.rec_mut(r)?.flags = ROM_FILL_RELAY;
                continue;
            }
            if let Some(n) = binder {
                self.start(Tag::LocalBind, Some(n));
                self.end(arg)?;
                {
                    let target = self
                        .resolver
                        .universe
                        .resolve(self.origin.file, tag.ok_or(INVALID)?)
                        .ok_or(INVALID)?;
                    let fields = self
                        .image
                        .slot_fields
                        .get(&(target.owner, name.unwrap_or_default().to_owned()))
                        .ok_or(INVALID)?;
                    let index = if let Some(key) = field {
                        fields
                            .iter()
                            .position(|f| f.0.as_deref() == Some(key))
                            .ok_or(INVALID)?
                    } else {
                        position
                    };
                    let ty = fields.get(index).ok_or(INVALID)?.1;
                    let slot = self.image.next_slot;
                    self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
                    self.rec_mut(arg)?
                        .payload
                        .extend([count(index)?, u32::from(slot)]);
                    self.locals.insert(
                        n.to_owned(),
                        Expr::new(
                            ty,
                            E::Load {
                                opcode: OP_LOAD_PARAM,
                                a: slot,
                                b: 0,
                            },
                        ),
                    );
                }
            }
            position += 1;
        }
        Ok(())
    }
    fn slot_args(&mut self, contract: Block, name: Option<&str>) -> Result<()> {
        let b = self.body;
        let mut fields = Vec::new();
        let args = self.start(Tag::SlotArgs, None);
        let body = nested(b, contract, Control::Payload(true))?;
        for s in b.block(body).ok_or(INVALID)? {
            let HirStmt::Control(Control::Payload(false), arg) = *s else {
                return Err(INVALID);
            };
            let mut label = None;
            let mut expr = None;
            for part in b.block(arg).ok_or(INVALID)? {
                match *part {
                    HirStmt::Binder(k) | HirStmt::Label(k) => label = b.text(k),
                    HirStmt::Expr(e) => expr = Some(e),
                    _ => {}
                }
            }
            let rec = self.start(Tag::SlotHeadArg, label);
            if let Some(&HirExpr::HandleRef(k)) = expr.and_then(|e| b.exprs().get(e)) {
                self.rec_mut(rec)?.handle = b.text(k).map(str::to_owned);
            }
            if !matches!(label, Some("anchor" | "part" | "handle"))
                && let Some(e) = expr
            {
                let v = self.expr(e, None)?;
                let index = short(fields.len())?;
                fields.push((label.map(str::to_owned), v.ty));
                self.bind(rec, "slot", v, Some(index))?;
            }
        }
        self.end(args)?;
        self.image
            .slot_fields
            .insert((self.origin, name.unwrap_or_default().to_owned()), fields);
        Ok(())
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn slot(&mut self, id: SlotId) -> Result<()> {
        let b = self.body;
        let slot = b.slots().get(id).ok_or(INVALID)?;
        let r = self.start(Tag::Slot, slot.name.and_then(|s| b.text(s)));
        if slot.has_argument_list {
            self.slot_args(slot.contract, slot.name.and_then(|k| b.text(k)))?;
        }
        if slot.has_fallback {
            self.block(nested(b, slot.contract, Control::Scope)?, Tag::Body, None)
                .await?;
        }
        self.end(r)
    }
}
