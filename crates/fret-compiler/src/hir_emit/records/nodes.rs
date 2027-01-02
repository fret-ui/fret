//! Node construction, component instantiation and visual part references.

use super::*;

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

impl<'d, 'a: 'd, 'u> RecordFrame<'_, '_, 'a, 'u, 'd> {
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

    pub(super) async fn node(&mut self, node: Handle<HirNode>, n: &HirNode) -> Result<()> {
        let handles = self.style.handles.len();
        let parent_count = std::mem::take(&mut self.style.count);
        let outcome: Result<()> = async {
            let mut record = self.start_node(node, n)?;
            for &s in self.body.block(n.children).ok_or(INVALID)? {
                self.node_child(node, n, &mut record, s).await?;
            }
            self.style.count = parent_count;
            self.finish_node(node, n, record).await?;
            Ok(())
        }
        .await;
        self.style.handles.truncate(handles);
        if let Err(err) = outcome {
            self.note_internal_error(node, "node lowering", err);
            return Err(err);
        }
        Ok(())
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
        if let Some(path) = self
            .image
            .typed
            .get(&self.origin)
            .and_then(|t| t.slot_wires.get(&node))
            .cloned()
        {
            self.nominal_wire(&path)?;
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
            if Controller::is_text_editor_tag(&tag) && values.contains_key("secret") {
                match scalar("secret") {
                    Some(1) => flags |= ROM_NODE_SECRET,
                    Some(0) => {}
                    _ => {
                        let u = &self.resolver.universe;
                        self.image.diagnostic = Some(CompilerDiagnostic::error(
                            "E205",
                            u.path(self.origin.file),
                            u.snapshots
                                .get(&self.origin.file)
                                .and_then(|s| sema::checked_span(s, self.origin, node)),
                            "`secret` on text editors requires a compile-time constant `Bool`",
                        ));
                        return Err(INVALID);
                    }
                }
            }
            if scalar("visible") == Some(0) {
                flags |= ROM_NODE_HIDDEN;
            }
            let mut text_payload = Vec::new();
            if matches!(tag.as_str(), "text" | "rich_text") {
                flags |= ROM_NODE_TEXT;
                if matches!(scalar("truncate"), Some(1))
                    || scalar("truncate") == Some(blake3_64(b"ellipsis"))
                    || scalar("truncate") == Some(blake3_64(b"middle"))
                {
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
