//! Cold admission for a single, uniform preorder of display primitives.
//! Prepare owns one immutable template and future ordinals. Only commit spawns.
use super::*;
use crate::runtime::mount::{
    Binding, ParameterBinding, Property,
    build::{DisplayTemplate, LoopInputs},
    dirty,
    events::RowEvents,
    typography,
};
use fret_loader::{
    OP_BRANCH_FALSE, OP_CONST_COLOR, OP_CONST_SCALAR, OP_LOAD_PSEUDO_STATE, OP_PHI_MERGE,
    OP_PURE_ARITH, OP_SELECT,
};

pub(super) struct FrameTemplate {
    pub(super) caller: usize,
    pub(super) record: usize,
    owner: u16,
    parent: Option<usize>,
    actuals: Vec<(ParameterBinding, Option<usize>)>,
    provided: SmallVec<[u16; 4]>,
}

pub(super) struct Shape {
    pub(super) calls: Vec<FrameTemplate>,
    nodes: Vec<(Option<usize>, usize, DisplayTemplate)>,
}

pub(super) struct DisplayRows {
    template: Shape,
    inputs: LoopInputs,
    frames: Vec<usize>,
    nodes: Vec<usize>,
    identities: Vec<SiteIdentity>,
    events: RowEvents,
}

impl DisplayRows {
    pub(super) fn can_commit(&self, mount: &MountedBundle, scratch: &KeyedLoopScratch) -> bool {
        scratch.leaving.is_empty()
            && self.frames.len() == scratch.entering.len() * (1 + self.template.calls.len())
            && !self.template.nodes.is_empty()
            && scratch
                .entering
                .len()
                .checked_mul(self.template.nodes.len())
                == Some(self.nodes.len())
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
                    if record.flags & rom::NODE_COMPONENT != 0
                        && self.payload(record).len() == 1 =>
                {
                    continue;
                }
                rom::COMPONENT | rom::COMPONENT_BODY | rom::COMPONENT_PARAMS => continue,
                rom::PARAM if record.flags & 3 == 0 => continue,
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
    // Check every callee owner, including records that emitted no live node.
    pub(super) fn display_component(&self, index: usize) -> bool {
        let frame = &self.bundle.instances[index];
        let owner = &self.bundle.rom.owners[&frame.owner];
        frame.state_scope == index
            && frame.lexical_parent.is_none()
            && frame.loop_inputs.is_none()
            && frame.values.is_empty()
            && frame.contexts.is_empty()
            && frame.handles.is_empty()
            && frame.host_parameters.is_empty()
            && owner.outputs.is_empty()
            && RecycleMode::KeyedSwap.accepts_frame(frame)
            && frame.actuals.iter().all(|a| {
                self.bundle.program.dag(a.binding.dag).is_some_and(|d| {
                    self.bundle
                        .rom
                        .split_lets(&self.bundle.program, a.binding.dag)
                        .is_empty()
                        && d.sources().all(|s| {
                            matches!(s.opcode, OP_LOAD_PARAM | fret_loader::OP_LOAD_EXTERN)
                        })
                        && !d.ops.as_chunks::<8>().0.iter().any(|op| {
                            matches!(
                                op[0],
                                OP_LOAD_PSEUDO_STATE
                                    | fret_loader::OP_HAS_SLOT
                                    | fret_loader::OP_IS_PROVIDED
                            )
                        })
                })
            })
    }

    // The metrics pool also stores literal font sizes and weights. Only
    // token-backed metrics require a theme link outside the display template.
    fn display_pool(&self, binding: Binding) -> bool {
        match binding.pool {
            0 | 3 => true,
            5 => typography::metric_tokens(&self.bundle.program, binding)
                .next()
                .is_none(),
            _ => false,
        }
    }

    // Preserve the cascade for skins. Only static layout and paint values and
    // local pseudo guards may bypass candidate resource and topology checks.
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
                                                let mask = u32::from_le_bytes([
                                                    op[2], op[3], op[4], op[5],
                                                ]);
                                                mask != 0
                                                    && op[6..8] == [0, 0]
                                                    && fret_loader::PseudoStateMask::from_raw(mask)
                                                        .is_ok()
                                                    && (self.bundle.program.wide_pseudo()
                                                        || mask & (1 << 6) == 0)
                                            }
                                            OP_CONST_SCALAR | OP_PURE_ARITH | OP_BRANCH_FALSE
                                            | OP_PHI_MERGE | OP_SELECT => true,
                                            _ => false,
                                        })
                                })
                        })
                }
                rom::PROPERTY => owner.refs(record).all(|b| {
                    b.key.builtin().is_some_and(|key| {
                        key.is_presentation_only()
                            && key.mod_caps() != 0
                            && !matches!(
                                key,
                                BuiltinProp::BgImage | BuiltinProp::Icon | BuiltinProp::HudScale
                            )
                    }) && self.display_pool(b)
                        && self
                            .bundle
                            .rom
                            .attachments
                            .radius(b.owner_id, b.binding_index)
                            .is_none_or(|radius| {
                                matches!(radius, fret_loader::RomCornerRadiusSpec::Explicit(_))
                            })
                        && self.bundle.pools.binding_units(b) == 0
                        && self
                            .bundle
                            .rom
                            .split_lets(&self.bundle.program, b.dag)
                            .is_empty()
                        && self.bundle.program.dag(b.dag).is_some_and(|d| {
                            d.sources().len() == 0
                                && d.ops.as_chunks::<8>().0.iter().zip(d.reg_types).all(
                                    |(op, &ty)| {
                                        dirty::unit_mask(
                                            &self.bundle.program,
                                            d.const_base,
                                            op,
                                            ty,
                                            matches!(
                                                b.key.builtin(),
                                                Some(BuiltinProp::W | BuiltinProp::H)
                                            ),
                                        ) == 0
                                            && matches!(
                                                op[0],
                                                OP_CONST_COLOR
                                                    | OP_CONST_SCALAR
                                                    | fret_loader::OP_CONSTRUCT_SIZE
                                                    | fret_loader::OP_MAKE_COMPOSITE
                                                    | OP_PURE_ARITH
                                                    | fret_loader::OP_PURE_CLAMP
                                                    | fret_loader::OP_PURE_COLOR_OP
                                            )
                                    },
                                )
                        })
                }),
                _ => false,
            })
    }

    // Fresh nodes run the full cascade. Admission only needs to exclude
    // properties that require extra staging, resources or external links.
    fn display_prop_admissible(&self, prop: &Property) -> bool {
        use BuiltinProp::*;
        let b = prop.binding;
        if prop.directive.is_some() || !prop.guards.is_empty() || !self.display_pool(b) {
            return false;
        }
        match b.key.builtin() {
            Some(Skin) => return self.display_skin(b.dag),
            Some(
                Text | Content | W | H | Size | Bg | Color | Opacity | Radius | AlignX | AlignY
                | Wrap | MaxLines | Pad | PadX | PadY | Gap | Hit | A11y | Selectable | FontSize
                | FontWeight | Border | BorderBottom | BoxShadow,
            ) => {}
            _ => return false,
        }
        // Plain unit constants (including dp, rem and viewport units) are
        // subscribed by link_nodes. Pooled expressions and tokens stay staged.
        self.bundle
            .rom
            .split_lets(&self.bundle.program, b.dag)
            .is_empty()
            && self.bundle.program.dag(b.dag).is_some_and(|d| {
                d.ops.as_chunks::<8>().0.iter().all(|op| {
                    matches!(
                        op[0],
                        OP_CONST_SCALAR
                            | OP_CONST_COLOR
                            | OP_PURE_ARITH
                            | OP_BRANCH_FALSE
                            | OP_PHI_MERGE
                            | OP_SELECT
                            | OP_LOAD_PARAM
                            | fret_loader::OP_LOAD_EXTERN
                            | fret_loader::OP_LOAD_STATE
                            | fret_loader::OP_LOAD_CONTEXT
                            | fret_loader::OP_CONSTRUCT_SIZE
                            | fret_loader::OP_FIELD_OR_TUPLE_GET
                            | fret_loader::OP_EQ_NE_CMP
                            | fret_loader::OP_FORMAT
                            | fret_loader::OP_PURE_COLOR_OP
                            | fret_loader::OP_PURE_CLAMP
                            | fret_loader::OP_MAKE_COMPOSITE
                    )
                })
            })
    }

    pub(super) fn display_template(&self, tree: &UiTree, scope: usize, row: &Row) -> Option<Shape> {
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
        let frames: FxHashMap<_, _> = row
            .frames
            .iter()
            .enumerate()
            .map(|(i, &slot)| (slot, i))
            .collect();
        let mut calls = Vec::with_capacity(row.frames.len() - 1);
        for (offset, &slot) in row.frames.iter().enumerate().skip(1) {
            let callee = &self.bundle.instances[slot];
            let (source, record) = callee.caller?;
            let caller = *frames.get(&source).filter(|&&i| i < offset)?;
            let source = &self.bundle.instances[source];
            let caller_owner = &self.bundle.rom.owners[&source.owner];
            let owner = &self.bundle.rom.owners[&callee.owner];
            if !self.display_component(slot)
                || !owner.supports_display_body(0..owner.records.len())
                || caller == 0 && !body.contains(&record)
                || caller_owner.payload(&caller_owner.records[record]) != [u32::from(callee.owner)]
                || site_identity(&self.bundle.program, source.identity, caller_owner, record)
                    .ok()?
                    != callee.identity
            {
                return None;
            }
            let parent = if callee.theme_parent == anchor.parent {
                None
            } else {
                Some(*offsets.get(&callee.theme_parent?)?)
            };
            let mut actuals = Vec::with_capacity(callee.actuals.len());
            for &actual in &callee.actuals {
                if actual.theme_parent != callee.theme_parent {
                    return None;
                }
                // A call reads an earlier row frame or a surviving lexical
                // ancestor. Constant defaults are evaluated in the callee.
                let local = frames.get(&actual.source).copied();
                match local {
                    Some(i) if i < offset => {}
                    Some(i)
                        if i == offset
                            && self.bundle.program.dag(actual.binding.dag)?.sources().len()
                                == 0 => {}
                    None if std::iter::successors(frame.lexical_parent, |&i| {
                        self.bundle.instances[i].lexical_parent
                    })
                    .any(|i| i == actual.source) => {}
                    _ => return None,
                }
                actuals.push((actual, local));
            }
            calls.push(FrameTemplate {
                caller,
                record,
                parent,
                actuals,
                owner: callee.owner,
                provided: callee.provided.clone(),
            });
        }
        let mut template = Vec::with_capacity(row.nodes.len());
        for (offset, &index) in row.nodes.iter().enumerate() {
            let node = &self.bundle.nodes[index];
            let source = *frames.get(&node.instance)?;
            let frame = &self.bundle.instances[node.instance];
            let owner = &self.bundle.rom.owners[&frame.owner];
            if source == 0 && !body.contains(&(node.record as usize))
                || !node.plain_display()
                || !node.positional
                || node.structural_branch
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
                || node
                    .props
                    .iter()
                    .any(|p| p.instance != node.instance || !self.display_prop_admissible(p))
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
            let parent = if node.parent == anchor.parent {
                None
            } else {
                let parent = node.parent?;
                Some(*offsets.get(&parent).filter(|&&p| p < offset)?)
            };
            template.push((
                parent,
                source,
                DisplayTemplate {
                    item_group: tree.is_item_group(node.node),
                    record: node.record,
                    tag: node.tag.clone(),
                    defaults: node.defaults.clone(),
                    input_role: node.input_role.clone(),
                    props: node.props.clone(),
                    direct: node.direct,
                },
            ));
        }
        Some(Shape {
            calls,
            nodes: template,
        })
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
        let count = template.nodes.len().saturating_mul(scratch.entering.len());
        let frame_count = row.frames.len().saturating_mul(scratch.entering.len());
        if !self.check_row_capacity(live, scratch, count, frame_count)? {
            return Ok(None);
        }
        // Each repetition is disjoint, under the same parent. Check the shape once.
        let edits: Vec<_> = template.nodes.iter().map(|(p, _, _)| (None, *p)).collect();
        tree.check_mount_reparenting(live.parent, &edits, |_| false)
            .map_err(tree_error)?;
        let frames = self
            .bundle
            .instances
            .upcoming(live.vacant_frames.iter().rev().copied(), frame_count);
        let nodes = self
            .bundle
            .nodes
            .upcoming(live.vacant_nodes.iter().rev().copied(), count);
        let mut identities = Vec::with_capacity(count + frames.len());
        for (&(ordinal, _), slots) in scratch
            .entering
            .iter()
            .zip(nodes.chunks_exact(template.nodes.len()))
        {
            let id = row_identity(identity, scratch.keys[ordinal]);
            let base = identities.len();
            identities.push(id);
            for call in &template.calls {
                let owner =
                    &self.bundle.rom.owners[&self.bundle.instances[row.frames[call.caller]].owner];
                identities.push(site_identity(
                    &self.bundle.program,
                    identities[base + call.caller],
                    owner,
                    call.record,
                )?);
            }
            for (i, (parent, source, node)) in template.nodes.iter().enumerate() {
                let owner =
                    &self.bundle.rom.owners[&self.bundle.instances[row.frames[*source]].owner];
                if parent
                    .map(|p| slots[p])
                    .or(self.bundle.scopes[scope].parent)
                    .is_some_and(|p| p >= slots[i])
                {
                    return Ok(None);
                }
                identities.push(site_identity(
                    &self.bundle.program,
                    identities[base + *source],
                    owner,
                    node.record as usize,
                )?);
            }
        }
        let Some(events) = self.prepare_display_events(&row.nodes, &row.frames, &nodes, &frames)?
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
        let mut rows = Vec::with_capacity(scratch.entering.len());
        let parent = self.node_index(live.parent);
        let mut identities = identities.into_iter();
        // Record the actual slots as they are claimed, including a partial row.
        // No lifecycle tables or routes are published until every slot matches.
        let result = (|| -> Result<(), BundleError> {
            for (i, &(ordinal, _)) in scratch.entering.iter().enumerate() {
                let outer = &self.bundle.instances[live.outer];
                let width = template.calls.len() + 1;
                let frame_slots = &frames[i * width..(i + 1) * width];
                let node_slots = &nodes[i * template.nodes.len()..(i + 1) * template.nodes.len()];
                let frame = frame_slots[0];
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
                for call in &template.calls {
                    let frame = frame_slots[row.frames.len()];
                    let theme_parent = call.parent.map(|p| node_slots[p]).or(parent);
                    let actuals = call
                        .actuals
                        .iter()
                        .map(|&(actual, local)| ParameterBinding {
                            source: local.map_or(actual.source, |i| frame_slots[i]),
                            theme_parent,
                            ..actual
                        })
                        .collect();
                    let instance = Instance {
                        owner: call.owner,
                        state_scope: frame,
                        identity: identities.next().ok_or(rom::INVALID)?,
                        caller: Some((frame_slots[call.caller], call.record)),
                        theme_parent,
                        actuals,
                        provided: call.provided.clone(),
                        ..Default::default()
                    };
                    let slot = self
                        .bundle
                        .instances
                        .insert(&mut live.vacant_frames, instance);
                    row.frames.push(slot);
                    if slot != frame {
                        return Err(rom::INVALID.into());
                    }
                }
                for (offset, source, seed) in &template.nodes {
                    let frame = frame_slots[*source];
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
                    tree.set_item_group(id, seed.item_group);
                    let node = seed.instantiate(id, identity, frame, parent_index);
                    let slot = self.bundle.nodes.insert(&mut live.vacant_nodes, node);
                    let expected = node_slots[row.nodes.len()];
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
                for &slot in row.frames.iter().rev() {
                    self.bundle.instances.remove(&mut live.vacant_frames, slot);
                }
            }
            return Err(error);
        }
        Ok(rows)
    }
}
