use super::*;
use crate::runtime::{
    BundleError, BundleMountOptions, FretBundle,
    mount::{
        BundleReconcile, BundleReplacement, PreparedBundleUpdate, PreparedReload,
        ReconcileAdmission, ReconcileMode, ReloadImpact,
    },
};

impl DataStore {
    /// Admits and publishes a replacement binary image within a controller transaction.
    #[doc(hidden)]
    pub fn reload_bundle_with(
        &mut self,
        tree: &mut UiTree,
        mount: &mut MountedBundle,
        bundle: &FretBundle,
        entry: &str,
        options: BundleMountOptions<'_>,
        controllers: &mut impl MountPublication,
    ) -> std::result::Result<crate::patch::PatchImpactReport, BundleError> {
        self.reload_binary(
            tree,
            mount,
            BundleReplacement {
                bundle,
                entry,
                options,
                mode: ReconcileMode::Reload,
                report_impact: true,
            },
            controllers,
        )
    }

    /// Admits a progressive bundle snapshot and settles its controllers in one publication.
    /// Rejected candidates leave the admitted tree and controller sessions live.
    pub fn reload_bundle_streaming_with(
        &mut self,
        tree: &mut UiTree,
        mount: &mut MountedBundle,
        bundle: &FretBundle,
        entry: &str,
        options: BundleMountOptions<'_>,
        controllers: &mut impl MountPublication,
    ) -> std::result::Result<crate::patch::PatchImpactReport, BundleError> {
        self.reload_binary(
            tree,
            mount,
            BundleReplacement {
                bundle,
                entry,
                options,
                mode: ReconcileMode::Streaming,
                report_impact: true,
            },
            controllers,
        )
    }

    pub(crate) fn reload_binary(
        &mut self,
        tree: &mut UiTree,
        mount: &mut MountedBundle,
        BundleReplacement {
            bundle,
            entry,
            options,
            mode,
            report_impact,
        }: BundleReplacement<'_>,
        controllers: &mut impl MountPublication,
    ) -> std::result::Result<crate::patch::PatchImpactReport, BundleError> {
        if self.publication_stage().is_some() {
            return Err(BundleError::Runtime {
                code: "E205",
                message: "cannot reload a bundle during a mount publication",
            });
        }
        mount.check_control_owner(tree, self)?;
        mount.check_binary_replacement()?;
        let mut store = self.begin_publication().map_err(BundleError::Sandbox)?;
        let result = tree.defer_observer_invalidations(|tree| {
            store
                .prepare_mount(MountToken::default(), |store| {
                    store.sync_localizer();
                    Ok(store.settle_on(Some(tree)))
                })
                .map_err(BundleError::Sandbox)?;
            let surface = mount.sandbox_presentation_surface(tree);
            let host_environment = options.environment;
            let options = BundleMountOptions {
                environment: store
                    .surface_environment(tree.id(), surface)
                    .or(host_environment),
                ..options
            };
            let owner = mount.binding_owner().unwrap_or_default();
            store
                .prepare_mount(owner, |store| {
                    controllers.stage(tree, store, mount, &[]);
                    Ok(store.settle_on(Some(tree)))
                })
                .map_err(BundleError::Sandbox)?;
            let mut prepared = prepare_bundle_candidate(
                tree,
                &mut store,
                mount,
                None,
                false,
                controllers,
                |tree, store, reconcile| {
                    mount
                        .prepare_replacement(
                            bundle,
                            entry,
                            tree,
                            store,
                            options,
                            BundleReconcile { mode, ..reconcile },
                        )
                        .map(Some)
                },
            )?
            .ok_or(BundleError::Runtime {
                code: "E205",
                message: "missing binary replacement plan",
            })?;
            if let PreparedBundleUpdate::Structure(plan) = &mut prepared {
                store.prepare_mount_result(owner, |store| {
                    mount.admit_mount_reconciliation(
                        tree,
                        store,
                        plan,
                        ReconcileAdmission::Standalone,
                    )
                })?;
            }
            store
                .validate_gpu_reservations()
                .map_err(BundleError::Sandbox)?;
            store
                .check_affected_mounts(
                    |id| (tree.id() == id).then_some(&*tree),
                    |token| token == owner,
                )
                .map_err(BundleError::Sandbox)?;
            let impact = report_impact.then(|| {
                ReloadImpact::prepare(
                    mount,
                    Some(&prepared),
                    tree,
                    &store,
                    Some(mount.root_instance()),
                    |_| None,
                    |_| None,
                )
            });
            store.start_projection(
                prepared
                    .structure()
                    .into_iter()
                    .flat_map(PreparedReload::closing_layers)
                    .copied(),
            );
            mount.publish_replacement(
                prepared,
                tree,
                &mut store,
                host_environment,
                options.virtual_adapters,
            )?;
            store.commit_publication_inputs();
            mount.clear_consumed_bundle_changes(&store);
            let presence = mount.take_presence_changes();
            controllers.commit_bundle(tree, &mut store, mount, &presence, &[]);
            store.flush(tree);
            store.settle_focus_requests(tree, None);
            store.finish_publication(tree);
            Ok(impact.map_or_else(Default::default, |impact| {
                let report = impact.finish(mount, tree, &store);
                mount.reload_impact = Some(Box::new(report.clone()));
                report
            }))
        });
        if result.is_err() {
            store.reject_publication(tree);
        } else {
            tree.flush_observer_invalidations();
        }
        result
    }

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
        group
            .mounts
            .extend(bundles.into_iter().map(FrameMount::Direct));
        self.publish_mount_batches(
            &mut [group],
            &MountBatch {
                frame,
                drain_actions,
                ..Default::default()
            },
            controllers,
        )
        .and_then(|mut batches| {
            batches
                .pop()
                .ok_or_else(|| invalid(Span::default(), "missing tree publication"))
        })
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
        group
            .mounts
            .extend(bundles.into_iter().map(FrameMount::Direct));
        self.publish_mount_batches(
            &mut [group],
            &MountBatch {
                layout_feedback: true,
                ..Default::default()
            },
            controllers,
        )
        .and_then(|mut batches| {
            batches
                .pop()
                .map(|batch| batch.id)
                .ok_or_else(|| invalid(Span::default(), "missing tree publication"))
        })
    }
}

pub(in crate::patch::reconcile) fn bundle_issue(error: BundleError) -> ValidationIssue {
    match error {
        BundleError::Sandbox(issue) => issue,
        BundleError::UnknownInputSeatRole => crate::sandbox::issue(
            ValidationKind::UnknownInputSeatRole,
            Span::default(),
            error.to_string(),
        ),
        _ => invalid(Span::default(), error.to_string()).into(),
    }
}
