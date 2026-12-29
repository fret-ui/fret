use super::*;
use crate::model::nodes::{Controller, NativeProperty};
use crate::model::resources::{mod_composite_property, mod_property_cost};

// Only the active owner borrows the image and resolver. Calls suspend the
// remaining owner-local state until their records or value have been emitted.
pub(super) struct SuspendedOwner<'a> {
    id: u16,
    origin: OwnerId,
    kind: DagOwnerKind,
    body: &'a BodyHir,
    locals: BTreeMap<String, Expr>,
    bindings: Vec<Binding>,
    guards: Vec<u32>,
    params: Vec<(u16, u16)>,
    records: Vec<records::Record>,
    style: guards::StyleScope,
    depth: u16,
    pruned_ifs: HashMap<Block, bool>,
}
impl<'a> Owner<'a, '_> {
    pub(super) fn enter_owner(&mut self, origin: OwnerId, body: &'a BodyHir) -> SuspendedOwner<'a> {
        SuspendedOwner {
            id: self.id,
            origin: std::mem::replace(&mut self.origin, origin),
            kind: self.kind,
            body: std::mem::replace(&mut self.body, body),
            locals: std::mem::take(&mut self.locals),
            bindings: std::mem::take(&mut self.bindings),
            guards: std::mem::take(&mut self.guards),
            params: std::mem::take(&mut self.params),
            records: std::mem::take(&mut self.records),
            style: std::mem::take(&mut self.style),
            depth: std::mem::take(&mut self.depth),
            pruned_ifs: std::mem::take(&mut self.pruned_ifs),
        }
    }
    pub(super) fn resume_owner(&mut self, saved: SuspendedOwner<'a>) {
        self.id = saved.id;
        self.origin = saved.origin;
        self.kind = saved.kind;
        self.body = saved.body;
        self.locals = saved.locals;
        self.bindings = saved.bindings;
        self.guards = saved.guards;
        self.params = saved.params;
        self.records = saved.records;
        self.style = saved.style;
        self.depth = saved.depth;
        self.pruned_ifs = saved.pruned_ifs;
    }
}

pub(super) struct Record {
    pub(super) tag: Tag,
    pub(super) name: Option<String>,
    pub(super) handle: Option<String>,
    pub(super) source_node: Option<NodeId>,
    correspondence: Option<[u8; 32]>,
    entries: Vec<String>,
    symbols: Vec<(usize, String)>,
    type_patches: Vec<(usize, u16)>,
    output_patches: Vec<(usize, String, String)>,
    pub(super) attachment: Option<attachments::Leaf>,
    pub(super) flags: u16,
    pub(super) size: u32,
    refs: Vec<u32>,
    pub(super) payload: Vec<u32>,
}

pub(super) struct BuiltOverride {
    pub name: String,
    pub part: String,
    pub id: u16,
    pub origin: OwnerId,
    pub caps: u8,
    pub peak: u8,
    pub guards: Vec<u32>,
    pub tracks: Vec<u8>,
    pub bindings: Vec<Binding>,
    pub records: Vec<Record>,
}

fn portal(b: &BodyHir, st: HirStmt) -> Option<Handle<Attachment>> {
    let HirStmt::Attach(id) = st else { return None };
    matches!(
        b.attachments().get(id)?.kind,
        AttachmentKind::Directive(fret_syntax::BuiltinDirective::Portal)
    )
    .then_some(id)
}
type StyleArm = (Option<ExprId>, Option<Handle<HirPattern>>, Block);

#[derive(Clone, Copy)]
struct NodeSite {
    root: bool,
    callee_rank: Option<usize>,
}

type NodeContext<'a> = (
    &'a str,
    &'a mut BTreeMap<String, u32>,
    Option<Block>,
    NodeSite,
);
struct NodeFields {
    name: String,
    values: BTreeMap<String, u32>,
    children: Option<Block>,
    site: NodeSite,
}
enum RecordJob<'d> {
    Build(&'d str, &'d [String], bool),
    Block(Block, Tag, Option<Box<NodeFields>>),
    Conditional(Block),
}
type RecordFrame<'s, 'c, 'a, 'u, 'd> = crate::hir::worklist::Frame<
    's,
    'c,
    Owner<'a, 'u>,
    RecordJob<'d>,
    Result<BTreeMap<String, u32>>,
>;
impl Owner<'_, '_> {
    pub(super) fn build(&mut self, name: &str, entries: &[String], public: bool) -> Result<()> {
        self.emit_records(RecordJob::Build(name, entries, public))
    }
    fn emit_records(&mut self, root: RecordJob<'_>) -> Result<()> {
        crate::hir::worklist::run(self, root, async |mut frame, job| {
            match job {
                RecordJob::Build(name, entries, public) => {
                    frame.emit_owner(name, entries, public).await?
                }
                RecordJob::Conditional(block) => frame.conditional(block).await?,
                RecordJob::Block(block, tag, mut fields) => {
                    let context = fields
                        .as_mut()
                        .map(|f| (f.name.as_str(), &mut f.values, f.children, f.site));
                    frame.emit_block(block, tag, context).await?;
                    if let Some(f) = fields {
                        return Ok(f.values);
                    }
                }
            }
            Ok(BTreeMap::new())
        })
        .map(drop)
    }
}
impl Image {
    // Handlers and forwarded events belong to the call site. The callee may
    // have been emitted earlier, or another specialization may be active.
    fn call_event(&self, owner: OwnerId, rank: Option<usize>, event: &str) -> Option<&Payload> {
        rank.and_then(|r| self.projections.get(&r)?.events.get(event))
            .or_else(|| self.events.get(&(owner, event.to_owned())))
    }
}

type DelayedHandler = (usize, Block, BTreeMap<String, Expr>, usize);
struct NodeRecord {
    idx: usize,
    tag: String,
    callee: Option<OwnerId>,
    variant: Option<(usize, u16)>,
    values: BTreeMap<String, u32>,
    wrapper_root: bool,
    providers: bool,
    instantiated: bool,
}
impl Owner<'_, '_> {
    fn rec(&self, idx: usize) -> Result<&Record> {
        self.records.get(idx).ok_or(INVALID)
    }

    pub(super) fn rec_mut(&mut self, idx: usize) -> Result<&mut Record> {
        self.records.get_mut(idx).ok_or(INVALID)
    }

    pub(super) fn start(&mut self, tag: Tag, name: Option<&str>) -> usize {
        let idx = self.records.len();
        self.records.push(Record {
            tag,
            name: name.map(str::to_owned),
            handle: None,
            source_node: None,
            correspondence: None,
            entries: Vec::new(),
            symbols: Vec::new(),
            type_patches: Vec::new(),
            output_patches: Vec::new(),
            attachment: None,
            flags: 0,
            size: 1,
            refs: Vec::new(),
            payload: Vec::new(),
        });
        idx
    }

    pub(super) fn end(&mut self, idx: usize) -> Result<()> {
        let size = count(self.records.len().checked_sub(idx).ok_or(INVALID)?)?;
        self.rec_mut(idx)?.size = size;
        Ok(())
    }

    fn bind_ex(
        &mut self,
        idx: usize,
        name: &str,
        mut value: Expr,
        slot: Option<u16>,
        style_prop: Option<String>,
    ) -> Result<u32> {
        let is_mod = matches!(self.kind, DagOwnerKind::ModOverride | DagOwnerKind::ModSkin);
        if is_mod {
            let folded = crate::model::tokens::fold(value.clone());
            let profile = self.image.profile;
            let normalized =
                if name == "box_shadow" && self.image.types.list_elem(folded.ty).is_some() {
                    self.image
                        .types
                        .mod_shadow_list(&profile, folded)
                        .map(|(record, extra)| {
                            self.image.mod_extra_offscreen =
                                self.image.mod_extra_offscreen.saturating_add(extra);
                            record
                        })
                } else {
                    mod_property_cost(&self.image.types, &profile, name, &folded).map(|_| folded)
                };
            let Some(folded) = normalized else {
                let u = self.resolver.universe;
                self.image.diagnostic = Some(CompilerDiagnostic::error(
                    "E613",
                    u.path(self.origin.file),
                    u.snapshot(self.origin.file)
                        .and_then(|snap| sema::owner_span(snap, self.origin)),
                    format!("`{name}` exceeds the Mod property bounds"),
                ));
                return Err(LoadError::ModPolicyOrBoundsViolation);
            };
            if mod_composite_property(name) {
                let (offscreen, radius) =
                    mod_property_cost(&self.image.types, &profile, name, &folded)
                        .ok_or(LoadError::ModPolicyOrBoundsViolation)?;
                self.image.mod_composite_offscreen = self
                    .image
                    .mod_composite_offscreen
                    .checked_add(offscreen)
                    .ok_or(CAP)?;
                self.image.mod_max_blur = self.image.mod_max_blur.max(radius);
                value = folded;
            }
        }
        if self.image.max_depths.contains_key(&self.origin) {
            value = crate::model::tokens::fold(value);
        }
        let dag = count(self.image.dags.len())?;
        let pkg = self
            .resolver
            .universe
            .scope(self.origin.file)
            .ok_or(INVALID)?
            .package;
        self.image.dags.push(Dag {
            owner: self.kind,
            owner_id: self.id,
            root: value,
        });
        self.image.binding_meta.push(BindingMeta {
            dag,
            style_prop,
            pkg,
        });
        let binding_idx = count(self.bindings.len())?;
        self.rec_mut(idx)?.refs.push(binding_idx);
        self.bindings.push(Binding {
            name: name.into(),
            dag,
            slot: slot.unwrap_or(u16::MAX),
        });
        Ok(dag)
    }

    pub(super) fn bind(
        &mut self,
        idx: usize,
        name: &str,
        value: Expr,
        slot: Option<u16>,
    ) -> Result<u32> {
        self.bind_ex(idx, name, value, slot, None)
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn block(&mut self, block: Block, tag: Tag, node: Option<NodeContext<'_>>) -> Result<()> {
        if let Some((name, values, children, site)) = node {
            let context = NodeFields {
                name: name.to_owned(),
                values: std::mem::take(values),
                children,
                site,
            };
            *values = self
                .child(RecordJob::Block(block, tag, Some(Box::new(context))))
                .await?;
        } else {
            self.child(RecordJob::Block(block, tag, None)).await?;
        }
        Ok(())
    }
    async fn emit_owner(&mut self, name: &str, entries: &[String], public: bool) -> Result<()> {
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

    fn channel(&mut self, block: Block, control: Control) -> Result<()> {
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
            let mut value = self.expr(e, Some(ty))?;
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
            if ty == TY_NUMBER_ID && matches!(value.ty, TY_INT_ID | TY_RATIO_ID) {
                value = crate::model::tokens::fold(Expr::new(
                    ty,
                    E::Unary {
                        opcode: OP_PURE_ARITH,
                        mode: dag::ARITH_NUMBER,
                        value,
                    },
                ));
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

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn emit_block(
        &mut self,
        block: Block,
        tag: Tag,
        mut node: Option<NodeContext<'_>>,
    ) -> Result<()> {
        let parent_locals =
            matches!(tag, Tag::Body | Tag::NodeBody | Tag::Handler).then(|| self.locals.clone());
        let idx = if tag == Tag::WhenBlock {
            self.records.len().checked_sub(1).ok_or(INVALID)?
        } else {
            self.start(tag, None)
        };
        let b = self.body;
        if tag == Tag::ComponentBody {
            self.export_events()?;
        }
        let mut delayed = Vec::new();
        let native = node.as_ref().is_some_and(|(tag, _, _, _)| {
            Controller::for_node_tag(tag).is_some()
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
            if tag == Tag::NodeBody && portal(b, st).is_some() {
                continue;
            }
            self.block_stmt(st, tag, &mut node, native, &mut delayed)
                .await?;
        }
        if !delayed.is_empty() {
            self.delayed_handlers(delayed, &node).await?;
        }
        if let Some(locals) = parent_locals {
            self.locals = locals;
        }
        self.end(idx)
    }
}

impl Owner<'_, '_> {
    fn export_events(&mut self) -> Result<()> {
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

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn block_stmt(
        &mut self,
        st: HirStmt,
        tag: Tag,
        node: &mut Option<NodeContext<'_>>,
        native: bool,
        delayed: &mut Vec<DelayedHandler>,
    ) -> Result<()> {
        let b = self.body;
        match st {
            HirStmt::Attach(a) => self.directive(a),
            HirStmt::Motion(Motion::Choreography, fields) => self.choreography(fields),
            HirStmt::Modifier(_) if tag == Tag::Frame => Ok(()),
            HirStmt::Control(Control::Scope, scope) if tag == Tag::Frame => {
                self.block(scope, Tag::SkinLeafBody, None).await
            }
            HirStmt::Control(Control::If, block) => self.conditional(block).await,
            HirStmt::Control(Control::Override, fields) => {
                self.skin_part(fields, Tag::OverridePart).await
            }
            HirStmt::Control(Control::Part, fields) => self.skin_part(fields, Tag::PartSkin).await,
            HirStmt::Control(Control::Mask, block) => self.context_mask(block),
            HirStmt::Control(Control::CommandContext, block) => {
                self.block(block, Tag::CommandContext, None).await
            }
            HirStmt::Control(Control::Match, block) => {
                self.match_node(block, tag == Tag::Handler).await
            }
            HirStmt::Control(Control::On(_), block) if native => {
                delayed.push((
                    self.records.len(),
                    block,
                    self.locals.clone(),
                    self.image.tracks.len(),
                ));
                Ok(())
            }
            HirStmt::Control(Control::On(_), block) => self.on(block, node.as_ref()).await,
            HirStmt::Control(Control::Set, block) => self.set(block),
            HirStmt::Control(Control::Spread(_), fields) => self.skin_spread(fields),
            HirStmt::Declare(Declaration::Event, fields) => self.event(fields),
            HirStmt::Control(Control::Emit, fields) => self.emit(fields),
            HirStmt::Control(Control::WriteIntent, fields) => self.write_intent(fields),
            HirStmt::Control(Control::Fill(_), block) => {
                self.fill(block, node.as_ref().map(|v| v.0)).await
            }
            HirStmt::Slot(id) => self.slot(id).await,
            HirStmt::Forward(h) => self.forward(h, node.as_ref()).await,
            HirStmt::Control(Control::ExportGroup(_), block) => {
                self.export_group(block, node.as_ref()).await
            }
            HirStmt::Declare(
                kind @ (Declaration::Let
                | Declaration::State
                | Declaration::Computed
                | Declaration::Output),
                block,
            ) => self.local(kind, block),
            HirStmt::Control(Control::For, block) => self.for_loop(block).await,
            HirStmt::Control(op @ (Control::Provide(_) | Control::Consume(_)), block) => {
                self.channel(block, op)
            }
            HirStmt::Node(id) => self.node(id, b.nodes().get(id).ok_or(INVALID)?).await,
            HirStmt::Attr(a) => self.attribute(a, tag, node),
            HirStmt::StateScope(_) | HirStmt::Pattern(_) => Ok(()),
            HirStmt::Rule(_) | HirStmt::SkinMatch(_) => self.style_rule(st, node).await,
            _ => Err(INVALID),
        }
    }

    async fn skin_part(&mut self, fields: Block, tag: Tag) -> Result<()> {
        let b = self.body;
        let name = target(b, fields).ok_or(INVALID)?;
        let r = self.start(tag, Some(&name));
        self.block(nested(b, fields, Control::Scope)?, Tag::SkinLeafBody, None)
            .await?;
        self.end(r)
    }
}

impl Owner<'_, '_> {
    fn context_mask(&mut self, block: Block) -> Result<()> {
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

    fn skin_spread(&mut self, fields: Block) -> Result<()> {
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
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn export_group(&mut self, block: Block, node: Option<&NodeContext<'_>>) -> Result<()> {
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
    fn attribute(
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
                r.flags = sema::resolve_caps(b, caps).0.into();
                for cap in caps.get(b.caps().values()).ok_or(INVALID)? {
                    for &k in cap.exclusions.get(b.names()).ok_or(INVALID)? {
                        let name = b.text(k).ok_or(INVALID)?;
                        let aliases = sema::root_keys(name);
                        for key in aliases
                            .iter()
                            .copied()
                            .chain(aliases.is_empty().then_some(name))
                        {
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
        // Direction keywords share spelling with state predicates.
        let hint = hint.or_else(|| {
            (label == "direction" || matches!(native, Some(NativeProperty::Keyword(_))))
                .then_some(TY_U64_ID)
        });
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
            self.expr(e.ok_or(INVALID)?, hint)?
        };
        if param.is_none()
            && matches!(label, "texture" | "fallback_texture")
            && expr.ty & !NULLABLE_TYPE_BIT != TY_ASSET_IMAGE_ID
            && expr.ty != TY_NULL_LITERAL
        {
            self.image.diagnostic = Some(CompilerDiagnostic::error(
                "E205",
                self.resolver.universe.path(self.origin.file),
                None,
                "expression type must be AssetRef<Image>?",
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
            && matches!(
                label,
                "border" | "border_start" | "border_end" | "border_top" | "border_bottom"
            )
            && node.as_ref().is_some_and(|(tag, _, _, _)| {
                self.resolver
                    .universe
                    .resolve(self.origin.file, tag)
                    .is_some_and(|s| s.kind == ItemKind::Component)
            })
            && let E::Composite { slots } = &expr.kind
        {
            // Width and ink travel through different root capabilities. Keep each
            // authored atomic field on exactly one forwarding path.
            for (i, (_, field)) in slots
                .iter()
                .filter(|(_, v)| v.ty != TY_NULL_LITERAL)
                .enumerate()
            {
                let key = match field.ty & !NULLABLE_TYPE_BIT {
                    TY_LENGTH_ID => format!("{label}_width"),
                    TY_COLOR_ID => format!("{label}_color"),
                    _ => "border_style".to_owned(),
                };
                let idx = if i == 0 {
                    self.rec_mut(r)?.name = Some(key.clone());
                    r
                } else {
                    self.start(Tag::Actual, Some(&key))
                };
                self.bind_ex(idx, &key, field.clone(), None, Some(key.clone()))?;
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
            let pair = match label {
                "radius_start" => Some(["radius_top_start", "radius_bottom_start"]),
                "radius_end" => Some(["radius_top_end", "radius_bottom_end"]),
                "radius_top" => Some(["radius_top_start", "radius_top_end"]),
                "radius_bottom" => Some(["radius_bottom_start", "radius_bottom_end"]),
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
                let value = self.expr(e, Some(TY_BOOL_ID))?;
                let cascade = parent.child(
                    guards::axes(&value),
                    sema::lut::enabled_only(self.body, e),
                    sema::lut::preference_override(self.body, e),
                );
                (value, cascade)
            }
        } else {
            (guards::literal(true), parent.otherwise(*previous))
        };
        *previous = cascade;
        let value = if ladder {
            let effective = if cascade.auto_disabled_gate {
                guards::and(
                    value.clone(),
                    guards::not(guards::pseudo(PseudoStateMask::DISABLED)),
                )
            } else {
                value.clone()
            };
            let next = guards::not(effective);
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
        self.rec_mut(r)?.flags =
            u16::from(cascade.tier) | (u16::from(cascade.auto_disabled_gate) * WHEN_AUTO_DISABLED);
        self.style.cascade = cascade;
        let dag = self.bind(r, "when", value, None)?;
        self.guards.push(dag);
        self.rec_mut(r)?.payload.push(dag);
        Ok(r)
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn style_rule(&mut self, st: HirStmt, node: &mut Option<NodeContext<'_>>) -> Result<()> {
        let arms = self.rule_arms(st)?;
        let ladder = arms.len() > 1;
        let mut remaining = None;
        let parent = self.style.cascade;
        let mut previous = parent;
        for (condition, pattern, effects) in arms {
            let r =
                self.start_style_arm(condition, pattern, ladder, &mut previous, &mut remaining)?;
            let mut conditional = BTreeMap::new();
            let child_ctx = node
                .as_ref()
                .map(|(n, _, children, site)| (*n, &mut conditional, *children, *site));
            self.block(effects, Tag::WhenBlock, child_ctx).await?;
            self.style.cascade = parent;
            self.inherit_secret_style(node, conditional);
            self.end(r)?;
        }
        Ok(())
    }
}

impl Owner<'_, '_> {
    fn inherit_secret_style(
        &self,
        node: &mut Option<NodeContext<'_>>,
        conditional: BTreeMap<String, u32>,
    ) {
        if let Some((_, values, _, _)) = node {
            for (key, dag) in conditional {
                if matches!(key.as_str(), "text" | "content" | "value" | "@secret")
                    && self.image.dags.get(dag as usize).is_some_and(|d| {
                        self.image.types.taint(d.root.ty) == crate::model::Taint::OuterSecret
                    })
                {
                    values.insert("@secret".into(), dag);
                }
            }
        }
    }

    // Native event types depend on all body properties. Check handlers last,
    // then restore their lexical record positions without reordering the DAG.
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn delayed_handlers(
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

    // A first call can allocate a specialized owner while the caller still has
    // bindings to emit. Keep its records until its turn in the template section.
    async fn instantiate(
        &mut self,
        origin: OwnerId,
        rank: usize,
        id: u16,
        node: NodeId,
    ) -> Result<()> {
        let proj = self.image.projections.get(&rank).ok_or(INVALID)?;
        let caller = proj.caller;
        let reserved = proj.reserved;
        let rec_depth = proj.depth;
        let pruned_ifs = proj.pruned_ifs.clone();
        if caller != self.image.owner_ranks.get(&self.id).map(|&r| (r, node))
            || self.image.staged.contains_key(&id)
        {
            return Ok(());
        }
        if !self.image.compiling.insert(id) || self.image.compiling.len() > 64 {
            return Err(CAP);
        }
        let (snap, item, body) = self.resolver.universe.body(origin).ok_or(INVALID)?;
        let base_name = snap.items().name(item).ok_or(INVALID)?;
        let slots = (self.image.next_slot, self.image.next_state);
        let previous = self.image.active_ranks.get(&origin).copied();
        self.image.activate(origin, rank);
        let caller = self.enter_owner(origin, body);
        self.id = id;
        self.kind = DagOwnerKind::AppComponent;
        self.depth = rec_depth;
        self.pruned_ifs = pruned_ifs;
        let built = self.child(RecordJob::Build(base_name, &[], false)).await;
        let staged = (
            std::mem::take(&mut self.bindings),
            std::mem::take(&mut self.records),
        );
        self.resume_owner(caller);
        if let Some(previous) = previous.filter(|&old| old != rank) {
            self.image.activate(origin, previous);
        }
        built?;
        self.image.staged.insert(id, staged);
        self.image.next_slot = slots.0.checked_add(reserved).ok_or(CAP)?;
        self.image.next_state = slots.1;
        self.image.compiling.remove(&id);
        Ok(())
    }

    async fn node(&mut self, node: Handle<HirNode>, n: &HirNode) -> Result<()> {
        let parent_count = std::mem::take(&mut self.style.count);
        let mut record = self.start_node(node, n)?;
        for &s in self.body.block(n.children).ok_or(INVALID)? {
            self.node_child(node, n, &mut record, s).await?;
        }
        self.style.count = parent_count;
        self.finish_node(node, n, record).await
    }
}

impl Owner<'_, '_> {
    fn start_node(&mut self, node: NodeId, n: &HirNode) -> Result<NodeRecord> {
        let b = self.body;
        let tag = sema::nominal_name(b, n.tag).ok_or(INVALID)?;
        let idx = self.start(Tag::Node, Some(&tag));
        self.rec_mut(idx)?.source_node = Some(node);
        self.rec_mut(idx)?.handle = n.handle.and_then(|id| match *b.exprs().get(id)? {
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
        let wrapper_root = self.image.controllers.contains_key(&self.origin)
            && sema::component::component_body_block(b)
                .and_then(|block| b.block(block))
                .is_some_and(|stmts| stmts.contains(&HirStmt::Node(node)));
        if self
            .resolver
            .universe
            .component_contracts
            .get(&self.origin)
            .is_some_and(|contract| {
                contract.single_flow_root
                    && contract.wraps.as_ref().is_some_and(|w| w.is_text_input)
                    && contract
                        .parameters
                        .values()
                        .any(|p| p.taint != crate::model::Taint::Public)
                    && wrapper_root
            })
        {
            self.rec_mut(idx)?.flags |= ROM_NODE_LOCKED_SECRET_TEXT;
        }
        if let Some(w) = b
            .block(b.root().fields)
            .ok_or(INVALID)?
            .iter()
            .find_map(|s| {
                if let HirStmt::Wraps(_, role) = s {
                    *role
                } else {
                    None
                }
            })
            && !self
                .records
                .iter()
                .take(idx)
                .any(|r| r.tag == Tag::Node && r.size == 1)
        {
            self.wire(w)?;
        }
        Ok(NodeRecord {
            idx,
            tag,
            callee,
            variant,
            values: BTreeMap::new(),
            wrapper_root,
            providers: false,
            instantiated: false,
        })
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn node_child(
        &mut self,
        node: NodeId,
        n: &HirNode,
        record: &mut NodeRecord,
        s: HirStmt,
    ) -> Result<()> {
        let b = self.body;
        if matches!(s, HirStmt::Control(Control::Scope, _)) {
            if let HirStmt::Control(_, block) = s {
                for &item in b.block(block).ok_or(INVALID)? {
                    if let Some(id) = portal(b, item) {
                        self.directive(id)?;
                    }
                }
            }
            self.providers(record.idx, n)?;
            record.providers = true;
        }
        match s {
            HirStmt::Attach(a) => self.directive(a)?,
            HirStmt::StateScope(_) => {}
            HirStmt::Part(part) => self.node_part(part)?,
            HirStmt::Control(Control::Actuals, block) => {
                self.block(
                    block,
                    Tag::Actuals,
                    Some((
                        &record.tag,
                        &mut record.values,
                        Some(n.children),
                        NodeSite {
                            root: record.wrapper_root,
                            callee_rank: record.variant.map(|(rank, _)| rank),
                        },
                    )),
                )
                .await?;
                if let (Some(callee), Some((rank, id))) = (record.callee, record.variant) {
                    record.instantiated = true;
                    self.instantiate(callee, rank, id, node).await?;
                }
            }
            HirStmt::Control(Control::Scope, block) => {
                let body = b.block(block).ok_or(INVALID)?;
                if record.callee.is_some() && !body.is_empty() && body.iter().all(|s| matches!(*s,HirStmt::Control(Control::ExportGroup(_),group) if b.block(group).is_some_and(<[_]>::is_empty))) {return Ok(());}
                let start = self.records.len();
                self.block(
                    block,
                    Tag::NodeBody,
                    Some((
                        &record.tag,
                        &mut record.values,
                        Some(n.children),
                        NodeSite {
                            root: record.wrapper_root,
                            callee_rank: record.variant.map(|(rank, _)| rank),
                        },
                    )),
                )
                .await?;
                self.scroll_scope_refs(start)?;
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }
}

impl Owner<'_, '_> {
    fn node_part(&mut self, part: Handle<VisualPart>) -> Result<()> {
        let b = self.body;
        let part = b.parts().get(part).ok_or(INVALID)?;
        let r = self.start(Tag::PartSpec, b.text(part.name));
        self.rec_mut(r)?.flags = u16::from(part.exported);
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
            self.rec_mut(r)?
                .symbols
                .push((0, b.text(inner).ok_or(INVALID)?.to_owned()));
            self.rec_mut(r)?.payload.push(0);
        }
        Ok(())
    }

    fn scroll_scope_refs(&mut self, start: usize) -> Result<()> {
        if start >= 2
            && self
                .records
                .get(start - 1)
                .is_some_and(|r| r.tag == Tag::DirectivePayload && r.size == 1)
            && self
                .records
                .get(start - 2)
                .is_some_and(|r| r.name.as_deref() == Some("scroll_scope"))
        {
            let refs = self.rec(start - 1)?.refs.clone();
            self.rec_mut(start)?.refs = refs;
        }
        Ok(())
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn finish_node(&mut self, node: NodeId, n: &HirNode, record: NodeRecord) -> Result<()> {
        let NodeRecord {
            idx,
            tag,
            callee,
            variant,
            values,
            wrapper_root: _,
            providers,
            instantiated,
        } = record;
        if !providers {
            self.providers(idx, n)?;
        }
        if !instantiated && let (Some(callee), Some((rank, id))) = (callee, variant) {
            self.instantiate(callee, rank, id, node).await?;
        }
        if let Some(sym) = self.resolver.universe.resolve(self.origin.file, &tag)
            && sym.kind == ItemKind::Component
        {
            let callee_id = if let Some((_, id)) = variant {
                id
            } else {
                *self.image.owners.get(&sym.owner).ok_or(INVALID)?
            };
            let r = self.rec_mut(idx)?;
            r.flags |= ROM_NODE_COMPONENT;
            r.payload.push(u32::from(callee_id));
        } else {
            let get = |key: &str| values.get(key).copied().unwrap_or(u32::MAX);
            let scalar = |key: &str| match self.image.dags.get(get(key) as usize)?.root.kind {
                E::Constant(Constant::Bits(x)) => Some(x),
                _ => None,
            };
            let mut flags = self.rec(idx)?.flags;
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
                    flags |= flag;
                }
            }
            if ["text", "value", "content", "@secret"].iter().any(|k| {
                self.image.dags.get(get(k) as usize).is_some_and(|d| {
                    self.image.types.taint(d.root.ty) == crate::model::Taint::OuterSecret
                })
            }) && matches!(
                tag.as_str(),
                "text_input" | "text_area" | "text" | "rich_text"
            ) {
                flags |= ROM_NODE_LOCKED_SECRET_TEXT;
            }
            if scalar("visible") == Some(0) {
                flags |= ROM_NODE_HIDDEN;
            }
            let mut text_payload = Vec::new();
            if matches!(tag.as_str(), "text" | "rich_text") {
                flags |= ROM_NODE_TEXT;
                if scalar("truncate") == Some(1) {
                    flags |= ROM_NODE_TRUNCATE;
                }
                let content = [tag.as_str(), "text", "value", "content"]
                    .into_iter()
                    .find_map(|k| values.get(k).copied())
                    .unwrap_or(u32::MAX);
                let max_lines = scalar("max_lines")
                    .and_then(|bits| u16::try_from(bits).ok())
                    .unwrap_or(0);
                text_payload.extend([
                    content,
                    get("truncate"),
                    get("max_lines"),
                    get("text_outline"),
                    get("text_shadow"),
                    u32::from(max_lines),
                ]);
            }
            let r = self.rec_mut(idx)?;
            r.flags = flags;
            r.payload.extend(text_payload);
        }
        if let Some(handle) = self.rec(idx)?.handle.clone()
            && let Some(outputs) = self
                .image
                .outputs
                .get(&(self.origin, handle.clone()))
                .cloned()
        {
            let r = self.rec_mut(idx)?;
            for (name, (slot, ty)) in outputs {
                let sym_pos = r.payload.len();
                r.symbols.push((sym_pos, name.clone()));
                r.payload.push(0);
                let slot_pos = r.payload.len();
                r.output_patches.push((slot_pos, handle.clone(), name));
                r.payload.push(slot.into());
                let ty_pos = r.payload.len();
                r.type_patches.push((ty_pos, ty));
                r.payload.push(0);
            }
        }
        self.end(idx)
    }
}

impl Owner<'_, '_> {
    // Match the loader's sibling scopes. Branches are transparent and inactive
    // arms participate in correspondence just like the selected arm.
    fn loop_symbols(&mut self) -> Result<()> {
        let mut scopes = Vec::new();
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for (index, record) in self.records.iter().enumerate() {
            while scopes.last().is_some_and(|&(_, end)| end <= index) {
                scopes.pop();
            }
            if record.tag == Tag::ForNode {
                let [_, _, _, _, _, lo, hi] = record.payload.as_slice() else {
                    return Err(INVALID);
                };
                groups
                    .entry((scopes.last().copied(), *lo, *hi))
                    .or_default()
                    .push(index);
            }
            if matches!(record.tag, Tag::Node | Tag::ForNode | Tag::FillSlot) {
                scopes.push((index, index.checked_add(record.size as usize).ok_or(CAP)?));
            }
        }
        for members in groups.values().filter(|group| group.len() > 1) {
            let mut hash = crate::Blake3Hasher::new();
            let mut seen = BTreeSet::new();
            for &index in members {
                let digest = self.rec(index)?.correspondence.ok_or(INVALID)?;
                seen.insert(digest);
                hash.update(&digest);
            }
            if seen.len() == members.len() {
                let symbol = format!("loop-group:{}", crate::public_interface::digest_hex(hash));
                for &index in members {
                    self.rec_mut(index)?.name = Some(symbol.clone());
                }
            }
        }
        Ok(())
    }

    pub(super) fn write(mut self, name: &str, bytes: &mut Vec<u8>) -> Result<()> {
        self.loop_symbols()?;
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
            for entry in r.entries {
                r.payload.push(image.strings.id(&entry)?);
            }
            for (at, symbol) in r.symbols {
                *r.payload.get_mut(at).ok_or(INVALID)? = image.strings.id(&symbol)?;
            }
            for (at, raw_ty) in r.type_patches {
                let types = image.encoded.as_ref().ok_or(INVALID)?;
                *r.payload.get_mut(at).ok_or(INVALID)? =
                    u32::from(types.id(raw_ty).ok_or(INVALID)?);
            }
            halves(bytes, [r.tag as u16, short(r.refs.len())?]);
            let mut id = |name: Option<String>| name.map_or(Ok(u32::MAX), |n| image.strings.id(&n));
            if let Some(leaf) = r.attachment {
                words(bytes, [1, 0, leaf.raw()?]);
            } else {
                words(bytes, [r.size, id(r.name)?, id(r.handle)?]);
            }
            halves(bytes, [r.flags, short(r.payload.len())?]);
            words(bytes, r.refs);
            words(bytes, r.payload);
        }
        for b in self.bindings {
            let expr = &image.dags.get(b.dag as usize).ok_or(INVALID)?.root;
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
        // All LUTs in the section share the header stride.
        let lut_wide = self.image.wide;
        let dense = guards::dense(t, lut_wide)?;
        let id = *self.image.skins.get(&self.origin).ok_or(INVALID)?;
        let variants = t.axes.iter().product();
        let params = short(t.axes.len())?;
        let rows = short(dense.rows.len())?;
        let entries = short(dense.entries.len())?;
        if lut_wide {
            let mask = PseudoStateMask::from_raw(dense.mask)?;
            bytes.extend(
                SkinLutHeader::default()
                    .with(|h| {
                        h.owner = self.id;
                        h.variants = variants;
                        h.param_count = params;
                        h.row_count = rows;
                        h.entry_count = entries;
                        h.pseudo_mask = mask;
                        h.id = id;
                    })
                    .encode_20b(),
            );
        } else {
            halves(
                bytes,
                [self.id, dense.mask as u16, variants, params, rows, entries],
            );
            words(bytes, [id]);
        }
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
        for row in &dense.rows {
            words(bytes, [count(row.len())?]);
            for &(idx, dynamic) in row {
                words(
                    bytes,
                    [*self.guards.get(idx).ok_or(INVALID)?, dynamic.into()],
                );
            }
        }
        halves(bytes, dense.entries);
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

    fn directive(&mut self, id: Handle<Attachment>) -> Result<()> {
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

// The ABI accelerates conjunctions of positive and negative pseudo-state tests.
// More general guards retain a DAG reference and no prefilter.
pub(super) fn pseudo_masks(expr: &Expr) -> Option<[u32; 2]> {
    let mut masks = [0; 2];
    let mut pending = vec![expr];
    let mut seen = std::collections::HashSet::new();
    while let Some(expr) = pending.pop() {
        if !seen.insert(expr.id()) {
            continue;
        }
        match &expr.kind {
            E::Load {
                opcode: OP_LOAD_PSEUDO_STATE,
                a,
                b,
            } => masks[0] |= u32::from(*a) | u32::from(*b) << 16,
            E::Unary {
                opcode: OP_PURE_ARITH,
                mode: dag::ARITH_NOT,
                value,
            } => match value.kind {
                E::Load {
                    opcode: OP_LOAD_PSEUDO_STATE,
                    a,
                    b,
                } => masks[1] |= u32::from(a) | u32::from(b) << 16,
                _ => return None,
            },
            E::Branch { condition, yes, no }
                if matches!(no.kind, E::Constant(Constant::Bits(0))) =>
            {
                pending.extend([yes, condition]);
            }
            _ => return None,
        }
    }
    Some(masks)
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
    /// Phase 2 (Mod): Build override owners, DAGs, guards, and per-override motion tracks
    /// before type encoding & final serialization.
    pub(super) fn build_overrides(
        &mut self,
        i: &Inputs,
        resolver: &mut HirResolver<'_>,
        patches: &[OwnerId],
        target: Option<PackageId>,
        admission: &mut StaticAdmissionSummary,
    ) -> Result<Vec<BuiltOverride>> {
        let mut parts = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut pending: Vec<crate::query::FileId> = target
            .and_then(|p| i.specs.get(&p))
            .map(|spec| {
                spec.entry
                    .into_iter()
                    .chain(spec.exports.values().copied())
                    .collect()
            })
            .unwrap_or_default();
        let mut endpoints = BTreeMap::<(&str, &str), usize>::new();
        while let Some(file) = pending.pop() {
            if !seen.insert(file) {
                continue;
            }
            let Some(scope) = i.scopes.get(&file) else {
                continue;
            };
            pending.extend(scope.direct_imports.values().copied());
            let Some(snap) = i.snapshots.get(&file) else {
                continue;
            };
            let Some(lib) = i.libraries.get(&scope.package) else {
                continue;
            };
            for (_, h) in snap.items().items().iter() {
                if let Some(c) = lib.component(OwnerId::new(file, h.key)) {
                    for part in c.contract.parts.keys() {
                        *endpoints.entry((c.name(), part)).or_default() += 1;
                    }
                }
            }
        }

        for &origin in patches {
            let name = i
                .tables
                .get(&origin.file)
                .and_then(|t| t.mod_overrides.get(&origin))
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
                sema::resolve::collect_style_block_caps(
                    resolver.universe,
                    origin.file,
                    body,
                    block,
                    &mut caps,
                );
                let mut endpoint = name.clone();
                if let Some(pkg) = target {
                    let sym = sema::lut::override_target(i, origin, pkg, name).ok_or(INVALID)?;
                    let c = i
                        .libraries
                        .get(&sym.package)
                        .and_then(|lib| lib.component(sym.owner))
                        .ok_or(INVALID)?;
                    endpoint = c.name().to_owned();
                    if c.contract
                        .parts
                        .keys()
                        .any(|key| endpoints.get(&(c.name(), key)).is_some_and(|&n| n > 1))
                    {
                        let spec = i.specs.get(&sym.package).ok_or(INVALID)?;
                        let rel = i
                            .paths
                            .get(&sym.owner.file)
                            .ok_or(INVALID)?
                            .strip_prefix(&spec.root)
                            .ok_or(INVALID)?
                            .trim_start_matches('/');
                        endpoint = format!("{}/{rel}::{}", spec.name, c.name());
                    }
                    if caps & !c.contract.parts.get(part).copied().ok_or(INVALID)? != 0 {
                        self.diagnostic = Some(CompilerDiagnostic::error(
                            "E412",
                            resolver.universe.path(origin.file),
                            None,
                            format!("Mod override exceeds the capabilities of {name}.{part}"),
                        ));
                        return Err(LoadError::ModPolicyOrBoundsViolation);
                    }
                }
                // Assign distinct `owner_id` across every part block, including multiple parts
                // inside the same `@mod override`.
                let id = short(self.owners.len().checked_add(parts.len()).ok_or(CAP)?)?;
                if parts
                    .insert((endpoint, part.to_owned()), (id, origin, body, block, caps))
                    .is_some()
                {
                    return Err(INVALID);
                }
            }
        }

        let mut built = Vec::with_capacity(parts.len());
        for ((name, part), (id, origin, body, block, caps)) in parts {
            let saved_tracks = std::mem::take(&mut self.tracks);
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
                depth: 0,
                style: Default::default(),
                pruned_ifs: HashMap::new(),
            };
            owner.emit_records(RecordJob::Block(block, Tag::ModPartBody, None))?;
            let part_tracks = std::mem::replace(&mut owner.image.tracks, saved_tracks);
            let track_count = part_tracks.len() / ROM_MOTION_TRACK_LEN;
            let peak = sema::expr::hir_mod_track_peak(body, origin, block, owner.resolver)
                .map_err(|()| LoadError::ModPolicyOrBoundsViolation)?;
            if peak > 4 || usize::from(peak) > track_count {
                return Err(LoadError::ModPolicyOrBoundsViolation);
            }
            admission.concurrent_anim_tracks = admission
                .concurrent_anim_tracks
                .checked_add(u16::from(peak))
                .ok_or(CAP)?;
            built.push(BuiltOverride {
                name,
                part,
                id,
                origin,
                caps,
                peak,
                guards: owner.guards,
                tracks: part_tracks,
                bindings: owner.bindings,
                records: owner.records,
            });
        }
        Ok(built)
    }

    /// Phase 4 (Mod): Serialize `SectionKind::ModOverrides` after `EncodedTypes` is frozen.
    pub(super) fn finish_overrides(
        &mut self,
        resolver: &mut HirResolver<'_>,
        built: Vec<BuiltOverride>,
    ) -> Result<Section> {
        let len = count(built.len())?;
        let mut bytes = Vec::new();
        let wide = self.wide;
        let flags = if wide && len != 0 {
            MOD_OVERRIDES_FLAG_WIDE_PSEUDO_MASK
        } else {
            0
        };
        words(&mut bytes, [len, flags, 0, 0]);
        for part in built {
            let track_count = count(part.tracks.len() / ROM_MOTION_TRACK_LEN)?;
            bytes.extend(blake3_64(part.name.as_bytes()).to_le_bytes());
            bytes.extend(blake3_64(part.part.as_bytes()).to_le_bytes());
            bytes.extend([part.caps, part.peak]);
            halves(&mut bytes, [part.id]);
            words(
                &mut bytes,
                [
                    count(part.guards.len())?,
                    count(part.bindings.len())?,
                    track_count,
                ],
            );
            for &dag in &part.guards {
                let root = &self.dags.get(dag as usize).ok_or(INVALID)?.root;
                let masks = pseudo_masks(root).unwrap_or_default();
                if wide {
                    words(&mut bytes, masks);
                } else {
                    halves(&mut bytes, masks.map(|mask| mask as u16));
                }
                words(&mut bytes, [dag]);
            }
            bytes.extend(&part.tracks);
            let (_, _, body) = resolver.universe.body(part.origin).ok_or(INVALID)?;
            Owner {
                id: part.id,
                origin: part.origin,
                kind: DagOwnerKind::ModOverride,
                body,
                image: self,
                resolver,
                locals: BTreeMap::new(),
                bindings: part.bindings,
                guards: Vec::new(),
                params: Vec::new(),
                records: part.records,
                depth: 0,
                style: Default::default(),
                pruned_ifs: HashMap::new(),
            }
            .write(&part.name, &mut bytes)?;
        }
        Ok(section(SectionKind::ModOverrides, len, bytes))
    }
}

pub(super) fn local_parts(
    b: &BodyHir,
    block: Block,
) -> Option<(&str, Option<Handle<HirType>>, ExprId)> {
    let mut ty = None;
    let mut name = None;
    let mut value = None;
    for &s in b.block(block)? {
        match s {
            HirStmt::Binder(k) | HirStmt::Label(k) => name = b.text(k),
            HirStmt::Type(t) => ty = Some(t),
            HirStmt::Pattern(p) => {
                if let Some(HirPattern::Bind(sym)) = b.patterns().get(p) {
                    name = b.text(*sym);
                }
            }
            HirStmt::Expr(e) => value = Some(e),
            _ => {}
        }
    }
    Some((name?, ty, value?))
}

impl Owner<'_, '_> {
    fn local(&mut self, kind: Declaration, block: Block) -> Result<()> {
        if kind == Declaration::Let
            && self
                .image
                .owner_ranks
                .get(&self.id)
                .and_then(|rank| self.image.projections.get(rank))
                .is_some_and(|p| p.omitted_lets.contains(&block))
        {
            return Ok(());
        }
        let (name, annotation, value) = local_parts(self.body, block).ok_or(INVALID)?;
        let ty = annotation.and_then(|t| self.image.annotations.get(&(self.origin, t)).copied());
        let tag = match kind {
            Declaration::Let => Tag::Let,
            Declaration::State => Tag::State,
            Declaration::Output => Tag::Out,
            _ => Tag::Computed,
        };
        let (root, v) = if tag == Tag::Let {
            let v = self.expr(value, ty)?;
            let root = self.start(tag, None);
            self.binder(name)?;
            (root, v)
        } else {
            let root = self.start(tag, Some(name));
            (root, self.expr_with_split(value, ty, Some(root))?)
        };
        if tag == Tag::Let
            && (self.origin.local.kind == ItemKind::Skin
                || Some(v.ty) == self.image.text_style_ty && metrics::style_selection(&v).is_some())
        {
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
            Expr::new(
                ty,
                E::Load {
                    opcode: OP_LOAD_STATE,
                    a: slot,
                    b: 0,
                },
            ),
        );
        Ok(())
    }

    fn survivor(&mut self, root: usize, name: &str, ty: u16, slot: u16) -> Result<()> {
        let base = self
            .records
            .first()
            .and_then(|r| r.name.as_deref())
            .ok_or(INVALID)?;
        let stable = if self.image.max_depths.contains_key(&self.origin) {
            blake3_64(format!("{base}#{}::{name}", self.depth).as_bytes())
        } else {
            blake3_64(format!("{base}::{name}").as_bytes())
        };
        let bytes = &mut self.image.survivors;
        bytes.extend(stable.to_le_bytes());
        bytes.extend(self.image.types.abi_hash(ty).to_le_bytes());
        halves(bytes, [self.id, slot, 0, 0]);
        let r = self.rec_mut(root)?;
        let pos = r.payload.len();
        r.type_patches.push((pos, ty));
        r.payload.push(0);
        Ok(())
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn conditional(&mut self, block: Block) -> Result<()> {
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
        let recursive = self.pruned_ifs.get(&block).copied();
        let value = match *test {
            [HirStmt::Expr(_)] if recursive.is_some() => Expr::new(
                TY_BOOL_ID,
                E::Constant(Constant::Bits(u64::from(recursive == Some(true)))),
            ),
            [HirStmt::Expr(e)] => self.expr(e, Some(TY_BOOL_ID))?,
            [HirStmt::Control(Control::IfLet, s)] => {
                self.rec_mut(root)?.flags = 1;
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
                let unary = |ty, opcode, mode, value| {
                    Expr::new(
                        ty,
                        E::Unary {
                            opcode,
                            mode,
                            value,
                        },
                    )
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
        if self.rec(root)?.flags == 1 {
            let index = *self.rec(cond)?.refs.first().ok_or(INVALID)?;
            self.rec_mut(cond + 1)?.refs.push(index);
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
            )
            .await?;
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
                            self.block(body, if handler { Tag::Handler } else { Tag::Body }, None)
                                .await?
                        }
                        HirStmt::Control(Control::If, nested) => {
                            self.child(RecordJob::Conditional(nested)).await?;
                        }
                        _ => return Err(INVALID),
                    }
                }
                self.end(r)?;
            }
        }
        self.rec_mut(root)?.payload.extend([test, yes, no]);
        self.end(root)
    }
}

impl Owner<'_, '_> {
    fn forward_value(&mut self, e: ExprId, hint: Option<u16>) -> Result<Expr> {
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
    async fn forward(&mut self, h: Handle<Forward>, node: Option<&NodeContext<'_>>) -> Result<()> {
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
                } else if !f.has_binder_list {
                    self.rec_mut(r)?.flags = ROM_FILL_RELAY;
                }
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

    async fn fill(&mut self, block: Block, tag: Option<&str>) -> Result<()> {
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
    async fn slot(&mut self, id: SlotId) -> Result<()> {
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

impl Owner<'_, '_> {
    pub(super) fn binder(&mut self, name: &str) -> Result<()> {
        let p = self.start(Tag::LetPattern, None);
        self.start(Tag::LocalBind, Some(name));
        self.end(p)
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn for_loop(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let old = self.locals.clone();
        let root = self.start(Tag::ForNode, None);
        self.rec_mut(root)?.correspondence = b.exact().iter().find_map(|d| match *d {
            ExactDigest::Correspondence(DigestOwner::Block(owner), digest) if owner == block => {
                Some(digest)
            }
            _ => None,
        });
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
            self.rec_mut(root)?.flags = 1;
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
        let grid = virtual_source
            .and_then(|a| b.attachments().get(a))
            .and_then(|a| a.args.get(b.args()))
            .is_some_and(|args| {
                args.iter()
                    .any(|arg| matches!(arg,HirArg::Named(k,_) if b.text(*k)==Some("row_extent")))
            });
        let elem = self.image.types.list_elem(list.ty).ok_or(INVALID)?;
        let (elem, index_ty) = if grid {
            (
                self.image.types.virtual_cell(elem).map_err(|_| CAP)?,
                self.image.types.tuple([TY_INT_ID; 2]).map_err(|_| CAP)?,
            )
        } else {
            (elem, TY_INT_ID)
        };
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
            let slot = self.image.next_slot;
            self.image.next_slot = slot.checked_add(1).ok_or(CAP)?;
            let value = Expr::new(
                if idx == 0 { elem } else { index_ty },
                E::Load {
                    opcode: OP_LOAD_PARAM,
                    a: slot,
                    b: 0,
                },
            );
            match *b.patterns().get(p).ok_or(INVALID)? {
                HirPattern::Bind(k) => {
                    let name = b.text(k).ok_or(INVALID)?;
                    self.binder(name)?;
                    if name == "_" {
                        continue;
                    }
                    self.locals.insert(name.into(), value);
                }
                HirPattern::Tuple(fields) => {
                    let rec = self.start(Tag::LetPattern, None);
                    for &s in b.block(fields).ok_or(INVALID)? {
                        if let HirStmt::Pattern(child) = s
                            && let Some(HirPattern::Bind(n)) = b.patterns().get(child)
                        {
                            self.start(Tag::LocalBind, b.text(*n));
                        }
                    }
                    self.end(rec)?;
                    self.pattern(p, &value)?;
                }
                _ => return Err(INVALID),
            }
            *slots.get_mut(idx).ok_or(INVALID)? = slot.into();
        }
        let r = self.start(Tag::ForSource, None);
        if let Some(a) = virtual_source {
            self.directive(a)?;
            self.end(r)?;
        }
        let list = self.bind(r, "for", list, None)?;
        if virtual_source.is_some() {
            let binding = *self.rec(r)?.refs.first().ok_or(INVALID)?;
            self.rec_mut(r + 1)?.refs.push(binding);
        }
        let key = if let Some(e) = expressions.next() {
            let value = self.expr(e, None)?;
            self.bind(r, "key", value, None)?
        } else {
            u32::MAX
        };
        for &stmt in b.block(block).ok_or(INVALID)? {
            if let HirStmt::Attach(id) = stmt {
                self.directive(id)?;
            }
        }
        let body = count(self.records.len())?;
        self.rec_mut(root)?.payload.extend([
            list,
            key,
            body,
            slots[0],
            slots[1],
            digest as u32,
            (digest >> 32) as u32,
        ]);
        self.block(nested(b, block, Control::Scope)?, Tag::Body, None)
            .await?;
        self.locals = old;
        self.end(root)
    }
}

impl Owner<'_, '_> {
    // Only the outer pattern resolves to the arm binding. Payloads have their own subtrees.
    fn pattern_records(&mut self, p: Handle<HirPattern>, binding: Option<u32>) -> Result<()> {
        crate::hir::worklist::run(self, (p, binding), async |mut frame, (p, binding)| {
            let b = frame.body;
            let pat = frame.start(Tag::Pattern, None);
            let case = frame.start(Tag::Case, None);
            frame.rec_mut(pat)?.refs.extend(binding);
            frame.rec_mut(case)?.refs.extend(binding);
            match *b.patterns().get(p).ok_or(INVALID)? {
                HirPattern::Variant(e, args, _) => {
                    let tag = if sema::dot_member_name(b, e).is_some() {
                        Tag::DotCase
                    } else {
                        Tag::VariantName
                    };
                    let variant = frame.start(tag, None);
                    frame.rec_mut(variant)?.refs.extend(binding);
                    for &stmt in b.block(args).ok_or(INVALID)? {
                        let HirStmt::Pattern(arg) = stmt else {
                            continue;
                        };
                        let (name, child) = match *b.patterns().get(arg).ok_or(INVALID)? {
                            HirPattern::Named(k, child) => (b.text(k), child),
                            _ => (None, arg),
                        };
                        let item = frame.start(Tag::PatArg, name);
                        frame.child((child, None)).await?;
                        frame.end(item)?;
                    }
                    frame.end(variant)?;
                }
                HirPattern::Bind(k) => {
                    let local = frame.start(Tag::LocalBind, b.text(k));
                    frame.rec_mut(local)?.refs.extend(binding);
                }
                _ => {}
            }
            frame.end(case)?;
            frame.end(pat)
        })
    }
}

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
    async fn match_node(&mut self, block: Block, handler: bool) -> Result<()> {
        let b = self.body;
        let root = self.start(
            if handler {
                Tag::MatchHandler
            } else {
                Tag::MatchNode
            },
            None,
        );
        let (first, arms) = b
            .block(block)
            .ok_or(INVALID)?
            .split_first()
            .ok_or(INVALID)?;
        let HirStmt::Expr(input) = *first else {
            return Err(INVALID);
        };
        let value = self.expr(input, None)?;
        let (dag, value) = if handler {
            // A handler snapshots the scrutinee before any arm can mutate state.
            let slot = self.image.next_state;
            self.image.next_state = slot.checked_add(1).ok_or(CAP)?;
            let ty = value.ty;
            let dag = self.bind(root, "match", value, Some(slot))?;
            (
                dag,
                Expr::new(
                    ty,
                    E::Load {
                        opcode: OP_LOAD_STATE,
                        a: slot,
                        b: 0,
                    },
                ),
            )
        } else {
            (self.bind(root, "match", value.clone(), None)?, value)
        };
        self.rec_mut(root)?
            .payload
            .extend([dag, count(root + 1)?, count(arms.len())?]);
        for &arm in arms {
            let HirStmt::Control(Control::Arm, arm) = arm else {
                return Err(INVALID);
            };
            let [HirStmt::Pattern(p), HirStmt::Control(kind, body)] =
                *b.block(arm).ok_or(INVALID)?
            else {
                return Err(INVALID);
            };
            let r = self.start(
                if handler {
                    Tag::HandlerArm
                } else {
                    Tag::NodeArm
                },
                None,
            );
            let outer = self.locals.clone();
            let test = self.pattern(p, &value)?;
            let dag = self.bind(r, "arm", test, None)?;
            let binding = *self.rec(r)?.refs.first().ok_or(INVALID)?;
            self.pattern_records(p, Some(binding))?;
            let idx = count(self.records.len())?;
            self.rec_mut(r)?.payload.extend([dag, idx]);
            match kind {
                Control::Scope => self.block(body, Tag::Body, None).await?,
                Control::Handler => self.block(body, Tag::Handler, None).await?,
                Control::Emit => self.emit(body)?,
                Control::Set => self.set(body)?,
                Control::WriteIntent => self.write_intent(body)?,
                _ => return Err(INVALID),
            }
            self.locals = outer;
            self.end(r)?;
        }
        self.end(root)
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
            bool_mode("multiple", false)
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
            (SlotTransfer, "pickup" | "cancel") => vec![("key", row_key)],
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
            (Overlay | EdgeOverlay | Menu | CommandPalette, "dismiss")
            | (CommandPalette, "back")
            | (InputCapture, "cancel")
            | (Button | HoldButton, "press")
            | (Typewriter, "complete" | "advance")
            | (Form, "submit" | "reset") => vec![],
            (
                Overlay | EdgeOverlay | Menu | Collapsible | Select | Combobox | Autocomplete
                | CommandPalette,
                "open_change",
            ) => vec![("open", TY_BOOL_ID)],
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
    async fn on(&mut self, block: Block, node: Option<&NodeContext<'_>>) -> Result<()> {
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

        let signature: Option<Payload> = if let Some(c) = callee {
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
    fn writable(&mut self, place: Block) -> Result<(usize, Expr)> {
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

    fn set(&mut self, block: Block) -> Result<()> {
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
}

pub(super) fn target(b: &BodyHir, block: Block) -> Option<String> {
    b.block(block)?.iter().find_map(|s| match *s {
        HirStmt::Label(k) | HirStmt::Binder(k) => b.text(k).map(str::to_owned),
        HirStmt::Expr(e) => sema::body_path_string(b, e),
        _ => None,
    })
}

impl Owner<'_, '_> {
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
            self.event_field(r, k.as_deref(), *t)?;
        }
        self.end(r + 1)?;
        self.end(r)
    }

    fn write_intent(&mut self, fields: Block) -> Result<()> {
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

impl Owner<'_, '_> {
    fn choreography(&mut self, fields: Block) -> Result<()> {
        let b = self.body;
        let name = target(b, fields).ok_or(INVALID)?;
        let root = self.start(Tag::Choreo, Some(&name));
        let condition = block_expr(b, fields)?;
        let digest = b
            .digests()
            .iter()
            .find(|s| s.site == DigestSite::Choreography && s.owner == DigestOwner::Expr(condition))
            .ok_or(INVALID)?
            .digest
            .0;
        let value = self.expr(condition, None)?;
        let ty = value.ty;
        let dag = self.bind(root, "choreography", value, None)?;
        self.rec_mut(root)?
            .payload
            .extend([dag, digest as u32, (digest >> 32) as u32]);
        let mut coverage: Vec<(Vec<u32>, Vec<u32>, bool)> = Vec::new();
        for &stmt in b.block(fields).ok_or(INVALID)? {
            let HirStmt::Motion(Motion::Transition, edge) = stmt else {
                continue;
            };
            let r = self.start(Tag::Edge, None);
            let mut sides = Vec::new();
            for &part in b.block(edge).ok_or(INVALID)? {
                match part {
                    HirStmt::Motion(Motion::States, states) => {
                        let side = self.start(Tag::EdgeStates, None);
                        for &s in b.block(states).ok_or(INVALID)? {
                            let HirStmt::Motion(Motion::State, block) = s else {
                                continue;
                            };
                            let name = block_modifier(b, block)
                                .map(str::to_owned)
                                .or_else(|| target(b, block))
                                .ok_or(INVALID)?;
                            let ordinal = match name.as_str() {
                                "true" => 1,
                                "false" => 0,
                                _ => u32::from(
                                    self.image
                                        .types
                                        .variant(ty, name.rsplit("::").next().ok_or(INVALID)?)
                                        .ok_or(INVALID)?
                                        .0,
                                ),
                            };
                            self.rec_mut(side)?.payload.push(ordinal);
                            self.start(Tag::EdgeState, Some(&name));
                        }
                        let record = self.rec_mut(side)?;
                        record.flags = u16::from(record.payload.is_empty());
                        record.payload.sort_unstable();
                        if record
                            .payload
                            .windows(2)
                            .any(|pair| pair.first() == pair.last())
                        {
                            return Err(INVALID);
                        }
                        sides.push(record.payload.clone());
                        self.end(side)?;
                    }
                    HirStmt::Motion(Motion::Handoff, block) => {
                        let rec = self.start(Tag::Handoff, None);
                        let Some(&HirExpr::DotMember { name, args, .. }) =
                            b.exprs().get(block_expr(b, block)?)
                        else {
                            return Err(INVALID);
                        };
                        let flags = match (b.text(name), args.get(b.args())) {
                            (Some("immediate"), Some([])) => 0,
                            (Some("wait_exit"), Some([])) => 1,
                            (Some("overlap"), Some([HirArg::Value(e)])) => {
                                let value = self.expr(*e, Some(TY_DURATION_ID))?;
                                let dag = self.bind(rec, "overlap", value, None)?;
                                self.rec_mut(rec)?.payload.push(dag);
                                2
                            }
                            _ => return Err(INVALID),
                        };
                        self.rec_mut(rec)?.flags = flags;
                    }
                    HirStmt::Motion(Motion::Cue, block) => self.motion_cue(block)?,
                    HirStmt::Motion(Motion::Target, block) => {
                        let node = self.start(Tag::MotionTarget, None);
                        let Some(&HirExpr::HandleRef(h)) = b.exprs().get(block_expr(b, block)?)
                        else {
                            return Err(INVALID);
                        };
                        self.rec_mut(node)?.handle = b.text(h).map(str::to_owned);
                        for &s in b.block(block).ok_or(INVALID)? {
                            match s {
                                HirStmt::Expr(_) => (),
                                HirStmt::Motion(kind @ (Motion::Play | Motion::Tween), track) => {
                                    self.play_track(track, kind == Motion::Play)?
                                }
                                _ => return Err(INVALID),
                            }
                        }
                        self.end(node)?;
                    }
                    _ => return Err(INVALID),
                }
            }
            let [from, to]: [Vec<u32>; 2] = sides.try_into().map_err(|_| INVALID)?;
            let wildcard = from.is_empty() || to.is_empty();
            if (from.is_empty() && to.is_empty()) || (from.len() == 1 && from == to) {
                return Err(INVALID);
            }
            coverage.push((from, to, wildcard));
            self.end(r)?;
        }
        for (i, (from, to, wildcard)) in coverage.iter().enumerate() {
            // Only equal-rank edges compete. A shared diagonal is not a transition.
            for (prev_from, prev_to, rank) in coverage.iter().take(i) {
                if wildcard == rank && overlaps(from, to, prev_from, prev_to) {
                    if *wildcard && from.is_empty() != prev_from.is_empty() {
                        let (sources, destinations) = if from.is_empty() {
                            (prev_from, to)
                        } else {
                            (from, prev_to)
                        };
                        if sources.iter().all(|x| {
                            destinations.iter().all(|y| {
                                x == y
                                    || coverage.iter().any(|(a, b, w)| {
                                        !w && a.binary_search(x).is_ok()
                                            && b.binary_search(y).is_ok()
                                    })
                            })
                        }) {
                            continue;
                        }
                    }
                    return Err(INVALID);
                }
            }
        }
        self.end(root)
    }
    fn motion_cue(&mut self, block: Block) -> Result<()> {
        let b = self.body;
        let rec = self.start(Tag::MotionCue, None);
        let mut asset = u32::MAX;
        let mut delay = u32::MAX;
        let mut haptic = u32::MAX;
        let mut param = u32::MAX;
        for &s in b.block(block).ok_or(INVALID)? {
            match s {
                HirStmt::Argument(id) => {
                    let (key, e, slot, hint) = match *b.args().get(id.index()).ok_or(INVALID)? {
                        HirArg::Value(e) => (None, e, &mut asset, Some(TY_ASSET_CUE_ID)),
                        HirArg::Named(k, e) if b.text(k) == Some("haptic") => {
                            (Some("haptic"), e, &mut haptic, None)
                        }
                        HirArg::Named(k, e) if b.text(k) == Some("param") => {
                            (Some("param"), e, &mut param, None)
                        }
                        _ => return Err(INVALID),
                    };
                    if *slot != u32::MAX {
                        return Err(INVALID);
                    }
                    let arg = self.start(Tag::Arg, key);
                    let value = self.expr(e, hint)?;
                    *slot = self.bind(arg, "cue", value, None)?;
                }
                HirStmt::Expr(e) => {
                    let value = self.expr(e, Some(TY_DURATION_ID))?;
                    delay = self.bind(rec, "delay", value, None)?;
                }
                _ => return Err(INVALID),
            }
        }
        if asset == u32::MAX {
            return Err(INVALID);
        }
        self.rec_mut(rec)?
            .payload
            .extend([asset, delay, haptic, param]);
        self.end(rec)
    }
    fn play_track(&mut self, block: Block, play: bool) -> Result<()> {
        let b = self.body;
        let (name, hash, frames, mut flags) = if play {
            let name = target(b, block).ok_or(INVALID)?;
            let def = self
                .resolver
                .universe
                .resolve(self.origin.file, &name)
                .ok_or(INVALID)?;
            let frames = *self.image.owners.get(&def.owner).ok_or(INVALID)?;
            (
                name,
                blake3_64(def.name.as_bytes()),
                frames,
                ROM_MOTION_CHOREOGRAPHY,
            )
        } else {
            let prop = target(b, block).ok_or(INVALID)?;
            let prop = prop.trim_start_matches('.');
            let name = format!(".{prop}");
            let hash = blake3_64(name.as_bytes());
            (
                name,
                hash,
                u16::MAX,
                ROM_MOTION_TRANSITION | ROM_MOTION_CHOREOGRAPHY,
            )
        };
        let rec = self.start(Tag::Track, Some(&name));
        let mut refs = [u32::MAX; 5];
        let mut timing = [0f32, 0., 1.];
        for &stmt in b.block(block).ok_or(INVALID)? {
            let (key, field, tag) = match stmt {
                HirStmt::Expr(_) | HirStmt::Label(_) | HirStmt::Binder(_) => continue,
                HirStmt::Motion(Motion::TrackField, f) => {
                    (block_modifier(b, f).ok_or(INVALID)?, f, Tag::TrackField)
                }
                HirStmt::Motion(Motion::Offset, f) => ("delay", f, Tag::TrackOffset),
                _ => return Err(INVALID),
            };
            let idx = self.start(tag, None);
            let e = block_expr(b, field)?;
            let v = self.expr(e, property_type(key))?;
            if key == "phase" {
                flags |= match sema::dot_member_name(b, e) {
                    Some("enter") => ROM_MOTION_ENTER | (2 << ROM_MOTION_FILL_SHIFT),
                    Some("exit") => ROM_MOTION_EXIT | (1 << ROM_MOTION_FILL_SHIFT),
                    _ => 0,
                };
            }
            let dag = self.bind(idx, key, v, None)?;
            if let Some(n) = ["duration", "delay", "iterations", "curve", "restart"]
                .iter()
                .position(|&k| k == key)
            {
                *refs.get_mut(n).ok_or(INVALID)? = dag;
                if let Some(dst) = timing.get_mut(n)
                    && let Some(v) = self.image.dags.get(dag as usize).map(|d| &d.root)
                    && let E::Constant(Constant::Bits(bits)) = v.kind
                {
                    *dst = if v.ty == TY_INT_ID {
                        (bits as i64) as f32
                    } else {
                        f64::from_bits(bits) as f32
                    };
                }
            }
        }
        self.end(rec)?;
        let bytes = &mut self.image.tracks;
        words(bytes, timing.map(f32::to_bits));
        halves(bytes, [flags, self.id]);
        bytes.extend(hash.to_le_bytes());
        halves(bytes, [frames, 0]);
        words(bytes, [count(rec)?]);
        words(bytes, refs);
        Ok(())
    }
}
fn overlaps(from: &[u32], to: &[u32], prev_from: &[u32], prev_to: &[u32]) -> bool {
    // Empty sides denote wildcards. Two distinct shared states suffice to
    // establish an off-diagonal pair without expanding the Cartesian product.
    fn shared<'a>(mut a: &'a [u32], mut b: &'a [u32]) -> impl Iterator<Item = u32> + 'a {
        if a.is_empty() {
            std::mem::swap(&mut a, &mut b);
        }
        a.iter()
            .copied()
            .filter(move |x| b.is_empty() || b.binary_search(x).is_ok())
            .take(2)
    }
    if from.is_empty() && prev_from.is_empty() {
        return shared(to, prev_to).next().is_some();
    }
    if to.is_empty() && prev_to.is_empty() {
        return shared(from, prev_from).next().is_some();
    }
    shared(from, prev_from).any(|a| shared(to, prev_to).any(|b| a != b))
}

fn block_modifier(b: &BodyHir, block: Block) -> Option<&str> {
    b.block(block)?.iter().find_map(|s| {
        if let HirStmt::Modifier(k) = *s {
            b.text(k)
        } else {
            None
        }
    })
}
fn block_expr(b: &BodyHir, block: Block) -> Result<ExprId> {
    b.block(block)
        .ok_or(INVALID)?
        .iter()
        .find_map(|s| {
            if let HirStmt::Expr(e) = *s {
                Some(e)
            } else {
                None
            }
        })
        .ok_or(INVALID)
}
