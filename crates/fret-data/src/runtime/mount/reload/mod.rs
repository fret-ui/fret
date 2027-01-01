//! Bundle reload entry points and prepared updates.

use rustc_hash::FxHashSet;
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

use super::virtual_window::EditPins;
use super::{
    BundleError, BundleMountOptions, DataStore, FretBundle, Instance, MountLimitResource,
    MountedBundle, NodeId, UiTree, UiValue, VirtualAdapters, WriteTarget, build::ScopeSelection,
    rom, tree_error,
};
use crate::liveops::{LiveOpsReceipt, LiveOpsReloadPlan};

#[cfg(test)]
thread_local! {
    static LOOP_INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DISPLAY_ORDER_MERGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

mod commit;
mod keyed_loop;
pub(super) use keyed_loop::{KeyedLoopScratch, RetainedKeyedLoop};
mod pipeline;
mod plan;
mod prior;
mod recycle;
mod scoped;
#[cfg(all(test, feature = "source"))]
mod tests;
mod window;

pub(super) use commit::RowExit;
pub(super) use pipeline::MountCommitPipeline;
pub(crate) use plan::ReloadImpact;
pub(super) use prior::{
    PriorIndices, PriorOwnershipSnapshot, PriorSlots, PriorState, loop_identity,
    prior_diagnostic_path,
};
pub(super) use scoped::{ScopeScratch, isolated_node};
pub(super) use window::SpareSlot;
pub(crate) use window::{PreparedVirtualUpdate, VirtualUpdateScratch};

use super::virtual_window::{ReadingView, WindowGeometry, WindowTracks};
use plan::ReloadPlan;
use prior::unique_indices;

fn reads_lexical_direction(
    bundle: &FretBundle,
    frame: &Instance,
    crosses_boundary: impl Fn(Option<usize>) -> bool,
) -> bool {
    frame
        .actuals
        .iter()
        .map(|actual| (actual.theme_parent, actual.binding))
        .chain(frame.live_bindings.iter().map(|live| {
            let (_, anchor, binding) = live.input(None);
            (anchor, binding)
        }))
        .any(|(anchor, binding)| {
            crosses_boundary(anchor)
                && bundle.dag(binding.dag).is_some_and(|dag| {
                    dag.sources().any(|source| {
                        source.opcode == fret_loader::OP_LOAD_TOKEN
                            && source.a == 0
                            && matches!(source.b, 4 | 5 | 8)
                    })
                })
        })
}

pub(crate) type RetainedOutput<'a> = dyn Fn(NodeId, &str) -> Option<UiValue> + 'a;
pub(crate) type DeferChildren<'a> = dyn Fn(u64, u8, &str) -> bool + 'a;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ReconcileAdmission {
    #[default]
    Standalone,
    Deferred,
    RowWindow,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ReconcileMode {
    #[default]
    Update,
    Reload,
    Streaming,
}

impl ReconcileMode {
    pub(crate) fn replaces_image(self) -> bool {
        self != Self::Update
    }
}

pub(crate) struct BundleReplacement<'a> {
    pub(crate) bundle: &'a FretBundle,
    pub(crate) entry: &'a str,
    pub(crate) options: BundleMountOptions<'a>,
    pub(crate) mode: ReconcileMode,
    pub(crate) report_impact: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct ReloadInputSeats<'a> {
    pub(crate) presentation: (fret_core::SeatId, u64),
    pub(crate) roles: &'a [(SmolStr, fret_core::SeatId, u64)],
}

impl ReloadInputSeats<'_> {
    pub(crate) fn roles(&self) -> SmallVec<[(SmolStr, fret_core::SeatId); 4]> {
        self.roles
            .iter()
            .map(|(role, seat, _)| (role.clone(), *seat))
            .collect()
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct BundleReconcile<'a> {
    pub(crate) mode: ReconcileMode,
    pub(crate) reset: bool,
    pub(crate) force: bool,
    pub(crate) inherited_themes: Option<(&'a [u64], &'a super::RootStyle)>,
    pub(crate) dormant_children: Option<&'a FxHashSet<u64>>,
    pub(crate) defer_children: Option<&'a DeferChildren<'a>>,
    pub(crate) retained_output: Option<&'a RetainedOutput<'a>>,
    pub(crate) allows_deferred_display_staging: bool,
    pub(crate) controller_outputs: Option<&'a super::ControllerOutputs>,
    pub(crate) input_seats: Option<ReloadInputSeats<'a>>,
    pub(crate) admission: ReconcileAdmission,
    pub(crate) restricted_interaction: bool,
    pub(crate) edit_pins: Option<&'a EditPins>,
    pub(crate) window_only: bool,
    pub(crate) prior_tree: Option<&'a UiTree>,
    pub(crate) scopes: Option<super::build::ScopeSelection<'a>>,
}

#[derive(Clone, Copy)]
pub(super) enum MissingHandle {
    // Scoped candidates can carry handles outside the published range.
    Remove,
    // A newly published row must own every staged handle.
    Error,
}

pub(super) fn remap_handles<'a>(
    instances: impl IntoIterator<Item = &'a mut Instance>,
    ids: &rustc_hash::FxHashMap<NodeId, NodeId>,
    missing: MissingHandle,
) -> Result<(), BundleError> {
    for instance in instances {
        let remap = |node: &mut NodeId| -> Result<(), BundleError> {
            *node = *ids.get(node).ok_or(rom::INVALID)?;
            Ok(())
        };
        match missing {
            MissingHandle::Remove => instance.handles.retain(|_, (_, node)| remap(node).is_ok()),
            MissingHandle::Error => {
                for (_, node) in instance.handles.values_mut() {
                    remap(node)?;
                }
            }
        }
    }
    Ok(())
}

// The controller view is shared. Allocate the ordinal table only if a caller
// requests an anchor and resolve it in the existing staged-node binding pass.
type StagedAnchors = OnceLock<Box<[OnceLock<Arc<OnceLock<NodeId>>>]>>;

enum ReloadPayload {
    Staged {
        candidate: Box<MountedBundle>,
        staging: scoped::Staging,
    },
    KeyedLoops(keyed_loop::KeyedLoopPlan),
}

pub(crate) struct PreparedReload {
    payload: ReloadPayload,
    plan: Box<ReloadPlan>,
    events: Option<super::events::PreparedEvents>,
    anchors: StagedAnchors,
}

#[derive(Default)]
pub(crate) struct ThemeTopology {
    parents: BTreeMap<NodeId, NodeId>,
    reopened: BTreeSet<NodeId>,
    entering: BTreeMap<NodeId, usize>,
    anchors: Vec<(NodeId, usize)>,
}

impl ThemeTopology {
    pub(crate) fn record_anchor(&mut self, parent: NodeId, order: usize) {
        self.anchors.push((parent, order));
    }

    fn record_exit(&mut self, node: NodeId, before: usize) {
        self.entering
            .entry(node)
            .and_modify(|prior| *prior = (*prior).min(before))
            .or_insert(before);
    }

    fn is_exiting(&self, tree: &UiTree, node: NodeId, order: usize) -> bool {
        std::iter::successors(Some(node), |&node| {
            self.parents
                .get(&node)
                .copied()
                .or_else(|| tree.parent(node))
        })
        .any(|node| {
            tree.is_exit_snapshot_root(node) && !self.reopened.contains(&node)
                || self.entering.get(&node).is_some_and(|&exit| exit <= order)
        })
    }

    pub(crate) fn validate(&self, tree: &UiTree) -> Result<(), BundleError> {
        if self
            .anchors
            .iter()
            .any(|&(node, order)| self.is_exiting(tree, node, order))
        {
            return Err(super::mount_error(
                "E310",
                "theme anchor is inside an exiting snapshot",
            ));
        }
        Ok(())
    }
}

enum PublicationSource<'a> {
    Flush,
    Replacement(Option<&'a VirtualAdapters>),
}

pub(crate) enum PreparedBundleUpdate {
    Structure(Box<PreparedReload>),
    Presentation(super::presentation_reload::PresentationReload),
    Window(PreparedVirtualUpdate),
    Themes(ThemeUpdate),
}

pub(crate) struct ThemeUpdate {
    style: super::RootStyle,
    names: SmallVec<[u64; 4]>,
    changed: SmallVec<[super::pools::Address; 8]>,
}

impl PreparedBundleUpdate {
    pub(crate) fn structure(&self) -> Option<&PreparedReload> {
        match self {
            Self::Structure(plan) => Some(plan),
            Self::Presentation(_) | Self::Window(_) | Self::Themes(_) => None,
        }
    }
}

impl PreparedReload {
    pub(crate) fn next_dormancy(
        &self,
        decisions: rustc_hash::FxHashMap<u64, bool>,
    ) -> Option<FxHashSet<u64>> {
        let dormant = &self.candidate()?.bundle.dormant_children;
        // A controller only owns the decisions it supplies. An omitted decision
        // must not remount children suspended by the host or a different owner.
        if decisions
            .iter()
            .all(|(id, suspend)| dormant.contains(id) == *suspend)
        {
            return None;
        }
        let mut next = dormant.clone();
        for (id, suspend) in decisions {
            if suspend {
                next.insert(id);
            } else {
                next.remove(&id);
            }
        }
        Some(next)
    }

    pub(crate) fn controller_view<'a>(
        &'a self,
        current: &'a MountedBundle,
    ) -> Option<BundleCandidate<'a>> {
        let ReloadPayload::Staged { staging, candidate } = &self.payload else {
            return None;
        };
        Some(BundleCandidate {
            prepared: Some(self),
            current,
            candidate,
            tree: staging,
        })
    }

    pub(super) fn candidate(&self) -> Option<&MountedBundle> {
        match &self.payload {
            ReloadPayload::Staged { candidate, .. } => Some(candidate),
            ReloadPayload::KeyedLoops(_) => None,
        }
    }

    pub(super) fn retains_all_nodes(&self, count: usize) -> bool {
        self.plan.previous.len() == count
            && self.plan.previous.iter().all(Option::is_some)
            && self.plan.retiring_roots.is_empty()
            && self.plan.reset_sessions.is_empty()
    }

    pub(crate) fn row_parent_overlay_changes(
        &mut self,
        current: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
        rebind: bool,
    ) -> (usize, &[NodeId]) {
        if self.candidate().is_none_or(|c| c.bundle.sandbox.is_some()) {
            return (0, &[]);
        }
        if !rebind {
            self.plan_portal_closes(current, tree, store);
        }
        (
            self.new_overlays(current, tree, rebind),
            &self.plan.immediate_layer_closes,
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BundleCandidate<'a> {
    prepared: Option<&'a PreparedReload>,
    candidate: &'a MountedBundle,
    current: &'a MountedBundle,
    tree: &'a UiTree,
}

impl<'a> BundleCandidate<'a> {
    pub(crate) fn retained(current: &'a MountedBundle, tree: &'a UiTree) -> Self {
        Self {
            prepared: None,
            candidate: current,
            current,
            tree,
        }
    }

    pub(crate) fn is_rebuilt(self) -> bool {
        self.prepared.is_some()
    }

    pub(crate) fn mount(self) -> &'a MountedBundle {
        self.candidate
    }

    pub(crate) fn tree(self) -> &'a UiTree {
        self.tree
    }

    pub(crate) fn retained_root(self) -> NodeId {
        self.current.bundle.root
    }

    pub(crate) fn previous(self, staged: NodeId) -> Option<NodeId> {
        let Some(prepared) = self.prepared else {
            return self.current.is_live_node(staged).then_some(staged);
        };
        let index = self.mount().node_index(staged)?;
        prepared.plan.retained(self.current, index)
    }

    pub(crate) fn resets_session(self, previous: NodeId) -> bool {
        self.prepared
            .is_some_and(|prepared| prepared.plan.reset_sessions.contains(&previous))
    }

    pub(crate) fn staged(self, previous: NodeId) -> Option<NodeId> {
        let old = self.current.node_index(previous)?;
        let Some(prepared) = self.prepared else {
            return self.current.is_live_node(previous).then_some(previous);
        };
        prepared
            .plan
            .next_by_old
            .get(&old)
            .copied()
            .map(|index| self.mount().bundle.nodes[index].node)
    }

    pub(crate) fn identity(self, staged: NodeId) -> Option<u64> {
        let mount = self.mount();
        Some(
            mount.bundle.nodes[mount.node_index(staged)?]
                .identity
                .reload,
        )
    }

    pub(crate) fn anchor(self, staged: NodeId) -> Arc<std::sync::OnceLock<NodeId>> {
        let Some(prepared) = self.prepared else {
            return Arc::new(std::sync::OnceLock::from(staged));
        };
        let Some(index) = self.candidate.node_index(staged) else {
            return Arc::default();
        };
        let anchors = prepared.anchors.get_or_init(|| {
            (0..self.candidate.bundle.nodes.len())
                .map(|_| OnceLock::new())
                .collect()
        });
        Arc::clone(anchors[index].get_or_init(Arc::default))
    }

    pub(crate) fn property(self, store: &DataStore, staged: NodeId, name: &str) -> Option<UiValue> {
        if let Some(prepared) = self.prepared {
            let prior = prepared.prior(self.current);
            if let Some(value) = self.mount().deferred_sample(self.tree, store, staged, name) {
                self.mount()
                    .candidate_sample(Some(&prior), store, staged, &value)
                    .cloned()
            } else {
                self.mount()
                    .candidate_property(Some(&prior), store, staged, name)
                    .cloned()
            }
        } else {
            self.current
                .projected_property(self.tree, store, staged, name)
        }
    }

    pub(crate) fn evaluated_properties(
        self,
        store: &DataStore,
        staged: NodeId,
    ) -> SmallVec<[(&'a str, UiValue); 16]> {
        self.mount()
            .control_property_names(staged)
            .filter_map(|name| Some((name, self.property(store, staged, name)?)))
            .collect()
    }
}

impl MountedBundle {
    pub(crate) fn prepare_bundle_structure(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        adapters: Option<&VirtualAdapters>,
        environment: Option<crate::SurfaceEnvironment>,
        mut reconcile: BundleReconcile<'_>,
    ) -> Result<Option<PreparedBundleUpdate>, BundleError> {
        if let Some(names) = reconcile.inherited_themes {
            if !reconcile.reset
                && !reconcile.force
                && let Some(update) = self.prepare_theme_update(names)
                && !self.needs_projection_admission(tree, store, environment, reconcile)
                && !self.needs_portal_admission(tree, store, environment, reconcile)
                && self.structure_is_current(
                    tree,
                    store,
                    adapters.unwrap_or(&self.host.virtual_adapters),
                    environment,
                )
            {
                self.admit_live_choreography(tree, store, environment)?;
                return Ok(Some(PreparedBundleUpdate::Themes(update)));
            }
            reconcile.force = true;
        }
        if !reconcile.reset
            && !reconcile.force
            && let Some(adapters) = adapters
            && !self.needs_projection_admission(tree, store, environment, reconcile)
            && !self.needs_portal_admission(tree, store, environment, reconcile)
            && let Some(plan) = self.plan_virtual_update(tree, store, adapters, environment)?
        {
            self.admit_live_choreography(tree, store, environment)?;
            return Ok(Some(PreparedBundleUpdate::Window(plan)));
        }
        self.prepare_structure(tree, store, adapters, environment, reconcile)
            .map(|plan| plan.map(PreparedBundleUpdate::Structure))
    }

    fn prepare_theme_update(
        &self,
        (names, style): (&[u64], &super::RootStyle),
    ) -> Option<ThemeUpdate> {
        let changed = self.bundle.pools.theme_delta(
            (&self.bundle.inherited_row_themes, self.root_style()),
            (names, style),
        );
        if changed.iter().any(|&(schema, _)| {
            let schema = usize::from(schema);
            self.bundle.structural_theme_schemas[schema / 64] & (1 << (schema % 64)) != 0
        }) || self
            .bundle
            .lifecycle
            .invalidation
            .as_ref()
            .is_none_or(|dirty| dirty.theme_needs_projection_admission(&changed))
        {
            return None;
        }
        Some(ThemeUpdate {
            style: style.clone(),
            names: SmallVec::from_slice(names),
            changed,
        })
    }

    pub(crate) fn publish_theme_update(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        update: ThemeUpdate,
    ) -> Result<(), BundleError> {
        self.scratch.token_readbacks.dirty |= self.root_style().patch != update.style.patch;
        self.bundle.root_style = update.style;
        self.bundle.inherited_row_themes = update.names;
        self.refresh_event_inherited_themes();
        if !update.changed.is_empty() {
            self.bundle.motion_generation = self.bundle.motion_generation.wrapping_add(1);
            tree.note_subtree_appearance_snap(self.bundle.root);
            if let Some(mut dirty) = self.bundle.lifecycle.invalidation.take() {
                dirty.inherited_theme_changed(self, &update.changed);
                self.bundle.lifecycle.invalidation = Some(dirty);
            }
        }
        self.scratch.updating_theme = true;
        let result = self.flush_admitted(tree, store);
        self.scratch.updating_theme = false;
        result
    }
}

impl MountedBundle {
    fn needs_projection_admission(
        &self,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
        reconcile: BundleReconcile<'_>,
    ) -> bool {
        self.bundle.sandbox.is_some()
            && reconcile.admission == ReconcileAdmission::Deferred
            && self
                .bundle
                .lifecycle
                .invalidation
                .as_ref()
                .is_some_and(|dirty| {
                    dirty.needs_projection_admission(self, tree, store, environment)
                })
    }

    fn needs_portal_admission(
        &self,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
        reconcile: BundleReconcile<'_>,
    ) -> bool {
        // A host interaction scope can share its overlay budget across trusted bundles.
        reconcile.admission == ReconcileAdmission::Deferred
            && self
                .bundle
                .lifecycle
                .invalidation
                .as_ref()
                .is_some_and(|dirty| dirty.needs_portal_admission(self, tree, store, environment))
    }

    pub(crate) fn prepare_structure(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        adapters: Option<&VirtualAdapters>,
        environment: Option<crate::SurfaceEnvironment>,
        reconcile: BundleReconcile<'_>,
    ) -> Result<Option<Box<PreparedReload>>, BundleError> {
        let adapters = adapters.unwrap_or(&self.host.virtual_adapters);
        // These projections can reject an update without a change in topology.
        let project_in_staging =
            self.needs_projection_admission(tree, store, environment, reconcile)
                || self.needs_portal_admission(tree, store, environment, reconcile);
        let dependencies_current = self.structure_dependencies_current(tree, store, environment);
        let adapters_current = self
            .bundle
            .virtual_revisions
            .iter()
            .all(|(adapter, &revision)| {
                adapters.get(adapter).map(super::adapter_revision) == revision
            })
            && !self.edit_pins_expired(tree);
        if !reconcile.reset
            && !reconcile.force
            && !project_in_staging
            && dependencies_current
            && adapters_current
        {
            self.admit_live_choreography(tree, store, environment)?;
            return Ok(None);
        }
        let scopes = if self.scratch.scoped_tree.is_some()
            && self.host.mods.is_empty()
            && !reconcile.reset
            && !reconcile.force
            && !project_in_staging
            && !dependencies_current
            && adapters_current
            && reconcile.inherited_themes.is_none()
        {
            self.bundle
                .lifecycle
                .invalidation
                .as_ref()
                .and_then(|dirty| {
                    (!dirty.has_missing_visible(self, tree, store))
                        .then(|| dirty.changed_scopes(self))
                        .flatten()
                })
        } else {
            None
        };
        self.prepare_structure_rebuild(
            (tree, store),
            adapters,
            environment,
            reconcile,
            scopes.as_deref(),
            project_in_staging,
        )
        .map(Some)
    }

    #[inline(never)]
    fn prepare_structure_rebuild(
        &self,
        (tree, store): (&mut UiTree, &mut DataStore),
        adapters: &VirtualAdapters,
        environment: Option<crate::SurfaceEnvironment>,
        reconcile: BundleReconcile<'_>,
        scopes: Option<&[usize]>,
        project_in_staging: bool,
    ) -> Result<Box<PreparedReload>, BundleError> {
        let input_roles = reconcile.input_seats.map(|input| input.roles());
        let fields: Vec<_> = self
            .bundle
            .record_fields
            .iter()
            .map(|(&ty, fields)| {
                (
                    ty,
                    fields
                        .iter()
                        .map(|field| field.as_str())
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let options = BundleMountOptions {
            extern_paths: &self
                .bundle
                .bus
                .externs
                .values()
                .map(|entry| entry.path)
                .collect::<Vec<_>>(),
            actions: &self
                .bundle
                .bus
                .action_keys
                .keys()
                .map(|name| name.as_str())
                .collect::<Vec<_>>(),
            tags: &self.bundle.tags,
            allow_incomplete_parameters: self.host.inputs.entry.allow_incomplete_parameters,
            parameters: &self
                .host
                .inputs
                .entry
                .parameters
                .iter()
                .map(|(name, value)| (name.as_str(), value.clone()))
                .collect::<Vec<_>>(),
            record_fields: &fields
                .iter()
                .map(|(ty, fields)| (*ty, fields.as_slice()))
                .collect::<Vec<_>>(),
            package: self.host.inputs.entry.package_name.as_deref(),
            schema_names: &self
                .host
                .inputs
                .entry
                .schema_names
                .iter()
                .map(|name| name.as_str())
                .collect::<Vec<_>>(),
            environment: environment.or(self.host.host_environment),
            input_roles: input_roles
                .as_deref()
                .unwrap_or(&self.host.inputs.input_roles),
            presentation_seat: reconcile
                .input_seats
                .map_or(self.host.inputs.presentation_seat, |input| {
                    input.presentation.0
                }),
            virtual_adapters: Some(adapters),
            virtual_measured_capacity: self.host.inputs.virtual_measured_capacity,
            max_mount_nodes: self.host.inputs.max_mount_nodes,
            textures: &self
                .host
                .inputs
                .textures
                .iter()
                .map(|(&digest, &texture)| (digest, texture))
                .collect::<Vec<_>>(),
            icons: &self
                .host
                .inputs
                .icons
                .iter()
                .map(|(&digest, icon)| (digest, icon.clone()))
                .collect::<Vec<_>>(),
            named_icons: &self
                .host
                .inputs
                .named_icons
                .iter()
                .map(|(name, icon)| (name.as_str(), icon.clone()))
                .collect::<Vec<_>>(),
            cursors: &self
                .host
                .inputs
                .cursors
                .iter()
                .map(|(&digest, &cursor)| (digest, cursor))
                .collect::<Vec<_>>(),
            materials: &self
                .bundle
                .bus
                .material_bindings
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            profile: self.host.inputs.profile,
            row_context: None,
            inherited_row_themes: reconcile
                .inherited_themes
                .map(|(names, _)| names)
                .unwrap_or(&self.bundle.inherited_row_themes),
            sandbox: self
                .bundle
                .sandbox
                .as_ref()
                .map(|sandbox| sandbox.policy.as_ref()),
            namespace: self
                .bundle
                .sandbox
                .as_ref()
                .map(|sandbox| &sandbox.namespace),
            capture_properties: self.host.inputs.capture_properties,
            parent: None,
            host_schema_hash: None,
        };
        let window_only = !reconcile.force
            && !reconcile.reset
            && !project_in_staging
            && self.host.mods.is_empty()
            && self.bundle.sandbox.is_none()
            && reconcile
                .controller_outputs
                .is_none_or(super::ControllerOutputs::is_empty)
            && !self.virtual_rows_touch_ports()
            && environment.or(self.host.host_environment) == self.host.environment
            && self.structure_dependencies_current(tree, store, environment)
            && self
                .bundle
                .lifecycle
                .invalidation
                .as_ref()
                .is_some_and(|dirty| {
                    !dirty.paths_changed(self, store)
                        && !dirty.environment_changed(self, tree, store)
                })
            && (self.edit_pins_expired(tree)
                || self.bundle.virtual_revisions.iter().any(|(id, &revision)| {
                    adapters.get(id).map(super::adapter_revision) != revision
                }));
        let frames = scopes.map(|scopes| self.scope_context_frames(scopes));
        self.prepare_reconciliation(
            &self.bundle.program,
            &self.host.inputs.entry.name,
            (tree, store),
            options,
            BundleReconcile {
                scopes: scopes.zip(frames.as_deref()).map(|(indices, frames)| {
                    super::build::ScopeSelection {
                        indices,
                        frames,
                        entering: None,
                    }
                }),
                window_only,
                ..reconcile
            },
        )
    }

    pub(super) fn virtual_rows_touch_ports(&self) -> bool {
        self.bundle
            .virtual_windows
            .values()
            .flatten()
            .flat_map(|window| &window.rows)
            .any(|row| {
                self.bundle
                    .port_schedule
                    .has_native_output_in(row.nodes.clone())
                    || row
                        .frames
                        .clone()
                        .any(|frame| self.bundle.port_schedule.touches_frame(frame))
            })
    }

    pub(super) fn structure_is_current(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        adapters: &VirtualAdapters,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        self.structure_dependencies_current(tree, store, environment)
            && self
                .bundle
                .virtual_revisions
                .iter()
                .all(|(adapter, &revision)| {
                    adapters.get(adapter).map(super::adapter_revision) == revision
                })
            && !self.edit_pins_expired(tree)
    }

    fn structure_dependencies_current(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        let environment = environment.or(self.host.host_environment);
        let direction = MountCommitPipeline::direction(tree, store, self.bundle.root);
        let same_view = self.bundle.structure_environment == environment
            && self.bundle.structure_direction == direction;
        (match &self.bundle.lifecycle.invalidation {
            Some(dirty) => dirty.branches_match(self, store, tree, environment),
            None => {
                (self.bundle.loop_dags.is_empty()
                    || same_view
                        && self
                            .bundle
                            .loop_revisions
                            .iter()
                            .all(|(&path, &revision)| store.revision(path) == revision))
                    && self
                        .scratch
                        .branch_probe
                        .matches(self, store, tree, environment)
            }
        }) && self
            .bundle
            .lifecycle
            .invalidation
            .as_ref()
            .is_none_or(|dirty| !dirty.has_missing_visible(self, tree, store))
    }

    /// Maps committed LiveOps classes to the host refreshes for a mounted bundle.
    /// The returned plan leaves decoding and refresh timing to the host.
    pub fn liveops_reload_plan(receipt: &LiveOpsReceipt) -> LiveOpsReloadPlan {
        LiveOpsReloadPlan::from_receipt(receipt)
    }

    /// Admits a replacement App image before reconciling its retained nodes.
    /// Compatible state slots and node identities survive the reload, and active
    /// Mods are re-admitted in their original order against the replacement.
    pub fn reload(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
    ) -> Result<(), BundleError> {
        self.reload_image(bundle, entry, tree, store, options, false)
            .map(|_| ())
    }

    /// Reloads a verified image and reports retained identities and session changes.
    pub fn reload_with_impact(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
    ) -> Result<crate::patch::PatchImpactReport, BundleError> {
        self.reload_image(bundle, entry, tree, store, options, true)
    }

    /// Publishes a verified, progressively compiled snapshot of the same entry.
    /// Compatible lexical sites keep their nodes, local state, and live sessions.
    /// Retained nodes keep their entrance playback; new nodes can play entrances.
    /// Use the controller-aware reload when a runtime is attached to this mount.
    pub fn reload_streaming(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
    ) -> Result<(), BundleError> {
        store
            .reload_binary(
                tree,
                self,
                BundleReplacement {
                    bundle,
                    entry,
                    options,
                    mode: ReconcileMode::Streaming,
                    report_impact: false,
                },
                &mut (),
            )
            .map(|_| ())
    }

    /// Publishes a progressive snapshot and reports retained nodes and sessions.
    pub fn reload_streaming_with_impact(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
    ) -> Result<crate::patch::PatchImpactReport, BundleError> {
        store.reload_bundle_streaming_with(tree, self, bundle, entry, options, &mut ())
    }

    pub(crate) fn check_binary_replacement(&self) -> Result<(), BundleError> {
        if self.host.source_mount.is_some() {
            return Err(BundleError::Mount {
                code: "E205",
                message: "a source mount must be reloaded through its compiled module",
            });
        }
        Ok(())
    }

    fn reload_image(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        capture_impact: bool,
    ) -> Result<crate::patch::PatchImpactReport, BundleError> {
        self.check_binary_replacement()?;
        let host_environment = options.environment;
        let surface = self.sandbox_presentation_surface(tree);
        let environment = store
            .surface_environment(tree.id(), surface)
            .or(host_environment);
        let prepared = self.prepare_replacement(
            bundle,
            entry,
            tree,
            store,
            BundleMountOptions {
                environment,
                ..options
            },
            BundleReconcile::default(),
        )?;
        let impact = capture_impact.then(|| {
            ReloadImpact::prepare(self, Some(&prepared), tree, store, None, |_| None, |_| None)
        });
        let result = tree.with_style_reconciliation(|tree| {
            tree.defer_observer_invalidations(|tree| {
                self.publish_replacement(
                    prepared,
                    tree,
                    store,
                    host_environment,
                    options.virtual_adapters,
                )
            })
        });
        tree.flush_observer_invalidations();
        result?;
        Ok(impact.map_or_else(Default::default, |impact| {
            let report = impact.finish(self, tree, store);
            self.host.reload_impact = Some(Box::new(report.clone()));
            report
        }))
    }

    pub(crate) fn publish_replacement(
        &mut self,
        prepared: PreparedBundleUpdate,
        tree: &mut UiTree,
        store: &mut DataStore,
        host_environment: Option<crate::SurfaceEnvironment>,
        adapters: Option<&VirtualAdapters>,
    ) -> Result<(), BundleError> {
        if matches!(
            prepared,
            PreparedBundleUpdate::Window(_) | PreparedBundleUpdate::Themes(_)
        ) {
            return Err(rom::INVALID.into());
        }
        self.publish_prepared(
            tree,
            store,
            Some(prepared),
            PublicationSource::Replacement(adapters),
        )?;
        self.host.host_environment = host_environment;
        Ok(())
    }

    pub(crate) fn publish_update(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: Option<PreparedBundleUpdate>,
    ) -> Result<(), BundleError> {
        self.publish_prepared(tree, store, prepared, PublicationSource::Flush)
    }

    fn publish_prepared(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: Option<PreparedBundleUpdate>,
        source: PublicationSource<'_>,
    ) -> Result<(), BundleError> {
        use pipeline::MountCommitEnvelope;
        let envelope = match prepared {
            Some(PreparedBundleUpdate::Structure(plan)) => {
                let flush = matches!(source, PublicationSource::Flush);
                if flush {
                    self.begin_flush(tree, store)?;
                }
                self.publish_reconciliation(*plan, tree, store)?;
                if flush {
                    self.reap_row_exits(tree, store);
                }
                return Ok(());
            }
            Some(PreparedBundleUpdate::Presentation(plan)) => MountCommitEnvelope::Presentation(
                plan,
                match source {
                    PublicationSource::Flush => None,
                    PublicationSource::Replacement(adapters) => adapters,
                },
            ),
            Some(PreparedBundleUpdate::Window(plan)) => MountCommitEnvelope::Window(plan),
            Some(PreparedBundleUpdate::Themes(plan)) => MountCommitEnvelope::Themes(plan),
            None => MountCommitEnvelope::Projection,
        };
        MountCommitPipeline::publish(self, tree, store, envelope)
    }

    pub(crate) fn prepare_replacement(
        &self,
        bundle: &FretBundle,
        entry: &str,
        tree: &mut UiTree,
        store: &mut DataStore,
        options: BundleMountOptions<'_>,
        reconcile: BundleReconcile<'_>,
    ) -> Result<PreparedBundleUpdate, BundleError> {
        self.check_owner(tree, store)?;
        self.check_reload_header(bundle, options)?;
        // Explicit replacement providers supersede the queue. Otherwise admit the
        // requested snapshot, including inactive providers staged since the last flush.
        let options = BundleMountOptions {
            virtual_adapters: Some(
                options
                    .virtual_adapters
                    .unwrap_or_else(|| self.requested_adapters()),
            ),
            ..options
        };
        let mode = match reconcile.mode {
            ReconcileMode::Update | ReconcileMode::Reload => ReconcileMode::Reload,
            ReconcileMode::Streaming => ReconcileMode::Streaming,
        };
        if !reconcile.force
            && !store
                .staged_paths_since(0)
                .any(|path| self.reads_path(path))
            && !self.needs_portal_admission(tree, store, options.environment, reconcile)
            && let Some(mut prepared) =
                self.prepare_presentation_reload(bundle, entry, tree, store, options)
        {
            prepared.preserve_entrances = mode == ReconcileMode::Streaming;
            return Ok(PreparedBundleUpdate::Presentation(prepared));
        }
        self.prepare_reconciliation(
            bundle,
            entry,
            (tree, store),
            options,
            BundleReconcile { mode, ..reconcile },
        )
        .map(PreparedBundleUpdate::Structure)
    }

    fn check_reload_header(
        &self,
        bundle: &FretBundle,
        options: BundleMountOptions<'_>,
    ) -> Result<(), BundleError> {
        if let Some(pin) = self.host.inputs.host_schema_pin
            && bundle.host_schema_hash() != Some(pin)
        {
            return Err(fret_loader::LoadError::BindingOrVersionMismatch.into());
        }
        bundle.check_app_header(options)
    }

    #[inline(never)]
    pub(super) fn prepare_reconciliation(
        &self,
        bundle: &FretBundle,
        entry: &str,
        (tree, store): (&mut UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
        reconcile: BundleReconcile<'_>,
    ) -> Result<Box<PreparedReload>, BundleError> {
        self.check_owner(tree, store)?;
        self.check_reload_header(bundle, options)?;
        let checkpoint = store.action_interner().checkpoint();
        if let Some(scopes) = reconcile.scopes
            && reconcile
                .input_seats
                .is_none_or(|input| self.same_input_seats(input.presentation, input.roles))
            && self.scope_boundaries_allow_staging(scopes, tree, store, options.environment)
        {
            let scoped = self
                .prepare_scoped((tree, store), options, reconcile, scopes)
                .and_then(|mut prepared| {
                    if prepared.as_ref().is_some_and(|prepared| {
                        prepared.candidate().is_some_and(|candidate| {
                            self.scope_changes_external_links(scopes, candidate)
                        })
                    }) {
                        return Ok(None);
                    }
                    if reconcile.admission != ReconcileAdmission::Deferred
                        && let Some(prepared) = &mut prepared
                    {
                        self.admit_mount_reconciliation(
                            tree,
                            store,
                            prepared,
                            reconcile.admission,
                        )?;
                    }
                    Ok(prepared)
                });
            if !matches!(scoped, Ok(Some(_))) {
                store.action_interner_mut().rollback(checkpoint);
            }
            if let Some(prepared) = scoped? {
                return Ok(prepared);
            }
        }
        let reconcile = BundleReconcile {
            scopes: None,
            ..reconcile
        };
        let prepared = self
            .prepare_full_reconciliation(bundle, entry, (tree, store), options, reconcile)
            .and_then(|mut prepared| {
                if reconcile.admission != ReconcileAdmission::Deferred {
                    self.admit_mount_reconciliation(
                        tree,
                        store,
                        &mut prepared,
                        reconcile.admission,
                    )?;
                }
                Ok(prepared)
            });
        if prepared.is_err() {
            store.action_interner_mut().rollback(checkpoint);
        }
        prepared
    }

    pub(super) fn prepare_full_reconciliation(
        &self,
        bundle: &FretBundle,
        entry: &str,
        (tree, store): (&UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
        reconcile: BundleReconcile<'_>,
    ) -> Result<Box<PreparedReload>, BundleError> {
        let (mut candidate, mut staging) =
            self.prepare_reload(bundle, entry, store, options, tree, reconcile)?;
        let plan = self.plan_reload(&mut candidate, &staging, tree, store, reconcile)?;
        candidate.admit_virtual_extents(staging.tree_mut()?, tree, store, |index| {
            plan.retained(self, index)
        })?;
        Ok(Box::new(PreparedReload {
            payload: ReloadPayload::Staged { candidate, staging },
            plan,
            events: None,
            anchors: Default::default(),
        }))
    }

    fn scope_boundaries_allow_staging(
        &self,
        selection: ScopeSelection<'_>,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        let dirty = self.bundle.lifecycle.invalidation.as_ref();
        if self.links_touch_scope(selection)
            || dirty.is_some_and(|dirty| {
                // Standalone flushes can close a layer in the same update as a
                // structural change, before any exit snapshot exists.
                dirty.pending_native_outputs(self, store)
                    || dirty.has_dynamic_attachment()
                    || dirty.needs_portal_admission(self, tree, store, environment)
            })
            || selection.frames.iter().any(|&frame| {
                let instance = &self.bundle.instances[frame];
                reads_lexical_direction(&self.bundle.program, instance, |anchor| anchor.is_some())
            })
        {
            return false;
        }
        selection.indices.iter().all(|&scope| {
            let parent = self.bundle.scopes[scope].parent;
            let node = parent.map_or(self.bundle.root, |parent| self.bundle.nodes[parent].node);
            // The staged range lacks its controller's other parts, a live
            // exit ancestor's snapshot, and pending lexical direction overrides.
            self.part_owner_index(parent).is_none()
                && !tree.is_exiting_snapshot(node)
                && !crate::store::in_closing_layer(tree, node, &self.scratch.closing_layers)
                && !crate::store::in_closing_layer(tree, node, store.closing_layers())
                && std::iter::successors(Some(node), |&node| tree.parent(node)).all(|node| {
                    tree.authored_layout_direction(node)
                        .is_none_or(|direction| {
                            direction == fret_core::layout::LayoutDirection::Inherit
                        })
                        && self.node_index(node).is_none_or(|index| {
                            dirty.is_none_or(|dirty| {
                                !dirty.projects_direction(index) && !dirty.is_editor_group(index)
                            })
                        })
                })
        })
    }

    fn scope_changes_external_links(
        &self,
        selection: ScopeSelection<'_>,
        candidate: &Self,
    ) -> bool {
        // A new handle in a surviving lexical frame can resolve an attachment
        // whose directive lies outside the staged range, including a parked portal.
        self.bundle
            .lifecycle
            .invalidation
            .as_ref()
            .is_some_and(|dirty| {
                selection
                    .frames
                    .iter()
                    .zip(candidate.bundle.instances.iter())
                    .any(|(&live, staged)| {
                        staged
                            .handles
                            .keys()
                            .any(|&hash| dirty.attachment_reads_handle(live, hash))
                    })
            })
            || selection
                .indices
                .iter()
                .any(|&scope| self.bundle.scopes[scope].parent.is_some())
                && candidate
                    .bundle
                    .instances
                    .iter()
                    .skip(selection.frames.len())
                    .any(|instance| {
                        // A missing staged anchor here represents the lexical boundary.
                        // Keep value bindings that read it in the complete candidate.
                        reads_lexical_direction(&candidate.bundle.program, instance, |anchor| {
                            anchor.is_none()
                        })
                    })
    }
}

impl MountedBundle {
    #[inline(never)]
    fn prepare_reload(
        &self,
        bundle: &FretBundle,
        entry: &str,
        store: &mut DataStore,
        mut options: BundleMountOptions<'_>,
        tree: &UiTree,
        reconcile: BundleReconcile<'_>,
    ) -> Result<(Box<Self>, scoped::Staging), BundleError> {
        options.parent = None;
        let empty = VirtualAdapters::default();
        let adapters = options.virtual_adapters.unwrap_or(&empty);
        let mut edit_pins = EditPins::default();
        if !reconcile.reset {
            for (adapter, windows) in &self.bundle.virtual_windows {
                if self
                    .bundle
                    .virtual_revisions
                    .get(adapter)
                    .copied()
                    .flatten()
                    != adapters.get(adapter).map(super::adapter_revision)
                {
                    self.capture_edit_pins(
                        tree,
                        adapter,
                        adapters,
                        reconcile.mode,
                        &mut edit_pins,
                    )?;
                } else {
                    for window in windows.iter().filter(|window| !window.edit_pins.is_empty()) {
                        let pins: SmallVec<_> = window
                            .edit_pins
                            .iter()
                            .filter(|pin| pin.active(tree))
                            .cloned()
                            .collect();
                        if !pins.is_empty() {
                            edit_pins.insert(window.identity.key(reconcile.mode), pins);
                        }
                    }
                }
            }
        }
        let reconcile = BundleReconcile {
            edit_pins: Some(&edit_pins),
            prior_tree: Some(tree),
            restricted_interaction: options.sandbox.is_some()
                || !tree.same_interaction_mount(self.bundle.root, NodeId::default()),
            ..reconcile
        };
        let mut staging = scoped::Staging::new(tree, store, self.bundle.root);
        let mut candidate = bundle.mount_candidate(
            entry,
            staging.tree_mut()?,
            store,
            options,
            Some((self, reconcile)),
        )?;
        candidate.bundle.lifecycle.tables.virtual_placements.clear();
        candidate.bundle.lifecycle.tables.virtual_scrolls.clear();
        for (adapter, windows) in &mut candidate.bundle.virtual_windows {
            let next = candidate
                .host
                .virtual_adapters
                .get(adapter)
                .ok_or(rom::INVALID)?;
            for window in windows {
                window.geometry = WindowGeometry::default();
                if let Some((prior, old)) = self
                    .bundle
                    .virtual_windows
                    .get(adapter)
                    .and_then(|windows| {
                        windows.iter().find(|prior| {
                            prior.identity.key(reconcile.mode)
                                == window.identity.key(reconcile.mode)
                        })
                    })
                    .zip(self.host.virtual_adapters.get(adapter))
                    && let Some(parent) = prior.parent
                {
                    let parent = self.bundle.nodes[parent].node;
                    window.geometry.restore_from(
                        prior,
                        old,
                        WindowTracks {
                            snapshot: next,
                            admitted: &window.admitted,
                            budget: window.budget,
                        },
                        ReadingView {
                            scroll: tree.scroll_offset(parent),
                            axes: prior.scroll_axes(&self.bundle.nodes, tree),
                            layout: tree.surface_geometry_revision(parent),
                        },
                    )?;
                }
            }
        }
        if reconcile.input_seats.is_none() {
            for (&seat, &generation) in &self.host.inputs.seat_generations {
                if let Some(next) = candidate.host.inputs.seat_generations.get_mut(&seat) {
                    *next = generation;
                }
            }
        }
        let staged = staging.tree_mut()?;
        let mut prior_ids = Vec::new();
        for layer in &self.host.mods {
            if !layer.active
                || tree.mod_runtime_state(layer.id) != Some(super::ModRuntimeState::Active)
            {
                continue;
            }
            if let Ok(admission) = candidate.mount_mod(&layer.archive, staged, store)
                && let Some(id) = admission.id
            {
                prior_ids.push((id, layer.id));
            }
        }
        // The initial refresh settled lexical inputs. Restored geometry and Mods
        // can still change that projection before admission.
        if !candidate.bundle.virtual_windows.is_empty() || !prior_ids.is_empty() {
            candidate.refresh(staged, store)?;
            candidate.link_choreography(staged, store)?;
            candidate.install_layout_scopes(staged, store, Some(self))?;
        }
        candidate.install_queries(staged, store)?;
        if reconcile.input_seats.is_none() {
            for (role, seat) in &candidate.host.inputs.input_roles {
                let generation = self
                    .host
                    .inputs
                    .input_roles
                    .iter()
                    .any(|(prior_role, prior_seat)| (prior_role, prior_seat) == (role, seat))
                    .then(|| self.host.inputs.role_generations.get(role).copied())
                    .flatten();
                if let Some(next) = candidate.host.inputs.role_generations.get_mut(role) {
                    *next = generation.unwrap_or_else(|| tree.input_seat_generation(*seat));
                }
            }
            candidate.host.inputs.presentation_seat_generation =
                if candidate.host.inputs.presentation_seat == self.host.inputs.presentation_seat {
                    self.host.inputs.presentation_seat_generation
                } else {
                    tree.input_seat_generation(candidate.host.inputs.presentation_seat)
                };
        }
        for (layer, (staged, prior)) in candidate.host.mods.iter_mut().zip(prior_ids) {
            if layer.id != staged {
                return Err(rom::INVALID.into());
            }
            layer.id = prior;
        }
        Ok((candidate, staging))
    }
}
