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
        mount.discard_staged_text_hashes();
        tree.begin_editor_publication();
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
            let presence = mount.take_presence_changes();
            controllers
                .try_commit(tree, &mut store, mount, &presence, &[])
                .map_err(|error| BundleError::Sandbox(error.into()))?;
            store
                .take_row_publication_error()
                .map_err(BundleError::Sandbox)?;
            store.commit_publication_inputs();
            mount.clear_consumed_bundle_changes(&store);
            tree.finish_editor_publication(true);
            mount.commit_staged_text_hashes(tree);
            store.flush(tree);
            store.settle_focus_requests(tree, None);
            store.finish_publication(tree);
            Ok(impact.map_or_else(Default::default, |impact| {
                let report = impact.finish(mount, tree, &store);
                mount.record_reload_impact(report.clone());
                report
            }))
        });
        if result.is_err() {
            tree.finish_editor_publication(false);
            mount.discard_staged_text_hashes();
            store.reject_publication(tree);
        } else {
            tree.flush_observer_invalidations();
        }
        result
    }
}

impl From<BundleError> for crate::BlueprintError {
    fn from(error: BundleError) -> Self {
        bundle_issue(error).into()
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
