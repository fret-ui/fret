//! Cold admission for a single, uniform preorder of display primitives.
//! Prepare owns one immutable template and future ordinals. Only commit spawns.
use super::*;
mod deferred;
use crate::runtime::mount::{
    Binding, ParameterBinding,
    build::{AdmittedNode, DisplayTemplate, LoopInputs},
    dirty,
    events::RowEvents,
    identity::{IdentitySite, NodeIdentity},
};
pub(super) use deferred::DeferredRows;
use fret_loader::OP_LOAD_PSEUDO_STATE;

#[derive(Clone, Copy)]
enum Source {
    Row(usize),
    Ancestor(usize),
}

#[derive(Clone)]
pub(super) struct FrameTemplate {
    pub(super) caller: usize,
    pub(super) record: usize,
    owner: u16,
    parent: Option<usize>,
    actuals: Vec<(Source, u16, bool, Binding)>,
    provided: SmallVec<[u16; 4]>,
}

pub(super) struct Shape {
    image: crate::runtime::bundle::BundleImage,
    owner: u16,
    group: u64,
    pub(super) calls: Vec<FrameTemplate>,
    nodes: Vec<(Option<usize>, usize, DisplayTemplate)>,
    sites: Vec<(usize, IdentitySite)>,
}

impl Shape {
    fn owner(&self, frame: usize) -> u16 {
        if frame == 0 {
            self.owner
        } else {
            self.calls[frame - 1].owner
        }
    }

    fn link_sites(mut self, mount: &MountedBundle) -> Option<Arc<Self>> {
        self.sites.reserve_exact(self.calls.len());
        for call in &self.calls {
            let (frame, record) = (call.caller, call.record);
            let site = IdentitySite::link(mount, self.owner(frame), record)?;
            self.sites.push((frame, site));
        }
        Some(Arc::new(self))
    }

    fn append_frames(
        &self,
        mount: &MountedBundle,
        id: SiteIdentity,
        frame_ids: &mut Vec<SiteIdentity>,
    ) -> Result<(), BundleError> {
        let base = frame_ids.len();
        frame_ids.push(id);
        for &(frame, site) in &self.sites {
            frame_ids.push(site.identity(mount, frame_ids[base + frame])?);
        }
        Ok(())
    }

    fn for_image(self: &Arc<Self>, mount: &MountedBundle) -> Option<Arc<Self>> {
        if self.image.matches(&mount.bundle.program) {
            return Some(Arc::clone(self));
        }
        // Presentation publication keeps structural sites, but expressions
        // and constant pools can change while this loop has no readers.
        let mut nodes = self.nodes.clone();
        for (_, _, seed) in &mut nodes {
            seed.relink(mount)?;
        }
        let mut calls = self.calls.clone();
        for (i, call) in calls.iter_mut().enumerate() {
            for (source, _, _, b) in &mut call.actuals {
                *b = b.relinked(mount)?;
                if !mount.display_argument(b.dag)
                    || matches!(*source, Source::Row(offset) if offset == i + 1 && mount.bundle.program.dag(b.dag)?.sources().len() != 0)
                {
                    return None;
                }
            }
        }
        Self {
            image: mount.bundle.program.image_ref(),
            owner: self.owner,
            group: self.group,
            calls,
            nodes,
            sites: Vec::new(),
        }
        .link_sites(mount)
    }
}

pub(super) enum DisplayTarget<'a> {
    Keyed(&'a mut DataStore),
    Candidate(&'a DataStore, Option<usize>),
}

pub(super) struct DisplayRows {
    pub(super) template: Arc<Shape>,
    nodes: Vec<usize>,
    frame_ids: Vec<SiteIdentity>,
    events: RowEvents,
}

impl DisplayRows {
    pub(super) fn can_commit(&self, mount: &MountedBundle, scratch: &KeyedLoopScratch) -> bool {
        scratch.leaving.is_empty()
            && self.events.frames.len() == scratch.entering.len() * (1 + self.template.calls.len())
            && !self.template.nodes.is_empty()
            && scratch
                .entering
                .len()
                .checked_mul(self.template.nodes.len())
                == Some(self.nodes.len())
            && self.frame_ids.len() == self.events.frames.len()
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
        (
            &mut rows.frame_ids,
            &mut rows.events.frames,
            &mut rows.nodes,
        )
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
    pub(in crate::runtime::mount) fn display_component(&self, index: usize) -> bool {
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
            && frame
                .actuals
                .iter()
                .all(|a| self.display_argument(a.binding.dag))
    }

    fn display_argument(&self, dag: u32) -> bool {
        self.bundle.program.dag(dag).is_some_and(|d| {
            self.bundle
                .rom
                .split_lets(&self.bundle.program, dag)
                .is_empty()
                && d.sources()
                    .all(|s| matches!(s.opcode, OP_LOAD_PARAM | fret_loader::OP_LOAD_EXTERN))
                && !d.ops.as_chunks::<8>().0.iter().any(|op| {
                    matches!(
                        op[0],
                        OP_LOAD_PSEUDO_STATE
                            | fret_loader::OP_HAS_SLOT
                            | fret_loader::OP_IS_PROVIDED
                    )
                })
        })
    }

    pub(super) fn display_template(
        &self,
        tree: &UiTree,
        scope: usize,
        row: &Row,
    ) -> Option<Arc<Shape>> {
        self.row_shape(tree, &self.bundle.scopes[scope], row)
    }

    fn row_shape(
        &self,
        tree: &UiTree,
        anchor: &crate::runtime::mount::build::StructureScope,
        row: &Row,
    ) -> Option<Arc<Shape>> {
        let frame = &self.bundle.instances[row.frames[0]];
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
        {
            return None;
        }
        // Recheck mutable tree state even on a cache hit. Once every parent
        // matches, counting edges also rules out foreign children.
        let mut members = row.roots.len();
        for &index in &row.nodes {
            let node = &self.bundle.nodes[index];
            if !node.plain_display()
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
            {
                return None;
            }
            members += tree.children(node.node).len();
        }
        if members != row.nodes.len() {
            return None;
        }
        let group = frame.loop_inputs.as_ref()?.group;
        // A shape contains row-relative offsets only. After a presentation
        // edit, take the new shared plans from the surviving row.
        if let Some(shape) = anchor.keyed.as_ref()?.shape.as_ref()
            && shape.image.matches(&self.bundle.program)
            && shape.owner == frame.owner
            && shape.group == group
            && shape.calls.len() + 1 == row.frames.len()
            && shape.nodes.len() == row.nodes.len()
            && shape
                .nodes
                .iter()
                .zip(&row.nodes)
                .all(|((parent, source, seed), &index)| {
                    let node = &self.bundle.nodes[index];
                    node.record == seed.record
                        && node.instance == row.frames[*source]
                        && node.parent == parent.map(|i| row.nodes[i]).or(anchor.parent)
                        && node.structural_branch == seed.structural_branch
                        && tree.is_item_group(node.node) == seed.item_group
                })
        {
            return Some(Arc::clone(shape));
        }
        if !owner.supports_display_body(body.clone()) {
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
                let source = match frames.get(&actual.source).copied() {
                    Some(i)
                        if i < offset
                            || i == offset
                                && self.bundle.program.dag(actual.binding.dag)?.sources().len()
                                    == 0 =>
                    {
                        Source::Row(i)
                    }
                    None => Source::Ancestor(
                        std::iter::successors(frame.lexical_parent, |&i| {
                            self.bundle.instances[i].lexical_parent
                        })
                        .position(|i| i == actual.source)?,
                    ),
                    _ => return None,
                };
                actuals.push((source, actual.slot, actual.read_only, actual.binding));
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

            if source == 0 && !body.contains(&(node.record as usize))
                || node.props().iter().any(|p| {
                    node.prop_instance(p) != node.instance || !self.display_prop_admissible(p)
                })
                || !node.is_frame_site(&self.bundle)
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
                    // The ROM proof excludes branches inside the row. Preserve
                    // any branch inherited from the enclosing page on replay.
                    structural_branch: node.structural_branch,
                    item_group: tree.is_item_group(node.node),
                    record: node.record,
                    tag: node.tag.clone(),
                    defaults: node.defaults.clone(),
                    input_role: node.input_role.clone(),
                    props: node
                        .props
                        .iter()
                        .cloned()
                        .map(|mut p| {
                            p.instance = source;
                            p
                        })
                        .collect(),
                    direct: node.direct,
                    initial: node.initial.clone(),
                    features: dirty::Features::read(node.props()),
                },
            ));
        }
        Shape {
            image: self.bundle.program.image_ref(),
            owner: frame.owner,
            group,
            calls,
            nodes: template,
            sites: Vec::new(),
        }
        .link_sites(self)
    }

    fn live_display_shape(
        &self,
        tree: &UiTree,
        scope: usize,
        live: &RetainedKeyedLoop,
    ) -> Option<Arc<Shape>> {
        self.keyed_template(live)?;
        let row = live.rows.first()?;
        let frame = &self.bundle.instances[row.frames[0]];
        let inputs = frame.loop_inputs.as_ref()?;
        if inputs.parent != live.outer
            || frame.lexical_parent != Some(live.outer)
            || inputs.source != Some(live.dags[0])
            || [inputs.item, inputs.index] != live.slots
            || frame.owner != self.bundle.instances[live.outer].owner
            || live.rows.iter().any(|r| r.key.1 != 0)
        {
            return None;
        }
        self.display_template(tree, scope, row)
    }

    pub(super) fn retiring_display_shape(
        &self,
        tree: &UiTree,
        scope: usize,
        live: &RetainedKeyedLoop,
    ) -> Option<Arc<Shape>> {
        if !self.host.mods.is_empty()
            || live.rebuild_routes
            || self.has_row_events(&live.rows.first()?.nodes)
        {
            return None;
        }
        self.live_display_shape(tree, scope, live)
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
        {
            return Ok(None);
        }
        let template = if live.rows.is_empty() {
            live.shape
                .as_ref()
                .filter(|shape| shape.owner == self.bundle.instances[live.outer].owner)
                .and_then(|shape| shape.for_image(self))
        } else {
            self.live_display_shape(tree, scope, live)
        };
        let Some(template) = template else {
            return Ok(None);
        };
        let count = template.nodes.len().saturating_mul(scratch.entering.len());
        let frame_count = (1 + template.calls.len()).saturating_mul(scratch.entering.len());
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
        let mut frame_ids = Vec::with_capacity(frames.len());
        for (&(ordinal, _), slots) in scratch
            .entering
            .iter()
            .zip(nodes.chunks_exact(template.nodes.len()))
        {
            let id = row_identity(live.identity, scratch.keys[ordinal]);
            for (i, (parent, _, _)) in template.nodes.iter().enumerate() {
                if parent
                    .map(|p| slots[p])
                    .or(self.bundle.scopes[scope].parent)
                    .is_some_and(|p| p >= slots[i])
                {
                    return Ok(None);
                }
            }
            template.append_frames(self, id, &mut frame_ids)?;
        }
        let events = if let Some(row) = live.rows.first() {
            let Some(events) =
                self.prepare_display_events(&row.nodes, &row.frames, &nodes, frames)?
            else {
                return Ok(None);
            };
            events
        } else {
            RowEvents::without_handlers(frames)
        };
        Ok(Some(DisplayRows {
            template,
            nodes,
            frame_ids,
            events,
        }))
    }

    pub(super) fn insert_display_rows(
        &mut self,
        display: DisplayRows,
        live: &mut RetainedKeyedLoop,
        tree: &mut UiTree,
        target: DisplayTarget<'_>,
        scratch: &mut KeyedLoopScratch,
        items: &[UiValue],
    ) -> Result<Vec<Row>, BundleError> {
        let DisplayRows {
            template,
            nodes,
            frame_ids,
            events,
        } = display;
        let prior_nodes = self.bundle.nodes.len();
        let prior_frames = self.bundle.instances.len();
        let mut rows = if live.rows.is_empty() {
            std::mem::take(&mut scratch.rows)
        } else {
            Vec::new()
        };
        rows.reserve_exact(scratch.entering.len());
        let parent = match &target {
            DisplayTarget::Keyed(_) => self.node_index(live.parent),
            DisplayTarget::Candidate(_, parent) => *parent,
        };
        let roots = template
            .nodes
            .iter()
            .filter(|(p, _, _)| p.is_none())
            .count();
        if matches!(target, DisplayTarget::Keyed(_)) {
            scratch
                .after
                .reserve(scratch.before.len() + roots * scratch.entering.len());
        }
        let [item, index] = live.slots;
        let mut frame_ids = frame_ids.into_iter();
        // Record the actual slots as they are claimed, including a partial row.
        // No lifecycle tables or routes are published until every slot matches.
        let result = (|| -> Result<(), BundleError> {
            let store = match &target {
                DisplayTarget::Keyed(store) => &**store,
                DisplayTarget::Candidate(store, _) => *store,
            };
            let needs_prepare = template
                .nodes
                .iter()
                .any(|(_, _, seed)| seed.initial.as_ref().is_some_and(|p| !p.is_prepared()));
            let total = scratch.entering.len();
            let split = if needs_prepare && total > 1 { 1 } else { total };
            let chunks = if split < total {
                [0..split, split..total]
            } else {
                [0..total, total..total]
            };
            for chunk in chunks {
                if chunk.is_empty() {
                    continue;
                }
                let root_parent_id = parent.map_or(live.parent, |p| self.bundle.nodes[p].node);
                let mut batch = self.spawn_display_batch(
                    tree,
                    root_parent_id,
                    chunk.len(),
                    template.nodes.iter().map(|(offset, _, seed)| {
                        (
                            *offset,
                            seed.defaults.as_ref(),
                            seed.initial.as_deref(),
                            seed.item_group,
                        )
                    }),
                )?;
                for i in chunk.clone() {
                    let (ordinal, _) = scratch.entering[i];
                    let outer = &self.bundle.instances[live.outer];
                    let width = template.calls.len() + 1;
                    let frame_slots = &events.frames[i * width..(i + 1) * width];
                    let node_slots =
                        &nodes[i * template.nodes.len()..(i + 1) * template.nodes.len()];
                    let frame = frame_slots[0];
                    let mut instance = Instance {
                        owner: outer.owner,
                        state_scope: outer.state_scope,
                        lexical_parent: Some(live.outer),
                        caller: outer.caller,
                        theme_parent: parent,
                        identity: frame_ids.next().ok_or(rom::INVALID)?,
                        loop_inputs: Some(LoopInputs {
                            frame,
                            row_key: scratch.row_keys[ordinal]
                                .clone()
                                .map(|key| (live.dags[1], key)),
                            group: template.group,
                            duplicate_group: false,
                            parent: live.outer,
                            source: Some(live.dags[0]),
                            item,
                            index,
                        }),
                        ..Default::default()
                    };
                    if let Some(slot) = item {
                        instance.parameters.insert(slot, items[ordinal].clone());
                    }
                    if let Some(slot) = index {
                        instance
                            .parameters
                            .insert(slot, UiValue::I64(ordinal as i64));
                    }
                    let actual = self
                        .bundle
                        .instances
                        .insert(&mut live.vacant_frames, instance);
                    let mut claimed = SmallVec::with_capacity(width);
                    claimed.push(actual);
                    rows.push(Row {
                        key: scratch.keys[ordinal],
                        frames: claimed,
                        nodes: SmallVec::with_capacity(node_slots.len()),
                        roots: SmallVec::with_capacity(roots),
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
                            .map(|&(source, slot, read_only, binding)| {
                                let source = match source {
                                    Source::Row(i) => frame_slots[i],
                                    Source::Ancestor(depth) => {
                                        std::iter::successors(Some(live.outer), |&i| {
                                            self.bundle.instances[i].lexical_parent
                                        })
                                        .nth(depth)
                                        .ok_or(rom::INVALID)?
                                    }
                                };
                                Ok(ParameterBinding {
                                    read_only,
                                    source,
                                    theme_parent,
                                    slot,
                                    binding,
                                })
                            })
                            .collect::<Result<_, BundleError>>()?;
                        let instance = Instance {
                            owner: call.owner,
                            state_scope: frame,
                            identity: frame_ids.next().ok_or(rom::INVALID)?,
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
                        let mut seed = seed.clone();
                        for prop in &mut seed.props {
                            prop.instance = frame;
                        }
                        let (id, mask) = batch.claim()?;
                        let admitted = AdmittedNode::from_batch(id, mask);
                        let display = seed.initial.is_some();
                        #[cfg(all(test, feature = "source"))]
                        let display = display && !style::FORCE_CASCADE.get();
                        let identity = if display {
                            NodeIdentity::Display
                        } else {
                            let instance = &self.bundle.instances[frame];
                            let owner = &self.bundle.rom.owners[&instance.owner];
                            site_identity(
                                &self.bundle.program,
                                instance.identity,
                                owner,
                                seed.record as usize,
                            )?
                            .into()
                        };
                        let node = seed.instantiate(admitted, identity, frame, parent_index);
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
                batch.finish()?;
                if chunk.start == 0 && needs_prepare {
                    for &slot in &rows[0].nodes {
                        if let Some(plan) = &self.bundle.nodes[slot].initial {
                            plan.prepare(self, slot, tree, store);
                        }
                    }
                }
            }
            match target {
                DisplayTarget::Keyed(store) => self.attach_keyed_nodes(tree, store, &nodes, events),
                // The enclosing publication links the complete image or scope once.
                DisplayTarget::Candidate(..) => Ok(()),
            }
        })();
        if let Err(error) = result {
            for row in rows.iter().rev() {
                for &root in &row.roots {
                    let _ = tree.remove_subtree(self.bundle.nodes[root].node);
                }
                for &index in row.nodes.iter().rev() {
                    self.bundle
                        .nodes
                        .undo_insert(&mut live.vacant_nodes, index, prior_nodes);
                }
                for &slot in row.frames.iter().rev() {
                    self.bundle
                        .instances
                        .undo_insert(&mut live.vacant_frames, slot, prior_frames);
                }
            }
            return Err(error);
        }
        Ok(rows)
    }
}
