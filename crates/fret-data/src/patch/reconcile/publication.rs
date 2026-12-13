use super::controller::RetainedCandidatePaths;
use super::*;
use crate::frame::{EditSettlement, FrameMountInputs, PublishedBatch};
use crate::patch::events::StagedActions;
use crate::runtime::MountedBundle;
use crate::runtime::mount::{PreparedReload, ThemeTopology};
use std::collections::BTreeSet;

mod binary;
use binary::BundlePlan;

#[derive(Default)]
struct MountBatch<'a> {
    frame: FrameMountInputs<'a>,
    drain_actions: bool,
    layout_feedback: bool,
    replacement: Option<(MountToken, Arc<CompiledModule>)>,
    allow_direct: bool,
}

struct TreeMounts<'tree, 'mount> {
    tree: &'tree mut UiTree,
    mounts: SmallVec<[&'mount mut MountedBlueprint; 16]>,
    bundles: SmallVec<[&'mount mut MountedBundle; 16]>,
    actions: StagedActions,
    input: Option<fret_core::input::PublishedInput>,
    workspace: MountWorkspace,
}

#[derive(Default)]
pub(crate) struct MountWorkspace {
    candidates: SmallVec<[Option<PreparedMount>; 4]>,
    plans: SmallVec<[Option<PreparedApply>; 4]>,
    bundle_plans: SmallVec<[Option<BundlePlan>; 4]>,
    order: SmallVec<[OrderedMount; 4]>,
    retiring_theme_anchors: BTreeSet<NodeId>,
    presence: MountPresence,
}

impl MountWorkspace {
    fn clear(&mut self) {
        self.candidates.clear();
        self.plans.clear();
        self.bundle_plans.clear();
        self.order.clear();
        self.retiring_theme_anchors.clear();
        self.presence.clear();
    }

    fn structure(&self, index: MountIndex) -> Option<&PreparedReload> {
        match index {
            #[cfg(feature = "source")]
            MountIndex::Blueprint(index) => {
                self.plans[index].as_ref()?.bundle.as_ref()?.structure()
            }
            #[cfg(not(feature = "source"))]
            MountIndex::Blueprint(_) => None,
            MountIndex::Bundle(index) => self.bundle_plans[index].as_ref()?.structure(),
        }
    }

    fn reverse_exits(
        &mut self,
        tree: &mut UiTree,
        mounts: &mut [&mut MountedBlueprint],
        bundles: &mut [&mut MountedBundle],
    ) {
        #[cfg(not(feature = "source"))]
        let _ = mounts;
        for mount in &self.order {
            match mount.index {
                #[cfg(feature = "source")]
                MountIndex::Blueprint(index) => {
                    use crate::runtime::mount::PreparedBundleUpdate;
                    if let Some(current) = &mut mounts[index].mounted_bundle
                        && let Some(PreparedBundleUpdate::Structure(plan)) = self.plans[index]
                            .as_mut()
                            .and_then(|plan| plan.bundle.as_mut())
                    {
                        plan.reverse_exits(current, tree);
                    }
                }
                #[cfg(not(feature = "source"))]
                MountIndex::Blueprint(_) => {}
                MountIndex::Bundle(index) => {
                    if let Some(plan) = self.bundle_plans[index]
                        .as_mut()
                        .and_then(BundlePlan::structure_mut)
                    {
                        plan.reverse_exits(bundles[index], tree);
                    }
                }
            }
        }
    }
}

type MountPresence = SmallVec<[(MountIndex, SmallVec<[NodeId; 4]>); 4]>;

#[derive(Clone, Copy)]
enum MountIndex {
    Blueprint(usize),
    Bundle(usize),
}

struct OrderedMount {
    index: MountIndex,
    depth: usize,
    ordinal: usize,
}

impl<'tree, 'mount> TreeMounts<'tree, 'mount> {
    fn new(
        tree: &'tree mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
    ) -> Self {
        Self {
            tree,
            mounts: mounts.into_iter().collect(),
            bundles: SmallVec::new(),
            actions: StagedActions::default(),
            input: None,
            workspace: MountWorkspace::default(),
        }
    }

    fn has_bundles(&self) -> bool {
        if !self.bundles.is_empty() {
            return true;
        }
        #[cfg(feature = "source")]
        if self
            .mounts
            .iter()
            .any(|mount| mount.mounted_bundle.is_some())
        {
            return true;
        }
        false
    }

    fn reserve_theme_scopes(&mut self, store: &DataStore) -> Checked<()> {
        let workspace = &mut self.workspace;
        workspace.order.clear();
        let roots = self
            .mounts
            .iter()
            .enumerate()
            .map(|(index, mount)| (MountIndex::Blueprint(index), mount.root()))
            .chain(
                self.bundles
                    .iter()
                    .enumerate()
                    .map(|(index, mount)| (MountIndex::Bundle(index), mount.root())),
            );
        for (ordinal, (index, root)) in roots.enumerate() {
            workspace.order.push(OrderedMount {
                index,
                depth: mount_depth(self.tree, root),
                ordinal,
            });
        }
        workspace
            .order
            .sort_unstable_by_key(|mount| (mount.depth, mount.ordinal));
        let structures = || {
            workspace
                .order
                .iter()
                .filter_map(|mount| Some((mount.index, workspace.structure(mount.index)?)))
        };
        let (resident_growth, resident_containers) = store.row_theme_reservations(self.tree.id());
        let additions = structures().fold(resident_growth, |count, (_, plan)| {
            count.saturating_add(plan.theme_scope_additions())
        });
        if additions == 0 {
            return Ok(());
        }
        let mut topology = ThemeTopology::default();
        for (order, (index, plan)) in structures().enumerate() {
            let current = match index {
                #[cfg(feature = "source")]
                MountIndex::Blueprint(index) => self.mounts[index]
                    .mounted_bundle
                    .as_ref()
                    .expect("source bundle"),
                #[cfg(not(feature = "source"))]
                MountIndex::Blueprint(_) => unreachable!("source bundle"),
                MountIndex::Bundle(index) => &*self.bundles[index],
            };
            plan.record_theme_topology(current, self.tree, &mut topology, order);
        }
        // A resident window attaches all new row anchors under its live container.
        for &container in resident_containers {
            topology.record_anchor(container, usize::MAX);
        }
        topology.validate(self.tree).map_err(binary::bundle_issue)?;
        if self
            .tree
            .reserve_theme_scope_replacement(additions, |_| false)
        {
            return Ok(());
        }
        let retired: BTreeSet<_> = structures()
            .enumerate()
            .flat_map(|(order, (_, plan))| plan.retiring_theme_anchors(&topology, self.tree, order))
            .collect();
        if !self
            .tree
            .reserve_theme_scope_replacement(additions, |node| retired.contains(&node))
        {
            return Err(binary::bundle_issue(
                crate::runtime::mount::theme_scope_quota(),
            ));
        }
        workspace.retiring_theme_anchors = retired;
        Ok(())
    }
}

fn mount_depth(tree: &UiTree, root: NodeId) -> usize {
    std::iter::successors(tree.parent(root), |&node| tree.parent(node)).count()
}

impl PreparedApply {
    pub(super) fn layout_only() -> Self {
        Self {
            #[cfg(feature = "source")]
            bundle: None,
            replacement: None,
            container_sites: None,
            themes: None,
            reload: ReloadPlan::RuntimeUpdate,
            #[cfg(feature = "hot-reload")]
            prior: None,
            derived: 0,
            notifications: FxHashMap::default(),
            closing_layers: SmallVec::new(),
            plan: PreparedReconcile {
                reset_state: false,
                initial: false,
                initial_parent: None,
                interaction_limits: None,
                preflight_presence: false,
                desired: None,
                keymap: None,
                retained: GpuAdmissionBudget::default(),
                definitions: None,
                tokens: None,
            },
        }
    }
}

impl DataStore {
    /// Routes writes through this mount's projections of `source` to the host.
    /// Register before attaching controllers that cache a write route for storeless input.
    /// The registration belongs to the live mount and is removed when the mount retires.
    pub fn register_transactional_row_source(
        &mut self,
        mount: &MountedBlueprint,
        source: PathId,
    ) -> bool {
        mount.check_store(self).is_ok() && self.register_mount_row_writer(mount.token, source)
    }

    /// Settles all the supplied mounts as one batch while keeping queued input for publication.
    pub fn flush_mounts<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
    ) -> Result<crate::patch::PublishBatchId> {
        self.publish_mount_group(tree, mounts, None, false)
            .map(|batch| batch.id)
    }

    /// Publishes queued edits and all affected mounts before releasing host actions.
    pub fn publish_frame<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
    ) -> Result<PublishedBatch> {
        self.publish_mount_group(tree, mounts, None, true)
    }

    /// Publishes queued edits and ingress for several trees sharing this store.
    /// Supply the affected mounts with their owning trees. If any candidate is
    /// rejected, every tree keeps its queued input and ingress can be retried.
    /// On success, each tree's actions and receipts appear in input order, with
    /// a shared publication ID. An empty input leaves pending ingress queued.
    pub fn publish_frames<'tree, 'mount, Mounts>(
        &mut self,
        groups: impl IntoIterator<Item = (&'tree mut UiTree, Mounts)>,
    ) -> Result<Vec<PublishedBatch>>
    where
        Mounts: IntoIterator<Item = &'mount mut MountedBlueprint>,
    {
        let mut groups: SmallVec<[_; 1]> = groups
            .into_iter()
            .map(|(tree, mounts)| TreeMounts::new(tree, mounts))
            .collect();
        self.publish_mount_batches(
            &mut groups,
            &MountBatch {
                drain_actions: true,
                allow_direct: true,
                ..Default::default()
            },
            &mut (),
        )
        .map(SmallVec::into_vec)
    }

    pub(crate) fn publish_mount_group<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        metrics: Option<crate::frame::SurfaceFrameInput>,
        drain_actions: bool,
    ) -> Result<PublishedBatch> {
        self.publish_mount_batch(
            tree,
            mounts,
            MountBatch {
                frame: FrameMountInputs {
                    metrics,
                    ..Default::default()
                },
                drain_actions,
                allow_direct: true,
                ..Default::default()
            },
            &mut (),
        )
    }

    #[doc(hidden)]
    pub fn publish_mounts_with<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        metrics: Option<crate::frame::SurfaceFrameInput>,
        drain_actions: bool,
        controllers: &mut impl MountPublication,
    ) -> Result<PublishedBatch> {
        self.publish_mount_batch(
            tree,
            mounts,
            MountBatch {
                frame: FrameMountInputs {
                    metrics,
                    ..Default::default()
                },
                drain_actions,
                ..Default::default()
            },
            controllers,
        )
    }

    #[doc(hidden)]
    #[cfg(feature = "hot-reload")]
    pub fn reload_mount_with(
        &mut self,
        tree: &mut UiTree,
        mount: &mut MountedBlueprint,
        blueprint: UiBlueprint,
        controllers: &mut impl MountPublication,
    ) -> Result<()> {
        self.reload_mount_group_with(tree, mount, blueprint, [], controllers)
    }

    /// Reloads one source and admits any supplied peer mounts in the same publication.
    #[cfg(feature = "hot-reload")]
    pub fn reload_mount_group_with<'mount>(
        &mut self,
        tree: &mut UiTree,
        mount: &'mount mut MountedBlueprint,
        blueprint: UiBlueprint,
        peers: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        controllers: &mut impl MountPublication,
    ) -> Result<()> {
        mount.check_owner(tree, self)?;
        mount.retire_if_lost(tree, self);
        mount.ensure_mounted(self)?;
        let source = Arc::new(blueprint);
        let program = mount
            .compile_patch(self, &source, None)
            .map_err(|error| source.attach_error_source(error.into()))?;
        let batch = MountBatch {
            replacement: Some((mount.token, program)),
            ..Default::default()
        };
        self.publish_mount_batch(
            tree,
            std::iter::once(mount).chain(peers),
            batch,
            controllers,
        )
        .map(|_| ())
        .map_err(|error| source.attach_error_source(error))
    }

    fn publish_mount_batch<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        batch: MountBatch<'_>,
        controllers: &mut impl MountPublication,
    ) -> Result<PublishedBatch> {
        self.publish_mount_batches(&mut [TreeMounts::new(tree, mounts)], &batch, controllers)
            .map(|mut published| published.pop().expect("one tree published"))
    }

    fn publish_mount_batches(
        &mut self,
        groups: &mut [TreeMounts<'_, '_>],
        batch: &MountBatch<'_>,
        controllers: &mut impl MountPublication,
    ) -> Result<SmallVec<[PublishedBatch; 1]>> {
        let mut workspaces = std::mem::take(&mut self.mount_workspaces);
        for group in &mut *groups {
            group.workspace = workspaces.pop().unwrap_or_default();
        }
        let result = self.publish_prepared_groups(groups, batch, controllers);
        for group in groups.iter_mut().rev() {
            group.workspace.clear();
            workspaces.push(std::mem::take(&mut group.workspace));
        }
        self.mount_workspaces = workspaces;
        result
    }

    fn publish_prepared_groups(
        &mut self,
        groups: &mut [TreeMounts<'_, '_>],
        batch: &MountBatch<'_>,
        controllers: &mut impl MountPublication,
    ) -> Result<SmallVec<[PublishedBatch; 1]>> {
        if groups.is_empty() {
            return Ok(SmallVec::new());
        }
        for group in &mut *groups {
            let epoch = batch.frame.frame_epoch.or_else(|| {
                batch
                    .frame
                    .metrics
                    .and_then(crate::frame::SurfaceFrameInput::frame_epoch)
            });
            let begin_frame = !batch.layout_feedback
                && (epoch.is_some()
                    || group.tree.active_frame_epoch().is_some()
                    || group.has_bundles());
            let TreeMounts {
                tree,
                mounts,
                bundles,
                ..
            } = group;
            for mount in &*mounts {
                mount.check_owner(tree, self)?;
            }
            for bundle in &*bundles {
                bundle
                    .check_owner_identity(tree, self)
                    .map_err(binary::bundle_issue)?;
            }
            if mounts.len() > 1 {
                mounts.sort_by_key(|mount| mount_depth(tree, mount.root()));
            }
            tree.defer_observer_invalidations(|tree| {
                // Frame-owned reclamation can invalidate retained nodes. Run it
                // before taking the candidate's live-tree snapshot.
                if begin_frame {
                    tree.begin_mount_frame(epoch);
                }
                // External destruction revokes authority independently of admission.
                for mount in mounts {
                    mount.retire_if_lost(tree, self);
                }
                for mount in bundles {
                    mount
                        .retire_if_root_lost(tree, self)
                        .expect("validated bundle owner");
                }
                if batch.drain_actions {
                    tree.flush_drag_events();
                }
                self.retire_local_edit_occupants(tree);
                if !batch.layout_feedback {
                    self.release_delivered_projections(tree);
                }
            });
        }
        let mut store = self.begin_publication();
        let direct = batch.allow_direct
            && batch.frame.environment.is_none()
            && matches!(&*groups, [TreeMounts { tree, mounts, bundles, .. }]
                if !mounts.is_empty() && bundles.is_empty()
                    && batch.frame.metrics.is_none_or(|input| store.surface_metrics_unchanged(tree, input))
                    && mounts.iter().all(|mount| mount.can_flush_layout_directly(tree, &store))
                    && store.can_publish_layout_directly(tree, None, true));
        if !direct && let Err(error) = store.prepare_mount_batches(groups, batch, controllers) {
            store.reject_publication_for(groups.iter_mut().map(|group| &mut *group.tree));
            return Err(error.into());
        }
        store.start_projection([]);
        if !batch.layout_feedback {
            for group in &mut *groups {
                if direct {
                    group.actions = store.stage_frame_actions(group.tree, !batch.drain_actions);
                }
                store.hold_staged_action_projections(
                    group.tree,
                    group.actions.actions.iter().map(|item| &item.action),
                );
                let (actions, events) = group.actions.consumed;
                if actions != 0 || events != 0 {
                    group.input = Some(group.tree.hold_published_input(actions, events));
                }
            }
        }
        let projection = (|| -> Checked<()> {
            for group in &mut *groups {
                group.tree.defer_observer_invalidations(|tree| {
                    if direct {
                        store.sync_tree_language(tree);
                        Ok(())
                    } else {
                        store.publish_tree_mounts(
                            tree,
                            &mut group.mounts,
                            &mut group.bundles,
                            &mut group.workspace,
                            controllers,
                        )
                    }
                })?;
            }
            Ok(())
        })();
        if let Err(error) = projection {
            for group in &mut *groups {
                if let Some(input) = group.input.take() {
                    group.tree.restore_published_input(input);
                }
            }
            store.reject_publication_for(groups.iter_mut().map(|group| &mut *group.tree));
            return Err(error.into());
        }
        store.commit_publication_inputs();
        if let Some(reduced) = batch
            .frame
            .environment
            .and_then(|env| env.surface.reduced_motion)
        {
            groups[0].tree.set_reduced_motion(reduced);
        }
        for TreeMounts {
            tree,
            mounts,
            bundles,
            actions,
            workspace,
            ..
        } in &mut *groups
        {
            tree.defer_observer_invalidations(|tree| {
                actions.retire_settlements(tree);
                store.remember_local_receipts(tree, &actions.settlements);
                for (entry, changed) in workspace.presence.drain(..) {
                    match entry {
                        MountIndex::Blueprint(index) => {
                            let mount = &mut mounts[index];
                            mount.retire_if_lost(tree, &mut store);
                            controllers.commit(
                                tree,
                                &mut store,
                                mount,
                                &changed,
                                &actions.settlements,
                            );
                        }
                        MountIndex::Bundle(index) => {
                            let mount = &mut bundles[index];
                            mount
                                .retire_if_root_lost(tree, &mut store)
                                .expect("validated bundle owner");
                            controllers.commit_bundle(
                                tree,
                                &mut store,
                                mount,
                                &changed,
                                &actions.settlements,
                            );
                        }
                    }
                }
                for mount in &mut *mounts {
                    if !mount.retired && store.mount_changes(mount.token).is_some() {
                        mount.flush_changes(tree, &mut store, 0);
                    }
                }
                store.flush(tree);
                if batch.frame.metrics.is_none() && !batch.layout_feedback {
                    store.settle_focus_requests(tree, None);
                }
            });
        }
        let id = store.finish_publication_for(groups.iter_mut().map(|group| &mut *group.tree));
        drop(store);
        let published = groups
            .iter_mut()
            .map(|group| {
                if batch.layout_feedback {
                    return PublishedBatch {
                        id,
                        actions: Vec::new(),
                        confirmations: Vec::new(),
                        settlements: Vec::new(),
                    };
                }
                let actions = std::mem::take(&mut group.actions);
                group.tree.defer_observer_invalidations(|tree| {
                    self.deliver_mount_batch(tree, id, batch.drain_actions, actions)
                })
            })
            .collect();
        for group in groups {
            group.tree.flush_observer_invalidations();
        }
        Ok(published)
    }

    fn publish_tree_mounts(
        &mut self,
        tree: &mut UiTree,
        mounts: &mut [&mut MountedBlueprint],
        bundles: &mut [&mut MountedBundle],
        workspace: &mut MountWorkspace,
        controllers: &mut impl MountPublication,
    ) -> Checked<()> {
        self.release_reserved_overlays(tree);
        workspace.reverse_exits(tree, mounts, bundles);
        let MountWorkspace {
            plans,
            bundle_plans,
            order,
            retiring_theme_anchors,
            presence: changed_presence,
            ..
        } = workspace;
        // Closing layers use tree-local NodeIds.
        self.set_closing_layers(
            plans
                .iter()
                .flatten()
                .flat_map(|plan| plan.closing_layers.iter())
                .chain(
                    bundle_plans
                        .iter()
                        .flatten()
                        .flat_map(|plan| plan.closing_layers.iter()),
                )
                .copied(),
        );
        self.sync_tree_language(tree);
        for node in std::mem::take(retiring_theme_anchors) {
            tree.release_retiring_theme_anchor(node);
        }
        for entry in order.iter().map(|mount| mount.index) {
            let mut presence = SmallVec::new();
            match entry {
                MountIndex::Blueprint(index) => {
                    let mount = &mut mounts[index];
                    if let Some(plan) = plans[index].take()
                        && self.mount_changes(mount.token).is_some()
                        && !mount.retire_if_lost(tree, self)
                    {
                        #[cfg(feature = "source")]
                        if mount.mounted_bundle.is_some() {
                            presence = mount.publish_bundle_update(
                                tree,
                                self,
                                plan.replacement,
                                plan.bundle,
                            )?;
                            controllers.publish_resident_mounts(tree, self, mount);
                            changed_presence.push((entry, presence));
                            continue;
                        }
                        (_, presence) = mount.publish_apply(tree, self, plan);
                        mount.reap_frame_exits(tree, self, false);
                        controllers.publish_resident_mounts(tree, self, mount);
                    }
                }
                MountIndex::Bundle(index) => {
                    let mount = &mut bundles[index];
                    if let Some(plan) = bundle_plans[index].take()
                        && !mount
                            .retire_if_root_lost(tree, self)
                            .map_err(binary::bundle_issue)?
                    {
                        presence = plan.publish(tree, self, mount)?;
                    }
                }
            }
            changed_presence.push((entry, presence));
        }
        Ok(())
    }

    fn deliver_mount_batch(
        &mut self,
        tree: &mut UiTree,
        id: crate::patch::PublishBatchId,
        drain_actions: bool,
        mut actions: StagedActions,
    ) -> PublishedBatch {
        self.retire_local_edit_occupants(tree);
        for fault in actions.faults.drain(..) {
            tree.record_diagnostic(fault);
        }
        let (actions, confirmations, settlements) = if drain_actions {
            if let Some(mut deferred) = self.deferred_frame_actions.remove(&tree.id()) {
                deferred.append(actions);
                actions = deferred;
            }
            self.finish_frame_actions(tree, actions)
        } else {
            actions.retire_settlements(tree);
            let settlements = actions.settlements.clone();
            if actions.has_output() {
                self.deferred_frame_actions
                    .entry(tree.id())
                    .or_default()
                    .append(actions);
            }
            (Vec::new(), Vec::new(), settlements)
        };
        PublishedBatch {
            id,
            actions,
            confirmations,
            settlements,
        }
    }

    fn prepare_mount_batches(
        &mut self,
        groups: &mut [TreeMounts<'_, '_>],
        batch: &MountBatch<'_>,
        controllers: &mut impl MountPublication,
    ) -> Checked<()> {
        self.admit_joint_resources();
        self.prepare_mount(MountToken::default(), |store| {
            batch.frame.stage(groups[0].tree, store);
            store.sync_localizer();
            if !batch.layout_feedback {
                store.stage_ingress();
                for group in &mut *groups {
                    group.actions = store.stage_frame_actions(group.tree, !batch.drain_actions);
                }
            }
            store.settle_on(None, single_tree(groups))
        })?;

        let mount_count: usize = groups
            .iter()
            .map(|group| group.mounts.len() + group.bundles.len())
            .sum();
        for _ in 0..mount_count.saturating_add(32) {
            let revision = self.staged_revision();
            let result = self.prepare_mount_admissions(groups, batch, controllers);
            if revision == self.staged_revision() {
                result?;
                for group in &mut *groups {
                    group.reserve_theme_scopes(self)?;
                    self.validate_overlay_reservations(group.tree)
                        .map_err(|error| {
                            binary::bundle_issue(crate::runtime::mount::sandbox_interaction_error(
                                error,
                            ))
                        })?;
                }
                return self.validate_gpu_reservations();
            }
            self.restart_mount_admission();
        }
        Err(invalid(
            Span::default(),
            "resident mount admission inputs do not settle",
        )
        .into())
    }

    fn prepare_mount_admissions(
        &mut self,
        groups: &mut [TreeMounts<'_, '_>],
        batch: &MountBatch<'_>,
        controllers: &mut impl MountPublication,
    ) -> Checked<()> {
        for TreeMounts {
            tree,
            mounts,
            actions,
            workspace,
            ..
        } in &mut *groups
        {
            workspace.candidates.clear();
            tree.defer_observer_invalidations(|tree| -> Checked<()> {
                for mount in mounts {
                    mount.check_owner(tree, self)?;
                    workspace
                        .candidates
                        .push(self.mount_changes(mount.token).is_some().then(|| {
                            self.prepare_frame_mount(
                                tree,
                                mount,
                                batch,
                                &actions.settlements,
                                controllers,
                                None,
                            )
                        }));
                }
                Ok(())
            })?;
        }
        self.settle_mount_candidates(groups, batch, controllers)?;
        for group in &mut *groups {
            let workspace = &mut group.workspace;
            workspace.plans.clear();
            for candidate in workspace.candidates.drain(..) {
                workspace
                    .plans
                    .push(candidate.map(|plan| plan.result).transpose()?);
            }
        }

        for TreeMounts {
            tree,
            mounts,
            bundles,
            workspace:
                MountWorkspace {
                    plans,
                    bundle_plans,
                    ..
                },
            actions,
            ..
        } in &mut *groups
        {
            tree.defer_observer_invalidations(|tree| {
                bundle_plans.clear();
                for mount in &*bundles {
                    bundle_plans.push(
                        (mount.root() != NodeId::default())
                            .then(|| {
                                BundlePlan::prepare(
                                    tree,
                                    self,
                                    mount,
                                    &actions.settlements,
                                    controllers,
                                )
                            })
                            .transpose()?,
                    );
                }
                for (mount, plan) in mounts.iter().zip(plans.iter_mut()) {
                    if let Some(plan) = plan {
                        #[cfg(feature = "source")]
                        if mount.mounted_bundle.is_some() {
                            self.prepare_bundle_frame(tree, mount, plan, controllers)?;
                        }
                        self.admit_frame_mount(tree, mount, plan, controllers)?;
                    }
                }
                Ok::<_, crate::sandbox::ValidationIssue>(())
            })?;
        }
        self.check_affected_mounts(
            |id| {
                groups
                    .iter()
                    .find(|group| group.tree.id() == id)
                    .map(|group| &*group.tree)
            },
            |owner| {
                groups.iter().any(|group| {
                    group.mounts.iter().any(|mount| mount.token == owner)
                        || group
                            .bundles
                            .iter()
                            .any(|mount| mount.publication_owner() == Some(owner))
                })
            },
        )
    }

    fn settle_mount_candidates(
        &mut self,
        groups: &mut [TreeMounts<'_, '_>],
        batch: &MountBatch<'_>,
        controllers: &mut impl MountPublication,
    ) -> Checked<()> {
        // An expansion can update another mount's inputs. Settle only ranked work and
        // rebuild candidates affected by a newly staged source or controller projection.
        let count: usize = groups
            .iter()
            .map(|group| group.workspace.candidates.len())
            .sum();
        for _ in 0..count.saturating_add(32) {
            self.prepare_mount(MountToken::default(), |store| {
                store.settle_on(None, single_tree(groups))
            })?;
            let mut changed = false;
            for TreeMounts {
                tree,
                mounts,
                actions,
                workspace,
                ..
            } in &mut *groups
            {
                tree.defer_observer_invalidations(|tree| {
                    for (mount, plan) in mounts.iter().zip(&mut workspace.candidates) {
                        if let Some(plan) = plan
                            && (plan.needs_recheck
                                || self.staged_paths_since(plan.revision).any(|path| {
                                    plan.result.as_ref().map_or(true, |prepared| {
                                        self.mount_reads_for_admission(tree.id(), mount.token, path)
                                            || prepared.reads_for_admission(path)
                                            || plan.controller_inputs.contains(&path)
                                    })
                                }))
                        {
                            *plan = self.prepare_frame_mount(
                                tree,
                                mount,
                                batch,
                                &actions.settlements,
                                controllers,
                                plan.result
                                    .as_ref()
                                    .ok()
                                    .and_then(PreparedApply::desired_tree),
                            );
                            changed = true;
                        }
                    }
                });
            }
            if !changed {
                return Ok(());
            }
        }
        Err(invalid(Span::default(), "mount admission inputs do not settle").into())
    }

    fn admit_frame_mount(
        &mut self,
        tree: &mut UiTree,
        mount: &MountedBlueprint,
        plan: &mut PreparedApply,
        controllers: &mut impl MountPublication,
    ) -> Checked<()> {
        let resident = controllers.has_resident_mounts(mount, plan.replacement.is_some());
        let admission = controllers.admission(mount);
        if !resident && admission.is_none() {
            return Ok(());
        }
        let program = plan.replacement.as_ref().unwrap_or(&mount.program);
        let candidate = ResidentMountCandidate {
            mount,
            program,
            reloading: plan.replacement.is_some(),
            candidate: plan.desired_tree().map(|desired| {
                let roots = desired.nodes.0.as_slice();
                (roots, retained_candidate_paths(tree, mount, program, roots))
            }),
            #[cfg(feature = "source")]
            bundle: mount.mounted_bundle.as_ref().and_then(|current| {
                plan.bundle
                    .as_ref()
                    .and_then(|bundle| bundle.structure())
                    .map(|structure| structure.controller_view(current))
            }),
        };
        if let Some(admission) = admission {
            self.prepare_mount(MountToken::default(), |store| {
                admission
                    .prepare(tree, store, mount, &candidate)
                    .map_err(Into::into)
            })?;
        }
        if resident {
            let (closing, _) = self.prepare_mount(MountToken::default(), |store| {
                controllers
                    .prepare_resident_mounts(tree, store, mount, &candidate)
                    .map_err(Into::into)
            })?;
            plan.closing_layers.extend(closing);
        }
        Ok(())
    }

    #[cfg(feature = "source")]
    fn prepare_bundle_frame(
        &mut self,
        tree: &mut UiTree,
        mount: &MountedBlueprint,
        plan: &mut PreparedApply,
        controllers: &mut impl MountPublication,
    ) -> Checked<()> {
        use crate::runtime::mount::{BundleReconcile, ReconcileAdmission};
        let current = mount.mounted_bundle.as_ref().expect("bundle mount");
        let program = plan.replacement.as_ref().unwrap_or(&mount.program);
        let force = controllers.pending(tree, self, mount)
            || self
                .mount_changes(mount.token)
                .is_some_and(|changes| changes.structural_dirty)
            || plan.replacement.is_some()
                && (controllers.has_resident_mounts(mount, true)
                    || controllers.admission(mount).is_some());
        let mut dormant = None;
        let mut outputs = crate::runtime::mount::ControllerOutputs::default();
        for _ in 0..96 {
            let (mut prepared, _) = self.prepare_mount(mount.token, |store| {
                let retained_output =
                    |node, name: &str| controllers.retained_output(mount, node, name);
                mount.prepare_bundle_update(
                    tree,
                    store,
                    plan.replacement.as_deref(),
                    BundleReconcile {
                        force: force || dormant.is_some() || !outputs.is_empty(),
                        dormant_children: dormant.as_ref(),
                        retained_output: Some(&retained_output),
                        controller_outputs: Some(&outputs),
                        admission: ReconcileAdmission::Deferred,
                        ..Default::default()
                    },
                )
            })?;
            if let Some(crate::runtime::mount::PreparedBundleUpdate::Structure(structure)) =
                &mut prepared
            {
                let (next, samples) = structure.prepare_controllers(
                    current,
                    Some(program),
                    self,
                    |store, candidate, edits| {
                        controllers.prepare(tree, store, mount, candidate, edits);
                    },
                );
                if next.is_some() || samples != outputs {
                    dormant = next.or(dormant);
                    outputs = samples;
                    continue;
                }
                self.prepare_mount(mount.token, |store| {
                    structure
                        .admit_overlays(current, tree, store)
                        .map_err(|error| mount.bundle_runtime_issue(&program.source, &error))?;
                    current
                        .admit_reconciliation(tree, store, structure)
                        .map_err(|error| mount.bundle_runtime_issue(&program.source, &error))
                })?;
                plan.closing_layers
                    .extend_from_slice(structure.closing_layers());
            } else {
                current.collect_closing_layers(tree, self, &mut plan.closing_layers);
            }
            plan.bundle = prepared;
            return Ok(());
        }
        Err(invalid(Span::default(), "controller panel mounts do not settle").into())
    }

    fn prepare_frame_mount(
        &mut self,
        tree: &mut UiTree,
        mount: &MountedBlueprint,
        batch: &MountBatch<'_>,
        settlements: &[EditSettlement],
        controllers: &mut impl MountPublication,
        previous_candidate: Option<&PreparedTree>,
    ) -> PreparedMount {
        let program = batch
            .replacement
            .as_ref()
            .filter(|(token, _)| *token == mount.token)
            .map(|(_, program)| program);
        let active_program = program.unwrap_or(&mount.program);
        let themes = mount.next_theme_stack(
            active_program,
            self,
            mount.theme_overrides.names(active_program),
        );
        let writes = FxHashSet::default();
        let force_reconcile = controllers.pending(tree, self, mount);
        let revision = self.staged_revision();
        #[cfg(feature = "source")]
        let is_bundle_mount = mount.mounted_bundle.is_some();
        #[cfg(not(feature = "source"))]
        let is_bundle_mount = false;
        let applied = if is_bundle_mount {
            let mut plan = PreparedApply::layout_only();
            plan.replacement = program.cloned();
            Ok(plan)
        } else if batch.replacement.is_none()
            && !force_reconcile
            && themes.is_none()
            && mount.can_flush_layout_directly(tree, self)
            && self.can_publish_layout_directly(tree, Some(mount.token), false)
        {
            // Controllers still stage outputs, validate admission, and commit in the
            // enclosing batch. The retained mount has no journaled changes of its own.
            Ok(PreparedApply::layout_only())
        } else {
            mount.prepare_apply(
                tree,
                self,
                program.map(|program| (Arc::clone(program), &writes)),
                themes,
                ApplyMode::Update,
                PrepareFlags {
                    presence: true,
                    controller_reconcile: force_reconcile,
                    previous_candidate,
                },
            )
        };
        let mut result = applied.map_err(|error| {
            program
                .map_or_else(|| mount.source(), |program| &program.source)
                .attach_error_source(error.into())
        });
        let output_revision = self.staged_revision();
        let mut controller_inputs = FxHashSet::default();
        if let Ok(prepared) = &mut result
            && let Some(desired) = &mut prepared.plan.desired
        {
            let mut outputs = SmallVec::new();
            let mut overrides = FxHashMap::default();
            #[cfg(feature = "source")]
            let mut bundle_overrides = FxHashMap::default();
            #[cfg(feature = "source")]
            let mut bundle_outputs = SmallVec::new();
            let mut pending: SmallVec<[_; 16]> = ControllerCandidate::siblings(
                tree,
                mount,
                program.unwrap_or(&mount.program),
                &desired.nodes.0,
                (Some(mount.root), mount.root),
                &[],
            )
            .rev()
            .collect();
            while let Some(candidate) = pending.pop() {
                pending.extend(candidate.children(tree, mount).rev());
                let node = candidate.desired().expect("expanded candidate");
                if !node.node.controller_outputs.is_empty()
                    || force_reconcile
                    || program.is_some()
                    || candidate
                        .source_program()
                        .custom_tag(candidate.tag())
                        .is_some()
                {
                    let path = candidate.path.clone();
                    let site = candidate.site;
                    controller_inputs.extend(
                        node.node
                            .properties()
                            .flat_map(|(_, Property(_, value, _))| {
                                if let PropertyValue::Bound(binding) = value {
                                    Some(binding.dependencies())
                                } else {
                                    None
                                }
                            })
                            .flatten(),
                    );
                    controllers.prepare(
                        tree,
                        self,
                        mount,
                        candidate,
                        &mut ControllerProjections {
                            site,
                            path: &path,
                            outputs: &mut outputs,
                            overrides: &mut overrides,
                            #[cfg(feature = "source")]
                            bundle_overrides: &mut bundle_overrides,
                            #[cfg(feature = "source")]
                            bundle_outputs: &mut bundle_outputs,
                        },
                    );
                }
            }
            drop(pending);
            for (path, dormant) in overrides {
                let mut children = &mut desired.nodes.0;
                for (index, &child) in path.iter().enumerate() {
                    let node = &mut children[child];
                    if index + 1 == path.len() {
                        node.controller_children_mounted = Some(!dormant);
                    }
                    children = &mut node.children;
                }
            }
            if !outputs.is_empty() {
                let output_stage = self.prepare_mount(MountToken::default(), |store| {
                    for (path, value) in outputs {
                        set_controller_output(store, path, &value);
                    }
                    Ok(())
                });
                debug_assert!(output_stage.is_ok());
            }
        } else if result.is_ok() {
            let output_stage = self.prepare_mount(MountToken::default(), |store| {
                controllers.stage(tree, store, mount, settlements);
                Ok(())
            });
            debug_assert!(output_stage.is_ok());
        }
        let needs_recheck = self.staged_revision() != output_revision;
        PreparedMount {
            result,
            revision,
            needs_recheck,
            controller_inputs,
        }
    }
}

fn single_tree<'a>(groups: &'a [TreeMounts<'_, '_>]) -> Option<&'a UiTree> {
    match groups {
        [group] => Some(group.tree),
        _ => None,
    }
}

fn retained_candidate_paths(
    tree: &UiTree,
    mount: &MountedBlueprint,
    program: &CompiledModule,
    roots: &[Desired],
) -> RetainedCandidatePaths {
    let mut retained = FxHashMap::default();
    let mut pending: SmallVec<[_; 16]> = ControllerCandidate::siblings(
        tree,
        mount,
        program,
        roots,
        (Some(mount.root), mount.root),
        &[],
    )
    .collect();
    while let Some(candidate) = pending.pop() {
        if let Some(node) = candidate.previous() {
            retained.insert(node, candidate.path.clone());
            if candidate
                .desired()
                .expect("expanded candidate")
                .controller_children_mounted
                .unwrap_or_else(|| !mount.dormant_children.contains(&node))
            {
                pending.extend(candidate.children(tree, mount));
            }
        }
    }
    retained
}
