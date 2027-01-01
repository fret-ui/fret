//! Link attachment leaves after delayed handlers and specialized owners have
//! acquired final record positions. Keep indices relative to each ROM owner.
use super::*;

#[derive(Default)]
pub(super) struct Tables {
    patches: BTreeMap<u64, Patch>,
    protocols: BTreeMap<String, std::sync::Arc<ControllerProtocol>>,
    reads: HashMap<(OwnerId, ExprId), (String, u32)>,
    anchors: std::collections::HashSet<(OwnerId, String)>,
}
#[derive(PartialEq)]
struct Patch {
    schema: u16,
    diff: u8,
    entries: Vec<u8>,
}
impl Patch {
    fn canonical_hash(&self) -> u64 {
        let mut key = self.schema.to_le_bytes().to_vec();
        key.extend([self.diff, 0]);
        key.extend(&self.entries);
        blake3_64(&key)
    }
}
pub(super) enum Leaf {
    Wire(Option<(WireEdgeKind, u16)>),
    Custom(std::sync::Arc<ControllerProtocol>, u16),
    Provider(String, bool),
    Consumer(String, u32, bool),
    Patch(u64),
    Linked(u16),
}
impl Leaf {
    pub(super) fn raw(self) -> Result<u32> {
        match self {
            Self::Wire(_) => Ok(0),
            Self::Linked(id) => Ok(id.into()),
            _ => Err(INVALID),
        }
    }
}

pub(super) fn read(b: &BodyHir, id: ExprId) -> Option<(String, u32)> {
    let HirExpr::Field {
        base: _,
        field,
        optional: false,
        ..
    } = *b.exprs().get(id)?
    else {
        return None;
    };
    let mask = sema::lut::pseudo::<u32>(b.text(field)?)?;
    let name = match b.state_receiver(id)? {
        StateReceiver::Handle(h) => format!("&{}", b.text(h)?),
        StateReceiver::Scope(h) => b.text(h)?.to_owned(),
    };
    Some((name, mask))
}
impl Tables {
    pub(super) fn register(
        &mut self,
        path: &str,
        p: &ControllerProtocol,
    ) -> std::sync::Arc<ControllerProtocol> {
        self.protocols
            .entry(path.into())
            .or_insert_with(|| std::sync::Arc::new(p.clone()))
            .clone()
    }
}
impl Owner<'_, '_> {
    pub(super) fn leaf(&mut self, tag: Tag, flags: u16, leaf: Leaf) -> Result<()> {
        let idx = self.start(tag, None);
        let r = self.rec_mut(idx)?;
        r.attachment = Some(leaf);
        r.flags = flags;
        Ok(())
    }
    pub(super) fn nominal_wire(&mut self, path: &str) -> Result<()> {
        if let Some(w) = sema::component::builtin_wire(path) {
            return self.wire(w);
        }
        let (protocol, role) = self
            .resolver
            .universe
            .protocol_role(self.origin.file, path)
            .ok_or(INVALID)?;
        let key = path.rsplit_once("::").ok_or(INVALID)?.0;
        let p = self.image.attachments.register(key, protocol);
        self.leaf(
            Tag::WireAttach,
            WireAttachment::CUSTOM.to_u16(),
            Leaf::Custom(p, short(role)?),
        )
    }
    pub(super) fn wire(&mut self, w: WireRole) -> Result<()> {
        let wire = WireAttachment::from_builtin_present(w.controller.0, w.role.0)?;
        let spec = w.spec().ok_or(INVALID)?;
        let edge = if let Some(pair) = spec.paired_role {
            let target = WireAttachment::from_builtin_present(w.controller.0, pair.0)?;
            Some((WireEdgeKind::PairedRole, target.to_u16()))
        } else if spec.name == "trigger"
            && self
                .records
                .iter()
                .rev()
                .find(|r| r.tag == Tag::Node && r.size == 1)
                .and_then(|r| self.body.nodes().get(r.source_node?))
                .and_then(|n| sema::component::node_prop_expr(self.body, n, "display"))
                .and_then(|e| sema::dot_member_name(self.body, e))
                == Some("contents")
        {
            // Delegation changes the physical action target, retaining the same endpoint.
            Some((WireEdgeKind::DelegatedTrigger, wire.to_u16()))
        } else {
            None
        };
        self.leaf(Tag::WireAttach, wire.to_u16(), Leaf::Wire(edge))
    }
    // Resolve handle reads only in guard position. A component can publish an
    // ordinary output named checked or selected. Such reads keep their slot.
    pub(super) fn index_guards(&mut self) {
        let b = self.body;
        for rule in b.rules().values() {
            for e in sema::rule_branches(b, rule).filter_map(|(e, _)| e) {
                sema::expr::visit_expr(b, e, |id, _| {
                    if let Some((name, mask)) = read(b, id) {
                        if let Some(handle) = name.strip_prefix('&') {
                            if let Some(HirExpr::Field { field, .. }) = b.exprs().get(id)
                                && self
                                    .image
                                    .outputs
                                    .get(&(self.origin, handle.into()))
                                    .is_some_and(|o| {
                                        o.contains_key(b.text(*field).unwrap_or_default())
                                    })
                            {
                                return false;
                            }
                            self.image
                                .attachments
                                .anchors
                                .insert((self.origin, name.clone()));
                        }
                        self.image
                            .attachments
                            .reads
                            .insert((self.origin, id), (name, mask));
                    }
                    false
                });
            }
        }
    }
    pub(super) fn guard_read(&self, id: ExprId) -> Option<(&str, u32)> {
        self.image
            .attachments
            .reads
            .get(&(self.origin, id))
            .map(|(name, mask)| (name.as_str(), *mask))
    }
    pub(super) fn providers(&mut self, idx: usize, n: &HirNode) -> Result<()> {
        let b = self.body;
        if let Some(h) = self.records.get(idx).and_then(|r| r.handle.as_deref()) {
            let name = format!("&{h}");
            if self
                .image
                .attachments
                .anchors
                .contains(&(self.origin, name.clone()))
            {
                self.leaf(
                    Tag::StateScope,
                    ROM_STATE_SCOPE_PROVIDER,
                    Leaf::Provider(name, false),
                )?;
            }
        }
        // A handle outside the ancestor stack needs a private lexical binding.
        // Keep the verifier's provider on the consuming node, and resolve its
        // target in the instance after forward declarations and slots mount.
        if !self.image.attachments.reads.is_empty() {
            if let Some(h) = self.records.get(idx).ok_or(INVALID)?.handle.as_ref() {
                self.style.handles.push(format!("&{h}"));
            }
            let mut local = BTreeSet::new();
            let mut work = vec![n.children];
            while let Some(block) = work.pop() {
                for &stmt in b.block(block).unwrap_or_default() {
                    match stmt {
                        HirStmt::Rule(r) => {
                            for (condition, effects) in
                                sema::rule_branches(b, b.rules().get(r).ok_or(INVALID)?)
                            {
                                work.push(effects);
                                if let Some(e) = condition {
                                    sema::expr::visit_expr(b, e, |id, _| {
                                        if let Some((name, _)) = self.guard_read(id)
                                            && name.starts_with('&')
                                            && !self.style.handles.iter().any(|h| h == name)
                                        {
                                            local.insert(name.to_owned());
                                        }
                                        false
                                    });
                                }
                            }
                        }
                        HirStmt::SkinMatch(_) => work.extend(sema::rule_blocks(b, stmt)),
                        HirStmt::Control(Control::Scope | Control::Override, inner) => {
                            work.push(inner)
                        }
                        _ => {}
                    }
                }
            }
            for name in local {
                self.leaf(
                    Tag::StateScope,
                    ROM_STATE_SCOPE_PROVIDER,
                    Leaf::Provider(name, true),
                )?;
            }
        }
        let children = b.block(n.children).ok_or(INVALID)?;
        for s in children.iter().chain(
            children
                .iter()
                .filter_map(|s| match *s {
                    HirStmt::Control(Control::Scope | Control::Actuals, body) => b.block(body),
                    _ => None,
                })
                .flatten(),
        ) {
            if let HirStmt::StateScope(k) = *s {
                self.leaf(
                    Tag::StateScope,
                    ROM_STATE_SCOPE_PROVIDER,
                    Leaf::Provider(b.text(k).ok_or(INVALID)?.to_owned(), false),
                )?;
            }
        }
        Ok(())
    }
    pub(super) fn patch(&mut self, patch: Handle<ThemePatch>) -> Result<()> {
        let b = self.body;
        let mut groups = vec![(patch, None, String::new())];
        let mut patches = BTreeMap::<u16, BTreeMap<u16, (u8, Vec<u8>)>>::new();
        while let Some((group, parent, prefix)) = groups.pop() {
            for entry in b
                .patches()
                .get(group)
                .ok_or(INVALID)?
                .entries
                .get(b.patch_entries().values())
                .ok_or(INVALID)?
            {
                let HirExpr::TokenRef(path, ns) = *b.exprs().get(entry.path).ok_or(INVALID)? else {
                    return Err(INVALID);
                };
                let names = path.get(b.names()).ok_or(INVALID)?;
                let (head, tail) = names.split_at_checked(1 + usize::from(ns)).ok_or(INVALID)?;
                let name = head
                    .iter()
                    .filter_map(|&k| b.text(k))
                    .collect::<Vec<_>>()
                    .join("::");
                let explicit = self
                    .resolver
                    .universe
                    .resolve(self.origin.file, &name)
                    .filter(|s| s.kind == ItemKind::Tokens);
                let (schema, mut key, tail) =
                    if entry.has_dollar || ns > 0 || prefix.is_empty() && explicit.is_some() {
                        (Some(explicit.ok_or(INVALID)?.owner), String::new(), tail)
                    } else {
                        (parent, prefix.clone(), names)
                    };
                for &k in tail {
                    key.push_str(&sema::token_key_segment(b.text(k).ok_or(INVALID)?));
                }
                let e = match entry.value {
                    ThemePatchValue::Group(g) => {
                        groups.push((g, schema, key));
                        continue;
                    }
                    ThemePatchValue::Expr(e) => sema::unwrap_group(b, e),
                };
                let target = if let Some(o) = schema {
                    self.image.token_ids.get(&(o, key))
                } else {
                    let scope = self
                        .resolver
                        .universe
                        .scope(self.origin.file)
                        .ok_or(INVALID)?;
                    scope
                        .local
                        .keys()
                        .filter_map(|n| scope.resolve(n))
                        .find_map(|s| self.image.token_ids.get(&(s.owner, key.clone())))
                };
                let &(schema, slot, ty) = target.ok_or(INVALID)?;
                let text = Some(ty) == self.image.text_style_ty;
                let tag = if text {
                    12
                } else if ty >= FIRST_NOMINAL_TYPE_ID {
                    SLOT_TYPE_TAG_DISCRETE_ENUM
                } else {
                    tokens::slot_kind(ty)?
                };
                let mut payload = Vec::new();
                let kind = if let Some(ink) = sentinel(b, e) {
                    words(&mut payload, [ink, 0, 0, 0]);
                    ThemePatchValueKind::StaticInkSlot
                } else if matches!(b.exprs().get(e), Some(HirExpr::TokenRef(..))) {
                    let E::Load {
                        opcode: OP_LOAD_TOKEN,
                        a,
                        b,
                    } = self.expr(e, Some(ty))?.kind
                    else {
                        return Err(INVALID);
                    };
                    halves(&mut payload, [a, b]);
                    words(&mut payload, [0; 3]);
                    ThemePatchValueKind::StaticUserTokenRef
                } else {
                    let expected = (ty == TY_RATIO_ID).then(|| {
                        self.resolver
                            .types
                            .primitive(sema::types::PrimitiveType::Ratio)
                    });
                    let value = self
                        .resolver
                        .eval_const_expr(self.origin, b, e, &BTreeMap::new(), expected)
                        .ok_or(INVALID)?;
                    let pkg = self
                        .resolver
                        .universe
                        .scope(self.origin.file)
                        .ok_or(INVALID)?
                        .package;
                    let profile = self.image.profile;
                    self.image.write_token_slot(
                        &mut payload,
                        pkg,
                        None,
                        BundleRole::App,
                        &profile,
                        0,
                        slot,
                        ty,
                        &value,
                    )?;
                    if payload.len() != 20 {
                        return Err(INVALID);
                    }
                    payload.drain(..4);
                    ThemePatchValueKind::ConstScalar
                };
                let mut row = Vec::new();
                halves(&mut row, [slot]);
                row.extend([tag, kind as u8]);
                words(&mut row, [0]);
                row.extend(payload);
                patches
                    .entry(schema)
                    .or_default()
                    .insert(slot, (tokens::slot_diff_mask(ty, text), row));
            }
        }
        for (schema, rows) in patches {
            let mut diff = 0;
            let mut entries = Vec::new();
            for (mask, row) in rows.into_values() {
                diff |= mask;
                entries.extend(row);
            }
            let patch = Patch {
                schema,
                diff,
                entries,
            };
            let hash = patch.canonical_hash();
            if hash == 0
                || self
                    .image
                    .attachments
                    .patches
                    .get(&hash)
                    .is_some_and(|old| old != &patch)
            {
                return Err(INVALID);
            }
            self.image.attachments.patches.insert(hash, patch);
            self.leaf(Tag::ThemePatch, 0, Leaf::Patch(hash))?;
        }
        Ok(())
    }
}
pub(super) fn sentinel(b: &BodyHir, e: ExprId) -> Option<u32> {
    match sema::dot_member_name(b, e)? {
        "inherit" => Some(INK_SENTINEL_INHERIT),
        "transparent" => Some(INK_SENTINEL_TRANSPARENT),
        _ => None,
    }
}
impl Tables {
    pub(super) fn patch_assets(&mut self, mut visit: impl FnMut(u32) -> u32) {
        for patch in self.patches.values_mut() {
            for row in patch.entries.as_chunks_mut::<THEME_PATCH_ENTRY_LEN>().0 {
                let [_, _, tag, kind, _, _, _, _, a, b, c, d, ..] = row;
                if *tag == 10 && *kind == ThemePatchValueKind::ConstScalar as u8 {
                    let old = u32::from_le_bytes([*a, *b, *c, *d]);
                    [*a, *b, *c, *d] = visit(old).to_le_bytes();
                }
            }
        }
    }
    fn contexts(&self, sections: &mut Vec<Section>) -> Result<BTreeMap<u64, u16>> {
        let mut ids = BTreeMap::new();
        if !self.patches.is_empty() {
            let mut bytes = vec![0; THEME_PATCH_HEADER_LEN];
            let mut offset = 0u32;
            // The leaf holds the pre-pruning key. Sort both tables by the final
            // hash after relocation and translate leaf keys into that order.
            let mut ordered = BTreeMap::new();
            for (&key, patch) in &self.patches {
                let hash = patch.canonical_hash();
                if hash == 0 || ordered.insert(hash, (key, patch)).is_some() {
                    return Err(INVALID);
                }
            }
            for (&hash, &(key, p)) in &ordered {
                let id = short(ids.len() + 1)?;
                ids.insert(key, id);
                let n = short(p.entries.len() / THEME_PATCH_ENTRY_LEN)?;
                bytes.extend(hash.to_le_bytes());
                words(&mut bytes, [offset]);
                halves(&mut bytes, [n, p.schema]);
                bytes.extend([p.diff, 0]);
                halves(&mut bytes, [id]);
                words(&mut bytes, [0]);
                offset = offset.checked_add(n.into()).ok_or(CAP)?;
            }
            for (_, p) in ordered.into_values() {
                bytes.extend(&p.entries);
            }
            let n = count(ids.len())?;
            bytes
                .get_mut(..4)
                .ok_or(INVALID)?
                .copy_from_slice(&n.to_le_bytes());
            bytes
                .get_mut(4..8)
                .ok_or(INVALID)?
                .copy_from_slice(&offset.to_le_bytes());
            sections.push(section(SectionKind::ThemePatchTable, n, bytes));
        }
        Ok(ids)
    }
    pub(super) fn link(
        &self,
        owners: &mut [BuiltOwner],
        strings: &mut Strings,
        sections: &mut Vec<Section>,
    ) -> Result<()> {
        let ids = self.contexts(sections)?;
        let mut wires = BTreeMap::new();
        let mut custom = BTreeMap::new();
        let mut protocols = BTreeMap::new();
        for p in self.protocols.values() {
            protocols.insert(
                (
                    strings.id(p.namespace())?,
                    strings.id(p.controller())?,
                    p.protocol_hash(),
                ),
                p.clone(),
            );
        }
        let mut scopes = Vec::new();
        let mut uses = Vec::new();
        let mut exported = HashMap::new();
        for (ordinal, o) in owners.iter_mut().enumerate() {
            let mut nodes = Vec::new();
            let mut providers = HashMap::<String, Vec<(usize, u16)>>::new();
            for (i, r) in o.records.iter_mut().enumerate() {
                while nodes.last().is_some_and(|&(_, end)| i >= end) {
                    nodes.pop();
                }
                if r.tag == Tag::Node {
                    nodes.push((count(i)?, i + r.size as usize));
                }
                // Only scope-bearing images need the verifier's barrier marker.
                if !self.reads.is_empty()
                    && r.tag == Tag::DirectiveAttachment
                    && r.name.as_deref() == Some("portal")
                {
                    r.flags |= ROM_DIRECTIVE_PORTAL;
                }
                let Some(leaf) = r.attachment.take() else {
                    continue;
                };
                let &(node, end) = nodes.last().ok_or(INVALID)?;
                r.attachment = Some(match leaf {
                    Leaf::Custom(p, role) => {
                        let key = (
                            strings.id(p.namespace())?,
                            strings.id(p.controller())?,
                            p.protocol_hash(),
                        );
                        protocols.insert(key, p);
                        if custom
                            .insert((o.id, node), (ordinal, i, key, role))
                            .is_some()
                        {
                            return Err(INVALID);
                        }
                        Leaf::Wire(None)
                    }
                    Leaf::Wire(edge) => {
                        if wires
                            .insert((o.id, node), (ordinal, i, r.flags, edge))
                            .is_some()
                        {
                            return Err(INVALID);
                        }
                        Leaf::Wire(None)
                    }
                    Leaf::Patch(hash) => Leaf::Linked(*ids.get(&hash).ok_or(INVALID)?),
                    Leaf::Provider(name, sibling) => {
                        let id = short(scopes.len())?;
                        providers.entry(name.clone()).or_default().push((end, id));
                        if !name.starts_with('&') {
                            exported.insert(name.clone(), id);
                        }
                        scopes.push((o.id, node, end, name, sibling));
                        Leaf::Linked(id)
                    }
                    Leaf::Consumer(name, mask, negated) => {
                        let local = providers.get_mut(&name).and_then(|stack| {
                            while stack.last().is_some_and(|&(end, _)| end <= i) {
                                stack.pop();
                            }
                            stack.last().map(|&(_, id)| id)
                        });
                        uses.push((ordinal, i, name, mask, negated, local));
                        continue;
                    }
                    Leaf::Linked(_) => return Err(INVALID),
                });
            }
        }
        if !wires.is_empty() || !protocols.is_empty() {
            let n = count(wires.len() + custom.len())?;
            let mut rows = Vec::new();
            let mut role_rows = Vec::new();
            let mut custom_rows = Vec::new();
            let mut offsets = BTreeMap::new();
            for (idx, (&key, p)) in protocols.iter().enumerate() {
                let start = count(role_rows.len() / CONTROLLER_PROTOCOL_ROLE_ROW_LEN)?;
                offsets.insert(key, (short(idx)?, start));
                words(&mut rows, [key.0, key.1]);
                rows.extend(key.2.to_le_bytes());
                words(&mut rows, [start, count(p.roles().len())?]);
                for role in p.roles() {
                    words(&mut role_rows, [strings.id(role.name())?, 0]);
                }
            }
            let mut edges = BTreeMap::new();
            for (&(owner, node), &(ordinal, index, source, edge)) in &wires {
                if let Some((kind, target)) = edge {
                    edges.insert((owner, node, source, target, kind), Some((ordinal, index)));
                }
            }
            for (i, (&(owner, node), &(ordinal, index, key, role))) in custom.iter().enumerate() {
                let &(protocol, start) = offsets.get(&key).ok_or(INVALID)?;
                halves(&mut custom_rows, [owner, protocol, role, 0]);
                words(&mut custom_rows, [count(index)?]);
                owners
                    .get_mut(ordinal)
                    .and_then(|o| o.records.get_mut(index))
                    .ok_or(INVALID)?
                    .payload
                    .push(count(i)?);
                let p = protocols.get(&key).ok_or(INVALID)?;
                for (kind, name) in p.roles().get(usize::from(role)).ok_or(INVALID)?.edges() {
                    let source = WireEndpoint::encode_custom(start + u32::from(role))?;
                    let target = WireEndpoint::encode_custom(
                        start + count(p.role_index(name).ok_or(INVALID)?)?,
                    )?;
                    edges.insert((owner, node, source, target, kind), None);
                }
            }
            let mut bytes = Vec::new();
            words(
                &mut bytes,
                [
                    count(wires.len())?,
                    count(edges.len())?,
                    count(protocols.len())?,
                    count(role_rows.len() / CONTROLLER_PROTOCOL_ROLE_ROW_LEN)?,
                    count(custom.len())?,
                    0,
                ],
            );
            for ((owner, node), (_, _, wire, _)) in wires {
                halves(&mut bytes, [owner, wire]);
                words(&mut bytes, [node]);
            }
            for (i, ((owner, node, source, target, kind), site)) in edges.into_iter().enumerate() {
                if let Some((ordinal, index)) = site {
                    owners
                        .get_mut(ordinal)
                        .and_then(|o| o.records.get_mut(index))
                        .ok_or(INVALID)?
                        .payload
                        .push(count(i)?);
                }
                halves(&mut bytes, [owner, source, target]);
                bytes.extend([kind as u8, 0]);
                words(&mut bytes, [node]);
            }
            bytes.extend(rows);
            bytes.extend(role_rows);
            bytes.extend(custom_rows);
            sections.push(section(SectionKind::ControllerWireTable, n, bytes));
        }
        if scopes.is_empty() && uses.is_empty() {
            return Ok(());
        }
        let mut bindings = BTreeMap::new();
        for (ordinal, i, name, mask, negated, local) in uses {
            let o = owners.get_mut(ordinal).ok_or(INVALID)?;
            let owner = o.id;
            let id = local
                .or_else(|| exported.get(&name).copied())
                .ok_or(INVALID)?;
            let (source, _, _, _, sibling) = scopes.get(usize::from(id)).ok_or(INVALID)?;
            if local.is_none() && *source == owner {
                return Err(INVALID);
            }
            let r = o.records.get_mut(i).ok_or(INVALID)?;
            r.flags = if *sibling {
                ROM_STATE_SCOPE_SIBLING
            } else if owner == *source {
                ROM_STATE_SCOPE_CONSUMER
            } else {
                ROM_STATE_SCOPE_IMPORTED_CONSUMER
            };
            r.attachment = Some(Leaf::Linked(id));
            // Address the consumer leaf directly. The verified table sorts by
            // record index, preserving per-node watch order even in a multi-read arm.
            bindings.insert((owner, count(i)?, id), (mask, negated, *sibling));
        }
        let n = count(scopes.len())?;
        let mut bytes = Vec::new();
        words(&mut bytes, [n, count(bindings.len())?, 0, 0]);
        for (id, (owner, node, _, name, _)) in scopes.into_iter().enumerate() {
            halves(&mut bytes, [short(id)?, owner]);
            words(&mut bytes, [strings.id(&name)?, node]);
            let flags = if name.starts_with('&') {
                0
            } else {
                STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE
            };
            bytes.extend([flags, 0, 0, 0]);
        }
        for ((owner, guard, id), (mask, negated, sibling)) in bindings {
            halves(&mut bytes, [id, owner]);
            words(&mut bytes, [guard, mask]);
            bytes.extend([
                (u8::from(negated) * STATE_SCOPE_BINDING_NEGATED)
                    | (u8::from(sibling) * STATE_SCOPE_BINDING_SIBLING),
                0,
                0,
                0,
            ]);
        }
        sections.push(section(SectionKind::StateScopeTable, n, bytes));
        Ok(())
    }
}
