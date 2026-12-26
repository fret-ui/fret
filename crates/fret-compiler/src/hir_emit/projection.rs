//! Project arena type identities and controller contracts into the host ABI.
use super::*;
use sema::{TypeArena, TypeId, TypeKind, types::NominalKind};

impl Image {
    pub(super) fn project(
        &mut self,
        i: &Inputs,
        arena: &TypeArena,
        id: TypeId,
        depth: usize,
    ) -> Result<u16> {
        if let Some(&ty) = self.projected.get(&id) {
            return Ok(ty);
        }
        if depth >= 128 {
            return Err(CAP);
        }
        let mut child = |id| self.project(i, arena, id, depth + 1);
        let ty = match arena.get(id) {
            TypeKind::Primitive(p) => expression::ty(p.label())?,
            TypeKind::Option(t) => child(*t)? | NULLABLE_TYPE_BIT,
            TypeKind::VirtualAdapter(t) => {
                let t = child(*t)?;
                self.types.virtual_adapter(t).map_err(|_| CAP)?
            }
            TypeKind::Nominal(def) if def.origin.is_none() && def.name == "VirtualCell" => {
                let t = child(def.members.last().and_then(|m| m.1).ok_or(INVALID)?)?;
                self.types.virtual_cell(t).map_err(|_| CAP)?
            }
            TypeKind::List(t) => {
                let t = child(*t)?;
                self.types.list(t).map_err(|_| CAP)?
            }
            TypeKind::Secret(t) => {
                let t = child(*t)?;
                self.types.secret(t).map_err(|_| INVALID)?
            }
            TypeKind::Tuple(ts) => {
                let members = ts.iter().copied().map(child).collect::<Result<Vec<_>>>()?;
                self.types.tuple(members).map_err(|_| CAP)?
            }
            TypeKind::Record(fields) => {
                let members = fields
                    .iter()
                    .map(|(n, t)| Ok((n.clone(), child(*t)?)))
                    .collect::<Result<Vec<_>>>()?;
                self.types
                    .anonymous(NominalTypeKind::Struct, members)
                    .map_err(|_| CAP)?
            }
            TypeKind::Nominal(def) if def.kind == NominalKind::PreludeEnum => {
                self.types.prelude_enum(&def.name).map_err(|_| INVALID)?
            }
            TypeKind::Nominal(def) if def.origin.is_none() && def.name == "TextStyle" => {
                self.types.text_style().map_err(|_| CAP)?
            }
            TypeKind::Nominal(def) => {
                let origin = def.origin.ok_or(INVALID)?;
                let sym = origin.owner;
                let args = def
                    .type_args
                    .iter()
                    .copied()
                    .map(child)
                    .collect::<Result<Vec<_>>>()?;
                let name = format!("{}::{}", i.specs[&origin.package].name, def.name);
                let kind = if def.kind == NominalKind::Struct {
                    NominalTypeKind::Struct
                } else {
                    NominalTypeKind::Enum
                };
                let decl = i.snapshots[&sym.file].item_id(sym.local).ok_or(INVALID)?;
                let ty = self
                    .types
                    .reserve_nominal(
                        (sym.file.raw() as usize, count(decl.index())?),
                        kind,
                        name,
                        args,
                    )
                    .map_err(|_| CAP)?;
                self.projected.insert(id, ty);
                self.origins.insert(ty, sym);
                let mut members = Vec::new();
                let mut units = BTreeSet::new();
                for (n, t) in &def.members {
                    let ty = if let Some(t) = t {
                        self.project(i, arena, *t, depth + 1)?
                    } else {
                        units.insert(short(members.len())?);
                        TY_BOOL_ID
                    };
                    members.push((n.clone(), ty));
                }
                self.types
                    .define_nominal(ty, members, units)
                    .map_err(|_| INVALID)?;
                ty
            }
            _ => return Err(INVALID),
        };
        self.projected.insert(id, ty);
        Ok(ty)
    }
    pub(super) fn annotation(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        owner: OwnerId,
        b: &BodyHir,
        h: Handle<HirType>,
    ) -> Result<u16> {
        if let Some(&t) = self.annotations.get(&(owner, h)) {
            return Ok(t);
        }
        let id = r
            .resolve_hir_type(
                owner,
                b,
                h,
                self.substitutions.get(&owner).unwrap_or(&BTreeMap::new()),
            )
            .map_err(|_| INVALID)?;
        let ty = self.project(i, &r.types, id, 0)?;
        self.annotations.insert((owner, h), ty);
        Ok(ty)
    }
    pub(super) fn declarations(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        all: &[OwnerId],
    ) -> Result<()> {
        let mut deferred = Vec::new();
        for &origin in all {
            if matches!(
                origin.local.kind,
                ItemKind::Keyframes
                    | ItemKind::Context
                    | ItemKind::State
                    | ItemKind::Computed
                    | ItemKind::Keymap
                    | ItemKind::Const
            ) {
                self.ranks.insert(origin, self.next_rank);
                self.next_rank += 1;
            }
            let file = origin.file;
            let (snap, item, b) = r.universe.body(origin).ok_or(INVALID)?;
            let table = &i.tables[&file];
            let scope = &i.scopes[&file];
            let name = snap.items().name(item).unwrap_or_default();
            match origin.local.kind {
                ItemKind::Struct | ItemKind::Enum => {
                    if table
                        .structs
                        .get(&origin)
                        .is_some_and(|d| !d.type_parameters.is_empty())
                        || table
                            .enums
                            .get(&origin)
                            .is_some_and(|d| !d.type_parameters.is_empty())
                    {
                        continue;
                    }
                    let sym = scope.resolve(name).ok_or(INVALID)?;
                    let id = r.resolve_nominal_decl(&sym, &[]).map_err(|_| INVALID)?;
                    self.project(i, &r.types, id, 0)?;
                }
                ItemKind::Action | ItemKind::Bus => {
                    for (member, stmts) in bus_blocks(b, origin, Declaration::Action)? {
                        let m = if let Some(n) = &member {
                            table.bus_members.get(&(origin, n.clone()))
                        } else {
                            table.actions.get(&origin)
                        }
                        .ok_or(INVALID)?;
                        let fields = self.payload(i, r, origin, b, stmts)?;
                        let ty = match fields.as_slice() {
                            [] => None,
                            [(None, t)] => Some(*t),
                            _ => Some(
                                self.types
                                    .anonymous(
                                        NominalTypeKind::Struct,
                                        fields
                                            .iter()
                                            .map(|(k, t)| Ok((k.clone().ok_or(INVALID)?, *t)))
                                            .collect::<Result<_>>()?,
                                    )
                                    .map_err(|_| CAP)?,
                            ),
                        };
                        let desc = ActionDesc {
                            key_hash: 0,
                            payload_layout_hash: ty.map_or(0, |t| self.types.abi_hash(t)),
                            action_id: 0,
                            payload_byte_size: ty
                                .and_then(|t| crate::typecheck::wire_layout(&self.types, t, 0))
                                .map_or(0, |v| v.0),
                            flags: if ty
                                .is_some_and(|t| self.types.taint(t) != crate::Taint::Public)
                            {
                                ACTION_FLAG_HAS_SECRET_FIELD
                            } else {
                                0
                            },
                        };
                        if self.bus.actions.insert(m.host_key.clone(), desc).is_some() {
                            return Err(INVALID);
                        }
                        self.actions
                            .insert((origin, member), (m.host_key.clone(), fields));
                    }
                }
                ItemKind::Context | ItemKind::State | ItemKind::Computed => {
                    let mut annotation = None;
                    let mut init = None;
                    for &st in b.block(b.root().fields).ok_or(INVALID)? {
                        match st {
                            HirStmt::Type(t) => annotation = Some(t),
                            HirStmt::Expr(e) => init = Some(e),
                            _ => {}
                        }
                    }
                    let ty = self.annotation(i, r, origin, b, annotation.ok_or(INVALID)?)?;
                    let slot = if origin.local.kind == ItemKind::Context {
                        self.context_slot()?
                    } else {
                        let slot = self.next_state;
                        self.next_state = slot.checked_add(1).ok_or(CAP)?;
                        self.globals.insert(
                            (origin, None),
                            Expr {
                                ty,
                                kind: E::Load {
                                    opcode: OP_LOAD_STATE,
                                    a: slot,
                                    b: 0,
                                },
                            },
                        );
                        slot
                    };
                    self.contexts.insert(origin, (slot, ty, init));
                }
                ItemKind::Component | ItemKind::Skin => {
                    if !sema::resolve::extract_type_params(b).is_empty() {
                        continue;
                    }
                    if origin.local.kind == ItemKind::Component
                        && snap
                            .items()
                            .items()
                            .get(item)
                            .is_some_and(|h| h.visibility == Visibility::Private)
                        && b.params()
                            .values()
                            .iter()
                            .any(sema::resolve::is_root_props_param)
                    {
                        deferred.push(origin);
                        continue;
                    }
                    self.component_layout(i, r, origin, &BTreeMap::new(), NativeInputs::new(), 0)?;
                }
                ItemKind::Fn | ItemKind::Const | ItemKind::TypeAlias => {
                    if sema::resolve::extract_type_params(b).is_empty() {
                        if origin.local.kind == ItemKind::Fn {
                            for param in sema::resolve::extract_fn_params(b) {
                                if let Some(t) = param.ty {
                                    self.annotation(i, r, origin, b, t)?;
                                }
                                self.next_slot = self.next_slot.checked_add(1).ok_or(CAP)?;
                            }
                        }
                        for stmt in b.block(b.root().fields).ok_or(INVALID)? {
                            if let HirStmt::Type(t) = *stmt {
                                self.annotation(i, r, origin, b, t)?;
                            }
                        }
                        self.layouts(i, r, origin, b)?;
                    }
                }
                ItemKind::Keyframes => self.layouts(i, r, origin, b)?,
                _ => {}
            }
        }
        for origin in deferred {
            self.component_layout(i, r, origin, &BTreeMap::new(), NativeInputs::new(), 0)?;
        }
        Ok(())
    }
    fn component_layout(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        origin: OwnerId,
        subst: &sema::types::TypeSubst,
        inputs: NativeInputs,
        depth: usize,
    ) -> Result<()> {
        if depth > 64 {
            return Err(CAP);
        }
        let key = (origin, subst.clone(), inputs.clone());
        if self.instances.contains_key(&key) {
            return Ok(());
        }
        let rank = self.next_rank;
        self.next_rank += 1;
        self.instances.insert(key, rank);
        self.ranks.entry(origin).or_insert(rank);
        self.projections.insert(
            rank,
            Layout {
                slot: self.next_slot,
                state: self.next_state,
                ..Layout::default()
            },
        );
        let (snap, item, b) = r.universe.body(origin).ok_or(INVALID)?;
        let name = snap.items().name(item).unwrap_or_default();
        let scope = &i.scopes[&origin.file];
        let file = origin.file;
        let wrap = i.libraries[&scope.package]
            .component(origin)
            .and_then(|c| c.wraps());
        if !subst.is_empty() {
            self.substitutions.insert(origin, subst.clone());
            for (t, _) in b.types().iter() {
                self.annotations.remove(&(origin, t));
            }
        }
        let start_slot = self.next_slot;
        let mut params = BTreeMap::new();
        for p in b.params().values() {
            if !sema::resolve::is_root_props_param(p)
                && let Some(t) = p.ty
            {
                self.next_slot = self.next_slot.checked_add(1).ok_or(CAP)?;
                let ty = self.annotation(i, r, origin, b, t)?;
                if let Some(default) = p.default {
                    self.default_arguments(b, origin, default)?;
                }
                if wrap.is_some() {
                    params.insert(b.text(p.name).ok_or(INVALID)?, (ty, p.inout.is_some()));
                }
            }
        }
        if let Some((rec, extra)) = recursion(b, self.next_slot - start_slot, name)? {
            self.next_slot = self.next_slot.checked_add(extra).ok_or(CAP)?;
            self.recursion.insert(origin, rec);
        }
        if let Some(wrap) = wrap {
            self.controllers.insert(origin, wrap.path.clone());
            let mut hash = crate::Blake3Hasher::new();
            let mut flags = 0;
            for (n, (ty, writable)) in params {
                hash.update(&count(n.len())?.to_le_bytes());
                hash.update(n.as_bytes());
                hash.update(&self.types.abi_hash(ty).to_le_bytes());
                hash.update(&[u8::from(writable)]);
                if self.types.taint(ty) != crate::Taint::Public {
                    flags |= CONTROL_WRAP_FLAG_ACCEPTS_SECRET;
                }
            }
            let protocol_hash =
                u64::from_le_bytes(hash.finalize()[..8].try_into().map_err(|_| INVALID)?);
            let spec = &i.specs[&scope.package];
            let path = i.paths[&file]
                .strip_prefix(&spec.root)
                .ok_or(INVALID)?
                .trim_start_matches('/');
            let identity = format!("{}/{path}::{name}", spec.name);
            self.bus
                .control_wraps
                .entry(wrap.path.clone())
                .or_default()
                .insert(
                    (identity, protocol_hash),
                    ControlWrapDesc {
                        controller_tag_hash: 0,
                        protocol_hash,
                        tag_id: 0,
                        flags,
                    },
                );
        }
        self.layouts(i, r, origin, b)?;
        let local_start = self.next_slot;
        let mut stmts = snap.source_map().statements(item, b).collect::<Vec<_>>();
        stmts.sort_by_key(|(_, range)| range.start);
        for (idx, _) in stmts {
            let st = &b.stmts()[idx];
            if let HirStmt::Declare(Declaration::Event, block) = *st {
                let event = records::target(b, block).ok_or(INVALID)?;
                let payload = self.payload(i, r, origin, b, b.block(block).ok_or(INVALID)?)?;
                self.projections
                    .get_mut(&rank)
                    .ok_or(INVALID)?
                    .events
                    .insert(event.clone(), payload.clone());
                self.events.insert((origin, event), payload);
            }
            if origin.local.kind == ItemKind::Component
                && matches!(
                    st,
                    HirStmt::Declare(
                        Declaration::Let
                            | Declaration::State
                            | Declaration::Computed
                            | Declaration::Output,
                        _
                    )
                )
            {
                self.next_state = self.next_state.checked_add(1).ok_or(CAP)?;
            }
            let extra = match *st {
                HirStmt::Control(Control::Bind(false), block)
                    if b.block(block)
                        .is_some_and(|s| s.iter().any(|v| matches!(v, HirStmt::Binder(_)))) =>
                {
                    1
                }
                HirStmt::Control(Control::Consume(_), _) => 1,
                HirStmt::Control(Control::For, body) => short(
                    b.block(body)
                        .ok_or(INVALID)?
                        .iter()
                        .filter(|s| matches!(s, HirStmt::Pattern(_)))
                        .count(),
                )?,
                _ => 0,
            };
            self.next_slot = self.next_slot.checked_add(extra).ok_or(CAP)?;
        }

        let local_count = self.next_slot - local_start;
        if let Some(rec) = self.recursion.get(&origin) {
            self.next_slot = self.next_slot.checked_sub(rec.excluded).ok_or(CAP)?;
        }
        let mut handles = BTreeMap::new();
        for n in b.nodes().values() {
            if let Some(&HirExpr::HandleRef(h)) = n.handle.and_then(|e| b.exprs().get(e))
                && let Some(tag) = sema::nominal_name(b, n.tag)
            {
                handles.insert(h, tag);
            }
        }
        let mut reads = BTreeSet::new();
        for expr in b.exprs().values() {
            if let &HirExpr::Field { base, field, .. } = expr
                && let Some(&HirExpr::HandleRef(h)) = b.exprs().get(base)
                && reads.insert((h, field))
                && let Some(tag) = handles.get(&h)
            {
                use crate::typecheck::nodes::{Controller, NativeOutput};
                let field = b.text(field).ok_or(INVALID)?;
                let output = Controller::for_tag(tag)
                    .and_then(|c| c.output_type(field))
                    .or_else(|| {
                        wrap.and_then(|w| Controller::for_tag(&w.path))?
                            .output_type(field)
                    });
                let ty = match output {
                    Some(NativeOutput::Scalar(ty)) => ty,
                    Some(NativeOutput::NullableList(t)) => {
                        self.types.list(t).map_err(|_| CAP)? | NULLABLE_TYPE_BIT
                    }
                    None => continue,
                };
                let slot = u16::MAX;
                self.next_slot = self.next_slot.checked_add(1).ok_or(CAP)?;
                self.projections
                    .get_mut(&rank)
                    .ok_or(INVALID)?
                    .outputs
                    .entry(b.text(h).ok_or(INVALID)?.to_owned())
                    .or_default()
                    .insert(field.to_owned(), (slot, ty));
            }
        }
        let mut forwarded = 0u16;
        self.projections.get_mut(&rank).ok_or(INVALID)?.annotations = b
            .types()
            .iter()
            .filter_map(|(h, _)| self.annotations.get(&(origin, h)).map(|&ty| (h, ty)))
            .collect();

        for (step, before) in call_order(b)? {
            if let Step::Channel(block) = step
                && let Some((name, _, _)) = channel(b, block)
                && let Some(sym) = scope.resolve(&name)
                && !self.channels.contains_key(&sym.owner)
            {
                let id = self.context_slot()?;
                self.channels.insert(sym.owner, id);
            }
            let Step::Node(node) = step else { continue };
            let n = b.nodes().get(node).ok_or(INVALID)?;
            let arguments = sema::nominal_type_args(b, n.tag);

            let Some(tag) = sema::nominal_name(b, n.tag) else {
                continue;
            };
            let Some(sym) = scope.resolve(&tag) else {
                continue;
            };
            if sym.kind != ItemKind::Component {
                continue;
            }
            let Some((_, _, callee)) = r.universe.body(sym.owner) else {
                continue;
            };

            if let Some(component) =
                i.libraries[&i.scopes[&sym.owner.file].package].component(sym.owner)
            {
                for stmt in b.block(n.children).unwrap_or_default() {
                    let HirStmt::Control(Control::Scope, children) = *stmt else {
                        continue;
                    };
                    for s in b
                        .block(children)
                        .unwrap_or_default()
                        .iter()
                        .flat_map(|s| match *s {
                            HirStmt::Control(Control::ExportGroup(_), group) => {
                                b.block(group).unwrap_or_default()
                            }
                            _ => std::slice::from_ref(s),
                        })
                    {
                        if let HirStmt::Forward(h) = *s
                            && let Some(f) = b.forwards().get(h)
                            && !f.has_binder_list
                        {
                            let slot = f.inner.and_then(|k| b.text(k)).unwrap_or_default();
                            let n = match f.kind {
                                ForwardKind::Slot => component
                                    .contract
                                    .slots
                                    .get(slot)
                                    .map_or(0, |c| c.fields.len()),
                                ForwardKind::Event => {
                                    component.contract.events.get(slot).map_or(0, Vec::len)
                                }
                                ForwardKind::Part => 0,
                            };
                            forwarded = forwarded.checked_add(short(n)?).ok_or(CAP)?;
                        }
                    }
                }
            }
            let names = sema::resolve::extract_type_params(callee);
            let mut bound = BTreeMap::new();
            for (name, t) in names.iter().zip(arguments) {
                bound.insert(
                    name.clone(),
                    r.resolve_hir_type(origin, b, t, subst)
                        .map_err(|_| INVALID)?,
                );
            }
            if bound.len() != names.len()
                && let Some(args) =
                    sema::component::node_actuals_block(b, n).and_then(|s| b.block(s))
            {
                for arg in args {
                    let HirStmt::Attr(a) = *arg else { continue };
                    let (key, e, place) = match b.attrs().get(a) {
                        Some(&HirAttr::Property(Some(k), e)) => (k, Some(e), None),
                        Some(&HirAttr::Binding(k, _, fields)) => {
                            let xs = b.block(fields).unwrap_or_default();
                            let expr = xs.iter().find_map(|s| {
                                if let HirStmt::Expr(e) = *s {
                                    Some(e)
                                } else {
                                    None
                                }
                            });
                            let place = xs.iter().find_map(|s| {
                                if let HirStmt::Control(Control::Place, path) = *s {
                                    records::target(b, path)
                                } else {
                                    None
                                }
                            });
                            (k, expr, place)
                        }
                        _ => continue,
                    };
                    let Some(t) = callee
                        .params()
                        .values()
                        .iter()
                        .find(|p| callee.text(p.name) == b.text(key))
                        .and_then(|p| p.ty)
                    else {
                        continue;
                    };
                    let local = place.or_else(|| sema::body_path_string(b, e?));
                    let mut value = local
                        .as_ref()
                        .and_then(|n| {
                            b.params()
                                .values()
                                .iter()
                                .find(|p| b.text(p.name) == Some(n))
                                .and_then(|p| p.ty)
                        })
                        .and_then(|h| r.resolve_hir_type(origin, b, h, subst).ok());
                    if value.is_none()
                        && let Some(n) = &local
                    {
                        for s in b.stmts() {
                            if let HirStmt::Declare(
                                Declaration::State | Declaration::Let | Declaration::Computed,
                                fields,
                            ) = *s
                                && records::target(b, fields).as_ref() == Some(n)
                            {
                                value =
                                    b.block(fields).unwrap_or_default().iter().find_map(
                                        |s| match *s {
                                            HirStmt::Type(t) => {
                                                r.resolve_hir_type(origin, b, t, subst).ok()
                                            }
                                            _ => None,
                                        },
                                    );
                                break;
                            }
                        }
                    }
                    if value.is_none()
                        && let Some(label) = e.and_then(|id| {
                            i.typed
                                .get(&origin)?
                                .expr_type_labels
                                .get(id.index())?
                                .as_deref()
                        })
                    {
                        value = resolve_label(r, file, label, subst, 0);
                    }
                    if let Some(value) = value
                        && !r.types.is_unknown(value)
                        && !r.types.is_null(value)
                    {
                        r.infer_hir_type_args(sym.owner.file, callee, t, value, &names, &mut bound);
                    }
                    if names.len() == bound.len() {
                        break;
                    }
                }
            }
            if names.len() != bound.len() {
                continue;
            }
            let native = native_inputs(i, origin, b, n, callee);
            let key = (sym.owner, bound.clone(), native.clone());
            let fresh = !self.instances.contains_key(&key);
            // Allocate a new callee after its actuals, before any caller handlers or fills.
            let pending = local_count.saturating_sub(before);
            self.next_slot = self.next_slot.checked_sub(pending).ok_or(CAP)?;
            let start = self.next_slot;
            self.component_layout(i, r, sym.owner, &bound, native, depth + 1)?;
            let size = self.next_slot.checked_sub(start).ok_or(CAP)?;

            self.next_slot = self.next_slot.checked_add(pending).ok_or(CAP)?;
            let callee = self.instances[&key];
            if fresh {
                let layout = self.projections.get_mut(&callee).ok_or(INVALID)?;
                layout.caller = Some((rank, node));
                layout.reserved = size;
            }
            if let Some(controller) = self.controllers.get(&origin).cloned()
                && sema::component::component_body_block(b)
                    .and_then(|body| b.block(body))
                    .is_some_and(|ss| ss.iter().any(|s| matches!(*s,HirStmt::Node(h) if h==node)))
            {
                self.controllers.entry(sym.owner).or_insert(controller);
            }
            self.projections
                .get_mut(&rank)
                .ok_or(INVALID)?
                .calls
                .insert(node, callee);
        }
        self.next_slot = self.next_slot.checked_add(forwarded).ok_or(CAP)?;
        Ok(())
    }
    fn context_slot(&mut self) -> Result<u16> {
        let id = self.next_context;
        self.next_context = id.checked_add(1).ok_or(CAP)?;
        Ok(id)
    }
}

pub(super) fn channel(
    b: &BodyHir,
    block: Block,
) -> Option<(String, Option<String>, Option<ExprId>)> {
    let mut name = None;
    let mut local = None;
    let mut value = None;
    for &stmt in b.block(block)? {
        match stmt {
            HirStmt::Binder(k) if name.is_none() => name = Some(b.text(k)?.to_owned()),
            HirStmt::Binder(k) => local = Some(b.text(k)?.to_owned()),
            HirStmt::Expr(e) if name.is_none() => name = sema::body_path_string(b, e),
            HirStmt::Expr(e) => value = Some(e),
            _ => {}
        }
    }
    Some((name?, local, value))
}

type BusBlock<'a> = (Option<String>, &'a [HirStmt]);
fn bus_blocks(b: &BodyHir, owner: OwnerId, kind: Declaration) -> Result<Vec<BusBlock<'_>>> {
    let root = b.block(b.root().fields).ok_or(INVALID)?;
    if owner.local.kind != ItemKind::Bus {
        return Ok(vec![(None, root)]);
    }
    let mut members = Vec::new();
    for s in root {
        if let HirStmt::Declare(k, block) = *s
            && k == kind
        {
            members.push((
                Some(records::target(b, block).ok_or(INVALID)?),
                b.block(block).ok_or(INVALID)?,
            ));
        }
    }
    Ok(members)
}
impl Image {
    // External slots are allocated in host-key order before declaration traversal.
    pub(super) fn external_types(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        all: &[OwnerId],
    ) -> Result<()> {
        let mut slots = BTreeMap::new();
        for &origin in all {
            if !matches!(origin.local.kind, ItemKind::Bus | ItemKind::Extern) {
                continue;
            }
            let (_, _, b) = r.universe.body(origin).ok_or(INVALID)?;
            let tab = &i.tables[&origin.file];
            for (member, stmts) in bus_blocks(b, origin, Declaration::Extern)? {
                let m = if let Some(n) = &member {
                    tab.bus_members.get(&(origin, n.clone()))
                } else {
                    tab.externs.get(&origin)
                }
                .ok_or(INVALID)?;
                if slots
                    .insert(m.host_key.clone(), (origin, member, m, b, stmts))
                    .is_some()
                {
                    return Err(INVALID);
                }
            }
        }
        for (key, (origin, member, m, b, stmts)) in slots {
            let mut ty = self.field_type(i, r, origin, b, stmts)?;
            if stmts
                .iter()
                .any(|s| matches!(s,HirStmt::Modifier(k) if b.text(*k)==Some("secret")))
            {
                ty = self.types.secret(ty).map_err(|_| INVALID)?;
            }
            self.externs
                .insert(key, (origin, member, m.name.clone(), m.readonly, ty));
        }
        Ok(())
    }
    fn field_type(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        origin: OwnerId,
        b: &BodyHir,
        stmts: &[HirStmt],
    ) -> Result<u16> {
        let t = stmts
            .iter()
            .find_map(|s| {
                if let HirStmt::Type(t) = *s {
                    Some(t)
                } else {
                    None
                }
            })
            .ok_or(INVALID)?;
        self.annotation(i, r, origin, b, t)
    }
    fn payload(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        origin: OwnerId,
        b: &BodyHir,
        stmts: &[HirStmt],
    ) -> Result<Payload> {
        let mut fields = Vec::new();
        for stmt in stmts {
            if let HirStmt::Declare(Declaration::Payload, block) = *stmt {
                for s in b.block(block).ok_or(INVALID)? {
                    match *s {
                        HirStmt::Type(t) => {
                            fields.push((None, self.annotation(i, r, origin, b, t)?))
                        }
                        HirStmt::Declare(Declaration::Field, field) => fields.push((
                            Some(records::target(b, field).ok_or(INVALID)?),
                            self.field_type(i, r, origin, b, b.block(field).ok_or(INVALID)?)?,
                        )),
                        _ => {}
                    }
                }
            }
        }
        Ok(fields)
    }
}

// A root spread can specialize the native input protocol of a called template.
pub(super) fn native_inputs(
    i: &Inputs,
    owner: OwnerId,
    b: &BodyHir,
    node: &HirNode,
    callee: &BodyHir,
) -> NativeInputs {
    let params = callee.params().values();
    let mut inputs = BTreeMap::new();
    if !params.iter().any(sema::resolve::is_root_props_param) {
        return inputs;
    }
    for s in b.block(node.children).unwrap_or_default() {
        let HirStmt::Control(Control::Actuals | Control::Scope, block) = *s else {
            continue;
        };
        for st in b.block(block).unwrap_or_default() {
            if let HirStmt::Attr(a) = *st
                && let Some(&HirAttr::Property(Some(k), e)) = b.attrs().get(a)
                && let Some(key) = b.text(k)
                && matches!(
                    key,
                    "value"
                        | "default_value"
                        | "key"
                        | "item_key"
                        | "preview_target"
                        | "multiple"
                        | "integer"
                        | "allow_empty"
                        | "selection_mode"
                )
                && !params.iter().any(|p| callee.text(p.name) == Some(key))
            {
                let label = i
                    .typed
                    .get(&owner)
                    .and_then(|t| t.expr_type_labels.get(e.index()))
                    .and_then(Option::as_deref)
                    .unwrap_or_default();
                let mode = match b.exprs().get(e) {
                    Some(HirExpr::Literal(Literal::Bool(true))) => "true",
                    Some(HirExpr::Literal(Literal::Bool(false))) => "false",
                    _ => sema::dot_member_name(b, e).unwrap_or_default(),
                };
                inputs.insert(key.to_owned(), format!("{label}:{mode}"));
            }
        }
    }
    inputs
}

// Literal row-template references are lexical entry points even when their
// containing component is later discarded by the application projection.
pub(super) fn row_names(b: &BodyHir) -> BTreeSet<String> {
    let mut pending = b
        .attrs()
        .values()
        .iter()
        .filter_map(|a| match *a {
            HirAttr::Property(Some(key), e) if b.text(key) == Some("row_template") => Some(e),
            _ => None,
        })
        .chain(
            b.params()
                .values()
                .iter()
                .filter(|p| b.text(p.name) == Some("row_template"))
                .filter_map(|p| p.default),
        )
        .collect::<Vec<_>>();
    let mut names = BTreeSet::new();
    while let Some(e) = pending.pop() {
        match b.exprs().get(e) {
            Some(&HirExpr::Literal(Literal::Str(k) | Literal::RawStr(k))) => {
                names.extend(b.text(k).and_then(sema::decode_literal_string))
            }
            Some(&HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            }) => pending.extend([then_expr, else_expr]),
            Some(&HirExpr::Binary { lhs, rhs, .. }) => pending.extend([lhs, rhs]),
            Some(&HirExpr::Group(inner)) => pending.push(inner),
            Some(&HirExpr::Match { arms, .. }) => {
                for s in b.block(arms).unwrap_or_default() {
                    if let HirStmt::ValueArm(a) = *s
                        && let Some(HirStmt::Expr(v)) = b.block(a).unwrap_or_default().last()
                    {
                        pending.push(*v);
                    }
                }
            }
            _ => {}
        }
    }
    names
}

fn resolve_label(
    r: &mut HirResolver<'_>,
    file: crate::query::FileId,
    label: &str,
    subst: &sema::types::TypeSubst,
    depth: u8,
) -> Option<TypeId> {
    if depth >= 32 {
        return None;
    }
    if let Some(inner) = label.strip_suffix('?') {
        let ty = resolve_label(r, file, inner, subst, depth + 1)?;
        return Some(r.types.option(ty));
    }
    if let Some(inner) = label
        .strip_prefix("List<")
        .and_then(|s| s.strip_suffix('>'))
    {
        let ty = resolve_label(r, file, inner, subst, depth + 1)?;
        return Some(r.types.list(ty));
    }
    r.resolve_named_type(file, label, &[], subst).ok()
}

/// A depth-limited self-call keeps live parameters before the recursive call.
/// The terminal specialization retains only the fallback branch.
pub(super) struct Recursion {
    pub limit: u16,
    pub stride: u16,
    pub condition: Block,
    pub excluded: u16,
}
fn bindings_in(b: &BodyHir, root: Block) -> Result<u16> {
    let mut stack = vec![root];
    let mut count = 0u16;
    while let Some(block) = stack.pop() {
        for stmt in b.block(block).ok_or(INVALID)? {
            match *stmt {
                HirStmt::Control(op, inner) => {
                    if matches!(op, Control::Bind(false))
                        && b.block(inner)
                            .is_some_and(|s| s.iter().any(|v| matches!(v, HirStmt::Binder(_))))
                    {
                        count = count.checked_add(1).ok_or(CAP)?;
                    }
                    stack.push(inner);
                }
                HirStmt::Node(n) => stack.push(b.nodes().get(n).ok_or(INVALID)?.children),
                HirStmt::Pattern(_) if block == root => count = count.checked_add(1).ok_or(CAP)?,
                _ => {}
            }
        }
    }
    Ok(count)
}
fn recursion(b: &BodyHir, params: u16, name: &str) -> Result<Option<(Recursion, u16)>> {
    let Some(depth) = b
        .block(b.root().fields)
        .ok_or(INVALID)?
        .iter()
        .find_map(|s| match *s {
            HirStmt::Declare(Declaration::MaxDepth, fields) => Some(fields),
            _ => None,
        })
    else {
        return Ok(None);
    };
    let limit = b
        .block(depth)
        .ok_or(INVALID)?
        .iter()
        .find_map(|s| match *s {
            HirStmt::Modifier(k) => b.text(k)?.parse::<u16>().ok(),
            _ => None,
        })
        .ok_or(INVALID)?;
    if !(1..=64).contains(&limit) {
        return Err(CAP);
    }
    let Some(condition) = sema::component::component_body_block(b)
        .and_then(|block| b.block(block))
        .and_then(|s| {
            s.iter().find_map(|s| match *s {
                HirStmt::Control(Control::If, block) => Some(block),
                _ => None,
            })
        })
    else {
        return Err(INVALID);
    };
    let yes = b
        .block(condition)
        .ok_or(INVALID)?
        .iter()
        .filter_map(|s| match *s {
            HirStmt::Control(Control::Scope, block) => Some(block),
            _ => None,
        })
        .nth(1)
        .ok_or(INVALID)?;
    let extra = params.checked_add(bindings_in(b, yes)?).ok_or(CAP)?;
    let before = call_order(b)?
        .into_iter()
        .find_map(|(step, before)| {
            let Step::Node(node) = step else { return None };
            (sema::nominal_name(b, b.nodes().get(node)?.tag).as_deref() == Some(name))
                .then_some(before)
        })
        .unwrap_or_default();
    let stride = params.checked_add(before).ok_or(CAP)?;
    Ok(Some((
        Recursion {
            limit,
            stride,
            condition,
            excluded: extra - params,
        },
        extra.checked_mul(limit - 1).ok_or(CAP)?,
    )))
}

impl Image {
    pub(super) fn activate(&mut self, origin: OwnerId, rank: usize) {
        if let Some(p) = self.projections.get(&rank) {
            self.next_slot = p.slot;
            self.next_state = p.state;
            for (event, payload) in &p.events {
                self.events.insert((origin, event.clone()), payload.clone());
            }
            for (handle, outputs) in &p.outputs {
                self.outputs
                    .insert((origin, handle.clone()), outputs.clone());
            }
            for &(t, ty) in &p.annotations {
                self.annotations.insert((origin, t), ty);
            }
        }
    }
}

// The node arena is post-order. Follow block handles to recover evaluation order.
enum Step {
    Node(NodeId),
    Channel(Block),
}
fn call_order(b: &BodyHir) -> Result<Vec<(Step, u16)>> {
    let mut calls = Vec::new();
    let mut pending = b
        .block(b.root().fields)
        .ok_or(INVALID)?
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    let mut before = 0u16;
    while let Some(stmt) = pending.pop() {
        let block = match stmt {
            HirStmt::Node(node) => {
                calls.push((Step::Node(node), before));
                b.nodes().get(node).ok_or(INVALID)?.children
            }
            HirStmt::Control(op, block) => {
                let fields = b.block(block).ok_or(INVALID)?;
                if matches!(op, Control::Consume(_) | Control::Provide(_)) {
                    calls.push((Step::Channel(block), before));
                }
                let n = match op {
                    Control::Bind(false)
                        if fields.iter().any(|s| matches!(s, HirStmt::Binder(_))) =>
                    {
                        1
                    }
                    Control::Consume(_) => 1,
                    Control::For => short(
                        fields
                            .iter()
                            .filter(|s| matches!(s, HirStmt::Pattern(_)))
                            .count(),
                    )?,
                    _ => 0,
                };
                before = before.checked_add(n).ok_or(CAP)?;
                block
            }
            HirStmt::ValueArm(block) => block,
            HirStmt::Slot(id) => b.slots().get(id).ok_or(INVALID)?.contract,
            HirStmt::Forward(h) => b.forwards().get(h).ok_or(INVALID)?.payload,
            _ => continue,
        };
        pending.extend(b.block(block).ok_or(INVALID)?.iter().rev().copied());
    }
    Ok(calls)
}
