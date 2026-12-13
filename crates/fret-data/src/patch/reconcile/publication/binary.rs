use super::*;
use crate::runtime::{
    BundleError,
    mount::{BundleReconcile, PreparedReload, ReconcileAdmission},
};

pub(super) struct BundlePlan {
    structure: Option<Box<PreparedReload>>,
    surface: NodeId,
    pub(super) closing_layers: SmallVec<[NodeId; 4]>,
}

impl DataStore {
    /// Publishes source and direct binary mounts on the same tree as one batch.
    /// Pending ingress and input are retained for retry if any mount rejects the candidate.
    pub fn publish_frame_with_bundles<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
    ) -> Result<PublishedBatch> {
        self.publish_mounts_and_bundles_with(tree, mounts, bundles, None, true, &mut ())
    }

    /// Runs controller preparation and settlement inside the shared frame publication.
    #[doc(hidden)]
    pub fn publish_mounts_and_bundles_with<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
        metrics: Option<crate::frame::SurfaceFrameInput>,
        drain_actions: bool,
        controllers: &mut impl MountPublication,
    ) -> Result<PublishedBatch> {
        self.publish_mounts_and_bundles_for_frame(
            tree,
            mounts,
            bundles,
            FrameMountInputs {
                metrics,
                ..Default::default()
            },
            drain_actions,
            controllers,
        )
    }

    /// Publishes within a logical frame, also when its dimensions were already published.
    #[doc(hidden)]
    pub fn publish_mounts_and_bundles_for_frame<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
        frame: FrameMountInputs<'_>,
        drain_actions: bool,
        controllers: &mut impl MountPublication,
    ) -> Result<PublishedBatch> {
        let mut group = TreeMounts::new(tree, mounts);
        group.bundles.extend(bundles);
        self.publish_mount_batches(
            &mut [group],
            &MountBatch {
                frame,
                drain_actions,
                ..Default::default()
            },
            controllers,
        )
        .map(|mut batches| batches.pop().expect("one tree published"))
    }

    /// Reconciles a published bundle group against settled layout within the current frame.
    #[doc(hidden)]
    pub fn publish_bundle_layout_feedback<'mount>(
        &mut self,
        tree: &mut UiTree,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
        controllers: &mut impl MountPublication,
    ) -> Result<()> {
        self.publish_mount_layout_feedback(tree, [], bundles, controllers)
            .map(|_| ())
    }

    /// Reconciles source and direct mounts against layout in the current frame.
    #[doc(hidden)]
    pub fn publish_mount_layout_feedback<'mount>(
        &mut self,
        tree: &mut UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
        controllers: &mut impl MountPublication,
    ) -> Result<crate::patch::PublishBatchId> {
        let mut group = TreeMounts::new(tree, mounts);
        group.bundles.extend(bundles);
        self.publish_mount_batches(
            &mut [group],
            &MountBatch {
                layout_feedback: true,
                ..Default::default()
            },
            controllers,
        )
        .map(|mut batches| batches.pop().expect("one tree published").id)
    }
}

impl BundlePlan {
    pub(super) fn structure(&self) -> Option<&PreparedReload> {
        self.structure.as_deref()
    }

    pub(super) fn structure_mut(&mut self) -> Option<&mut PreparedReload> {
        self.structure.as_deref_mut()
    }

    pub(super) fn prepare(
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        settlements: &[EditSettlement],
        controllers: &mut impl MountPublication,
    ) -> Checked<Self> {
        let owner = mount.publication_owner().unwrap_or_default();
        store.prepare_mount(owner, |store| {
            controllers.stage_bundle(tree, store, mount, settlements);
            Ok(())
        })?;
        let surface = mount.sandbox_presentation_surface(tree);
        let environment = mount.presentation_environment(tree, store, surface);
        #[cfg(feature = "source")]
        let (mut dormant, mut outputs) =
            (None, crate::runtime::mount::ControllerOutputs::default());
        for _ in 0..96 {
            #[cfg(feature = "source")]
            let reconcile = BundleReconcile {
                force: dormant.is_some()
                    || !outputs.is_empty()
                    || controllers.pending_bundle(tree, store, mount),
                dormant_children: dormant.as_ref(),
                retained_output: Some(&|node, name| {
                    controllers.retained_bundle_output(mount, node, name)
                }),
                controller_outputs: Some(&outputs),
                admission: ReconcileAdmission::Deferred,
                ..Default::default()
            };
            #[cfg(not(feature = "source"))]
            let reconcile = BundleReconcile {
                admission: ReconcileAdmission::Deferred,
                ..Default::default()
            };
            let (mut structure, _) = store.prepare_mount(owner, |store| {
                mount
                    .prepare_structure(tree, store, None, environment, reconcile)
                    .map_err(bundle_issue)
            })?;
            let mut closing_layers = SmallVec::new();
            if let Some(plan) = &mut structure {
                #[cfg(feature = "source")]
                {
                    let (next, samples) =
                        plan.prepare_controllers(mount, None, store, |store, candidate, edits| {
                            controllers.prepare_bundle_controller(store, mount, candidate, edits);
                        });
                    if next.is_some() || samples != outputs {
                        dormant = next.or(dormant);
                        outputs = samples;
                        continue;
                    }
                }
                store.prepare_mount(owner, |store| {
                    plan.admit_overlays(mount, tree, store)
                        .map_err(bundle_issue)?;
                    mount
                        .admit_reconciliation(tree, store, plan)
                        .map_err(bundle_issue)
                })?;
                closing_layers.extend_from_slice(plan.closing_layers());
            } else {
                store.prepare_mount(owner, |store| {
                    mount
                        .admit_sandbox_surface(tree, store, surface, environment)
                        .map_err(bundle_issue)
                })?;
                #[cfg(feature = "source")]
                mount.collect_closing_layers(tree, store, &mut closing_layers);
            }
            return Ok(Self {
                structure,
                surface,
                closing_layers,
            });
        }
        Err(invalid(Span::default(), "controller panel mounts do not settle").into())
    }

    pub(super) fn publish(
        self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Checked<SmallVec<[NodeId; 4]>> {
        mount.sync_surface_environment(tree, store, self.surface);
        mount
            .flush_admitted(tree, store, self.structure.map(|plan| *plan))
            .map_err(bundle_issue)?;
        mount.publish_sandbox_surface(store, tree, self.surface);
        Ok(mount.take_presence_changes())
    }
}

pub(super) fn bundle_issue(error: BundleError) -> ValidationIssue {
    match error {
        BundleError::Sandbox(issue) => issue,
        _ => invalid(Span::default(), error.to_string()).into(),
    }
}
