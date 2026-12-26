use super::*;

pub(super) struct Record {
    tag: Tag,
    name: Option<String>,
    handle: Option<String>,
    entry: Option<String>,
    symbols: Vec<(usize, String)>,
    flags: u16,
    size: u32,
    refs: Vec<u32>,
    payload: Vec<u32>,
}
impl Owner<'_, '_> {
    fn start(&mut self, tag: Tag, name: Option<&str>) -> usize {
        let idx = self.records.len();
        self.records.push(Record {
            tag,
            name: name.map(str::to_owned),
            handle: None,
            entry: None,
            symbols: Vec::new(),
            flags: 0,
            size: 1,
            refs: Vec::new(),
            payload: Vec::new(),
        });
        idx
    }
    fn end(&mut self, idx: usize) -> Result<()> {
        self.records[idx].size = count(self.records.len() - idx)?;
        Ok(())
    }
    fn bind(&mut self, idx: usize, name: &str, value: Expr, slot: Option<u16>) -> Result<u32> {
        let dag = count(self.image.dags.len())?;
        let role = if matches!(self.kind, DagOwnerKind::ModOverride | DagOwnerKind::ModSkin) {
            BundleRole::Mod
        } else {
            BundleRole::App
        };
        let reference = self.image.pools.binding(
            dag,
            &value,
            role,
            &CompileOptions::default().mount_profile,
        )?;
        if reference.0 != 0 {
            self.image.static_refs.insert(dag, reference);
        }
        self.image.dags.push(Dag {
            owner: self.kind,
            owner_id: self.id,
            root: value,
        });
        self.records[idx].refs.push(count(self.bindings.len())?);
        self.bindings.push(Binding {
            name: name.into(),
            dag,
            slot: slot.unwrap_or(u16::MAX),
        });
        Ok(dag)
    }
    pub(super) fn build(&mut self, name: &str, entry: bool, public: bool) -> Result<()> {
        let skin = self.origin.local.kind == ItemKind::Skin;
        let root = self.start(
            if skin {
                Tag::Skin
            } else if self.origin.local.kind == ItemKind::Keyframes {
                Tag::Keyframes
            } else {
                Tag::Component
            },
            Some(name),
        );
        if entry && public {
            for ((owner, event), fields) in &self.image.events {
                if *owner != self.origin {
                    continue;
                }
                let ty = match fields.as_slice() {
                    [] => None,
                    [(None, t)] => Some(*t),
                    _ => Some(
                        self.image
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
                self.image.bus.entry_ports.insert(
                    (name.into(), event.clone()),
                    EntryPortDesc {
                        comp_name_hash: 0,
                        port_name_hash: 0,
                        type_layout_hash: ty.map_or(0, |t| self.image.types.abi_hash(t)),
                        port_kind: EntryPortKind::Event,
                        flags: 0,
                        port_id: 0,
                    },
                );
            }
        }
        if entry {
            self.records[root].entry = Some(name.to_owned());
        } else {
            self.records[root].entry = self.image.row_entries.get(&self.origin).cloned();
        }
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
                        if let HirStmt::Param(p) = s {
                            self.param(p, (entry && public).then_some(name), false)?;
                        }
                    }
                    self.end(index)?;
                }
                HirStmt::Param(p) => self.param(p, None, skin)?,
                HirStmt::Wraps(e, _) => {
                    self.start(
                        Tag::WrapsClause,
                        sema::body_path_string(self.body, e).as_deref(),
                    );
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
                    self.image
                        .frames
                        .push((self.id, count(self.records.len())?, pos));
                    self.block(block, Tag::Frame, None)?;
                }
                HirStmt::Control(Control::Scope, block) => {
                    self.block(block, Tag::ComponentBody, None)?
                }
                HirStmt::Skin(s) => self.block(
                    self.body.skins().get(s).ok_or(INVALID)?.effects,
                    Tag::SkinBody,
                    None,
                )?,
                HirStmt::Declare(Declaration::MaxDepth, fields) => {
                    for stmt in self.body.block(fields).ok_or(INVALID)? {
                        if let HirStmt::Binder(k) = *stmt {
                            let key = self.body.text(k).ok_or(INVALID)?;
                            self.locals.insert(
                                key.into(),
                                Expr {
                                    ty: TY_INT_ID,
                                    kind: E::Constant(Constant::Bits(0)),
                                },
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
        self.end(root)
    }
    pub(super) fn context(&mut self, name: &str) -> Result<()> {
        if self.origin.local.kind == ItemKind::Keymap {
            let root = self.start(Tag::Keymap, Some(name));
            for &s in self.body.stmts() {
                if let HirStmt::Attach(id) = s {
                    self.directive(id)?;
                }
            }
            return self.end(root);
        }
        let (slot, ty, init) = self.image.contexts[&self.origin];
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
    fn channel(&mut self, block: Block, control: Control) -> Result<()> {
        let (name, local, expr) = projection::channel(self.body, block).ok_or(INVALID)?;
        let sym = self
            .resolver
            .universe
            .resolve(self.origin.file, &name)
            .ok_or(INVALID)?;
        let (_, ty, init) = self.image.contexts[&sym.owner];
        let channel = self.image.channels[&sym.owner];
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
        self.records[idx].flags = flags;
        self.records[idx].payload.push(channel.into());
        if tag == Tag::Provide {
            let value = self.expr(expr.ok_or(INVALID)?, Some(ty))?;
            self.bind(idx, &name, value, None)?;
        } else {
            let slot = self.image.next_slot;
            self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
            self.records[idx].payload.push(slot.into());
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
                Expr {
                    ty,
                    kind: E::Load {
                        opcode: OP_LOAD_CONTEXT,
                        a: slot,
                        b: 0,
                    },
                },
            );
        }
        Ok(())
    }
    fn param(&mut self, p: Handle<HirParam>, entry: Option<&str>, skin: bool) -> Result<()> {
        let b = self.body;
        let p = b.params().get(p).ok_or(INVALID)?;
        let name = b.text(p.name).ok_or(INVALID)?;
        if let Some(caps) = p.caps {
            let r = self.start(Tag::Param, Some(name));
            self.records[r].flags = 3;
            let first = caps
                .get(b.caps().values())
                .ok_or(INVALID)?
                .first()
                .and_then(|cap| b.text(cap.name));
            self.start(Tag::TypeArgs, first);
            return self.end(r);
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
            self.records[idx].flags = (u16::from(p.default.is_some()) << 2)
                | match p.inout {
                    None => 0,
                    Some(InoutMode::Required) => 2,
                    _ => 1,
                };
            self.records[idx].payload.push(slot.into());
        }
        if let Some(entry) = entry {
            let flags = (u8::from(p.default.is_none()) * ENTRY_PORT_FLAG_REQUIRED)
                | (u8::from(p.inout.is_some()) * ENTRY_PORT_FLAG_INOUT);
            self.image.bus.entry_ports.insert(
                (entry.into(), name.into()),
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
        if let Some(e) = p.default {
            let mut value = self.expr(e, Some(ty))?;
            if ty == TY_NUMBER_ID && matches!(value.ty, TY_INT_ID | TY_RATIO_ID) {
                value = crate::typecheck::tokens::fold(Expr {
                    ty,
                    kind: E::Unary {
                        opcode: OP_PURE_ARITH,
                        mode: dag::ARITH_NUMBER,
                        value: Box::new(value),
                    },
                });
            }
            self.bind(idx, name, value, Some(slot))?;
        }
        self.locals.insert(
            name.into(),
            Expr {
                ty,
                kind: E::Load {
                    opcode: OP_LOAD_PARAM,
                    a: slot,
                    b: 0,
                },
            },
        );
        Ok(())
    }
    fn block(
        &mut self,
        block: Block,
        tag: Tag,
        mut node: Option<(&str, &mut BTreeMap<String, u32>)>,
    ) -> Result<()> {
        let idx = if tag == Tag::WhenBlock {
            self.records.len().checked_sub(1).ok_or(INVALID)?
        } else {
            self.start(tag, None)
        };
        let b = self.body;
        let mut delayed = Vec::new();
        let native = node.as_ref().is_some_and(|(tag, _)| {
            crate::typecheck::nodes::Controller::for_node_tag(tag).is_some()
                || self
                    .body
                    .stmts()
                    .iter()
                    .any(|s| matches!(s, HirStmt::Wraps(..)))
                    && self
                        .resolver
                        .universe
                        .resolve(self.origin.file, tag)
                        .is_none()
        });
        for &st in b.block(block).ok_or(INVALID)? {
            match st {
                HirStmt::Attach(a) => self.directive(a)?,
                HirStmt::Modifier(_) if tag == Tag::Frame => {}
                HirStmt::Control(Control::Scope, scope) if tag == Tag::Frame => {
                    self.block(scope, Tag::SkinLeafBody, None)?
                }
                HirStmt::Control(Control::If, block) => self.conditional(block)?,
                HirStmt::Control(Control::Override, fields) => {
                    let name = target(b, fields).ok_or(INVALID)?;
                    let r = self.start(Tag::OverridePart, Some(&name));
                    self.block(nested(b, fields, Control::Scope)?, Tag::SkinLeafBody, None)?;
                    self.end(r)?;
                }
                HirStmt::Control(Control::Match, block) => self.match_node(block)?,
                HirStmt::Control(Control::On(_), block) if native => delayed.push((
                    self.records.len(),
                    block,
                    self.locals.clone(),
                    self.image.tracks.len(),
                )),
                HirStmt::Control(Control::On(_), block) => {
                    self.on(block, node.as_ref().map(|v| v.0))?
                }
                HirStmt::Control(Control::Set, block) => self.set(block)?,
                HirStmt::Control(Control::Spread(_), fields) => {
                    let name = target(b, fields).ok_or(INVALID)?;
                    let sym = self
                        .resolver
                        .universe
                        .resolve(self.origin.file, &name)
                        .ok_or(INVALID)?;
                    let id = *self.image.skins.get(&sym.owner).ok_or(INVALID)?;
                    let r = self.start(Tag::SkinSpread, None);
                    self.records[r].payload.push(id);
                    let args = b
                        .block(fields)
                        .ok_or(INVALID)?
                        .iter()
                        .filter_map(|s| match s {
                            HirStmt::Argument(h) => b.args().get(h.index()).copied(),
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    for (slot, key, value) in self.skin_args(sym.owner, &args)? {
                        let rec = self.start(Tag::Arg, key.as_deref());
                        self.bind(rec, "skin_spread", value, Some(slot))?;
                    }
                    self.end(r)?;
                }
                HirStmt::Declare(Declaration::Event, fields) => self.event(fields)?,
                HirStmt::Control(Control::Emit, fields) => self.emit(fields)?,
                HirStmt::Control(Control::WriteIntent, fields) => self.write_intent(fields)?,
                HirStmt::Control(Control::Fill(_), block) => {
                    self.fill(block, node.as_ref().map(|v| v.0))?
                }
                HirStmt::Slot(id) => self.slot(id)?,
                HirStmt::Forward(h) => self.forward(h)?,
                HirStmt::Control(Control::ExportGroup(_), block) => {
                    for s in b.block(block).ok_or(INVALID)? {
                        let HirStmt::Forward(h) = *s else {
                            return Err(INVALID);
                        };
                        self.forward(h)?;
                    }
                }
                HirStmt::Declare(
                    kind @ (Declaration::Let | Declaration::State | Declaration::Computed),
                    block,
                ) => self.local(kind, block)?,
                HirStmt::Control(Control::For, block) => self.for_loop(block)?,
                HirStmt::Control(op @ (Control::Provide(_) | Control::Consume(_)), block) => {
                    self.channel(block, op)?
                }
                HirStmt::Node(id) => self.node(id, b.nodes().get(id).ok_or(INVALID)?)?,
                HirStmt::Attr(a) => {
                    if matches!(b.attrs().get(a), Some(HirAttr::Spread(_))) {
                        self.start(Tag::RootSpread, None);
                        continue;
                    }
                    let (key, e, channel) = match *b.attrs().get(a).ok_or(INVALID)? {
                        HirAttr::Property(k, e) => (k, Some(e), None),
                        HirAttr::Binding(k, op, block) => (Some(k), None, Some((op, block))),
                        _ => return Err(INVALID),
                    };
                    let key = key.and_then(|k| b.text(k));
                    let label = key
                        .or_else(|| {
                            node.as_ref()
                                .map(|n| if n.0 == "spacer" { "len" } else { n.0 })
                        })
                        .ok_or(INVALID)?;
                    let actual = tag == Tag::Actuals;
                    let r = self.start(if actual { Tag::Actual } else { Tag::Property }, key);
                    let param = if actual {
                        node.as_ref()
                            .and_then(|(tag, _)| {
                                self.resolver.universe.resolve(self.origin.file, tag)
                            })
                            .and_then(|sym| {
                                let (_, _, callee) = self.resolver.universe.body(sym.owner)?;
                                let ty = callee
                                    .params()
                                    .values()
                                    .iter()
                                    .find(|p| {
                                        p.caps.is_none() && callee.text(p.name) == Some(label)
                                    })?
                                    .ty?;
                                self.image.annotations.get(&(sym.owner, ty)).copied()
                            })
                    } else {
                        None
                    };
                    use crate::typecheck::nodes::{Controller, NativeProperty};
                    let native = node
                        .as_ref()
                        .filter(|_| param.is_none())
                        .and_then(|(tag, _)| {
                            Controller::for_node_tag(tag)
                                .or_else(|| {
                                    Controller::for_tag(self.image.controllers.get(&self.origin)?)
                                })?
                                .property(label)
                        });
                    let keyword = match (label, native) {
                        ("side", Some(NativeProperty::Keyword(c))) => Some(("AnchorSide", c)),
                        ("align" | "snap_align", Some(NativeProperty::Keyword(c))) => {
                            Some(("AnchorAlign", c))
                        }
                        ("placement", Some(NativeProperty::Keyword(c))) => Some(("Placement", c)),
                        ("orientation", Some(NativeProperty::Keyword(c))) => {
                            Some(("Orientation", c))
                        }
                        _ => None,
                    };
                    let expected = keyword
                        .map(|(name, _)| self.image.types.prelude_enum(name).map_err(|_| INVALID))
                        .transpose()?;
                    let hint = param.or(expected).or_else(|| {
                        if key.is_none() && label == "len" {
                            Some(TY_SIZE_SPEC_ID)
                        } else {
                            property_type(label)
                        }
                    });
                    let mut expr = if let Some((op, block)) = channel {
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
                                    value = Some(
                                        if let Some(&HirExpr::Binary {
                                            op: BinaryOp::Coalesce,
                                            lhs,
                                            rhs,
                                        }) = b.exprs().get(e)
                                            && op == BindOp::Forward
                                        {
                                            let yes = self.expr(lhs, hint)?;
                                            let E::Load { a, .. } = yes.kind else {
                                                return Err(INVALID);
                                            };
                                            let no = self.expr(rhs, Some(yes.ty))?;
                                            expression::branch(
                                                Expr {
                                                    ty: TY_BOOL_ID,
                                                    kind: E::Load {
                                                        opcode: OP_IS_PROVIDED,
                                                        a,
                                                        b: 0,
                                                    },
                                                },
                                                yes,
                                                no,
                                            )
                                        } else {
                                            self.expr(e, hint)?
                                        },
                                    );
                                }
                                HirStmt::Control(Control::Place, path) => {
                                    let name = target(b, path).ok_or(INVALID)?;
                                    self.start(Tag::Writable, Some(&name));
                                    value = Some(
                                        self.locals
                                            .get(&name)
                                            .or_else(|| {
                                                let sym = self
                                                    .resolver
                                                    .universe
                                                    .resolve(self.origin.file, &name)?;
                                                self.image
                                                    .globals
                                                    .get(&(sym.owner, sym.bus_member.clone()))
                                            })
                                            .ok_or(INVALID)?
                                            .clone(),
                                    );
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
                        self.records[bind].flags = flags;
                        self.end(bind)?;
                        value.ok_or(INVALID)?
                    } else {
                        self.expr(e.ok_or(INVALID)?, hint)?
                    };
                    if let Some((_, cases)) = keyword
                        && Some(expr.ty & !NULLABLE_TYPE_BIT) == expected
                    {
                        expr =
                            crate::typecheck::nodes::native_keyword(expr, cases).ok_or(INVALID)?;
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
                            expr = Expr {
                                ty: ty | (expr.ty & NULLABLE_TYPE_BIT),
                                kind: E::Reorder {
                                    receiver: Box::new(expr),
                                    indices,
                                },
                            };
                        }
                    }
                    if matches!(expr.ty, TY_INT_ID | TY_RATIO_ID)
                        && (hint.map(|t| t & !NULLABLE_TYPE_BIT) == Some(TY_NUMBER_ID)
                            || matches!(native, Some(NativeProperty::Exact(TY_NUMBER_ID))))
                    {
                        expr = crate::typecheck::tokens::fold(Expr {
                            ty: TY_NUMBER_ID,
                            kind: E::Unary {
                                opcode: OP_PURE_ARITH,
                                mode: dag::ARITH_NUMBER,
                                value: Box::new(expr),
                            },
                        });
                    }
                    if expr.ty == TY_LENGTH_ID && hint == Some(TY_SIZE_SPEC_ID) {
                        expr = Expr {
                            ty: TY_SIZE_SPEC_ID,
                            kind: E::Unary {
                                opcode: OP_PURE_ARITH,
                                mode: dag::ARITH_LENGTH_TO_SIZE,
                                value: Box::new(expr),
                            },
                        };
                    }
                    let param = param.is_some();
                    if !param
                        && key.is_some()
                        && let Some(pkg) = self
                            .resolver
                            .universe
                            .scope(self.origin.file)
                            .map(|s| s.package)
                    {
                        self.image.metric(label, &expr, pkg)?;
                    }
                    if !param
                        && expr.ty & !NULLABLE_TYPE_BIT == TY_LENGTH_ID
                        && let Some((tag, _)) = &node
                    {
                        let controller = Controller::for_node_tag(tag)
                            .or_else(|| {
                                Controller::for_tag(self.image.controllers.get(&self.origin)?)
                            })
                            .or_else(|| {
                                b.stmts().iter().find_map(|s| match *s {
                                    HirStmt::Wraps(e, _) => {
                                        Controller::for_tag(&sema::body_path_string(b, e)?)
                                    }
                                    _ => None,
                                })
                            });
                        if matches!(
                            controller.and_then(|c| c.property(label)),
                            Some(
                                NativeProperty::ScalarOr(TY_LENGTH_ID)
                                    | NativeProperty::Exact(TY_LENGTH_ID)
                            )
                        ) {
                            let unit = match expr.kind {
                                E::Constant(Constant::Bits(n)) => {
                                    Some(crate::typecheck::expr::length_parts(n).0)
                                }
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
                                    && let Some(metric) = crate::typecheck::tokens::builtin_token(
                                        fret_loader::schema::QueryRoot::View,
                                        token,
                                    )
                                {
                                    self.bind(r, name, metric, None)?;
                                }
                            }
                        }
                    }
                    let dag = if label == "transform" && !param {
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
                                _ => Expr {
                                    ty,
                                    kind: E::Field {
                                        receiver: Box::new(expr.clone()),
                                        index,
                                        optional: false,
                                    },
                                },
                            };
                            self.bind(r, &field, value, None)?;
                        }
                        first
                    } else {
                        self.bind(r, label, expr, None)?
                    };
                    if actual && key.is_some() {
                        if channel.is_none() {
                            let binding = self.start(Tag::Binding, None);
                            self.records[binding].flags = 1;
                        }
                        if let Some(&HirExpr::HandleRef(k)) = e.and_then(|h| b.exprs().get(h)) {
                            self.records.last_mut().ok_or(INVALID)?.handle =
                                b.text(k).map(str::to_owned);
                        }
                        self.end(r)?;
                    }
                    if !actual
                        && let Some(&HirExpr::HandleRef(k)) = e.and_then(|h| b.exprs().get(h))
                    {
                        self.records[r].handle = b.text(k).map(str::to_owned);
                    }
                    if let Some((_, values)) = &mut node {
                        values.insert(label.to_string(), dag);
                    }
                }
                HirStmt::Rule(id) => {
                    let rule = b.rules().get(id).ok_or(INVALID)?;
                    let r = self.start(Tag::WhenBlock, None);
                    let value = self.expr(rule.condition, Some(TY_BOOL_ID))?;
                    let dag = self.bind(r, "when", value, None)?;
                    self.guards.push(dag);
                    self.records[r].payload.push(dag);
                    let mut conditional = BTreeMap::new();
                    self.block(
                        rule.effects,
                        Tag::WhenBlock,
                        node.as_ref().map(|(n, _)| (*n, &mut conditional)),
                    )?;
                    self.end(r)?;
                }
                _ => return Err(INVALID),
            }
        }
        // Native event types depend on all body properties. Check handlers last,
        // then restore their lexical record positions without reordering the DAG.
        if !delayed.is_empty() {
            let outer = self.locals.clone();
            let mut offset = 0;
            for (at, block, env, track_start) in delayed {
                self.locals = env;
                let at = at + offset;
                let begin = self.records.len();
                self.on(block, node.as_ref().map(|n| n.0))?;
                let len = self.records.len() - begin;
                for (i, rec) in self.records[at..].iter_mut().enumerate() {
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
                                target.checked_sub(count(begin - at)?)
                            }
                            .ok_or(CAP)?;
                        }
                    }
                }
                let (tracks, rem) = self.image.tracks[track_start..].as_chunks_mut::<52>();
                if !rem.is_empty() {
                    return Err(INVALID);
                }
                for track in tracks {
                    if u16::from_le_bytes([track[14], track[15]]) == self.id {
                        let pos = u32::from_le_bytes([track[28], track[29], track[30], track[31]]);
                        track[28..32].copy_from_slice(
                            &pos.checked_add(count(len)?).ok_or(CAP)?.to_le_bytes(),
                        );
                    }
                }
                self.records[at..].rotate_right(len);
                offset += len;
            }
            self.locals = outer;
        }
        self.end(idx)
    }
    // A first call can allocate a specialized owner while the caller still has
    // bindings to emit. Keep its records until its turn in the template section.
    fn instantiate(&mut self, origin: OwnerId, rank: usize, id: u16, node: NodeId) -> Result<()> {
        if self.image.recursion.contains_key(&origin)
            || self.image.projections[&rank].caller
                != self.image.owner_ranks.get(&self.id).map(|&r| (r, node))
            || self.image.staged.contains_key(&id)
        {
            return Ok(());
        }
        if !self.image.compiling.insert(id) || self.image.compiling.len() > 64 {
            return Err(CAP);
        }
        let (snap, item, body) = self.resolver.universe.body(origin).ok_or(INVALID)?;
        let name = snap.items().name(item).ok_or(INVALID)?;
        let slots = (self.image.next_slot, self.image.next_state);
        self.image.activate(origin, rank);
        let mut owner = Owner {
            id,
            origin,
            kind: DagOwnerKind::AppComponent,
            body,
            image: self.image,
            resolver: self.resolver,
            locals: BTreeMap::new(),
            bindings: Vec::new(),
            guards: Vec::new(),
            params: Vec::new(),
            records: Vec::new(),
        };
        owner.build(name, false, false)?;
        let staged = (owner.bindings, owner.records);
        self.image.staged.insert(id, staged);
        self.image.next_slot = slots
            .0
            .checked_add(self.image.projections[&rank].reserved)
            .ok_or(CAP)?;
        self.image.next_state = slots.1;
        self.image.compiling.remove(&id);
        Ok(())
    }
    fn node(&mut self, node: Handle<HirNode>, n: &HirNode) -> Result<()> {
        let b = self.body;
        let tag = sema::nominal_name(b, n.tag).ok_or(INVALID)?;
        let idx = self.start(Tag::Node, Some(&tag));
        let mut values = BTreeMap::new();
        self.records[idx].handle = n.handle.and_then(|id| match *b.exprs().get(id)? {
            HirExpr::HandleRef(s) => b.text(s).map(str::to_owned),
            _ => None,
        });
        let variant = self
            .image
            .owner_ranks
            .get(&self.id)
            .and_then(|rank| self.image.projections.get(rank))
            .and_then(|p| p.calls.get(&node))
            .and_then(|rank| Some((*rank, *self.image.rank_ids.get(rank)?)));
        let callee = self
            .resolver
            .universe
            .resolve(self.origin.file, &tag)
            .filter(|sym| sym.kind == ItemKind::Component)
            .map(|sym| sym.owner);
        for &s in b.block(n.children).ok_or(INVALID)? {
            match s {
                HirStmt::Attach(a) => self.directive(a)?,
                HirStmt::Part(part) => {
                    let part = b.parts().get(part).ok_or(INVALID)?;
                    let r = self.start(Tag::PartSpec, b.text(part.name));
                    self.records[r].flags = u16::from(part.exported);
                    if let Some(caps) = part.caps {
                        let first = caps
                            .get(b.caps().values())
                            .ok_or(INVALID)?
                            .first()
                            .and_then(|cap| b.text(cap.name));
                        self.start(Tag::TypeArgs, first);
                        self.end(r)?;
                    }
                    if let Some(inner) = part.inner {
                        self.records[r]
                            .symbols
                            .push((0, b.text(inner).ok_or(INVALID)?.to_owned()));
                        self.records[r].payload.push(0);
                    }
                }
                HirStmt::Control(Control::Actuals, block) => {
                    self.block(block, Tag::Actuals, Some((&tag, &mut values)))?;
                    if callee == Some(self.origin)
                        && self.image.recursion.contains_key(&self.origin)
                    {
                        let id = self.id.checked_add(1).ok_or(CAP)?;
                        if id - self.image.owners[&self.origin]
                            >= self.image.recursion[&self.origin].limit
                        {
                            return Err(CAP);
                        }
                        let mut child = Owner {
                            id,
                            origin: self.origin,
                            kind: self.kind,
                            body: b,
                            image: self.image,
                            resolver: self.resolver,
                            locals: BTreeMap::new(),
                            bindings: Vec::new(),
                            guards: Vec::new(),
                            params: Vec::new(),
                            records: Vec::new(),
                        };
                        child.build(&tag, false, false)?;
                        let result = (child.bindings, child.records);
                        self.image.staged.insert(id, result);
                    } else if let (Some(callee), Some((rank, id))) = (callee, variant) {
                        self.instantiate(callee, rank, id, node)?;
                    }
                }
                HirStmt::Control(Control::Scope, block) => {
                    let start = self.records.len();
                    self.block(block, Tag::NodeBody, Some((&tag, &mut values)))?;
                    if start > 0
                        && self.records[start - 1].tag == Tag::DirectivePayload
                        && self.records[start - 1].size == 1
                        && self.records[start - 2].name.as_deref() == Some("scroll_scope")
                    {
                        self.records[start].refs = self.records[start - 1].refs.clone();
                    }
                }
                _ => return Err(INVALID),
            }
        }
        let r = &mut self.records[idx];
        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &tag)
            && sym.kind == ItemKind::Component
        {
            r.flags = ROM_NODE_COMPONENT;
            let callee =
                if sym.owner == self.origin && self.image.recursion.contains_key(&self.origin) {
                    self.id.checked_add(1).ok_or(CAP)?
                } else if let Some((_, id)) = variant {
                    id
                } else {
                    *self.image.owners.get(&sym.owner).ok_or(INVALID)?
                };
            r.payload.push(u32::from(callee));
        } else {
            let get = |key: &str| values.get(key).copied().unwrap_or(u32::MAX);
            let scalar = |key: &str| match self.image.dags.get(get(key) as usize)?.root.kind {
                E::Constant(Constant::Bits(x)) => Some(x),
                _ => None,
            };
            for (key, v, flag) in [
                ("overflow", "clip", ROM_NODE_CLIP_X | ROM_NODE_CLIP_Y),
                ("overflow_x", "clip", ROM_NODE_CLIP_X),
                ("overflow_y", "clip", ROM_NODE_CLIP_Y),
                ("sampling", "nearest", ROM_NODE_NEAREST),
                ("direction", "rtl", ROM_NODE_RTL),
                ("hit", "none", ROM_NODE_NO_HIT),
                ("a11y", "decorative", ROM_NODE_DECORATIVE),
                ("display", "contents", ROM_NODE_CONTENTS),
                ("display", "none", ROM_NODE_HIDDEN),
            ] {
                if scalar(key) == Some(blake3_64(v.as_bytes())) {
                    r.flags |= flag;
                }
            }
            if ["text", "value", "content"].iter().any(|k| {
                self.image
                    .dags
                    .get(get(k) as usize)
                    .is_some_and(|d| self.image.types.taint(d.root.ty) == crate::Taint::OuterSecret)
            }) && matches!(
                tag.as_str(),
                "text_input" | "text_area" | "text" | "rich_text"
            ) {
                r.flags |= ROM_NODE_LOCKED_SECRET_TEXT;
            }
            if scalar("visible") == Some(0) {
                r.flags |= ROM_NODE_HIDDEN;
            }
            if matches!(tag.as_str(), "text" | "rich_text") {
                r.flags |= ROM_NODE_TEXT;
                if scalar("truncate") == Some(1) {
                    r.flags |= ROM_NODE_TRUNCATE;
                }
                let content = [tag.as_str(), "text", "value", "content"]
                    .into_iter()
                    .find_map(|k| values.get(k).copied())
                    .unwrap_or(u32::MAX);
                r.payload.extend([
                    content,
                    get("truncate"),
                    get("max_lines"),
                    get("text_outline"),
                    get("text_shadow"),
                    scalar("max_lines").unwrap_or(0) as u32,
                ]);
            }
        }
        if let Some(handle) = &r.handle
            && let Some(outputs) = self.image.outputs.get(&(self.origin, handle.clone()))
        {
            for (name, &(slot, ty)) in outputs {
                let ty = self
                    .image
                    .encoded
                    .as_ref()
                    .and_then(|v| v.id(ty))
                    .ok_or(INVALID)?;
                r.symbols.push((r.payload.len(), name.clone()));
                r.payload.extend([0, slot.into(), ty.into()]);
            }
        }
        self.end(idx)
    }
    pub(super) fn write(self, name: &str, bytes: &mut Vec<u8>) -> Result<()> {
        let image = self.image;
        if self.kind != DagOwnerKind::ModOverride {
            halves(bytes, [self.id, self.kind as u16]);
            words(
                bytes,
                [
                    image.strings.id(name)?,
                    count(self.bindings.len())?,
                    count(self.records.len())?,
                ],
            );
        } else {
            words(bytes, [count(self.records.len())?]);
        }
        for mut r in self.records {
            if let Some(entry) = r.entry {
                r.payload.push(image.strings.id(&entry)?);
            }
            for (at, symbol) in r.symbols {
                r.payload[at] = image.strings.id(&symbol)?;
            }
            halves(bytes, [r.tag as u16, short(r.refs.len())?]);
            let mut id = |name: Option<String>| name.map_or(Ok(u32::MAX), |n| image.strings.id(&n));
            words(bytes, [r.size, id(r.name)?, id(r.handle)?]);
            halves(bytes, [r.flags, short(r.payload.len())?]);
            words(bytes, r.refs);
            words(bytes, r.payload);
        }
        for b in self.bindings {
            let expr = &image.dags[b.dag as usize].root;
            let (pool, handle) = image
                .metric_refs
                .get(&b.dag)
                .map(|&id| (5, id))
                .or_else(|| image.static_refs.get(&b.dag).copied())
                .unwrap_or_default();
            words(bytes, [image.strings.id(&b.name)?, b.dag]);
            let types = image.encoded.as_ref().ok_or(INVALID)?;
            let ty = types.id(expr.ty).ok_or(INVALID)?;
            halves(bytes, [b.slot, ty]);
            bytes.extend([types.taint(ty).ok_or(INVALID)?, pool, 0, 0]);
            words(bytes, [handle]);
        }
        Ok(())
    }
    pub(super) fn table(&self, t: &sema::lut::StateTable, bytes: &mut Vec<u8>) -> Result<()> {
        halves(
            bytes,
            [
                self.id,
                t.pseudo_mask,
                t.axes.iter().product(),
                short(t.axes.len())?,
                short(t.rows.len())?,
                short(t.entries.len())?,
            ],
        );
        words(bytes, [self.image.skins[&self.origin]]);
        for (&(slot, ty), &n) in self.params.iter().zip(&t.axes) {
            halves(
                bytes,
                [
                    slot,
                    self.image
                        .encoded
                        .as_ref()
                        .and_then(|types| types.id(ty))
                        .ok_or(INVALID)?,
                    n,
                    0,
                ],
            );
        }
        for row in &t.rows {
            words(bytes, [count(row.len())?]);
            for &(idx, dynamic) in row {
                words(
                    bytes,
                    [*self.guards.get(idx).ok_or(INVALID)?, dynamic.into()],
                );
            }
        }
        halves(bytes, t.entries.iter().copied());
        Ok(())
    }
}
impl Owner<'_, '_> {
    fn directive(&mut self, id: Handle<Attachment>) -> Result<()> {
        use fret_syntax::BuiltinDirective as D;
        let b = self.body;
        let a = b.attachments().get(id).ok_or(INVALID)?;
        let d = match a.kind {
            AttachmentKind::Directive(d) => d,
            AttachmentKind::ThemeApply(_) => D::Theme,
            _ => return Err(INVALID),
        };
        let key = d.name();
        let wrap = (a.container == Container::Standalone).then(|| self.start(Tag::Directive, None));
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
                let (name, value) = match i {
                    0 => ("chord", self.expr(e, Some(TY_STRING_ID))?),
                    1 => {
                        let path = sema::body_path_string(b, e).ok_or(INVALID)?;
                        let sym = self
                            .resolver
                            .universe
                            .resolve(self.origin.file, &path)
                            .ok_or(INVALID)?;
                        let (host, _) = self
                            .image
                            .actions
                            .get(&(sym.owner, sym.bus_member.clone()))
                            .ok_or(INVALID)?;
                        (
                            "action",
                            Expr {
                                ty: TY_STRING_ID,
                                kind: E::Constant(Constant::String(host.clone())),
                            },
                        )
                    }
                    _ => (
                        field.ok_or(INVALID)?,
                        self.expr(e, property_type(field.unwrap_or_default()))?,
                    ),
                };
                self.bind(idx, name, value, None)?;
            }
            self.end(payload)?;
            self.end(idx)?;
            if let Some(r) = wrap {
                self.records[r].refs = self.records[idx].refs.clone();
                self.end(r)?;
            }
            return Ok(());
        }
        if key == "scroll_scope" {
            self.bind(
                payload,
                "@scroll_scope:",
                Expr {
                    ty: TY_BOOL_ID,
                    kind: E::Constant(Constant::Bits(1)),
                },
                None,
            )?;
        }
        if !matches!(d, D::Transition | D::Flip | D::Animation) {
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
                    self.records[rec].handle = b.text(*k).map(str::to_owned);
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
                let value = if key == "visual_from"
                    && let Some(n) = sema::dot_member_name(b, e)
                {
                    Expr {
                        ty: TY_U64_ID,
                        kind: E::Constant(Constant::Bits(blake3_64(n.as_bytes()))),
                    }
                } else if let Some(n) = alias {
                    Expr {
                        ty: TY_U64_ID,
                        kind: E::Constant(Constant::Bits(blake3_64(n.as_bytes()))),
                    }
                } else {
                    self.expr(e, property_type(field))?
                };
                self.bind(rec, &format!("@{key}:{field}"), value, None)?;
            }
            self.end(payload)?;
            self.end(idx)?;
            if let Some(r) = wrap {
                self.end(r)?;
            }
            return Ok(());
        }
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
            let value = self.expr(e, property_type(field))?;
            let member = sema::dot_member_name(b, e);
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
                        bits as f32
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
                refs[n] = dag;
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
// The ABI accelerates conjunctions of positive and negative pseudo-state tests.
// More general guards retain a DAG reference and no prefilter.
fn pseudo_masks(expr: &Expr) -> Option<[u16; 2]> {
    match &expr.kind {
        E::Load {
            opcode: OP_LOAD_PSEUDO_STATE,
            a,
            ..
        } => Some([*a, 0]),
        E::Unary {
            opcode: OP_PURE_ARITH,
            mode: dag::ARITH_NOT,
            value,
        } => match value.kind {
            E::Load {
                opcode: OP_LOAD_PSEUDO_STATE,
                a,
                ..
            } => Some([0, a]),
            _ => None,
        },
        E::Branch { condition, yes, no } if matches!(no.kind, E::Constant(Constant::Bits(0))) => {
            let [a, b] = pseudo_masks(condition)?;
            let [c, d] = pseudo_masks(yes)?;
            Some([a | c, b | d])
        }
        _ => None,
    }
}
fn nested(b: &BodyHir, block: Block, kind: Control) -> Result<Block> {
    b.block(block)
        .ok_or(INVALID)?
        .iter()
        .find_map(|s| match *s {
            HirStmt::Control(c, body) if c == kind => Some(body),
            _ => None,
        })
        .ok_or(INVALID)
}
impl Image {
    pub(super) fn overrides(
        &mut self,
        i: &Inputs,
        resolver: &mut HirResolver<'_>,
        patches: &[OwnerId],
        target: Option<PackageId>,
    ) -> Result<Section> {
        let mut parts = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut pending = target
            .and_then(|p| i.specs[&p].entry)
            .into_iter()
            .collect::<Vec<_>>();
        let mut endpoints = BTreeMap::<(&str, &str), usize>::new();
        while let Some(file) = pending.pop() {
            if !seen.insert(file) {
                continue;
            }
            let scope = &i.scopes[&file];
            pending.extend(scope.direct_imports.values().copied());
            for (_, h) in i.snapshots[&file].items().items().iter() {
                if let Some(c) = i.libraries[&scope.package].component(OwnerId::new(file, h.key)) {
                    for part in c.contract.parts.keys() {
                        *endpoints.entry((c.name(), part)).or_default() += 1;
                    }
                }
            }
        }
        for (n, &origin) in patches.iter().enumerate() {
            let name = i.tables[&origin.file]
                .mod_overrides
                .get(&origin)
                .ok_or(INVALID)?;
            let (_, _, body) = resolver.universe.body(origin).ok_or(INVALID)?;
            let scope = nested(body, body.root().fields, Control::Scope)?;
            for &stmt in body.block(scope).ok_or(INVALID)? {
                let HirStmt::Control(Control::Part, p) = stmt else {
                    return Err(INVALID);
                };
                let part = body
                    .block(p)
                    .ok_or(INVALID)?
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Label(n) | HirStmt::Binder(n) => body.text(n),
                        _ => None,
                    })
                    .ok_or(INVALID)?;
                let block = nested(body, p, Control::Scope)?;
                let mut caps = 0;
                sema::resolve::collect_style_block_caps(body, block, &mut caps);
                let mut endpoint = name.clone();
                if let Some(pkg) = target {
                    let entry = i.specs[&pkg].entry.ok_or(INVALID)?;
                    let sym = i.scopes[&entry].resolve_public(name).ok_or(INVALID)?;
                    let c = i.libraries[&sym.package]
                        .component(sym.owner)
                        .ok_or(INVALID)?;
                    endpoint = c.name().to_owned();
                    if c.contract
                        .parts
                        .keys()
                        .any(|key| endpoints.get(&(c.name(), key)).is_some_and(|&n| n > 1))
                    {
                        let spec = &i.specs[&sym.package];
                        let rel = i.paths[&sym.owner.file]
                            .strip_prefix(&spec.root)
                            .ok_or(INVALID)?
                            .trim_start_matches('/');
                        endpoint = format!("{}/{rel}::{}", spec.name, c.name());
                    }
                    if caps & !c.contract.parts.get(part).copied().ok_or(INVALID)? != 0 {
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
                let id = short(self.owners.len() + n)?;
                if parts
                    .insert((endpoint, part), (id, origin, body, block, caps))
                    .is_some()
                {
                    return Err(INVALID);
                }
            }
        }
        let len = count(parts.len())?;
        let mut bytes = Vec::new();
        words(&mut bytes, [len, 0, 0, 0]);
        for ((name, part), (id, origin, body, block, caps)) in parts {
            let mut owner = Owner {
                id,
                origin,
                kind: DagOwnerKind::ModOverride,
                body,
                image: self,
                resolver,
                locals: BTreeMap::new(),
                bindings: Vec::new(),
                guards: Vec::new(),
                params: Vec::new(),
                records: Vec::new(),
            };
            owner.block(block, Tag::ModPartBody, None)?;
            if !owner.image.tracks.is_empty() {
                return Err(INVALID);
            }
            bytes.extend(blake3_64(name.as_bytes()).to_le_bytes());
            bytes.extend(blake3_64(part.as_bytes()).to_le_bytes());
            bytes.extend([caps, 0]);
            halves(&mut bytes, [id]);
            words(
                &mut bytes,
                [count(owner.guards.len())?, count(owner.bindings.len())?, 0],
            );
            for &dag in &owner.guards {
                let masks = pseudo_masks(&owner.image.dags[dag as usize].root).unwrap_or_default();
                halves(&mut bytes, masks);
                words(&mut bytes, [dag]);
            }
            owner.write(&name, &mut bytes)?;
        }
        Ok(section(SectionKind::ModOverrides, len, bytes))
    }
}
impl Owner<'_, '_> {
    fn local(&mut self, kind: Declaration, block: Block) -> Result<()> {
        let b = self.body;
        let mut ty = None;
        let mut name = None;
        let mut value = None;
        for &s in b.block(block).ok_or(INVALID)? {
            match s {
                HirStmt::Binder(k) | HirStmt::Label(k) => name = b.text(k),
                HirStmt::Type(t) => ty = self.image.annotations.get(&(self.origin, t)).copied(),
                HirStmt::Pattern(p) => {
                    if let Some(HirPattern::Bind(sym)) = b.patterns().get(p) {
                        name = b.text(*sym)
                    }
                }
                HirStmt::Expr(e) => value = Some(e),
                _ => {}
            }
        }
        let v = self.expr(value.ok_or(INVALID)?, ty)?;
        let name = name.ok_or(INVALID)?;
        let tag = match kind {
            Declaration::Let => Tag::Let,
            Declaration::State => Tag::State,
            _ => Tag::Computed,
        };
        let root = self.start(tag, (tag != Tag::Let).then_some(name));
        if tag == Tag::Let {
            self.binder(name)?;
        }
        if self.origin.local.kind == ItemKind::Skin && tag == Tag::Let {
            self.locals.insert(name.into(), v);
            return self.end(root);
        }
        let slot = self.image.next_state;
        self.image.next_state = slot.checked_add(1).ok_or(CAP)?;
        let ty = ty.unwrap_or(v.ty);
        if tag == Tag::State {
            self.survivor(root, name, ty, slot)?;
        }
        self.bind(
            root,
            if tag == Tag::Let { "let" } else { name },
            v,
            Some(slot),
        )?;
        self.end(root)?;
        self.locals.insert(
            name.into(),
            Expr {
                ty,
                kind: E::Load {
                    opcode: OP_LOAD_STATE,
                    a: slot,
                    b: 0,
                },
            },
        );
        Ok(())
    }
    fn survivor(&mut self, root: usize, name: &str, ty: u16, slot: u16) -> Result<()> {
        let owner = self
            .records
            .first()
            .and_then(|r| r.name.as_deref())
            .ok_or(INVALID)?;
        let stable = blake3_64(format!("{owner}::{name}").as_bytes());
        let bytes = &mut self.image.survivors;
        bytes.extend(stable.to_le_bytes());
        bytes.extend(self.image.types.abi_hash(ty).to_le_bytes());
        halves(bytes, [self.id, slot, 0, 0]);
        self.records[root].payload.push(
            self.image
                .encoded
                .as_ref()
                .and_then(|types| types.id(ty))
                .ok_or(INVALID)?
                .into(),
        );
        Ok(())
    }
    fn conditional(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let old = self.locals.clone();
        let handler = b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .any(|s| matches!(s, HirStmt::Control(Control::Handler, _)));
        let root = self.start(if handler { Tag::IfHandler } else { Tag::IfNode }, None);
        let mut scopes = b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Control(Control::Scope | Control::Handler, s) => Some(s),
                _ => None,
            });
        let cond = self.start(Tag::IfCond, None);
        let test = b.block(scopes.next().ok_or(INVALID)?).ok_or(INVALID)?;
        let recursive = self
            .image
            .recursion
            .get(&self.origin)
            .filter(|r| r.condition == block)
            .map(|r| self.id - self.image.owners[&self.origin] + 1 < r.limit);
        let value = match *test {
            [HirStmt::Expr(_)] if recursive.is_some() => Expr {
                ty: TY_BOOL_ID,
                kind: E::Constant(Constant::Bits(u64::from(recursive == Some(true)))),
            },
            [HirStmt::Expr(e)] => self.expr(e, Some(TY_BOOL_ID))?,
            [HirStmt::Control(Control::IfLet, s)] => {
                self.records[root].flags = 1;
                let let_id = self.start(Tag::IfLet, None);
                let [HirStmt::Pattern(p), HirStmt::Expr(e)] = *b.block(s).ok_or(INVALID)? else {
                    return Err(INVALID);
                };
                let HirPattern::Bind(sym) = *b.patterns().get(p).ok_or(INVALID)? else {
                    return Err(INVALID);
                };
                let pat = self.start(Tag::Pattern, None);
                let case = self.start(Tag::Case, None);
                self.start(Tag::LocalBind, b.text(sym));

                self.end(case)?;
                self.end(pat)?;
                self.end(let_id)?;
                let v = self.expr(e, None)?;
                let unary = |ty, opcode, mode, value| Expr {
                    ty,
                    kind: E::Unary {
                        opcode,
                        mode,
                        value: Box::new(value),
                    },
                };
                self.locals.insert(
                    b.text(sym).ok_or(INVALID)?.into(),
                    unary(v.ty & !NULLABLE_TYPE_BIT, OP_UNWRAP_OPT, 0, v.clone()),
                );
                unary(
                    TY_BOOL_ID,
                    OP_PURE_ARITH,
                    dag::ARITH_NOT,
                    unary(TY_BOOL_ID, OP_IS_NULL, 0, v),
                )
            }
            _ => return Err(INVALID),
        };
        let test = self.bind(cond, "if", value, None)?;
        if self.records[root].flags == 1 {
            let index = self.records[cond].refs[0];
            self.records[cond + 1].refs.push(index);
        }
        self.end(cond)?;
        let yes = count(self.records.len())?;
        if recursive == Some(false) {
            self.start(Tag::Body, None);
        } else {
            self.block(
                scopes.next().ok_or(INVALID)?,
                if handler { Tag::Handler } else { Tag::Body },
                None,
            )?;
        }
        self.locals = old;
        let mut no = u32::MAX;
        for &st in b.block(block).ok_or(INVALID)? {
            if recursive != Some(true)
                && let HirStmt::Control(Control::Else, other) = st
            {
                let r = self.start(
                    if handler {
                        Tag::ElseHandler
                    } else {
                        Tag::ElseNode
                    },
                    None,
                );
                no = count(r)?;
                for &s in b.block(other).ok_or(INVALID)? {
                    match s {
                        HirStmt::Control(Control::Scope | Control::Handler, body) => {
                            self.block(body, if handler { Tag::Handler } else { Tag::Body }, None)?
                        }
                        HirStmt::Control(Control::If, nested) => self.conditional(nested)?,
                        _ => return Err(INVALID),
                    }
                }
                self.end(r)?;
            }
        }
        self.records[root].payload.extend([test, yes, no]);
        self.end(root)
    }
    fn forward(&mut self, h: Handle<Forward>) -> Result<()> {
        let b = self.body;
        let f = b.forwards().get(h).ok_or(INVALID)?;
        let inner = f.inner.and_then(|n| b.text(n));
        let outer = f.effective_outer.and_then(|n| b.text(n));
        match f.kind {
            ForwardKind::Part => {
                let r = self.start(Tag::ExportPart, outer);
                self.records[r].flags = 1;
                self.records[r]
                    .symbols
                    .push((0, inner.ok_or(INVALID)?.to_owned()));
                self.records[r].payload.push(0);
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
                if f.has_binder_list {
                    return Err(INVALID);
                }
                let r = self.start(Tag::FillSlot, inner);
                let slot = self.start(Tag::Slot, outer);
                let payload = nested(b, f.payload, Control::Scope)?;
                if let Ok(body) = nested(b, payload, Control::Scope) {
                    self.block(body, Tag::Body, None)?;
                } else {
                    self.records[r].flags = ROM_FILL_RELAY;
                }
                self.end(slot)?;
                self.end(r)
            }
            ForwardKind::Event => {
                let r = self.start(Tag::On, inner);
                let body = self.start(Tag::Handler, None);
                self.start(Tag::EmitOp, outer);
                self.end(body)?;
                self.end(r)
            }
        }
    }
    fn fill(&mut self, block: Block, tag: Option<&str>) -> Result<()> {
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
                self.records[r].flags = ROM_FILL_RELAY;
                continue;
            }
            if let Some(n) = binder {
                self.start(Tag::LocalBind, Some(n));
                self.end(arg)?;
                if n != "_" {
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
                    self.records[arg]
                        .payload
                        .extend([count(index)?, u32::from(slot)]);
                    self.locals.insert(
                        n.to_owned(),
                        Expr {
                            ty,
                            kind: E::Load {
                                opcode: OP_LOAD_PARAM,
                                a: slot,
                                b: 0,
                            },
                        },
                    );
                }
            }
            position += 1;
        }
        self.block(nested(b, block, Control::Scope)?, Tag::Body, None)?;
        self.locals = outer;
        self.end(r)
    }
    fn slot(&mut self, id: SlotId) -> Result<()> {
        let b = self.body;
        let slot = b.slots().get(id).ok_or(INVALID)?;
        let r = self.start(Tag::Slot, slot.name.and_then(|s| b.text(s)));
        if slot.has_argument_list {
            let mut fields = Vec::new();
            let args = self.start(Tag::SlotArgs, None);
            let body = nested(b, slot.contract, Control::Payload(true))?;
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
                    self.records[rec].handle = b.text(k).map(str::to_owned);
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
            self.image.slot_fields.insert(
                (
                    self.origin,
                    slot.name
                        .and_then(|k| b.text(k))
                        .unwrap_or_default()
                        .to_owned(),
                ),
                fields,
            );
        }
        if slot.has_fallback {
            self.block(nested(b, slot.contract, Control::Scope)?, Tag::Body, None)?;
        }
        self.end(r)
    }
}
impl Owner<'_, '_> {
    fn binder(&mut self, name: &str) -> Result<()> {
        let p = self.start(Tag::LetPattern, None);
        self.start(Tag::LocalBind, Some(name));
        self.end(p)
    }
    fn for_loop(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let old = self.locals.clone();
        let root = self.start(Tag::ForNode, None);
        let source = nested(b, block, Control::Source)?;
        let digest = b
            .digests()
            .iter()
            .find(|site| {
                site.owner == DigestOwner::Block(source) && site.site == DigestSite::LoopHeader
            })
            .ok_or(INVALID)?
            .digest
            .0;
        let mut expressions = b.block(source).ok_or(INVALID)?.iter().filter_map(|s| {
            if let HirStmt::Expr(e) = s {
                Some(*e)
            } else {
                None
            }
        });
        let virtual_source = b.block(source).ok_or(INVALID)?.iter().find_map(|s| {
            if let HirStmt::Attach(id) = *s {
                Some(id)
            } else {
                None
            }
        });
        let list = if let Some(a) = virtual_source {
            self.records[root].flags = 1;
            let args = b
                .attachments()
                .get(a)
                .ok_or(INVALID)?
                .args
                .get(b.args())
                .ok_or(INVALID)?;
            let Some(&HirArg::Value(adapter)) = args.first() else {
                return Err(INVALID);
            };
            self.expr(adapter, None)?
        } else {
            self.expr(expressions.next().ok_or(INVALID)?, None)?
        };
        let elem = self.image.types.list_elem(list.ty).ok_or(INVALID)?;
        let mut slots = [u32::MAX; 2];
        for (idx, p) in b
            .block(block)
            .ok_or(INVALID)?
            .iter()
            .filter_map(|s| {
                if let HirStmt::Pattern(p) = s {
                    Some(*p)
                } else {
                    None
                }
            })
            .enumerate()
        {
            let HirPattern::Bind(k) = *b.patterns().get(p).ok_or(INVALID)? else {
                return Err(INVALID);
            };
            let name = b.text(k).ok_or(INVALID)?;
            self.binder(name)?;
            let slot = self.image.next_slot;
            self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
            if name != "_" {
                *slots.get_mut(idx).ok_or(INVALID)? = slot.into();
            }
            self.locals.insert(
                name.into(),
                Expr {
                    ty: if idx == 0 { elem } else { TY_INT_ID },
                    kind: E::Load {
                        opcode: OP_LOAD_PARAM,
                        a: slot,
                        b: 0,
                    },
                },
            );
        }
        let r = self.start(Tag::ForSource, None);
        if let Some(a) = virtual_source {
            self.directive(a)?;
            self.end(r)?;
        }
        let list = self.bind(r, "for", list, None)?;
        if virtual_source.is_some() {
            let binding = *self.records[r].refs.first().ok_or(INVALID)?;
            self.records[r + 1].refs.push(binding);
        }
        let key = if let Some(e) = expressions.next() {
            let value = self.expr(e, None)?;
            self.bind(r, "key", value, None)?
        } else {
            u32::MAX
        };
        let body = count(self.records.len())?;
        self.records[root].payload.extend([
            list,
            key,
            body,
            slots[0],
            slots[1],
            digest as u32,
            (digest >> 32) as u32,
        ]);
        self.block(nested(b, block, Control::Scope)?, Tag::Body, None)?;
        self.locals = old;
        self.end(root)
    }
}
impl Owner<'_, '_> {
    fn match_node(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let root = self.start(Tag::MatchNode, None);
        let (first, arms) = b
            .block(block)
            .ok_or(INVALID)?
            .split_first()
            .ok_or(INVALID)?;
        let HirStmt::Expr(input) = *first else {
            return Err(INVALID);
        };
        let value = self.expr(input, None)?;
        let dag = self.bind(root, "match", value.clone(), None)?;
        self.records[root]
            .payload
            .extend([dag, count(root + 1)?, count(arms.len())?]);
        for &arm in arms {
            let HirStmt::Control(Control::Arm, arm) = arm else {
                return Err(INVALID);
            };
            let [HirStmt::Pattern(p), HirStmt::Control(Control::Scope, body)] =
                *b.block(arm).ok_or(INVALID)?
            else {
                return Err(INVALID);
            };
            let r = self.start(Tag::NodeArm, None);
            let outer = self.locals.clone();
            let test = self.pattern(p, &value)?;
            let dag = self.bind(r, "arm", test, None)?;
            let pat = self.start(Tag::Pattern, None);
            let case = self.start(Tag::Case, None);
            let binding = *self.records[r].refs.first().ok_or(INVALID)?;
            self.records[pat].refs.push(binding);
            self.records[case].refs.push(binding);
            if let Some(&HirPattern::Variant(e, ..)) = b.patterns().get(p) {
                self.start(Tag::DotCase, sema::dot_member_name(b, e));
            }
            if let Some(&HirPattern::Bind(k)) = b.patterns().get(p) {
                let local = self.start(Tag::LocalBind, b.text(k));
                self.records[local].refs.push(binding);
            }
            self.end(case)?;
            self.end(pat)?;
            let idx = count(self.records.len())?;
            self.records[r].payload.extend([dag, idx]);
            self.block(body, Tag::Body, None)?;
            self.locals = outer;
            self.end(r)?;
        }
        self.end(root)
    }
    fn on(&mut self, block: Block, tag: Option<&str>) -> Result<()> {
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
                    let event = name.ok_or(INVALID)?;
                    let callee =
                        tag.and_then(|tag| self.resolver.universe.resolve(self.origin.file, tag));
                    let signature = callee
                        .as_ref()
                        .and_then(|c| self.image.events.get(&(c.owner, event.to_owned())));
                    let index = match (signature, field) {
                        (Some(fields), Some(key)) => fields
                            .iter()
                            .position(|f| f.0.as_deref() == Some(key))
                            .ok_or(INVALID)?,
                        _ => position,
                    };
                    let (key,ty)=if let Some(fields)=signature{(field,fields.get(index).ok_or(INVALID)?.1)}else if event=="change" && self.body.stmts().iter().any(|s|matches!(s,HirStmt::Wraps(e,_) if sema::body_path_string(b,*e).as_deref() .is_some_and(|p|matches!(p,"headless::Tabs"|"headless::RadioGroup"|"headless::ToggleGroup")))){
                        (Some("key"),self.image.events.get(&(self.origin,event.into())).and_then(|s|s.first()).map_or(TY_U64_ID,|f|f.1)|NULLABLE_TYPE_BIT)
                    }else if event=="change" {
                        (Some("value"),self.image.events.get(&(self.origin,event.into())).and_then(|s|s.get(index)).map_or(TY_STRING_ID,|f|f.1))
                    }else if event=="create" && self.image.controllers.get(&self.origin).is_some_and(|c|c.ends_with("Combobox")){(Some("value"),TY_STRING_ID)}else if event=="active_snap_point_change"{(Some("active_snap_point"),TY_NUMBER_ID)}else{(field,self.image.events.get(&(self.origin,event.into())).and_then(|s|s.get(index)).map_or(TY_INT_ID,|f|f.1))};
                    let arg = self.start(Tag::BindField, key);
                    if !rest && let Some(n) = binder {
                        self.start(Tag::LocalBind, Some(n));
                        self.end(arg)?;
                        if n != "_" {
                            let slot = self.image.next_slot;
                            self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
                            self.records[arg]
                                .payload
                                .extend([count(index)?, u32::from(slot)]);
                            self.locals.insert(
                                n.to_owned(),
                                Expr {
                                    ty,
                                    kind: E::Load {
                                        opcode: OP_LOAD_PARAM,
                                        a: slot,
                                        b: 0,
                                    },
                                },
                            );
                        }
                    }
                    position += 1;
                }
                HirStmt::Control(Control::Handler, body) => self.block(body, Tag::Handler, None)?,
                HirStmt::Control(Control::Set, s) => self.set(s)?,
                HirStmt::Control(Control::Emit, fields) => self.emit(fields)?,
                HirStmt::Control(Control::WriteIntent, fields) => self.write_intent(fields)?,
                _ => return Err(INVALID),
            }
        }
        self.locals = outer;
        self.end(r)
    }
    fn set(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let [HirStmt::Control(Control::Place, place), HirStmt::Expr(e)] =
            *b.block(block).ok_or(INVALID)?
        else {
            return Err(INVALID);
        };
        let name = b
            .block(place)
            .ok_or(INVALID)?
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(k) | HirStmt::Binder(k) => b.text(k),
                HirStmt::Expr(e) => match b.exprs().get(e)? {
                    HirExpr::Ident(k) => b.text(*k),
                    _ => None,
                },
                _ => None,
            })
            .ok_or(INVALID)?;
        let target = self.locals.get(name).cloned().ok_or(INVALID)?;
        let v = self.expr(e, Some(target.ty))?;
        let r = self.start(Tag::SetOp, None);
        let w = self.start(Tag::Writable, Some(name));
        let dst = self.bind(w, "place", target, None)?;
        let src = self.bind(r, "set", v, None)?;
        self.records[r].payload.extend([src, dst]);
        self.end(r)
    }
}

pub(super) fn target(b: &BodyHir, block: Block) -> Option<String> {
    b.block(block)?.iter().find_map(|s| match *s {
        HirStmt::Label(k) | HirStmt::Binder(k) => b.text(k).map(str::to_owned),
        HirStmt::Expr(e) => sema::body_path_string(b, e),
        _ => None,
    })
}
impl Owner<'_, '_> {
    fn event(&mut self, fields: Block) -> Result<()> {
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
            if let Some(key) = k {
                let pos = self.records[r].payload.len();
                self.records[r].symbols.push((pos, key.clone()));
            }
            let key = u32::MAX;
            let encoded = self
                .image
                .encoded
                .as_ref()
                .and_then(|types| types.id(*t))
                .ok_or(INVALID)?;
            self.records[r].payload.extend([key, u32::from(encoded)]);
        }
        self.end(r + 1)?;
        self.end(r)
    }
    fn write_intent(&mut self, fields: Block) -> Result<()> {
        let b = self.body;
        let r = self.start(Tag::EmitOp, None);
        self.records[r].flags = 1;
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
            let name = target(b, path).ok_or(INVALID)?;
            let place = self.locals.get(&name).cloned().ok_or(INVALID)?;
            let w = self.start(Tag::Writable, Some(&name));
            ty = Some(place.ty);
            dest.push(self.bind(w, "place", place, None)?);
            let index = self.records[w].refs[0];
            self.records[t].refs.push(index);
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
        self.records[r].payload.push(src);
        self.records[r].payload.extend(dest);
        self.end(r)
    }
    fn emit(&mut self, fields: Block) -> Result<()> {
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
            let mut value = self.expr(e, Some(expected))?;
            if let E::Load {
                opcode: OP_LOAD_PARAM,
                ..
            } = value.kind
                && value.ty & !NULLABLE_TYPE_BIT != expected & !NULLABLE_TYPE_BIT
            {
                value.ty = expected;
            }
            let arg = self.start(Tag::Arg, key);
            let dag = self.bind(arg, &name, value, Some(short(index)?))?;
            if let Some(key) = key {
                let pos = self.records[r].payload.len() + 2;
                self.records[r].symbols.push((pos, key.to_string()));
            }
            let field = u32::MAX;
            self.records[r].payload.extend([dag, count(index)?, field]);
        }
        if written.len() != signature.len() {
            return Err(INVALID);
        }
        self.records[r].flags = u16::from(signature.first().is_some_and(|(n, _)| n.is_some())) << 1;
        self.end(r)
    }
}
