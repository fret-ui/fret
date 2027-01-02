use super::*;
use crate::controls::subtree;

impl BaseRuntime {
    /// Applies an initial or incremental mount delta to the affected controllers.
    pub fn reconcile(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        delta: &MountDelta,
    ) {
        let spawned_sorted = delta.spawned.len() > 64 && delta.spawned.is_sorted();
        let removed_sorted = delta.removed.len() > 64 && delta.removed.is_sorted();
        if self.reconcile_source_ordered(
            tree,
            store,
            mount,
            delta,
            (spawned_sorted, removed_sorted),
        ) {
            self.settle_ime_announcements_for_mount(tree, mount.root_instance());
        }
    }

    pub(super) fn reconcile_source(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        delta: &MountDelta,
    ) -> bool {
        self.reconcile_source_ordered(tree, store, mount, delta, (true, true))
    }

    fn reconcile_source_ordered(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        delta: &MountDelta,
        sorted: (bool, bool),
    ) -> bool {
        if !self.owns(tree, store) || mount.tree_id() != tree.id() {
            return false;
        }
        self.reconcile_controls_ordered(tree, store, mount, delta, sorted);
        true
    }

    pub(super) fn controller_view(
        &self,
        tree: &UiTree,
        root: NodeId,
    ) -> Option<fret_core::layout::ViewportMetrics> {
        self.frame_view
            .filter(|(surface, _)| *surface == root || presenting_root(tree, root) == *surface)
            .map(|(_, view)| view)
            .or_else(|| tree.layout_view(root))
    }

    pub(super) fn reconcile_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &fret_data::runtime::MountedBundle,
        delta: &MountDelta,
    ) {
        self.reconcile_controls_ordered(tree, store, mount, delta, (true, true));
    }

    fn reconcile_controls_ordered(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &fret_data::runtime::MountedBundle,
        delta: &MountDelta,
        (spawned_sorted, removed_sorted): (bool, bool),
    ) {
        // Keep the full public delta for host callbacks. All controller passes
        // share one sparse projection, including seat and tab reconciliation.
        let mut spawned = std::mem::take(&mut self.scratch.spawned_controls);
        mount.collect_spawned_control_candidates(&delta.spawned, spawned_sorted, &mut spawned);
        #[cfg(test)]
        {
            self.scratch.reconciled_spawns += delta.spawned.len();
        }
        self.reconcile_mount_delta(tree, store, mount, delta, &spawned, removed_sorted);
        // These also settle state belonging to other mounts on this tree.
        self.sync_changed_tab_panels(tree, delta, &spawned);
        spawned.clear();
        self.scratch.spawned_controls = spawned;
        self.sync_layer_accessibility_preferences(tree, Some(store));
        self.resume_delegated_menu_closes(tree, store);
        self.resume_popup_contexts(tree, store);
        self.sync_open_menus(tree, Some(mount.root_instance()));
        self.reconcile_radial_routing(tree);
    }

    pub(super) fn active_mount_controls(&self, instance: InstanceId) -> Option<&MountedControls> {
        if self.controls.is_empty() {
            return None;
        }
        self.mount_controls
            .get(&instance)
            .filter(|m| !m.ids.is_empty())
    }

    fn reconcile_mount_delta(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        delta: &MountDelta,
        spawned: &[NodeId],
        removed_sorted: bool,
    ) {
        let instance = mount.root_instance();
        let mut removed_scratch = std::mem::take(&mut self.scratch.removed_scratch);
        if mount.root() != NodeId::default() {
            mount.for_each_removed_portal_candidate(&delta.removed, removed_sorted, |node| {
                self.floating.set_placement(instance, node, None);
            });
            if mount.may_have_portal_placements() {
                for &node in spawned
                    .iter()
                    .chain(&delta.parts_changed)
                    .chain(&delta.props_changed)
                {
                    self.floating.set_placement(
                        instance,
                        node,
                        mount.controlled_portal_placement(node),
                    );
                }
            }
        } else {
            self.floating.clear_placement(instance);
        }
        let mut candidates: SmallVec<[_; 8]> = spawned
            .iter()
            .chain(&delta.parts_changed)
            .copied()
            .filter(|&node| mount.is_live_node(node))
            .collect();
        let first_descendant = candidates.len();
        let mut affected = std::mem::take(&mut self.scratch.affected_controls);
        let surface = mount.presenting_surface();
        let view = self.controller_view(tree, surface);
        if let Some(mounted) = self.mount_controls.get_mut(&instance)
            && mounted.view != view
        {
            mounted.view = view;
            affected.extend(mounted.relative_lengths.iter().copied());
        }
        let mut parts_dirty = FxHashSet::default();
        let mut removed = SmallVec::<[PartBinding; 8]>::new();
        let mut added = SmallVec::<[PartBinding; 8]>::new();
        self.sync_seat_scopes(tree, store, mount, delta, spawned);
        if let Some(mounted) = self.mount_controls.get(&instance)
            && !mounted.ids.is_empty()
        {
            let sparse_removed = removed_sorted
                && delta.removed.len() > 64
                && delta.removed.len() > mounted.ids.len().saturating_mul(8);
            removed_scratch.clear();
            if sparse_removed {
                removed_scratch.extend(
                    mounted
                        .ids
                        .iter()
                        .map(|&id| self.controls[id].root)
                        .filter(|root| delta.removed.binary_search(root).is_ok()),
                );
                removed_scratch.sort_unstable();
            }
            let removed_slice: &[NodeId] = if sparse_removed {
                &removed_scratch
            } else {
                &delta.removed
            };
            for &node in removed_slice.iter().chain(&delta.parts_changed) {
                if let Some(id) = self.mount_control(instance, node) {
                    let current = mounted_spec(mount, node);
                    if current.is_none_or(|spec| spec.kind != self.controls[id].spec.kind)
                        || tree.kind(node).is_none()
                    {
                        self.retire(tree, store, id, &mut removed);
                        candidates.extend(live_children(mount, tree, node));
                    }
                }
            }
        }
        if mount.root() == NodeId::default() {
            self.retire_mounted_controls(tree, store, instance, &mut removed);
        }
        if !delta.removed.is_empty() || mount.root() == NodeId::default() {
            self.retire_missing_surfaces(tree);
        }
        let mut module_changed = false;
        if let Some(controls) = self.mount_controls.get_mut(&instance)
            && !mount.matches_controller_revision(&controls.revision)
        {
            module_changed = true;
            controls.revision = mount.controller_revision();
            // Reload can rebind a contract while leaving its evaluated properties equal.
            affected.extend(controls.ids.iter().copied());
        }
        for &node in &delta.parts_changed {
            if self.control(node).is_none() && mounted_spec(mount, node).is_some() {
                candidates.extend(live_children(mount, tree, node));
            }
        }
        let mut index = first_descendant;
        while let Some(&node) = candidates.get(index) {
            candidates.extend(live_children(mount, tree, node));
            index += 1;
        }
        candidates.sort_unstable();
        candidates.dedup();
        for &node in &candidates {
            if let Some(spec) = mounted_spec(mount, node).filter(|_| tree.kind(node).is_some()) {
                let previous = self.mount_control(instance, node);
                let id = self.ensure_control(node, spec, instance);
                let self_part = mount
                    .live_self_part(node)
                    .and_then(|name| spec.parts.iter().find(|part| part.name == name))
                    .map(|part| part.id());
                let role_changed = self.controls[id].self_part != self_part;
                if previous == Some(id) && role_changed {
                    if !delta.sessions_reset.contains(&node) {
                        self.reset_control(tree, store, id);
                        tree.reset_interactive_state(node);
                    }
                    if let Some(projector) = &self.projector {
                        projector.clear(tree, node);
                    }
                    tree.set_strict_pointer_tap(node, false);
                }
                self.controls[id].self_part = self_part;
                if role_changed && matches!(self.controls[id].behavior, Behavior::Menus(_)) {
                    // A self-wired menu root has no descendant binding to initialize its key.
                    if let Some(part) = self_part {
                        self.sync_part_key(
                            tree,
                            store,
                            mount,
                            node,
                            PartOwner { control: id, part },
                        );
                    } else {
                        self.controls[id].keys.remove(&node);
                        self.sync_menu_node_key(tree, store, mount, id, node);
                    }
                }
                let mounted =
                    self.mount_controls
                        .entry(instance)
                        .or_insert_with(|| MountedControls {
                            view,
                            relative_lengths: FxHashSet::default(),
                            revision: mount.controller_revision(),
                            ids: FxHashSet::default(),
                            fields: 0,
                            content_owners: 0,
                            menus: 0,
                            recheck_controls: 0,
                            attached: FxHashSet::default(),
                            delta: MountDelta::default(),
                        });
                if mounted.ids.insert(id) {
                    if let Some(count) = mounted.descendant_watchers(&self.controls[id]) {
                        *count += 1;
                    }
                    if MountedControls::is_ancestor_recheck_control(&self.controls[id]) {
                        mounted.recheck_controls += 1;
                    }
                }
                self.scratch.value_output.reserve(self.controls.len());
                self.scratch.value_output_seen.reserve(self.controls.len());
                affected.push(id);
            }
        }
        let candidate_count = mount.control_candidate_count();
        let owner_and_candidate_count = self.owners.len() + candidate_count;
        let sparse_removed_parts = removed_sorted
            && delta.removed.len() > 64
            && delta.removed.len() > owner_and_candidate_count.saturating_mul(8);
        removed_scratch.clear();
        if owner_and_candidate_count != 0 && sparse_removed_parts {
            removed_scratch.extend(self.owners.iter().filter_map(|(&node, owner)| {
                (self.control_owned_by(owner.control, instance)
                    && delta.removed.binary_search(&node).is_ok())
                .then_some(node)
            }));
            mount.collect_spawned_control_candidates(&delta.removed, true, &mut removed_scratch);
            removed_scratch.sort_unstable();
            removed_scratch.dedup();
        }
        let removed_parts_slice: &[NodeId] =
            if owner_and_candidate_count == 0 || sparse_removed_parts {
                &removed_scratch
            } else {
                &delta.removed
            };
        for node in removed_parts_slice.iter().copied().chain(candidates) {
            let previous = self.owners.get(&node).copied();
            if previous.is_some_and(|owner| !self.control_owned_by(owner.control, instance)) {
                continue;
            }
            if previous.is_none() && !mount.is_control_candidate(node) {
                continue;
            }
            let part = mount.live_part(node);
            self.delta.part_nodes_visited += 1;
            if part.is_none() && previous.is_none() {
                continue;
            }
            let next = part.and_then(|name| {
                let control = self.mount_control(instance, boundary(tree, mount, node)?)?;
                let part = self.controls[control]
                    .spec
                    .parts
                    .iter()
                    .find(|part| part.name == name)?
                    .id();
                Some(PartOwner { control, part })
            });
            if previous == next {
                continue;
            }
            if let Some(owner) = previous {
                let exiting = !mount.is_live_node(node) && tree.is_exiting_snapshot(node);
                self.detach_part(tree, node, owner, exiting);
                parts_dirty.insert(owner.control);
                removed.push(PartBinding { node, owner });
            }
            if let Some(owner) = next {
                let binding = PartBinding { node, owner };
                self.owners.insert(node, owner);
                self.controls[owner.control].parts.push(binding);
                self.sync_part_key(tree, store, mount, node, owner);
                parts_dirty.insert(owner.control);
                added.push(binding);
            }
        }
        for binding in &removed {
            if matches!(binding.owner.part, registry::PANEL | registry::CONTENT) {
                mount.set_subtree_bindings(store, binding.node, SubtreeBindings::FollowVisibility);
            }
        }
        self.publish_parts(removed, added);
        if let Some(tracked) = self.index.authored_read_only.by_mount.get(&instance)
            && !tracked.is_empty()
        {
            if removed_sorted
                && delta.removed.len() > 64
                && delta.removed.len() > tracked.len().saturating_mul(8)
            {
                removed_scratch.clear();
                removed_scratch.extend(
                    tracked
                        .iter()
                        .copied()
                        .filter(|node| delta.removed.binary_search(node).is_ok()),
                );
                for &node in &removed_scratch {
                    self.index.authored_read_only.set(instance, node, false);
                }
            } else {
                for node in &delta.removed {
                    self.index.authored_read_only.set(instance, *node, false);
                }
            }
        }
        removed_scratch.clear();
        self.scratch.removed_scratch = removed_scratch;
        for &node in spawned.iter().chain(&delta.props_changed) {
            // A one-way search query has no write destination. Omitted queries use
            // the component's own writable slot and remain editable.
            let read_only = mount.is_authored_read_only(store, node)
                || tree
                    .text_edit(node)
                    .and_then(|edit| edit.config())
                    .is_some_and(|config| config.ime_purpose == fret_core::ImePurpose::Search)
                    && mount.has_authored_prop(store, node, "value")
                    && mount.write_binding(node, "value").is_none();
            let changed = self.index.authored_read_only.set(instance, node, read_only);
            if changed {
                tree.set_pseudo_state(node, PseudoState::READ_ONLY, read_only);
            }
        }
        // Structural deltas can introduce the first control or retire the last one.
        // Native editors, portals and seat scopes above remain live in both cases.
        let Some(mounted) = self.active_mount_controls(instance) else {
            affected.clear();
            self.scratch.affected_controls = affected;
            return;
        };
        let fields = mounted.fields != 0;
        let content = mounted.content_owners != 0;
        let menus = mounted.menus != 0;
        let has_recheck_controls = mounted.recheck_controls != 0;
        for &node in &delta.reordered {
            if let Some(id) = self
                .mount_control(instance, node)
                .or_else(|| self.mount_control(instance, boundary(tree, mount, node)?))
            {
                parts_dirty.insert(id);
            }
        }
        if fields {
            for &node in delta.dirty_parents.iter().chain(spawned) {
                affected.extend(
                    self.enclosing_fields(tree, node)
                        .filter(|&id| self.control_owned_by(id, instance)),
                );
            }
        }
        if menus {
            for &node in spawned {
                if let Some(menu_id) = self
                    .mount_control(instance, node)
                    .filter(|&id| matches!(self.controls[id].behavior, Behavior::Menus(_)))
                {
                    let _ = self.sync_menu_node_key(tree, store, mount, menu_id, node);
                }
                if let Some(menu_id) = self
                    .enclosing_menu_trigger(tree, node)
                    .filter(|&id| self.control_owned_by(id, instance))
                {
                    let _ = self.sync_menu_node_key(tree, store, mount, menu_id, node);
                }
            }
        }
        for &node in &delta.props_changed {
            #[cfg(test)]
            {
                self.scratch.control_nodes_visited += 1;
            }
            if let Some(id) = self.mount_control(instance, node) {
                affected.push(id);
                if matches!(self.controls[id].behavior, Behavior::Menus(_))
                    && self.sync_menu_node_key(tree, store, mount, id, node)
                {
                    self.bump_menu_trigger_binding(tree, id, node);
                }
            }
            if fields {
                // An editor or wrapper inside an input part can change the Field's chosen target.
                affected.extend(
                    self.enclosing_fields(tree, node)
                        .filter(|&id| self.control_owned_by(id, instance)),
                );
            }
            if content {
                affected.extend(
                    std::iter::successors(Some(node), |&node| tree.parent(node))
                        .filter_map(|ancestor| {
                            self.part_owner(ancestor)
                                .filter(|owner| {
                                    self.control_owned_by(owner.control, instance)
                                        && (owner.part == registry::CONTENT
                                            || (owner.part == registry::TRIGGER
                                                && matches!(
                                                    self.controls[owner.control].behavior,
                                                    Behavior::Collection(_)
                                                )))
                                })
                                .map(|owner| owner.control)
                                .or_else(|| {
                                    self.mount_control(instance, ancestor).filter(|&id| {
                                        matches!(
                                            self.controls[id].behavior,
                                            Behavior::Collection(_)
                                        )
                                    })
                                })
                        })
                        .filter(|&id| self.ancestry_prop_change_affects_content(tree, store, id)),
                );
            }
            if let Some(owner) = self
                .part_owner(node)
                .filter(|owner| self.control_owned_by(owner.control, instance))
            {
                affected.push(owner.control);
                if owner.part == PartId("menu_radio_group")
                    && matches!(self.controls[owner.control].behavior, Behavior::Menus(_))
                {
                    self.collect_menu_radio_group_members(tree, instance, node, &mut affected);
                }
                if self.sync_part_key(tree, store, mount, node, owner) {
                    let cancel_wrapper = (owner.part == registry::TRIGGER
                        && matches!(
                            self.controls[owner.control].behavior,
                            Behavior::Disclosure(_)
                        ))
                        || (owner.part == registry::ITEM
                            && matches!(
                                &self.controls[owner.control].behavior,
                                Behavior::Choices(choices) if choices.is_toggle_group()
                            ));
                    if cancel_wrapper {
                        self.cancel_delegated_gestures_for_wrapper(tree, owner.control, node);
                    } else if matches!(self.controls[owner.control].behavior, Behavior::Menus(_))
                        && (owner.part == registry::TRIGGER
                            || owner.part == PartId("menu_sub_trigger"))
                    {
                        self.bump_menu_trigger_binding(tree, owner.control, node);
                    }
                    parts_dirty.insert(owner.control);
                }
            }
            if menus
                && let Some(menu_id) = self
                    .enclosing_menu_trigger(tree, node)
                    .filter(|&id| self.control_owned_by(id, instance))
                && !spawned.contains(&node)
                && self.sync_menu_wrapped_key(tree, store, mount, menu_id, node)
            {
                self.bump_menu_trigger_binding(tree, menu_id, node);
                affected.push(menu_id);
            }
        }
        for &node in &delta.sessions_reset {
            #[cfg(test)]
            {
                self.scratch.control_nodes_visited += 1;
            }
            let part = self
                .part_owner(node)
                .filter(|owner| self.control_owned_by(owner.control, instance));
            if let Some(owner) = part
                && (owner.part == collection::OPTION
                    || matches!(
                        self.controls[owner.control].behavior,
                        Behavior::SlotTransfer(_) | Behavior::Sortable(_)
                    ))
            {
                affected.push(owner.control);
            }
            let owner = part
                .filter(|owner| owner.part == INPUT)
                .map(|owner| owner.control);
            for id in [self.mount_control(instance, node), owner]
                .into_iter()
                .flatten()
            {
                if self.controls[id].root == node {
                    self.reset_control(tree, store, id);
                } else {
                    self.cancel(tree, id, true);
                    self.clear_collection_ime_deferral(id, Some(node));
                }
                affected.push(id);
            }
        }
        affected.extend(self.active.readbacks.iter().copied().filter(|&id| {
            self.control_owned_by(id, instance) && self.controls[id].port.writes_locally(store)
        }));
        affected.extend(self.index.ranges.iter().copied().filter(|&id| {
            self.control_owned_by(id, instance)
                && matches!(
                    &self.controls[id].behavior,
                    Behavior::Range(range) if range.split_layout_stale(tree)
                )
        }));
        affected.extend(self.timed.ids().filter(|&id| {
            self.control_owned_by(id, instance)
                && matches!(
                    &self.controls[id].behavior,
                    Behavior::Disclosure(disclosure) if disclosure.is_moving()
                )
        }));
        affected.extend(self.index.transient_toggles.iter().copied().filter(|&id| {
            self.control_owned_by(id, instance)
                && is_toggle_disabled(tree, &self.controls[id])
                && local_toggle_port_is_true(store, &self.controls[id].port)
        }));
        if (!delta.props_changed.is_empty()
            || !spawned.is_empty()
            || !delta.removed.is_empty()
            || !delta.parts_changed.is_empty()
            || !delta.sessions_reset.is_empty()
            || !parts_dirty.is_empty())
            && self.mount_controls.get(&instance).is_some_and(|mounted| {
                !mount.decorator_attachments().is_empty() || !mounted.attached.is_empty()
            })
        {
            let edges = mount
                .decorator_attachments()
                .iter()
                .filter_map(|edge| {
                    let id = self.mount_control(instance, edge.decorator())?;
                    let node = self
                        .mount_control(instance, edge.primary())
                        .and_then(|primary| self.state(primary))
                        .map(|primary| {
                            primary
                                .part(crate::registry::TRIGGER)
                                .unwrap_or(primary.root)
                        })
                        .unwrap_or(edge.primary());
                    tree.kind(node).is_some().then_some((id, (node, edge)))
                })
                .collect::<FxHashMap<_, _>>();
            self.decorator_attachments.retain(|edge| {
                self.roots
                    .get(&edge.decorator())
                    .is_some_and(|&id| self.controls[id].mount_instance != Some(instance))
            });
            self.decorator_attachments
                .extend(edges.values().map(|(_, edge)| (*edge).clone()));
            self.decorator_attachments
                .sort_unstable_by_key(|edge| edge.decorator());
            if let Some(mounted) = self.mount_controls.get_mut(&instance) {
                let mut changed: SmallVec<[ControlId; 8]> = mounted.attached.drain().collect();
                mounted.attached.extend(edges.keys().copied());
                changed.extend(mounted.attached.iter().copied());
                changed.sort_unstable();
                changed.dedup();
                for id in changed {
                    let control = &mut self.controls[id];
                    let next = edges.get(&id);
                    let old = control.decorator_anchor;
                    let anchor = next.map(|(node, _)| *node);
                    let route = next.and_then(|(_, edge)| edge.route());
                    if old == anchor && control.decorator_route.as_ref() == route {
                        continue;
                    }
                    if let Some(node) = old
                        && let Some(decorators) = self.decorators.get_mut(&node)
                    {
                        decorators.retain(|decorator| *decorator != id);
                        if decorators.is_empty() {
                            self.decorators.remove(&node);
                        }
                    }
                    if let Some(node) = anchor {
                        self.decorators.entry(node).or_default().push(id);
                    }
                    control.decorator_anchor = anchor;
                    control.decorator_route = route.cloned();
                    affected.push(id);
                    if let Some(old) = old
                        && let Some(owner) = self.owners.get(&old)
                    {
                        affected.push(owner.control);
                    } else if let Some(old) = old {
                        tree.set_control_semantics(old, None);
                    }
                }
            }
        }
        affected.extend(parts_dirty.iter().copied());
        if menus {
            for &node in delta
                .dirty_parents
                .iter()
                .chain(spawned)
                .chain(&delta.reordered)
                .chain(&delta.parts_changed)
                .chain(&delta.props_changed)
                .chain(&delta.sessions_reset)
            {
                if let Some(id) = self.enclosing_menu_trigger(tree, node)
                    && self.control_owned_by(id, instance)
                {
                    affected.push(id);
                }
            }
            for &node in delta
                .dirty_parents
                .iter()
                .chain(spawned)
                .chain(&delta.reordered)
            {
                let owner = self
                    .control(node)
                    .filter(|&id| {
                        matches!(
                            self.controls[id].spec.kind,
                            crate::ControlKind::Menu
                                | crate::ControlKind::ContextMenu
                                | crate::ControlKind::MenuBar
                        )
                    })
                    .or_else(|| self.enclosing_menu(tree, node));
                if let Some(id) = owner
                    && self.control_owned_by(id, instance)
                {
                    affected.push(id);
                }
            }
        }
        affected.sort_unstable();
        affected.dedup();
        // A toolbar reads the effective focus modes projected by its children.
        let mut toolbars = SmallVec::<[_; 2]>::new();
        for id in affected.drain(..) {
            let Some(control) = self.controls.get_mut(id) else {
                continue;
            };
            let root = control.root;
            let cue_target = match control.spec.kind {
                crate::ControlKind::Button
                | crate::ControlKind::HoldButton
                | crate::ControlKind::Toggle => Some((
                    control.part(registry::TRIGGER).unwrap_or(root),
                    fret_core::CueTrigger::Click,
                )),
                crate::ControlKind::Form => control
                    .part(registry::TRIGGER)
                    .map(|trigger| (trigger, fret_core::CueTrigger::Click)),
                crate::ControlKind::RadialMenu => Some((root, fret_core::CueTrigger::ValueChange)),
                _ => None,
            };
            if let Some((target, trigger)) = cue_target {
                let next = tree
                    .occupant_id(target)
                    .zip(mount.authored_cue(store, root));
                if let Some((old, old_trigger)) = self.index.authored_cues.remove(&id)
                    && next.as_ref().is_none_or(|(target, _)| *target != old)
                    && tree.kind(old.node()).is_some()
                {
                    tree.set_cue(old.node(), old_trigger, None);
                }
                if let Some((target, cue)) = next {
                    tree.set_cue(target.node(), trigger, Some(cue));
                    self.index.authored_cues.insert(id, (target, trigger));
                }
            }
            control.has_value_output = control
                .spec
                .value_port()
                .is_some_and(|port| mount.has_controller_output(root, port.name()));
            if let Behavior::Carousel(carousel) = &mut control.behavior {
                carousel.set_meta_output_mask(
                    mount.has_controller_output(root, carousel::PAGE_COUNT),
                    mount.has_controller_output(root, carousel::CAN_PREV),
                    mount.has_controller_output(root, carousel::CAN_NEXT),
                );
            }
            if let Behavior::Collection(collection) = &mut control.behavior
                && collection.palette()
            {
                collection.set_palette_output_mask(
                    mount.has_controller_output(root, "open"),
                    mount.has_controller_output(root, "query"),
                );
            }
            if let Behavior::Layers(layers) = &mut control.behavior
                && layers.hover_kind()
            {
                layers.set_hover_output_mask(
                    mount.has_controller_output(root, layers::LOCKED),
                    mount.has_controller_output(root, layers::LOCK_PROGRESS),
                    mount.has_controller_output(root, layers::STACK_DEPTH),
                );
            }
            if let Behavior::Typewriter(tw) = &mut control.behavior {
                tw.set_output_mask(
                    mount.has_controller_output(root, typewriter::REVEALED_CHARS),
                    mount.has_controller_output(root, typewriter::PROGRESS),
                    mount.has_controller_output(root, typewriter::REVEALING),
                );
            }
            if let Behavior::SlotTransfer(st) = &mut control.behavior {
                st.set_dragging_output(mount.has_controller_output(root, slot_transfer::DRAGGING));
            }
            if parts_dirty.contains(&id) {
                control
                    .parts
                    .sort_by_cached_key(|binding| authored_order(tree, root, binding.node));
            }
            control.actions.clear();
            for port in control
                .spec
                .ports
                .iter()
                .filter(|port| port.kind() == crate::PortKind::Action)
            {
                let event = EventKind::named(port.name());
                control.actions.extend(
                    std::iter::once(root)
                        .chain(control.parts.iter().map(|part| part.node))
                        .filter_map(|node| {
                            Some(((port.name(), node), mount.event_route(tree, node, &event)?))
                        }),
                );
            }
            let metadata = control.spec.metadata;
            let coercions = metadata.coercions.iter().chain(metadata.scalar_coercions);
            let relative = std::cell::Cell::new(false);
            control.behavior.configure(
                |prop| {
                    let active = |name| {
                        use fret_core::layout::{CalcLengths, Length};
                        let value = mount.active_prop(store, root, name);
                        if matches!(
                            value,
                            Some(UiValue::Length(
                                Length::Rem(_)
                                    | Length::Vw(_)
                                    | Length::Vh(_)
                                    | Length::Vmin(_)
                                    | Length::Vmax(_)
                            ))
                        ) || value.as_ref().is_some_and(CalcLengths::is_expression)
                        {
                            relative.set(true);
                        }
                        value
                    };
                    if let Some(coercion) = coercions.clone().find(|entry| entry.runtime() == prop)
                        && let Some(value) = active(coercion.property())
                    {
                        use fret_core::layout::Length;
                        use fret_data::schema::PropertyCoercion;

                        let value = match (coercion.conversion(), value) {
                            (PropertyCoercion::LengthPxToF64, UiValue::Length(Length::Px(px))) => {
                                UiValue::F64(f64::from(px))
                            }
                            (_, value) => value,
                        };
                        return value;
                    }
                    active(prop).unwrap_or_default()
                },
                self.timed.now(tree),
                view,
            );
            if let Some(mounted) = self.mount_controls.get_mut(&instance) {
                if relative.get() {
                    mounted.relative_lengths.insert(id);
                } else {
                    mounted.relative_lengths.remove(&id);
                }
            }
            Behavior::reconcile_parts(
                self,
                tree,
                store,
                mount,
                id,
                parts_dirty.contains(&id),
                module_changed,
            );
            let session_reset = delta.sessions_reset.contains(&root);
            self.sync_port(tree, store, mount, id, session_reset, !module_changed);
            if self.reset_disabled_transient_toggle(tree, store, id) {
                self.sync_port(tree, store, mount, id, false, !module_changed);
            }
            self.settle_collection_reveals(tree, store, id);
            self.sync_menu_radio(tree, store, id, false);
            self.queue_value_output(id);
            if self.controls[id].spec.kind == crate::ControlKind::Toolbar {
                toolbars.push(id);
                continue;
            }
            self.project(tree, id);
            if let Behavior::Layers(layers) = &self.controls[id].behavior {
                layers.sync_modal_exit_bindings(tree, &self.controls[id].parts, mount, store);
                self.settle_unavailable_hover(tree, store, id);
            }
        }
        if (!delta.dirty_parents.is_empty()
            || !spawned.is_empty()
            || !delta.removed.is_empty()
            || !delta.parts_changed.is_empty()
            || !delta.props_changed.is_empty()
            || !delta.sessions_reset.is_empty())
            && has_recheck_controls
        {
            let mut layer_rechecks = SmallVec::<[ControlId; 4]>::new();
            let mut wrapped_rechecks = SmallVec::<[ControlId; 4]>::new();
            let mut group_rechecks = SmallVec::<[ControlId; 4]>::new();
            let mut visit_ancestors = |start: Option<NodeId>| {
                for ancestor in std::iter::successors(start, |&current| tree.parent(current)) {
                    let Some(owner) = self.part_owner(ancestor) else {
                        continue;
                    };
                    if !self.control_owned_by(owner.control, instance) {
                        continue;
                    }
                    let queue = match &self.controls[owner.control].behavior {
                        Behavior::Layers(_)
                            if matches!(owner.part, registry::CONTENT | registry::TRIGGER) =>
                        {
                            &mut layer_rechecks
                        }
                        Behavior::Disclosure(disclosure)
                            if owner.part == registry::TRIGGER
                                && (subtree::is_display_contents(tree, ancestor)
                                    || disclosure.wrapped_trigger_for(ancestor).is_some()) =>
                        {
                            &mut wrapped_rechecks
                        }
                        Behavior::Choices(choices)
                            if owner.part == registry::ITEM
                                && choices.is_toggle_group()
                                && (subtree::is_display_contents(tree, ancestor)
                                    || choices.wrapped_item_for(ancestor).is_some()) =>
                        {
                            &mut wrapped_rechecks
                        }
                        Behavior::Sortable(sortable)
                            if owner.part == sortable::SORTABLE_HANDLE
                                && (subtree::is_display_contents(tree, ancestor)
                                    || sortable.wrapped_handle_for(ancestor).is_some()) =>
                        {
                            &mut wrapped_rechecks
                        }
                        Behavior::Collection(collection)
                            if collection.is_palette() && owner.part == registry::CONTENT =>
                        {
                            &mut group_rechecks
                        }
                        Behavior::Collection(collection)
                            if collection.is_palette()
                                && matches!(owner.part, registry::TRIGGER | PartId("close"))
                                && (owner.part != registry::TRIGGER
                                    || subtree::is_display_contents(tree, ancestor)
                                    || collection.wrapped_trigger().is_some()) =>
                        {
                            &mut wrapped_rechecks
                        }
                        Behavior::Toggle(_)
                        | Behavior::Tabs(_)
                        | Behavior::DragNumber(_)
                        | Behavior::Choices(_)
                        | Behavior::Form(_)
                        | Behavior::Rating(_)
                        | Behavior::Range(_)
                        | Behavior::Collection(_)
                        | Behavior::Disclosure(_)
                        | Behavior::Menus(_)
                        | Behavior::Layers(_)
                        | Behavior::Feedback(_)
                        | Behavior::TreeView(_)
                        | Behavior::Carousel(_)
                        | Behavior::Typewriter(_)
                        | Behavior::SlotTransfer(_)
                        | Behavior::Sortable(_)
                        | Behavior::InputCapture(_) => continue,
                    };
                    if !queue.contains(&owner.control) {
                        queue.push(owner.control);
                    }
                }
            };
            for &node in delta
                .dirty_parents
                .iter()
                .chain(spawned)
                .chain(&delta.parts_changed)
                .chain(&delta.props_changed)
                .chain(&delta.sessions_reset)
            {
                visit_ancestors(Some(node));
            }
            for &node in &delta.removed {
                // Parts owned by this mount were already detached above; skip
                // detached leaves without probing `self.owners`.
                let start = if mount.is_live_node(node) {
                    Some(node)
                } else {
                    tree.parent(node)
                };
                if start.is_some() {
                    visit_ancestors(start);
                }
            }
            for id in layer_rechecks {
                self.recheck_enclosing_layer(tree, store, mount, id);
            }
            // Wrapper display changes only affect the visible paths. Avoid rebuilding
            // the editor's accessibility relations for each descendant update.
            for id in group_rechecks {
                if !wrapped_rechecks.contains(&id)
                    && let Some(projector) = &self.projector
                {
                    let control = &mut self.controls[id];
                    if let Behavior::Collection(collection) = &mut control.behavior {
                        collection.index_visible_paths(tree, control.root);
                    }
                    if let Behavior::Collection(collection) = &control.behavior {
                        collection.project_groups(projector, tree, control);
                    }
                }
            }
            for id in wrapped_rechecks {
                self.refresh_palette_close(tree, store, id);
                self.project(tree, id);
            }
        }
        for id in toolbars {
            self.project(tree, id);
        }
        if affected.capacity() > self.scratch.affected_controls.capacity() {
            self.scratch.affected_controls = affected;
        }
    }

    fn reset_disabled_transient_toggle(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        id: ControlId,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Toggle(toggle) = &control.behavior else {
            return false;
        };
        if !toggle.reset_on_disable || !is_toggle_disabled(tree, control) {
            return false;
        }
        reset_local_toggle_port(store, &control.port)
    }

    pub(super) fn sync_part_key(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
        node: NodeId,
        owner: PartOwner,
    ) -> bool {
        let control = &mut self.controls[owner.control];
        let value = mount
            .active_prop(store, node, "item-key")
            .or_else(|| mount.active_prop(store, node, "key"));
        // Menu trigger credentials also track numeric changes when a separate
        // text key supplies the public label. Ordinary parts need only one entry.
        let trigger_changed = if let Behavior::Menus(menu) = &mut control.behavior
            && matches!(owner.part, registry::TRIGGER | PartId("menu_sub_trigger"))
        {
            let numeric = value
                .as_ref()
                .filter(|key| key.as_str().is_none())
                .and_then(RowKey::from_value);
            update_key(&mut menu.trigger_keys, node, numeric)
        } else {
            false
        };
        let typed = matches!(
            control.behavior,
            Behavior::Tabs(_)
                | Behavior::Choices(_)
                | Behavior::SlotTransfer(_)
                | Behavior::Sortable(_)
        ) || control.spec.kind == crate::ControlKind::Accordion;
        let key = value
            .as_ref()
            .and_then(|value| {
                if typed {
                    RowKey::from_value(value)
                } else {
                    value.as_str().map(RowKey::from)
                }
            })
            .or_else(|| tree.key(node).map(RowKey::from));
        update_key(&mut control.keys, node, key) || trigger_changed
    }

    pub(super) fn sync_menu_node_key(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
        menu_id: ControlId,
        node: NodeId,
    ) -> bool {
        if self
            .part_owner(node)
            .is_some_and(|owner| owner.control == menu_id)
        {
            // Direct parts and self-wired roots were reconciled by sync_part_key.
            return false;
        }
        let value = mount
            .active_prop(store, node, "item-key")
            .or_else(|| mount.active_prop(store, node, "key"));
        let Behavior::Menus(menu) = &mut self.controls[menu_id].behavior else {
            return false;
        };
        let key = value
            .as_ref()
            .and_then(RowKey::from_value)
            .or_else(|| tree.key(node).map(RowKey::from));
        update_key(&mut menu.trigger_keys, node, key)
    }

    pub(super) fn sync_menu_wrapped_key(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
        menu_id: ControlId,
        node: NodeId,
    ) -> bool {
        let is_trigger_target = self.menu_trigger(menu_id) == Some(node)
            || self
                .control(node)
                .and_then(|child| self.controls[child].part(registry::TRIGGER))
                .is_some_and(|trigger| self.menu_trigger(menu_id) == Some(trigger));
        if !is_trigger_target {
            return false;
        }
        self.sync_menu_node_key(tree, store, mount, menu_id, node)
    }
}
