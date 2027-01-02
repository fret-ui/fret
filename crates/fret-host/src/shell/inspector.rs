use std::sync::Arc;
use std::time::{Duration, Instant};

use fret_core::{
    DirtyFlags, EditPhase, InputDeviceId, InputEvent, InputResponse, KeyCode, Modifiers, NodeId,
    OccupantId, SeatId, TreeError, UiCue, UiTree,
    behaviors::{Layer, LayerKind},
    observe::UiObserver,
    paint::PaintExtractionStats,
    semantics::SemanticActionRequest,
};
use fret_data::{DataStore, frame::PublishedAction, patch::InstanceId, store::StoreId};
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu", test))]
use fret_devtools::RendererPrepareFallback;
use fret_devtools::{
    BatchTrace, DevTools, DevToolsAction, DevToolsError, DevToolsView, LatencyHistogram,
    OverlayDescriptor, RouteKind, RouteTrace, StageTiming, TimingStage,
};
use fret_render::{DrawList, Rect};

use super::{HostApp, HostError, HostedSurface, devtools_skin};
use crate::{LiveMount, SurfaceId, live_mount::mount_group};

#[derive(Debug, Default)]
pub(super) struct HostInspector {
    tools: DevTools,
    appearance: devtools_skin::Appearance,
    owner: Option<InspectorOwner>,
    pub marks: Vec<OverlayDescriptor>,
    perf_plot_node: Option<NodeId>,
    perf_plot_list: DrawList,
    perf_plot_revision: Option<u64>,
    perf_plot_bounds: Option<Rect>,
    batches: Vec<BatchTrace>,
    latency: Option<Box<LatencyHistogram>>,
    timings: Option<FrameTimings>,
}

#[derive(Debug, Default)]
struct FrameTimings {
    bindings: Option<Duration>,
    layout: Duration,
    paint: Option<Duration>,
    paint_stats: Option<PaintExtractionStats>,
}

struct InspectorOwner {
    root: OccupantId,
    store: StoreId,
    previous: Option<Arc<dyn UiObserver>>,
    installed: Option<Arc<dyn UiObserver>>,
}

impl std::fmt::Debug for InspectorOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InspectorOwner")
            .field("root", &self.root)
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl HostedSurface {
    pub(super) fn capture_inspector_input(
        &self,
        event: &InputEvent,
    ) -> Option<fret_base::ControlInputSnapshot> {
        let owner = self.inspector.owner.as_ref()?;
        if owner.store != self.store.id() || self.tree.occupant_id(self.root) != Some(owner.root) {
            return None;
        }
        self.inspector.tools.capture_input(&self.tree, event)
    }

    pub(super) fn route_inspector_input(
        &mut self,
        event: &InputEvent,
        snapshot: fret_base::ControlInputSnapshot,
        mut response: InputResponse,
    ) -> InputResponse {
        if self
            .inspector
            .tools
            .route_input(
                &mut self.tree,
                &mut self.store,
                event,
                snapshot,
                &mut response,
            )
            .is_err()
        {
            response.suppressed = true;
        }
        response
    }

    pub(super) fn inspector_input(
        &mut self,
        surface: SurfaceId,
        app: &mut impl HostApp,
        enabled: bool,
        device: InputDeviceId,
        event: &InputEvent,
    ) -> Result<bool, HostError> {
        let detached = self.inspector.detach_if_foreign(
            &mut self.tree,
            &mut self.store,
            self.root,
            app,
            surface,
            self.live_mount.as_mut(),
        );
        if enabled
            && matches!(event,
                InputEvent::KeyDown { stroke, .. } | InputEvent::KeyUp { stroke }
                    if stroke.key == KeyCode::Function(12) && stroke.modifiers.without_locks() == Modifiers::default())
        {
            if !detached && matches!(event, InputEvent::KeyDown { repeat: false, .. }) {
                if self.inspector.tools.is_open() {
                    let mut mounts: Vec<_> =
                        mount_group(app.frame_mounts(surface), self.live_mount.as_mut()).collect();
                    self.inspector
                        .tools
                        .close(&mut self.tree, &mut self.store, &mut mounts)?;
                    self.inspector.clear();
                } else {
                    self.inspector
                        .open(&mut self.tree, &mut self.store, self.root)?;
                }
            }
            return Ok(true);
        }
        // DevTools owns the matched release even if F12 closed the panel between press and release.
        let mut mounts = Vec::new();
        if self.inspector.tools.is_open() {
            mounts.extend(mount_group(
                app.frame_mounts(surface),
                self.live_mount.as_mut(),
            ));
        }
        let consumed = self.inspector.tools.pick_input_for_device(
            &mut self.tree,
            &mut self.store,
            &mut mounts,
            self.root,
            device,
            event,
        )?;
        self.inspector.present(&mut self.tree, self.root)?;
        Ok(consumed)
    }

    pub(super) fn inspector_actions(
        &mut self,
        surface: SurfaceId,
        app: &mut impl HostApp,
        event: Option<&InputEvent>,
        response: &InputResponse,
        actions: &mut Vec<PublishedAction>,
    ) -> Result<(), HostError> {
        self.inspector.detach_if_foreign(
            &mut self.tree,
            &mut self.store,
            self.root,
            app,
            surface,
            self.live_mount.as_mut(),
        );
        let origin = self.surface_origin();
        let Some(tap) = self.inspector.tools.event_tap() else {
            return Ok(());
        };
        if let Some(event) = event {
            tap.record_input(origin, event, response);
            if response.target.is_some() || response.consumed {
                let kind = route_kind_for_input(&self.tree, event, response.target);
                tap.record_route(RouteTrace::new(
                    origin,
                    response.target,
                    response.seat,
                    kind,
                    response.consumed,
                ));
            }
        }
        if actions.is_empty() {
            return Ok(());
        }
        let mut mounts: Vec<_> =
            mount_group(app.frame_mounts(surface), self.live_mount.as_mut()).collect();
        let mut result = Ok(());
        let mut resets = Vec::new();
        actions.retain(|item| {
            if let Some(tap) = self.inspector.tools.event_tap() {
                tap.record_action(&self.store, &item.action);
            }
            let action = self.inspector.tools.handle_action(
                &mut self.tree,
                &mut self.store,
                &mut mounts,
                &item.action,
            );
            match action {
                Ok(DevToolsAction::Forward) => return true,
                Ok(DevToolsAction::Closed) => self.inspector.clear(),
                Ok(DevToolsAction::HardResetState { mount }) => resets.push(mount),
                Ok(_) => {}
                Err(error) => {
                    if result.is_ok() {
                        result = Err(error);
                    }
                }
            }
            false
        });
        for root in resets {
            let Some(mount) = mounts
                .iter_mut()
                .find(|mount| mount.root() == root && mount.tree_id() == origin.tree())
            else {
                result = result.and(Err(DevToolsError::MissingSubjectMount));
                continue;
            };
            let reset = self.inspector.tools.hard_reset_state(
                &mut self.tree,
                &mut self.store,
                &mut self.controls,
                mount,
            );
            if reset.is_ok() {
                actions.retain(|item| {
                    item.edit_phase()
                        .is_none_or(|phase| phase == EditPhase::Cancel)
                        || item.occupant.is_none_or(|source| {
                            source.node() != root && !mount.is_live_node(source.node())
                        })
                });
            }
            result = result.and(reset);
        }
        self.tree.request_anim_frame(self.root);
        result.map_err(HostError::from)
    }

    pub(super) fn inspector_semantic_route(&mut self, target: NodeId, consumed: bool) {
        let origin = self.surface_origin();
        if let Some(tap) = self.inspector.tools.event_tap() {
            tap.record_route(RouteTrace::new(
                origin,
                Some(target),
                SeatId::PRIMARY,
                RouteKind::Semantic,
                consumed,
            ));
        }
    }

    pub(super) fn inspector_cues(&mut self, cues: &[UiCue]) {
        let origin = self.surface_origin();
        if let Some(tap) = self.inspector.tools.event_tap() {
            for cue in cues {
                tap.record_cue(origin, cue);
            }
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn inspector_wants_batch_trace(&self) -> bool {
        self.inspector.tools.wants_batch_trace()
    }

    /// Rolling CPU time from native frame admission through accepted presentation,
    /// with budget breaches measured against the window's refresh period.
    pub fn inspector_latency(&self) -> Option<&LatencyHistogram> {
        self.inspector.latency.as_deref()
    }
}

impl HostInspector {
    fn open(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
    ) -> Result<(), DevToolsError> {
        let occupant = tree.occupant_id(root).ok_or(TreeError::MissingNode)?;
        let previous = tree.observer().cloned();
        self.appearance
            .open(&mut self.tools, tree, store, root, root)?;
        self.owner = Some(InspectorOwner {
            root: occupant,
            store: store.id(),
            previous,
            installed: tree.observer().cloned(),
        });
        if let Err(error) = self.present(tree, root) {
            self.tools.close(tree, store, &mut [])?;
            self.clear();
            return Err(error);
        }
        self.latency = Some(Box::default());
        Ok(())
    }

    pub(super) fn present(&self, tree: &mut UiTree, root: NodeId) -> Result<(), DevToolsError> {
        if let Some(panel) = self.tools.root()
            && !self.tools.is_picking()
            && tree.layer_surface(panel).is_none()
        {
            tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                root,
                Layer::new(panel, LayerKind::Persistent),
            ))?;
        }
        Ok(())
    }

    pub(super) fn detach_if_foreign(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        app: &mut impl HostApp,
        surface: SurfaceId,
        live_mount: Option<&mut LiveMount>,
    ) -> bool {
        let Some(owner) = self.owner.as_ref() else {
            return false;
        };
        let same_tree = owner.root.tree() == tree.id();
        let same_store = owner.store == store.id();
        if same_tree && same_store {
            if tree.occupant_id(root) == Some(owner.root) {
                return false;
            }
            let mut mounts: Vec<_> = mount_group(app.frame_mounts(surface), live_mount).collect();
            if self.tools.close(tree, store, &mut mounts).is_ok() {
                self.clear();
                return true;
            }
        }
        if same_tree {
            if owner
                .installed
                .as_ref()
                .zip(tree.observer())
                .is_some_and(|(installed, current)| Arc::ptr_eq(installed, current))
            {
                tree.set_observer(owner.previous.clone());
            }
            if let Some(panel) = self.tools.root() {
                let _ = tree.remove_subtree(panel);
            }
        }
        *self = Self::default();
        true
    }

    fn clear(&mut self) {
        self.owner = None;
        self.marks.clear();
        self.perf_plot_node = None;
        self.perf_plot_list.clear();
        self.perf_plot_revision = None;
        self.perf_plot_bounds = None;
        self.batches.clear();
        self.latency = None;
        self.abandon_frame();
    }

    pub fn is_open(&self) -> bool {
        self.tools.is_open()
    }

    pub(super) fn has_pending_reveal(&self) -> bool {
        self.tools.has_pending_reveal()
    }

    pub(super) fn route_semantic(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        seat: SeatId,
        request: SemanticActionRequest,
    ) -> Result<bool, DevToolsError> {
        self.tools.route_semantic(tree, store, seat, request)
    }

    #[cfg(test)]
    pub(super) fn has_pending_bundle_release(&self) -> bool {
        self.tools.has_pending_style_releases()
    }

    pub(super) fn flush_pending_bundle_release(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        _root: NodeId,
        app: &mut impl HostApp,
        surface: SurfaceId,
        live_mount: Option<&mut LiveMount>,
    ) -> Result<(), HostError> {
        if self.tools.has_pending_style_releases() {
            let mut mounts: Vec<_> = mount_group(app.frame_mounts(surface), live_mount).collect();
            self.tools
                .release_pending_style_captures(tree, store, &mut mounts)?;
        }
        Ok(())
    }

    pub(super) fn forget_unmounted_bundle(&mut self, instance: InstanceId) {
        self.tools.forget_unmounted_mount(instance);
    }

    pub(super) fn measure(&self) -> Option<Instant> {
        self.captures_perf().then(Instant::now)
    }

    pub(super) fn captures_perf(&self) -> bool {
        self.tools.is_open() && !self.tools.is_picking()
    }

    pub(super) fn prepare_perf_plot(&mut self, tree: &mut UiTree, store: &DataStore) {
        if self.tools.view() == Some(DevToolsView::Perf)
            && !self.tools.is_picking()
            && let Some(parts) = self.tools.parts()
        {
            let plot = parts.perf_plot();
            let bounds = tree.visual_bounds(plot);
            let revision = self.tools.perf_history().map(|history| history.revision());
            self.perf_plot_list.clear();
            let plotted = self
                .tools
                .paint_perf_draw_list(tree, store, &mut self.perf_plot_list);
            if plotted > 0 && !self.perf_plot_list.commands().is_empty() {
                let changed = self.perf_plot_node != Some(plot)
                    || self.perf_plot_revision != revision
                    || self.perf_plot_bounds != bounds;
                self.perf_plot_node = Some(plot);
                self.perf_plot_revision = revision;
                self.perf_plot_bounds = bounds;
                if changed {
                    tree.mark_dirty(plot, DirtyFlags::PAINT);
                }
                return;
            }
        }
        if let Some(previous) = self.perf_plot_node.take() {
            tree.mark_dirty(previous, DirtyFlags::PAINT);
        }
        self.perf_plot_list.clear();
        self.perf_plot_revision = None;
        self.perf_plot_bounds = None;
    }

    pub(super) fn perf_plot_overlay(&self) -> Option<(NodeId, &DrawList)> {
        let node = self.perf_plot_node?;
        (!self.perf_plot_list.commands().is_empty()).then_some((node, &self.perf_plot_list))
    }

    pub(super) fn begin_frame(&mut self) -> Option<Instant> {
        let started = self.measure();
        self.timings = started.map(|_| FrameTimings::default());
        started
    }

    pub(super) fn bindings_finished(&mut self, started: Option<Instant>) {
        if let Some(frame) = &mut self.timings {
            frame.bindings = started.map(|at| at.elapsed());
        }
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn layout_finished(&mut self, started: Option<Instant>) {
        if let Some(started) = started {
            self.record_layout(started.elapsed());
        }
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    fn record_layout(&mut self, layout: Duration) {
        if let Some(frame) = &mut self.timings {
            frame.layout += layout;
        }
    }

    pub(super) fn record_paint(
        &mut self,
        layout: Duration,
        paint: Duration,
        stats: Option<PaintExtractionStats>,
    ) {
        if let Some(frame) = &mut self.timings {
            frame.layout += layout;
            frame.paint = Some(paint);
            frame.paint_stats = stats;
        }
    }

    pub(super) fn abandon_frame(&mut self) {
        self.timings = None;
    }

    pub(super) fn complete_frame(&mut self, upload: Option<Duration>) -> bool {
        let (Some(frame), Some(tap)) = (self.timings.take(), self.tools.perf_tap()) else {
            return false;
        };
        let ordinal = tap
            .latest_frame()
            .map_or(0, |frame| frame.saturating_add(1));
        tap.record_stages(
            ordinal,
            &[
                (TimingStage::Bindings, cpu_timing(frame.bindings)),
                (TimingStage::Layout, cpu_timing(Some(frame.layout))),
                (TimingStage::Paint, cpu_timing(frame.paint)),
                (TimingStage::Upload, cpu_timing(upload)),
            ],
        );
        if let Some(stats) = frame.paint_stats {
            tap.attribution_mut().record_paint(stats);
        }
        true
    }

    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu", test))]
    pub(super) fn record_presented(
        &mut self,
        upload: Duration,
        latency: Duration,
        budget: Duration,
        prepare: Option<Result<(), RendererPrepareFallback>>,
    ) {
        if self.complete_frame(Some(upload)) {
            if let (Some(outcome), Some(tap)) = (prepare, self.tools.perf_tap()) {
                tap.attribution_mut().record_renderer_prepare(outcome);
            }
            if let Some(histogram) = &mut self.latency {
                let micros =
                    |duration: Duration| u32::try_from(duration.as_micros()).unwrap_or(u32::MAX);
                histogram.record(micros(latency), micros(budget));
            }
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn publish_batches(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        trace: &[fret_wgpu::BatchBreak],
    ) {
        let batches = trace
            .iter()
            .take(512)
            .map(|batch| BatchTrace::new(batch.bounds, batch.instance_start, batch.reason));
        if !self.batches.iter().copied().eq(batches.clone()) {
            self.batches.clear();
            self.batches.extend(batches);
            self.tools.record_batches(self.batches.iter().copied());
            tree.request_anim_frame(root);
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(super) fn publish_pane_batches(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        clip: Rect,
        origin: [f32; 2],
        trace: &[fret_wgpu::BatchBreak],
    ) {
        let batches = trace
            .iter()
            .filter_map(|batch| {
                let visible = batch.bounds.intersection(clip)?;
                let local = Rect::new(
                    visible.x - origin[0],
                    visible.y - origin[1],
                    visible.width,
                    visible.height,
                );
                Some(BatchTrace::new(local, batch.instance_start, batch.reason))
            })
            .take(512);
        if !self.batches.iter().copied().eq(batches.clone()) {
            self.batches.clear();
            self.batches.extend(batches);
            self.tools.record_batches(self.batches.iter().copied());
            tree.request_anim_frame(root);
        }
    }

    pub(super) fn clear_batches(&mut self, tree: &mut UiTree, root: NodeId) {
        self.tools.clear_batches();
        if !self.batches.is_empty() {
            self.batches.clear();
            self.marks
                .retain(|mark| !matches!(mark.kind(), fret_devtools::OverlayKind::Batch { .. }));
            tree.mark_dirty(root, DirtyFlags::PAINT);
        }
    }

    pub fn sync(
        &mut self,
        frame: &mut fret_data::frame::SurfaceFrame<'_>,
        root: fret_core::NodeId,
        app: &mut impl HostApp,
        surface: SurfaceId,
        live_mount: Option<&mut LiveMount>,
    ) -> Result<(), HostError> {
        let (tree, store) = frame.tree_store_mut();
        tree.flush_observer_invalidations();
        let mut mounts: Vec<_> = mount_group(app.frame_mounts(surface), live_mount).collect();
        if self.tools.is_open() {
            self.appearance
                .refresh(&mut self.tools, tree, store, root, &mut mounts)?;
            self.present(tree, root)?;
        }
        self.tools.sync(tree, store, &mut mounts)?;
        if !self.tools.wants_batch_trace() {
            self.clear_batches(tree, root);
        }
        let marks = self.tools.overlay_descriptors(tree, store);
        if marks != self.marks {
            tree.mark_dirty(root, DirtyFlags::PAINT);
            self.marks = marks;
        }
        Ok(())
    }
}

fn route_kind_for_input(tree: &UiTree, event: &InputEvent, target: Option<NodeId>) -> RouteKind {
    match *event {
        InputEvent::PointerMove { id, .. } => {
            if target.is_some_and(|target| {
                tree.pointer_capture(id)
                    .is_some_and(|capture| capture.target() == target)
            }) {
                RouteKind::PointerCapture
            } else {
                RouteKind::Hover
            }
        }
        InputEvent::PointerDown { id, .. }
        | InputEvent::PointerUp { id, .. }
        | InputEvent::Wheel { id, .. }
        | InputEvent::TrackpadScroll { id, .. }
        | InputEvent::Pinch { pointer: id, .. }
        | InputEvent::Rotate { pointer: id, .. }
        | InputEvent::PointerCancel { id } => {
            if target.is_some_and(|target| {
                tree.pointer_capture(id)
                    .is_some_and(|capture| capture.target() == target)
            }) {
                RouteKind::PointerCapture
            } else if target.is_some_and(|target| {
                std::iter::successors(Some(target), |&node| tree.parent(node))
                    .any(|node| tree.layers().contains(node))
            }) {
                RouteKind::Layer
            } else {
                RouteKind::HitTest
            }
        }
        InputEvent::DoubleTap { .. } => {
            if target.is_some_and(|target| {
                std::iter::successors(Some(target), |&node| tree.parent(node))
                    .any(|node| tree.layers().contains(node))
            }) {
                RouteKind::Layer
            } else {
                RouteKind::HitTest
            }
        }
        InputEvent::KeyDown { .. }
        | InputEvent::KeyUp { .. }
        | InputEvent::TextCommit(_)
        | InputEvent::ImePreedit { .. }
        | InputEvent::Navigate { .. }
        | InputEvent::Confirm { .. }
        | InputEvent::Cancel { .. } => RouteKind::Focus,
        _ => RouteKind::Host,
    }
}

#[cfg(feature = "backend-wgpu")]
pub(super) fn renderer_prepare_attribution(
    outcome: fret_wgpu::PrepareReuseOutcome,
) -> Result<(), RendererPrepareFallback> {
    use RendererPrepareFallback as Fallback;
    use fret_wgpu::{PrepareFallbackReason as Reason, PrepareReuseOutcome};

    let PrepareReuseOutcome::Miss(reason) = outcome else {
        return Ok(());
    };
    Err(match reason {
        Reason::NoPreviousFrame => Fallback::FirstFrame,
        Reason::StagingNotSubmitted => Fallback::SubmissionUnconfirmed,
        Reason::UnresolvedFont | Reason::DeferredGlyphs => Fallback::GlyphsPending,
        Reason::UploadPathChanged | Reason::SurfaceChanged | Reason::TargetChanged => {
            Fallback::TargetChanged
        }
        Reason::DrawListChanged => Fallback::DrawListChanged,
        Reason::AdmissionChanged => Fallback::AdmissionChanged,
        Reason::AtlasChanged | Reason::ResourcesChanged => Fallback::ResourceChanged,
        Reason::ScrollOffsets => Fallback::ScrollStreamChanged,
        _ => Fallback::UnsupportedFeature,
    })
}

fn cpu_timing(cpu: Option<Duration>) -> StageTiming {
    StageTiming::new(cpu, None)
}

#[cfg(test)]
mod tests {
    use fret_base::{CONTROL_TAGS, UiSurfaceRuntime};
    use fret_core::{
        ChangeSource, EditMode, EditPhase, EventKind, NodeKind, PointerButton, PointerId, SeatId,
        UiAction, input::PointerPhase, layout::ViewportMetrics, text::TextLayoutCache,
    };
    use fret_data::{
        BlueprintError, UiValue, frame::SurfaceFrameInput, parse_blueprint, patch::MountOptions,
        runtime::MountedBundle,
    };

    use super::super::{ClipboardService, driver::drain_actions, input::surface_input};
    use super::*;
    use crate::HostWindowId;

    #[cfg(feature = "backend-wgpu")]
    #[test]
    fn presented_frames_attribute_renderer_hits_and_misses_and_leave_cpu_unsampled() {
        use fret_wgpu::{PrepareFallbackReason, PrepareReuseOutcome};

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        let mut inspector = HostInspector::default();
        inspector
            .open(&mut tree, &mut DataStore::new(), root)
            .unwrap();
        let present = |inspector: &mut HostInspector, prepare| {
            inspector.begin_frame();
            inspector.record_presented(Duration::ZERO, Duration::ZERO, Duration::ZERO, prepare);
        };
        present(&mut inspector, None);
        assert!(
            !inspector
                .tools
                .perf_history()
                .unwrap()
                .attribution()
                .renderer_prepare_sampled()
        );

        for outcome in [
            PrepareReuseOutcome::Miss(PrepareFallbackReason::NoPreviousFrame),
            PrepareReuseOutcome::Hit,
            PrepareReuseOutcome::Miss(PrepareFallbackReason::StagingNotSubmitted),
        ] {
            present(&mut inspector, Some(renderer_prepare_attribution(outcome)));
        }
        present(&mut inspector, None);

        let attribution = inspector.tools.perf_history().unwrap().attribution();
        assert!(attribution.renderer_prepare_sampled());
        assert_eq!(attribution.renderer_prepare_hits, 1);
        for reason in RendererPrepareFallback::ALL {
            let expected = u64::from(matches!(
                reason,
                RendererPrepareFallback::FirstFrame
                    | RendererPrepareFallback::SubmissionUnconfirmed
            ));
            assert_eq!(
                attribution.renderer_prepare_fallbacks(reason),
                expected,
                "{reason:?}"
            );
        }
    }

    #[test]
    fn warmed_native_perf_recording_and_sparkline_allocate_zero_bytes_across_wraparound() {
        use fret_canvas::{Painter2D, Stroke};
        use fret_devtools::{TimingDevice, TimingSeries};

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        let mut inspector = HostInspector::default();
        inspector
            .open(&mut tree, &mut DataStore::new(), root)
            .unwrap();
        let stage = Duration::from_micros(50);
        let mut paint = PaintExtractionStats::default();
        paint.subtree_hits = 2;
        let sample = |inspector: &mut HostInspector| {
            let started = inspector.begin_frame();
            inspector.bindings_finished(started);
            inspector.layout_finished(started);
            inspector.record_layout(stage);
            inspector.record_paint(stage, stage, Some(paint));
            inspector.record_presented(
                stage,
                Duration::from_millis(18),
                Duration::from_millis(16),
                Some(Ok(())),
            );
        };
        let warmup = 512;
        for _ in 0..warmup {
            sample(&mut inspector);
        }
        let mut painter = Painter2D::new();
        let paint = |inspector: &HostInspector, painter: &mut Painter2D| {
            let history = inspector.tools.perf_history().unwrap();
            assert!(history.paint_sparkline(
                TimingSeries::new(TimingStage::Paint, TimingDevice::Cpu),
                fret_render::Rect::new(0.0, 0.0, 256.0, 32.0),
                Stroke::new(1.0, fret_render::Color::WHITE),
                painter,
            ));
            assert!(!painter.commands().is_empty());
            painter.clear();
        };
        paint(&inspector, &mut painter);

        let allocations = allocation_counter::measure(|| {
            for _ in 0..2_000 {
                sample(&mut inspector);
                paint(&inspector, &mut painter);
            }
        });
        assert_eq!(allocations.bytes_total, 0);
        assert_eq!(allocations.count_total, 0);

        let history = inspector.tools.perf_history().unwrap();
        assert_eq!(history.latest_frame(), Some(warmup + 1_999));
        for stage in [
            TimingStage::Bindings,
            TimingStage::Layout,
            TimingStage::Paint,
            TimingStage::Upload,
        ] {
            assert!(
                history
                    .latest(TimingSeries::new(stage, TimingDevice::Cpu))
                    .is_some()
            );
        }
        assert_eq!(history.attribution().subtree_hits, (warmup + 2_000) * 2);
        assert_eq!(history.attribution().renderer_prepare_hits, warmup + 2_000);
        let histogram = inspector.latency.as_ref().unwrap();
        assert_eq!(histogram.len(), 1_000);
        assert_eq!(histogram.breached_count(), 1_000);
        assert_eq!(histogram.p99(), Some(18_000));
    }

    #[test]
    fn perf_history_uses_only_completed_frames_across_native_and_direct_steps() {
        fn completed(ui: &HostedSurface) -> [Option<Duration>; 4] {
            let frame = ui
                .inspector
                .tools
                .perf_history()
                .unwrap()
                .frames()
                .next_back()
                .unwrap();
            [
                TimingStage::Bindings,
                TimingStage::Layout,
                TimingStage::Paint,
                TimingStage::Upload,
            ]
            .map(|stage| frame.stages().get(&stage).and_then(|sample| sample.cpu))
        }

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        ui.inspector
            .open(&mut ui.tree, &mut ui.store, root)
            .unwrap();
        ui.inspector
            .tools
            .set_view(&mut ui.tree, &mut ui.store, DevToolsView::Perf)
            .unwrap();
        ui.inspector.begin_frame();
        ui.inspector.timings.as_mut().unwrap().bindings = Some(Duration::from_millis(1));
        ui.inspector
            .record_paint(Duration::from_millis(2), Duration::from_millis(3), None);
        ui.inspector.complete_frame(Some(Duration::from_millis(4)));
        let first = completed(&ui);
        assert_eq!(
            first,
            [1, 2, 3, 4].map(|ms| Some(Duration::from_millis(ms)))
        );

        ui.inspector.begin_frame();
        ui.inspector.timings.as_mut().unwrap().bindings = Some(Duration::from_millis(10));
        ui.inspector.record_layout(Duration::from_millis(20));
        assert_eq!(completed(&ui), first);
        ui.inspector.abandon_frame();
        assert_eq!(completed(&ui), first);

        let mut text = TextLayoutCache::new();
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
        let stale_layout = Duration::from_secs(3600);
        for frame in 1..=2 {
            ui.inspector.begin_frame();
            ui.inspector.record_layout(stale_layout);
            ui.step_with_app_at(SurfaceId::ROOT, input, Instant::now(), &mut text, &mut ())
                .unwrap();
            let history = ui.inspector.tools.perf_history().unwrap();
            assert_eq!(history.latest_frame(), Some(frame));
            let [bindings, layout, paint, upload] = completed(&ui);
            assert!(bindings.is_some());
            assert!(layout.unwrap() < stale_layout);
            assert!(paint.is_some());
            assert!(upload.is_none());
        }
    }

    #[test]
    fn an_untraced_frame_clears_the_host_and_devtools_batch_overlays() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            fret_core::NodeStyle::default().with(|style| {
                style.width = fret_core::layout::Length::Px(640.0);
                style.height = fret_core::layout::Length::Px(480.0);
            }),
        );
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut text = TextLayoutCache::new();
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
        ui.step(input, &mut text, []).unwrap();
        ui.inspector
            .open(&mut ui.tree, &mut ui.store, root)
            .unwrap();
        ui.inspector.tools.set_overlays({
            let mut toggles = fret_devtools::OverlayToggles::default();
            toggles.batches = true;
            toggles
        });
        let trace = BatchTrace::new(
            fret_render::Rect::new(10.0, 10.0, 32.0, 18.0),
            1,
            fret_render::BatchBreakReason::PipelineKind,
        );
        ui.inspector.batches.push(trace);
        ui.inspector.tools.record_batches([trace]);
        let is_batch = |mark: &OverlayDescriptor| {
            matches!(mark.kind(), fret_devtools::OverlayKind::Batch { .. })
        };
        ui.inspector.marks = ui.inspector.tools.overlay_descriptors(&ui.tree, &ui.store);
        assert!(ui.inspector.marks.iter().any(is_batch));

        ui.step(input, &mut text, []).unwrap();
        assert!(ui.inspector.batches.is_empty());
        assert!(!ui.inspector.marks.iter().any(is_batch));
        assert!(
            !ui.inspector
                .tools
                .overlay_descriptors(&ui.tree, &ui.store)
                .iter()
                .any(is_batch)
        );
    }

    struct App {
        mount: MountedBundle,
        resets: Vec<NodeId>,
        actions: Vec<UiAction>,
    }

    impl HostApp for App {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
            std::iter::once(&mut self.mount)
        }

        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            runtime.flush_with_mount_deltas(std::iter::once(&mut self.mount), |_, _, _, delta| {
                self.resets.extend_from_slice(&delta.sessions_reset);
            })
        }

        fn unhandled_action(&mut self, _: SurfaceId, action: UiAction) {
            self.actions.push(action);
        }

        fn on_error(&mut self, _: HostWindowId, error: &str) {
            panic!("{error}");
        }
    }

    #[test]
    fn replacing_the_presenting_root_detaches_the_inspector_in_the_same_tree_and_store() {
        struct Observer;
        impl UiObserver for Observer {
            fn on_frame(&self, _: fret_core::observe::CoreFrameStats) {}
        }

        for remove_old_root in [false, true] {
            let mut tree = UiTree::new();
            let old_root = tree.spawn(fret_core::NodeKind::Box, Default::default());
            let new_root = tree.spawn(fret_core::NodeKind::Box, Default::default());
            let observer: Arc<dyn UiObserver> = Arc::new(Observer);
            tree.set_observer(Some(observer.clone()));
            let mut ui = HostedSurface::new(tree, DataStore::new(), Default::default(), old_root);
            ui.inspector
                .open(&mut ui.tree, &mut ui.store, old_root)
                .unwrap();
            let panel = ui.inspector.tools.root().unwrap();
            assert_eq!(ui.tree.layer_surface(panel), Some(old_root));

            ui.root = new_root;
            if remove_old_root {
                assert!(ui.tree.remove_subtree(old_root));
            }
            let mut text = TextLayoutCache::new();
            let input =
                SurfaceFrameInput::new(new_root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
            ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut ())
                .unwrap();
            assert!(!ui.inspector.is_open());
            assert!(ui.tree.kind(panel).is_none());
            assert_eq!(ui.tree.kind(old_root).is_none(), remove_old_root);
            assert!(Arc::ptr_eq(ui.tree.observer().unwrap(), &observer));

            let toggle = InputEvent::KeyDown {
                stroke: fret_core::KeyStroke {
                    key: KeyCode::Function(12),
                    modifiers: Modifiers::default(),
                    physical_key: None,
                },
                repeat: false,
            };
            assert!(
                ui.inspector_input(
                    SurfaceId::ROOT,
                    &mut (),
                    true,
                    InputDeviceId::DEFAULT,
                    &toggle
                )
                .unwrap()
            );
            let panel = ui.inspector.tools.root().unwrap();
            assert_eq!(ui.tree.layer_surface(panel), Some(new_root));
        }
    }

    #[test]
    fn hard_reset_cancels_base_capture_and_discards_queued_writes() {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let path = store.path("amount");
        assert!(store.set(path, 20.0.into()));
        let mount = parse_blueprint(
            r#"
            @fret(1)

            extern amount: Number = "amount"
            export component Scrubber() {
                drag_number &number(key: "number", value <=> amount, min: 0, max: 100, w: 120dp, h: 32dp) {
                    row {
                        frame &handle(key: "handle", w: 60dp, h: 32dp) @wire(headless::DragNumber::Handle) as part handle
                        text_input(w: 60dp, h: 32dp) @wire(headless::DragNumber::Input) as part input
                    }
                }
            }
            "#,
        )
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Scrubber",
            MountOptions::default().with(|options| options.track_changes = true),
        )
        .unwrap();
        let root = mount.root();
        let mut ui = HostedSurface::new(tree, store, Default::default(), root);
        ui.controls
            .attach(&mut ui.tree, &mut ui.store, &mount)
            .unwrap();
        let mut app = App {
            mount,
            resets: Vec::new(),
            actions: Vec::new(),
        };
        let mut text = TextLayoutCache::new();
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();

        let number = ui.tree.find_by_key(root, "number").unwrap();
        let control = ui.controls.control(number).unwrap();
        let handle = ui.tree.find_by_key(root, "handle").unwrap();
        assert_eq!(ui.controls.part_owner(handle).unwrap().control(), control);
        let bounds = ui.tree.bounds(handle).unwrap();
        let point = [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ];
        assert_eq!(ui.tree.hit_test(root, point), Some(handle));
        let pointer = PointerId::Mouse;
        let press = PointerPhase::Down(PointerButton::Primary).at(pointer, point);
        let _ = surface_input(&mut ui, &press, |_| None);
        let drag = PointerPhase::Move([8.0, 0.0]).at(pointer, [point[0] + 8.0, point[1]]);
        let mut response = surface_input(&mut ui, &drag, |_| None);
        let capture = ui.tree.pointer_capture(pointer).expect("scrubber capture");
        assert_eq!(capture.target(), handle);
        let mut clipboard = ClipboardService::default();
        let ids = (HostWindowId::PRIMARY, SurfaceId::ROOT);
        let _ = drain_actions(
            &mut app,
            &mut clipboard,
            ids,
            &mut ui,
            Some(&drag),
            &mut response,
            &mut text,
        );
        let [
            UiAction::SetPath {
                phase: EditPhase::Begin,
                tx,
                source,
                ..
            },
            UiAction::SetPath {
                phase: EditPhase::Live,
                tx: live_tx,
                source: live_source,
                ..
            },
        ] = app.actions.as_slice()
        else {
            panic!("expected Begin + Live Base edits, got {:?}", app.actions);
        };
        assert_eq!((*live_tx, *live_source), (*tx, *source));
        let tx = *tx;
        assert_eq!(*source, number);
        app.actions.clear();

        ui.inspector
            .open(&mut ui.tree, &mut ui.store, root)
            .unwrap();
        ui.inspector
            .tools
            .select(
                &mut ui.tree,
                &mut ui.store,
                &mut [&mut app.mount],
                Some(number),
            )
            .unwrap();
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        let reset = ui
            .tree
            .find_by_key(ui.inspector.tools.root().unwrap(), "reset_state")
            .unwrap();
        assert_eq!(
            ui.controls.state(control).unwrap().edit_key().unwrap().tx(),
            tx.0
        );
        assert_eq!(ui.tree.pointer_capture(pointer), Some(capture));

        let revision = ui.store.value_revision();
        assert!(
            ui.tree
                .trigger(reset, &EventKind::Click, ChangeSource::Mouse)
        );
        ui.tree.emit_action(UiAction::SetPath {
            source: number,
            path,
            mode: EditMode::RelativeDelta(8.0),
            phase: EditPhase::Live,
            reason: fret_core::ChangeReason::Drag,
            source_kind: ChangeSource::Mouse,
            seat: SeatId::PRIMARY,
            surface: ui.surface_origin(),
            tx,
            channel: None,
        });
        let _ = drain_actions(
            &mut app,
            &mut clipboard,
            ids,
            &mut ui,
            None,
            &mut response,
            &mut text,
        );
        assert!(app.actions.is_empty());
        assert_eq!(response.pointer_lock, Some(false));
        let _ = drain_actions(
            &mut app,
            &mut clipboard,
            ids,
            &mut ui,
            None,
            &mut response,
            &mut text,
        );
        assert!(matches!(app.actions.as_slice(), [UiAction::SetPath {
            source, path: target, phase: EditPhase::Cancel, tx: cancelled, ..
        }] if (*source, *target, *cancelled) == (number, path, tx)));
        assert!(ui.tree.pointer_capture(pointer).is_none());
        assert!(ui.controls.state(control).unwrap().edit_key().is_none());
        assert_eq!(ui.store.get(path).and_then(UiValue::as_f64), Some(20.0));
        assert_eq!(ui.store.value_revision(), revision);

        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        assert!(app.resets.contains(&number));
    }

    #[test]
    fn f12_routes_semantic_records_route_paints_perf_and_resets_on_install_content() {
        use crate::session::bundle_fixture;
        use fret_core::semantics::{SemanticActionRequest, SemanticsActions};
        use fret_devtools::{EventFilter, EventTrace, RouteKind};

        struct SingleBundle(MountedBundle);
        impl HostApp for SingleBundle {
            fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
                std::iter::once(&mut self.0)
            }
        }

        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let opacity = store.path("sample.opacity");
        assert!(store.set(opacity, 0.75.into()));
        let bundle = bundle_fixture::compile_bundle(
            r#"@fret(1)
extern readonly opacity: Ratio = "sample.opacity"

export component App() {
    col(w: 240dp, h: 160dp) {
        button &sample(key: "sample", w: 80dp, h: 30dp, opacity: opacity, a11y_label: "Sample") {
            when .hover { bg: #ff0000 }
            text("Sample")
        }
    }
}
"#,
        );
        let mount = bundle
            .mount(
                "App",
                &mut tree,
                &mut store,
                fret_data::runtime::BundleMountOptions::default()
                    .with_extern_paths(&[opacity])
                    .with_tags(CONTROL_TAGS),
            )
            .unwrap();
        assert!(mount.module().is_none());
        let root = mount.root();
        let sample = mount.named_node("sample").unwrap();
        let mut ui = HostedSurface::new(tree, store, Default::default(), root);
        let mut app = SingleBundle(mount);
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(ttf_noto_sans::REGULAR);
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([640.0, 480.0]), 1.0, 0.0);
        let f12 = InputEvent::KeyDown {
            stroke: fret_core::KeyStroke::logical(KeyCode::Function(12), Modifiers::default()),
            repeat: false,
        };
        assert!(
            ui.inspector_input(
                SurfaceId::ROOT,
                &mut app,
                true,
                InputDeviceId::DEFAULT,
                &f12
            )
            .unwrap()
        );
        assert!(ui.inspector.is_open());
        assert!(ui.inspector_latency().is_some());

        // 1. Compiled .fretb gets lazy style inspection, pseudo-state preview, and node_dependencies.
        ui.inspector
            .tools
            .select(&mut ui.tree, &mut ui.store, &mut [&mut app.0], Some(sample))
            .unwrap();
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        assert!(!ui.inspector.has_pending_bundle_release());
        assert!(app.0.style_trace(&ui.tree, &ui.store, sample).is_none());

        ui.inspector
            .tools
            .set_view(&mut ui.tree, &mut ui.store, DevToolsView::Style)
            .unwrap();
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        assert!(ui.inspector.has_pending_bundle_release());
        let style_path = ui.inspector.tools.panel_state_path("style").unwrap();
        let style_model = ui.store.get(style_path).unwrap().as_object().unwrap();
        assert_eq!(style_model["available"], true.into());
        assert!(
            style_model["properties"]
                .as_list()
                .unwrap()
                .iter()
                .any(|prop| prop.as_object().unwrap()["property"].as_str() == Some("opacity"))
        );

        ui.inspector
            .tools
            .force_pseudo(
                &mut ui.tree,
                &mut ui.store,
                &mut [&mut app.0],
                fret_core::PseudoState::HOVERED,
            )
            .unwrap();
        assert_eq!(
            ui.tree.style(sample).unwrap().background,
            fret_render::Color::from_hex("#ff0000").unwrap()
        );

        // 2. Semantic action targeting a control inside the F12 panel routes through DevTools::route_semantic.
        let panel_root = ui.inspector.tools.root().unwrap();
        let show_perf = ui.tree.find_by_key(panel_root, "show_perf").unwrap();
        let req = SemanticActionRequest::from_parts(
            show_perf,
            SemanticsActions::ACTIVATE,
            ui.tree.semantics_id(show_perf),
            None,
        );
        assert!(ui.run_semantic_action(req));
        let mut response = InputResponse::default();
        let mut clipboard = ClipboardService::default();
        let _ = drain_actions(
            &mut app,
            &mut clipboard,
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            &mut ui,
            None,
            &mut response,
            &mut text,
        );
        assert_eq!(ui.inspector.tools.view(), Some(DevToolsView::Perf));

        // 3. Perf view renders sparklines through DiagnosticOverlay in HostedSurface::step_with_app.
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        let without_samples = ui.draw_list().commands().len();
        for frame in 1..=4 {
            ui.inspector.tools.perf_tap().unwrap().record_stages(
                frame,
                &[(
                    TimingStage::Paint,
                    StageTiming::new(Some(Duration::from_millis(frame)), None),
                )],
            );
        }
        ui.step_with_app(SurfaceId::ROOT, input, &mut text, &mut app)
            .unwrap();
        assert!(ui.inspector.perf_plot_overlay().is_some());
        assert!(ui.draw_list().commands().len() > without_samples);

        // 4. EventTap::record_route is populated by inspector_actions on input routing.
        let sample_bounds = ui.tree.bounds(sample).unwrap();
        let press = PointerPhase::Down(PointerButton::Primary).at(
            PointerId::Mouse,
            [
                sample_bounds.x + sample_bounds.width / 2.0,
                sample_bounds.y + sample_bounds.height / 2.0,
            ],
        );
        let mut press_response = surface_input(&mut ui, &press, |_| None);
        let _ = drain_actions(
            &mut app,
            &mut clipboard,
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            &mut ui,
            Some(&press),
            &mut press_response,
            &mut text,
        );
        let routed: Vec<_> = ui
            .inspector
            .tools
            .event_log()
            .unwrap()
            .records(EventFilter::Routing)
            .map(|record| record.trace)
            .collect();
        assert!(routed.iter().any(|trace| matches!(
            trace,
            EventTrace::Route(route)
                if route.target() == Some(sample)
                    && matches!(
                        route.kind(),
                        RouteKind::HitTest | RouteKind::PointerCapture | RouteKind::Layer
                    )
        )));

        // 5. Docked pane batch translation & clipping maps window-space BatchBreak into pane-local marks.
        #[cfg(feature = "backend-wgpu")]
        {
            ui.inspector.tools.set_overlays({
                let mut toggles = fret_devtools::OverlayToggles::default();
                toggles.batches = true;
                toggles
            });
            let trace = [
                fret_wgpu::BatchBreak {
                    bounds: fret_render::Rect::new(110.0, 60.0, 40.0, 20.0),
                    instance_start: 3,
                    reason: fret_render::BatchBreakReason::PipelineKind,
                },
                fret_wgpu::BatchBreak {
                    bounds: fret_render::Rect::new(500.0, 500.0, 20.0, 20.0),
                    instance_start: 7,
                    reason: fret_render::BatchBreakReason::Barrier,
                },
            ];
            let clip = fret_render::Rect::new(100.0, 50.0, 240.0, 160.0);
            ui.inspector
                .publish_pane_batches(&mut ui.tree, ui.root, clip, [100.0, 50.0], &trace);
            assert_eq!(ui.inspector.batches.len(), 1);
            assert_eq!(
                ui.inspector.batches[0].rect(),
                fret_render::Rect::new(10.0, 10.0, 40.0, 20.0)
            );
        }

        // 6. install_content resets self.inspector cleanly.
        let mut fresh_tree = UiTree::new();
        let fresh_root = fresh_tree.spawn(NodeKind::Box, Default::default());
        ui.install_content(fresh_tree, DataStore::new(), Default::default(), fresh_root);
        assert!(!ui.inspector.is_open());
        assert!(ui.inspector_latency().is_none());
    }
}
