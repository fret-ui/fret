//! A fresh loop has no survivors to reconcile. Keep its first row in the
//! candidate and admit the remaining frame identities before touching the live tree.
use super::*;
use crate::runtime::mount::reload::commit::{DeferredOrder, DeferredOrders};
use crate::runtime::mount::{build::StructureScope, controls::StructureChanges, ports::ValueStep};

#[derive(Clone)]
pub(in crate::runtime::mount::reload::keyed_loop) struct DeferredRows {
    template: Arc<Shape>,
    items: Arc<[UiValue]>,
    keys: Vec<Key>,
    row_keys: Vec<Option<crate::ValueKey>>,
    frame_ids: Vec<SiteIdentity>,
}

impl StructureScope {
    #[cfg(all(test, feature = "source"))]
    pub(in crate::runtime::mount::reload) fn deferred_identity_bytes(&self) -> usize {
        self.keyed
            .as_ref()
            .and_then(|k| k.deferred.as_ref())
            .map_or(0, |rows| {
                rows.frame_ids.capacity() * std::mem::size_of::<SiteIdentity>()
            })
    }

    pub(in crate::runtime::mount) fn deferred_counts(&self) -> (usize, usize) {
        let Some(rows) = self.keyed.as_ref().and_then(|k| k.deferred.as_ref()) else {
            return (0, 0);
        };
        let count = rows.items.len() - 1;
        (
            count * rows.template.nodes.len(),
            count * (1 + rows.template.calls.len()),
        )
    }
}

impl PriorState<'_> {
    fn has_keyed_loop(&self, identity: u64) -> bool {
        self.indices
            .keyed_loops
            .get_or_init(|| {
                #[cfg(test)]
                LOOP_INDEX_BUILDS.set(LOOP_INDEX_BUILDS.get() + 1);
                self.mount()
                    .bundle
                    .scopes
                    .iter()
                    .filter_map(|s| s.keyed.as_ref().map(|k| k.identity.reload))
                    .collect()
            })
            .contains(&identity)
    }
}

impl MountedBundle {
    pub(in crate::runtime::mount::reload) fn expanded_counts(&self) -> (usize, usize) {
        self.bundle
            .scopes
            .iter()
            .map(StructureScope::deferred_counts)
            .fold(
                (self.bundle.nodes.live_len(), self.bundle.instances.len()),
                |(nodes, frames), (n, f)| (nodes + n, frames + f),
            )
    }

    // Validate the sealed tail before any layer, focus, slot or tree mutation.
    // After this point all new parents are either the admitted prototype's
    // parent or an earlier node of the same row. No live slot is claimed.
    pub(in crate::runtime::mount::reload) fn check_deferred_rows(
        &self,
        plan: &ReloadPlan,
    ) -> Result<DeferredOrders, BundleError> {
        let mut orders = DeferredOrders::default();
        let mut nodes = self.bundle.nodes.len();
        let mut frames = self.bundle.instances.len();
        for (scope, anchor) in self.bundle.scopes.indexed() {
            let Some(live) = &anchor.keyed else { continue };
            let Some(rows) = &live.deferred else { continue };
            let (n, f) = anchor.deferred_counts();
            if rows.keys.len() != rows.items.len()
                || rows.row_keys.len() != rows.items.len()
                || rows.frame_ids.len() != f
                || !live.vacant_nodes.is_empty()
                || !live.vacant_frames.is_empty()
                || !rows.template.image.matches(&self.bundle.program)
                || live.rows[0]
                    .nodes
                    .iter()
                    .any(|&i| plan.previous[i].is_some() || plan.reopening.contains_key(&i))
            {
                return Err(rom::INVALID.into());
            }
            let order = orders.entry(anchor.parent).or_default();
            order.scopes.insert(scope);
            order.added += (rows.items.len() - 1) * live.rows[0].roots.len();
            nodes += n;
            frames += f;
        }
        if nodes != self.bundle.nodes.len() {
            self.check_mount_nodes(nodes)?;
            self.check_mount_frames(frames)?;
        }
        // Validate each sibling list once, even when many loops enter together.
        for (parent, order) in &orders {
            let marks = self.bundle.boundaries.get(parent).ok_or(rom::INVALID)?;
            let closed = marks
                .iter()
                .filter(|m| !m.open && order.scopes.contains(&m.scope));
            if closed.count() != order.scopes.len() {
                return Err(rom::INVALID.into());
            }
        }
        Ok(orders)
    }

    // Closing boundaries follow authored order, independent of slot allocation
    // and the order in which scoped edits appended their tail records.
    pub(in crate::runtime::mount::reload) fn merge_display_order(
        &mut self,
        parent: Option<usize>,
        order: &DeferredOrder,
        siblings: &mut Vec<NodeId>,
    ) -> Result<(), BundleError> {
        let marks = self
            .bundle
            .boundaries
            .get_mut(&parent)
            .ok_or(rom::INVALID)?;
        #[cfg(test)]
        DISPLAY_ORDER_MERGES.set(DISPLAY_ORDER_MERGES.get() + 1);
        let mut merged = Vec::with_capacity(siblings.len() + order.added);
        let mut cursor = 0;
        for mark in marks {
            let at = mark.offset;
            if mark.open {
                if let Some(keyed) = &mut self.bundle.scopes[mark.scope].keyed {
                    keyed.first = at + (merged.len() - cursor);
                }
            } else if order.scopes.contains(&mark.scope) {
                merged.extend_from_slice(siblings.get(cursor..at).ok_or(rom::INVALID)?);
                cursor = at;
                let live = self.bundle.scopes[mark.scope]
                    .keyed
                    .as_ref()
                    .ok_or(rom::INVALID)?;
                merged.extend(
                    live.rows[1..]
                        .iter()
                        .flat_map(|row| &row.roots)
                        .map(|&i| self.bundle.nodes[i].node),
                );
            }
            mark.offset += merged.len() - cursor;
        }
        merged.extend_from_slice(&siblings[cursor..]);
        debug_assert_eq!(merged.len(), siblings.len() + order.added);
        *siblings = merged;
        Ok(())
    }

    fn inert_display_node(&self, tree: &UiTree, index: usize) -> bool {
        let node = &self.bundle.nodes[index];
        // The shared shape proof already excludes controls, keys and editors.
        // Also exclude anything that could change availability or take focus
        // on a later row. A literal selectable: false has no interaction.
        node.initial.as_ref().is_some_and(|p| p.deferrable)
            && node.input_role.is_none()
            && tree.focus_mode(node.node) == fret_core::FocusMode::None
            && !node.features.has(
                Features::DISABLED
                    | Features::FOCUS_REQUEST
                    | Features::FOCUS_POLICY
                    | Features::PORTAL,
            )
            && !self.bundle.lifecycle.attachments.sites.contains_key(&index)
            && !self
                .bundle
                .lifecycle
                .structure
                .caller_styles
                .contains_key(&index)
            && node
                .props()
                .iter()
                .all(|prop| match prop.binding.key.builtin() {
                    Some(BuiltinProp::Selectable) => matches!(
                        rom::literal(&self.bundle.program, prop.binding.dag),
                        Some(crate::runtime::bundle::Constant {
                            ty: fret_loader::TY_BOOL_ID,
                            value: crate::runtime::bundle::ConstantValue::Bits(0),
                        })
                    ),
                    Some(
                        BuiltinProp::TabIndex
                        | BuiltinProp::Focusable
                        | BuiltinProp::FocusMode
                        | BuiltinProp::Value
                        | BuiltinProp::ItemKey
                        | BuiltinProp::Key,
                    ) => false,
                    _ => true,
                })
    }

    pub(in crate::runtime::mount) fn defer_display_rows(
        &self,
        anchor: &mut StructureScope,
        tree: &mut UiTree,
        store: &DataStore,
        prior: Option<&PriorState<'_>>,
        items: &Arc<[UiValue]>,
        check_capacity: impl FnOnce(usize, usize) -> Result<(), BundleError>,
    ) -> Result<bool, BundleError> {
        let Some(live) = anchor.keyed.as_deref() else {
            return Ok(false);
        };
        #[cfg(all(test, feature = "source"))]
        if prior.is_none() && style::FORCE_CASCADE.get() {
            return Ok(false);
        }
        let old = prior.map_or(self, PriorState::mount);
        let key = live.dags[1];
        if !anchor.local
            || !live.flat
            || live.node_keys
            // A dormant tail can omit descendants and their call frames.
            // Only full expansion knows the actual cost of that candidate.
            || !self.bundle.dormant_children.is_empty()
            || self.bundle.sandbox.is_some()
            || !old.host.mods.is_empty()
            || !old.scratch.row_exits.is_empty()
            || !old.bundle.virtual_windows.is_empty()
            || self.bundle.program.reads_containers()
            || self.keyed_template(live).is_none()
            || prior.is_some_and(|old| {
                !old.indices.is_disjoint_branch_switch() && old.has_keyed_loop(live.identity.reload)
            })
            || self.bundle.rom.reads_keyed_table(&self.bundle.program, key)
            || self
                .bundle
                .rom
                .contains_opcode(&self.bundle.program, key, OP_LOAD_PSEUDO_STATE)
            || !self.bundle.program.dag(key).is_some_and(|dag| {
                dag.sources()
                    .all(|s| s.opcode == OP_LOAD_PARAM && live.slots.contains(&Some(s.a)))
            })
        {
            return Ok(false);
        }
        let row = &live.rows[0];
        let count = items.len() - 1;
        if row.nodes.iter().any(|&i| !self.inert_display_node(tree, i)) {
            return Ok(false);
        }
        let Some(template) = self.row_shape(tree, anchor, row) else {
            return Ok(false);
        };
        if let Err(error) = check_capacity(
            template.nodes.len().saturating_mul(count),
            (1 + template.calls.len()).saturating_mul(count),
        ) {
            // A cold batch cannot predict which individual admission fails first.
            // Let the ordinary walk report the exact resource and attempted count.
            return if prior.is_none() {
                Ok(false)
            } else {
                Err(error)
            };
        }
        let mut scratch = KeyedLoopScratch::default();
        if !self.sample_row_keys(tree, store, live, anchor.parent, items, &mut scratch)
            || scratch.keys[0] != row.key
        {
            return Ok(false);
        }
        // A missing loop cache does not prove that all rows are new. Check
        // every owner, including the prototype and nested component calls.
        // An unprojected anonymous site cannot survive without its frame.
        let check_prior = prior.filter(|old| !old.indices.has_no_instances());
        if check_prior.is_some_and(|old| {
            row.frames.iter().any(|&i| {
                #[cfg(test)]
                super::super::prior::PRIOR_NODE_PROBES.with(|count| count.set(count.get() + 1));
                old.indices
                    .instances
                    .contains_key(&self.bundle.instances[i].identity.reload)
            })
        }) {
            return Ok(false);
        }
        let mut frame_ids = Vec::with_capacity(count * row.frames.len());
        for &key in &scratch.keys[1..] {
            let base = frame_ids.len();
            template.append_frames(self, row_identity(live.identity, key), &mut frame_ids)?;
            if check_prior.is_some_and(|old| {
                frame_ids[base..].iter().any(|id| {
                    #[cfg(test)]
                    super::super::prior::PRIOR_NODE_PROBES.with(|count| count.set(count.get() + 1));
                    old.indices.instances.contains_key(&id.reload)
                })
            }) {
                return Ok(false);
            }
        }
        anchor.keyed.as_mut().ok_or(rom::INVALID)?.deferred = Some(Box::new(DeferredRows {
            template,
            items: Arc::clone(items),
            keys: scratch.keys,
            row_keys: scratch.row_keys,
            frame_ids,
        }));
        Ok(true)
    }

    // The prototype has already been attached and obsolete branches retired.
    // Append dense slots so all existing candidate ordinals remain valid.
    pub(in crate::runtime::mount::reload) fn realize_display_rows(
        &mut self,
        scope: usize,
        tree: &mut UiTree,
        store: &mut DataStore,
        structure: &mut StructureChanges,
    ) -> Result<(), BundleError> {
        let anchor = &mut self.bundle.scopes[scope];
        let (nodes, frames) = anchor.deferred_counts();
        let parent = anchor.parent;
        let mut live = anchor.keyed.take().ok_or(rom::INVALID)?;
        let first_node = self.bundle.nodes.len();
        let first_frame = self.bundle.instances.len();
        self.insert_tail(&mut live, parent, tree, store)?;
        for i in first_node..first_node + nodes {
            let id = self.bundle.nodes[i].node;
            structure.record_parent(id, None, tree.parent(id));
        }
        // Full publication refreshes arguments through the port schedule if
        // the shell has native outputs. Pure callees consume only earlier inputs.
        if !self.bundle.port_schedule.is_empty() {
            for i in first_frame..first_frame + frames {
                for &arg in &self.bundle.instances[i].actuals {
                    self.bundle
                        .port_schedule
                        .patch_steps(&[ValueStep::argument(i, arg)], true);
                }
            }
        }
        let anchor = &mut self.bundle.scopes[scope];
        anchor.members.nodes.extend(first_node..first_node + nodes);
        anchor
            .members
            .frames
            .extend(first_frame..first_frame + frames);
        anchor.keyed = Some(live);
        Ok(())
    }

    pub(in crate::runtime::mount) fn insert_cold_rows(
        &mut self,
        anchor: &mut StructureScope,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let live = anchor.keyed.as_deref_mut().ok_or(rom::INVALID)?;
        self.insert_tail(live, anchor.parent, tree, store)
    }

    fn insert_tail(
        &mut self,
        live: &mut RetainedKeyedLoop,
        parent: Option<usize>,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let DeferredRows {
            template,
            items,
            keys,
            row_keys,
            frame_ids,
        } = *live.deferred.take().ok_or(rom::INVALID)?;
        let nodes = (items.len() - 1) * template.nodes.len();
        let frames = (items.len() - 1) * (1 + template.calls.len());
        let prototype = &live.rows[0];
        let last = self.bundle.nodes[*prototype.roots.last().ok_or(rom::INVALID)?].node;
        live.parent = tree.parent(last).ok_or(rom::INVALID)?;
        let first_node = self.bundle.nodes.len();
        let first_frame = self.bundle.instances.len();
        let mut scratch = KeyedLoopScratch {
            entering: (1..items.len()).map(|i| (i, 0)).collect(),
            keys,
            row_keys,
            ..Default::default()
        };
        let display = DisplayRows {
            template: Arc::clone(&template),
            nodes: (first_node..first_node + nodes).collect(),
            frame_ids,
            events: RowEvents::without_handlers((first_frame..first_frame + frames).collect()),
        };
        let rows = self.insert_display_rows(
            display,
            live,
            tree,
            DisplayTarget::Candidate(store, parent),
            &mut scratch,
            &items,
        )?;
        live.rows.extend(rows);
        live.shape = Some(template);
        Ok(())
    }
}
