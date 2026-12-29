use super::*;
use crate::patch::BundleHostBindings;
use crate::runtime::{
    BundleAction, BundleEntryPort, BundleError, BundleMountOptions, FretBundle,
    mount::{BundleReconcile, PreparedBundleUpdate, ReconcileAdmission, ReloadInputSeats},
};
use fret_loader::{EntryPortDesc, EntryPortKind, NominalTypeKind, blake3_64};
use std::collections::BTreeMap;

impl CompiledModule {
    /// Returns the verified v1 image associated with this compiled module.
    pub fn fretb_bytes(&self) -> Option<&[u8]> {
        self.bundle()?.as_fretb()
    }

    pub(in crate::patch) fn host_schema_pin(&self) -> Option<[u8; 16]> {
        self.bundle_bindings.as_ref()?.host_schema_hash
    }

    /// Resolves public host keys, read-only flags, and exact types from the verified App bus.
    pub fn public_bundle_externs(&self) -> Result<Vec<(&str, bool, u16)>> {
        let Some(bundle) = self.bundle() else {
            return Ok(Vec::new());
        };
        Ok(bundle
            .externs()
            .map_err(|error| invalid(Span::default(), error.to_string()))?
            .into_iter()
            .filter(|external| !external.is_secret())
            .map(|external| (external.name, external.is_read_only(), external.type_id))
            .collect())
    }

    /// Reflects the verified action table with available host keys and payload types.
    pub fn bundle_actions(&self) -> Vec<BundleAction<'_>> {
        let Some(bundle) = self.bundle() else {
            return Vec::new();
        };
        let names: BTreeMap<_, _> = self
            .bundle_binding_names("action", |bindings| &bindings.actions)
            .into_iter()
            .map(|name| (blake3_64(name.as_bytes()), name))
            .collect();
        let mut actions = bundle.actions();
        for action in &mut actions {
            action.name = names
                .get(&action.descriptor.key_hash)
                .copied()
                .or(action.name);
            if let Some(name) = action.name {
                action.payload_type = self.bundle_action_type(name);
            }
        }
        actions
    }

    /// Returns the bundle-local type of a named action payload.
    pub fn bundle_action_type(&self, name: &str) -> Option<u16> {
        #[cfg(feature = "source")]
        if let Some(ty) = self
            .source
            .compilation
            .as_ref()
            .and_then(|source| source.host_types.actions.get(name))
        {
            return Some(*ty);
        }
        self.bundle()?.action_type(name)
    }

    /// Looks up the public shape of a host bus type, with authored names when available.
    pub fn bundle_host_type(&self, ty: u16) -> Option<HostTypeView<'_>> {
        use fret_loader::*;

        let bundle = self.bundle()?;
        if bundle.taint(ty)? != TAINT_PUBLIC {
            return None;
        }
        self.binding_type(ty)
    }

    /// Includes secret wrappers for trusted schema generation. No values are exposed.
    pub fn binding_type(&self, ty: u16) -> Option<HostTypeView<'_>> {
        use fret_loader::*;
        let bundle = self.bundle()?;
        bundle.taint(ty)?;
        let base = ty & !NULLABLE_TYPE_BIT;
        let scalar = match base {
            TY_BOOL_ID => Some(crate::ValueKind::Bool),
            TY_INT_ID => Some(crate::ValueKind::I64),
            TY_U64_ID => Some(crate::ValueKind::U64),
            TY_NUMBER_ID | TY_RATIO_ID | TY_RATIO_SCALE_ID | TY_ANGLE_ID | TY_DURATION_ID => {
                Some(crate::ValueKind::F64)
            }
            TY_STRING_ID => Some(crate::ValueKind::Str),
            _ => None,
        };
        let kind = bundle.nominal_kind(base);
        let view = HostTypeView {
            nonnull: (ty != base).then_some(base),
            scalar,
            kind,
            bundle,
            base,
            record_fields: self
                .bundle_bindings
                .as_ref()
                .and_then(|bindings| bindings.record_fields.get(&base))
                .map(Vec::as_slice),
            element: if kind == Some(NominalTypeKind::List) {
                bundle.child_type(base, 0)
            } else {
                None
            },
            nominal: None,
        };
        #[cfg(feature = "source")]
        if let Some(ty) = self
            .source
            .compilation
            .as_ref()
            .and_then(|compilation| compilation.host_types.nominal.get(&base))
        {
            return Some(HostTypeView {
                nominal: Some((&ty.name, &ty.members)),
                ..view
            });
        }
        Some(view)
    }

    pub(crate) fn bundle_binding_names(
        &self,
        tag: &'static str,
        select: impl FnOnce(&BundleHostBindings) -> &[SmolStr],
    ) -> Vec<&str> {
        match &self.bundle_bindings {
            Some(bindings) => select(bindings).iter().map(SmolStr::as_str).collect(),
            None => self
                .source
                .declarations(tag)
                .filter_map(|node| node.name().ok())
                .collect(),
        }
    }
}

type HostMembers = [(String, Option<u16>)];

/// Public ABI shape and optional authored names of a type used by a preview host.
#[derive(Debug)]
pub struct HostTypeView<'a> {
    /// The underlying type ID when the input admits null.
    pub nonnull: Option<u16>,
    /// Storage kind for the scalar types supported by the host editor.
    pub scalar: Option<crate::ValueKind>,
    kind: Option<NominalTypeKind>,
    bundle: &'a FretBundle,
    base: u16,
    record_fields: Option<&'a [String]>,
    element: Option<u16>,
    nominal: Option<(&'a str, &'a HostMembers)>,
}

impl HostTypeView<'_> {
    /// Shape of a nominal type from the verified TypeTable.
    pub fn kind(&self) -> Option<NominalTypeKind> {
        self.kind
    }

    /// Number of children or enum cases in ABI ordinal order.
    pub fn child_count(&self) -> Option<u16> {
        self.bundle.child_count(self.base)
    }

    /// Type for a child or the payload of an enum case. Unit cases have no payload.
    pub fn child_type(&self, ordinal: u16) -> Option<u16> {
        self.bundle.child_type(self.base, ordinal)
    }

    /// Explicit field or case name supplied by the authoring toolchain or host.
    pub fn child_name(&self, ordinal: u16) -> Option<&str> {
        self.nominal
            .and_then(|(_, members)| members.get(ordinal as usize))
            .map(|(name, _)| name.as_str())
            .or_else(|| {
                self.record_fields?
                    .get(ordinal as usize)
                    .map(String::as_str)
            })
    }

    /// Returns the authored nominal type name, if non-empty.
    pub fn name(&self) -> Option<&str> {
        let (name, _) = self.nominal?;
        (!name.is_empty()).then_some(name)
    }

    /// Returns the enum name and cases in ABI tag order.
    pub fn cases(&self) -> Option<(&str, &HostMembers)> {
        (self.kind == Some(NominalTypeKind::Enum)).then_some(self.nominal?)
    }

    /// Returns the backing `List<T>` type ID when this nominal type is a `VirtualAdapter<T>`.
    pub fn virtual_adapter_list(&self) -> Option<u16> {
        let (name, members) = self.nominal?;
        if self.kind == Some(NominalTypeKind::Struct)
            && name == "VirtualAdapter"
            && members.len() == 2
            && members.iter().all(|(name, _)| name.is_empty())
        {
            members[0].1
        } else {
            None
        }
    }

    /// Returns the fields and whether they form an anonymous named payload.
    pub fn fields(&self) -> Option<(&HostMembers, bool)> {
        if self.kind != Some(NominalTypeKind::Struct) || self.virtual_adapter_list().is_some() {
            return None;
        }
        let (name, members) = self.nominal?;
        Some((members, name.is_empty()))
    }

    /// Iterates struct fields in ABI order. An unnamed or unavailable field yields `None`.
    pub fn struct_fields(&self) -> Option<impl ExactSizeIterator<Item = Option<(&str, u16)>> + '_> {
        if self.fields().is_none() && self.record_fields.is_none() {
            return None;
        }
        Some((0..self.child_count()?).map(|ordinal| {
            let name = self.child_name(ordinal).filter(|name| !name.is_empty())?;
            Some((name, self.child_type(ordinal)?))
        }))
    }

    /// Returns the homogeneous element type of a list.
    pub fn element(&self) -> Option<u16> {
        self.element
    }
}

impl MountedBlueprint {
    /// Selects the clock for future choreography edges in a live template instance.
    #[must_use]
    pub fn set_choreography_clock_domain(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        instance: InstanceId,
        name: &str,
        clock: fret_core::ClockDomain,
    ) -> bool {
        self.mounted_bundle.as_ref().is_some_and(|mount| {
            mount.set_choreography_clock_domain(
                tree,
                store,
                self.root_instance(),
                instance,
                name,
                clock,
            )
        })
    }
    pub(super) fn bundle_instance(&self, node: NodeId) -> Option<InstanceId> {
        self.is_live_node(node).then_some(())?;
        self.mounted_bundle
            .as_ref()?
            .instance_id(self.root_instance(), node)
    }

    pub(super) fn bundle_instance_state(
        &self,
        instance: InstanceId,
        template: Option<&str>,
        name: &str,
    ) -> Option<PathId> {
        self.mounted_bundle.as_ref()?.instance_state_path(
            self.root_instance(),
            instance,
            template,
            name,
        )
    }

    pub(super) fn bundle_module_state(&self, node: NodeId, name: &str) -> Option<PathId> {
        let mount = self.mounted_bundle.as_ref()?;
        mount.global_path(Some(self.bundle_source_module(Some(node))?), name, true)
    }

    pub(super) fn bundle_source_module(&self, node: Option<NodeId>) -> Option<&str> {
        #[cfg(feature = "source")]
        {
            let mount = self.mounted_bundle.as_ref()?;
            let key = match node {
                Some(node) => mount.node_source_key(node)?,
                None => mount.entry_source_key()?,
            };
            self.program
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

    /// Resolves the verified cue asset and optional haptic configured on a headless control.
    pub fn authored_cue(
        &self,
        store: &DataStore,
        node: NodeId,
    ) -> Option<fret_core::input::CueSpec> {
        self.mounted_bundle.as_ref()?.authored_cue(store, node)
    }

    pub(super) fn apply_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        replacement: Option<Arc<CompiledModule>>,
        reconcile: BundleReconcile<'_>,
        settle: Option<&mut PresenceSettlement<'_>>,
    ) -> Checked<FlushStats> {
        self.ensure_root(tree)?;
        let mut publication = store.begin_publication()?;
        let prepared = publication.prepare_mount(self.token, |store| {
            let derived = store.settle_on(Some(tree));
            let mut bundle = self.prepare_bundle_update(
                tree,
                store,
                replacement.as_deref(),
                BundleReconcile {
                    force: reconcile.force
                        || store
                            .mount_changes(self.token)
                            .is_some_and(|changes| changes.structural_dirty),
                    admission: ReconcileAdmission::Deferred,
                    ..reconcile
                },
            )?;
            let mut closing = SmallVec::new();
            if let Some(PreparedBundleUpdate::Structure(structure)) = &mut bundle {
                let mount = self
                    .mounted_bundle
                    .as_ref()
                    .ok_or_else(|| invalid(Span::default(), "bundle mount was retired"))?;
                mount
                    .admit_mount_reconciliation(
                        tree,
                        store,
                        structure,
                        ReconcileAdmission::Standalone,
                    )
                    .map_err(|error| {
                        let source = replacement
                            .as_ref()
                            .map_or_else(|| self.source(), |program| &program.source);
                        self.bundle_runtime_issue(source, &error)
                    })?;
                closing.extend_from_slice(structure.closing_layers());
            } else if let Some(mount) = &self.mounted_bundle {
                mount.collect_closing_layers(tree, store, &mut closing);
            }
            Ok((bundle, derived, closing))
        });
        let prepared = prepared.and_then(|plan| {
            publication.validate_gpu_reservations()?;
            Ok(plan)
        });
        let ((prepared, derived, closing), _) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                publication.reject_publication(tree);
                return Err(error);
            }
        };
        publication.start_projection(closing);
        let result = tree.defer_observer_invalidations(|tree| {
            if !tree.is_applying_layout_feedback() {
                let before = tree.frame_generation();
                tree.begin_mount_frame(None);
                if tree.frame_generation() != before {
                    self.reset_virtual_feedback_budget();
                }
            }
            publication.sync_tree_language(tree);
            publication.release_reserved_overlays(tree);
            if reconcile.reset {
                publication.cancel_mount_edits(tree, |node| self.bundle_nodes.contains(&node));
            }
            let presence =
                self.publish_bundle_update(tree, &mut publication, replacement, prepared)?;
            publication.commit_publication_inputs();
            if let Some(bundle) = &self.mounted_bundle {
                bundle.clear_consumed_bundle_changes(&publication);
            }
            let stats = publication
                .flush_bindings(tree, derived, Some(self.token))
                .0;
            if let Some(settle) = settle {
                settle(tree, &mut publication, self, &presence);
            }
            publication.settle_focus_requests(tree, Some(tree.interaction_root(self.root)));
            Ok(stats)
        });
        if result.is_ok() {
            publication.finish_publication(tree);
            tree.flush_observer_invalidations();
        } else {
            publication.reject_publication(tree);
        }
        result
    }

    pub(super) fn set_bundle_themes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        names: &[SmolStr],
    ) -> Result<()> {
        let mount = self
            .mounted_bundle
            .as_ref()
            .ok_or_else(|| invalid(Span::default(), "bundle mount was retired"))?;
        let hashes = crate::runtime::mount::row_pool::theme_hashes(names);
        for (name, &hash) in names.iter().zip(&hashes) {
            if !mount.has_bundle_theme(hash) {
                return Err(invalid(Span::default(), format!("unknown theme `{name}`")));
            }
        }
        if hashes.as_slice() != mount.inherited_themes() {
            self.apply_bundle(
                tree,
                store,
                None,
                BundleReconcile {
                    inherited_themes: Some(&hashes),
                    ..Default::default()
                },
                None,
            )?;
        }
        Ok(())
    }

    pub(super) fn mount_bundle(
        &mut self,
        bundle: &FretBundle,
        initial: InitialMount,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Checked<()> {
        let InitialMount {
            environment,
            input,
            materials,
            allow_incomplete_parameters,
        } = initial;
        let roles = input
            .as_ref()
            .map_or(&[][..], |(_, roles)| roles.as_slice());
        let seat = input.as_ref().map_or(SeatId::PRIMARY, |(seat, _)| *seat);
        let capture_properties = store
            .mount_changes(self.token)
            .is_some_and(|changes| changes.track_changes);
        let mounted = tree.defer_observer_invalidations(|tree| {
            let mut mounted = with_options(
                &self.program,
                store,
                BundleMountOptions {
                    environment,
                    input_roles: roles,
                    presentation_seat: seat,
                    virtual_adapters: Some(&self.virtual_adapters),
                    materials: &materials,
                    allow_incomplete_parameters,
                    capture_properties,
                    ..Default::default()
                },
                |store, options| {
                    store.with_event_action_checkpoint(|store| {
                        bundle
                            .mount_on_surface(
                                &self.template,
                                tree,
                                store,
                                options,
                                (self.surface != NodeId::default()).then_some(self.surface),
                            )
                            .map_err(|error| self.bundle_runtime_issue(self.source(), &error))
                    })
                },
            )?;
            self.root = mounted.root();
            store.set_mount_root(self.token, self.root);
            store.watch(self.token, mounted.structural_paths().collect());
            if self.surface == NodeId::default() {
                self.surface = self.root;
                store.publish_mount_surface(self.tree, self.token, self.root);
                if let Some(environment) = environment {
                    store.set_surface_environment(tree, self.root, environment);
                }
            }
            if let Some((seat, roles)) = &input {
                store.register_mount_input(tree, self.token, self.surface, *seat, roles);
            }
            mounted.bind_event_input(tree, store, self.token);
            mounted.changed_properties.clear();
            tree.set_command_scope_owner(self.root, Arc::downgrade(&self.lifetime));
            self.mounted_bundle = Some(Box::new(mounted));
            self.track_bundle_nodes(store);
            self.record_bundle_updates(store);
            if let Some(mount) = &mut self.mounted_bundle {
                mount.take_presence_changes();
            }
            Ok::<_, crate::sandbox::ValidationIssue>(())
        });
        tree.flush_observer_invalidations();
        mounted
    }

    pub(super) fn prepare_bundle_update(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        replacement: Option<&CompiledModule>,
        reconcile: BundleReconcile<'_>,
    ) -> Checked<Option<PreparedBundleUpdate>> {
        let roles = store.mount_input_role_stamps(self.token);
        let input = ReloadInputSeats {
            presentation: store.mount_presentation_seat_stamp(self.token),
            roles: &roles,
        };
        let reconcile = BundleReconcile {
            input_seats: Some(input),
            ..reconcile
        };
        let surface = store
            .mount_presentation_surface(self.token)
            .unwrap_or(self.surface);
        let mount = self
            .mounted_bundle
            .as_ref()
            .ok_or_else(|| invalid(Span::default(), "bundle mount was retired"))?;
        let environment = mount.presentation_environment(tree, store, surface);
        let sandbox = match replacement {
            Some(next) => Sandbox::for_reload(mount.sandbox(), next.sandbox.as_ref())?,
            None => None,
        };
        let replacement = replacement.filter(|replacement| {
            mount.sandbox() != sandbox.as_ref()
                || self.program.fretb_bytes() != replacement.fretb_bytes()
                || replacement
                    .bundle()
                    .is_none_or(|image| !mount.same_global_provenance(image))
                || self.program.bundle_bindings != replacement.bundle_bindings
                || self.program.bundle_row_templates != replacement.bundle_row_templates
                || self.program.internal_row_entries != replacement.internal_row_entries
                || self.program.custom_tags.len() != replacement.custom_tags.len()
                || !self
                    .program
                    .custom_tags
                    .iter()
                    .zip(&replacement.custom_tags)
                    .all(|(old, new)| old.is_compatible_with(new))
        });
        if let Some(replacement) = replacement {
            if let Some(sandbox) = &sandbox {
                sandbox.validate_module(replacement, store)?;
            }
            let roles = input.roles();
            let materials: Vec<_> = mount.material_bindings().cloned().collect();
            let bundle = replacement
                .bundle
                .as_ref()
                .ok_or_else(|| invalid(Span::default(), "replacement bundle is unavailable"))?;
            with_options(
                replacement,
                store,
                BundleMountOptions {
                    environment,
                    inherited_row_themes: mount.inherited_themes(),
                    input_roles: &roles,
                    presentation_seat: input.presentation.0,
                    virtual_adapters: Some(&self.virtual_adapters),
                    materials: &materials,
                    allow_incomplete_parameters: mount.allows_incomplete_parameters(),
                    capture_properties: store
                        .mount_changes(self.token)
                        .is_some_and(|changes| changes.track_changes),
                    ..Default::default()
                },
                |store, options| {
                    mount.prepare_replacement(
                        bundle,
                        &self.template,
                        tree,
                        store,
                        options,
                        reconcile,
                    )
                },
            )
            .map(Some)
            .map_err(|error| self.bundle_runtime_issue(&replacement.source, &error))
        } else {
            let prepared = mount
                .prepare_bundle_structure(
                    tree,
                    store,
                    self.virtual_dirty.then_some(&self.virtual_adapters),
                    environment,
                    reconcile,
                )
                .map_err(|error| self.bundle_runtime_issue(self.source(), &error))?;
            if prepared.is_none() {
                mount
                    .admit_sandbox_surface(tree, store, surface, environment)
                    .map_err(|error| self.bundle_runtime_issue(self.source(), &error))?;
            }
            Ok(prepared)
        }
    }

    pub(super) fn track_bundle_nodes(&mut self, store: &mut DataStore) {
        if let Some(mount) = &self.mounted_bundle {
            for (id, host_slot) in mount.tracked_nodes() {
                if self.bundle_nodes.insert(id) {
                    store.track_mount_node(self.token, id, host_slot);
                }
            }
        }
    }

    fn prune_bundle_nodes(&mut self, store: &mut DataStore) {
        let live: FxHashSet<_> = self
            .mounted_bundle
            .iter()
            .flat_map(|mount| mount.tracked_nodes().map(|(node, _)| node))
            .collect();
        self.bundle_nodes.retain(|&id| {
            if live.contains(&id) {
                return true;
            }
            store.untrack_mount_node(self.token, id);
            if let Some(changes) = store.mount_changes_mut(self.token) {
                changes.forget_node(id);
            }
            false
        });
    }

    pub(super) fn record_bundle_updates(&mut self, store: &mut DataStore) {
        let Some((mount, changes)) = self
            .mounted_bundle
            .as_mut()
            .zip(store.mount_changes_mut(self.token))
        else {
            return;
        };
        let (spawned, removed, removed_host_attachments) = mount.take_control_membership();
        if changes.track_changes {
            if mount.has_structure_changes() {
                let structure = mount.take_structure_changes();
                changes.authored_structure.merge(structure);
            }
        } else {
            mount.clear_structure_changes();
        }
        for id in removed {
            changes.parts_changed.remove(&id);
            let had_host_children = removed_host_attachments.contains(&id);
            if !had_host_children
                && changes.pending.get(&id) == Some(&Change::Spawned { observed: false })
            {
                changes.authored_structure.cancel_unpublished_removal(id);
            }
            changes.record_removal(id, had_host_children);
        }
        for id in spawned.into_keys() {
            if changes.pending.get(&id) == Some(&Change::Removed) {
                changes.pending.remove(&id);
                changes.part_changed(id);
                changes.sessions_reset.insert(id);
            } else {
                changes.record(id, Change::Spawned { observed: false });
            }
        }
        for id in mount.changed_properties.drain() {
            changes.changed(id);
        }
        if !mount.changed_parts.is_empty() {
            for id in std::mem::take(&mut mount.changed_parts) {
                if changes.track_changes
                    && !matches!(changes.pending.get(&id), Some(Change::Spawned { .. }))
                {
                    changes.parts_changed.insert(id);
                }
            }
        }
        if !mount.reset_sessions.is_empty() {
            for id in std::mem::take(&mut mount.reset_sessions) {
                if changes.track_changes
                    && !matches!(changes.pending.get(&id), Some(Change::Spawned { .. }))
                {
                    changes.sessions_reset.insert(id);
                }
            }
        }
    }

    /// Publishes bindings resumed when a controller reactivates a panel or reverses an exit.
    #[doc(hidden)]
    pub fn publish_resumed_bindings(&mut self, tree: &mut UiTree, store: &mut DataStore) -> bool {
        if self.check_owner(tree, store).is_err() || self.ensure_mounted(store).is_err() {
            return false;
        }
        let Some(mount) = &mut self.mounted_bundle else {
            return false;
        };
        if !mount.needs_resumption(tree, store) {
            return false;
        }
        self.bundle_projection_error = mount.flush_projection(tree, store).err();
        self.record_bundle_updates(store);
        true
    }

    /// Publishes style resumed by an admitted controller change.
    #[doc(hidden)]
    pub fn commit_resumed_bindings(&mut self, tree: &mut UiTree, store: &mut DataStore) -> bool {
        if self.ensure_mounted(store).is_err()
            || !self
                .mounted_bundle
                .as_mut()
                .is_some_and(|mount| mount.commit_resumed_bindings(tree, store))
        {
            return false;
        }
        self.record_bundle_updates(store);
        true
    }

    /// Returns the most recent bundle projection failure, if any.
    pub fn bundle_projection_error(&self) -> Option<&BundleError> {
        self.bundle_projection_error.as_ref()
    }

    /// Resolve a live node against the current source revision, when available.
    pub fn node_debug_origin(&self, node: NodeId) -> Option<crate::NodeDebugOrigin<'_>> {
        self.mounted_bundle()?.node_debug_origin(node)
    }

    /// The retained binary mount for runtime inspection, if still live.
    pub fn mounted_bundle(&self) -> Option<&MountedBundle> {
        self.mounted_bundle.as_deref()
    }

    /// The host ABI fingerprint of the mounted image, if still live.
    pub fn host_schema_hash(&self) -> Option<[u8; 16]> {
        self.mounted_bundle().map(MountedBundle::host_schema_hash)
    }

    /// Names and type information for the mounted entry's ABI ports.
    pub fn reflected_entry_ports(
        &self,
    ) -> std::result::Result<Vec<BundleEntryPort<'_>>, BundleError> {
        self.mounted_bundle()
            .map_or_else(|| Ok(Vec::new()), MountedBundle::reflected_entry_ports)
    }

    /// Returns the parameters, events, and outputs declared by the mounted entry component.
    pub fn entry_ports(&self) -> &[EntryPortDesc] {
        self.mounted_bundle
            .as_ref()
            .map_or(&[], |mount| mount.entry_ports())
    }

    /// Looks up an entry port by its authored name and direction.
    pub fn entry_port(&self, name: &str, kind: EntryPortKind) -> Option<EntryPortDesc> {
        let hash = blake3_64(name.as_bytes());
        self.entry_ports()
            .iter()
            .copied()
            .find(|port| port.port_name_hash == hash && port.port_kind == kind)
    }

    /// Reads the last projected value of a named entry output.
    pub fn output(&self, name: &str) -> Option<&UiValue> {
        let port = self.entry_port(name, EntryPortKind::Out)?;
        self.mounted_bundle.as_ref()?.output(port.port_id)
    }

    /// Returns the host action ID bound to the named action.
    pub fn host_action(&self, name: &str) -> Option<ActionId> {
        let desc = self.program.action_descriptor(name)?;
        self.mounted_bundle.as_ref()?.action(desc.action_id)
    }

    /// Returns the data path actually bound to this host extern key.
    pub fn host_extern_path(&self, name: &str) -> Option<PathId> {
        self.mounted_bundle.as_ref()?.extern_path_by_name(name)
    }

    pub(super) fn publish_bundle_update(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        replacement: Option<Arc<CompiledModule>>,
        prepared: Option<PreparedBundleUpdate>,
    ) -> Checked<SmallVec<[NodeId; 4]>> {
        let root_instance = self.root_instance();
        let mount = self
            .mounted_bundle
            .as_mut()
            .ok_or_else(|| invalid(Span::default(), "mount has retired"))?;
        let impact = replacement.as_ref().map(|next| {
            crate::runtime::mount::ReloadImpact::prepare(
                mount,
                prepared.as_ref(),
                tree,
                store,
                Some(root_instance),
                |key| self.program.source.compiled_node_span(key),
                |key| next.source.compiled_node_span(key),
            )
        });
        let generation = mount.structure_generation();
        mount.update_input_seats(
            tree,
            store.mount_presentation_seat_stamp(self.token),
            store.mount_input_role_stamps(self.token),
        );
        let surface = store
            .mount_presentation_surface(self.token)
            .unwrap_or(self.surface);
        tree.begin_style_reconciliation();
        mount.sync_surface_environment(tree, store, surface);
        if replacement.is_some() && prepared.is_none() {
            mount.retire_positional_drags(tree);
        }
        self.bundle_projection_error = match prepared {
            Some(PreparedBundleUpdate::Structure(plan)) => {
                mount.flush_admitted(tree, store, Some(*plan))
            }
            Some(PreparedBundleUpdate::Presentation(plan)) => {
                mount.publish_presentation_reload(plan, tree, store)
            }
            Some(PreparedBundleUpdate::Window(plan)) => mount.publish_virtual_update_with_adapters(
                tree,
                store,
                &self.virtual_adapters,
                plan,
            ),
            Some(PreparedBundleUpdate::Themes(plan)) => {
                mount.publish_theme_update(tree, store, plan)
            }
            None => mount.flush_admitted(tree, store, None),
        }
        .err();
        tree.end_style_reconciliation();
        if let Some(error) = &self.bundle_projection_error {
            let source = replacement
                .as_ref()
                .map_or_else(|| self.source(), |program| &program.source);
            return Err(self.bundle_runtime_issue(source, error));
        }
        self.virtual_dirty = false;
        if let Some(changes) = store.mount_changes_mut(self.token) {
            changes.structural_dirty = false;
        }
        mount.publish_sandbox_surface(store, tree, surface);
        if let Some(program) = replacement {
            if let Some(bundle) = program.bundle() {
                mount.refresh_source_metadata(bundle, tree);
            }
            self.program = program;
        }
        let presence = mount.take_presence_changes();
        let changed = generation != mount.structure_generation();
        if changed {
            mount.bind_event_input(tree, store, self.token);
            store.watch(self.token, mount.structural_paths().collect());
        }
        if let Some(impact) = impact {
            self.reload_impact = Some(impact.finish(mount, tree, store));
        }
        if changed {
            self.prune_bundle_nodes(store);
            self.track_bundle_nodes(store);
        }
        self.record_bundle_updates(store);
        Ok(presence)
    }

    pub(super) fn unmount_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> MountDelta {
        let Some(mount) = self.mounted_bundle.take() else {
            return MountDelta::default();
        };
        let root = std::mem::take(&mut self.root);
        store.preserve_unmount_edits(tree, self.token);
        self.bundle_projection_error = mount.unmount(tree, store).err();
        for node in self.bundle_nodes.drain() {
            let host_container = store.untrack_mount_node(self.token, node);
            if let Some(changes) = store.mount_changes_mut(self.token) {
                changes.remove(node, host_container);
            }
        }
        let delta = store
            .remove_mount(self.token)
            .map_or_else(MountDelta::default, |mut changes| changes.take_delta());
        if root == self.surface {
            store.remove_surface_environment(self.tree, root);
        }
        delta
    }

    pub(super) fn bundle_error(&self, error: impl std::fmt::Display) -> crate::BlueprintError {
        self.bundle_source_error(self.source(), error)
    }

    fn bundle_runtime_error(
        &self,
        source: &UiBlueprint,
        error: &BundleError,
    ) -> crate::BlueprintError {
        if let BundleError::ControlPart(error) = error {
            return source.attach_error_source((*error).into());
        }
        if let BundleError::ControlProperty { site, .. } = error
            && let Some(span) = source.compiled_node_span(*site)
        {
            return source.attach_error_source(invalid(span, error.to_string()));
        }
        let mut diagnostic = self.bundle_source_error(source, error);
        if matches!(error, BundleError::UnknownInputSeatRole) {
            diagnostic.kind = ValidationKind::UnknownInputSeatRole;
        }
        diagnostic
    }

    pub(super) fn bundle_runtime_issue(
        &self,
        source: &UiBlueprint,
        error: &BundleError,
    ) -> ValidationIssue {
        match error {
            BundleError::Sandbox(issue) => issue.clone(),
            _ => self.bundle_runtime_error(source, error).into(),
        }
    }

    pub(super) fn bundle_source_error(
        &self,
        source: &UiBlueprint,
        error: impl std::fmt::Display,
    ) -> crate::BlueprintError {
        let span = source
            .declarations("component")
            .find(|node| node.name().ok() == Some(self.template.as_str()))
            .map_or(Span::default(), |node| node.span);
        source.attach_error_source(invalid(span, error.to_string()))
    }
}

pub(super) fn with_options<T>(
    program: &CompiledModule,
    store: &mut DataStore,
    options: BundleMountOptions<'_>,
    run: impl FnOnce(&mut DataStore, BundleMountOptions<'_>) -> T,
) -> T {
    let bus = program.bundle().and_then(|bundle| bundle.host_bus());
    let mut extern_paths = Vec::new();
    for name in program.bundle_binding_names("extern", |bindings| &bindings.externs) {
        if let Some(path) = store.find_path(name) {
            extern_paths.push(path);
            continue;
        }
        let Some(bus) = bus else {
            continue;
        };
        let hash = fret_loader::blake3_64(name.as_bytes());
        let Some(descriptor) = (0..bus.header.extern_count as usize)
            .find_map(|index| bus.extern_slot(index).filter(|desc| desc.key_hash == hash))
        else {
            continue;
        };
        let is_secret = descriptor.flags
            & (fret_loader::EXTERN_FLAG_IS_OUTER_SECRET | fret_loader::EXTERN_FLAG_CONTAINS_SECRET)
            != 0;
        if is_secret {
            continue;
        }
        let read_only = descriptor.flags & fret_loader::EXTERN_FLAG_READONLY != 0;
        if let Some(sandbox) = program.sandbox.as_ref()
            && sandbox
                .access(
                    store,
                    name,
                    crate::PathOrigin::Host,
                    !read_only,
                    crate::SourceSpan::default(),
                )
                .is_err()
        {
            continue;
        }
        extern_paths.push(store.path(name));
    }
    let bindings = program.bundle_bindings.as_ref();
    let fields: Vec<_> = bindings
        .into_iter()
        .flat_map(|bindings| &bindings.record_fields)
        .map(|(&ty, names)| (ty, names.iter().map(String::as_str).collect::<Vec<_>>()))
        .collect();
    #[cfg(feature = "source")]
    let fields: Vec<_> = fields
        .into_iter()
        .chain(
            program
                .source
                .compilation
                .as_ref()
                .into_iter()
                .flat_map(|compiled| &compiled.host_types.nominal)
                .filter(|(_, ty)| ty.kind == NominalTypeKind::Struct)
                .map(|(&id, ty)| {
                    (
                        id,
                        ty.members.iter().map(|(name, _)| name.as_str()).collect(),
                    )
                }),
        )
        .collect();
    let record_fields: Vec<_> = fields
        .iter()
        .map(|(id, fields)| (*id, fields.as_slice()))
        .collect();
    let icons = if !options.icons.is_empty() {
        options.icons
    } else if !program.bundle_icons.is_empty() {
        program.bundle_icons.as_ref()
    } else {
        #[cfg(feature = "source")]
        {
            program
                .source
                .compilation
                .as_ref()
                .map_or(&[][..], |compiled| compiled.icons.as_ref())
        }
        #[cfg(not(feature = "source"))]
        {
            &[][..]
        }
    };
    run(
        store,
        BundleMountOptions {
            extern_paths: &extern_paths,
            actions: &program.bundle_binding_names("action", |bindings| &bindings.actions),
            schema_names: &program
                .bundle_binding_names("tokens", |bindings| &bindings.token_schemas),
            tags: program.custom_tags(),
            record_fields: &record_fields,
            host_schema_hash: options
                .host_schema_hash
                .or_else(|| program.host_schema_pin()),
            icons,
            sandbox: options.sandbox.or_else(|| {
                program
                    .sandbox
                    .as_ref()
                    .map(|sandbox| sandbox.policy.as_ref())
            }),
            namespace: options
                .namespace
                .or_else(|| program.sandbox.as_ref().map(|sandbox| &sandbox.namespace)),
            ..options
        },
    )
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    use fret_render::Color;

    #[test]
    fn inherited_paint_themes_visit_only_changed_token_readers() {
        let source = r##"@fret(1)
tokens Ink { primary: Color = #000000; secondary: Color = #888888 }
tokens Other { ink: Color = #00ff00 }
tokens Structure { shown: Bool = false }
theme pale for Ink { primary = #ffffff }
theme local for Ink { primary = #ff0000 }
theme reveal for Structure { shown = true }
skin InkBase { bg: $Ink.primary }
skin InkDerived { ...InkBase }
export component Main() {
    col {
        row { frame &direct(bg: $Ink.primary); frame &skin_reader(skin: InkDerived) }
        row { frame &same_schema(bg: $Ink.secondary); frame &other(bg: $Other.ink) }
        row @theme(apply: local) { frame &masked(bg: $Ink.primary) }
        row { if $Structure.shown { frame &revealed } }
    }
}
"##;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut view = crate::parse_blueprint(source)
            .unwrap()
            .compile(&[])
            .unwrap()
            .mount(&mut tree, &mut store, "Main", MountOptions::default())
            .unwrap();
        view.flush(&mut tree, &mut store).unwrap();
        let generation = view.mounted_bundle.as_ref().unwrap().structure_generation();
        let nodes = ["direct", "skin_reader", "same_schema", "other", "masked"]
            .map(|name| view.named_node(name).unwrap());

        for (theme, ink) in [
            (Some("pale"), Color::WHITE),
            (None, Color::BLACK),
            (Some("pale"), Color::WHITE),
        ] {
            view.set_themes(&mut tree, &mut store, theme.map(SmolStr::new))
                .unwrap();
            let bundle = view.mounted_bundle.as_ref().unwrap();
            assert_eq!(bundle.structure_generation(), generation);
            assert_eq!(bundle.last_flush_node_count(), 2);
            assert_eq!(
                nodes.map(|node| tree.style(node).unwrap().background),
                [
                    ink,
                    ink,
                    Color::from_hex("#888888").unwrap(),
                    Color::from_hex("#00ff00").unwrap(),
                    Color::from_hex("#ff0000").unwrap(),
                ]
            );
            assert_eq!(view.named_node("revealed"), None);
        }

        view.set_themes(&mut tree, &mut store, ["pale".into(), "reveal".into()])
            .unwrap();
        assert!(view.named_node("revealed").is_some());
        assert_ne!(
            view.mounted_bundle.as_ref().unwrap().structure_generation(),
            generation
        );
        assert_eq!(view.named_node("direct"), Some(nodes[0]));
    }

    #[test]
    fn theme_and_environment_changes_snap_color_transitions_while_hover_still_animates() {
        use crate::{ColorScheme, SurfaceEnvironment};
        use fret_core::{PseudoState, layout::ViewportMetrics};

        let source = r##"@fret(1)
extern readonly mode: String = "app.mode"
tokens Palette {
    bg: Color = #ffffff
    hover: Color = #e5e5e5
}
theme dark_palette for Palette {
    bg = #101014
    hover = #282832
}
skin InteractiveSurface {
    bg: $Palette.bg
    @transition(prop: .bg, duration: 150ms, curve: .ease_out)
    when .hover { bg: $Palette.hover }
}
export component Main() {
    col @theme(apply: mode == "dark" ? dark_palette : null) {
        frame &surface(skin: InteractiveSurface)
        frame &env_box(
            bg: $env.color_scheme == .dark ? #111116 : #fafafa,
        ) @transition(prop: .bg, duration: 150ms, curve: .ease_out)
    }
}
"##;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mode_path = store.path("app.mode");
        let _ = store.set(mode_path, "light".into());
        let mut light_env = SurfaceEnvironment::new(ViewportMetrics::new([800.0, 600.0]), 1.0, 1.0);
        light_env.color_scheme = Some(ColorScheme::Light);
        let mut view = crate::parse_blueprint(source)
            .unwrap()
            .compile(&[])
            .unwrap()
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    environment: crate::patch::EnvironmentScope::Initial(light_env),
                    ..Default::default()
                },
            )
            .unwrap();
        let root = view.root();
        store.set_surface_environment(&tree, root, light_env);
        view.flush(&mut tree, &mut store).unwrap();
        let _ = tree.tick_animations(0.016);

        let surface = view.named_node("surface").unwrap();
        let env_box = view.named_node("env_box").unwrap();
        assert_eq!(tree.style(surface).unwrap().background, Color::WHITE);
        assert_eq!(
            tree.style(env_box).unwrap().background,
            Color::from_hex("#fafafa").unwrap()
        );
        assert!(!tree.has_active_animations());

        // 1. Switching @theme via store snaps `surface` immediately to dark with 0 active color transitions.
        let _ = store.set(mode_path, "dark".into());
        view.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(surface).unwrap().background,
            Color::from_hex("#101014").unwrap(),
            "@theme switch must snap bg atomically"
        );
        assert!(
            !tree.has_active_animations(),
            "@theme switch must not start a bg color transition"
        );
        let _ = tree.tick_animations(0.016);

        // 2. Switching SurfaceEnvironment.color_scheme snaps `env_box` immediately with 0 active transitions.
        let mut dark_env = light_env;
        dark_env.color_scheme = Some(ColorScheme::Dark);
        store.set_surface_environment(&tree, root, dark_env);
        view.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(env_box).unwrap().background,
            Color::from_hex("#111116").unwrap(),
            "SurfaceEnvironment.color_scheme switch must snap bg atomically"
        );
        assert!(
            !tree.has_active_animations(),
            "SurfaceEnvironment.color_scheme switch must not start a bg color transition"
        );
        let _ = tree.tick_animations(0.016);

        // 3. Hovering within the SAME theme generation still transitions smoothly!
        tree.set_pseudo_state(surface, PseudoState::HOVERED, true);
        view.flush(&mut tree, &mut store).unwrap();
        assert!(
            tree.has_active_animations(),
            "hover within same theme must transition smoothly"
        );
        assert_eq!(
            tree.style(surface).unwrap().background,
            Color::from_hex("#101014").unwrap(),
            "hover transition starts from current dark bg before ticking"
        );
    }

    #[test]
    fn same_frame_theme_switch_with_container_feedback_and_shared_tree_mounts_snap_then_hover_animates()
     {
        use crate::frame::{SurfaceFrame, SurfaceFrameInput};
        use fret_core::{
            PseudoState, layout::ViewportMetrics, paint::PaintCache, text::TextLayoutCache,
        };
        use fret_render::DrawList;

        // 1. Same-frame theme switch + container.w breakpoint layout feedback via SurfaceFrame::step:
        //    the container-feedback re-projection MUST still see the theme snap barrier!
        let responsive = r##"@fret(1)
extern readonly dark_mode: Bool = "app.dark"
tokens Palette {
    wide_bg: Color = #ffffff
    narrow_bg: Color = #eeeeee
    hover_bg: Color = #cccccc
}
theme dark for Palette {
    wide_bg = #101014
    narrow_bg = #1c1c24
    hover_bg = #2c2c38
}
skin PanelSkin {
    bg: $Palette.wide_bg
    @transition(prop: .bg, duration: 200ms, curve: .linear)
    when .hover { bg: $Palette.hover_bg }
}
export component Main() {
    col(w: 100vw, h: 100vh) @container(axis: .inline) @theme(apply: dark_mode ? dark : null) {
        frame &panel(skin: PanelSkin, w: 100%, h: 80px) {
            when container.w < 500dp { bg: $Palette.narrow_bg }
            when .hover { bg: $Palette.hover_bg }
        }
    }
}
"##;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let dark_path = store.path("app.dark");
        let _ = store.set(dark_path, false.into());
        let mut view = crate::parse_blueprint(responsive)
            .unwrap()
            .compile(&[])
            .unwrap()
            .mount(&mut tree, &mut store, "Main", MountOptions::default())
            .unwrap();
        let root = view.root();
        let mut text = TextLayoutCache::new();
        let mut paint_cache = PaintCache::new();
        let mut draw_list = DrawList::new();
        SurfaceFrame {
            tree: &mut tree,
            store: &mut store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        }
        .step(
            SurfaceFrameInput::new(root, ViewportMetrics::new([800.0, 400.0]), 1.0, 0.016),
            [&mut view],
            |_| {},
        )
        .unwrap();
        let panel = view.named_node("panel").unwrap();
        assert_eq!(tree.bounds(root).unwrap().width, 800.0);
        assert_eq!(tree.style(panel).unwrap().background, Color::WHITE);

        // Simultaneously switch theme to dark AND resize viewport < 500dp so container feedback
        // re-evaluates `when container.w < 500dp { bg: $Palette.narrow_bg }` AFTER advance_frame!
        let _ = store.set(dark_path, true.into());
        SurfaceFrame {
            tree: &mut tree,
            store: &mut store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        }
        .step(
            SurfaceFrameInput::new(root, ViewportMetrics::new([400.0, 400.0]), 1.0, 0.016),
            [&mut view],
            |_| {},
        )
        .unwrap();
        assert_eq!(tree.bounds(root).unwrap().width, 400.0);
        assert_eq!(
            tree.style(panel).unwrap().background,
            Color::from_hex("#1c1c24").unwrap(),
            "same-frame theme switch + container.w feedback must snap atomically to dark narrow_bg"
        );
        assert!(
            !tree.has_active_animations(),
            "same-frame theme switch + container.w feedback must leave zero active bg transitions"
        );

        // Next independent hover transitions smoothly!
        tree.set_pseudo_state(panel, PseudoState::HOVERED, true);
        view.flush(&mut tree, &mut store).unwrap();
        assert!(
            tree.has_active_animations(),
            "hover after theme+container feedback frame must animate smoothly"
        );

        // 2. Two mounts sharing one UiTree flushed together via `store.flush_mounts`:
        //    Mount A must not clear Mount B's appearance snap barrier prematurely!
        let dual_src = r##"@fret(1)
tokens Palette { bg: Color = #ffffff }
theme dark for Palette { bg = #111118 }
export component Pane() {
    frame &box(bg: $env.color_scheme == .dark ? #111118 : #ffffff)
        @transition(prop: .bg, duration: 200ms, curve: .linear)
}
"##;
        let (mut tree2, mut store2) = (UiTree::new(), DataStore::new());
        let mut light_env =
            crate::SurfaceEnvironment::new(ViewportMetrics::new([800.0, 600.0]), 1.0, 1.0);
        light_env.color_scheme = Some(crate::ColorScheme::Light);
        let module = crate::parse_blueprint(dual_src)
            .unwrap()
            .compile(&[])
            .unwrap();
        let mut mount_a = module
            .mount(
                &mut tree2,
                &mut store2,
                "Pane",
                MountOptions {
                    environment: crate::patch::EnvironmentScope::Initial(light_env),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut mount_b = module
            .mount(
                &mut tree2,
                &mut store2,
                "Pane",
                MountOptions {
                    environment: crate::patch::EnvironmentScope::Initial(light_env),
                    ..Default::default()
                },
            )
            .unwrap();
        store2.set_surface_environment(&tree2, mount_a.root(), light_env);
        store2.set_surface_environment(&tree2, mount_b.root(), light_env);
        let box_a = mount_a.named_node("box").unwrap();
        let box_b = mount_b.named_node("box").unwrap();
        store2
            .flush_mounts(&mut tree2, [&mut mount_a, &mut mount_b])
            .unwrap();
        assert_eq!(tree2.style(box_a).unwrap().background, Color::WHITE);
        assert_eq!(tree2.style(box_b).unwrap().background, Color::WHITE);

        let mut dark_env = light_env;
        dark_env.color_scheme = Some(crate::ColorScheme::Dark);
        store2.set_surface_environment(&tree2, mount_a.root(), dark_env);
        store2.set_surface_environment(&tree2, mount_b.root(), dark_env);
        store2
            .flush_mounts(&mut tree2, [&mut mount_a, &mut mount_b])
            .unwrap();
        let expected_dark = Color::from_hex("#111118").unwrap();
        assert_eq!(tree2.style(box_a).unwrap().background, expected_dark);
        assert_eq!(
            tree2.style(box_b).unwrap().background,
            expected_dark,
            "second mount sharing UiTree must also snap cleanly in shared flush_mounts batch"
        );
        assert!(!tree2.has_active_animations());
    }

    #[test]
    fn cold_mount_and_direct_reload_leave_no_dangling_snap_barriers_for_first_hover() {
        use fret_core::PseudoState;

        let source = r##"@fret(1)
tokens Palette {
    bg: Color = #ffffff
    hover: Color = #3366ff
}
theme dark for Palette {
    bg = #101014
    hover = #4488ff
}
skin HoverCard {
    bg: $Palette.bg
    @transition(prop: .bg, duration: 200ms, curve: .linear)
    when .hover { bg: $Palette.hover }
}
export component Main() {
    col @theme(apply: dark) {
        frame &card(skin: HoverCard)
    }
}
"##;
        // 1. Cold mount with 0 idle ticks: very first hover MUST transition smoothly!
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let compiled = crate::parse_blueprint(source)
            .unwrap()
            .compile(&[])
            .unwrap();
        let bundle = compiled.bundle().unwrap();
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
            .unwrap();
        let card = mount.named_node("card").unwrap();
        assert_eq!(
            tree.style(card).unwrap().background,
            Color::from_hex("#101014").unwrap()
        );
        tree.set_pseudo_state(card, PseudoState::HOVERED, true);
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(
            tree.has_active_animations(),
            "cold mount with @theme must not leave dangling appearance snap barrier swallowing first hover"
        );
        let _ = tree.tick_animations(0.3);
        tree.set_pseudo_state(card, PseudoState::HOVERED, false);
        mount.flush(&mut tree, &mut store).unwrap();
        let _ = tree.tick_animations(0.3);

        // 2. Direct `MountedBundle::reload` with 0 idle ticks: next hover MUST transition smoothly!
        let reloaded = crate::parse_blueprint(source)
            .unwrap()
            .compile(&[])
            .unwrap();
        let reloaded_bundle = reloaded.bundle().unwrap();
        mount
            .reload(
                reloaded_bundle,
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default(),
            )
            .unwrap();
        let card = mount.named_node("card").unwrap();
        tree.set_pseudo_state(card, PseudoState::HOVERED, true);
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(
            tree.has_active_animations(),
            "direct MountedBundle::reload must not leave dangling appearance snap barrier swallowing first hover"
        );
    }

    #[test]
    fn inherited_set_themes_and_initial_environment_injection_snap_on_frame_zero() {
        use crate::{ColorScheme, SurfaceEnvironment};
        use fret_core::layout::ViewportMetrics;

        // 1. Inherited theme switch via `MountedBlueprint::set_themes` snaps immediately!
        let theme_src = r##"@fret(1)
tokens Palette { bg: Color = #ffffff }
theme night for Palette { bg = #0d1117 }
export component Main() {
    frame &box(bg: $Palette.bg) @transition(prop: .bg, duration: 200ms, curve: .linear)
}
"##;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut view = crate::parse_blueprint(theme_src)
            .unwrap()
            .compile(&[])
            .unwrap()
            .mount(&mut tree, &mut store, "Main", MountOptions::default())
            .unwrap();
        let node = view.named_node("box").unwrap();
        assert_eq!(tree.style(node).unwrap().background, Color::WHITE);
        view.set_themes(&mut tree, &mut store, [SmolStr::new("night")])
            .unwrap();
        assert_eq!(
            tree.style(node).unwrap().background,
            Color::from_hex("#0d1117").unwrap(),
            "MountedBlueprint::set_themes must snap color transition immediately"
        );
        assert!(!tree.has_active_animations());

        // 2. Initial environment injection (`None -> Some(high_contrast: true)`) snaps on frame 0!
        let env_src = r##"@fret(1)
skin HcCard {
    bg: #f4f4f5
    @transition(prop: .bg, duration: 200ms, curve: .linear)
    when .high_contrast { bg: #000000 }
}
export component Main() {
    frame &hc(skin: HcCard)
}
"##;
        let (mut tree2, mut store2) = (UiTree::new(), DataStore::new());
        let compiled_env = crate::parse_blueprint(env_src)
            .unwrap()
            .compile(&[])
            .unwrap();
        let bundle = compiled_env.bundle().unwrap();
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree2,
                &mut store2,
                BundleMountOptions::default(),
            )
            .unwrap();
        let hc = mount.named_node("hc").unwrap();
        assert_eq!(
            tree2.style(hc).unwrap().background,
            Color::from_hex("#f4f4f5").unwrap()
        );
        let mut hc_env = SurfaceEnvironment::new(ViewportMetrics::new([640.0, 480.0]), 1.0, 1.0);
        hc_env.color_scheme = Some(ColorScheme::Dark);
        hc_env.high_contrast = true;
        store2.set_surface_environment(&tree2, mount.root(), hc_env);
        mount.flush(&mut tree2, &mut store2).unwrap();
        assert_eq!(
            tree2.style(hc).unwrap().background,
            Color::BLACK,
            "initial None -> Some(high_contrast) environment injection must snap on frame 0"
        );
        assert!(!tree2.has_active_animations());
    }

    #[test]
    fn reload_theme_roundtrip_advances_theme_context_and_snaps_transitions() {
        let src = r##"@fret(1)
tokens Palette {
    border: Color = #27272a
}
theme dark for Palette {
    border = #27272a
}
theme light for Palette {
    border = #e4e4e7
}
extern readonly mode: String = "ui.mode"

export component Main() {
    col @theme(apply: [mode == "light" ? light : dark]) {
        frame &chip(
            border_width: 1dp,
            border_color: $Palette.border,
        ) @transition(prop: .border_color, duration: 150ms, curve: .linear) {}
    }
}
"##;
        let src_v2 = src.replace("border_width: 1dp,", "border_width: 2dp,");
        let compiled_v1 = crate::parse_blueprint(src).unwrap().compile(&[]).unwrap();
        let compiled_v2 = crate::parse_blueprint(&src_v2)
            .unwrap()
            .compile(&[])
            .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mode = store.path("ui.mode");
        let _ = store.set(mode, "dark".into());
        let mut view = compiled_v1
            .mount(&mut tree, &mut store, "Main", MountOptions::default())
            .unwrap();
        let chip = view.named_node("chip").unwrap();
        let _ = tree.tick_animations(0.2);
        assert_eq!(
            tree.style(chip).unwrap().border_color,
            Color::from_hex("#27272a").unwrap()
        );

        // Dark -> Light via flush advances live ThemeContextId from 1 -> 2.
        let _ = store.set(mode, "light".into());
        view.flush(&mut tree, &mut store).unwrap();
        let _ = tree.tick_animations(0.2);
        assert_eq!(
            tree.style(chip).unwrap().border_color,
            Color::from_hex("#e4e4e7").unwrap()
        );
        assert!(!tree.has_active_animations());

        // Light -> Dark via full reload (commit.rs reusing old.theme_scope whose live ctx == 2)
        // must NOT collide on ThemeContextId(2) and MUST snap border_color immediately!
        let _ = store.set(mode, "dark".into());
        view.reload_module(&mut tree, &mut store, compiled_v2)
            .unwrap();
        let chip = view.named_node("chip").unwrap();
        assert_eq!(
            tree.style(chip).unwrap().border_color,
            Color::from_hex("#27272a").unwrap(),
            "reload Light -> Dark must advance ThemeContextId and snap border_color immediately"
        );
        assert!(
            !tree.has_active_animations(),
            "reload Light -> Dark must trigger note_theme_scope_changed and leave zero active transitions"
        );
    }
}
