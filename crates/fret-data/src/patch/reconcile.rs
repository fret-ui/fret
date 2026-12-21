mod bundle;
pub use bundle::HostTypeView;
mod controller;
pub(super) mod pool;
mod publication;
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
use crate::store::{
    BindingExpr, DataStore, DroppedMounts, FlushStats, MountToken, StoreId, next_id,
};
use crate::value::{MountId, PathId, UiValue};
pub use controller::{
    ControllerAnchor, ControllerCandidate, ControllerProjections, MountAdmission, MountPublication,
    ResidentMountCandidate,
};
use fret_core::{ActionId, EventKind, NodeId, PseudoState, SeatId, TreeId, UiTree};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::{SmolStr, format_smolstr};
use std::sync::{Arc, OnceLock, Weak};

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

data_records! {
    [PartialEq, Eq] enum Change { Spawned { observed: bool }, Properties, Removed, }
}
pub(super) type ActiveProps = SmallVec<[(SmolStr, UiValue); 2]>;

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
    pub(crate) structural_dirty: bool,
    pub(crate) privacy_dirty: bool,
    pending: FxHashMap<NodeId, Change>,
    parts_changed: FxHashSet<NodeId>, reordered: FxHashSet<NodeId>,
    dirty_parents: FxHashSet<NodeId>,
    authored_structure: crate::runtime::mount::StructureChanges,
    sessions_reset: FxHashSet<NodeId>, track_changes: bool,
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
    accessors! {
        pub(crate) fn changed(&mut self, id: NodeId) -> () = { self.record(id, Change::Properties); };
        fn part_changed(&mut self, id: NodeId) -> () = {
            if self.track_changes && !matches!(self.pending.get(&id), Some(Change::Spawned { .. })) {
                self.parts_changed.insert(id);
            }
            self.changed(id);
        };
        fn record(&mut self, id: NodeId, change: Change) -> () = {
            if self.track_changes { self.pending.entry(id).or_insert(change); }
        };
        pub(crate) fn remove(&mut self, id: NodeId, host_container: bool) -> () = {
            self.forget_node(id);
            self.record_removal(id, host_container);
        };
        fn forget_node(&mut self, id: NodeId) -> () = {
            self.parts_changed.remove(&id);
            self.reordered.remove(&id);
            self.dirty_parents.remove(&id);
            self.subtree_bindings.remove(&id);
            self.resumed_bindings.retain(|&mut node| node != id);
        };
        fn record_removal(&mut self, id: NodeId, host_container: bool) -> () = {
            if self.track_changes {
                self.sessions_reset.remove(&id);
                if self.pending.remove(&id) != Some(Change::Spawned { observed: false }) || host_container {
                    self.pending.insert(id, Change::Removed);
                }
            }
        };
    }
}

data_records! {
    /// The compiled image and retained identities for one mounted entry.
    ///
    /// Dropping the handle schedules store cleanup. Call [`Self::unmount`] to
    /// also remove the subtree from its owning tree.
    [] pub struct MountedBlueprint {
        tree: TreeId, store: StoreId, root: NodeId, surface: NodeId, presentation_override: Option<NodeId>,
        template: SmolStr, namespace: MountId, program: Arc<CompiledModule>, pub(super) token: MountToken,
        row_themes: Box<[SmolStr]>, dropped_mounts: Weak<DroppedMounts>, lifetime: Arc<()>,
        virtual_adapters: VirtualAdapters, virtual_dirty: bool,
        reload_impact: Option<super::PatchImpactReport>, retired: bool,
        mounted_bundle: Option<Box<MountedBundle>>, bundle_nodes: FxHashSet<NodeId>,
        bundle_projection_error: Option<BundleError>, controller_inputs: Option<ControllerInputs>,
        pub(super) allow_row_template: bool,
    }
}
#[derive(Debug)]
struct ControllerInputs {
    value_write: Option<fret_core::WriteBinding>,
    properties: FxHashMap<NodeId, ActiveProps>,
}

impl Drop for MountedBlueprint {
    fn drop(&mut self) {
        if (self.root != NodeId::default() || self.retired)
            && let Some(dropped) = self.dropped_mounts.upgrade()
        {
            dropped.push(self.token, std::iter::empty());
        }
    }
}

struct CompiledMount {
    options: MountOptions,
    virtual_adapters: VirtualAdapters,
    materials: Vec<crate::runtime::BundleMaterialBinding>,
    allow_row_template: bool,
}

type PresenceSettlement<'a> =
    dyn FnMut(&mut UiTree, &mut DataStore, &MountedBlueprint, &[NodeId]) + 'a;

struct InitialMount {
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
        if let Some(mount) = &mut self.mounted_bundle {
            mount.flush_scroll_progress(tree, store)?;
        }
        Ok(())
    }

    #[doc(hidden)]
    pub fn has_pending_container_feedback(&self, tree: &UiTree, surface: NodeId) -> bool {
        self.mounted_bundle
            .as_ref()
            .is_some_and(|mount| mount.has_pending_container_feedback(tree, surface))
    }

    /// Reports whether the mounted entry currently subscribes to a data path.
    pub fn reads_path(&self, path: PathId) -> bool {
        self.mounted_bundle
            .as_ref()
            .is_some_and(|mount| mount.reads_path(path))
    }

    /// Supplies the read inputs shared by source and binary control reconciliation.
    #[doc(hidden)]
    pub fn with_bundle_control_inputs<T>(
        tree: &UiTree,
        store: &DataStore,
        bundle: &crate::runtime::MountedBundle,
        root: NodeId,
        parts: impl IntoIterator<Item = NodeId>,
        props: &[&str],
        reconcile: impl FnOnce(&Self) -> T,
    ) -> T {
        let mut view = empty_mount(
            tree.id(),
            store.id(),
            Arc::default(),
            MountToken::default(),
            MountId(SmolStr::default()),
        );
        view.root = root;
        view.controller_inputs = Some(ControllerInputs {
            value_write: bundle.node_write_binding(root, "value"),
            properties: std::iter::once(root)
                .chain(parts)
                .map(|node| {
                    let values = props
                        .iter()
                        .filter_map(|&prop| {
                            Some((
                                SmolStr::new(prop),
                                bundle.active_property(store, node, prop)?.clone(),
                            ))
                        })
                        .collect();
                    (node, values)
                })
                .collect(),
        });
        reconcile(&view)
    }

    /// Resolves public component state in an authored node's scope, or in the entry scope.
    pub fn state_path(&self, node: Option<NodeId>, name: &str) -> Option<PathId> {
        self.mounted_bundle
            .as_ref()?
            .state_path(node, name, self.bundle_source_module(node))
    }

    /// Resolves an authored property that directly reads a public store path.
    pub fn binding_path(&self, node: NodeId, name: &str) -> Option<PathId> {
        self.mounted_bundle
            .as_ref()?
            .public_binding_path(node, name)
    }

    /// Returns the public `RowKey` of the nearest authored eager loop enclosing `node`.
    pub fn authored_row_key(&self, store: &DataStore, node: NodeId) -> Option<u64> {
        self.ensure_mounted(store).ok()?;
        self.mounted_bundle.as_ref()?.authored_row_key(store, node)
    }

    /// Returns the authored decorative mode when `a11y` wins the hidden semantics slot.
    /// A later `aria_hidden` declaration takes precedence, including an explicit false.
    pub fn authored_decorative(&self, store: &DataStore, node: NodeId) -> Option<bool> {
        if !self.mounted_bundle.as_ref()?.a11y_wins_hidden(node) {
            return None;
        }
        let UiValue::U64(mode) = self.active_prop(store, node, "a11y")? else {
            return None;
        };
        Some(mode == fret_loader::blake3_64(b"decorative"))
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
        if let Some(mount) = &mut self.mounted_bundle {
            mount
                .inspect_style(tree, store, node)
                .map_err(|error| self.bundle_error(error))?;
            self.record_bundle_updates(store);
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
        self.mounted_bundle.as_ref()?.style_trace(tree, store, node)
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
        if let Some(mount) = &mut self.mounted_bundle {
            let applied = mount
                .force_pseudo(tree, store, node, mask)
                .map_err(|error| self.bundle_error(error))?;
            self.record_bundle_updates(store);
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

    /// The last successful reload's correspondence and session decisions.
    pub fn reload_impact(&self) -> Option<&super::PatchImpactReport> {
        self.reload_impact.as_ref()
    }

    /// Overrides visibility-based binding delivery for a live subtree of this mount.
    pub fn set_subtree_bindings(
        &self,
        store: &mut DataStore,
        node: NodeId,
        policy: SubtreeBindings,
    ) -> bool {
        if !self.is_live_node(node) || self.ensure_mounted(store).is_err() {
            return false;
        }
        store
            .mount_changes_mut(self.token)
            .is_some_and(|changes| changes.set_subtree_bindings(node, policy))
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
        let Some(bundle) = &mut self.mounted_bundle else {
            return false;
        };
        let Some(changes) = store.mount_changes_mut(self.token) else {
            return false;
        };
        let changed = bundle.set_children_mounted(node, mounted);
        changes.structural_dirty |= changed;
        changed
    }

    /// Resolves a row template in the declaring file's namespace. Qualified names resolve directly.
    pub fn resolve_entry_template(&self, id: NodeId, name: &str) -> Option<&str> {
        controller::resolve_bundle_row_template(
            &self.program,
            self.mounted_bundle.as_ref()?,
            id,
            name,
        )
    }

    accessors! {
        /// Returns the retained root of this mount.
        pub fn root(&self) -> NodeId = self.root;
        /// Looks up a handle declared in the mounted component.
        pub fn named_node(&self, handle: &str) -> Option<NodeId> = {
            self.mounted_bundle.as_ref()?.named_node(handle).filter(|&id| self.is_live_node(id))
        };
        /// Returns the surface root supplying presentation and input preferences.
        pub fn presenting_surface(&self) -> NodeId = self.presentation_override.unwrap_or(self.surface);
        /// Returns the stateful instance in scope at an authored node, including projected slots.
        pub fn instance(&self, node: NodeId) -> Option<InstanceId> = {
            self.bundle_instance(node)
        };
        /// The root template's local-state handle.
        pub fn root_instance(&self) -> InstanceId = InstanceId(self.token.0);
        /// Resolves a local declaration while the instance is live.
        pub fn local_path(&self, instance: InstanceId, name: &str) -> Option<PathId> = {
            self.bundle_instance_state(instance, None, name)
        };
        /// Resolves a module-level state or computed path in an authored node's source file.
        pub fn module_local_path(&self, store: &DataStore, node: NodeId, name: &str) -> Option<PathId> = {
            self.ensure_mounted(store).ok()?;
            self.is_live_node(node).then_some(())?;
            self.bundle_module_state(node, name)
        };
        /// Resolves a local declaration only for an instance owned by `template`.
        pub fn local_path_for(&self, template: &str, instance: InstanceId, name: &str) -> Option<PathId> = {
            self.bundle_instance_state(instance, Some(template), name)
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
            self.check_store(store).ok()?;
            store.mount_changes(self.token)?;
            store.get(self.local_path(instance, name)?)
        };
        /// Writes local state to a live instance in the owning store.
        #[must_use]
        pub fn set_local(&self, store: &mut DataStore, instance: InstanceId, name: &str, value: UiValue) -> bool =
            self.check_store(store).is_ok() && store.mount_changes(self.token).is_some()
                && self.local_path(instance, name).is_some_and(|path| self.write_local(store, path, value));
        fn write_local(&self, store: &mut DataStore, path: PathId, value: UiValue) -> bool = {
            if let Some(mount) = &self.mounted_bundle && !mount.accepts_row_write(path, &value) { return false; }
            store.set(path, value)
        };
        /// Returns the identity of the tree that owns the mount.
        pub fn tree_id(&self) -> TreeId = self.tree;
        /// Reports whether this mount records controller deltas in the supplied store.
        pub fn tracks_changes(&self, store: &DataStore) -> bool =
            self.store == store.id() && store.mount_changes(self.token).is_some_and(|changes| changes.track_changes);
        /// Enumerates live authored nodes for initial attachment. Animation exits are excluded.
        pub fn live_nodes(&self) -> impl Iterator<Item = NodeId> + '_ = {
            self.mounted_bundle.as_deref().into_iter().flat_map(MountedBundle::live_nodes)
        };
        /// Reports whether the node is owned by the mount and has not entered exit paint.
        pub fn is_live_node(&self, id: NodeId) -> bool = {
            if let Some(inputs) = &self.controller_inputs { return inputs.properties.contains_key(&id); }
            self.mounted_bundle.as_ref().is_some_and(|mount| mount.is_live_node(id))
        };
        pub(crate) fn surface_token_path(&self, store: &DataStore, node: NodeId, name: &str) -> Option<PathId> = {
            self.ensure_mounted(store).ok()?;
            (node == self.root || self.is_live_node(node)).then_some(())?;
            store.surface_environment_path(self.tree, self.presenting_surface(), name)
        };
        pub(crate) fn design_token_path(&self, store: &DataStore, node: NodeId, name: &str, fallback: Option<&str>) -> Option<PathId> = {
            self.ensure_mounted(store).ok()?;
            let mount = self.mounted_bundle.as_ref()?;
            mount.token_path(store, node, name).or_else(|| mount.token_path(store, node, fallback?))
        };
        pub(crate) fn source(&self) -> &Arc<UiBlueprint> = &self.program.source;
        /// Returns the shared compiled module currently mounted.
        pub fn module(&self) -> &Arc<CompiledModule> = &self.program;
        /// The prefix for this mount's local declarations and design tokens.
        pub fn namespace(&self) -> &MountId = &self.namespace;
        pub(crate) fn sandbox(&self) -> Option<&Sandbox> = self.mounted_bundle.as_ref()?.sandbox();
        /// Resolves the authored provenance of a mounted node.
        pub fn source_span(&self, id: NodeId) -> Option<Span> = {
            let key = self.mounted_bundle.as_ref()?.node_source_key(id)?;
            self.program.source.compiled_node_span(key)
        };
        /// Returns the active decorator attachments resolved by the mount.
        pub fn decorator_attachments(&self) -> &[super::DecoratorAttachment] = {
            self.mounted_bundle.as_ref().map_or(&[], |mount| mount.decorator_attachments())
        };
        /// Whether this node has a lexical subscriber path for the controller output.
        pub fn has_controller_output(&self, id: NodeId, name: &str) -> bool = {
            self.mounted_bundle.as_ref().is_some_and(|mount| mount.has_controller_output(id, name))
        };
        /// Returns the authored tag of a mounted node.
        pub fn tag(&self, id: NodeId) -> Option<&str> = {
            self.is_live_node(id).then_some(())?;
            self.mounted_bundle.as_ref()?.tag(id)
        };
        /// Returns the unqualified `wraps` controller name on a component root node.
        pub fn wrapped_controller(&self, id: NodeId) -> Option<&str> = {
            self.is_live_node(id).then_some(())?;
            self.mounted_bundle.as_ref()?.wrapped_controller(id)
        };
        /// Returns the verified `AssetRef<Cursor>` BLAKE3-128 digest projected on a live node.
        pub fn node_cursor_asset(&self, id: NodeId) -> Option<[u8; 16]> = {
            self.is_live_node(id).then_some(())?;
            self.mounted_bundle.as_ref()?.node_cursor_asset(id)
        };
        /// Validates instantiated part cardinality and pairing against external catalog descriptors.
        pub fn validate_descriptor_parts(&self, descriptors: &crate::schema::DescriptorCatalog) -> std::result::Result<(), String> = {
            if let Some(mount) = &self.mounted_bundle {
                return mount.validate_descriptor_parts(descriptors);
            }
            Ok(())
        };
        /// Resolves the write contract after template arguments and keyed row paths are projected.
        pub fn write_binding(&self, id: NodeId, property: &str) -> Option<fret_core::WriteBinding> = {
            if let Some(inputs) = &self.controller_inputs {
                return (id == self.root && property == "value").then_some(inputs.value_write).flatten();
            }
            self.mounted_bundle.as_ref()?.node_write_binding(id, canonical_property(self.tag(id)?, property))
        };
        /// The winning reactive declaration, independent of its evaluated value.
        /// For v1 bundles, returns a binding for a direct public Store read. Use
        /// [`Self::style_trace`] for the dependencies of other verified expressions.
        pub fn read_binding(&self, id: NodeId, property: &str) -> Option<&BindingExpr> = {
            self.mounted_bundle.as_ref()?.read_binding(id, property)
        };
        /// Resolves the live deferred route used by input dispatch.
        pub fn event_route(&self, tree: &UiTree, id: NodeId, event: &EventKind) -> Option<super::EventRoute> = {
            if self.tree_id() != tree.id() || !self.is_live_node(id) {
                return None;
            }
            tree.authored_handler(id, event).map(super::EventRoute::Authored)
        };
        /// A request route must have a deliverable operation in the expanded handler.
        pub fn request_route(&self, tree: &UiTree, store: &DataStore, id: NodeId, event: &EventKind) -> Option<super::EventRoute> = {
            if !store.has_deliverable_event(tree, id, event) { return None; }
            self.event_route(tree, id, event)
        };
        /// Returns this element's currently authored component part.
        pub fn part(&self, id: NodeId) -> Option<&str> = {
            self.is_live_node(id).then_some(())?;
            self.mounted_bundle.as_ref()?.part(id)
        };
        /// Returns the part role a `wraps headless::*` control root declares for itself.
        pub fn self_part(&self, node: NodeId) -> Option<&str> = {
            self.is_live_node(node).then_some(())?;
            self.mounted_bundle.as_ref()?.self_part(node)
        };
        /// Finds a declared host slot by its literal key. Repeated keys resolve in slot order.
        pub fn host_slot(&self, key: &str) -> Option<NodeId> = {
            self.mounted_bundle.as_ref()?.host_slot(key)
        };
        /// Enumerates visible host slots with the given literal key in mount order.
        pub fn host_slots(&self, key: &str) -> Vec<NodeId> = {
            self.mounted_bundle.as_ref().map_or_else(Vec::new, |mount| mount.host_slots(key))
        };
        /// Resolves the first visible matching slot within an authored owner.
        pub fn host_slot_in(&self, owner: NodeId, key: &str) -> Option<NodeId> = {
            self.mounted_bundle.as_ref()?.host_slot_in(owner, key)
        };
        /// Reports whether a mounted node admits host-owned children.
        pub fn is_host_container(&self, id: NodeId) -> bool = {
            self.is_live_node(id) && self.mounted_bundle.as_ref().is_some_and(|mount| mount.is_host_container(id))
        };
        /// Reports undeclared Rust attachments in node and sibling order on demand.
        pub fn check_ownership(&self, tree: &UiTree) -> impl Iterator<Item = MountOwnership> = {
            let nodes = self.bundle_nodes.iter().copied();
            std::iter::once(self.root).chain(nodes)
                .filter(move |&id| self.tree == tree.id() && !self.is_host_container(id))
                .flat_map(move |parent| tree.children(parent).iter().copied().filter_map(move |child|
                    (!self.owns_node(child)).then_some(MountOwnership { parent, child })))
        };
        fn owns_node(&self, node: NodeId) -> bool = {
            self.bundle_nodes.contains(&node)
        };
        fn check_store(&self, store: &DataStore) -> Result<()> =
            Span::default().ensure(self.store == store.id(), "mount belongs to a different DataStore");
        fn check_owner(&self, tree: &UiTree, store: &DataStore) -> Result<()> = {
            Span::default().ensure(self.tree == tree.id(), "mount belongs to a different UI tree")?;
            self.check_store(store)
        };
        /// Returns the authored value after the latest binding flush.
        pub fn active_prop(&self, store: &DataStore, id: NodeId, prop: &str) -> Option<UiValue> = {
            if let Some(inputs) = &self.controller_inputs {
                return inputs.properties.get(&id)?.iter().find_map(|(name, value)| (name == prop).then(|| value.clone()));
            }
            self.ensure_mounted(store).ok()?;
            self.mounted_bundle.as_ref()?.active_property(store, id, prop).cloned()
        };
        /// Returns the canonical asset URI for the winning declaration, if it has an asset binding.
        pub fn asset_uri<'a>(&self, store: &'a DataStore, id: NodeId, property: &str) -> Option<&'a str> = {
            self.ensure_mounted(store).ok()?;
            self.mounted_bundle.as_ref()?.asset_uri(store, id, property)
        };
        /// Returns the last published status of a declared texture, even while the node is hidden.
        pub fn resource_status(&self, store: &DataStore, id: NodeId) -> Option<ResourceStatus> = {
            self.ensure_mounted(store).ok()?;
            self.mounted_bundle.as_ref()?.resource_status(id)
        };
        /// Returns applicable motion or cue declarations in authored order.
        /// Verified motion declarations expose their public constant arguments.
        pub fn style_declarations<'a>(&'a self, id: NodeId, name: &'a str) -> impl Iterator<Item = &'a [Entry]> + 'a = {
            self.mounted_bundle.iter().flat_map(move |mount| mount.style_declarations(id, name))
        };
        /// Returns the source of the last applicable authored declaration.
        pub fn property_source(&self, id: NodeId, property: &str) -> Option<Span> = {
            self.mounted_bundle.as_ref()?.has_active_property(id, property).then_some(())?;
            self.source_span(id)
        };
        /// Returns the host's confirmation prompt for a sandboxed action.
        pub fn action_confirmation(&self, store: &DataStore, action: ActionId) -> Option<&str> =
            { self.check_store(store).ok()?; store.mount_changes(self.token)?; self.sandbox()?.confirmation(store.action_interner().resolve(action)?) };
        /// Retains removals for nodes already observed by a controller at attachment.
        /// The initial additions remain available to other delta consumers.
        #[doc(hidden)]
        pub fn observe_pending_spawns(&self, store: &mut DataStore) -> () = {
            if self.check_store(store).is_ok() && let Some(changes) = store.mount_changes_mut(self.token) {
                for change in changes.pending.values_mut() {
                    if let Change::Spawned { observed } = change {
                        *observed = true;
                    }
                }
            }
        };
        /// Drains the coalesced changes recorded with [`MountOptions::track_changes`].
        /// Returns an empty delta when tracking is disabled or the mount is not active in `store`.
        pub fn take_delta(&self, store: &mut DataStore) -> MountDelta = {
            let mut delta = MountDelta::default();
            self.take_delta_into(store, &mut delta);
            delta
        };
        /// Drains the mount changes into reusable buffers, replacing their previous contents.
        pub fn take_delta_into(&self, store: &mut DataStore, delta: &mut MountDelta) -> () = {
            delta.clear();
            if self.check_store(store).is_ok() && let Some(changes) = store.mount_changes_mut(self.token) {
                changes.drain_delta(delta);
            } else if self.store == store.id() && let Some(retired) = store.take_retired_delta(self.token) {
                *delta = retired;
            }
        };
    }
}

impl MountChanges {
    pub(crate) fn take_delta(&mut self) -> MountDelta {
        // The mount has retired, so there are no surviving authored parents.
        {
            self.authored_structure = Default::default();
        }
        let mut delta = MountDelta::default();
        self.drain_delta(&mut delta);
        delta
    }

    fn drain_delta(&mut self, delta: &mut MountDelta) {
        delta.sessions_reset.extend(self.sessions_reset.drain());
        delta.parts_changed.extend(self.parts_changed.drain());
        {
            let (reordered, dirty_parents) = self.authored_structure.take(
                |node| self.pending.get(&node) != Some(&Change::Removed),
                |node| matches!(self.pending.get(&node), Some(Change::Spawned { .. })),
            );
            self.reordered.extend(reordered);
            self.dirty_parents.extend(dirty_parents);
        }
        delta.reordered.extend(self.reordered.drain());
        delta.dirty_parents.extend(self.dirty_parents.drain());
        for (id, change) in self.pending.drain() {
            match change {
                Change::Spawned { .. } => &mut delta.spawned,
                Change::Properties => &mut delta.props_changed,
                Change::Removed => &mut delta.removed,
            }
            .push(id);
        }
        for ids in [
            &mut delta.spawned,
            &mut delta.props_changed,
            &mut delta.removed,
            &mut delta.sessions_reset,
            &mut delta.parts_changed,
            &mut delta.reordered,
            &mut delta.dirty_parents,
        ] {
            ids.sort_unstable();
        }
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
                .mounted_bundle
                .as_ref()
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
        if let Some(bundle) = &self.mounted_bundle {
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
        self.mounted_bundle
            .as_ref()?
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
        self.mounted_bundle
            .as_ref()?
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
    pub(super) fn record_session_reset(&self, store: &mut DataStore) {
        if let Some(changes) = store.mount_changes_mut(self.token)
            && changes.track_changes
        {
            changes.sessions_reset.extend(self.live_nodes());
        }
    }

    /// Cancels this mount's authored edits and reinitializes document and instance state
    /// from the current declarations. Tracked mounts report resets to attached controllers.
    pub fn hard_reset_state(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<()> {
        self.check_owner(tree, store)?;
        self.ensure_mounted(store)?;
        self.apply_bundle(
            tree,
            store,
            None,
            BundleReconcile {
                reset: true,
                ..Default::default()
            },
            None,
        )
        .map(|_| ())
        .map_err(Into::into)
    }

    pub(crate) fn ensure_mounted(&self, store: &DataStore) -> Checked<()> {
        self.check_store(store)?;
        if store.mount_changes(self.token).is_none() {
            return Err(ValidationIssue {
                kind: ValidationKind::Unmounted,
                span: Span::default(),
                message: "blueprint has been unmounted".into(),
            });
        }
        Ok(())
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
        store.register_mount_input(tree, self.token, self.surface, seat, &[]);
        store.set_mount_input_seat(tree, self.token, seat);
        Ok(())
    }

    /// Returns the effective authored seat role for a live node in this mount.
    pub fn input_seat_role(&self, node: NodeId) -> Option<&str> {
        self.is_live_node(node).then_some(())?;
        self.mounted_bundle.as_ref()?.input_role(node)
    }

    /// Resolves a live node's role through the mount's current host bindings.
    /// Unannotated nodes use the mount's presentation seat.
    pub fn input_seat(&self, tree: &UiTree, store: &DataStore, node: NodeId) -> Option<SeatId> {
        self.check_owner(tree, store).ok()?;
        self.ensure_mounted(store).ok()?;
        (tree.kind(node).is_some() && (node == self.root || self.is_live_node(node)))
            .then_some(())?;
        match self.input_seat_role(node) {
            Some(role) => store.mount_input_role_seat(self.token, role),
            None => Some(store.mount_presentation_seat(self.token)),
        }
    }

    /// Resolves the live seat for an authored scope boundary.
    pub fn input_scope_seat(
        &self,
        tree: &UiTree,
        store: &DataStore,
        node: NodeId,
    ) -> Option<SeatId> {
        self.check_owner(tree, store).ok()?;
        self.ensure_mounted(store).ok()?;
        tree.kind(node)?;
        store.live_mount_input_role_seat(tree, self.token, self.input_seat_role(node)?)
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
        if !store.set_mount_input_role(tree, self.token, role, seat) {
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
        store.register_mount_input(tree, self.token, self.surface, SeatId::PRIMARY, &[]);
        let previous = self.presenting_surface();
        store.set_mount_input_surface(tree, self.token, surface);
        match self.flush(tree, store) {
            Ok(stats) => {
                self.presentation_override = (surface != self.surface).then_some(surface);
                Ok(stats)
            }
            Err(error) => {
                store.set_mount_input_surface(tree, self.token, previous);
                Err(error)
            }
        }
    }

    /// Reads the settled presence value for a node in this mount.
    pub fn presence_value<'a>(&'a self, store: &'a DataStore, id: NodeId) -> Option<&'a UiValue> {
        self.ensure_mounted(store).ok()?;
        self.mounted_bundle.as_ref()?.presence_value(store, id)
    }

    /// Settles bindings and structural changes owned by this mount.
    pub fn flush(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<FlushStats> {
        store.reap_dropped_mounts();
        self.flush_retained(tree, store, &mut |_, _, _, _| {}, true)
    }

    /// Returns the most recent adapter revision, including a removed provider's revision.
    pub fn virtual_adapter_revision(&self, id: &str) -> Option<super::VirtualRevision> {
        self.virtual_adapters.last_revision(id)
    }

    /// Returns the authored `(capacity, overscan)` of a one-dimensional row loop.
    /// Capacity is the smaller of the row and occupant limits.
    pub fn virtual_row_budget(&self, parent: NodeId, id: &str) -> Option<(usize, usize)> {
        self.mounted_bundle.as_ref()?.virtual_row_budget(parent, id)
    }

    /// Stages an adapter revision for the next reconcile.
    pub fn set_virtual_adapter(
        &mut self,
        id: impl Into<SmolStr>,
        snapshot: impl Into<VirtualAdapterSnapshot>,
    ) -> std::result::Result<(), VirtualAdapterError> {
        self.virtual_adapters.insert(id, snapshot)?;
        self.virtual_dirty = true;
        Ok(())
    }

    /// Captures a provider key for a later persisted pin or reveal request.
    pub fn lease_virtual_key(
        &mut self,
        adapter: &str,
        key: VirtualItemKey,
    ) -> std::result::Result<Option<VirtualKeyLease>, VirtualAdapterError> {
        self.virtual_adapters.lease_key(adapter, key)
    }

    /// Resolves a captured request against the latest staged revision of its provider.
    pub fn resolve_virtual_key_lease(
        &self,
        adapter: &str,
        lease: &VirtualKeyLease,
    ) -> std::result::Result<Option<(usize, Option<usize>)>, VirtualAdapterError> {
        self.virtual_adapters.resolve_key_lease(adapter, lease)
    }

    /// Stages detachment. An active site must select another owner before this can publish.
    pub fn remove_virtual_adapter(&mut self, id: &str) -> bool {
        let changed = self.virtual_adapters.remove(id);
        self.virtual_dirty |= changed;
        changed
    }

    /// Returns the snapshot last published for an active host viewport.
    pub fn virtual_viewport_snapshot(&self, viewport: NodeId) -> Option<&VirtualAdapterSnapshot> {
        self.is_live_node(viewport).then_some(())?;
        self.mounted_bundle
            .as_ref()?
            .virtual_viewport_snapshot(viewport)
    }

    /// Captures the logical occupant of an authored virtual row before a deferred operation.
    pub fn virtual_row_lease(&self, tree: &UiTree, root: NodeId) -> Option<VirtualRowLease> {
        self.mounted_bundle.as_ref()?.virtual_row(tree, root)?;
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
        (tree.id() == self.tree && self.is_live_node(node)).then_some(())?;
        std::iter::successors(Some(node), |&node| tree.parent(node))
            .find_map(|root| self.virtual_row_lease(tree, root))
    }

    /// Returns the published partition of a mounted cell root.
    pub fn virtual_cell_region(&self, tree: &UiTree, root: NodeId) -> Option<super::VirtualRegion> {
        self.mounted_bundle
            .as_ref()?
            .virtual_cell_region(tree, root)
    }

    /// Returns the business key of the current occupant of a retained row or cell root.
    pub fn virtual_item_key(&self, tree: &UiTree, root: NodeId) -> Option<&super::VirtualItemKey> {
        self.mounted_bundle
            .as_ref()?
            .virtual_row(tree, root)
            .map(|(_, _, key)| key)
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
        let bundle_row = self
            .mounted_bundle
            .as_ref()
            .and_then(|mount| mount.virtual_row(tree, root));
        let Some((row_adapter, row_generation, key)) = bundle_row else {
            return Ok(None);
        };
        if row_adapter != adapter
            || row_generation != generation
            || self
                .virtual_adapters
                .get(adapter)
                .is_none_or(|snapshot| snapshot.generation() != generation)
        {
            return Ok(None);
        }
        self.lease_virtual_key(adapter, key.clone())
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
        self.mounted_bundle
            .as_ref()?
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
        self.mounted_bundle
            .as_ref()?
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
        /// Applies entry-visible theme names in order. Subtree theme overrides retain precedence.
        pub fn set_themes(&mut self, tree: &mut UiTree, store: &mut DataStore,
            names: impl IntoIterator<Item = SmolStr>) -> Result<()> = {
            self.check_owner(tree, store)?;
            self.ensure_mounted(store)?;
            let names: Box<[_]> = names.into_iter().collect();
            self.set_bundle_themes(tree, store, &names)
        };
        /// Overrides the animated property until the value is cleared.
        #[must_use]
        pub fn set_transition_value(&mut self, tree: &mut UiTree, store: &mut DataStore,
            id: NodeId, property: &str, value: Option<UiValue>) -> bool = {
            if self.check_owner(tree, store).is_err() || self.ensure_mounted(store).is_err() || tree.kind(id).is_none() { return false; }
            let Some(mount) = &mut self.mounted_bundle else { return false; };
            let property = canonical_property(mount.tag(id).unwrap_or_default(), property);
            if self.program.sandbox.is_some() && value.as_ref().is_some_and(|value| !admission::override_fits(property, value)) { return false; }
            mount.set_transition_value(tree, store, id, property, value)
        };
        /// Removes the mount from its owning tree and returns its final delta.
        /// With tracking disabled, the mount is still removed but the delta is empty.
        /// A different owner or a retired mount also yields an empty delta.
        pub fn unmount(&mut self, tree: &mut UiTree, store: &mut DataStore) -> MountDelta = {
            if self.check_owner(tree, store).is_err() { return MountDelta::default(); }
            let Some(changes) = store.mount_changes_mut(self.token) else { return MountDelta::default(); };
            // Base retires its entire attachment on root loss. Coalesce undelivered additions.
            for change in changes.pending.values_mut() {
                if let Change::Spawned { observed } = change { *observed = false; }
            }
            self.unmount_bundle(tree, store)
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
        let (mut mounted, initial) = init_compiled_mount(tree, store, Arc::clone(&program), template, options, virtual_adapters, allow_row_template)?;
        let bundle = program.bundle().ok_or_else(|| invalid(Span::default(), "expected a verified App bundle"))?;
        if let Err(error) = mounted.mount_bundle(bundle, InitialMount { materials, ..initial }, tree, store) {
            store.remove_mount(mounted.token);
            return Err(error);
        }
        Ok(mounted)
        };
    fn init_compiled_mount(tree: &UiTree, store: &mut DataStore, program: Arc<CompiledModule>,
        template: &str, options: MountOptions, virtual_adapters: VirtualAdapters, allow_row_template: bool) -> Checked<(MountedBlueprint, InitialMount)> = {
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
            environment,
            input: (options.presentation_seat != SeatId::PRIMARY || !options.input_roles.is_empty())
                .then_some((options.presentation_seat, options.input_roles)),
            materials: Vec::new(),
            allow_incomplete_parameters: options.allow_incomplete_parameters,
        };
        let mut mounted = empty_mount(tree.id(), store.id(), program, token, namespace);
        mounted.surface = surface;
        mounted.template = template.into();
        mounted.dropped_mounts = dropped_mounts;
        mounted.virtual_adapters = virtual_adapters;
        mounted.allow_row_template = allow_row_template;
        Ok((mounted, initial))
    };
    fn empty_mount(tree: TreeId, store: StoreId, program: Arc<CompiledModule>, token: MountToken, namespace: MountId) -> MountedBlueprint = {
        MountedBlueprint {
            tree, store, root: NodeId::default(), surface: NodeId::default(), presentation_override: None,
            template: SmolStr::default(), namespace, program, token,
            row_themes: Box::default(), dropped_mounts: Weak::new(), lifetime: Arc::new(()),
            virtual_adapters: VirtualAdapters::default(), virtual_dirty: false,
            reload_impact: None, retired: false,
            mounted_bundle: None, bundle_nodes: FxHashSet::default(),
            bundle_projection_error: None, controller_inputs: None, allow_row_template: false,
        }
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
            self.program.custom_tags(),
            self.sandbox().cloned(),
        )?;
        Ok(Arc::new(program))
    }

    /// The latest paint reservation for this mount under its admission profile.
    pub fn gpu_admission_budget(&self) -> GpuAdmissionBudget {
        self.mounted_bundle.as_deref().map_or_else(
            GpuAdmissionBudget::default,
            MountedBundle::sandbox_gpu_budget,
        )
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
        if store.mount_changes(self.token).is_none() {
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
        self.apply_bundle(tree, store, None, BundleReconcile::default(), Some(settle))
            .map_err(Into::into)
    }

    /// Releases declarations and subscriptions when the tree has lost this mount's root.
    /// The final tracked delta is available through [`Self::take_delta`].
    pub(crate) fn retire_if_lost(&mut self, tree: &mut UiTree, store: &mut DataStore) -> bool {
        if self.root == NodeId::default()
            || self.check_owner(tree, store).is_err()
            || self.ensure_root(tree).is_ok()
        {
            return false;
        }
        if store.mount_changes(self.token).is_none() {
            self.retire_handle(tree);
            self.retired = true;
            return true;
        }
        let delta = self.unmount(tree, store);
        self.retired = true;
        store.record_retired_delta(self.token, delta);
        true
    }

    pub(super) fn retire_handle(&mut self, tree: &mut UiTree) {
        self.mounted_bundle = None;
        self.bundle_nodes.clear();
        self.bundle_projection_error = None;
        let root = std::mem::take(&mut self.root);
        tree.uninstall_keymap(root);
        self.lifetime = Arc::default();
    }

    pub(in crate::patch) fn row_theme_overrides(
        &self,
        container: NodeId,
        _module: &CompiledModule,
    ) -> ThemeStack {
        self.mounted_bundle
            .as_ref()
            .map_or_else(ThemeStack::new, |mount| mount.row_theme_names(container))
    }

    pub(super) fn ensure_root(&self, tree: &UiTree) -> Checked<()> {
        for id in [self.root, self.surface] {
            if id != NodeId::default() && tree.kind(id).is_none() {
                return Err(PatchError::MissingNode(id).into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::FretBundle;

    #[test]
    fn mount_row_template_admits_internal_and_entry_templates_and_rejects_unknown() {
        let bytes = include_bytes!("../runtime/binary_fixtures/scopes.fretb");
        let bundle = FretBundle::from_fretb(bytes, &fret_loader::MountProfile::default()).unwrap();
        let internal = "scopes::Row";
        let options = super::super::CompiledBundleOptions {
            internal_row_entries: vec![internal.into()],
            ..Default::default()
        };
        let module =
            CompiledModule::from_verified_bundle_with_options(bundle, &[], options).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());

        assert!(
            module
                .mount(&mut tree, &mut store, internal, MountOptions::default())
                .is_err()
        );
        let mut row = module
            .mount_row_template(&mut tree, &mut store, internal, MountOptions::default())
            .unwrap();
        row.unmount(&mut tree, &mut store);

        let mut entry = module
            .mount_row_template(&mut tree, &mut store, "Row", MountOptions::default())
            .unwrap();
        entry.unmount(&mut tree, &mut store);

        assert!(
            module
                .mount_row_template(&mut tree, &mut store, "MissingRow", MountOptions::default())
                .is_err()
        );
    }

    #[cfg(feature = "source")]
    #[test]
    fn mount_row_template_admits_package_exported_row_and_rejects_unreferenced_package_component() {
        let files = vec![
            (
                "app/fret.toml".into(),
                b"[package]\nname = \"row_test\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n"
                    .to_vec(),
            ),
            (
                "app/src/widgets.fret".into(),
                br#"@fret(1)
export(package) component PoolRow() {
    frame
}
export(package) component HiddenHelper() {
    frame
}
export component Host(row_template: String = "PoolRow") {
    frame
}
"#
                .to_vec(),
            ),
            (
                "app/src/main.fret".into(),
                br#"@fret(1)
import { Host } from "./widgets.fret"
export component Main() {
    Host()
}
"#
                .to_vec(),
            ),
        ];
        let module = UiBlueprint::from_package_files("app", files)
            .unwrap()
            .compile(&[])
            .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let row_entry = "row_test::PoolRow";

        assert!(
            module
                .mount(&mut tree, &mut store, row_entry, MountOptions::default())
                .is_err()
        );
        let mut row = module
            .mount_row_template(&mut tree, &mut store, row_entry, MountOptions::default())
            .unwrap();
        // Reloading a row-template mount preserves row-pool admission (same & updated module).
        row.reload_module(&mut tree, &mut store, Arc::clone(&module))
            .unwrap();
        let updated_files = vec![
            (
                "app/fret.toml".into(),
                b"[package]\nname = \"row_test\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n"
                    .to_vec(),
            ),
            (
                "app/src/widgets.fret".into(),
                br#"@fret(1)
export(package) component PoolRow() {
    frame(w: 12dp)
}
export component Host(row_template: String = "PoolRow") {
    frame
}
"#
                .to_vec(),
            ),
            (
                "app/src/main.fret".into(),
                br#"@fret(1)
import { Host } from "./widgets.fret"
export component Main() {
    Host()
}
"#
                .to_vec(),
            ),
        ];
        let updated = UiBlueprint::from_package_files("app", updated_files)
            .unwrap()
            .compile(&[])
            .unwrap();
        row.reload_module(&mut tree, &mut store, updated).unwrap();
        // Reloading fails if the replacement drops the row template reference.
        let unreferenced_files = vec![
            (
                "app/fret.toml".into(),
                b"[package]\nname = \"row_test\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"src/main.fret\"\n"
                    .to_vec(),
            ),
            (
                "app/src/widgets.fret".into(),
                br#"@fret(1)
export(package) component PoolRow() {
    frame
}
export component Host() {
    frame
}
"#
                .to_vec(),
            ),
            (
                "app/src/main.fret".into(),
                br#"@fret(1)
import { Host } from "./widgets.fret"
export component Main() {
    Host()
}
"#
                .to_vec(),
            ),
        ];
        let unreferenced = UiBlueprint::from_package_files("app", unreferenced_files)
            .unwrap()
            .compile(&[])
            .unwrap();
        assert!(
            row.reload_module(&mut tree, &mut store, unreferenced)
                .is_err()
        );
        row.unmount(&mut tree, &mut store);

        for rejected in [
            "row_test::HiddenHelper",
            "HiddenHelper",
            "PoolRow",
            "Unknown",
        ] {
            assert!(
                module
                    .mount_row_template(&mut tree, &mut store, rejected, MountOptions::default())
                    .is_err(),
                "expected `{rejected}` to be rejected"
            );
        }
    }
}
