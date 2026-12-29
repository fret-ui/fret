mod access;
mod bundle;
pub use bundle::HostTypeView;
mod controller;
pub(super) mod pool;
mod publication;
pub use publication::FrameMount;
pub(crate) use publication::MountWorkspace;

use super::{
    CompiledModule, CustomTagSpec, MountDelta, MountOptions, MountOwnership, ThemeStack,
    VirtualAdapterError, VirtualAdapterSnapshot, VirtualAdapters, VirtualItemKey, VirtualKeyLease,
    VirtualRowLease, canonical_property,
};
use super::{GpuAdmissionBudget, InstanceId, admission};
use crate::asset::ResourceStatus;
use crate::blueprint::{
    BlueprintEntry as Entry, Parsed as Result, SourceSpan as Span, SpanCheck, UiBlueprint, invalid,
};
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
use fret_core::{ActionId, EventKind, NodeId, PseudoState, SeatId, TreeId, UiTree};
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
        Self {
            kind: match error {
                PatchError::MissingNode(_) => ValidationKind::MissingNode,
                PatchError::Tree(_) => ValidationKind::Blueprint,
            },
            span: Span::default(),
            message: error.to_string(),
        }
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

/// A source-compatible handle for a mounted bundle.
#[derive(Debug)]
pub struct MountedBlueprint {
    inner: Box<MountedBundle>,
}

trait BundleAccess {
    fn bundle_mut(&mut self) -> &mut MountedBundle;
}

impl BundleAccess for MountedBlueprint {
    fn bundle_mut(&mut self) -> &mut MountedBundle {
        &mut self.inner
    }
}
impl BundleAccess for MountedBundle {
    fn bundle_mut(&mut self) -> &mut Self {
        self
    }
}
impl std::ops::Deref for MountedBlueprint {
    type Target = MountedBundle;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
#[derive(Debug)]
pub(crate) struct SourceMount {
    surface: NodeId,
    presentation_override: Option<NodeId>,
    template: SmolStr,
    namespace: MountId,
    program: Arc<CompiledModule>,
    registration: crate::runtime::mount::MountRegistration,
    row_themes: Box<[SmolStr]>,
    bundle_projection_error: Option<BundleError>,
    allow_row_template: bool,
}

impl MountedBlueprint {
    #[allow(clippy::expect_used)]
    fn source_info(&self) -> &SourceMount {
        self.inner.source_mount.as_deref().expect("source mount")
    }
    #[allow(clippy::expect_used)]
    fn source_info_mut(&mut self) -> &mut SourceMount {
        self.inner
            .source_mount
            .as_deref_mut()
            .expect("source mount")
    }
    pub(in crate::patch) fn record_session_reset(&mut self) {
        self.inner.record_session_reset();
    }
    pub(super) fn token(&self) -> MountToken {
        self.source_info().registration.token
    }
    /// Transfers ownership of this mount, including its source registration.
    pub fn into_bundle(self) -> MountedBundle {
        *self.inner
    }

    /// Returns the registered source namespace.
    pub fn namespace(&self) -> &MountId {
        &self.source_info().namespace
    }
}

struct CompiledMount {
    options: MountOptions,
    virtual_adapters: VirtualAdapters,
    materials: Vec<crate::runtime::BundleMaterialBinding>,
    allow_row_template: bool,
}

type PresenceSettlement<'a, H = MountedBlueprint> =
    dyn FnMut(&mut UiTree, &mut DataStore, &H, &[NodeId]) + 'a;

struct InitialMount {
    virtual_adapters: VirtualAdapters,
    environment: Option<crate::SurfaceEnvironment>,
    input: Option<(SeatId, Vec<(SmolStr, SeatId)>)>,
    materials: Vec<crate::runtime::BundleMaterialBinding>,
    allow_incomplete_parameters: bool,
}

struct PreparedApply {
    bundle: Option<PreparedBundleUpdate>,
    replacement: Option<Arc<CompiledModule>>,
    closing_layers: SmallVec<[NodeId; 4]>,
}

impl MountedBlueprint {
    /// Publishes paint projections after the host settles scroll geometry.
    #[doc(hidden)]
    pub fn flush_scroll_progress(&mut self, tree: &mut UiTree, store: &DataStore) -> Result<()> {
        if let Some(mount) = self.mounted_bundle_mut() {
            mount.flush_scroll_progress(tree, store)?;
        }
        Ok(())
    }

    pub(crate) fn reset_virtual_feedback_budget(&mut self) {
        if let Some(mount) = self.mounted_bundle_mut() {
            mount.reset_virtual_feedback_budget();
        }
    }

    /// Captures v1 style diagnostics for a selected node of this mount.
    pub fn inspect_style(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        node: Option<NodeId>,
    ) -> Result<()> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store)?;
        if let Some(mount) = self.mounted_bundle_mut() {
            mount
                .inspect_style(tree, store, node)
                .map_err(|error| self.bundle_error(error))?;
            self.inner.finish_control_update(store);
        }
        Ok(())
    }

    /// Returns the active v1 property names, values, origins and reactive reads.
    pub fn style_trace<'a>(
        &'a self,
        tree: &UiTree,
        store: &'a DataStore,
        node: NodeId,
    ) -> Option<impl Iterator<Item = (&'a str, Option<&'a UiValue>, &'static str, Vec<PathId>)>>
    {
        self.ensure_mounted(store).ok()?;
        self.mounted_bundle()?.style_trace(tree, store, node)
    }

    /// Forces v1 visual predicates for a live node, preserving the input state.
    pub fn force_pseudo(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        node: NodeId,
        mask: Option<PseudoState>,
    ) -> Result<bool> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store)?;
        if let Some(mount) = self.mounted_bundle_mut() {
            let applied = mount
                .force_pseudo(tree, store, node, mask)
                .map_err(|error| self.bundle_error(error))?;
            self.inner.finish_control_update(store);
            return Ok(applied);
        }
        Ok(false)
    }

    /// Retires an attachment granted by the host, independently of any source reload.
    pub fn revoke_host_attachment(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        slot: NodeId,
        child: NodeId,
    ) -> Result<bool> {
        self.check_owner(tree, store)?;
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
        let changed = self.inner.set_children_mounted(node, mounted);
        self.inner.children_dirty |= changed;
        changed
    }

    accessors! {
        pub(crate) fn surface_token_path(&self, store: &DataStore, node: NodeId, name: &str) -> Option<PathId> = {
            self.ensure_mounted(store).ok()?;
            (node == self.root() || self.is_live_node(node)).then_some(())?;
            store.surface_environment_path(self.tree, self.presenting_surface(), name)
        };
        pub(crate) fn design_token_path(&self, store: &DataStore, node: NodeId, name: &str, fallback: Option<&str>) -> Option<PathId> = {
            self.ensure_mounted(store).ok()?;
            let mount = self.mounted_bundle()?;
            mount.token_path(store, node, name).or_else(|| mount.token_path(store, node, fallback?))
        };
        pub(crate) fn source(&self) -> &Arc<UiBlueprint> = &self.source_info().program.source;
        /// Returns the shared compiled module currently mounted.
        pub fn module(&self) -> &Arc<CompiledModule> = &self.source_info().program;
        pub(crate) fn sandbox(&self) -> Option<&Sandbox> = self.mounted_bundle()?.sandbox();
        fn check_store(&self, store: &DataStore) -> Result<()> =
            Span::default().ensure(self.store == store.id(), "mount belongs to a different DataStore");
        fn check_owner(&self, tree: &UiTree, store: &DataStore) -> Result<()> = {
            Span::default().ensure(self.tree == tree.id(), "mount belongs to a different UI tree")?;
            self.check_store(store)
        };
        /// Returns the canonical asset URI for the winning declaration, if it has an asset binding.
        pub fn asset_uri<'a>(&self, store: &'a DataStore, id: NodeId, property: &str) -> Option<&'a str> = {
            self.ensure_mounted(store).ok()?;
            self.mounted_bundle()?.asset_uri(store, id, property)
        };
        /// Returns the last published status of a declared texture, even while the node is hidden.
        pub fn resource_status(&self, store: &DataStore, id: NodeId) -> Option<ResourceStatus> = {
            self.ensure_mounted(store).ok()?;
            self.mounted_bundle()?.resource_status(id)
        };
        /// Returns applicable motion or cue declarations in authored order.
        /// Verified motion declarations expose their public constant arguments.
        pub fn style_declarations<'a>(&'a self, id: NodeId, name: &'a str) -> impl Iterator<Item = &'a [Entry]> + 'a = {
            self.mounted_bundle().into_iter().flat_map(move |mount| mount.style_declarations(id, name))
        };
        /// Returns the host's confirmation prompt for a sandboxed action.
        pub fn action_confirmation(&self, store: &DataStore, action: ActionId) -> Option<&str> =
            { self.check_store(store).ok()?; store.mount_changes(self.token())?; self.sandbox()?.confirmation(store.action_interner().resolve(action)?) };
        /// Retains removals for nodes already observed by a controller at attachment.
        /// The initial additions remain available to other delta consumers.
        #[doc(hidden)]
        pub fn observe_pending_spawns(&self, store: &mut DataStore) -> () = {
            if self.tracks_changes(store) { self.inner.observe_pending_spawns(); }
        };
        /// Drains the coalesced changes recorded with [`MountOptions::track_changes`].
        /// Returns an empty delta when tracking is disabled or the mount is not active in `store`.
        pub fn take_delta(&self, store: &mut DataStore) -> MountDelta = {
            let mut delta = MountDelta::default();
            self.take_delta_into(store, &mut delta);
            delta
        };
        /// Drains the mount changes into reusable buffers, replacing their previous contents.
        pub fn take_delta_into(&self, store: &mut DataStore, delta: &mut MountDelta) -> () =
            self.inner.take_store_delta_into(store, delta);
    }
}

impl MountedBlueprint {
    /// Publishes an accepted, public value from the controller that owns this live node.
    /// Consumers observe the new value when the store and mount next settle.
    pub fn publish_controller_output(
        &self,
        store: &mut DataStore,
        id: NodeId,
        name: &str,
        value: &UiValue,
    ) -> bool {
        self.ensure_mounted(store).is_ok()
            && self
                .mounted_bundle()
                .is_some_and(|mount| mount.publish_controller_output(store, id, name, value))
    }

    #[doc(hidden)]
    pub fn visit_pending_binding_nodes(
        &self,
        _tree: &UiTree,
        store: &DataStore,
        include: impl FnMut(NodeId, &str) -> bool,
        visit: impl FnMut(NodeId),
    ) {
        if let Some(bundle) = self.mounted_bundle() {
            bundle.visit_pending_control_bindings(store, include, visit);
        }
    }

    #[doc(hidden)]
    pub fn evaluate_controller_property(
        &self,
        store: &mut DataStore,
        id: NodeId,
        property: &str,
    ) -> Option<UiValue> {
        self.mounted_bundle()?
            .active_property(store, id, property)
            .cloned()
    }

    #[doc(hidden)]
    pub fn project_controller_property(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        id: NodeId,
        property: &str,
    ) -> Option<UiValue> {
        self.mounted_bundle()?
            .projected_property(tree, store, id, property)
    }

    /// Publishes a controller sample after checking the descriptor's linked value type.
    pub fn publish_typed_controller_output(
        &self,
        store: &mut DataStore,
        id: NodeId,
        name: &str,
        value: &UiValue,
    ) -> bool {
        self.publish_controller_output(store, id, name, value)
    }
    /// Cancels this mount's authored edits and reinitializes document and instance state
    /// from the current declarations. Tracked mounts report resets to attached controllers.
    pub fn hard_reset_state(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<()> {
        self.check_owner(tree, store)?;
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

    /// Selects the seat whose device prompts this mount presents.
    pub fn set_presentation_seat(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        seat: SeatId,
    ) -> Result<()> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store)?;
        self.ensure_root(tree)?;
        store.register_mount_input(tree, self.token(), self.source_info().surface, seat, &[]);
        store.set_mount_input_seat(tree, self.token(), seat);
        Ok(())
    }

    /// Resolves the live seat for an authored scope boundary.
    pub fn input_scope_seat(
        &self,
        tree: &UiTree,
        store: &DataStore,
        node: NodeId,
    ) -> Option<SeatId> {
        self.inner.live_input_scope_seat(tree, store, node)
    }

    /// Rebinds a declared input role to a seat for this mounted instance.
    pub fn set_input_role(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        role: &str,
        seat: SeatId,
    ) -> Result<()> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store)?;
        self.ensure_root(tree)?;
        if !store.set_mount_input_role(tree, self.token(), role, seat) {
            return Err(crate::sandbox::issue(
                ValidationKind::UnknownInputSeatRole,
                Span::default(),
                format!("unknown input seat role `{role}`"),
            )
            .into());
        }
        Ok(())
    }

    /// Rebinds this retained mount's input and motion preferences to a live presenting root.
    pub fn set_presentation_surface(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
    ) -> Result<FlushStats> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store)?;
        self.ensure_root(tree)?;
        tree.kind(surface)
            .ok_or_else(|| ValidationIssue::from(PatchError::MissingNode(surface)))?;
        store.register_mount_input(
            tree,
            self.token(),
            self.source_info().surface,
            SeatId::PRIMARY,
            &[],
        );
        let previous = self.presenting_surface();
        store.set_mount_input_surface(tree, self.token(), surface);
        match self.flush(tree, store) {
            Ok(stats) => {
                self.source_info_mut().presentation_override =
                    (surface != self.source_info().surface).then_some(surface);
                Ok(stats)
            }
            Err(error) => {
                store.set_mount_input_surface(tree, self.token(), previous);
                Err(error)
            }
        }
    }

    /// Reads the settled presence value for a node in this mount.
    pub fn presence_value<'a>(&'a self, store: &'a DataStore, id: NodeId) -> Option<&'a UiValue> {
        self.ensure_mounted(store).ok()?;
        self.mounted_bundle()?.presence_value(store, id)
    }

    /// Settles bindings and structural changes owned by this mount.
    pub fn flush(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<FlushStats> {
        store.reap_dropped_mounts();
        self.flush_retained(tree, store, &mut |_, _, _, _| {}, true)
    }

    /// Stages an adapter revision for the next reconcile.
    pub fn set_virtual_adapter(
        &mut self,
        id: impl Into<SmolStr>,
        snapshot: impl Into<VirtualAdapterSnapshot>,
    ) -> std::result::Result<(), VirtualAdapterError> {
        self.inner.stage_virtual_adapter(id, snapshot)
    }

    /// Stages removal of a virtual provider at the next publication.
    pub fn remove_virtual_adapter(&mut self, id: &str) -> bool {
        self.inner.remove_virtual_adapter(id)
    }

    /// Captures the current generation of an adapter key.
    pub fn lease_virtual_key(
        &mut self,
        adapter: &str,
        key: VirtualItemKey,
    ) -> std::result::Result<Option<VirtualKeyLease>, VirtualAdapterError> {
        self.inner.lease_virtual_key(adapter, key)
    }

    /// Captures the current generation of a live row key.
    pub fn lease_virtual_row_key(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        adapter: &str,
        generation: u64,
    ) -> std::result::Result<Option<VirtualKeyLease>, VirtualAdapterError> {
        self.inner
            .lease_virtual_row_key(tree, root, adapter, generation)
    }

    /// Applies entry themes to the retained subtree.
    pub fn set_themes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        names: impl IntoIterator<Item = SmolStr>,
    ) -> Result<()> {
        self.inner.set_themes(tree, store, names)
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
        self.mounted_bundle()?
            .virtual_write_scope(tree, store, source, lease, path)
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
        (action.surface().tree == self.tree).then_some(())?;
        let fret_core::UiAction::SetPath { source, .. } = action else {
            return None;
        };
        self.mounted_bundle()?
            .node_write_bindings(*source)
            .find_map(|binding| {
                self.virtual_write_scope(tree, store, *source, binding.path)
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
        self.flush_retained(tree, store, &mut settle, false)
    }

    accessors! {
        /// Overrides the animated property until the value is cleared.
        #[must_use]
        pub fn set_transition_value(&mut self, tree: &mut UiTree, store: &mut DataStore,
            id: NodeId, property: &str, value: Option<UiValue>) -> bool = {
            if self.check_owner(tree, store).is_err() || self.ensure_mounted(store).is_err() || tree.kind(id).is_none() { return false; }
            let Some(mount) = self.mounted_bundle_mut() else { return false; };
            let property = canonical_property(mount.tag(id).unwrap_or_default(), property);
            if mount.sandbox().is_some() && value.as_ref().is_some_and(|value| !admission::override_fits(property, value)) { return false; }
            mount.set_transition_value(tree, store, id, property, value)
        };
        /// Removes the mount from its owning tree and returns its final delta.
        /// With tracking disabled, the mount is still removed but the delta is empty.
        /// A different owner or a retired mount also yields an empty delta.
        pub fn unmount(&mut self, tree: &mut UiTree, store: &mut DataStore) -> MountDelta = {
            self.inner.unmount_with_delta(tree, store).unwrap_or_default()
        };
    }
}

accessors! {
    #[cfg(feature = "source")]
    /// Mounts a template with local values and tokens scoped to `namespace`.
    /// Enable delta tracking via [`MountOptions::track_changes`] on [`CompiledModule::mount`].
    pub fn mount_blueprint(tree: &mut UiTree, store: &mut DataStore, blueprint: UiBlueprint,
        template: &str, namespace: Option<MountId>) -> Result<MountedBlueprint> =
        mount_blueprint_with_tags(tree, store, blueprint, template, namespace, &[]);
    #[cfg(feature = "source")]
    /// Mounts a template and validates registered third-party tags on mount and source reload.
    /// For delta tracking, compile with `custom_tags` and enable [`MountOptions::track_changes`]
    /// on [`CompiledModule::mount`].
    pub fn mount_blueprint_with_tags(tree: &mut UiTree, store: &mut DataStore, blueprint: UiBlueprint,
        template: &str, namespace: Option<MountId>, custom_tags: &[CustomTagSpec]) -> Result<MountedBlueprint> = {
        let source = Arc::new(blueprint);
        mount_internal(tree, store, Arc::clone(&source), template, MountOptions { namespace, ..Default::default() }, custom_tags, None)
            .map_err(|error| source.attach_error_source(error.into()))
    };
    /// Applies a validated source change in place, preserving surviving node identities.
    #[cfg(feature = "hot-reload")]
    pub fn patch_blueprint(tree: &mut UiTree, store: &mut DataStore, mounted: &mut MountedBlueprint,
        blueprint: UiBlueprint) -> Result<()> = store.reload_mount_with(tree, mounted, blueprint, &mut ());
}

accessors! {
    #[cfg(feature = "source")]
    pub(crate) fn mount_internal(tree: &mut UiTree, store: &mut DataStore, source: Arc<UiBlueprint>,
        template: &str, mut options: MountOptions, custom_tags: &[CustomTagSpec], sandbox: Option<Sandbox>) -> Checked<MountedBlueprint> = {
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
        template: &str, request: CompiledMount) -> Checked<MountedBlueprint> = {
        let CompiledMount { options, virtual_adapters, materials, allow_row_template } = request;
        let (mounted, initial) = init_compiled_mount(tree, store, Arc::clone(&program), template, options, virtual_adapters, allow_row_template)?;
        let bundle = program.bundle().ok_or_else(|| invalid(Span::default(), "expected a verified App bundle"))?;
        let token = mounted.registration.token;
        mounted.mount_bundle(bundle, InitialMount { materials, ..initial }, tree, store).inspect_err(|_| {store.remove_mount(token);})
        };
    fn init_compiled_mount(tree: &UiTree, store: &mut DataStore, program: Arc<CompiledModule>,
        template: &str, options: MountOptions, virtual_adapters: VirtualAdapters, allow_row_template: bool) -> Checked<(Box<SourceMount>, InitialMount)> = {
        let admitted = if allow_row_template {
            program.is_row_pool_template(template)
        } else {
            program.is_entry_template(template)
        };
        if !admitted {
            return Err(invalid(Span::default(), format!("unknown entry template `{template}`")).into());
        }
        let mut roles = FxHashSet::default();
        for (role, _) in &options.input_roles {
            if !super::valid_input_role(role) || !roles.insert(role.as_str()) {
                return Err(invalid(Span::default(), "invalid or duplicate input seat role").into());
            }
        }
        if let super::EnvironmentScope::Shared(surface) = options.environment {
            tree.kind(surface).ok_or(PatchError::MissingNode(surface))?;
        }
        let owner = next_id();
        let token = MountToken(owner);
        let namespace = options.namespace.unwrap_or_else(|| MountId(format_smolstr!("fret.mount.{owner}")));
        let dropped_mounts = store.register_mount(tree.id(), token, &namespace)
            .ok_or_else(|| invalid(Span::default(), "mount namespace is already in use"))?;
        let changes = store.mount_changes_mut(token).ok_or_else(|| invalid(Span::default(), "mount was retired"))?;
        changes.track_changes = options.track_changes;
        let (surface, environment) = match options.environment {
            super::EnvironmentScope::Surface => (NodeId::default(), None),
            super::EnvironmentScope::Shared(surface) => (surface, None),
            super::EnvironmentScope::Initial(environment) => (NodeId::default(), Some(environment)),
        };
        let initial = InitialMount {
            virtual_adapters,
            environment,
            input: (options.presentation_seat != SeatId::PRIMARY || !options.input_roles.is_empty())
                .then_some((options.presentation_seat, options.input_roles)),
            materials: Vec::new(),
            allow_incomplete_parameters: options.allow_incomplete_parameters,
        };
        Ok((Box::new(SourceMount {surface, presentation_override: None, template: template.into(), namespace, program, registration: crate::runtime::mount::MountRegistration { token, dropped: dropped_mounts }, row_themes: Box::default(), bundle_projection_error: None, allow_row_template}), initial))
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
    ) -> Result<MountedBlueprint> {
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
    ) -> Result<MountedBlueprint> {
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
    ) -> Result<MountedBlueprint> {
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
    ) -> Result<MountedBlueprint> {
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

impl MountedBlueprint {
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
            self.source_info().program.custom_tags(),
            self.sandbox().cloned(),
        )?;
        Ok(Arc::new(program))
    }
}

impl MountedBlueprint {
    pub(super) fn flush_retained(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        settle: &mut PresenceSettlement<'_>,
        report_missing_root: bool,
    ) -> Result<FlushStats> {
        self.check_owner(tree, store)?;
        if store.mount_changes(self.token()).is_none() {
            self.retire_if_lost(tree, store);
            return if report_missing_root {
                self.ensure_mounted(store)
                    .map(|()| FlushStats::default())
                    .map_err(Into::into)
            } else {
                Ok(FlushStats::default())
            };
        }
        if let Err(error) = self.ensure_root(tree) {
            self.retire_if_lost(tree, store);
            return if report_missing_root {
                Err(error.into())
            } else {
                Ok(FlushStats::default())
            };
        }
        bundle::apply_bundle(self, tree, store, BundleReconcile::default(), Some(settle))
            .map_err(Into::into)
    }

    /// Releases declarations and subscriptions when the tree has lost this mount's root.
    /// The final tracked delta is available through [`Self::take_delta`].
    pub(crate) fn retire_if_lost(&mut self, tree: &mut UiTree, store: &mut DataStore) -> bool {
        self.inner.retire_if_root_lost(tree, store).unwrap_or(false)
    }
}

impl MountedBundle {
    pub(crate) fn registered_source(&self) -> Option<(MountToken, NodeId)> {
        self.source_mount
            .as_ref()
            .map(|s| (s.registration.token, s.surface))
    }

    pub(crate) fn flush_registered(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Checked<()> {
        if let Err(error) = self.ensure_root(tree) {
            self.retire_if_root_lost(tree, store)
                .map_err(publication::bundle_issue)?;
            return Err(error);
        }
        self.ensure_mounted(store)?;
        bundle::apply_bundle(self, tree, store, BundleReconcile::default(), None).map(|_| ())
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
}

impl MountedBundle {
    pub(crate) fn ensure_mounted(&self, store: &DataStore) -> Checked<()> {
        Span::default().ensure(
            self.store == store.id(),
            "mount belongs to a different DataStore",
        )?;
        if self.root() == NodeId::default()
            || self
                .binding_owner()
                .is_some_and(|token| store.mount_changes(token).is_none())
        {
            return Err(ValidationIssue {
                kind: ValidationKind::Unmounted,
                span: Span::default(),
                message: "blueprint has been unmounted".into(),
            });
        }
        Ok(())
    }
}

impl MountedBundle {
    pub(in crate::patch) fn row_theme_overrides(
        &self,
        container: NodeId,
        _module: &CompiledModule,
    ) -> ThemeStack {
        self.row_theme_names(container)
    }
}

impl MountedBundle {
    /// Resolves public component state in an authored node's scope, or in the entry scope.
    pub fn state_path(&self, node: Option<NodeId>, name: &str) -> Option<PathId> {
        self.scoped_state_path(node, name, self.bundle_source_module(node))
    }

    /// Resolves an authored property that directly reads a public store path.
    pub fn binding_path(&self, node: NodeId, name: &str) -> Option<PathId> {
        self.public_binding_path(node, name)
    }
}
