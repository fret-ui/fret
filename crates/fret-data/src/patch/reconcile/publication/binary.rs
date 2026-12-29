use super::*;
use crate::runtime::{
    BundleError, BundleMountOptions, FretBundle,
    mount::{
        BundleReconcile, BundleReplacement, PreparedBundleUpdate, PreparedReload,
        ReconcileAdmission, ReconcileMode, ReloadImpact,
    },
};

pub(super) struct BundlePlan {
    structure: Option<Box<PreparedReload>>,
    surface: NodeId,
    pub(super) closing_layers: SmallVec<[NodeId; 4]>,
}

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
            let owner = mount.publication_owner().unwrap_or_default();
            let mut prepared = prepare_bundle_candidate(
                tree,
                &mut store,
                mount,
                &[],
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
            mount.publish_replacement(prepared, tree, &mut store, host_environment)?;
            store.commit_publication_inputs();
            mount.clear_consumed_bundle_changes(&store);
            let presence = mount.take_presence_changes();
            controllers.commit_bundle(tree, &mut store, mount, &presence, &[]);
            store.flush(tree);
            store.settle_focus_requests(tree, None);
            store.finish_publication(tree);
            Ok(impact.map_or_else(Default::default, |impact| {
                impact.finish(mount, tree, &store)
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
        group.bundles.extend(bundles);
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
        let surface = mount.sandbox_presentation_surface(tree);
        let environment = mount.presentation_environment(tree, store, surface);
        let prepared = prepare_bundle_candidate(
            tree,
            store,
            mount,
            settlements,
            controllers,
            |tree, store, reconcile| {
                mount
                    .prepare_structure(tree, store, None, environment, reconcile)
                    .map(|plan| plan.map(PreparedBundleUpdate::Structure))
            },
        )
        .map_err(bundle_issue)?;
        let mut closing_layers = SmallVec::new();
        let structure = if let Some(PreparedBundleUpdate::Structure(mut plan)) = prepared {
            store.prepare_mount(owner, |store| {
                plan.admit_overlays(mount, tree, store)
                    .map_err(bundle_issue)?;
                mount
                    .admit_reconciliation(tree, store, &mut plan)
                    .map_err(bundle_issue)
            })?;
            closing_layers.extend_from_slice(plan.closing_layers());
            Some(plan)
        } else {
            store.prepare_mount(owner, |store| {
                mount
                    .admit_sandbox_surface(tree, store, surface, environment)
                    .map_err(bundle_issue)
            })?;
            mount.collect_closing_layers(tree, store, &mut closing_layers);
            None
        };
        Ok(Self {
            structure,
            surface,
            closing_layers,
        })
    }

    pub(super) fn publish(
        self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) -> Checked<SmallVec<[NodeId; 4]>> {
        tree.begin_style_reconciliation();
        mount.sync_surface_environment(tree, store, self.surface);
        let flushed = mount
            .flush_admitted(tree, store, self.structure.map(|plan| *plan))
            .map_err(bundle_issue);
        tree.end_style_reconciliation();
        flushed?;
        mount.publish_sandbox_surface(store, tree, self.surface);
        Ok(mount.take_presence_changes())
    }
}

fn prepare_bundle_candidate(
    tree: &mut UiTree,
    store: &mut DataStore,
    mount: &MountedBundle,
    settlements: &[EditSettlement],
    controllers: &mut impl MountPublication,
    mut prepare: impl FnMut(
        &mut UiTree,
        &mut DataStore,
        BundleReconcile<'_>,
    ) -> std::result::Result<Option<PreparedBundleUpdate>, BundleError>,
) -> std::result::Result<Option<PreparedBundleUpdate>, BundleError> {
    let owner = mount.publication_owner().unwrap_or_default();
    store
        .prepare_mount(owner, |store| {
            controllers.stage_bundle(tree, store, mount, settlements);
            Ok(store.settle_on(Some(tree)))
        })
        .map_err(BundleError::Sandbox)?;
    let mut dormant = None;
    let mut outputs = crate::runtime::mount::ControllerOutputs::default();
    for _ in 0..96 {
        let (prepared, _) = store.prepare_mount_result(owner, |store| {
            prepare(
                tree,
                store,
                BundleReconcile {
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
                },
            )
        })?;
        if let Some(PreparedBundleUpdate::Structure(plan)) = &prepared {
            let revision = store.value_revision();
            let ((next, next_outputs), _) = store.prepare_mount_result(owner, |store| {
                let candidate = plan.prepare_controllers(
                    mount,
                    None,
                    store,
                    &outputs,
                    |store, candidate, edits| {
                        controllers.prepare_bundle_controller(tree, store, mount, candidate, edits);
                    },
                );
                if store.value_revision() != revision {
                    store.settle_on(Some(tree));
                }
                Ok::<_, BundleError>(candidate)
            })?;
            if next.is_some() || next_outputs.is_some() || store.value_revision() != revision {
                dormant = next.or(dormant);
                if let Some(samples) = next_outputs {
                    outputs = samples;
                }
                continue;
            }
        }
        return Ok(prepared);
    }
    Err(BundleError::Mount {
        code: "E205",
        message: "controller outputs or panel mounts do not settle",
    })
}

pub(super) fn bundle_issue(error: BundleError) -> ValidationIssue {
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
