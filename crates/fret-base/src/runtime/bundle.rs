use super::*;

impl BaseRuntime {
    /// Compiles, validates, mounts, and attaches a document using the shared control descriptors.
    pub fn mount(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        blueprint: UiBlueprint,
        template: &str,
        mut options: MountOptions,
    ) -> Result<MountedBundle, BlueprintError> {
        self.check_owner(tree, store)?;
        options.track_changes = true;
        let mut mounted = blueprint
            .compile(CONTROL_TAGS)?
            .mount(tree, store, template, options)?;
        if let Err(error) = self.attach(tree, store, &mounted) {
            mounted.unmount(tree, store);
            return Err(error);
        }
        mounted.take_attached_delta_into(store, &mut MountDelta::default());
        if let Err(error) = self.settle_mount_controls(tree, store, &mut mounted) {
            self.unmount(tree, store, &mut mounted);
            return Err(error);
        }
        Ok(mounted)
    }

    /// Attaches an already validated, change-tracked mount using the control tag descriptors.
    /// Direct binary mounts require property capture for full change tracking.
    /// The mount's pending delta remains available to other consumers. The next Base flush
    /// publishes the attached controllers' value outputs.
    pub fn attach(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
    ) -> Result<(), BlueprintError> {
        self.check_owner(tree, store)?;
        if mount.tree_id() != tree.id()
            || !mount.tracks_changes(store)
            || tree.kind(mount.root()).is_none()
        {
            return Err(BlueprintError::new(
                Default::default(),
                "base controls require a live change-tracked mount in this tree and store",
            ));
        }
        if let Some(tag) = conflicting_control_tag(mount.registered_tags()) {
            return Err(BlueprintError::new(
                Default::default(),
                format!("conflicting built-in control descriptor for `{tag}`"),
            ));
        }
        mount
            .validate_protocols(&self.protocols)
            .map_err(|_| BlueprintError::new(Default::default(), "invalid controller protocol"))?;
        for source in self.unassigned_row_sources.drain() {
            store.register_transactional_row_source(mount, source);
        }
        self.attach_controls(tree, store, mount, mount.control_candidates());
        mount.checkpoint_controls();
        Ok(())
    }

    /// Attaches the built-in controllers admitted by a live, verified App mount.
    /// Enable property capture at mount time to retain authored properties on parts.
    /// The mount's pending delta remains available to other consumers.
    pub fn attach_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
    ) -> Result<(), BundleError> {
        self.check_bundle_owner(tree, store, mount)?;
        mount.validate_protocols(&self.protocols)?;
        if conflicting_control_tag(mount.registered_tags()).is_some() {
            return Err(BundleError::Mount {
                code: "E205",
                message: "conflicting built-in control descriptor",
            });
        }
        self.attach_controls(tree, store, mount, mount.control_candidates());
        mount.checkpoint_controls();
        self.sync_tabs_mount(mount, store, false);
        Ok(())
    }

    /// Reloads a verified App and settles its controllers in the same publication.
    /// Pass the host bindings and control tags for the replacement image, as at mount time.
    /// Compatible nodes, controller state, and edit sessions survive. A rejected candidate
    /// leaves the current mount and its controllers live, with pending input available for retry.
    pub fn reload_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        bundle: &FretBundle,
        entry: &str,
        options: BundleMountOptions<'_>,
    ) -> Result<fret_data::patch::PatchImpactReport, BundleError> {
        if !bundle.accepts_protocols(&self.protocols) {
            return Err(BundleError::Mount {
                code: "E205",
                message: "unregistered or incompatible controller protocol",
            });
        }
        self.reload_bundle_with(
            tree,
            store,
            mount,
            options.tags,
            |tree, store, mount, publication| {
                store.reload_bundle_with(tree, mount, bundle, entry, options, publication)
            },
        )
    }

    /// Publishes a verified snapshot of an in-progress stream and settles its controllers.
    /// Pass the host bindings and tags for the snapshot, as at mount time. Matched
    /// controls keep compatible ports, captures, focus, and composition across chunks.
    pub fn reload_bundle_streaming(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        bundle: &FretBundle,
        entry: &str,
        options: BundleMountOptions<'_>,
    ) -> Result<fret_data::patch::PatchImpactReport, BundleError> {
        if !bundle.accepts_protocols(&self.protocols) {
            return Err(BundleError::Mount {
                code: "E205",
                message: "unregistered or incompatible controller protocol",
            });
        }
        self.reload_bundle_with(
            tree,
            store,
            mount,
            options.tags,
            |tree, store, mount, publication| {
                store.reload_bundle_streaming_with(tree, mount, bundle, entry, options, publication)
            },
        )
    }

    fn reload_bundle_with(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        tags: &[TagSpec],
        publish: impl FnOnce(
            &mut UiTree,
            &mut DataStore,
            &mut MountedBundle,
            &mut value_outputs::BasePublication<'_>,
        ) -> Result<fret_data::patch::PatchImpactReport, BundleError>,
    ) -> Result<fret_data::patch::PatchImpactReport, BundleError> {
        self.check_bundle_owner(tree, store, mount)?;
        if conflicting_control_tag(tags).is_some() {
            return Err(BundleError::Mount {
                code: "E205",
                message: "conflicting built-in control descriptor",
            });
        }
        let mut publication = value_outputs::BasePublication::for_bundle_reload(self, mount);
        let report = publish(tree, store, mount, &mut publication)?;
        publication.finish_flush(
            tree,
            store,
            std::iter::once(&*mount),
            mount.root() != NodeId::default(),
            |_, _, _, _| {},
        );
        Ok(report)
    }

    pub(super) fn attach_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &fret_data::runtime::MountedBundle,
        nodes: impl Iterator<Item = NodeId>,
    ) {
        self.owner = Some((tree.id(), store.id()));
        self.record_protocol_admission(mount);
        self.projector
            .get_or_insert_with(|| ControlProjector::new(tree));
        self.reconcile_controls(
            tree,
            store,
            mount,
            &MountDelta::default().with(|options| options.spawned = nodes.collect()),
        );
    }

    pub(super) fn record_protocol_admission(&mut self, mount: &MountedBundle) {
        if !self.protocols.is_empty() {
            self.admitted_protocols
                .insert(mount.root_instance(), mount.structure_generation());
        }
    }

    /// Flushes verified bundle bindings and applies their controller delta.
    pub fn flush_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<(), BundleError> {
        self.retire_bundle_if_root_lost(tree, store, mount)?;
        if mount.root() == NodeId::default() {
            return Ok(());
        }
        self.check_bundle_owner(tree, store, mount)?;
        let instance = mount.root_instance();
        store.sync_fallback();
        self.stage_value_outputs(tree, store, mount, instance, &[]);
        let view = self.controller_view(tree, mount.root());
        let force_branch_scan = self.bundle_tabs_pending(store, mount)
            || self.radial_bindings_pending(tree, store, mount);
        let mut validated = false;
        let presence = mount.flush_with_controller_admission(
            tree,
            store,
            force_branch_scan,
            &|node, name| self.retained_controller_output(instance, node, name),
            |tree, store, candidate, edits| {
                self.stage_tabs_candidate(
                    store,
                    instance,
                    &candidate,
                    || candidate.bundle_parts(),
                    edits,
                );
                self.stage_candidate_value(tree, view, store, instance, &candidate, edits);
            },
            |candidate| {
                candidate.validate_protocols(&self.protocols)?;
                validated = true;
                Ok(())
            },
        )?;
        self.finish_bundle_flush(tree, store, mount, &presence, &[]);
        if mount.publish_resumed_bindings(tree, store)? {
            self.sync_bundle_resumption(tree, store, mount);
        }
        if validated && self.admitted_protocols.contains_key(&instance) {
            self.record_protocol_admission(mount);
        }
        if mount.root() != NodeId::default() {
            self.settle_ime_announcements_for_mount(tree, mount.root_instance());
        }
        Ok(())
    }

    pub(super) fn finish_bundle_flush(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        presence: &[NodeId],
        settlements: &[EditSettlement],
    ) {
        self.clear_pending_value_outputs(mount.root_instance());
        self.sync_mount_closures(tree, store, mount, presence);
        self.reconcile_bundle_inner(tree, store, mount);
        self.settle_bundle_edits(tree, store, mount, settlements);
        self.sync_tabs_mount(mount, store, true);
    }

    fn sync_bundle_resumption(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) {
        let presence = mount.take_presence_changes();
        self.sync_mount_closures(tree, store, mount, &presence);
        self.reconcile_bundle_inner(tree, store, mount);
    }

    pub(super) fn bundle_tabs_pending(&self, store: &DataStore, mount: &MountedBundle) -> bool {
        let instance = mount.root_instance();
        let mut tabs_dirty = self.active.pending_bindings.iter().any(|&id| {
            self.control_owned_by(id, instance)
                && matches!(&self.controls[id].behavior, Behavior::Tabs(tabs)
                    if tabs.lifecycle == fret_core::behaviors::KeepLifecycle::Destroy)
        });
        if self.tabs.tabs_count != 0 && !tabs_dirty {
            mount.visit_pending_control_bindings(
                store,
                |node, _| {
                    self.mount_control(instance, node)
                        .or_else(|| self.part_owner(node).map(|owner| owner.control))
                        .is_some_and(|id| {
                            self.control_owned_by(id, instance)
                                && matches!(self.controls[id].behavior, Behavior::Tabs(_))
                        })
                },
                |_| tabs_dirty = true,
            );
        }
        tabs_dirty
    }

    /// Applies the binary mount's latest committed changes to the attached controllers.
    pub fn reconcile_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) {
        if self.reconcile_bundle_inner(tree, store, mount) {
            self.settle_ime_announcements_for_mount(tree, mount.root_instance());
        }
    }

    fn reconcile_bundle_inner(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> bool {
        if self.owns(tree, store) && self.check_bundle_owner(tree, store, mount).is_ok() {
            let instance = mount.root_instance();
            let mut delta = self.take_mount_delta(instance);
            mount.take_attached_delta_into(store, &mut delta);
            self.reconcile_controls(tree, store, mount, &delta);
            self.recycle_mount_delta(instance, delta);
            self.floating.refresh(tree);
            self.retire_stale_edits(tree);
            self.settle_logical_focus(tree);
            return true;
        }
        false
    }

    /// Applies locally published write receipts to the controllers of this bundle.
    pub fn settle_bundle_edits(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        settlements: &[EditSettlement],
    ) {
        if !self.owns(tree, store) || self.check_bundle_owner(tree, store, mount).is_err() {
            return;
        }
        for settlement in settlements {
            let (tx, occupant, outcome) =
                (settlement.tx(), settlement.occupant(), settlement.outcome());
            if !mount.is_live_node(occupant.node()) {
                continue;
            }
            if self.settle_collection_open_request(tree, occupant, tx, outcome)
                || self.settle_layer_snap_request(tree, occupant, tx, outcome)
            {
                let _ = store.take_edit_settlement_for(occupant, tx);
                continue;
            }
            let Some(id) = self.mount_control(mount.root_instance(), occupant.node()) else {
                if self.settle_native_form_submission(tree, occupant, tx, outcome) {
                    let _ = store.take_edit_settlement_for(occupant, tx);
                }
                continue;
            };
            let control = &self.controls[id];
            let Some(draft) = control.draft.as_ref().filter(|draft| {
                draft.key.tx() == tx.0
                    && draft.control_occupant == occupant
                    && control.waiting_for_receipt()
            }) else {
                continue;
            };
            let _ = store.take_edit_settlement_for(occupant, tx);
            let key = draft.key;
            if matches!(outcome, SettlementOutcome::Retired)
                || !draft.matches_nodes(tree, occupant.node())
            {
                self.cancel_edit(tree, id, true, ChangeReason::CaptureLost);
                self.project(tree, id);
                continue;
            }
            let outcome = match outcome {
                SettlementOutcome::Applied { revision } => {
                    let canonical = if let Some(property) = draft.readback_prop {
                        mount.active_property(store, occupant.node(), property)
                    } else {
                        control
                            .port
                            .read_path()
                            .and_then(|path| store.public_value(path))
                    };
                    crate::WriteOutcome::Accepted {
                        canonical: canonical
                            .or_else(|| control.logical_draft())
                            .cloned()
                            .unwrap_or_default(),
                        revision: control.port.revision(store).unwrap_or(revision),
                    }
                }
                _ => crate::WriteOutcome::Rejected(crate::WriteRejection {
                    code: "publication-write".into(),
                    message: "The write did not settle in this publication".into(),
                }),
            };
            self.acknowledge_write(tree, store, key, outcome);
        }
    }

    /// Removes a verified App and retires the controllers attached to its nodes.
    pub fn unmount_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mut mount: MountedBundle,
    ) -> Result<(), BundleError> {
        self.check_bundle_owner_identity(tree, store, &mount)?;
        let instance = mount.root_instance();
        mount.unmount_with_delta(tree, store)?;
        self.finish_bundle_retirement(tree, store, instance);
        Ok(())
    }

    /// Releases a direct bundle and its controls once an enclosing subtree removes its root.
    pub fn retire_bundle_if_root_lost(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<bool, BundleError> {
        self.check_bundle_owner_identity(tree, store, mount)?;
        let retired = mount.retire_if_root_lost(tree, store)?;
        if mount.root() == NodeId::default() {
            self.reconcile_retired_bundle(tree, store, mount);
        }
        Ok(retired)
    }

    pub(super) fn reconcile_retired_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) {
        self.finish_bundle_retirement(tree, store, mount.root_instance());
    }

    pub(super) fn retire_missing_surfaces(&mut self, tree: &UiTree) {
        self.menus.retire_missing_surfaces(tree);
        self.active
            .captured_presses
            .retain(|press| press.is_live(tree));
    }

    fn finish_bundle_retirement(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        instance: InstanceId,
    ) {
        self.admitted_protocols.remove(&instance);
        self.retire_seat_scopes(tree, instance);
        self.floating.clear_placement(instance);
        let mut removed = SmallVec::new();
        self.retire_mounted_controls(tree, store, instance, &mut removed);
        self.retire_missing_surfaces(tree);
        self.publish_parts(removed, SmallVec::new());
    }

    /// Rejects an invalid source candidate before the retained tree or attachment is changed.
    pub fn reload(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        blueprint: UiBlueprint,
    ) -> Result<(), BlueprintError> {
        self.reload_with_mount_deltas(tree, store, mount, blueprint, |_, _, _, _| {})
    }

    /// Reloads the mount and its controllers together and delivers the committed mount delta.
    pub fn reload_with_mount_deltas(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        blueprint: UiBlueprint,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta),
    ) -> Result<(), BlueprintError> {
        self.check_owner(tree, store)?;
        let mut publication = value_outputs::BasePublication::new(self);
        store.reload_mount_with(tree, mount, blueprint, &mut publication)?;
        publication.finish_flush(tree, store, std::iter::once(&*mount), true, receive);
        Ok(())
    }

    /// Settles authored bindings and applies the resulting mount delta.
    pub fn flush(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<(), BlueprintError> {
        self.check_owner(tree, store)?;
        let mut publication = value_outputs::BasePublication::internal(self);
        store.publish_mounts_with(tree, [&mut *mount], None, false, &mut publication)?;
        publication.finish_flush(tree, store, std::iter::once(&*mount), true, |_, _, _, _| {});
        Ok(())
    }

    /// Settles controls and shares authored changes with other controllers on the same mount.
    /// If the root or presenting surface was removed, retires the mount and shares its final delta.
    pub fn flush_with_mount_deltas(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta),
    ) -> Result<(), BlueprintError> {
        self.check_owner(tree, store)?;
        let mut publication = value_outputs::BasePublication::new(self);
        store.publish_mounts_with(tree, [&mut *mount], None, false, &mut publication)?;
        publication.finish_flush(tree, store, std::iter::once(&*mount), true, receive);
        Ok(())
    }

    pub(crate) fn sync_closing_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        nodes: &[NodeId],
    ) {
        self.sync_mount_closures(tree, store, mount, nodes);
    }

    fn sync_mount_closures(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &fret_data::runtime::MountedBundle,
        nodes: &[NodeId],
    ) {
        for &node in nodes {
            let Some(id) = self.mount_control(mount.root_instance(), node) else {
                continue;
            };
            let control = &self.controls[id];
            let presence = mount.presence_value(store, node);
            if presence.and_then(|value| value.as_bool()) != Some(false)
                || !control
                    .part(registry::CONTENT)
                    .is_some_and(|content| tree.layers().contains(content))
            {
                continue;
            }
            match control.behavior {
                Behavior::Layers(_) | Behavior::Menus(_) => {
                    self.sync_port(tree, store, mount, id, false, false);
                    self.project(tree, id);
                }
                Behavior::Collection(_) => self.begin_controlled_collection_exit(tree, id),
                Behavior::Toggle(_)
                | Behavior::Tabs(_)
                | Behavior::DragNumber(_)
                | Behavior::Choices(_)
                | Behavior::Form(_)
                | Behavior::Rating(_)
                | Behavior::Range(_)
                | Behavior::Disclosure(_)
                | Behavior::Feedback(_)
                | Behavior::TreeView(_)
                | Behavior::Carousel(_)
                | Behavior::Typewriter(_)
                | Behavior::SlotTransfer(_)
                | Behavior::Sortable(_)
                | Behavior::InputCapture(_) => continue,
            }
        }
    }

    pub(crate) fn settle_logical_focus(&mut self, tree: &mut UiTree) {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return;
        }
        for request in
            tree.take_logical_focus_restores(|owner| self.logical_focus_handler(owner).is_some())
        {
            if !request.is_current(tree) {
                continue;
            }
            let Some(id) = self.logical_focus_handler(request.owner) else {
                continue;
            };
            match &self.controls[id].behavior {
                Behavior::TreeView(_) => self.restore_tree_item(tree, id, request),
                Behavior::Collection(_) => self.restore_collection_item(tree, id, request),
                Behavior::Tabs(tabs) => tabs.restore_focus_request(tree, request),
                Behavior::Sortable(sortable) => {
                    sortable.restore_focus_request(tree, &self.controls[id], request);
                }
                Behavior::Toggle(_)
                | Behavior::DragNumber(_)
                | Behavior::Choices(_)
                | Behavior::Form(_)
                | Behavior::Rating(_)
                | Behavior::Range(_)
                | Behavior::Disclosure(_)
                | Behavior::Menus(_)
                | Behavior::Layers(_)
                | Behavior::Feedback(_)
                | Behavior::Carousel(_)
                | Behavior::Typewriter(_)
                | Behavior::SlotTransfer(_)
                | Behavior::InputCapture(_) => {}
            }
        }
        self.sync_tree_view_focus(tree);
    }

    fn logical_focus_handler(&self, owner: NodeId) -> Option<ControlId> {
        self.control(owner)
            .or_else(|| self.part_owner(owner).map(|part| part.control))
            .filter(|&id| {
                matches!(
                    self.controls[id].behavior,
                    Behavior::TreeView(_)
                        | Behavior::Collection(_)
                        | Behavior::Tabs(_)
                        | Behavior::Sortable(_)
                )
            })
    }

    fn settle_mount_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Result<(), BlueprintError> {
        self.flush(tree, store, mount)
    }

    /// Removes the mounted subtree and reconciles the controller retirements it produces.
    pub fn unmount(&mut self, tree: &mut UiTree, store: &mut DataStore, mount: &mut MountedBundle) {
        let delta = mount.unmount(tree, store);
        self.reconcile_source(tree, store, mount, &delta);
    }

    /// Check tree and store compatibility before publishing host data. An unbound
    /// runtime accepts its first owner without binding it during this query.
    pub fn check_owner(&self, tree: &UiTree, store: &DataStore) -> Result<(), BlueprintError> {
        if self.owner.is_some() && !self.owns(tree, store) {
            return Err(BlueprintError::new(
                Default::default(),
                "base runtime belongs to a different tree or store",
            ));
        }
        Ok(())
    }

    pub(super) fn check_bundle_owner(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mount: &MountedBundle,
    ) -> Result<(), BundleError> {
        self.check_bundle_owner_identity(tree, store, mount)?;
        mount.check_control_owner(tree, store)
    }

    pub(crate) fn check_bundle_owner_identity(
        &self,
        tree: &UiTree,
        store: &DataStore,
        mount: &MountedBundle,
    ) -> Result<(), BundleError> {
        self.check_owner(tree, store)
            .map_err(|_| BundleError::Mount {
                code: "E609",
                message: "base runtime belongs to a different tree or store",
            })?;
        mount.check_owner_identity(tree, store)
    }

    pub(super) fn owns(&self, tree: &UiTree, store: &DataStore) -> bool {
        self.owner == Some((tree.id(), store.id()))
    }

    pub(super) fn control_owned_by(&self, control: ControlId, instance: InstanceId) -> bool {
        self.controls[control].mount_instance == Some(instance)
    }

    pub(super) fn mount_control(&self, instance: InstanceId, root: NodeId) -> Option<ControlId> {
        self.control(root)
            .filter(|&id| self.control_owned_by(id, instance))
    }

    pub(super) fn ensure_control(
        &mut self,
        root: NodeId,
        spec: &'static ControlSpec,
        instance: InstanceId,
    ) -> ControlId {
        *self.roots.entry(root).or_insert_with(|| {
            if spec.kind == crate::ControlKind::Tabs {
                self.tabs.tabs_count += 1;
            }
            let mut behavior = Behavior::new(spec.kind);
            if let Behavior::Collection(collection) = &mut behavior {
                collection.set_matcher(self.command_matcher.clone());
            }
            self.index.drag_number_count +=
                usize::from(matches!(behavior, Behavior::DragNumber(_)));
            let id = self.controls.insert_with_key(|id| ControlState {
                root,
                spec,
                mount_instance: Some(instance),
                value_state: PortValueState::new(id),
                parts: SmallVec::new(),
                self_part: None,
                behavior,
                keys: FxHashMap::default(),
                decorator_anchor: None,
                decorator_route: None,
                actions: FxHashMap::default(),
                has_value_output: false,
            });
            if spec.kind == crate::ControlKind::TreeView {
                self.index.tree_views.insert(id);
            }
            id
        })
    }

    pub(super) fn clear_collection_ime_deferral(&mut self, id: ControlId, input: Option<NodeId>) {
        if let Behavior::Collection(collection) = &mut self.controls[id].behavior
            && input.is_none_or(|node| collection.input_part() == Some(node))
        {
            collection.clear_pending_failure();
            self.active
                .pending_ime_announcements
                .retain(|(pending, _)| *pending != id);
        }
    }

    pub(super) fn detach_part(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        owner: PartOwner,
        exiting: bool,
    ) {
        if self.controls[owner.control]
            .draft
            .as_ref()
            .is_some_and(|draft| draft.target == node)
        {
            self.cancel(tree, owner.control, false);
        }
        if owner.part == INPUT {
            let _ = tree.cancel_text_editing(node);
            self.clear_collection_ime_deferral(owner.control, Some(node));
        }
        if owner.part == registry::TAB {
            self.tabs
                .tab_close_presses
                .retain(|_, press| press.header != node);
        }
        let mut detached_disclosure_target = None;
        let mut detached_toggle_target = None;
        let mut detached_collection_target = None;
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
        }
        let control = &mut self.controls[owner.control];
        control.parts.retain(|binding| binding.node != node);
        control.keys.remove(&node);
        if let Behavior::Menus(menu) = &mut control.behavior {
            menu.trigger_keys.remove(&node);
        }
        let mut detached_sortable_target = None;
        if let Behavior::Tabs(tabs) = &mut control.behavior {
            if owner.part == registry::PANEL {
                tabs.managed_panels.retain(|panel| panel.node() != node);
                tabs.exited_panels.retain(|panel| panel.node() != node);
                if !exiting && let Some(occupant) = tree.occupant_id(node) {
                    tree.set_panel_presence(
                        occupant,
                        fret_core::behaviors::PanelPresence::InFlowReveal,
                    );
                    tree.set_control_hidden(node, false);
                }
            }
            crate::controls::tabs::clear_part_focus(tree, node, owner.part);
        } else if let Behavior::Choices(choices) = &mut control.behavior {
            if owner.part == registry::ITEM && choices.is_toggle_group() {
                detached_toggle_target = choices.take_wrapped_item_for(node);
            }
        } else if let Behavior::Disclosure(disclosure) = &mut control.behavior {
            if owner.part == registry::TRIGGER {
                tree.cancel_control_space_press(node);
                detached_disclosure_target = disclosure.take_wrapped_trigger_for(node);
            }
        } else if let Behavior::SlotTransfer(_) = &mut control.behavior {
            slot_transfer::SlotTransfer::clear_slot_state(tree, node);
        } else if let Behavior::Sortable(sortable) = &mut control.behavior {
            if owner.part == sortable::SORTABLE_HANDLE {
                detached_sortable_target = sortable.take_wrapped_handle_for(node);
            }
            sortable.clear_part_state(tree, &mut self.floating, node, owner.part);
        } else if let Behavior::Collection(collection) = &mut control.behavior {
            if owner.part == registry::TRIGGER && collection.is_palette() {
                detached_collection_target = collection.take_wrapped_trigger();
            }
        } else if let Behavior::Range(range) = &mut control.behavior {
            range.clear_part_layout(tree, owner.part);
        }
        self.owners.remove(&node);
        if let Some(projector) = &self.projector {
            projector.clear_part(tree, node, exiting);
        }
        if let Some(target) = detached_disclosure_target {
            self.reproject_wrapped_disclosure_target(tree, target, owner.control, None);
        }
        if let Some(target) = detached_toggle_target {
            self.reproject_wrapped_toggle_item(tree, target, owner.control, None);
        }
        if let Some(target) = detached_sortable_target {
            self.reproject_wrapped_sortable_handle(tree, target, owner.control, None);
        }
        if let Some(target) = detached_collection_target {
            self.clear_wrapped_popup(tree, target);
        }
    }

    pub(super) fn retire_mounted_controls(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        instance: InstanceId,
        removed: &mut SmallVec<[PartBinding; 8]>,
    ) {
        self.index.authored_read_only.retire(instance);
        self.pending_value_outputs.remove(&instance);
        if let Some(controls) = self.mount_controls.remove(&instance) {
            let mut ids: SmallVec<[_; 8]> = controls.ids.into_iter().collect();
            ids.sort_unstable();
            for id in ids {
                self.retire(tree, store, id, removed);
            }
        }
    }

    pub(super) fn publish_parts(
        &mut self,
        removed: SmallVec<[PartBinding; 8]>,
        mut added: SmallVec<[PartBinding; 8]>,
    ) {
        for previous in removed {
            let singleton = self
                .controls
                .get(previous.owner.control)
                .is_some_and(|control| {
                    control.spec.parts.iter().any(|part| {
                        part.id() == previous.owner.part
                            && part.to_part_spec().max_count() == Some(1)
                    })
                });
            let current = added.iter().position(|added| {
                added.node == previous.node || singleton && added.owner == previous.owner
            });
            self.delta.parts.push(match current {
                Some(index) => PartDelta::Retargeted {
                    previous,
                    current: added.remove(index),
                },
                None => PartDelta::Removed(previous),
            });
        }
        self.delta
            .parts
            .extend(added.into_iter().map(PartDelta::Added));
    }
}

fn conflicting_control_tag(tags: &[TagSpec]) -> Option<&'static str> {
    tags.iter().find_map(|descriptor| {
        let expected = CONTROL_TAGS.iter().find(|tag| tag.tag == descriptor.tag)?;
        (!descriptor.is_compatible_with(expected)).then_some(descriptor.tag)
    })
}
