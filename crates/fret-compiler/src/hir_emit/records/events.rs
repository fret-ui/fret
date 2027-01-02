//! Event signatures, deferred native handlers, mutations and action payloads.

use super::*;

impl Owner<'_, '_> {
    pub(super) fn export_events(&mut self) -> Result<()> {
        let b = self.body;
        // Native wrappers look up the exported event on the component body
        // before linking its handler to the inner controller.
        let exported = b
            .forwards()
            .values()
            .iter()
            .filter(|f| f.kind == ForwardKind::Event)
            .filter_map(|f| f.effective_outer.and_then(|k| b.text(k)))
            .collect::<BTreeSet<_>>();
        for name in exported {
            let fields = self
                .image
                .events
                .get(&(self.origin, name.to_owned()))
                .cloned()
                .ok_or(INVALID)?;
            let record = self.start(Tag::Event, Some(name));
            for (key, ty) in fields {
                self.event_field(record, key.as_deref(), ty)?;
            }
        }
        Ok(())
    }
}

// Native event types depend on all body properties. Check handlers last,
// then restore their lexical record positions without reordering the DAG.
impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn delayed_handlers(
        &mut self,
        delayed: Vec<DelayedHandler>,
        node: &Option<NodeContext<'_>>,
    ) -> Result<()> {
        let outer = self.locals.clone();
        let mut offset = 0usize;
        for (at, block, env, track_start) in delayed {
            self.locals = env;
            let at = at.checked_add(offset).ok_or(CAP)?;
            let begin = self.records.len();
            self.on(block, node.as_ref()).await?;
            let len = self.records.len().checked_sub(begin).ok_or(INVALID)?;
            for (i, rec) in self
                .records
                .get_mut(at..)
                .ok_or(INVALID)?
                .iter_mut()
                .enumerate()
            {
                let indices: &[usize] = match rec.tag {
                    Tag::IfNode | Tag::IfHandler => &[1, 2],
                    Tag::NodeArm | Tag::HandlerArm => &[1],
                    Tag::ForNode => &[2],
                    _ => &[],
                };
                for &field in indices {
                    let target = rec.payload.get_mut(field).ok_or(INVALID)?;
                    if *target != u32::MAX {
                        *target = if i + at < begin {
                            target.checked_add(count(len)?)
                        } else {
                            target.checked_sub(count(begin.checked_sub(at).ok_or(INVALID)?)?)
                        }
                        .ok_or(CAP)?;
                    }
                }
            }
            let owner_id = self.id;
            let (tracks, rem) = self
                .image
                .tracks
                .get_mut(track_start..)
                .ok_or(INVALID)?
                .as_chunks_mut::<52>();
            if !rem.is_empty() {
                return Err(INVALID);
            }
            for track in tracks {
                if u16::from_le_bytes([track[14], track[15]]) == owner_id {
                    let pos = u32::from_le_bytes([track[28], track[29], track[30], track[31]]);
                    let updated = pos.checked_add(count(len)?).ok_or(CAP)?;
                    track
                        .get_mut(28..32)
                        .ok_or(INVALID)?
                        .copy_from_slice(&updated.to_le_bytes());
                }
            }
            self.records.get_mut(at..).ok_or(INVALID)?.rotate_right(len);
            offset = offset.checked_add(len).ok_or(CAP)?;
        }
        self.locals = outer;
        Ok(())
    }
}

impl Owner<'_, '_> {
    fn wrapped_controller(&self) -> Option<Controller> {
        self.image
            .controllers
            .get(&self.origin)
            .and_then(|p| Controller::for_tag(p))
            .or_else(|| {
                self.body.stmts().iter().find_map(|s| match *s {
                    HirStmt::Wraps(e, _) => {
                        Controller::for_tag(&sema::body_path_string(self.body, e)?)
                    }
                    _ => None,
                })
            })
    }

    fn wire_key_type(&self, nodes: &[NodeId]) -> Option<u16> {
        nodes.iter().find_map(|&id| {
            let node = self.body.nodes().get(id)?;
            let [primary, fallback] = sema::component::structure::event_keys(self.body, node);
            if let Some(expr) = primary {
                let ty = self.checked_key_expr_ty(expr)?;
                if ty != TY_NULL_LITERAL {
                    return Some(ty & !NULLABLE_TYPE_BIT);
                }
            }
            fallback
                .and_then(|expr| self.checked_key_expr_ty(expr))
                .filter(|&ty| ty != TY_NULL_LITERAL)
                .map(|ty| ty & !NULLABLE_TYPE_BIT)
        })
    }

    fn checked_key_expr_ty(&self, e: ExprId) -> Option<u16> {
        let e = sema::unwrap_group(self.body, e);
        let typed = self.image.typed.get(&self.origin)?;
        let id = typed.expr_type(e)?;
        let nullable = typed.types.is_option(id);
        let base_ty = match typed.types.get(typed.types.strip_option(id)) {
            sema::TypeKind::Primitive(p) => p.abi(),
            sema::TypeKind::TypeParam { name, .. } => {
                let subst_id = self.image.substitutions.get(&self.origin)?.get(name)?;
                *self.image.projected.get(subst_id)?
            }
            _ => return None,
        };
        Some(if nullable {
            base_ty | NULLABLE_TYPE_BIT
        } else {
            base_ty
        })
    }

    /// Resolve native controller event signature.
    fn native_event_signature(
        &mut self,
        controller: Controller,
        event: &str,
        values: &BTreeMap<String, u32>,
        children: Option<Block>,
        bind_fields: &[(Option<&str>, bool)],
    ) -> Result<Option<Payload>> {
        use Controller::*;
        let expr_of = |key: &str| {
            values
                .get(key)
                .and_then(|&dag| self.image.dags.get(dag as usize))
                .map(|d| &d.root)
        };
        let value_exprs = [expr_of("value"), expr_of("default_value")];
        let value_ty = value_exprs
            .into_iter()
            .flatten()
            .map(|e| e.ty)
            .find(|&ty| ty != TY_NULL_LITERAL);

        let bool_mode = |key: &str, default: bool| -> Option<bool> {
            let Some(e) = expr_of(key) else {
                return Some(default);
            };
            match e.kind {
                E::Constant(Constant::Bits(bits)) if e.ty == TY_BOOL_ID => Some(bits != 0),
                E::Constant(Constant::String(ref name)) => match name.as_str() {
                    "multiple" => Some(true),
                    "single" | "none" => Some(false),
                    _ => None,
                },
                E::Constant(Constant::Bits(bits)) if e.ty == TY_U64_ID => {
                    if bits == blake3_64(b"multiple") {
                        Some(true)
                    } else if bits == blake3_64(b"single") || bits == blake3_64(b"none") {
                        Some(false)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };

        let wires = sema::component::structure::event_wires(
            self.resolver.universe,
            self.origin.file,
            self.body,
            children,
            controller,
        );
        let item_key = self.wire_key_type(&wires.items);
        let list_key = self.wire_key_type(&wires.containers);
        let key_from_val =
            value_ty.map(|ty| self.image.types.list_elem(ty).unwrap_or(ty) & !NULLABLE_TYPE_BIT);
        let row_key = item_key
            .or(key_from_val)
            .or(list_key)
            .or_else(|| {
                (controller == Sortable)
                    .then(|| {
                        expr_of("preview_target")
                            .filter(|e| e.ty != TY_NULL_LITERAL)
                            .map(|e| {
                                self.image.types.list_elem(e.ty).unwrap_or(e.ty)
                                    & !NULLABLE_TYPE_BIT
                            })
                    })
                    .flatten()
            })
            .or_else(|| {
                (controller == CommandPalette
                    && self
                        .body
                        .stmts()
                        .iter()
                        .any(|s| matches!(s, HirStmt::Wraps(..)))
                    && !self.body.slots().is_empty())
                .then_some(TY_U64_ID)
            })
            .unwrap_or(TY_U64_ID);
        let optional_key = row_key | NULLABLE_TYPE_BIT;
        let container_key = list_key.unwrap_or(row_key) | NULLABLE_TYPE_BIT;
        let selected_key = if value_ty == Some(row_key) {
            row_key
        } else {
            optional_key
        };
        let multiple = if controller == TreeView {
            bool_mode("selection_mode", false)
        } else {
            bool_mode("multiple", false).or_else(|| {
                (controller == ToggleGroup)
                    .then(|| value_ty.map(|ty| self.image.types.list_elem(ty).is_some()))
                    .flatten()
            })
        };
        let integer = bool_mode("integer", false);
        let allow_empty = bool_mode("allow_empty", controller == ToggleGroup) != Some(false)
            || value_exprs
                .into_iter()
                .flatten()
                .any(|e| e.ty & NULLABLE_TYPE_BIT != 0);
        let slider_list = if controller == Slider {
            if wires.thumbs >= 2
                || value_ty.is_some_and(|t| self.image.types.list_elem(t).is_some())
            {
                Some(true)
            } else {
                Some(false)
            }
        } else {
            None
        };

        let mut list = |elem: u16| self.image.types.list(elem).map_err(|_| CAP);
        let value_or = |default: u16| value_ty.unwrap_or(default);

        let args: Vec<(&str, u16)> = match (controller, event) {
            (Tabs, "close") => vec![("key", row_key)],
            (TreeView, "rename") => vec![("key", row_key), ("label", TY_STRING_ID)],
            (TreeView, "activate") => vec![("key", row_key)],
            (TreeView, "expand") => vec![("key", row_key), ("expanded", TY_BOOL_ID)],
            (TreeView, "toggle") => vec![("key", row_key), ("checked", TY_BOOL_ID)],
            (TreeView, "delete") => vec![("keys", list(row_key)?)],
            (TreeView, "drop")
                if bind_fields.len() > 3
                    || bind_fields.iter().any(|(k, _)| {
                        matches!(*k, Some("external" | "kind" | "handles" | "text"))
                    }) =>
            {
                vec![
                    ("external", TY_BOOL_ID),
                    ("kind", TY_U64_ID),
                    ("handles", list(TY_U64_ID)?),
                    ("text", TY_STRING_ID | NULLABLE_TYPE_BIT),
                    ("target", row_key),
                    ("zone", TY_STRING_ID),
                ]
            }
            (TreeView, "drop") => vec![
                ("sources", list(row_key)?),
                ("target", row_key),
                ("zone", TY_STRING_ID),
            ],
            (TreeView | Listbox | Select | Combobox | ToggleGroup, "change" | "select") => {
                match multiple {
                    Some(true) => vec![("keys", list(row_key)?)],
                    Some(false) if controller == ToggleGroup && allow_empty => {
                        vec![("key", optional_key)]
                    }
                    Some(false) => vec![("key", selected_key)],
                    None if controller == ToggleGroup => return Err(INVALID),
                    None => return Ok(None),
                }
            }
            (Accordion, "change") if multiple.is_none() && value_ty.is_some() => {
                vec![("value", value_or(TY_NULL_LITERAL))]
            }
            (Accordion, "change") => match multiple {
                Some(true) => vec![("keys", list(row_key)?)],
                Some(false) => vec![("key", optional_key)],
                None => return Ok(None),
            },
            (CheckboxGroup, "change") => vec![("keys", list(row_key)?)],
            (Tabs | RadioGroup, "change") => vec![("key", selected_key)],
            (Menu | MenuItem | MenuBar | CommandPalette, "select") => vec![("key", optional_key)],
            (SlotTransfer, "pickup" | "cancel" | "quick_transfer" | "split_transfer") => {
                vec![("key", row_key)]
            }
            (SlotTransfer, "transfer" | "preview") => vec![("from", row_key), ("to", row_key)],
            (Sortable, "drag_start" | "cancel") => vec![
                ("key", row_key),
                ("container", container_key),
                ("index", TY_INT_ID),
            ],
            (Sortable, "drag_over" | "reorder") => vec![
                ("key", row_key),
                ("from_container", container_key),
                ("to_container", container_key),
                ("from_index", TY_INT_ID),
                ("to_index", TY_INT_ID),
                ("edge", TY_STRING_ID),
            ],
            (Overlay | HoverOverlay | EdgeOverlay | Menu | CommandPalette, "dismiss")
            | (CommandPalette, "back")
            | (InputCapture, "cancel")
            | (Button | HoldButton, "press")
            | (Typewriter, "complete" | "advance")
            | (Form, "submit" | "reset") => vec![],
            (
                Overlay | HoverOverlay | EdgeOverlay | Menu | Collapsible | Select | Combobox
                | Autocomplete | CommandPalette,
                "open_change",
            ) => vec![("open", TY_BOOL_ID)],
            (CommandPalette, "query_change") => vec![("query", TY_STRING_ID)],
            (EdgeOverlay, "active_snap_point_change") => {
                vec![("active_snap_point", TY_NUMBER_ID)]
            }
            (Toggle | Checkbox | MenuItemCheckbox | MenuItemRadio, "change") => {
                vec![("value", value_or(TY_BOOL_ID | NULLABLE_TYPE_BIT))]
            }
            (Rating, "change") => vec![("value", TY_NUMBER_ID)],
            (Switch, "change") => vec![("value", TY_BOOL_ID)],
            (TextEdit | PinInput | RadialMenu | InputCapture, "change") => {
                vec![("value", TY_STRING_ID)]
            }
            (Autocomplete | Field, "change") => vec![("value", value_or(TY_STRING_ID))],
            (PinInput, "complete") | (Combobox, "create") => vec![("value", TY_STRING_ID)],
            (Slider, "change") => vec![(
                "value",
                match slider_list {
                    Some(true) => list(TY_NUMBER_ID)?,
                    Some(false) => TY_NUMBER_ID,
                    None => return Ok(None),
                },
            )],
            (DragNumber, "change") => {
                let mut ty = match integer {
                    Some(true) => TY_INT_ID,
                    Some(false) => TY_NUMBER_ID,
                    None => return Ok(None),
                };
                if allow_empty {
                    ty |= NULLABLE_TYPE_BIT;
                }
                vec![("value", ty)]
            }
            (ScrollBar | SplitPane, "change") => vec![("value", TY_NUMBER_ID)],
            (ResizablePanelGroup, "change") => vec![("value", value_or(TY_NULL_LITERAL))],
            (Carousel, "change") => vec![("page", TY_INT_ID)],
            (ToastViewport, "expanded_change") => vec![("expanded", TY_BOOL_ID)],
            _ => return Ok(None),
        };
        Ok(Some(
            args.into_iter()
                .map(|(k, ty)| (Some(k.to_owned()), ty))
                .collect(),
        ))
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    pub(super) async fn on(&mut self, block: Block, node: Option<&NodeContext<'_>>) -> Result<()> {
        let b = self.body;
        let name = b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(k) | HirStmt::Binder(k) => b.text(k),
                _ => None,
            });
        let outer = self.locals.clone();
        let mut position = 0;
        let r = self.start(Tag::On, name);
        self.start(Tag::EventKey, None);

        let event = name.ok_or(INVALID)?;
        let tag = node.map(|n| n.0);
        let callee = tag
            .and_then(|tag| self.resolver.universe.resolve(self.origin.file, tag))
            .filter(|sym| sym.kind == ItemKind::Component);
        let is_native = callee.is_none();

        let bind_fields: Vec<(Option<&str>, bool)> = b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .filter_map(|stmt| {
                let HirStmt::Control(Control::Bind(rest), args) = *stmt else {
                    return None;
                };
                if rest {
                    return None;
                }
                let field = b.block(args)?.iter().find_map(|part| match *part {
                    HirStmt::Label(k) => b.text(k),
                    _ => None,
                });
                Some((field, rest))
            })
            .collect();

        let signature: Option<Payload> = if bind_fields.is_empty() {
            None
        } else if let Some(c) = callee {
            self.image
                .call_event(c.owner, node.and_then(|n| n.3.callee_rank), event)
                .cloned()
        } else if let Some(event) = tag
            .and_then(|tag| self.resolver.universe.control(self.origin.file, tag))
            .and_then(|c| c.events.iter().find(|e| e.key == event))
        {
            Some(
                event
                    .payload
                    .fields()
                    .into_iter()
                    .map(|(name, t)| Ok((name.map(str::to_owned), t.abi().ok_or(INVALID)?)))
                    .collect::<Result<Payload>>()?,
            )
        } else if let Some(controller) = tag
            .and_then(Controller::for_node_tag)
            .or_else(|| self.wrapped_controller())
        {
            let empty = BTreeMap::new();
            let values = node.map_or(&empty, |n| &*n.1);
            let children = node.and_then(|n| n.2);
            self.native_event_signature(controller, event, values, children, &bind_fields)?
        } else {
            None
        };

        for &stmt in b.block(block).ok_or(INVALID)? {
            match stmt {
                HirStmt::Label(_) => {}
                HirStmt::Control(Control::Bind(rest), args) => {
                    let mut field = None;
                    let mut binder = None;
                    for part in b.block(args).ok_or(INVALID)? {
                        match *part {
                            HirStmt::Label(k) => field = b.text(k),
                            HirStmt::Binder(k) => binder = b.text(k),
                            _ => {}
                        }
                    }
                    let (index, key, ty) = if let Some(fields) = &signature {
                        let idx = if let Some(k) = field {
                            fields
                                .iter()
                                .position(|f| f.0.as_deref() == Some(k))
                                .ok_or(INVALID)?
                        } else {
                            position
                        };
                        let (sig_name, ty) = fields.get(idx).ok_or(INVALID)?;
                        let bind_key = if is_native {
                            sig_name.as_deref()
                        } else {
                            field
                        };
                        (idx, bind_key, *ty)
                    } else {
                        (position, field, TY_INT_ID)
                    };
                    let arg = self.start(Tag::BindField, key);
                    if !rest && let Some(n) = binder {
                        self.start(Tag::LocalBind, Some(n));
                        self.end(arg)?;
                        if n != "_" {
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
                HirStmt::Control(Control::Handler, body) => {
                    self.block(body, Tag::Handler, None).await?
                }
                HirStmt::Control(Control::Match, block) => self.match_node(block, true).await?,
                HirStmt::Control(Control::Set, s) => self.set(s)?,
                HirStmt::Control(Control::Emit, fields) => self.emit(fields)?,
                HirStmt::Control(Control::WriteIntent, fields) => self.write_intent(fields)?,
                _ => return Err(INVALID),
            }
        }
        self.locals = outer;
        self.end(r)
    }
}

impl Owner<'_, '_> {
    fn resolve_place(&self, name: &str) -> Result<Expr> {
        self.locals
            .get(name)
            .or_else(|| {
                let sym = self.resolver.universe.resolve(self.origin.file, name)?;
                self.image.globals.get(&(sym.owner, sym.bus_member.clone()))
            })
            .cloned()
            .ok_or(INVALID)
    }

    // The assignment hint is the projected type, not the root list or record.
    pub(super) fn writable(&mut self, place: Block) -> Result<(usize, Expr)> {
        let b = self.body;
        let name = target(b, place).ok_or(INVALID)?;
        let mut value = self.resolve_place(&name)?;
        let w = self.start(Tag::Writable, Some(&name));
        for &stmt in b.block(place).ok_or(INVALID)? {
            match stmt {
                HirStmt::Control(Control::Index, block) => {
                    self.start(Tag::PlaceIndex, None);
                    let index = self.expr(block_expr(b, block)?, None)?;
                    let ty = self.image.types.list_elem(value.ty).ok_or(INVALID)?;
                    value = Expr::new(
                        ty,
                        E::Index {
                            receiver: value,
                            index,
                            optional: false,
                        },
                    );
                }
                HirStmt::Control(Control::Field, block) => {
                    let name = block_modifier(b, block).ok_or(INVALID)?;
                    self.start(Tag::PlaceField, Some(name));
                    for field in name.split('.') {
                        let (index, ty) = self.image.types.field(value.ty, field).ok_or(INVALID)?;
                        value = Expr::new(
                            ty,
                            E::Field {
                                receiver: value,
                                index,
                                optional: false,
                            },
                        );
                    }
                }
                HirStmt::Expr(_) | HirStmt::Label(_) | HirStmt::Binder(_) => (),
                _ => return Err(INVALID),
            }
        }
        self.end(w)?;
        Ok((w, value))
    }

    pub(super) fn set(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let [HirStmt::Control(Control::Place, place), HirStmt::Expr(e)] =
            *b.block(block).ok_or(INVALID)?
        else {
            return Err(INVALID);
        };
        let r = self.start(Tag::SetOp, None);
        let (w, place_target) = self.writable(place)?;
        let v = self.expr(e, Some(place_target.ty))?;
        let dst = self.bind(w, "place", place_target, None)?;
        let src = self.bind(r, "set", v, None)?;
        self.rec_mut(r)?.payload.extend([src, dst]);
        self.end(r)
    }

    fn event_field(&mut self, index: usize, key: Option<&str>, ty: u16) -> Result<()> {
        let record = self.rec_mut(index)?;
        if let Some(key) = key {
            record.symbols.push((record.payload.len(), key.to_owned()));
        }
        record.payload.push(u32::MAX);
        record.type_patches.push((record.payload.len(), ty));
        record.payload.push(0);
        Ok(())
    }

    pub(super) fn event(&mut self, fields: Block) -> Result<()> {
        let b = self.body;
        let name = target(b, fields).ok_or(INVALID)?;
        let r = self.start(Tag::Event, Some(&name));
        let fields = self
            .image
            .events
            .get(&(self.origin, name))
            .ok_or(INVALID)?
            .clone();
        if fields.is_empty() {
            return Ok(());
        }
        self.start(Tag::PayloadDecl, None);
        for (k, t) in &fields {
            if let Some(key) = k {
                self.start(Tag::PayloadField, Some(key));
            }
            self.event_field(r, k.as_deref(), *t)?;
        }
        self.end(r + 1)?;
        self.end(r)
    }

    pub(super) fn write_intent(&mut self, fields: Block) -> Result<()> {
        let b = self.body;
        let r = self.start(Tag::EmitOp, None);
        self.rec_mut(r)?.flags = 1;
        let t = self.start(Tag::ChannelTarget, None);
        let mut dest = Vec::new();
        let mut ty = None;
        for item in b
            .block(nested(b, fields, Control::Targets)?)
            .ok_or(INVALID)?
        {
            let HirStmt::Control(Control::Place, path) = *item else {
                return Err(INVALID);
            };
            let (w, place) = self.writable(path)?;
            ty = Some(place.ty);
            dest.push(self.bind(w, "place", place, None)?);
            let index = *self.rec(w)?.refs.first().ok_or(INVALID)?;
            self.rec_mut(t)?.refs.push(index);
        }
        self.end(t)?;
        let e = b
            .block(fields)
            .ok_or(INVALID)?
            .iter()
            .find_map(|s| {
                if let HirStmt::Expr(e) = *s {
                    Some(e)
                } else {
                    None
                }
            })
            .ok_or(INVALID)?;
        let value = self.expr(e, ty)?;
        let src = self.bind(r, "write_intent", value, None)?;
        self.rec_mut(r)?.payload.push(src);
        self.rec_mut(r)?.payload.extend(dest);
        self.end(r)
    }

    pub(super) fn emit(&mut self, fields: Block) -> Result<()> {
        let b = self.body;
        let name = target(b, fields).ok_or(INVALID)?;
        let action = self
            .resolver
            .universe
            .resolve(self.origin.file, &name)
            .and_then(|sym| self.image.actions.get(&(sym.owner, sym.bus_member.clone())));
        let (symbol, signature) = if let Some(action) = action {
            action.clone()
        } else {
            let local = name.strip_prefix("self::").unwrap_or(&name);
            (
                name.clone(),
                self.image
                    .events
                    .get(&(self.origin, local.to_owned()))
                    .ok_or(INVALID)?
                    .clone(),
            )
        };
        let r = self.start(Tag::EmitOp, Some(&symbol));
        let mut written = BTreeSet::new();
        for s in b.block(fields).ok_or(INVALID)? {
            let HirStmt::Argument(id) = *s else { continue };
            let (key, e) = match *b.args().get(id.index()).ok_or(INVALID)? {
                HirArg::Named(k, e) => (Some(b.text(k).ok_or(INVALID)?), e),
                HirArg::Value(e) => (None, e),
                _ => return Err(INVALID),
            };
            let index = if let Some(key) = key {
                signature
                    .iter()
                    .position(|(n, _)| n.as_deref() == Some(key))
                    .ok_or(INVALID)?
            } else {
                written.len()
            };
            if !written.insert(index) {
                return Err(INVALID);
            }
            let expected = signature.get(index).ok_or(INVALID)?.1;
            let value = self.expr(e, Some(expected))?;
            let arg = self.start(Tag::Arg, key);
            let dag = self.bind(arg, &name, value, Some(short(index)?))?;
            self.image.emit_sources.push(EmitSourceSite {
                dag,
                origin: self.origin,
                expr: e,
            });
            if let Some(key) = key {
                let pos = self.rec(r)?.payload.len() + 2;
                self.rec_mut(r)?.symbols.push((pos, key.to_string()));
            }
            let field = u32::MAX;
            self.rec_mut(r)?.payload.extend([dag, count(index)?, field]);
        }
        if written.len() != signature.len() {
            let u = &self.resolver.universe;
            let span = u.snapshots.get(&self.origin.file).and_then(|snap| {
                let item = snap.item_id(self.origin.local)?;
                snap.source_map()
                    .statements(item, b)
                    .find_map(|(idx, range)| {
                        (b.stmts().get(idx) == Some(&HirStmt::Control(Control::Emit, fields)))
                            .then_some((range.start, range.end))
                    })
            });
            self.image.diagnostic = Some(CompilerDiagnostic::error(
                "E205",
                u.path(self.origin.file),
                span,
                "missing action or event payload argument",
            ));
            return Err(INVALID);
        }
        self.rec_mut(r)?.flags =
            u16::from(signature.first().is_some_and(|(n, _)| n.is_some())) << 1;
        self.end(r)
    }
}
