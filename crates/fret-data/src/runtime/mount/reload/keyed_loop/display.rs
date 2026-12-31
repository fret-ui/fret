//! Cold admission for a single, uniform preorder of display primitives.
//! Prepare owns one immutable template and future ordinals. Only commit spawns.
use super::*;
use crate::runtime::mount::{
    build::{DisplayTemplate, LoopInputs},
    events::RowEvents,
};
use fret_loader::{
    OP_BRANCH_FALSE, OP_CONST_COLOR, OP_CONST_SCALAR, OP_LOAD_PSEUDO_STATE, OP_PHI_MERGE,
    OP_PURE_ARITH, OP_SELECT,
};

pub(super) struct DisplayRows {
    template: Vec<(Option<usize>, DisplayTemplate)>,
    inputs: LoopInputs,
    frames: Vec<usize>,
    nodes: Vec<usize>,
    identities: Vec<SiteIdentity>,
    events: RowEvents,
}

impl DisplayRows {
    pub(super) fn can_commit(&self, mount: &MountedBundle, scratch: &KeyedLoopScratch) -> bool {
        scratch.leaving.is_empty()
            && self.frames.len() == scratch.entering.len()
            && !self.template.is_empty()
            && self.frames.len().checked_mul(self.template.len()) == Some(self.nodes.len())
            && self.identities.len() == self.frames.len() + self.nodes.len()
            && self.events.can_attach(mount)
    }
}

#[cfg(all(test, feature = "source"))]
impl KeyedLoopPlan {
    pub(in crate::runtime::mount::reload) fn display_slots_mut(
        &mut self,
    ) -> (&mut Vec<SiteIdentity>, &mut [usize], &mut [usize]) {
        let Some(Insertion::Display(rows)) = self.insertion.as_deref_mut() else {
            panic!("expected display admission")
        };
        (&mut rows.identities, &mut rows.frames, &mut rows.nodes)
    }
}

impl rom::Owner {
    // Only the listed constructs can be replayed. The wire format also emits
    // a first-child metadata leaf for a value actual, event key or simple setter.
    pub(in crate::runtime::mount::reload) fn supports_display_body(
        &self,
        body: Range<usize>,
    ) -> bool {
        use fret_loader::RomRecordTag::{EventKey, Writable};
        let mut records = body.peekable();
        while let Some(i) = records.next() {
            let record = &self.records[i];
            let metadata = match record.tag {
                rom::ACTUAL => rom::BINDING,
                rom::ON => EventKey,
                rom::SET => Writable,
                rom::NODE
                    if record.flags & rom::NODE_COMPONENT == 0
                        && (record.flags & rom::NODE_TEXT != 0
                            || self.payload(record).is_empty()) =>
                {
                    continue;
                }
                rom::BODY
                | rom::NODE_BODY
                | rom::ACTUALS
                | rom::PROPERTY
                | rom::HANDLER
                | rom::IF_HANDLER
                | rom::ELSE_HANDLER
                | rom::MATCH_HANDLER
                | rom::HANDLER_ARM
                | rom::EMIT => continue,
                _ => return false,
            };
            if let Some(j) = records.next_if(|&j| j < record.end && self.records[j].tag == metadata)
            {
                let leaf = &self.records[j];
                if leaf.end != j + 1
                    || !self.payload(leaf).is_empty()
                    || metadata == rom::BINDING && leaf.flags != 1
                {
                    return false;
                }
            }
        }
        true
    }
}

impl MountedBundle {
    // A literal skin that only selects static background inks cannot introduce
    // a directive, a token dependency, a child, or a fallible admission step.
    fn display_skin(&self, dag: u32) -> bool {
        let Some(constant) = rom::literal(&self.bundle.program, dag) else {
            return false;
        };
        let crate::runtime::bundle::ConstantValue::Bits(id) = constant.value else {
            return false;
        };
        let Ok(id) = u32::try_from(id) else {
            return false;
        };
        let Some(skin) = self.bundle.rom.skins.get(&id) else {
            return false;
        };
        let owner = &self.bundle.rom.owners[&skin.owner];
        skin.parameters.is_empty()
            && owner.records.iter().all(|record| match record.tag {
                rom::SKIN | rom::SKIN_BODY => true,
                rom::WHEN => {
                    let conditions = owner.payload(record);
                    !conditions.is_empty()
                        && conditions.iter().all(|&dag| {
                            !self.bundle.pools.contrast_guards.contains(&dag)
                                && self.bundle.program.dag(dag).is_some_and(|d| {
                                    d.sources().len() == 0
                                        && d.ops.as_chunks::<8>().0.iter().all(|op| match op[0] {
                                            OP_LOAD_PSEUDO_STATE => {
                                                op[2..6] != [0; 4] && op[6..8] == [0, 0]
                                            }
                                            OP_CONST_SCALAR | OP_PURE_ARITH | OP_BRANCH_FALSE
                                            | OP_PHI_MERGE | OP_SELECT => true,
                                            _ => false,
                                        })
                                })
                        })
                }
                rom::PROPERTY => owner.refs(record).all(|b| {
                    b.key == PropKey::Builtin(BuiltinProp::Bg)
                        && self.bundle.program.dag(b.dag).is_some_and(|d| {
                            d.sources().len() == 0
                                && d.ops
                                    .as_chunks::<8>()
                                    .0
                                    .iter()
                                    .all(|op| op[0] == OP_CONST_COLOR)
                        })
                }),
                _ => false,
            })
    }

    fn display_template(
        &self,
        tree: &UiTree,
        scope: usize,
        row: &Row,
    ) -> Option<Vec<(Option<usize>, DisplayTemplate)>> {
        let frame = &self.bundle.instances[row.frames[0]];
        let anchor = &self.bundle.scopes[scope];
        let owner = &self.bundle.rom.owners[&frame.owner];
        let body = anchor.flat_body(owner)?;
        // Check the ROM too. An inactive branch can be absent from a live row.
        if row.nodes.is_empty()
            || row.roots.is_empty()
            || !frame.handles.is_empty()
            || !frame.values.is_empty()
            || !frame.contexts.is_empty()
            || !frame.actuals.is_empty()
            || !frame.provided.is_empty()
            || !frame.host_parameters.is_empty()
            || !RecycleMode::KeyedSwap.accepts_frame(frame)
            || frame.theme_parent != anchor.parent
            || !owner.supports_display_body(body.clone())
        {
            return None;
        }
        let offsets: FxHashMap<_, _> = row
            .nodes
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        let mut template = Vec::with_capacity(row.nodes.len());
        for (offset, &index) in row.nodes.iter().enumerate() {
            let node = &self.bundle.nodes[index];
            if !body.contains(&(node.record as usize))
                || node.instance != row.frames[0]
                || !node.plain_display()
                || !node.positional
                || node.row_structural_branch
                || !node.keyed_row
                || node.theme_parent != node.parent
                || tree.text_edit(node.node).is_some()
                || tree.key(node.node).is_some()
                || tree.parent(node.node)
                    != Some(
                        node.parent
                            .map_or(self.bundle.root, |p| self.bundle.nodes[p].node),
                    )
                || tree.children(node.node).iter().any(|&id| {
                    !self
                        .node_index(id)
                        .is_some_and(|i| offsets.contains_key(&i))
                })
                || node.props.iter().any(|p| {
                    p.instance != row.frames[0] || p.directive.is_some() || !p.guards.is_empty()
                })
                || site_identity(
                    &self.bundle.program,
                    frame.identity,
                    owner,
                    node.record as usize,
                )
                .ok()?
                    != node.identity
            {
                return None;
            }
            if node.direct == style::DirectPlan::CASCADE {
                let mut has_skin = false;
                for p in &node.props {
                    if p.binding.key == PropKey::Builtin(BuiltinProp::Skin) {
                        if !self.display_skin(p.binding.dag) {
                            return None;
                        }
                        has_skin = true;
                    }
                }
                if !has_skin
                    || style::DirectPlan::link_without_skin(&self.bundle.program, &node.props)
                        == style::DirectPlan::CASCADE
                {
                    return None;
                }
            }
            let parent = if node.parent == anchor.parent {
                None
            } else {
                let parent = node.parent?;
                Some(*offsets.get(&parent).filter(|&&p| p < offset)?)
            };
            template.push((
                parent,
                DisplayTemplate {
                    record: node.record,
                    tag: node.tag.clone(),
                    defaults: node.defaults.clone(),
                    input_role: node.input_role.clone(),
                    props: node.props.clone(),
                    direct: node.direct,
                },
            ));
        }
        Some(template)
    }

    pub(super) fn prepare_display_rows(
        &self,
        tree: &UiTree,
        scope: usize,
        live: &RetainedKeyedLoop,
        scratch: &KeyedLoopScratch,
    ) -> Result<Option<DisplayRows>, BundleError> {
        // Only append into free slots. A non-recyclable departure would have
        // to retire a live occupant before admission can be rolled back.
        if !scratch.leaving.is_empty()
            || !self.host.mods.is_empty()
            || live.rebuild_routes
            || !live.flat
            || live.rows.iter().any(|r| r.key.1 != 0)
        {
            return Ok(None);
        }
        let Some(identity) = self.keyed_template(live) else {
            return Ok(None);
        };
        let row = &live.rows[0];
        let Some(template) = self.display_template(tree, scope, row) else {
            return Ok(None);
        };
        let frame = &self.bundle.instances[row.frames[0]];
        let inputs = frame.loop_inputs.ok_or(rom::INVALID)?;
        if inputs.parent != live.outer
            || inputs.source != Some(live.dags[0])
            || [inputs.item, inputs.index] != live.slots
            || frame.owner != self.bundle.instances[live.outer].owner
        {
            return Ok(None);
        }
        let count = template.len().saturating_mul(scratch.entering.len());
        if !self.check_row_capacity(live, scratch, count, scratch.entering.len())? {
            return Ok(None);
        }
        // Each repetition is disjoint, under the same parent. Check the shape once.
        let edits: Vec<_> = template.iter().map(|(p, _)| (None, *p)).collect();
        tree.check_mount_reparenting(live.parent, &edits, |_| false)
            .map_err(tree_error)?;
        let frames = self.bundle.instances.upcoming(
            live.vacant_frames.iter().rev().copied(),
            scratch.entering.len(),
        );
        let nodes = self
            .bundle
            .nodes
            .upcoming(live.vacant_nodes.iter().rev().copied(), count);
        let owner = &self.bundle.rom.owners[&frame.owner];
        let mut identities = Vec::with_capacity(count + frames.len());
        for (&(ordinal, _), slots) in scratch
            .entering
            .iter()
            .zip(nodes.chunks_exact(template.len()))
        {
            let id = row_identity(identity, scratch.keys[ordinal]);
            identities.push(id);
            for (i, (parent, node)) in template.iter().enumerate() {
                if parent
                    .map(|p| slots[p])
                    .or(self.bundle.scopes[scope].parent)
                    .is_some_and(|p| p >= slots[i])
                {
                    return Ok(None);
                }
                identities.push(site_identity(
                    &self.bundle.program,
                    id,
                    owner,
                    node.record as usize,
                )?);
            }
        }
        let Some(events) =
            self.prepare_display_events(&row.nodes, row.frames[0], &nodes, &frames)?
        else {
            return Ok(None);
        };
        Ok(Some(DisplayRows {
            template,
            inputs,
            frames,
            nodes,
            identities,
            events,
        }))
    }

    pub(super) fn insert_display_rows(
        &mut self,
        display: DisplayRows,
        live: &mut RetainedKeyedLoop,
        tree: &mut UiTree,
        store: &mut DataStore,
        scratch: &KeyedLoopScratch,
        items: &[UiValue],
    ) -> Result<Vec<Row>, BundleError> {
        let DisplayRows {
            template,
            inputs,
            frames,
            nodes,
            identities,
            events,
        } = display;
        let mut rows = Vec::with_capacity(frames.len());
        let parent = self.node_index(live.parent);
        let mut identities = identities.into_iter();
        // Record the actual slots as they are claimed, including a partial row.
        // No lifecycle tables or routes are published until every slot matches.
        let result = (|| -> Result<(), BundleError> {
            for (i, &(ordinal, _)) in scratch.entering.iter().enumerate() {
                let outer = &self.bundle.instances[live.outer];
                let frame = frames[i];
                let mut instance = Instance {
                    owner: outer.owner,
                    state_scope: outer.state_scope,
                    lexical_parent: Some(live.outer),
                    caller: outer.caller,
                    theme_parent: parent,
                    identity: identities.next().ok_or(rom::INVALID)?,
                    loop_inputs: Some(LoopInputs {
                        frame,
                        row_key: scratch.row_keys[ordinal].map(|key| (live.dags[1], key)),
                        ..inputs
                    }),
                    ..Default::default()
                };
                if let Some(slot) = inputs.item {
                    instance.parameters.insert(slot, items[ordinal].clone());
                }
                if let Some(slot) = inputs.index {
                    instance
                        .parameters
                        .insert(slot, UiValue::I64(ordinal as i64));
                }
                let actual = self
                    .bundle
                    .instances
                    .insert(&mut live.vacant_frames, instance);
                rows.push(Row {
                    key: scratch.keys[ordinal],
                    frames: smallvec::smallvec![actual],
                    ..Default::default()
                });
                if actual != frame {
                    return Err(rom::INVALID.into());
                }
                let row = &mut rows[i];
                for (offset, seed) in &template {
                    let parent_index = offset.map(|p| row.nodes[p]).or(parent);
                    let parent_id =
                        parent_index.map_or(self.bundle.root, |p| self.bundle.nodes[p].node);
                    let mut seed = seed.clone();
                    for prop in &mut seed.props {
                        prop.instance = frame;
                    }
                    let identity = identities.next().ok_or(rom::INVALID)?;
                    let id = seed.defaults.admit_node(
                        tree,
                        None,
                        &seed.defaults.kind,
                        Some(parent_id),
                        None,
                    )?;
                    let node = seed.instantiate(id, identity, frame, parent_index);
                    let slot = self.bundle.nodes.insert(&mut live.vacant_nodes, node);
                    let expected = nodes[i * template.len() + row.nodes.len()];
                    if offset.is_none() {
                        row.roots.push(slot);
                    }
                    row.nodes.push(slot);
                    if slot != expected {
                        return Err(rom::INVALID.into());
                    }
                }
            }
            self.attach_keyed_nodes(tree, store, &nodes, events)
        })();
        if let Err(error) = result {
            for row in rows.iter().rev() {
                for &root in &row.roots {
                    let _ = tree.remove_subtree(self.bundle.nodes[root].node);
                }
                for &index in row.nodes.iter().rev() {
                    self.bundle.nodes.remove(&mut live.vacant_nodes, index);
                }
                self.bundle
                    .instances
                    .remove(&mut live.vacant_frames, row.frames[0]);
            }
            // Appended slots now belong to the free lists, so the old dense
            // preorder ranges cannot be used by scoped reconciliation.
            self.bundle.sparse_scopes |= !rows.is_empty();
            return Err(error);
        }
        Ok(rows)
    }
}
