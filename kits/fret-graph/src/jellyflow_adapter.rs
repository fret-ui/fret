//! Mounts a Jellyflow canvas in a retained Fret pane with injected input, layout, and time.

use std::rc::Rc;

mod input;
mod paint;
mod semantics;

use fret_core::{
    InputDeviceId, NodeId, OccupantId, PointerId, SeatId, UiTree, WakeDemand,
    input::PointerLease,
    paint::{PaintOverlay, PaintOverlayContext},
};
use fret_data::{
    patch::{InstanceId, MountDelta},
    runtime::MountedBundle,
};
use fret_render::{Color, DrawList, Rect};
use jellyflow::{
    ApplyOutcome, CanvasA11yFormatter, CanvasEffects, CanvasEngine, CanvasInput, CanvasPoint,
    ChangeBatch, DebugOverlayLayers, DebugOverlayScene, EdgeId, EdgeVisualRole, FinishFrameStatus,
    FocusOptions, FrameHits, FramePlan, Graph, GraphStore, InputContext, MiniMapOptions,
    MiniMapScene, MountPlan, Node, NodeMeasurement, PasteOutcome, PointerCaptureEffect,
    PublishHitsOutcome, ViewSize, ViewportSettleWake,
};

pub use paint::{
    GRAPH_GRID_MATERIAL, GRAPH_GRID_SHADER_WGSL, GRAPH_WIRE_MATERIAL, GRAPH_WIRE_SHADER_WGSL,
    GraphPaint,
};
mod cards;
pub use cards::{CardSlot, RetainedCards};
mod projection;
pub use projection::{GRAPH_CANVAS_TAG, GraphBinding, GraphProjection};

/// Per-edge stroke appearance returned by [`JellyflowFretBridge::with_edge_style`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeInk {
    start: Color,
    end: Color,
    width_px: Option<f32>,
    end_width_px: Option<f32>,
    target_marker: Option<jellyflow::EdgeMarkerKind>,
}

impl EdgeInk {
    /// Draws an edge in a single solid color.
    #[must_use]
    pub const fn solid(color: Color) -> Self {
        Self {
            start: color,
            end: color,
            width_px: None,
            end_width_px: None,
            target_marker: None,
        }
    }

    /// Blends smoothly from `start` at the source endpoint to `end` at the target endpoint.
    #[must_use]
    pub const fn gradient(start: Color, end: Color) -> Self {
        Self {
            start,
            end,
            width_px: None,
            end_width_px: None,
            target_marker: None,
        }
    }

    /// Overrides the resolved stroke width in logical pixels.
    #[must_use]
    pub const fn with_width(mut self, width_px: f32) -> Self {
        self.width_px = Some(width_px);
        self.end_width_px = None;
        self
    }

    /// Varies the stroke width along the path, in logical pixels.
    #[must_use]
    pub const fn with_taper(mut self, start_px: f32, end_px: f32) -> Self {
        self.width_px = Some(start_px);
        self.end_width_px = Some(end_px);
        self
    }

    /// Request a target marker explicitly, including Jellyflow's default open arrow.
    #[must_use]
    pub const fn with_target_marker(mut self, marker: jellyflow::EdgeMarkerKind) -> Self {
        self.target_marker = Some(marker);
        self
    }

    /// Source endpoint color.
    #[must_use]
    pub const fn start_color(self) -> Color {
        self.start
    }

    /// Target endpoint color.
    #[must_use]
    pub const fn end_color(self) -> Color {
        self.end
    }

    /// Optional stroke width override in logical pixels.
    #[must_use]
    pub const fn width_px(self) -> Option<f32> {
        self.width_px
    }
}

/// Optional per-edge stroke style resolver for [`JellyflowFretBridge`].
pub type EdgeStyleFn<N, E, P> =
    fn(&Graph<N, E, P>, EdgeId, EdgeVisualRole, &GraphPaint) -> Option<EdgeInk>;

/// Optional per-node accent color resolver for cards, containers, and minimap thumbnails.
pub type NodeAccentFn<N> = fn(&Node<N>, bool, &GraphPaint) -> Option<Color>;

/// Placement supplied by the canvas for a host paste operation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GraphPastePlacement {
    /// The host accumulates this offset for successive pastes.
    Step(CanvasPoint),
    /// Center the pasted selection on this canvas position.
    Center(CanvasPoint),
}

/// A document operation requested by the canvas in host-controlled mode.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum GraphIntent<'a> {
    /// A version-stamped, atomic edit to validate against the host document.
    Edit(&'a ChangeBatch),
    /// Undo the last host transaction.
    Undo,
    /// Replay the next host transaction.
    Redo,
    /// Duplicate the selected nodes at the requested offset.
    Duplicate {
        /// Selected node IDs to duplicate.
        nodes: &'a [jellyflow::NodeId],
        /// Canvas-space offset to apply to the duplicated copies.
        offset: CanvasPoint,
    },
    /// Copy the selection and its internal edges to the host clipboard.
    Copy(&'a [jellyflow::NodeId]),
    /// Copy and delete atomically after validating this deletion batch.
    Cut(&'a ChangeBatch),
    /// Paste from the host clipboard.
    Paste(GraphPastePlacement),
}

type IntentSink = dyn FnMut(GraphIntent<'_>);

// Only the host can write the projected store. Jellyflow still reads the same
// indexed graph and validates gestures against the current document stamp.
struct Projected<'a, N, E, P> {
    store: &'a GraphStore<N, E, P>,
    emit: &'a mut IntentSink,
}

jellyflow::delegate_graph_source!(impl<N, E, P> for Projected<'_, N, E, P> => |this| this.store;);

impl<N: Clone, E: Clone + Default, P: Clone> jellyflow::GraphCommandTarget
    for Projected<'_, N, E, P>
{
    fn validate_custom_connection(
        &self,
        source: jellyflow::ConnectionEndpoint,
        target: jellyflow::ConnectionEndpoint,
        kind: jellyflow::EdgeKind,
    ) -> Result<(), String> {
        self.store.validate_custom_connection(source, target, kind)
    }

    fn apply_change_batch(&mut self, batch: &ChangeBatch) -> ApplyOutcome {
        (self.emit)(GraphIntent::Edit(batch));
        ApplyOutcome::Noop
    }

    fn undo(&mut self) -> bool {
        (self.emit)(GraphIntent::Undo);
        false
    }

    fn redo(&mut self) -> bool {
        (self.emit)(GraphIntent::Redo);
        false
    }

    fn duplicate_selection(
        &mut self,
        nodes: &[jellyflow::NodeId],
        offset: CanvasPoint,
    ) -> Option<(Vec<jellyflow::NodeId>, Vec<EdgeId>)> {
        (self.emit)(GraphIntent::Duplicate { nodes, offset });
        None
    }

    fn copy_selection(&mut self, nodes: &[jellyflow::NodeId]) -> bool {
        (self.emit)(GraphIntent::Copy(nodes));
        false
    }

    fn cut_selection(&mut self, batch: &ChangeBatch) -> ApplyOutcome {
        (self.emit)(GraphIntent::Cut(batch));
        ApplyOutcome::Noop
    }

    fn paste_clipboard(&mut self, step: CanvasPoint) -> PasteOutcome {
        (self.emit)(GraphIntent::Paste(GraphPastePlacement::Step(step)));
        PasteOutcome::Empty
    }

    fn paste_clipboard_at(&mut self, center: CanvasPoint) -> PasteOutcome {
        (self.emit)(GraphIntent::Paste(GraphPastePlacement::Center(center)));
        PasteOutcome::Empty
    }
}

#[derive(Clone, Copy, PartialEq)]
struct HitPlanStamp {
    viewport: jellyflow::ViewportTransform,
    scene_rev: u64,
    document: jellyflow::DocumentKey,
    revisions: jellyflow::GraphRevisions,
}

/// A Fret pane with a Jellyflow document and its canvas engine.
///
/// Forward Base/Core input responses to [`Self::handle_input`], service [`Self::wake_demand`]
/// via [`Self::advance`], and call [`Self::update_frame`] after Fret resolves pane bounds.
/// Use the bridge as a Core paint overlay or record a retained card pass with
/// [`Self::record_sandwich`].
pub struct JellyflowFretBridge<N = (), E = (), P = ()> {
    pane: OccupantId,
    feedback_slot: Option<OccupantId>,
    minimap_hit: Option<OccupantId>,
    surface: NodeId,
    mount: InstanceId,
    retired: bool,
    engine: CanvasEngine,
    store: GraphStore<N, E, P>,
    host_intents: Option<Box<IntentSink>>,
    formatter: Rc<dyn CanvasA11yFormatter>,
    pinch: Option<(InputDeviceId, PointerId)>,
    node_title: Option<fn(&N) -> &str>,
    edge_style: Option<EdgeStyleFn<N, E, P>>,
    node_accent: Option<NodeAccentFn<N>>,
    custom_card_chrome: bool,
    capture: Option<PointerLease>,
    hover: Option<(InputDeviceId, PointerId)>,
    focus: Option<SeatId>,
    now_ns: u64,
    last_tick_ns: Option<u64>,
    settle: Option<(ViewportSettleWake, u64)>,
    bounds: Rect,
    suspended: bool,
    dirty: bool,
    plan: MountPlan,
    pending: bool,
    frame: FramePlan,
    hits: FrameHits,
    published_hit_stamp: Option<HitPlanStamp>,
    measurements: Vec<NodeMeasurement>,
    debug_layers: Option<DebugOverlayLayers>,
    debug_scene: Option<DebugOverlayScene>,
    paint: GraphPaint,
    painter: paint::FramePainter,
}

impl<N, E, P> std::fmt::Debug for JellyflowFretBridge<N, E, P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JellyflowFretBridge")
            .field("pane", &self.pane)
            .field("retired", &self.retired)
            .field("bounds", &self.bounds)
            .field("dirty", &self.dirty)
            .finish_non_exhaustive()
    }
}

impl<N: Clone, E: Clone + Default, P: Clone> JellyflowFretBridge<N, E, P> {
    /// Binds the engine and store to a live pane in a mounted blueprint. The pane should be
    /// focusable and admit pointer hits. Retained interactive children own their own input.
    pub fn mount(
        tree: &mut UiTree,
        mounted: &MountedBundle,
        pane: NodeId,
        mut engine: CanvasEngine,
        store: GraphStore<N, E, P>,
    ) -> Option<Self> {
        if mounted.tree_id() != tree.id() || !mounted.is_live_node(pane) {
            return None;
        }
        let occupant = tree.occupant_id(pane)?;
        input::claim_canvas_keys(tree, pane, engine.profile().bindings.tab_navigation);
        engine.sync(&store);
        engine.set_reduce_motion_with_effects(tree.reduced_motion());
        Some(Self {
            pane: occupant,
            feedback_slot: None,
            minimap_hit: None,
            surface: tree.interaction_root(pane),
            mount: mounted.root_instance(),
            retired: false,
            engine,
            store,
            host_intents: None,
            formatter: Rc::new(semantics::English),
            pinch: None,
            node_title: None,
            edge_style: None,
            node_accent: None,
            custom_card_chrome: false,
            capture: None,
            hover: None,
            focus: None,
            now_ns: tree.frame_monotonic_ns(),
            last_tick_ns: None,
            settle: None,
            bounds: Rect::default(),
            suspended: false,
            dirty: true,
            plan: MountPlan::default(),
            pending: false,
            frame: FramePlan::default(),
            hits: FrameHits::default(),
            published_hit_stamp: None,
            measurements: Vec::new(),
            debug_layers: None,
            debug_scene: None,
            paint: GraphPaint::default(),
            painter: paint::FramePainter::default(),
        })
    }

    /// Gives the host exclusive ownership of edits and undo/redo. Discards local
    /// history and sends borrowed requests during input dispatch. The canvas reports
    /// no local commit. Publish accepted batches with [`Self::apply_remote`] or restore
    /// a complete document with [`Self::replace_graph`].
    #[must_use]
    pub fn with_host_intents(mut self, emit: impl FnMut(GraphIntent<'_>) + 'static) -> Self {
        self.store = self.store.with_max_history(0);
        self.host_intents = Some(Box::new(emit));
        self
    }

    /// Replaces the projection with a validated host snapshot, discarding document-bound
    /// gestures, hit data and history. A rejected snapshot leaves the projection intact.
    /// Returns false if the pane has retired.
    pub fn replace_graph(
        &mut self,
        tree: &mut UiTree,
        graph: Graph<N, E, P>,
    ) -> Result<bool, jellyflow::StoreError> {
        if !self.is_live(tree) {
            return Ok(false);
        }
        self.store.replace_graph(graph)?;
        self.engine.sync(&self.store);
        self.release_capture(tree);
        self.hover = None;
        self.pinch = None;
        self.pending = false;
        self.debug_scene = None;
        self.request_frame();
        self.update_wakes();
        Ok(true)
    }

    /// Derives accessible titles from the document's node payload.
    #[must_use]
    pub fn with_node_title(mut self, title: fn(&N) -> &str) -> Self {
        self.node_title = Some(title);
        self
    }

    /// Localizes retained labels and live announcements for this pane.
    #[must_use]
    pub fn with_a11y_formatter(mut self, formatter: Rc<dyn CanvasA11yFormatter>) -> Self {
        self.formatter = formatter;
        self
    }

    /// Colors individual edges (including two-tone cast gradients) using the live graph.
    #[must_use]
    pub fn with_edge_style(mut self, style: EdgeStyleFn<N, E, P>) -> Self {
        self.edge_style = Some(style);
        self
    }

    /// Supplies per-node accent colors for card headers, comment frames, and minimap thumbnails.
    #[must_use]
    pub fn with_node_accent(mut self, accent: NodeAccentFn<N>) -> Self {
        self.node_accent = Some(accent);
        self
    }

    /// Lets the caller's [`Self::record_sandwich`] callback paint foreground node cards directly
    /// without the built-in default card shell underneath.
    #[must_use]
    pub fn with_custom_card_chrome(mut self, enabled: bool) -> Self {
        self.custom_card_chrome = enabled;
        self
    }

    /// Split the paint overlay around real card subtrees. Place this non-interactive
    /// render slot above them at the same bounds as the pane. Clear it on unmount.
    pub fn set_feedback_slot(&mut self, tree: &UiTree, slot: Option<NodeId>) -> bool {
        if !self.is_live(tree) {
            return false;
        }
        self.feedback_slot = match slot {
            None => None,
            Some(id) if id != self.pane.node() && tree.interaction_root(id) == self.surface => {
                let Some(slot) = tree.occupant_id(id) else {
                    return false;
                };
                Some(slot)
            }
            _ => return false,
        };
        self.request_frame();
        true
    }

    /// Frames a node using Jellyflow's safe-area anchor, zoom and selection options.
    /// Call after the first layout has established a viewport size.
    pub fn focus_node(
        &mut self,
        tree: &mut UiTree,
        node: jellyflow::NodeId,
        options: FocusOptions,
    ) -> CanvasEffects {
        if !self.is_live(tree) || !paint::valid_bounds(self.bounds) {
            return CanvasEffects::default();
        }
        let effects = self.engine.focus_node_with(&self.store, node, options);
        self.accept_effects(tree, &effects);
        effects
    }

    /// Applies the app preference independently of the system preference in the tree.
    pub fn set_host_reduce_motion(&mut self, tree: &mut UiTree, reduce: bool) -> CanvasEffects {
        let Some(mut effects) = self.reconcile(tree, tree.frame_monotonic_ns()) else {
            return CanvasEffects::default();
        };
        let mut change = self.engine.set_host_reduce_motion_with_effects(reduce);
        if reduce {
            change.merge(self.engine.settle_animations());
        }
        self.accept_effects(tree, &change);
        effects.merge(change);
        effects
    }

    /// Sets the palette used to record the pane.
    pub fn set_paint(&mut self, paint: GraphPaint) {
        if self.paint != paint {
            self.paint = paint;
            self.request_frame();
        }
    }

    /// Queues a new mount and measurement pass after a retained content change.
    pub fn request_frame(&mut self) {
        self.dirty = true;
    }

    /// Enables the given inspection layers. By default the bridge collects no debug scene.
    pub fn set_debug_overlay(&mut self, layers: Option<DebugOverlayLayers>) {
        if self.debug_layers != layers {
            self.debug_layers = layers;
            self.request_frame();
        }
    }

    /// Reads the engine's current view and motion state.
    pub fn engine(&self) -> &CanvasEngine {
        &self.engine
    }

    /// Reads the current document. In host-controlled mode both history stacks stay empty.
    pub fn store(&self) -> &GraphStore<N, E, P> {
        &self.store
    }

    fn current_hit_stamp(&self) -> HitPlanStamp {
        use jellyflow::GraphSource as _;
        HitPlanStamp {
            viewport: self.engine.view().viewport(),
            scene_rev: self.engine.view().scene_rev(),
            document: self.store.document_key(),
            revisions: self.store.revisions(),
        }
    }

    /// Returns the current completed frame after measurement and hit publication.
    pub fn frame(&self) -> Option<&FramePlan> {
        (!self.retired && !self.dirty && self.frame.mount_accepted).then_some(&self.frame)
    }

    /// Picks the visible target at a pane-local point against the most recently published frame.
    ///
    /// Unlike [`Self::frame`], this remains available while a pure visual repaint is queued (for
    /// example between a hover `PointerMove` and a same-frame `PointerDown`), but returns `None`
    /// whenever the viewport, scene revision, or document state has diverged from the published
    /// hit plan so callers never mistake stale geometry for [`jellyflow::HitTarget::Background`].
    pub fn hit_test(&self, point: jellyflow::ViewPoint) -> Option<jellyflow::HitTarget> {
        (!self.retired
            && self.frame.mount_accepted
            && point.is_finite()
            && self.published_hit_stamp == Some(self.current_hit_stamp()))
        .then(|| {
            self.frame
                .hit_plan
                .pick(self.engine.view(), &self.store, point)
        })
    }

    /// Consumes mount deltas from `BaseRuntime::flush_with_mount_deltas`. A pane whose session
    /// was reset or retired must be mounted again before it can receive input.
    pub fn sync_mount(
        &mut self,
        tree: &mut UiTree,
        mounted: &MountedBundle,
        delta: &MountDelta,
    ) -> CanvasEffects {
        if mounted.tree_id() == tree.id()
            && self.mount == mounted.root_instance()
            && (delta.sessions_reset.contains(&self.pane.node())
                || !mounted.is_live_node(self.pane.node())
                || !self.is_live(tree))
        {
            return self.retire(tree);
        }
        CanvasEffects::default()
    }

    /// Releases this pane's lease and stops its wakes before the host discards the bridge.
    pub fn retire(&mut self, tree: &mut UiTree) -> CanvasEffects {
        if self.retired || self.pane.tree() != tree.id() {
            return CanvasEffects::default();
        }
        let effects = self.window_blur(tree);
        if self.pane.is_live_in(tree) {
            tree.set_control_keys(self.pane.node(), Default::default());
        }
        self.retired = true;
        self.pending = false;
        self.frame.clear();
        self.published_hit_stamp = None;
        self.debug_scene = None;
        effects
    }

    /// Applies a guarded remote batch and reconciles its receipt against live Jellyflow gestures.
    /// Local Undo continues to use the store's guarded history. Inspect returned input
    /// events for CanvasEvent::UndoConflict even when another entry replayed successfully.
    pub fn apply_remote(
        &mut self,
        tree: &mut UiTree,
        now_ns: u64,
        batch: &ChangeBatch,
    ) -> CanvasEffects {
        let Some(mut effects) = self.reconcile(tree, now_ns) else {
            return CanvasEffects::default();
        };
        let outcome = self.store.apply_remote_batch(batch);
        if let ApplyOutcome::Applied(receipt) = &outcome {
            let remote = self
                .engine
                .sync_remote_receipt_animated(&self.store, receipt);
            self.accept_effects(tree, &remote);
            effects.merge(remote);
        }
        effects.apply_outcomes.push(outcome);
        effects
    }

    /// Reports frame and timer work in the same monotonic nanosecond domain as input.
    pub fn wake_demand(&self) -> WakeDemand {
        let wake = self.engine.wake_demand();
        if self.retired {
            WakeDemand::Parked
        } else if !self.suspended && wake.motion.needs_visual_frame() {
            WakeDemand::ContinuousFrame
        } else if !self.suspended && (self.dirty || wake.redraw) {
            WakeDemand::OneShotDeadline {
                deadline_ns: self.now_ns,
            }
        } else if let Some((_, deadline_ns)) = self.settle {
            WakeDemand::OneShotDeadline { deadline_ns }
        } else {
            WakeDemand::Parked
        }
    }

    /// Services motion, a due settle timer, and input retirement using the host clock.
    /// Call on a requested wake or after a focus or reduced-motion preference change.
    pub fn advance(&mut self, tree: &mut UiTree, now_ns: u64) -> CanvasEffects {
        let Some(mut effects) = self.reconcile(tree, now_ns) else {
            return CanvasEffects::default();
        };
        if self
            .capture
            .is_some_and(|lease| !lease.is_pointer_live(tree) || !lease.has_capture(tree))
        {
            self.cancel_pointer(tree, &mut effects);
        }
        let pending = self.engine.take_pending_effects();
        self.accept_effects(tree, &pending);
        effects.merge(pending);
        if let Some(last_tick) = self.last_tick_ns
            && last_tick < self.now_ns
        {
            self.last_tick_ns = Some(self.now_ns);
            let dt_secs = (self.now_ns - last_tick) as f32 * 1e-9;
            let tick = self.engine.tick(&self.store, dt_secs);
            self.accept_effects(tree, &tick);
            effects.merge(tick);
        }
        if let Some((wake, deadline)) = self.settle
            && self.now_ns >= deadline
        {
            let settled = self
                .engine
                .on_viewport_settle_timer_elapsed_for(wake.generation);
            self.accept_effects(tree, &settled);
            effects.merge(settled);
        }
        effects
    }

    /// Starts a new layout pass. Complete it before painting or handling more input.
    pub fn begin_frame(&mut self, bounds: Rect) -> Option<&MountPlan> {
        // A collapsed pane cannot acknowledge a redraw. Keep the settle timer live.
        self.suspended = !paint::valid_bounds(bounds);
        if self.retired || self.suspended {
            self.bounds = Rect::default();
            self.pending = false;
            self.frame.clear();
            self.published_hit_stamp = None;
            self.debug_scene = None;
            self.dirty = true;
            return None;
        }
        self.bounds = bounds;
        self.dirty = true;
        self.pending = true;
        self.engine.begin_frame_into(
            &self.store,
            ViewSize::new(bounds.width, bounds.height),
            &mut self.plan,
        );
        Some(&self.plan)
    }

    fn finish(&mut self, count: usize) -> Option<&FramePlan> {
        if !std::mem::take(&mut self.pending) {
            return None;
        }
        let status = self.engine.finish_frame_measurements_into(
            &self.store,
            &mut self.plan,
            &self.measurements[..count],
            &mut self.frame,
        );
        if status != FinishFrameStatus::Accepted
            || self
                .engine
                .publish_frame_hits_reusing(&mut self.frame, &mut self.hits)
                != PublishHitsOutcome::Published
        {
            self.update_wakes();
            return None;
        }
        self.debug_scene = self.debug_layers.map(|layers| {
            self.engine
                .build_debug_overlay_scene(&self.store, &self.frame, layers, [])
        });
        self.published_hit_stamp = Some(self.current_hit_stamp());
        self.dirty = false;
        self.update_wakes();
        self.frame()
    }

    /// Synchronous alternative for hosts supplying their own measurement pass.
    pub fn update_frame(
        &mut self,
        bounds: Rect,
        measure: impl FnOnce(&GraphStore<N, E, P>, &MountPlan, &mut Vec<NodeMeasurement>),
    ) -> Option<&FramePlan> {
        if self.dirty
            || self.bounds != bounds
            || !self.frame.mount_accepted
            || self.engine.wake_demand().redraw
        {
            self.begin_frame(bounds)?;
            self.measurements.clear();
            measure(&self.store, &self.plan, &mut self.measurements);
            self.finish(self.measurements.len())
        } else {
            self.frame()
        }
    }

    /// Hide the minimap or restore the profile's placement without replacing the document.
    pub fn set_minimap_visible(&mut self, visible: bool) {
        self.engine
            .set_minimap_override((!visible).then_some(None), None);
        self.published_hit_stamp = None;
        self.request_frame();
    }

    /// Change this pane's camera using Jellyflow's normal constraints and scheduling.
    pub fn set_viewport(
        &mut self,
        tree: &mut UiTree,
        viewport: jellyflow::ViewportTransform,
    ) -> CanvasEffects {
        if !self.is_live(tree) {
            return CanvasEffects::default();
        }
        let effects = self.engine.set_viewport(viewport);
        self.accept_effects(tree, &effects);
        effects
    }

    /// Compatibility with the current wire, including the store's custom validator.
    pub fn port_compatibility(&self, id: jellyflow::PortId) -> Option<bool> {
        self.engine.port_compatibility(&self.store, id)
    }

    /// Borrows the cached minimap. Camera-only changes reuse the arrays and update the lens.
    pub fn minimap_scene(&mut self) -> Option<&MiniMapScene> {
        self.frame()?;
        let frame = &self.frame;
        let options = minimap_options(&self.engine);
        Some(self.engine.build_minimap_scene_cached(
            &self.store,
            &frame.presentation,
            frame.viewport_size,
            frame.minimap_projection?,
            options,
        ))
    }

    /// Returns optional debug geometry and diagnostic text for the current frame.
    pub fn debug_scene(&self) -> Option<&DebugOverlayScene> {
        self.frame()?;
        self.debug_scene.as_ref()
    }

    /// Records the underlay, retained cards, and editing feedback. The callback receives the
    /// completed plan and folded opacity inside the pane clip in pane-local coordinates.
    pub fn record_sandwich(
        &mut self,
        out: &mut DrawList,
        retained: impl FnOnce(&mut DrawList, &FramePlan, f32),
    ) {
        self.record(out, self.bounds, 1.0, Pass::Both, retained);
    }

    fn record(
        &mut self,
        out: &mut DrawList,
        bounds: Rect,
        opacity: f32,
        pass: Pass,
        retained: impl FnOnce(&mut DrawList, &FramePlan, f32),
    ) {
        if self.frame().is_none() {
            return;
        }
        let frame = &self.frame;
        if !paint::valid_bounds(bounds)
            || frame.viewport_size != ViewSize::new(bounds.width, bounds.height)
        {
            return;
        }
        let panel = paint::begin_pane(out, bounds);
        let palette = paint::with_opacity(self.paint, opacity);
        let graph = self.store.graph();
        let edge_style = self.edge_style;
        let node_accent = self.node_accent;
        let resolve_accent = |id: jellyflow::NodeId, selected: bool| {
            let resolver = node_accent?;
            let node = graph.nodes.get(&id)?;
            resolver(node, selected, &palette)
        };
        let resolve_edge = |edge_id: EdgeId, role: EdgeVisualRole| {
            let resolver = edge_style?;
            resolver(graph, edge_id, role, &palette)
        };
        let ink_options = jellyflow::EdgeInkPlanOptions::default()
            .with_default_width_px(1.9)
            .with_motion(self.engine.reduce_motion(), self.now_ns as f64 * 1e-9);
        if !matches!(pass, Pass::Feedback) {
            self.painter.underlay(
                out,
                paint::UnderlayCtx {
                    panel,
                    paint: palette,
                    frame,
                    view: self.engine.view(),
                    options: ink_options,
                    custom_card_chrome: self.custom_card_chrome,
                    node_accent: &resolve_accent,
                    edge_style: &resolve_edge,
                },
            );
            retained(out, frame, opacity);
        }
        if matches!(pass, Pass::Underlay) {
            paint::end_pane(out, bounds);
            return;
        }
        self.painter.feedback(out, palette, frame, ink_options);
        if let Some(projection) = frame.minimap_projection {
            let options = minimap_options(&self.engine);
            let scene = self.engine.build_minimap_scene_cached(
                &self.store,
                &frame.presentation,
                frame.viewport_size,
                projection,
                options,
            );
            paint::minimap(out, palette, projection.panel_rect, scene, &resolve_accent);
        }
        if let Some(debug) = &self.debug_scene {
            paint::debug_overlay(out, palette, debug);
        }
        paint::end_pane(out, bounds);
    }

    fn is_live(&self, tree: &UiTree) -> bool {
        !self.retired
            && self.pane.is_live_in(tree)
            && tree.interaction_root(self.pane.node()) == self.surface
    }

    fn reconcile(&mut self, tree: &mut UiTree, now_ns: u64) -> Option<CanvasEffects> {
        if self.pane.tree() != tree.id() || self.retired {
            return None;
        }
        self.now_ns = self.now_ns.max(now_ns);
        if !self.is_live(tree) {
            self.retire(tree);
            return None;
        }
        let mut effects = CanvasEffects::default();
        if self.engine.system_reduce_motion() != tree.reduced_motion() {
            effects = self
                .engine
                .set_reduce_motion_with_effects(tree.reduced_motion());
            if tree.reduced_motion() {
                effects.merge(self.engine.settle_animations());
            }
            self.accept_effects(tree, &effects);
        }
        if self.focus.is_some_and(|seat| !self.has_focus(tree, seat)) {
            let mut lost = self.dispatch(tree, CanvasInput::FocusLost, InputContext::default());
            lost.consumed = false;
            effects.merge(lost);
            self.focus = None;
        }
        Some(effects)
    }

    fn has_focus(&self, tree: &UiTree, seat: SeatId) -> bool {
        tree.window_has_focus(self.surface) && tree.focused_for_seat(seat) == Some(self.pane.node())
    }

    fn window_blur(&mut self, tree: &mut UiTree) -> CanvasEffects {
        self.hover = None;
        self.pinch = None;
        self.focus = None;
        let mut effects = self.engine.cancel_active_gesture();
        effects.merge(self.dispatch_canvas(CanvasInput::WindowBlur, InputContext::default()));
        effects.merge(self.engine.settle_animations());
        self.accept_effects(tree, &effects);
        self.release_capture(tree);
        effects
    }

    fn release_capture(&mut self, tree: &mut UiTree) {
        if let Some(lease) = self.capture.take() {
            lease.release(tree);
        }
    }

    fn dispatch_canvas(&mut self, input: CanvasInput, context: InputContext) -> CanvasEffects {
        if let Some(emit) = &mut self.host_intents {
            let mut target = Projected {
                store: &self.store,
                emit: emit.as_mut(),
            };
            self.engine.dispatch(&mut target, input, context)
        } else {
            self.engine.dispatch(&mut self.store, input, context)
        }
    }

    fn dispatch(
        &mut self,
        tree: &mut UiTree,
        input: CanvasInput,
        context: InputContext,
    ) -> CanvasEffects {
        let effects = self.dispatch_canvas(input, context);
        self.accept_effects(tree, &effects);
        effects
    }

    fn accept_effects(&mut self, tree: &mut UiTree, effects: &CanvasEffects) {
        self.dirty |= effects.redraw;
        if effects.capture == PointerCaptureEffect::Release {
            self.release_capture(tree);
        }
        self.announce_selection(tree, &effects.events);
        self.update_wakes();
    }

    fn update_wakes(&mut self) {
        let wake = self.engine.wake_demand();
        if wake.motion.needs_visual_frame() {
            self.last_tick_ns.get_or_insert(self.now_ns);
        } else {
            self.last_tick_ns = None;
        }
        let pending = wake.settle;
        if pending != self.settle.map(|(wake, _)| wake) {
            self.settle = pending.map(|wake| {
                let delay_ns = (f64::from(wake.delay_secs) * 1e9).ceil() as u64;
                (wake, self.now_ns.saturating_add(delay_ns))
            });
        }
    }
}

enum Pass {
    Both,
    Underlay,
    Feedback,
}

impl<N: Clone, E: Clone + Default, P: Clone> PaintOverlay for JellyflowFretBridge<N, E, P> {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        ((node == self.pane.node() || self.feedback_slot.is_some_and(|s| s.node() == node))
            && self.frame().is_some())
        .then_some(bounds)
    }

    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        if !self.is_live(tree) {
            return;
        }
        let slot = self
            .feedback_slot
            .filter(|s| s.is_live_in(tree) && tree.interaction_root(s.node()) == self.surface);
        let pass = match slot {
            Some(slot) if slot.node() == context.node => Pass::Feedback,
            Some(_) if context.node == self.pane.node() => Pass::Underlay,
            None if context.node == self.pane.node() => Pass::Both,
            _ => return,
        };
        self.record(out, context.bounds, context.opacity, pass, |_, _, _| {});
    }
}

fn minimap_options(engine: &CanvasEngine) -> MiniMapOptions {
    MiniMapOptions::default().with_safe_insets(engine.profile().camera.safe_insets)
}
