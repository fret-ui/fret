mod access;
mod bundle;
pub use bundle::HostTypeView;
mod controller;
pub(super) mod pool;
mod publication;
pub(crate) use publication::MountWorkspace;

use super::{
    CompiledModule, CustomTagSpec, MountDelta, MountOptions, MountOwnership, VirtualAdapterError,
    VirtualAdapters, VirtualItemKey, VirtualKeyLease, VirtualRowLease, canonical_property,
};
use super::{GpuAdmissionBudget, InstanceId, admission};
use crate::asset::ResourceStatus;
use crate::blueprint::{Parsed as Result, SourceSpan as Span, SpanCheck, UiBlueprint, invalid};
use crate::macros::{accessors, data_records};
use crate::runtime::{
    BundleError, MountedBundle,
    mount::{BundleReconcile, PreparedBundleUpdate},
};
use crate::sandbox::{Checked, Sandbox, ValidationIssue, ValidationKind};
use crate::store::{DataStore, FlushStats, MountToken, next_id};
use crate::value::{MountId, PathId, UiValue};
pub use controller::{
    ControllerAnchor, ControllerCandidate, ControllerProjections, MountAdmission, MountPublication,
    ResidentMountCandidate,
};
use fret_core::{ActionId, EventKind, NodeId, SeatId, UiTree};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use std::sync::{Arc, OnceLock};

#[derive(Debug, thiserror::Error)]
enum PatchError {
    #[error("mount node {0:?} no longer exists")]
    MissingNode(NodeId),
    #[error(transparent)]
    Tree(#[from] fret_core::TreeError),
}

impl From<PatchError> for ValidationIssue {
    fn from(error: PatchError) -> Self {
        Self::new(
            match error {
                PatchError::MissingNode(_) => ValidationKind::MissingNode,
                PatchError::Tree(_) => ValidationKind::Blueprint,
            },
            Span::default(),
            error.to_string(),
        )
    }
}

/// Controller policy for bindings inside a retained subtree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtreeBindings {
    /// Follow the authored presence value when admitting input.
    FollowVisibility,
    /// Keep input active while the presence presentation changes.
    KeepActive,
    /// Suspend input independently of the current visual sample.
    Suspend,
}

data_records! { [Default] pub(crate) struct MountChanges {
    pub(crate) privacy_dirty: bool,
    // Store-originated invalidations and retirement while the handle is absent.
    invalidated: FxHashSet<NodeId>,
    retired: Vec<NodeId>,
    track_changes: bool,
    subtree_bindings: FxHashMap<NodeId, SubtreeBindings>,
    pub(crate) resumed_bindings: SmallVec<[NodeId; 4]>,
} }
impl MountChanges {
    pub(crate) fn set_subtree_bindings(&mut self, node: NodeId, policy: SubtreeBindings) -> bool {
        let previous = match policy {
            SubtreeBindings::FollowVisibility => self.subtree_bindings.remove(&node),
            _ => self.subtree_bindings.insert(node, policy),
        }
        .unwrap_or(SubtreeBindings::FollowVisibility);
        if previous == SubtreeBindings::Suspend && policy != previous {
            self.resumed_bindings.push(node);
        }
        previous != policy
    }

    pub(crate) fn keeps_bindings(&self, id: NodeId) -> bool {
        self.subtree_bindings.get(&id) == Some(&SubtreeBindings::KeepActive)
    }

    pub(crate) fn suspends_bindings(&self, id: NodeId) -> bool {
        self.subtree_bindings.get(&id) == Some(&SubtreeBindings::Suspend)
    }

    pub(crate) fn has_subtree_bindings(&self) -> bool {
        !self.subtree_bindings.is_empty()
    }
    pub(crate) fn changed(&mut self, id: NodeId) {
        if self.track_changes {
            self.invalidated.insert(id);
        }
    }
    pub(crate) fn forget_node(&mut self, id: NodeId) {
        self.invalidated.remove(&id);
        self.subtree_bindings.remove(&id);
        self.resumed_bindings.retain(|&mut node| node != id);
    }
    pub(crate) fn remove(&mut self, id: NodeId) {
        self.forget_node(id);
        if self.track_changes {
            self.retired.push(id);
        }
    }
    pub(crate) fn take_delta(&mut self) -> MountDelta {
        self.retired.sort_unstable();
        MountDelta {
            removed: std::mem::take(&mut self.retired),
            ..Default::default()
        }
    }
}

/// Temporary compatibility alias while external accessibility tests migrate.
#[doc(hidden)]
pub type MountedBlueprint = MountedBundle;

#[derive(Debug)]
pub(crate) struct SourceMount {
    surface: NodeId,
    presentation_override: Option<NodeId>,
    template: SmolStr,
    namespace: MountId,
    program: Arc<CompiledModule>,
    registration: crate::runtime::mount::MountRegistration,
    row_themes: super::ThemeStack,
    bundle_projection_error: Option<BundleError>,
    allow_row_template: bool,
}

impl MountedBundle {
    fn require_source(&self) -> Checked<&SourceMount> {
        self.source_mount()
            .ok_or_else(|| invalid(Span::default(), "mount has no source module").into())
    }
    #[allow(clippy::expect_used)]
    fn source_info(&self) -> &SourceMount {
        self.source_mount().expect("source mount")
    }
    #[allow(clippy::expect_used)]
    fn source_info_mut(&mut self) -> &mut SourceMount {
        self.source_mount_mut().expect("source mount")
    }
    pub(super) fn token(&self) -> MountToken {
        self.source_info().registration.token
    }
}

struct CompiledMount {
    options: MountOptions,
    virtual_adapters: VirtualAdapters,
    materials: Vec<crate::runtime::BundleMaterialBinding>,
    allow_row_template: bool,
}

type PresenceSettlement<'a> =
    dyn FnMut(&mut UiTree, &mut DataStore, &MountedBundle, &[NodeId]) + 'a;

struct InitialMount {
    virtual_adapters: VirtualAdapters,
    environment: Option<crate::SurfaceEnvironment>,
    input: Option<(SeatId, Vec<(SmolStr, SeatId)>)>,
    materials: Vec<crate::runtime::BundleMaterialBinding>,
    allow_incomplete_parameters: bool,
}

struct PreparedApply {
    residents_prepared: bool,
    bundle: Option<PreparedBundleUpdate>,
    replacement: Option<Arc<CompiledModule>>,
    closing_layers: SmallVec<[NodeId; 4]>,
}

impl MountedBundle {
    /// Retires an attachment granted by the host, independently of any source reload.
    pub fn revoke_host_attachment(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        slot: NodeId,
        child: NodeId,
    ) -> Result<bool> {
        self.check_patch_owner(tree, store)?;
        self.ensure_mounted(store)?;
        if !self.is_live_node(slot)
            || self.tag(slot) != Some("host_slot")
            || self.owns_node(child)
            || tree.parent(child) != Some(slot)
        {
            return Ok(false);
        }
        tree.reset_interactive_subtrees([child]);
        let mut retiring = FxHashSet::default();
        let mut pending: SmallVec<[NodeId; 16]> = smallvec::smallvec![child];
        while let Some(node) = pending.pop() {
            if retiring.insert(node) {
                pending.extend_from_slice(tree.children(node));
            }
        }
        store.cancel_mount_edits(tree, |node| retiring.contains(&node));
        Ok(tree.remove_subtree(child))
    }

    /// Schedules authored children to unmount or remount at the next flush. The owning part
    /// remains mounted so controllers can retain stable IDs and semantic relationships.
    pub fn set_children_mounted(
        &mut self,
        store: &mut DataStore,
        node: NodeId,
        mounted: bool,
    ) -> bool {
        if !self.is_live_node(node) || self.ensure_mounted(store).is_err() {
            return false;
        }
        let changed = self.stage_children_mounted(node, mounted);
        if changed {
            self.mark_children_dirty();
        }
        changed
    }

    accessors! {
        pub(crate) fn surface_token_path(&self, store: &DataStore, node: NodeId, name: &str) -> Option<PathId> = {
            self.ensure_mounted(store).ok()?;
            (node == self.root() || self.is_live_node(node)).then_some(())?;
            store.surface_environment_path(self.tree_id(), self.presenting_surface(), name)
        };
        pub(crate) fn design_token_path(&self, store: &DataStore, node: NodeId, name: &str, fallback: Option<&str>) -> Option<PathId> = {
            self.ensure_mounted(store).ok()?;
            self.token_path(store, node, name).or_else(|| self.token_path(store, node, fallback?))
        };
        pub(crate) fn source(&self) -> Option<&Arc<UiBlueprint>> = Some(&self.module()?.source);
        fn check_store(&self, store: &DataStore) -> Result<()> =
            Span::default().ensure(self.store_id() == store.id(), "mount belongs to a different DataStore");
        fn check_patch_owner(&self, tree: &UiTree, store: &DataStore) -> Result<()> = {
            Span::default().ensure(self.tree_id() == tree.id(), "mount belongs to a different UI tree")?;
            self.check_store(store)
        };
        /// Returns the last published status of a declared texture, even while the node is hidden.
        pub fn resource_status(&self, store: &DataStore, id: NodeId) -> Option<ResourceStatus> = {
            self.ensure_mounted(store).ok()?;
            self.node_resource_status(id)
        };
        /// Returns the host's confirmation prompt for a sandboxed action.
        pub fn action_confirmation(&self, store: &DataStore, action: ActionId) -> Option<&str> =
            { self.ensure_mounted(store).ok()?; self.sandbox()?.confirmation(store.action_interner().resolve(action)?) };
        /// Drains tracked changes, including final removals from the owning store.
        pub fn take_delta(&self, store: &mut DataStore) -> MountDelta = {
            let mut delta = MountDelta::default();
            self.take_delta_into(store, &mut delta);
            delta
        };
    }

    /// Cancels this mount's authored edits and reinitializes document and instance state
    /// from the current declarations. Tracked mounts report resets to attached controllers.
    pub fn hard_reset_state(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<()> {
        self.check_patch_owner(tree, store)?;
        self.ensure_mounted(store)?;
        bundle::apply_bundle(
            self,
            tree,
            store,
            BundleReconcile {
                reset: true,
                ..Default::default()
            },
            None,
        )
        .map(|_| ())
        .map_err(Into::into)
    }

    /// Rebinds this retained mount's input and motion preferences to a live presenting root.
    pub fn set_presentation_surface(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
    ) -> Result<FlushStats> {
        self.check_patch_owner(tree, store)?;
        self.ensure_mounted(store)?;
        self.ensure_root(tree)?;
        tree.kind(surface)
            .ok_or_else(|| ValidationIssue::from(PatchError::MissingNode(surface)))?;
        let source = self.require_source()?;
        let token = source.registration.token;
        let original = source.surface;
        store.register_mount_input(tree, token, original, SeatId::PRIMARY, &[]);
        let previous = self.presenting_surface();
        store.set_mount_input_surface(tree, token, surface);
        match self.flush_with_stats(tree, store) {
            Ok(stats) => {
                self.source_info_mut().presentation_override =
                    (surface != original).then_some(surface);
                Ok(stats)
            }
            Err(error) => {
                store.set_mount_input_surface(tree, token, previous);
                Err(error)
            }
        }
    }

    /// Settles bindings and structural changes owned by this mount.
    pub fn flush_with_stats(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<FlushStats> {
        self.flush_retained(tree, store, None).map_err(Into::into)
    }
    /// Stamps a deferred write from a live source inside a virtual row or cell.
    pub fn virtual_write_scope(
        &self,
        tree: &UiTree,
        store: &DataStore,
        source: NodeId,
        path: PathId,
    ) -> Option<super::VirtualWriteScope> {
        let lease = self.virtual_row_lease_for_node(tree, source)?;
        self.leased_write_scope(tree, store, source, lease, path)
    }

    /// Checks that a virtual writer still belongs to the live projected scope.
    pub fn accepts_virtual_write_scope(
        &self,
        tree: &UiTree,
        store: &DataStore,
        source: NodeId,
        scope: &super::VirtualWriteScope,
    ) -> bool {
        self.virtual_write_scope(tree, store, source, scope.path())
            .as_ref()
            == Some(scope)
    }

    /// Captures a host write when draining it, before the source can be rebound.
    /// Accepts either a raw tree action or a canonical action returned by `DataStore`.
    pub fn virtual_write_scope_for_action(
        &self,
        tree: &UiTree,
        store: &DataStore,
        action: &fret_core::UiAction,
    ) -> Option<super::VirtualWriteScope> {
        (action.surface().tree() == self.tree_id()).then_some(())?;
        let fret_core::UiAction::SetPath { source, .. } = action else {
            return None;
        };
        self.node_write_bindings(*source).find_map(|binding| {
            self.virtual_write_scope(tree, store, *source, binding.path())
                .filter(|scope| scope.matches_action(store, action))
        })
    }

    /// Checks a captured action before handing it to the host for deferred application.
    pub fn accepts_virtual_write_action(
        &self,
        tree: &UiTree,
        store: &DataStore,
        action: &fret_core::UiAction,
        scope: &super::VirtualWriteScope,
    ) -> bool {
        self.virtual_write_scope_for_action(tree, store, action)
            .as_ref()
            == Some(scope)
    }

    /// Delivers changed presence ports while preserving a closing layer's paint.
    /// If the root was lost, retires the mount and makes its final changes available via
    /// [`Self::take_delta`].
    pub fn flush_with_presence(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mut settle: impl FnMut(&mut UiTree, &mut DataStore, &Self, &[NodeId]),
    ) -> Result<FlushStats> {
        self.flush_retained(tree, store, Some(&mut settle))
            .map_err(Into::into)
    }

    accessors! {
        /// Overrides the animated property until the value is cleared.
        #[must_use]
        pub fn set_transition_value(&mut self, tree: &mut UiTree, store: &mut DataStore,
            id: NodeId, property: &str, value: Option<UiValue>) -> bool = {
            if self.check_patch_owner(tree, store).is_err() || self.ensure_mounted(store).is_err() || tree.kind(id).is_none() { return false; }
            let property = canonical_property(self.tag(id).unwrap_or_default(), property);
            if self.sandbox().is_some() && value.as_ref().is_some_and(|value| !admission::override_fits(property, value)) { return false; }
            self.apply_transition_value(tree, store, id, property, value)
        };
    }
}

accessors! {
    #[cfg(feature = "source")]
    /// Mounts a template with local values and tokens scoped to `namespace`.
    /// Enable delta tracking via [`MountOptions::track_changes`] on [`CompiledModule::mount`].
    pub fn mount_blueprint(tree: &mut UiTree, store: &mut DataStore, blueprint: UiBlueprint,
        template: &str, namespace: Option<MountId>) -> Result<MountedBundle> =
        mount_blueprint_with_tags(tree, store, blueprint, template, namespace, &[]);
    #[cfg(feature = "source")]
    /// Mounts a template and validates registered third-party tags on mount and source reload.
    /// For delta tracking, compile with `custom_tags` and enable [`MountOptions::track_changes`]
    /// on [`CompiledModule::mount`].
    pub fn mount_blueprint_with_tags(tree: &mut UiTree, store: &mut DataStore, blueprint: UiBlueprint,
        template: &str, namespace: Option<MountId>, custom_tags: &[CustomTagSpec]) -> Result<MountedBundle> = {
        let source = Arc::new(blueprint);
        mount_internal(tree, store, Arc::clone(&source), template, MountOptions { namespace, ..Default::default() }, custom_tags, None)
            .map_err(|error| source.attach_error_source(error.into()))
    };
    /// Applies a validated source change in place, preserving surviving node identities.
    #[cfg(feature = "hot-reload")]
    pub fn patch_blueprint(tree: &mut UiTree, store: &mut DataStore, mounted: &mut MountedBundle,
        blueprint: UiBlueprint) -> Result<()> = store.reload_mount_with(tree, mounted, blueprint, &mut ());
}

accessors! {
    #[cfg(feature = "source")]
    pub(crate) fn mount_internal(tree: &mut UiTree, store: &mut DataStore, source: Arc<UiBlueprint>,
        template: &str, mut options: MountOptions, custom_tags: &[CustomTagSpec], sandbox: Option<Sandbox>) -> Checked<MountedBundle> = {
        let program = Arc::new(CompiledModule::lower(source, custom_tags, sandbox)?);
        let virtual_adapters = options.virtual_adapters.take().unwrap_or_default();
        mount_compiled(
            tree,
            store,
            program,
            template,
            CompiledMount {
                options,
                virtual_adapters,
                materials: Vec::new(),
                allow_row_template: false,
            },
        )
        };
    fn mount_compiled(tree: &mut UiTree, store: &mut DataStore, program: Arc<CompiledModule>,
        template: &str, request: CompiledMount) -> Checked<MountedBundle> = {
        let CompiledMount { options, virtual_adapters, materials, allow_row_template } = request;
        let (mounted, initial) = init_compiled_mount(tree, store, Arc::clone(&program), template, options, virtual_adapters, allow_row_template)?;
        let bundle = program.bundle().ok_or_else(|| invalid(Span::default(), "expected a verified App bundle"))?;
        let token = mounted.registration.token;
        mounted.mount_bundle(bundle, InitialMount { materials, ..initial }, tree, store).inspect_err(|_| {store.remove_mount(token);})
        };
    fn init_compiled_mount(tree: &UiTree, store: &mut DataStore, program: Arc<CompiledModule>,
        template: &str, options: MountOptions, virtual_adapters: VirtualAdapters, allow_row_template: bool) -> Checked<(Box<SourceMount>, InitialMount)> = {
        // Explicit adapter snapshots have priority and are passed separately.
        let MountOptions {
            namespace, track_changes, allow_incomplete_parameters, environment,
            presentation_seat, input_roles, virtual_adapters: _,
        } = options;
        let admitted = if allow_row_template {
            program.is_row_pool_template(template)
        } else {
            program.is_entry_template(template)
        };
        if !admitted {
            return Err(invalid(Span::default(), format!("unknown entry template `{template}`")).into());
        }
        let mut roles = FxHashSet::default();
        for (role, _) in &input_roles {
            if !super::valid_input_role(role) || !roles.insert(role.as_str()) {
                return Err(invalid(Span::default(), "invalid or duplicate input seat role").into());
            }
        }
        if let super::EnvironmentScope::Shared(surface) = environment {
            tree.kind(surface).ok_or(PatchError::MissingNode(surface))?;
        }
        let owner = next_id();
        let token = MountToken(owner);
        let namespace = namespace.unwrap_or_else(|| MountId(format_smolstr!("fret.mount.{owner}")));
        let dropped_mounts = store.register_mount(tree.id(), token, &namespace)
            .ok_or_else(|| invalid(Span::default(), "mount namespace is already in use"))?;
        let changes = store.mount_changes_mut(token).ok_or_else(|| invalid(Span::default(), "mount was retired"))?;
        changes.track_changes = track_changes;
        let (surface, environment) = match environment {
            super::EnvironmentScope::Surface => (NodeId::default(), None),
            super::EnvironmentScope::Shared(surface) => (surface, None),
            super::EnvironmentScope::Initial(environment) => (NodeId::default(), Some(environment)),
        };
        let initial = InitialMount {
            virtual_adapters,
            environment,
            input: (presentation_seat != SeatId::PRIMARY || !input_roles.is_empty())
                .then_some((presentation_seat, input_roles)),
            materials: Vec::new(),
            allow_incomplete_parameters,
        };
        Ok((Box::new(SourceMount {surface, presentation_override: None, template: template.into(), namespace, program, registration: crate::runtime::mount::MountRegistration { token, dropped: dropped_mounts }, row_themes: Default::default(), bundle_projection_error: None, allow_row_template}), initial))
    };
}
impl UiBlueprint {
    #[cfg(feature = "source")]
    /// Compiles against runtime registrations whose exported descriptors match the authoring catalog.
    pub fn compile_with_descriptor_catalog(
        self,
        catalog: &crate::schema::DescriptorCatalog,
        registrations: &[(&'static str, CustomTagSpec)],
    ) -> Result<Arc<CompiledModule>> {
        let mut tags = Vec::with_capacity(registrations.len());
        let mut ids = FxHashSet::default();
        for (package, tag) in registrations {
            if !ids.insert((*package, tag.tag)) {
                return Err(crate::BlueprintError::new(
                    Span::default(),
                    format!("duplicate runtime tag {package}::{}", tag.tag),
                ));
            }
            catalog
                .validate_runtime(tag, package)
                .map_err(|error| crate::BlueprintError::new(Span::default(), error.to_string()))?;
            tags.push(tag.qualify(package));
        }
        self.compile(&tags)
    }

    /// Compiles this blueprint against the supplied extension tags.
    /// With `source` disabled, use [`CompiledModule::from_verified_bundle`] for cooked assets.
    pub fn compile(self, custom_tags: &[CustomTagSpec]) -> Result<Arc<CompiledModule>> {
        let source = Arc::new(self);
        CompiledModule::lower(Arc::clone(&source), custom_tags, None)
            .map(Arc::new)
            .map_err(|error| source.attach_error_source(error.into()))
    }
}

impl CompiledModule {
    /// Returns host tag contracts linked into this module.
    pub fn custom_tags(&self) -> &[CustomTagSpec] {
        &self.custom_tags
    }

    /// Linked types used to admit and lower this module.
    pub fn type_graph(&self) -> &crate::schema::TypeGraph {
        &self.type_tables
    }

    /// Pins the descriptors available to this compiled module and its injected registries.
    pub fn engine_schema_manifest(
        &self,
        engine_contract: u32,
        pins: crate::schema::EngineRegistryPins,
    ) -> std::result::Result<crate::schema::EngineSchemaManifest, crate::schema::DescriptorError>
    {
        use crate::schema::{BUILTIN_TAGS, DescriptorCatalog, EngineSchemaManifest};

        let mut catalog = DescriptorCatalog::default();
        for tag in BUILTIN_TAGS.iter().chain(&self.custom_tags) {
            let descriptor = match tag.try_authoring_descriptor()? {
                Some(descriptor) => descriptor,
                None => {
                    tag.try_descriptor(tag.package.unwrap_or("fret"), engine_contract, tag.tag)?
                }
            };
            catalog.register(descriptor)?;
        }
        EngineSchemaManifest::from_catalog(engine_contract, &catalog, pins)
    }

    /// Authored declarations and pinned source projections for this module.
    pub fn documents(&self) -> &UiBlueprint {
        &self.source
    }

    /// Mounts this module with independent local state and optional delta tracking.
    pub fn mount(
        self: &Arc<Self>,
        tree: &mut UiTree,
        store: &mut DataStore,
        template: &str,
        mut options: MountOptions,
    ) -> Result<MountedBundle> {
        let adapters = options.virtual_adapters.take().unwrap_or_default();
        self.mount_with_virtual_adapters(tree, store, template, options, adapters)
    }

    /// Mounts an `export(package)` row-pool template or public entry with independent local state.
    ///
    /// Intended for host-managed row pools such as diagnostic skins that instantiate internal
    /// `row_template` entries excluded from [`Self::mount`].
    pub fn mount_row_template(
        self: &Arc<Self>,
        tree: &mut UiTree,
        store: &mut DataStore,
        template: &str,
        mut options: MountOptions,
    ) -> Result<MountedBundle> {
        let adapters = options.virtual_adapters.take().unwrap_or_default();
        mount_compiled(
            tree,
            store,
            self.clone(),
            template,
            CompiledMount {
                options,
                virtual_adapters: adapters,
                materials: Vec::new(),
                allow_row_template: true,
            },
        )
        .map_err(|error| self.source.attach_error_source(error.into()))
    }

    /// Mounts with the host snapshots needed by active virtual owners.
    pub fn mount_with_virtual_adapters(
        self: &Arc<Self>,
        tree: &mut UiTree,
        store: &mut DataStore,
        template: &str,
        options: MountOptions,
        adapters: VirtualAdapters,
    ) -> Result<MountedBundle> {
        mount_compiled(
            tree,
            store,
            self.clone(),
            template,
            CompiledMount {
                options,
                virtual_adapters: adapters,
                materials: Vec::new(),
                allow_row_template: false,
            },
        )
        .map_err(|error| self.source.attach_error_source(error.into()))
    }

    /// Mounts with host material bindings and retained mount options.
    pub fn mount_with_admission(
        self: &Arc<Self>,
        tree: &mut UiTree,
        store: &mut DataStore,
        template: &str,
        options: super::MountAdmissionOptions,
    ) -> Result<MountedBundle> {
        let super::MountAdmissionOptions {
            mut mount,
            materials,
        } = options;
        let adapters = mount.virtual_adapters.take().unwrap_or_default();
        mount_compiled(
            tree,
            store,
            Arc::clone(self),
            template,
            CompiledMount {
                options: mount,
                virtual_adapters: adapters,
                materials,
                allow_row_template: false,
            },
        )
        .map_err(|error| self.source.attach_error_source(error.into()))
    }
}

impl MountedBundle {
    /// Replaces this entry with a verified module after admitting its resources and bindings.
    pub fn reload_module(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        module: Arc<CompiledModule>,
    ) -> Result<()> {
        store.reload_compiled_mount_group_with(tree, self, module, [], &mut ())
    }

    fn compile_patch(&self, source: &Arc<UiBlueprint>) -> Checked<Arc<CompiledModule>> {
        let program = CompiledModule::lower(
            Arc::clone(source),
            self.module()
                .ok_or_else(|| invalid(Span::default(), "mount has no source module"))?
                .custom_tags(),
            self.sandbox().cloned(),
        )?;
        Ok(Arc::new(program))
    }

    pub(crate) fn flush_retained(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        settle: Option<&mut PresenceSettlement<'_>>,
    ) -> Checked<FlushStats> {
        self.check_patch_owner(tree, store)?;
        store.reap_dropped_mounts();
        if let Err(error) = self
            .ensure_mounted(store)
            .and_then(|()| self.ensure_root(tree))
        {
            self.retire_if_root_lost(tree, store)
                .map_err(publication::bundle_issue)?;
            return if settle.is_some() {
                Ok(FlushStats::default())
            } else {
                Err(error)
            };
        }
        bundle::apply_bundle(self, tree, store, BundleReconcile::default(), settle)
    }

    pub(crate) fn registered_source(&self) -> Option<(MountToken, NodeId)> {
        self.source_mount()
            .map(|s| (s.registration.token, s.surface))
    }

    pub(crate) fn ensure_root(&self, tree: &UiTree) -> Checked<()> {
        for id in [
            self.root(),
            self.registered_source()
                .map_or(NodeId::default(), |(_, surface)| surface),
        ] {
            if id != NodeId::default() && tree.kind(id).is_none() {
                return Err(PatchError::MissingNode(id).into());
            }
        }
        Ok(())
    }

    pub(crate) fn ensure_mounted(&self, store: &DataStore) -> Checked<()> {
        Span::default().ensure(
            self.store_id() == store.id(),
            "mount belongs to a different DataStore",
        )?;
        if self.root() == NodeId::default()
            || self
                .binding_owner()
                .is_some_and(|token| store.mount_changes(token).is_none())
        {
            return Err(ValidationIssue::new(
                ValidationKind::Unmounted,
                Span::default(),
                "blueprint has been unmounted".into(),
            ));
        }
        Ok(())
    }

    /// Resolves public component state in an authored node's scope, or in the entry scope.
    pub fn state_path(&self, node: Option<NodeId>, name: &str) -> Option<PathId> {
        self.scoped_state_path(node, name, self.bundle_source_module(node))
    }
}
