//! Cold admission for a single, uniform preorder of display primitives.
//! Prepare owns one immutable template and future ordinals. Only commit spawns.
use super::*;
use crate::runtime::mount::{
    build::{DisplayTemplate, LoopInputs},
    events::RowEvents,
};

pub(super) struct DisplayRows {
    template: Vec<(Option<usize>, DisplayTemplate)>,
    inputs: LoopInputs,
    frames: Vec<usize>,
    nodes: Vec<usize>,
    identities: Vec<SiteIdentity>,
    events: RowEvents,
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
                rom::WHEN => owner.refs(record).all(|b| {
                    self.bundle.program.dag(b.dag).is_some_and(|d| {
                        d.sources()
                            .all(|s| s.opcode == fret_loader::OP_LOAD_PSEUDO_STATE)
                    })
                }),
                rom::PROPERTY => owner.refs(record).all(|b| {
                    b.key == PropKey::Builtin(BuiltinProp::Bg)
                        && self
                            .bundle
                            .program
                            .dag(b.dag)
                            .is_some_and(|d| d.sources().len() == 0)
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
        let frame = &self.bundle.instances[row.frame];
        let anchor = &self.bundle.scopes[scope];
        let owner = &self.bundle.rom.owners[&frame.owner];
        let body = anchor.flat_body(owner)?;
        // Check the ROM too. An inactive branch can be absent from a live row.
        if row.nodes.is_empty()
            || row.roots.is_empty()
            || !frame.handles.is_empty()
            || !RecycleMode::KeyedSwap.accepts_frame(frame)
            || frame.theme_parent != anchor.parent
            || owner.records[body.clone()].iter().any(|r| {
                matches!(
                    r.tag,
                    rom::IF
                        | rom::MATCH
                        | rom::FOR
                        | rom::SLOT
                        | rom::FILL
                        | rom::PART
                        | rom::EXPORT_PART
                        | rom::DIRECTIVE
                        | rom::DIRECTIVE_ATTACHMENT
                        | rom::COMMAND_CONTEXT
                        | rom::ROOT_SPREAD
                        | rom::PROVIDE
                        | rom::WHEN
                ) || r.tag == rom::NODE && r.flags & rom::NODE_COMPONENT != 0
            })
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
                || node.instance != row.frame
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
                || node.props.iter().any(|p| {
                    p.instance != row.frame || p.directive.is_some() || !p.guards.is_empty()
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
                let mut inline = Vec::new();
                for p in &node.props {
                    if p.binding.key == PropKey::Builtin(BuiltinProp::Skin) {
                        if !self.display_skin(p.binding.dag) {
                            return None;
                        }
                    } else {
                        inline.push(p.clone());
                    }
                }
                if inline.len() == node.props.len()
                    || style::DirectPlan::link(&self.bundle.program, &inline)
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
        if !self.host.mods.is_empty()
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
        let frame = &self.bundle.instances[row.frame];
        let inputs = frame.loop_inputs.ok_or(rom::INVALID)?;
        if inputs.parent != live.outer
            || inputs.source != Some(live.dags[0])
            || [inputs.item, inputs.index] != live.slots
            || frame.owner != self.bundle.instances[live.outer].owner
        {
            return Ok(None);
        }
        let count = template
            .len()
            .checked_mul(scratch.entering.len())
            .ok_or(rom::QUOTA)?;
        if !self.check_row_capacity(live, scratch, count)? {
            return Ok(None);
        }
        // Each repetition is disjoint, under the same parent. Check the shape once.
        let edits: Vec<_> = template.iter().map(|(p, _)| (None, *p)).collect();
        tree.check_mount_reparenting(live.parent, &edits, |_| false)
            .map_err(tree_error)?;
        let leaving = scratch.leaving.iter().rev().map(|&old| &live.rows[old]);
        let frames = self.bundle.instances.upcoming(
            leaving
                .clone()
                .map(|r| r.frame)
                .chain(live.vacant_frames.iter().rev().copied()),
            scratch.entering.len(),
        );
        let nodes = self.bundle.nodes.upcoming(
            leaving
                .flat_map(|r| r.nodes.iter().copied())
                .chain(live.vacant_nodes.iter().rev().copied()),
            count,
        );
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
        let events = self.prepare_display_events(&row.nodes, row.frame, &nodes, &frames)?;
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
            debug_assert_eq!(actual, frame);
            let mut row = Row {
                key: scratch.keys[ordinal],
                frame,
                ..Default::default()
            };
            for (offset, seed) in &template {
                let parent_index = offset.map(|p| row.nodes[p]).or(parent);
                let parent_id =
                    parent_index.map_or(self.bundle.root, |p| self.bundle.nodes[p].node);
                let mut seed = seed.clone();
                for prop in &mut seed.props {
                    prop.instance = frame;
                }
                let id = seed.defaults.admit_node(
                    tree,
                    None,
                    &seed.defaults.kind,
                    Some(parent_id),
                    None,
                )?;
                let node = seed.instantiate(
                    id,
                    identities.next().ok_or(rom::INVALID)?,
                    frame,
                    parent_index,
                );
                let slot = self.bundle.nodes.insert(&mut live.vacant_nodes, node);
                debug_assert_eq!(slot, nodes[i * template.len() + row.nodes.len()]);
                if offset.is_none() {
                    row.roots.push(slot);
                }
                row.nodes.push(slot);
            }
            rows.push(row);
        }
        self.attach_keyed_nodes(tree, store, &nodes, events)?;
        Ok(rows)
    }
}
