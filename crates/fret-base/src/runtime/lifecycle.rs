use super::*;

impl Behavior {
    /// Refresh dependencies on the mounted parts before synchronizing the value port.
    pub(super) fn reconcile_parts(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        id: ControlId,
        parts_dirty: bool,
        module_changed: bool,
    ) {
        let control = &mut runtime.controls[id];
        let root = control.root;
        match control.behavior {
            Behavior::Tabs(ref mut tabs) => {
                tabs.sync_parts(tree, root, mount, store, &control.parts, &control.keys);
                runtime.tabs.tab_close_presses.retain(|_, press| {
                    press.control != id
                        || tabs.tabs.iter().any(|tab| {
                            tab.header == press.header && tab.row_key == press.key && tab.closable
                        })
                });
                tabs.prepare_headers(tree);
            }
            Behavior::Layers(ref mut layers) => {
                if control.spec.kind == crate::ControlKind::Tooltip {
                    layers.warm_group.provider =
                        mount.property_context_provider(tree, root, "skip-delay-ms");
                }
                let _ = runtime.configure_layer_parts(tree, store, mount, id);
            }
            Behavior::Choices(ref mut choices)
                if control.spec.kind == crate::ControlKind::CheckboxGroup =>
            {
                choices.sync_group_glyphs(tree, mount, &control.parts);
            }
            Behavior::Disclosure(ref mut disclosure) => {
                tree.watch_theme_contrast(root, false);
                disclosure.env_high_contrast = crate::controls::surface_high_contrast(
                    tree,
                    store,
                    presenting_root(tree, root),
                );
                if module_changed {
                    runtime.retire_space_presses(tree, id);
                }
            }
            Behavior::Menus(ref mut menu) => {
                // Delegated trigger children have no part binding to detach.
                menu.trigger_keys
                    .retain(|&node, _| tree.kind(node).is_some() && mount.is_live_node(node));
                if control.spec.kind == crate::ControlKind::RadialMenu {
                    menu.owner_seat = mount
                        .input_seat(tree, store, root)
                        .unwrap_or(SeatId::PRIMARY);
                    menu.sync_radial_outputs(
                        tree,
                        (
                            mount.has_controller_output(root, menus::SELECTED_ITEM),
                            mount.has_controller_output(root, menus::SELECTED_INDEX),
                        ),
                        parts_dirty,
                        &control.parts,
                        &control.keys,
                    );
                }
                let focus = control
                    .parts
                    .iter()
                    .find(|part| part.owner.part == crate::registry::TRIGGER)
                    .is_some_and(|part| {
                        ["focus-mode", "focusable"]
                            .into_iter()
                            .any(|prop| mount.active_prop(store, part.node, prop).is_some())
                    });
                menu.configure_context_anchor(
                    tree,
                    root,
                    mount.active_prop(store, root, "anchor"),
                    focus,
                );
                menu.configure_select_args(
                    std::iter::once(root).chain(control.parts.iter().map(|part| part.node)),
                    |node| mount.active_prop(store, node, "arg"),
                );
            }
            Behavior::Toggle(ref toggle) => {
                if toggle.reset_on_disable {
                    if let Err(index) = runtime.index.transient_toggles.binary_search(&id) {
                        runtime.index.transient_toggles.insert(index, id);
                    }
                } else if let Ok(index) = runtime.index.transient_toggles.binary_search(&id) {
                    runtime.index.transient_toggles.remove(index);
                }
            }
            Behavior::Range(_) => {
                if let Err(index) = runtime.index.ranges.binary_search(&id) {
                    runtime.index.ranges.insert(index, id);
                }
                runtime.sync_range_parts(tree, id, mount, store);
            }
            Behavior::SlotTransfer(_) => slot_transfer::SlotTransfer::reconcile(runtime, tree, id),
            Behavior::Sortable(_) => sortable::Sortable::reconcile(runtime, tree, id),
            Behavior::Collection(_) => runtime.configure_collection_parts(tree, store, mount, id),
            Behavior::TreeView(_) => runtime.reconcile_tree_view(tree, store, mount, id),
            Behavior::DragNumber(_)
            | Behavior::Choices(_)
            | Behavior::Form(_)
            | Behavior::Rating(_)
            | Behavior::Feedback(_)
            | Behavior::Carousel(_)
            | Behavior::Typewriter(_)
            | Behavior::InputCapture(_) => {}
        }
    }

    pub(super) fn sync(runtime: &mut BaseRuntime, tree: &mut UiTree, id: ControlId) {
        if let Some(control) = runtime.controls.get(id) {
            match control.behavior {
                Behavior::Choices(_) => runtime.sync_choices(tree, id),
                Behavior::Range(_) => runtime.sync_range(tree, id),
                Behavior::Collection(_) => runtime.sync_collection(tree, id),
                Behavior::Tabs(_) => runtime.sync_tabs(tree, id),
                Behavior::Disclosure(_) => runtime.sync_disclosure(tree, id),
                Behavior::Menus(_) => runtime.sync_menus(tree, id),
                Behavior::Layers(_) => runtime.sync_layers(tree, id),
                Behavior::Feedback(_) => runtime.sync_feedback(tree, id),
                Behavior::TreeView(_) => runtime.sync_tree_view(tree, id),
                Behavior::Carousel(_) => {
                    carousel::Carousel::sync_track(runtime, tree, id);
                    carousel::Carousel::sync_timer(runtime, tree, id);
                }
                Behavior::Typewriter(_) => typewriter::Typewriter::sync_timer(runtime, tree, id),
                Behavior::Sortable(_) => runtime.sync_sortable(tree, id),
                Behavior::SlotTransfer(_) => {
                    slot_transfer::SlotTransfer::sync_overlay_transform(runtime, tree, id)
                }
                Behavior::Form(_)
                | Behavior::InputCapture(_)
                | Behavior::Rating(_)
                | Behavior::Toggle(_)
                | Behavior::DragNumber(_) => {}
            }
        }
    }

    /// Release family-owned resources while the control, parts and routes are still live.
    /// The return value requests fresh behavior state on a session reset.
    fn on_retire(
        runtime: &mut BaseRuntime,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        mode: LifecycleRetire,
    ) -> bool {
        let reset = mode == LifecycleRetire::SessionReset;
        let root = runtime.controls[id].root;
        let spec = runtime.controls[id].spec;
        let ControlState {
            behavior, parts, ..
        } = &mut runtime.controls[id];
        match behavior {
            Behavior::Toggle(toggle) => {
                if !reset {
                    if let Ok(index) = runtime.index.transient_toggles.binary_search(&id) {
                        runtime.index.transient_toggles.remove(index);
                    }
                    if toggle.reset_on_disable {
                        reset_local_toggle_port(store, &runtime.controls[id].port);
                    }
                }
                false
            }
            Behavior::Rating(_) => {
                runtime.clear_rating_hover(id);
                false
            }
            Behavior::Tabs(tabs) => {
                runtime.tabs.retire_control(tree, id, tabs, mode);
                tabs.fallback_request = None;
                tabs.indicator.clear(tree);
                if !reset {
                    runtime.index.indicators.remove(&id);
                }
                false
            }
            Behavior::DragNumber(_) => {
                if !reset {
                    runtime.index.drag_number_count -= 1;
                }
                runtime.retire_number_input(tree, id);
                true
            }
            Behavior::Choices(_) => {
                runtime.retire_space_presses(tree, id);
                spec.metadata.reset.is_some()
            }
            Behavior::Form(_) => {
                runtime.retire_form(tree, id);
                false
            }
            Behavior::Range(range) => {
                range.clear_layout(tree);
                if !reset && let Ok(index) = runtime.index.ranges.binary_search(&id) {
                    runtime.index.ranges.remove(index);
                }
                spec.metadata.reset.is_some()
            }
            Behavior::Collection(collection) => {
                runtime.active.pending_collection_reveals.remove(&id);
                match mode {
                    LifecycleRetire::SessionReset => {
                        collection.clear_pending_failure();
                        runtime
                            .active
                            .pending_ime_announcements
                            .retain(|(pending, _)| *pending != id);
                        tree.suspend_input(root);
                    }
                    LifecycleRetire::Unmount => runtime.retire_collection(tree, id),
                }
                false
            }
            Behavior::Disclosure(_) => {
                runtime.retire_space_presses(tree, id);
                if reset {
                    runtime.advance_disclosure(tree, id, Duration::MAX);
                }
                spec.metadata.reset.is_some()
            }
            Behavior::Menus(_) => {
                runtime.retire_menus(tree, id, mode);
                runtime.reconcile_menu_pointer_focus(tree);
                false
            }
            Behavior::Layers(_) => {
                runtime.retire_layers(tree, id);
                true
            }
            Behavior::Feedback(_) => {
                runtime.retire_feedback(tree, id);
                true
            }
            Behavior::TreeView(_) => {
                match mode {
                    LifecycleRetire::SessionReset => {
                        tree.suspend_input(root);
                        tree.clear_logical_focus_cursors(root);
                        runtime.cancel_tree_rename(tree, id, false);
                        runtime.advance_tree_view(tree, store, id, Duration::ZERO);
                    }
                    LifecycleRetire::Unmount => {
                        runtime.retire_tree_view(tree, store, id);
                        runtime.index.tree_views.remove(&id);
                    }
                }
                false
            }
            Behavior::Carousel(carousel) => {
                carousel.release_motion_leases(tree);
                if reset {
                    tree.suspend_input(root);
                }
                runtime.active.autoplay_carousels.remove(&id);
                runtime.index.track_carousels.remove(&id);
                true
            }
            Behavior::Typewriter(_) => {
                runtime
                    .deferred_typewriter_wakes
                    .retain(|node| *node != root);
                runtime.active.revealing_typewriters.remove(&id);
                true
            }
            Behavior::SlotTransfer(transfer) => {
                transfer.reset(tree);
                runtime.active.picked_transfers.remove(&id);
                if reset {
                    tree.suspend_input(root);
                }
                false
            }
            Behavior::Sortable(sortable) => {
                if reset {
                    sortable.reset(tree, &mut runtime.floating, parts);
                } else {
                    sortable.retire(tree, &mut runtime.floating, parts);
                }
                runtime.active.sortables.remove(&id);
                if reset {
                    tree.suspend_input(root);
                }
                false
            }
            Behavior::InputCapture(_) => {
                runtime
                    .active
                    .armed_captures
                    .retain(|_, owner| *owner != id);
                true
            }
        }
    }
}

impl BaseRuntime {
    fn retire_control_lifecycle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        mode: LifecycleRetire,
    ) -> bool {
        self.cancel(tree, id, true);
        self.active.readbacks.remove(&id);
        if mode == LifecycleRetire::Unmount {
            self.active.pending_bindings.remove(&id);
        }
        let rebuild = Behavior::on_retire(self, tree, store, id, mode);
        self.timed.remove(&id);
        rebuild
    }

    pub(super) fn reset_control(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
    ) {
        if self.retire_control_lifecycle(tree, store, id, LifecycleRetire::SessionReset) {
            let control = &mut self.controls[id];
            let old = std::mem::replace(&mut control.behavior, Behavior::new(control.spec.kind));
            self.release_wrapped_targets(tree, id, old);
        }
    }

    pub(super) fn retire(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        removed: &mut SmallVec<[PartBinding; 8]>,
    ) {
        self.retire_control_lifecycle(tree, store, id, LifecycleRetire::Unmount);
        if let Some(instance) = self.controls[id].mount_instance {
            if let Some(pending) = self.pending_value_outputs.get_mut(&instance) {
                pending.remove(&id);
            }
            if let Some(controls) = self.mount_controls.get_mut(&instance) {
                if controls.ids.remove(&id) {
                    if let Some(count) = controls.descendant_watchers(&self.controls[id]) {
                        *count -= 1;
                    }
                    if MountedControls::is_ancestor_recheck_control(&self.controls[id]) {
                        controls.recheck_controls -= 1;
                    }
                }
                controls.relative_lengths.remove(&id);
                controls.attached.remove(&id);
            }
        }
        if let Some((target, trigger)) = self.index.authored_cues.remove(&id)
            && tree.kind(target.node()).is_some()
        {
            tree.set_cue(target.node(), trigger, None);
        }
        let control = self.controls.remove(id).expect("attached control");
        if self.controls.is_empty() {
            self.menus.clear();
        }
        self.roots.remove(&control.root);
        if control.decorator_anchor.is_some() {
            self.decorator_attachments
                .retain(|edge| edge.decorator() != control.root);
        }
        if let Some(node) = control.decorator_anchor
            && let Some(decorators) = self.decorators.get_mut(&node)
        {
            decorators.retain(|decorator| *decorator != id);
            if decorators.is_empty() {
                self.decorators.remove(&node);
            }
        }
        if let Some(anchor) = control.decorator_anchor {
            if let Some(owner) = self
                .part_owner(anchor)
                .map(|owner| owner.control)
                .or_else(|| self.control(anchor))
            {
                self.project(tree, owner);
            } else {
                tree.set_control_semantics(anchor, None);
                self.project_decorator_anchor(tree, anchor);
            }
        }
        if let Some(projector) = &self.projector {
            projector.clear(tree, control.root);
        }
        if control.self_part.is_some() {
            tree.set_strict_pointer_tap(control.root, false);
        }
        for binding in control.parts {
            self.owners.remove(&binding.node);
            if matches!(control.behavior, Behavior::Tabs(_)) {
                crate::controls::tabs::clear_part_focus(tree, binding.node, binding.owner.part);
            }
            if let Some(projector) = &self.projector {
                projector.clear(tree, binding.node);
            }
            removed.push(binding);
        }
        self.release_wrapped_targets(tree, id, control.behavior);
    }

    // Reproject only after the old owner can no longer claim a delegated target.
    fn release_wrapped_targets(&mut self, tree: &mut UiTree, id: ControlId, behavior: Behavior) {
        match behavior {
            Behavior::Disclosure(mut disclosure) => {
                for (wrapper, target) in disclosure.take_wrapped_triggers() {
                    self.cancel_delegated_gestures_for_target(
                        tree,
                        id,
                        wrapper,
                        Some(target.node()),
                    );
                    self.reproject_wrapped_disclosure_target(tree, target, id, None);
                }
            }
            Behavior::Choices(mut choices) if choices.is_toggle_group() => {
                for (wrapper, target) in choices.take_wrapped_items() {
                    self.cancel_delegated_gestures_for_target(
                        tree,
                        id,
                        wrapper,
                        Some(target.node()),
                    );
                    self.reproject_wrapped_toggle_item(tree, target, id, None);
                }
            }
            Behavior::Sortable(mut sortable) => {
                for (_, target) in sortable.take_wrapped_handles() {
                    self.reproject_wrapped_sortable_handle(tree, target, id, None);
                }
            }
            Behavior::Toggle(_)
            | Behavior::Tabs(_)
            | Behavior::DragNumber(_)
            | Behavior::Choices(_)
            | Behavior::Form(_)
            | Behavior::Rating(_)
            | Behavior::Range(_)
            | Behavior::Collection(_)
            | Behavior::Menus(_)
            | Behavior::Layers(_)
            | Behavior::Feedback(_)
            | Behavior::TreeView(_)
            | Behavior::Carousel(_)
            | Behavior::Typewriter(_)
            | Behavior::SlotTransfer(_)
            | Behavior::InputCapture(_) => {}
        }
    }
}
