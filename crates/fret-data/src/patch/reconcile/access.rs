use super::*;

impl MountedBundle {
    /// Includes privacy invalidations and retirements delivered by the owning store.
    pub fn take_delta_into(&self, store: &mut DataStore, delta: &mut MountDelta) {
        delta.clear();
        if self.store != store.id() {
            return;
        }
        let Some((token, _)) = self.registered_source() else {
            return self.drain_control_changes(delta);
        };
        if let Some(changes) = store.mount_changes_mut(token) {
            if !changes.track_changes {
                return;
            }
            self.drain_control_changes(delta);
            if !changes.invalidated.is_empty() {
                delta
                    .props_changed
                    .extend(changes.invalidated.drain().filter(|id| {
                        self.is_live_node(*id) && delta.spawned.binary_search(id).is_err()
                    }));
                delta.props_changed.sort_unstable();
                delta.props_changed.dedup();
            }
        } else {
            self.drain_control_changes(delta);
            // Only removals can be delivered after the registration has gone away.
            let mut removed = std::mem::take(&mut delta.removed);
            delta.clear();
            if let Some(retired) = store.take_retired_delta(token) {
                removed.extend(retired.removed);
                removed.sort_unstable();
                removed.dedup();
            }
            delta.removed = removed;
        }
    }

    /// Returns the most recent adapter revision, including a removed provider's revision.
    pub fn virtual_adapter_revision(&self, id: &str) -> Option<crate::patch::VirtualRevision> {
        self.requested_adapters().last_revision(id)
    }

    /// Stages an adapter revision for the next reconcile.
    pub fn stage_virtual_adapter(
        &mut self,
        id: impl Into<SmolStr>,
        snapshot: impl Into<VirtualAdapterSnapshot>,
    ) -> std::result::Result<(), VirtualAdapterError> {
        self.stage_adapters().insert(id, snapshot)?;
        self.virtual_dirty = true;
        Ok(())
    }

    /// Captures a provider key for a later persisted pin or reveal request.
    pub fn lease_virtual_key(
        &mut self,
        adapter: &str,
        key: VirtualItemKey,
    ) -> std::result::Result<Option<VirtualKeyLease>, VirtualAdapterError> {
        self.requested_adapters_mut().lease_key(adapter, key)
    }

    /// Resolves a captured request against the latest staged revision of its provider.
    pub fn resolve_virtual_key_lease(
        &self,
        adapter: &str,
        lease: &VirtualKeyLease,
    ) -> std::result::Result<Option<(usize, Option<usize>)>, VirtualAdapterError> {
        self.requested_adapters().resolve_key_lease(adapter, lease)
    }

    /// Stages detachment. An active site must select another owner before this can publish.
    pub fn remove_virtual_adapter(&mut self, id: &str) -> bool {
        let changed = self.stage_adapters().remove(id);
        self.virtual_dirty |= changed;
        changed
    }

    /// Captures the logical occupant of an authored virtual row before a deferred operation.
    pub fn virtual_row_lease(&self, tree: &UiTree, root: NodeId) -> Option<VirtualRowLease> {
        self.virtual_row(tree, root)?;
        tree.occupant_id(root).map(VirtualRowLease)
    }

    /// Checks the captured occupant immediately before routing a deferred operation.
    pub fn accepts_virtual_row_lease(&self, tree: &UiTree, lease: VirtualRowLease) -> bool {
        self.virtual_row_lease(tree, lease.occupant().node) == Some(lease)
    }

    /// Captures the current occupant owning an endpoint, such as an editor or drop target.
    pub fn virtual_row_lease_for_node(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<VirtualRowLease> {
        (tree.id() == self.tree_id() && self.is_live_node(node)).then_some(())?;
        std::iter::successors(Some(node), |&node| tree.parent(node))
            .find_map(|root| self.virtual_row_lease(tree, root))
    }

    /// Returns the business key of the current occupant of a retained row or cell root.
    pub fn virtual_item_key(
        &self,
        tree: &UiTree,
        root: NodeId,
    ) -> Option<&crate::patch::VirtualItemKey> {
        self.virtual_row(tree, root).map(|(_, _, key)| key)
    }

    /// Captures a key only if the row belongs to this provider generation.
    pub fn lease_virtual_row_key(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        adapter: &str,
        generation: u64,
    ) -> std::result::Result<Option<VirtualKeyLease>, VirtualAdapterError> {
        if self.virtual_row_lease(tree, root).is_none() {
            return Ok(None);
        }
        let bundle_row = self.virtual_row(tree, root);
        let Some((row_adapter, row_generation, key)) = bundle_row else {
            return Ok(None);
        };
        if row_adapter != adapter
            || row_generation != generation
            || self
                .requested_adapters()
                .get(adapter)
                .is_none_or(|snapshot| snapshot.generation() != generation)
        {
            return Ok(None);
        }
        self.lease_virtual_key(adapter, key.clone())
    }

    /// Resolves a row template in the declaring file's namespace. Qualified names resolve directly.
    pub fn resolve_entry_template(&self, id: NodeId, name: &str) -> Option<&str> {
        controller::resolve_bundle_row_template(self.module()?, self, id, name)
    }

    accessors! {
        /// Returns the compiled module, if the mount has source metadata.
        pub fn module(&self) -> Option<&Arc<CompiledModule>> = Some(&self.source_mount.as_ref()?.program);
        /// Returns the registered source namespace, if available.
        pub fn namespace(&self) -> Option<&MountId> = Some(&self.source_mount.as_ref()?.namespace);
        /// Returns the effective authored input role on a live node.
        pub fn input_seat_role(&self, node: NodeId) -> Option<&str> = { self.is_live_node(node).then_some(())?; self.input_role(node) };
        /// Returns the active authored value as an owned sample.
        pub fn active_prop(&self, store: &DataStore, id: NodeId, prop: &str) -> Option<UiValue> = {self.ensure_mounted(store).ok()?;self.active_property(store,id,prop).cloned()};
        /// The latest admitted GPU reservation.
        pub fn gpu_admission_budget(&self) -> GpuAdmissionBudget = self.sandbox_gpu_budget();
        /// Resolves an admitted host action by its public key.
        pub fn host_action(&self, name: &str) -> Option<ActionId> = self.action(self.bundle.action_descriptor(name)?.action_id);
        /// Returns the store path for a named extern.
        pub fn host_extern_path(&self, name: &str) -> Option<PathId> = self.extern_path_by_name(name);
        /// Returns the surface root supplying presentation and input preferences.
        pub fn presenting_surface(&self) -> NodeId = self.source_mount.as_ref().map_or(self.root(), |s| s.presentation_override.unwrap_or(s.surface));
        /// Returns the stateful instance in scope at an authored node, including projected slots.
        pub fn instance(&self, node: NodeId) -> Option<InstanceId> = {
            self.is_live_node(node).then_some(())?; self.instance_id(self.root_instance(), node)
        };
        /// Resolves a local declaration while the instance is live.
        pub fn local_path(&self, instance: InstanceId, name: &str) -> Option<PathId> = {
            self.instance_state_path(self.root_instance(), instance, None, name)
        };
        /// Resolves a module-level state or computed path in an authored node's source file.
        pub fn module_local_path(&self, store: &DataStore, node: NodeId, name: &str) -> Option<PathId> = {
            self.ensure_mounted(store).ok()?;
            self.is_live_node(node).then_some(())?;
            self.global_path(Some(self.bundle_source_module(Some(node))?), name, true)
        };
        /// Resolves a local declaration only for an instance owned by `template`.
        pub fn local_path_for(&self, template: &str, instance: InstanceId, name: &str) -> Option<PathId> = {
            self.instance_state_path(self.root_instance(), instance, Some(template), name)
        };
        /// Reads local state only for an instance owned by the named template.
        pub fn get_local_for<'a>(&self, store: &'a DataStore, template: &str, instance: InstanceId, name: &str) -> Option<&'a UiValue> = {
            self.ensure_mounted(store).ok()?;
            store.get(self.local_path_for(template, instance, name)?)
        };
        /// Writes local state only for an instance owned by the named template.
        #[must_use]
        pub fn set_local_for(&self, store: &mut DataStore, template: &str, instance: InstanceId, name: &str, value: UiValue) -> bool =
            self.ensure_mounted(store).is_ok()
                && self.local_path_for(template, instance, name).is_some_and(|path| self.write_local(store, path, value));
        /// Reads a live instance's local state from the owning store.
        pub fn get_local<'a>(&self, store: &'a DataStore, instance: InstanceId, name: &str) -> Option<&'a UiValue> = {
            self.ensure_mounted(store).ok()?;
            store.get(self.local_path(instance, name)?)
        };
        /// Writes local state to a live instance in the owning store.
        #[must_use]
        pub fn set_local(&self, store: &mut DataStore, instance: InstanceId, name: &str, value: UiValue) -> bool =
            self.ensure_mounted(store).is_ok()
                && self.local_path(instance, name).is_some_and(|path| self.write_local(store, path, value));
        fn write_local(&self, store: &mut DataStore, path: PathId, value: UiValue) -> bool = {
            if !self.accepts_row_write(path, &value) { return false; }
            store.set(path, value)
        };
        /// Returns the identity of the tree that owns the mount.
        pub fn tree_id(&self) -> TreeId = self.tree;
        /// Reports whether this mount tracks both structural and authored property changes.
        /// Direct bundles without property capture still report structural deltas.
        pub fn tracks_changes(&self, store: &DataStore) -> bool = {
            self.ensure_mounted(store).is_ok() && self.source_mount.as_ref().map_or(self.capture_properties, |source| {
                store.mount_changes(source.registration.token).is_some_and(|changes| changes.track_changes)
            })
        };
        /// Resolves the authored provenance of a mounted node.
        pub fn source_span(&self, id: NodeId) -> Option<Span> = {
            let key = self.node_source_key(id)?;
            self.module()?.source.compiled_node_span(key)
        };
        /// Resolves the write contract after template arguments and keyed row paths are projected.
        pub fn write_binding(&self, id: NodeId, property: &str) -> Option<fret_core::WriteBinding> = {
            self.node_write_binding(id, property)
        };
        /// The winning reactive declaration, independent of its evaluated value.
        /// For v1 bundles, returns a binding for a direct public Store read. Use
        /// [`Self::style_trace`] for the dependencies of other verified expressions.
        pub fn read_binding(&self, id: NodeId, property: &str) -> Option<PathId> = {
            self.public_binding_path(id, property)
        };
        /// Resolves the live deferred route used by input dispatch.
        pub fn event_route(&self, tree: &UiTree, id: NodeId, event: &EventKind) -> Option<crate::patch::EventRoute> = {
            if self.tree_id() != tree.id() || !self.is_live_node(id) {
                return None;
            }
            tree.authored_handler(id, event).map(crate::patch::EventRoute::Authored)
        };
        /// A request route must have a deliverable operation in the expanded handler.
        pub fn request_route(&self, tree: &UiTree, store: &DataStore, id: NodeId, event: &EventKind) -> Option<crate::patch::EventRoute> = {
            if !store.has_deliverable_event(tree, id, event) { return None; }
            self.event_route(tree, id, event)
        };
        /// Reports undeclared Rust attachments in node and sibling order on demand.
        pub fn check_ownership(&self, tree: &UiTree) -> impl Iterator<Item = MountOwnership> = {
            let nodes = self.tracked_nodes().map(|(node, _)| node);
            std::iter::once(self.root()).chain(nodes)
                .filter(move |&id| self.tree == tree.id() && !self.is_host_container(id))
                .flat_map(move |parent| tree.children(parent).iter().copied().filter_map(move |child|
                    (!self.owns_node(child)).then_some(MountOwnership { parent, child })))
        };
        pub(super) fn owns_node(&self, node: NodeId) -> bool = {
            self.node_index(node).is_some()
        };
        /// Returns the source of the last applicable authored declaration.
        pub fn property_source(&self, id: NodeId, property: &str) -> Option<Span> = {
            self.has_active_property(id, property).then_some(())?;
            self.source_span(id)
        };
    }
    /// Returns the authored decorative mode when `a11y` wins the hidden semantics slot.
    /// A later `aria_hidden` declaration takes precedence, including an explicit false.
    pub fn authored_decorative(&self, store: &DataStore, node: NodeId) -> Option<bool> {
        if !self.a11y_wins_hidden(node) {
            return None;
        }
        let UiValue::U64(mode) = self.active_prop(store, node, "a11y")? else {
            return None;
        };
        Some(mode == fret_loader::blake3_64(b"decorative"))
    }

    /// The last successful reload's correspondence and session decisions.
    pub fn reload_impact(&self) -> Option<&crate::patch::PatchImpactReport> {
        self.reload_impact.as_deref()
    }

    pub(super) fn bundle_source_module(&self, node: Option<NodeId>) -> Option<&str> {
        #[cfg(feature = "source")]
        {
            let key = match node {
                Some(node) => self.node_source_key(node)?,
                None => self.entry_source_key()?,
            };
            self.module()?
                .source
                .compilation
                .as_ref()?
                .node_sources
                .module(key)
        }
        #[cfg(not(feature = "source"))]
        {
            let _ = node;
            None
        }
    }
}
