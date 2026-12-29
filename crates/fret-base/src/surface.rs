use std::time::Duration;

use fret_core::{
    FrameClockSample, FrameStage, NodeId, NodeKind, UiTree,
    layout::{AvailableSpace, Size},
    paint::PaintOverlay,
    text::{ResolvedTextStyle, TextLayoutCache},
};
use fret_data::{
    BlueprintError, DataStore,
    frame::{
        FrameEnvironment, FrameMountInputs, PublishedBatch, SurfaceFrame, SurfaceFrameInput,
        SurfaceFrameResult,
    },
    patch::{InstanceId, MountDelta, MountedBlueprint, PublishBatchId},
    runtime::MountedBundle,
};
use smallvec::SmallVec;

use crate::{BaseRuntime, runtime::value_outputs::BasePublication};

#[derive(Debug, Clone, Copy, Default)]
enum PublicationMode {
    #[default]
    Standalone,
    Host {
        capture: bool,
        stage: FrameStage,
    },
    LayoutFeedback {
        root: NodeId,
        allow_publication: bool,
    },
    PostLayout,
}

/// Runs a hostless retained surface frame with Base controls.
#[derive(Debug)]
pub struct UiSurfaceRuntime<'a> {
    /// Borrowed tree, data store, and text and paint resources for this frame.
    pub frame: SurfaceFrame<'a>,
    /// Controller runtime associated with the frame's tree and store.
    pub controls: &'a mut BaseRuntime,
    advanced: bool,
    metrics: Option<SurfaceFrameInput>,
    environment: Option<FrameEnvironment<'a>>,
    frame_epoch: Option<u64>,
    clock: Option<FrameClockSample>,
    mode: PublicationMode,
    feedback_pending: bool,
    feedback_checked: bool,
    additional_layout: bool,
    published: Option<PublishedBatch>,
    flushed: bool,
    retired_bundles: SmallVec<[InstanceId; 4]>,
    pending_complete_wakes: SmallVec<[NodeId; 2]>,
}

impl<'a> UiSurfaceRuntime<'a> {
    /// Borrows the surface frame and its controllers for one frame of work.
    pub fn new(frame: SurfaceFrame<'a>, controls: &'a mut BaseRuntime) -> Self {
        Self {
            frame,
            controls,
            advanced: false,
            metrics: None,
            environment: None,
            frame_epoch: None,
            clock: None,
            mode: PublicationMode::Standalone,
            feedback_pending: false,
            feedback_checked: false,
            additional_layout: false,
            published: None,
            flushed: false,
            retired_bundles: SmallVec::new(),
            pending_complete_wakes: SmallVec::new(),
        }
    }

    /// Supplies a clock sample shared by every projection of this tree frame.
    pub fn with_clock(mut self, clock: FrameClockSample) -> Self {
        self.frame.tree.sample_frame_time(clock.monotonic_ns);
        self.clock = Some(clock);
        self
    }

    /// Stages updated dimensions with the next mount publication.
    pub fn set_frame_metrics(&mut self, input: SurfaceFrameInput) {
        self.clock = self.clock.or(input.clock());
        if let Some(clock) = self.clock {
            self.frame.tree.sample_frame_time(clock.monotonic_ns);
        }
        self.metrics = Some(input);
        self.frame_epoch = input.frame_epoch();
    }

    /// Identifies the logical frame even when a flush has no metrics to publish.
    #[doc(hidden)]
    pub fn set_frame_epoch(&mut self, epoch: u64) {
        self.frame_epoch = Some(epoch);
    }

    /// Stages platform preferences and metrics with the next mount publication.
    #[doc(hidden)]
    pub fn set_frame_environment(&mut self, environment: FrameEnvironment<'a>) {
        self.environment = Some(environment);
    }

    /// Runs one admission through a host's mount hook.
    #[doc(hidden)]
    pub fn use_host_publication(&mut self, capture: bool) {
        self.mode = PublicationMode::Host {
            capture,
            stage: FrameStage::Publication,
        };
    }

    /// Runs an input-preparation flush through a host's mount hook without publishing or settling IME announcements.
    #[doc(hidden)]
    pub fn use_host_input_preparation(&mut self) {
        self.mode = PublicationMode::Host {
            capture: false,
            stage: FrameStage::InputArbitration,
        };
    }

    /// Whether the current flush is settling layout-dependent mounts.
    pub fn is_layout_feedback(&self) -> bool {
        matches!(
            self.mode,
            PublicationMode::LayoutFeedback { .. } | PublicationMode::PostLayout
        )
    }

    /// Whether the feedback hook has supplied its mounts, even when none needed work.
    #[doc(hidden)]
    pub fn has_checked_feedback(&self) -> bool {
        self.feedback_checked
    }

    /// Whether the host's mount flush hook has committed a publication.
    #[doc(hidden)]
    pub fn has_flushed(&self) -> bool {
        self.flushed
    }

    /// Drains the identities of retired direct mounts after publication.
    #[doc(hidden)]
    pub fn take_retired_bundles(&mut self) -> impl Iterator<Item = InstanceId> + use<> {
        std::mem::take(&mut self.retired_bundles).into_iter()
    }

    /// Advances the control clock once for this frame. Call before `flush` when
    /// driving a split frame so timed writes are visible to mounted bindings.
    pub fn advance(&mut self, dt: Duration) {
        if self.advanced {
            return;
        }
        let reduced_motion = self
            .environment
            .and_then(|environment| environment.surface.reduced_motion)
            .unwrap_or_else(|| self.frame.tree.reduced_motion());
        self.controls.defer_typewriter_wakes = true;
        if let Some(clock) = self.clock {
            if let Some(input) = self.metrics {
                input.with_clock(clock).catch_up_motion(self.frame.tree);
            } else {
                self.frame.tree.catch_up_frame_step(clock);
            }
            self.controls.advance_with_frame_preferences(
                self.frame.tree,
                self.frame.store,
                clock,
                reduced_motion,
            );
        } else if self
            .metrics
            .and_then(SurfaceFrameInput::frame_epoch)
            .is_none_or(|epoch| {
                self.controls
                    .accept_frame_epoch(self.frame.tree.id(), epoch)
            })
        {
            self.controls.advance_with_motion_preference(
                self.frame.tree,
                self.frame.store,
                self.controls.frame_counter().saturating_add(1),
                dt,
                reduced_motion,
            );
        }
        self.controls.defer_typewriter_wakes = false;
        for node in self.controls.deferred_typewriter_wakes.drain(..) {
            if !self.pending_complete_wakes.contains(&node) {
                self.pending_complete_wakes.push(node);
            }
        }
        self.advanced = true;
    }

    /// Advances controls, flushes the supplied mounts, then lays out and paints the surface.
    ///
    /// Custom intrinsic measurement uses [`Self::step_with_measure`].
    pub fn step<'mount>(
        self,
        input: SurfaceFrameInput,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.step_with_measure(input, mounts, |_, _, _, _, _| Size::ZERO)
    }

    /// Runs the default embedded frame and includes application paint in its retained draw stream.
    pub fn step_with_overlay<'mount>(
        self,
        input: SurfaceFrameInput,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        overlay: &mut dyn PaintOverlay,
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.step_with_layout(
            input,
            (mounts, []),
            |_, _, _, _| {},
            SurfaceFrameInput::layout,
            Some(overlay),
        )
    }

    /// Flushes mounted controls and retained values before layout and paint.
    pub fn step_with_measure<'mount>(
        self,
        input: SurfaceFrameInput,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        mut measure: impl FnMut(
            NodeId,
            &NodeKind,
            ResolvedTextStyle<'_>,
            Size<Option<f32>>,
            Size<AvailableSpace>,
        ) -> Size<f32>,
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.step_with_layout(
            input,
            (mounts, []),
            |_, _, _, _| {},
            |input, tree, text| input.layout_with_measure(tree, text, &mut measure),
            None,
        )
    }

    /// Flushes both mount kinds, settles container queries, and paints in one frame.
    /// The supplied layout runs for the initial solve and any geometry corrections.
    pub fn step_with_bundles<'mount>(
        self,
        input: SurfaceFrameInput,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
        layout: impl FnMut(SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.step_with_layout(input, (mounts, bundles), |_, _, _, _| {}, layout, None)
    }

    fn step_with_layout<'mount>(
        mut self,
        input: SurfaceFrameInput,
        (mounts, bundles): (
            impl IntoIterator<Item = &'mount mut MountedBlueprint>,
            impl IntoIterator<Item = &'mount mut MountedBundle>,
        ),
        mut receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
        mut layout: impl FnMut(SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        overlay: Option<&mut dyn PaintOverlay>,
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.begin_step(input);
        let mut mounts: SmallVec<[_; 16]> = mounts.into_iter().collect();
        let mut bundles: SmallVec<[_; 16]> = bundles.into_iter().collect();
        self.flush_tracking_publication(
            (
                mounts.iter_mut().map(|mount| &mut **mount),
                bundles.iter_mut().map(|bundle| &mut **bundle),
            ),
            &mut receive,
            None,
        )?;
        self.finish_with_mount_context(
            input,
            (&mut mounts, &mut bundles, receive),
            (),
            |(), input, tree, text| layout(input, tree, text),
            |()| overlay,
        )
    }

    fn begin_step(&mut self, input: SurfaceFrameInput) {
        self.frame.tree.admit_anim_frame_requests(input.root);
        self.set_frame_metrics(input);
        self.advance(elapsed(input));
    }

    /// Runs an embedded frame and dispatches tracked changes before layout.
    pub fn step_with_mount_deltas<'mount>(
        self,
        input: SurfaceFrameInput,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.step_with_layout(
            input,
            (mounts, []),
            receive,
            SurfaceFrameInput::layout,
            None,
        )
    }

    /// Runs an embedded frame with tracked changes and an application paint overlay.
    pub fn step_with_overlay_and_mount_deltas<'mount>(
        self,
        input: SurfaceFrameInput,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        overlay: &mut dyn PaintOverlay,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.step_with_layout(
            input,
            (mounts, []),
            receive,
            SurfaceFrameInput::layout,
            Some(overlay),
        )
    }

    /// Synchronizes mounts and control models before an input-frame layout or paint.
    pub fn flush<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
    ) -> Result<(), BlueprintError> {
        self.flush_with_mount_deltas(mounts, |_, _, _, _| {})
    }

    /// Broadcasts tracked, nonempty mount changes to an external controller before layout.
    /// A mount whose root was removed also delivers its final delta.
    pub fn flush_with_mount_deltas<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<(), BlueprintError> {
        self.flush_tracking_publication((mounts, []), receive, None)
    }

    /// Joins a mount owned by an independently dispatched controller to this publication.
    #[doc(hidden)]
    pub fn flush_with_controller_mount<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        (mount, controls): (&'mount mut MountedBlueprint, &mut BaseRuntime),
    ) -> Result<(), BlueprintError> {
        let instance = mount.root_instance();
        self.flush_tracking_publication(
            (mounts.into_iter().chain(Some(mount)), []),
            |_, _, _, _| {},
            Some((instance, controls)),
        )
    }

    fn flush_tracking_publication<'mount, 'bundle>(
        &mut self,
        (mounts, bundles): (
            impl IntoIterator<Item = &'mount mut MountedBlueprint>,
            impl IntoIterator<Item = &'bundle mut MountedBundle>,
        ),
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
        additional: Option<(InstanceId, &mut BaseRuntime)>,
    ) -> Result<(), BlueprintError> {
        self.flush_mounts(
            (mounts, bundles),
            receive,
            false,
            additional,
            FrameStage::Publication,
        )?;
        Ok(())
    }

    /// Settles source and verified mounts together and delivers committed source deltas.
    pub fn flush_with_bundles<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<(), BlueprintError> {
        self.flush_tracking_publication((mounts, bundles), receive, None)
    }

    /// Publishes pending authored edits and returns their host effects after commit.
    /// During a host publication the host owns delivery, so only the batch ID is returned.
    pub fn publish<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<PublishedBatch, BlueprintError> {
        self.flush_mounts((mounts, []), receive, true, None, FrameStage::Publication)
    }

    /// Publishes blueprint and direct bundle mounts with one admission and frame preparation.
    /// Pass the bundles to [`Self::finish_with_bundles`] to settle post-layout readers.
    pub fn publish_with_bundles<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<PublishedBatch, BlueprintError> {
        self.flush_mounts(
            (mounts, bundles),
            receive,
            true,
            None,
            FrameStage::Publication,
        )
    }

    /// Publishes actions with a mount and its independently dispatched controller.
    #[doc(hidden)]
    pub fn publish_with_controller_mount<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
        (mount, controls): (&'mount mut MountedBlueprint, &mut BaseRuntime),
    ) -> Result<PublishedBatch, BlueprintError> {
        let instance = mount.root_instance();
        self.flush_mounts(
            (mounts.into_iter().chain(Some(mount)), []),
            |_, _, _, _| {},
            true,
            Some((instance, controls)),
            FrameStage::Publication,
        )
    }

    /// Captures publication effects through a host's existing mount flush hook.
    #[doc(hidden)]
    pub fn capture_publication(&mut self) {
        self.use_host_publication(true);
    }

    #[doc(hidden)]
    pub fn take_publication(&mut self) -> Option<PublishedBatch> {
        self.published.take()
    }

    /// Refreshes bindings, virtual rows, and hit geometry before dispatching input.
    pub fn refresh_for_input<'mount>(
        &mut self,
        input: SurfaceFrameInput,
        mounts: impl IntoIterator<Item = &'mount mut MountedBlueprint>,
    ) -> Result<(), BlueprintError> {
        self.set_frame_metrics(input);
        if let Some(clock) = self.clock {
            self.controls
                .sample_timer_time(self.frame.tree, clock.monotonic_ns);
        }
        let mut mounts: SmallVec<[_; 16]> = mounts.into_iter().collect();
        self.flush_mounts(
            (mounts.iter_mut().map(|mount| &mut **mount), []),
            |_, _, _, _| {},
            false,
            None,
            FrameStage::InputArbitration,
        )?;
        self.layout_for_input_with_feedback(
            input,
            &mut mounts,
            |_, input, tree, text| input.layout(tree, text),
            |mounts, runtime| runtime.flush(mounts.iter_mut().map(|mount| &mut **mount)),
        )
    }

    /// Refreshes the pre-layout control projections after a caller's mount publication.
    pub fn refresh_input_state(&mut self) {
        self.controls.settle_logical_focus(self.frame.tree);
    }

    /// Resolves hit geometry with caller-provided measurement after publication.
    pub fn layout_for_input(
        &mut self,
        input: SurfaceFrameInput,
        mut layout: impl FnMut(SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
    ) -> Result<(), BlueprintError> {
        self.layout_for_input_with_feedback(
            input,
            &mut (),
            |(), input, tree, text| layout(input, tree, text),
            |(), _| Ok(()),
        )
    }

    /// Resolves input geometry and reconciles the participating mounts at settled metrics.
    #[doc(hidden)]
    pub fn layout_for_input_with_feedback<T, E: From<BlueprintError>>(
        &mut self,
        input: SurfaceFrameInput,
        context: &mut T,
        layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        feedback: impl FnMut(&mut T, &mut UiSurfaceRuntime<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        solve_surface_layout(
            (&mut self.frame, self.controls),
            input,
            context,
            layout,
            feedback,
        )
    }

    fn flush_mounts<'mount, 'bundle>(
        &mut self,
        (mounts, bundles): (
            impl IntoIterator<Item = &'mount mut MountedBlueprint>,
            impl IntoIterator<Item = &'bundle mut MountedBundle>,
        ),
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
        publish_actions: bool,
        mut additional: Option<(InstanceId, &mut BaseRuntime)>,
        stage: FrameStage,
    ) -> Result<PublishedBatch, BlueprintError> {
        if self.flushed && !matches!(self.mode, PublicationMode::Standalone) {
            return Err(BlueprintError::new(
                Default::default(),
                "the surface mount hook already committed a publication",
            ));
        }
        self.controls
            .check_owner(self.frame.tree, self.frame.store)?;
        if let Some((_, controls)) = &additional {
            controls.check_owner(self.frame.tree, self.frame.store)?;
        }
        if matches!(self.mode, PublicationMode::PostLayout) {
            self.feedback_checked = true;
            if let Some((_, controls)) = additional {
                controls.sync_control_hover_after_layout(self.frame.tree);
            }
            for mount in mounts {
                mount.flush_scroll_progress(self.frame.tree, self.frame.store)?;
            }
            for bundle in bundles {
                bundle.flush_scroll_progress(self.frame.tree, self.frame.store)?;
            }
            return Ok(empty_batch(PublishBatchId(0)));
        }
        let mut mounts: SmallVec<[_; 16]> = mounts.into_iter().collect();
        let mut bundles: SmallVec<[_; 16]> = bundles.into_iter().collect();
        let stage = match self.mode {
            PublicationMode::Host {
                stage: host_stage, ..
            } => host_stage,
            _ => stage,
        };
        let layout_feedback = self.is_layout_feedback();
        let mut allow_feedback = false;
        if let PublicationMode::LayoutFeedback {
            root,
            allow_publication,
        } = self.mode
        {
            allow_feedback = allow_publication;
            self.feedback_checked = true;
            for mount in &mut mounts {
                mount.flush_scroll_progress(self.frame.tree, self.frame.store)?;
            }
            for bundle in &mut bundles {
                bundle.flush_scroll_progress(self.frame.tree, self.frame.store)?;
            }
            let tree = &*self.frame.tree;
            let pending = mounts
                .iter()
                .any(|mount| mount.has_pending_container_feedback(tree, root))
                || bundles.iter().any(|bundle| {
                    bundle.has_pending_container_feedback(tree, root)
                        || (bundle.root() != NodeId::default()
                            && tree.kind(bundle.root()).is_none())
                });
            self.feedback_pending |= pending;
            if !pending || !allow_publication {
                self.sync_additional_layout(additional, allow_publication)?;
                return Ok(empty_batch(PublishBatchId(0)));
            }
        }
        if !layout_feedback && stage == FrameStage::Publication && self.clock.is_some() {
            self.advance(Duration::ZERO);
            let _ = self.frame.tree.resolve_keymap_deadlines();
        }
        let epoch = self
            .clock
            .map(|clock| clock.frame_epoch)
            .or(self.frame_epoch);
        let SurfaceFrame {
            tree, store, text, ..
        } = &mut self.frame;
        let previous_reduced_motion = tree.reduced_motion();
        let mut publication = BasePublication::new(self.controls).with_additional(
            additional
                .as_mut()
                .map(|(instance, controls)| (*instance, &mut **controls)),
        );
        publication.set_frame_view(
            self.metrics
                .map(|input| (input.root, input.viewport))
                .or_else(|| self.environment.map(|env| (env.root, env.surface.viewport))),
        );
        let drained_actions = !layout_feedback
            && match self.mode {
                PublicationMode::Host { capture, .. } => capture,
                _ => publish_actions,
            };
        let batch = if layout_feedback {
            store
                .publish_mount_layout_feedback(
                    tree,
                    mounts.iter_mut().map(|mount| &mut **mount),
                    bundles.iter_mut().map(|bundle| &mut **bundle),
                    &mut publication,
                )
                .map(empty_batch)
        } else {
            store.publish_mounts_and_bundles_for_frame(
                tree,
                mounts.iter_mut().map(|mount| &mut **mount),
                bundles.iter_mut().map(|bundle| &mut **bundle),
                FrameMountInputs {
                    metrics: self.metrics,
                    frame_epoch: epoch,
                    environment: self.environment,
                },
                drained_actions,
                &mut publication,
            )
        };
        for bundle in &mut bundles {
            if bundle.root() == NodeId::default()
                && bundle.check_owner_identity(tree, store).is_ok()
            {
                publication.reconcile_retired_bundle(tree, store, bundle);
                self.retired_bundles.push(bundle.root_instance());
            }
        }
        if !layout_feedback
            && stage == FrameStage::Publication
            && let Some(epoch) = epoch
        {
            tree.flush_diagnostics(epoch, stage);
        }
        let mut batch = batch?;
        self.flushed = true;
        self.metrics = None;
        self.environment = None;
        if let PublicationMode::Host { capture, .. } = self.mode {
            let effects = empty_batch(batch.id);
            if capture {
                self.published = Some(batch);
            }
            batch = effects;
        }
        if drained_actions {
            for node in self.pending_complete_wakes.drain(..) {
                tree.retire_anim_frame_request(node);
            }
        } else if !layout_feedback {
            self.pending_complete_wakes.clear();
        }
        if previous_reduced_motion != tree.reduced_motion() {
            publication.refresh_motion_preferences(tree);
        }
        let settle_ime = stage == FrameStage::Publication && !layout_feedback;
        publication.finish_flush(
            tree,
            store,
            mounts.iter().map(|mount| &**mount),
            settle_ime,
            receive,
        );
        if settle_ime {
            publication.settle_bundle_ime_announcements(
                tree,
                bundles
                    .iter()
                    .filter(|bundle| bundle.root() != NodeId::default())
                    .map(|bundle| bundle.root_instance()),
            );
        }
        drop(publication);
        text.prune_removed(tree);
        if layout_feedback {
            self.sync_additional_layout(additional, allow_feedback)?;
        }
        Ok(batch)
    }

    fn sync_additional_layout(
        &mut self,
        additional: Option<(InstanceId, &mut BaseRuntime)>,
        allow_publication: bool,
    ) -> Result<(), BlueprintError> {
        if let Some((_, controls)) = additional {
            self.additional_layout = true;
            controls.sync_control_geometry(self.frame.tree, Some(self.frame.text));
            self.feedback_pending |= sync_resident_rows(
                controls,
                &mut self.frame,
                allow_publication,
                !self.feedback_pending,
            )?;
        }
        Ok(())
    }

    /// Presents a frame after the caller has advanced and flushed its mounts.
    /// In a split frame, admit redraw requests before publication.
    /// Supply a clock or call [`Self::advance`] before flushing in a split frame.
    /// Use [`Self::finish_with_context`] to reuse custom measurement on layout corrections.
    pub fn finish<'overlay>(
        self,
        input: SurfaceFrameInput,
        layout: impl FnOnce(
            SurfaceFrameInput,
            &mut UiTree,
            &mut TextLayoutCache,
        ) -> Option<&'overlay mut dyn PaintOverlay>,
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.finish_with_context(
            input,
            (Some(layout), None),
            |(layout, overlay), input, tree, text| {
                if let Some(layout) = layout.take() {
                    *overlay = layout(input, tree, text);
                } else {
                    input.layout(tree, text);
                }
            },
            |(_, overlay)| overlay,
        )
    }

    /// Presents a flushed frame with shared state for layout and optional overlay paint.
    /// Layout can run again when controller geometry or resident rows change.
    pub fn finish_with_context<'overlay, T>(
        self,
        input: SurfaceFrameInput,
        context: T,
        layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        overlay: impl FnOnce(T) -> Option<&'overlay mut dyn PaintOverlay>,
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.finish_with_mount_context(
            input,
            (&mut [], &mut [], |_, _, _, _| {}),
            context,
            layout,
            overlay,
        )
    }

    /// Presents a split frame after [`Self::publish_with_bundles`].
    /// Pass the same bundles and the layout procedure used to measure this surface.
    pub fn finish_with_bundles<'mount>(
        self,
        input: SurfaceFrameInput,
        bundles: impl IntoIterator<Item = &'mount mut MountedBundle>,
        mut layout: impl FnMut(SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        let mut bundles: SmallVec<[_; 16]> = bundles.into_iter().collect();
        self.finish_with_mount_context(
            input,
            (&mut [], &mut bundles, |_, _, _, _| {}),
            (),
            |(), input, tree, text| layout(input, tree, text),
            |()| None,
        )
    }

    fn finish_with_mount_context<'overlay, T>(
        self,
        input: SurfaceFrameInput,
        (mounts, bundles, mut receive): (
            &mut [&mut MountedBlueprint],
            &mut [&mut MountedBundle],
            impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
        ),
        context: T,
        layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        overlay: impl FnOnce(T) -> Option<&'overlay mut dyn PaintOverlay>,
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.finish_with_layout_feedback(
            input,
            context,
            layout,
            |_, runtime| {
                runtime.flush_with_bundles(
                    mounts.iter_mut().map(|mount| &mut **mount),
                    bundles.iter_mut().map(|bundle| &mut **bundle),
                    &mut receive,
                )
            },
            |context, _| Ok(overlay(context)),
        )
    }

    /// Advances time, settles geometry and mount feedback, then invokes the pre-paint hook.
    #[doc(hidden)]
    pub fn finish_with_layout_feedback<'overlay, T, E: From<BlueprintError>>(
        self,
        input: SurfaceFrameInput,
        context: T,
        layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        feedback: impl FnMut(&mut T, &mut UiSurfaceRuntime<'_>) -> Result<(), E>,
        pre_paint: impl FnOnce(
            T,
            &mut SurfaceFrame<'_>,
        ) -> Result<Option<&'overlay mut dyn PaintOverlay>, E>,
    ) -> Result<SurfaceFrameResult, E> {
        self.finish_with_scoped_overlays(
            input,
            context,
            layout,
            feedback,
            pre_paint,
            |overlay, paint| paint(overlay),
        )
    }

    /// Advances time, settles geometry and mount feedback, then borrows painters for extraction.
    #[doc(hidden)]
    pub fn finish_with_scoped_overlays<T, O, E: From<BlueprintError>>(
        mut self,
        mut input: SurfaceFrameInput,
        mut context: T,
        layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        feedback: impl FnMut(&mut T, &mut UiSurfaceRuntime<'_>) -> Result<(), E>,
        pre_paint: impl FnOnce(T, &mut SurfaceFrame<'_>) -> Result<O, E>,
        with_overlay: impl FnOnce(
            O,
            &mut dyn FnMut(Option<&mut dyn PaintOverlay>) -> SurfaceFrameResult,
        ) -> SurfaceFrameResult,
    ) -> Result<SurfaceFrameResult, E> {
        if let Some(clock) = self.clock.or(input.clock()) {
            self.clock = Some(clock);
            input = input.with_clock(clock);
            self.metrics = self.metrics.or(Some(input));
            self.advance(Duration::ZERO);
        }
        self.frame.try_finish_with_scoped_overlay(
            input,
            |frame| {
                solve_surface_layout(
                    (frame, self.controls),
                    input,
                    &mut context,
                    layout,
                    feedback,
                )?;
                pre_paint(context, frame)
            },
            with_overlay,
        )
    }
}

fn solve_surface_layout<T, E: From<BlueprintError>>(
    (frame, controls): (&mut SurfaceFrame<'_>, &mut BaseRuntime),
    input: SurfaceFrameInput,
    context: &mut T,
    mut layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
    mut feedback: impl FnMut(&mut T, &mut UiSurfaceRuntime<'_>) -> Result<(), E>,
) -> Result<(), E> {
    controls.settle_logical_focus(frame.tree);
    let mut context = (controls, context, false, frame.tree.scroll_revision());
    frame.settle_layout_with_feedback(
        input,
        &mut context,
        |(controls, context, ..), input, tree, text| {
            layout(context, input, tree, text);
            controls.defer_collection_reveals = true;
            controls.sync_control_geometry(tree, Some(text));
            controls.defer_collection_reveals = false;
        },
        |(controls, context, additional_layout, scroll_revision), frame, allow_publication| {
            let mut runtime = UiSurfaceRuntime::new(frame.reborrow(), controls);
            runtime.mode = PublicationMode::LayoutFeedback {
                root: input.root,
                allow_publication,
            };
            feedback(context, &mut runtime)?;
            *additional_layout |= runtime.additional_layout;
            // Record scroll_revision BEFORE sync_resident_rows so reveal-induced scrolls
            // trigger the final PostLayout scroll-progress publication.
            *scroll_revision = runtime.frame.tree.scroll_revision();
            let mounts_settled = !runtime.feedback_pending
                && !input.needs_layout(runtime.frame.tree, runtime.frame.text);
            let rows = sync_resident_rows(
                runtime.controls,
                &mut runtime.frame,
                allow_publication,
                mounts_settled,
            )?;
            Ok::<_, E>(
                runtime.feedback_pending
                    || rows
                    || input.needs_layout(runtime.frame.tree, runtime.frame.text),
            )
        },
    )?;
    let (controls, context, additional_layout, scroll_revision) = context;
    controls.sync_control_hover_after_layout(frame.tree);
    // Focus requests can reveal a node by scrolling after the final layout feedback.
    if additional_layout || scroll_revision != frame.tree.scroll_revision() {
        let mut runtime = UiSurfaceRuntime::new(frame.reborrow(), controls);
        runtime.mode = PublicationMode::PostLayout;
        feedback(context, &mut runtime)?;
    }
    Ok(())
}

fn sync_resident_rows(
    controls: &mut BaseRuntime,
    frame: &mut SurfaceFrame<'_>,
    allow_publication: bool,
    mounts_settled: bool,
) -> Result<bool, BlueprintError> {
    if allow_publication {
        let trees = controls.sync_tree_view_layout(frame.tree, frame.store)?;
        let settled = mounts_settled && !trees && !controls.tree_view_layout_changed(frame.tree);
        let reveals = controls.sync_collection_reveals_on_layout(frame.tree, settled);
        Ok(trees || reveals)
    } else {
        Ok(controls.tree_view_layout_changed(frame.tree)
            || controls.has_pending_collection_reveal(frame.tree))
    }
}

fn empty_batch(id: PublishBatchId) -> PublishedBatch {
    PublishedBatch {
        id,
        actions: Vec::new(),
        confirmations: Vec::new(),
        settlements: Vec::new(),
    }
}

fn elapsed(input: SurfaceFrameInput) -> Duration {
    Duration::try_from_secs_f32(input.delta_seconds).unwrap_or_default()
}
