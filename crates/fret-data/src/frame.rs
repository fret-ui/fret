//! Hostless frame processing shared by embedded surfaces and headless harnesses.

use std::convert::Infallible;

use fret_core::{
    ActionId, AuthoredEvent, ChangeReason, CoreEditProposal, EditMode, EditPhase, NodeId, NodeKind,
    OccupantId, SurfaceMapping, TransactionId, UiAction, UiTree, WriterAuthority,
    input::AuthoredActionStamp,
    layout::{AvailableSpace, LayoutPass, RootSizing, Size, ViewportMetrics},
    paint::{PaintCache, PaintOverlay, extract_draw_list, extract_draw_list_with_overlay},
    text::{ResolvedTextStyle, TextLayoutCache},
};
use fret_render::{DamageRegion, DrawList, UiSurface};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    BlueprintError, DataStore, SurfaceEnvironment,
    patch::{PublicationStage, PublishBatchId},
    runtime::MountedBundle,
};

/// Actions ready for host delivery after a successful atomic publication.
#[derive(Debug)]
pub struct PublishedBatch {
    id: PublishBatchId,
    actions: Vec<PublishedAction>,
    confirmations: Vec<ConfirmationRequest>,
    settlements: Vec<EditSettlement>,
}

/// Inputs admitted together with mounts and pending writes in a logical frame.
#[doc(hidden)]
#[derive(Debug, Default, Clone, Copy)]
pub struct FrameMountInputs<'a> {
    metrics: Option<SurfaceFrameInput>,
    frame_epoch: Option<u64>,
    environment: Option<FrameEnvironment<'a>>,
}

impl<'a> FrameMountInputs<'a> {
    /// Starts a frame with no staged inputs.
    pub const fn new() -> Self {
        Self {
            metrics: None,
            frame_epoch: None,
            environment: None,
        }
    }

    crate::macros::accessors! {
        /// The presenting surface's layout dimensions, when supplied.
        pub [const] fn metrics(&self) -> Option<SurfaceFrameInput> = self.metrics;
        /// The publication epoch, including for batches without a layout pass.
        pub [const] fn frame_epoch(&self) -> Option<u64> = self.frame_epoch;
        /// Sampled platform preferences and a fallback viewport.
        pub [const] fn environment(&self) -> Option<FrameEnvironment<'a>> = self.environment;
    }

    crate::macros::refinements! {
        [const] fn with_metrics(metrics: Option<SurfaceFrameInput>);
        [const] fn with_frame_epoch(frame_epoch: Option<u64>);
        [const] fn with_environment(environment: Option<FrameEnvironment<'a>>);
    }
}

/// Platform environment sampled by the host for a presenting root.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct FrameEnvironment<'a> {
    root: NodeId,
    surface: SurfaceEnvironment,
    system_locale: Option<&'a str>,
}

impl<'a> FrameEnvironment<'a> {
    /// Samples the root and surface preferences without a locale override.
    pub const fn new(root: NodeId, surface: SurfaceEnvironment) -> Self {
        Self {
            root,
            surface,
            system_locale: None,
        }
    }

    crate::macros::accessors! {
        /// The presenting root when no frame metrics were supplied.
        pub [const] fn root(&self) -> NodeId = self.root;
        /// Platform preferences and last sampled geometry.
        pub [const] fn surface(&self) -> SurfaceEnvironment = self.surface;
        /// Locale used when the application has no localizer.
        pub [const] fn system_locale(&self) -> Option<&'a str> = self.system_locale;
    }

    crate::macros::refinements! {
        [const] fn with_system_locale(system_locale: Option<&'a str>);
        [const] fn with_surface(surface: SurfaceEnvironment);
    }
}

impl FrameMountInputs<'_> {
    pub(crate) fn stage(self, tree: &UiTree, store: &mut DataStore) {
        let Self {
            metrics,
            frame_epoch: _,
            environment,
        } = self;
        if let Some(FrameEnvironment {
            mut root,
            mut surface,
            system_locale,
        }) = environment
        {
            if let Some(input) = metrics {
                let geometry = input.surface_metrics();
                root = input.root;
                surface.viewport = geometry.viewport;
                if input.mapping.is_some() {
                    surface.dpi = geometry.dpi;
                }
                surface.scale = geometry.scale;
            }
            store.set_surface_environment(tree, root, surface);
            if metrics.is_none_or(|input| !input.preserve_system_locale) {
                store.set_system_locale(
                    system_locale,
                    crate::i18n::document_direction(system_locale),
                );
            }
        } else if let Some(input) = metrics {
            input.publish_metrics(tree, store);
        }
    }
}

impl PublishedBatch {
    /// Collects the outputs of a completed publication.
    pub(crate) fn new(
        id: PublishBatchId,
        actions: Vec<PublishedAction>,
        confirmations: Vec<ConfirmationRequest>,
        settlements: Vec<EditSettlement>,
    ) -> Self {
        Self {
            id,
            actions,
            confirmations,
            settlements,
        }
    }

    /// Creates a publication with no host effects for the supplied batch ID.
    pub fn empty(id: PublishBatchId) -> Self {
        Self::new(id, Vec::new(), Vec::new(), Vec::new())
    }

    /// Identity of the published batch.
    pub fn id(&self) -> PublishBatchId {
        self.id
    }

    /// Action intents in publication order.
    pub fn actions(&self) -> &[PublishedAction] {
        &self.actions
    }

    /// Requests waiting for host confirmation.
    pub fn confirmations(&self) -> &[ConfirmationRequest] {
        &self.confirmations
    }

    /// Terminal edit outcomes published by settlement.
    pub fn settlements(&self) -> &[EditSettlement] {
        &self.settlements
    }

    /// Returns the batch ID, published actions, confirmations and settlements without cloning.
    pub fn into_parts(
        self,
    ) -> (
        PublishBatchId,
        Vec<PublishedAction>,
        Vec<ConfirmationRequest>,
        Vec<EditSettlement>,
    ) {
        let Self {
            id,
            actions,
            confirmations,
            settlements,
        } = self;
        (id, actions, confirmations, settlements)
    }

    /// Returns the stage assigned to a published batch.
    pub const fn stage(&self) -> PublicationStage {
        PublicationStage::PostPublishHostEffects
    }

    /// Transfers the ordered actions with their writer and edit metadata.
    pub fn into_published_actions(self) -> Vec<PublishedAction> {
        self.actions
    }

    /// Drains pending confirmations while retaining actions and settlements.
    pub fn drain_confirmations(&mut self) -> impl Iterator<Item = ConfirmationRequest> + '_ {
        self.confirmations.drain(..)
    }

    /// Consumes the batch and yields only its actions in order.
    pub fn into_actions(self) -> impl Iterator<Item = UiAction> {
        self.actions.into_iter().map(|action| action.action)
    }
}

/// An edit carried by a controller's authored event, independent of its authored payload.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthoredEdit {
    mode: EditMode,
    phase: EditPhase,
    reason: ChangeReason,
    tx: TransactionId,
}

impl AuthoredEdit {
    /// Changes the phase while preserving transaction identity and payload.
    #[must_use]
    pub fn with_phase(mut self, phase: EditPhase) -> Self {
        self.phase = phase;
        self
    }

    /// Replaces the proposed value or cumulative change for this event.
    #[must_use]
    pub fn with_mode(mut self, mode: EditMode) -> Self {
        self.mode = mode;
        self
    }

    pub(crate) fn into_proposal(
        self,
        input: &fret_core::input::AuthoredEventInput,
    ) -> CoreEditProposal {
        let Self {
            mode,
            phase,
            reason,
            tx,
        } = self;
        debug_assert_eq!(tx, input.tx());
        input.edit_proposal(phase, mode, reason)
    }

    /// Captures the proposed change and its transaction metadata.
    pub fn new(mode: EditMode, phase: EditPhase, reason: ChangeReason, tx: TransactionId) -> Self {
        Self {
            mode,
            phase,
            reason,
            tx,
        }
    }

    /// Absolute or relative edit to apply.
    pub fn mode(&self) -> &EditMode {
        &self.mode
    }

    /// Lifecycle phase of the proposed edit.
    pub fn phase(&self) -> EditPhase {
        self.phase
    }

    /// Input or host reason for the proposal.
    pub fn reason(&self) -> ChangeReason {
        self.reason
    }

    /// Transaction shared by the edit session.
    pub fn tx(&self) -> TransactionId {
        self.tx
    }
}

impl From<&CoreEditProposal> for AuthoredEdit {
    fn from(proposal: &CoreEditProposal) -> Self {
        Self {
            mode: proposal.mode().clone(),
            phase: proposal.phase(),
            reason: proposal.reason(),
            tx: proposal.tx(),
        }
    }
}

/// A deferred authored event whose entire handler awaits a host decision.
#[derive(Debug, Clone)]
pub struct ConfirmationRequest {
    pub(crate) event: AuthoredEvent,
    pub(crate) actions: SmallVec<[(ActionId, SmolStr); 2]>,
}

impl ConfirmationRequest {
    /// Returns the authored event awaiting confirmation.
    pub fn event(&self) -> &AuthoredEvent {
        &self.event
    }

    /// Returns the action IDs and names awaiting confirmation.
    pub fn actions(&self) -> &[(ActionId, SmolStr)] {
        &self.actions
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Terminal status of a published edit transaction.
pub enum SettlementOutcome {
    /// The authoritative writer accepted the edit.
    Applied {
        /// Revision of the accepted value.
        revision: u64,
    },
    /// The writer rejected the proposal.
    Rejected,
    /// A newer value replaced the edit's base revision.
    Superseded,
    /// The edit's target no longer owns its live identity.
    Retired,
}

/// Terminal result for an edit settled by the local publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditSettlement {
    tx: TransactionId,
    occupant: OccupantId,
    outcome: SettlementOutcome,
}

impl EditSettlement {
    /// Records a terminal outcome for the transaction and its original occupant.
    pub fn new(tx: TransactionId, occupant: OccupantId, outcome: SettlementOutcome) -> Self {
        Self {
            tx,
            occupant,
            outcome,
        }
    }

    pub(crate) fn retire(&mut self) {
        self.outcome = SettlementOutcome::Retired;
    }

    /// Transaction whose edit was settled.
    pub fn tx(&self) -> TransactionId {
        self.tx
    }

    /// Generation-sensitive identity of the edited occupant.
    pub fn occupant(&self) -> OccupantId {
        self.occupant
    }

    /// Result of settling the transaction.
    pub fn outcome(&self) -> SettlementOutcome {
        self.outcome
    }

    /// Resolves the terminal text phase, if this transaction belongs to a native editor.
    pub fn text_receipt(self, tree: &UiTree) -> Option<fret_core::TextEditReceipt> {
        use fret_core::TextSettlementStatus;
        let pending = tree.pending_text_proposal(self.occupant.node(), self.tx, None)?;
        let status = match self.outcome {
            SettlementOutcome::Applied { revision } => TextSettlementStatus::Applied {
                accepted_rev: revision,
            },
            SettlementOutcome::Rejected => TextSettlementStatus::Rejected,
            SettlementOutcome::Superseded => TextSettlementStatus::Superseded,
            SettlementOutcome::Retired => TextSettlementStatus::Cancelled,
        };
        Some(pending.receipt(self.occupant, status))
    }
}

/// An action and the authored event edit that caused it, when present.
#[derive(Debug, Clone, PartialEq)]
pub struct PublishedAction {
    /// Action queued for application dispatch.
    pub action: UiAction,
    /// Original edit metadata for an authored action, when applicable.
    pub edit: Option<AuthoredEdit>,
    /// Authority of the write route, if this action carries an edit.
    pub writer: Option<WriterAuthority>,
    /// Live occupant identity associated with the proposal.
    pub occupant: Option<OccupantId>,
    pub(crate) stamp: Option<AuthoredActionStamp>,
    pub(crate) target: Option<OccupantId>,
    pub(crate) surface: Option<OccupantId>,
    pub(crate) missing_occupant: bool,
}

impl PublishedAction {
    /// Native editor identity frozen before publication and path routing.
    pub fn text_proposal(&self) -> Option<fret_core::PendingTextEdit> {
        self.stamp.as_ref()?.text_proposal()
    }

    /// Returns the edit phase stored in the action or its authored metadata.
    pub fn edit_phase(&self) -> Option<EditPhase> {
        self.edit
            .as_ref()
            .map(|edit| edit.phase)
            .or(match self.action {
                UiAction::SetPath { phase, .. } => Some(phase),
                _ => None,
            })
    }

    /// Checks an action delayed across further publications. A cancel closes the edit
    /// named by its transaction and original occupant, including after retirement.
    pub fn is_deliverable_in(&self, tree: &UiTree) -> bool {
        if self.edit_phase() == Some(EditPhase::Cancel) {
            return self.action.surface().tree() == tree.id();
        }
        self.is_live(tree)
    }
}

/// Layout and time inputs for one surface frame.
#[derive(Debug, Clone, Copy)]
pub struct SurfaceFrameInput {
    /// Root to lay out and extract.
    pub root: NodeId,
    /// Logical viewport used by layout.
    pub viewport: ViewportMetrics,
    surface: UiSurface,
    mapping: Option<SurfaceMapping>,
    frame_epoch: Option<u64>,
    monotonic_ns: Option<u64>,
    wall_clock_motion: bool,
    preserve_system_locale: bool,
    /// Elapsed time supplied by the host, in seconds.
    pub delta_seconds: f32,
    /// Sizing strategy used by the surface root.
    pub root_sizing: RootSizing,
    /// Whether to extract a fresh draw list even when paint is clean.
    pub force_extract: bool,
}

impl SurfaceFrameInput {
    /// Creates frame input from logical metrics, scale, and elapsed seconds.
    pub fn new(root: NodeId, viewport: ViewportMetrics, scale: f32, delta_seconds: f32) -> Self {
        let [width, height] = viewport.size();
        Self {
            root,
            viewport,
            surface: UiSurface::ScreenOverlay {
                width,
                height,
                scale_factor: scale,
            },
            mapping: None,
            frame_epoch: None,
            monotonic_ns: None,
            wall_clock_motion: false,
            preserve_system_locale: false,
            delta_seconds,
            root_sizing: RootSizing::Surface,
            force_extract: false,
        }
    }

    /// Identifies a logical frame shared by several presenting roots in one tree.
    /// Pass the same epoch to each root and advance it on each new frame. Without an
    /// explicit epoch, each surface step advances its tree, suitable for a single root.
    #[must_use]
    pub fn with_frame_epoch(mut self, epoch: u64) -> Self {
        self.frame_epoch = Some(epoch);
        self
    }

    /// Supplies the monotonic clock used for this frame's wake decision.
    #[must_use]
    pub fn with_clock(mut self, clock: fret_core::FrameClockSample) -> Self {
        self.frame_epoch = Some(clock.frame_epoch);
        self.monotonic_ns = Some(clock.monotonic_ns);
        self.delta_seconds = clock.dt_seconds;
        self
    }

    /// Uses successive monotonic timestamps for Real motion and the supplied step for Sim.
    #[must_use]
    pub fn with_wall_clock(self, clock: fret_core::FrameClockSample) -> Self {
        Self {
            wall_clock_motion: true,
            ..self.with_clock(clock)
        }
    }

    /// Samples the frame's chosen clock before publishing new motion targets.
    pub fn catch_up_motion(self, tree: &mut UiTree) {
        if let Some(clock) = self.clock() {
            if self.wall_clock_motion {
                tree.catch_up_frame_clock(clock);
            } else {
                tree.catch_up_frame_step(clock);
            }
        }
    }

    /// Returns the injected frame clock, when present.
    pub fn clock(self) -> Option<fret_core::FrameClockSample> {
        Some(fret_core::FrameClockSample {
            frame_epoch: self.frame_epoch?,
            dt_seconds: self.delta_seconds,
            monotonic_ns: self.monotonic_ns?,
        })
    }

    /// Matches geometry and glyph density to the actual render surface.
    #[must_use]
    pub fn for_surface(mut self, surface: UiSurface) -> Self {
        self.surface = surface;
        self.mapping = None;
        self
    }

    /// Uses one mapping for the input extent, draw stream and target.
    #[must_use]
    pub fn with_mapping(mut self, mapping: SurfaceMapping) -> Self {
        let root_font_size = self.viewport.root_font_size();
        self.viewport = mapping.into();
        self.viewport = self.viewport.with_root_font_size(root_font_size);
        self.surface = mapping.render_surface();
        self.mapping = Some(mapping);
        self
    }

    /// Keeps the store's system locale when a frame publishes surface preferences.
    #[must_use]
    pub fn preserve_system_locale(mut self) -> Self {
        self.preserve_system_locale = true;
        self
    }

    /// Returns the host's frame epoch, when present.
    pub fn frame_epoch(self) -> Option<u64> {
        self.frame_epoch
    }

    /// Returns the explicit logical-to-physical mapping, when supplied.
    pub fn mapping(self) -> Option<SurfaceMapping> {
        self.mapping
    }

    /// Returns the surface geometry used for rendering.
    pub fn render_surface(self) -> UiSurface {
        self.surface
    }

    /// Returns the physical scale used by rendering and layout.
    pub fn scale_factor(self) -> f32 {
        self.surface.scale_factor()
    }

    /// Publishes layout dimensions before flushing surface bindings.
    pub fn publish_metrics(self, tree: &UiTree, store: &mut DataStore) {
        store.set_surface_metrics(tree, self.root, self.surface_metrics());
    }

    fn surface_metrics(self) -> SurfaceEnvironment {
        let (dpi, scale) = if let Some(mapping) = self.mapping {
            (mapping.dpi(), mapping.scale())
        } else if matches!(self.surface, UiSurface::WorldSpace3D { .. }) {
            (1.0, 1.0)
        } else {
            (self.scale_factor(), self.scale_factor())
        };
        SurfaceEnvironment::new(self.viewport, dpi, scale)
    }

    /// Resolves layout without advancing the frame clock or extracting paint.
    pub fn layout(self, tree: &mut UiTree, text: &mut TextLayoutCache) {
        self.layout_with_measure(tree, text, |_, _, _, _, _| Size::ZERO);
    }

    /// Reports whether this surface still needs a geometry solve.
    pub fn needs_layout(self, tree: &UiTree, text: &mut TextLayoutCache) -> bool {
        let mut pass = LayoutPass::new(self.viewport)
            .for_surface(self.surface)
            .for_root(self.root, self.root_sizing)
            .with_text(text, self.scale_factor());
        if let Some(mapping) = self.mapping {
            pass = pass.with_mapping(mapping);
        }
        tree.needs_layout(&pass)
    }

    /// Resolves layout using caller-provided intrinsic sizes for non-text leaves.
    pub fn layout_with_measure(
        self,
        tree: &mut UiTree,
        text: &mut TextLayoutCache,
        mut measure: impl FnMut(
            NodeId,
            &NodeKind,
            ResolvedTextStyle<'_>,
            Size<Option<f32>>,
            Size<AvailableSpace>,
        ) -> Size<f32>,
    ) {
        let mut pass = LayoutPass::new(self.viewport)
            .for_surface(self.surface)
            .for_root(self.root, self.root_sizing)
            .with_text(text, self.surface.scale_factor())
            .with_measure(&mut measure);
        if let Some(mapping) = self.mapping {
            pass = pass.with_mapping(mapping);
        }
        tree.layout(pass);
    }
}

/// Resolves a frame's layout and its container corrections before overlay paint.
#[derive(Debug)]
pub struct SurfaceFrameLayout<'a> {
    /// Layout and time parameters for this frame.
    pub input: SurfaceFrameInput,
    store: &'a mut DataStore,
    settled: &'a mut bool,
}

impl SurfaceFrameLayout<'_> {
    /// Resolves the frame with the default leaf measurement.
    pub fn layout(self, tree: &mut UiTree, text: &mut TextLayoutCache) {
        self.layout_with_measure(tree, text, |_, _, _, _, _| Size::ZERO);
    }

    /// Uses the same non-text leaf measurement for the initial layout and every correction.
    pub fn layout_with_measure(
        self,
        tree: &mut UiTree,
        text: &mut TextLayoutCache,
        mut measure: impl FnMut(
            NodeId,
            &NodeKind,
            ResolvedTextStyle<'_>,
            Size<Option<f32>>,
            Size<AvailableSpace>,
        ) -> Size<f32>,
    ) {
        self.input.layout_with_measure(tree, text, &mut measure);
        settle_container_metrics(tree, self.store, text, self.input, |input, tree, text| {
            input.layout_with_measure(tree, text, &mut measure);
        });
        *self.settled = true;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
/// Update and extraction status for a completed surface frame.
pub struct SurfaceFrameResult {
    repainted: bool,
    wake: fret_core::WakeDemand,
    damage: DamageRegion,
}

impl SurfaceFrameResult {
    /// Records extraction and scheduling demand after a frame.
    pub const fn new(repainted: bool, wake: fret_core::WakeDemand) -> Self {
        Self {
            repainted,
            wake,
            damage: if repainted {
                DamageRegion::FULL
            } else {
                DamageRegion::EMPTY
            },
        }
    }

    crate::macros::accessors! {
        /// Whether the frame rebuilt its draw list.
        pub [const] fn repainted(&self) -> bool = self.repainted;
        /// Whether the surface needs continuous frames.
        pub [const] fn motion_busy(&self) -> bool = matches!(self.wake, fret_core::WakeDemand::ContinuousFrame);
        /// Complete scheduling demand, including a future one-shot deadline.
        pub [const] fn wake(&self) -> fret_core::WakeDemand = self.wake;
        /// Logical surface damage produced by this frame.
        ///
        /// Returns [`DamageRegion::EMPTY`] when the draw list was reused without repainting.
        /// When damage tracking is enabled on [`PaintCache`], returns the conservative dirty
        /// region in surface-local logical pixels; otherwise returns [`DamageRegion::FULL`]
        /// on repainted frames.
        pub [const] fn damage(&self) -> DamageRegion = self.damage;
    }

    crate::macros::refinements! {
        [const] fn with_wake(wake: fret_core::WakeDemand);
        [const] fn with_damage(damage: DamageRegion);
    }
}

/// Borrows the state shared by frames with or without a widget controller.
#[derive(Debug)]
pub struct SurfaceFrame<'a> {
    tree: &'a mut UiTree,
    store: &'a mut DataStore,
    text: &'a mut TextLayoutCache,
    paint_cache: &'a mut PaintCache,
    draw_list: &'a mut DrawList,
    targets_changed: bool,
}

impl<'a> SurfaceFrame<'a> {
    /// Borrows the retained state and reusable render buffers for a frame.
    pub const fn new(
        tree: &'a mut UiTree,
        store: &'a mut DataStore,
        text: &'a mut TextLayoutCache,
        paint_cache: &'a mut PaintCache,
        draw_list: &'a mut DrawList,
    ) -> Self {
        Self {
            tree,
            store,
            text,
            paint_cache,
            draw_list,
            targets_changed: false,
        }
    }

    crate::macros::accessors! {
        /// Retained UI tree that owns the surface root.
        pub [const] fn tree(&self) -> &UiTree = self.tree;
        /// Mutably borrows the frame's tree.
        pub fn tree_mut(&mut self) -> &mut UiTree = self.tree;
        /// Data store containing the mounted bindings.
        pub [const] fn store(&self) -> &DataStore = self.store;
        /// Mutably borrows the frame's store.
        pub fn store_mut(&mut self) -> &mut DataStore = self.store;
        /// Text shaping and glyph layout cache.
        pub [const] fn text(&self) -> &TextLayoutCache = self.text;
        /// Mutably borrows the frame's text.
        pub fn text_mut(&mut self) -> &mut TextLayoutCache = self.text;
        /// Retained paint extraction cache.
        pub [const] fn paint_cache(&self) -> &PaintCache = self.paint_cache;
        /// Mutably borrows the frame's paint cache.
        pub fn paint_cache_mut(&mut self) -> &mut PaintCache = self.paint_cache;
        /// Destination for the extracted render commands.
        pub [const] fn draw_list(&self) -> &DrawList = self.draw_list;
        /// Mutably borrows the frame's draw list.
        pub fn draw_list_mut(&mut self) -> &mut DrawList = self.draw_list;
    }

    /// Redirects extraction and rebuilds the destination even if its font scope matches.
    #[must_use]
    pub const fn with_render_targets(
        mut self,
        paint_cache: &'a mut PaintCache,
        draw_list: &'a mut DrawList,
    ) -> Self {
        self.paint_cache = paint_cache;
        self.draw_list = draw_list;
        self.targets_changed = true;
        self
    }

    /// Splits the tree and store for a mount or controller publication.
    pub fn tree_store_mut(&mut self) -> (&mut UiTree, &mut DataStore) {
        (self.tree, self.store)
    }

    /// Splits the tree and text cache for a layout pass.
    pub fn tree_text_mut(&mut self) -> (&mut UiTree, &mut TextLayoutCache) {
        (self.tree, self.text)
    }

    /// Checks layout against the current tree and text cache.
    pub fn needs_layout(&mut self, input: SurfaceFrameInput) -> bool {
        input.needs_layout(self.tree, self.text)
    }

    /// Returns the original borrows of the tree, store, text cache, paint cache and draw list.
    pub fn into_parts(
        self,
    ) -> (
        &'a mut UiTree,
        &'a mut DataStore,
        &'a mut TextLayoutCache,
        &'a mut PaintCache,
        &'a mut DrawList,
    ) {
        let Self {
            tree,
            store,
            text,
            paint_cache,
            draw_list,
            targets_changed: _,
        } = self;
        (tree, store, text, paint_cache, draw_list)
    }
}

impl SurfaceFrame<'_> {
    /// Resolves mounts and runtime bindings while preserving queued actions and mount deltas.
    pub fn flush<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
    ) -> Result<(), BlueprintError> {
        self.text.prune_removed(self.tree);
        self.store.flush_mounts(self.tree, mounts)?;
        Ok(())
    }

    /// Publishes queued edits and mounts. The caller can deliver the returned actions to the host.
    pub fn publish<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
    ) -> Result<PublishedBatch, BlueprintError> {
        self.text.prune_removed(self.tree);
        self.store.publish_frame(self.tree, mounts)
    }

    /// Flushes bindings, runs controller cleanup, advances time, then lays out and paints.
    pub fn step<'mount>(
        mut self,
        input: SurfaceFrameInput,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        prune_controllers: impl FnOnce(&mut UiTree),
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.tree.begin_style_reconciliation();
        let result = (|| {
            self.tree.admit_anim_frame_requests(input.root);
            self.text.prune_removed(self.tree);
            if input.clock().is_some() {
                input.catch_up_motion(self.tree);
                let _ = self.tree.resolve_keymap_deadlines();
            }
            let mut mounts: SmallVec<[_; 8]> = mounts.into_iter().collect();
            let publication = self.store.publish_mount_group(
                self.tree,
                mounts.iter_mut().map(|mount| &mut **mount),
                Some(input),
                false,
            );
            if let Some(epoch) = input.frame_epoch {
                self.tree
                    .flush_diagnostics(epoch, fret_core::FrameStage::Publication);
            }
            publication?;
            prune_controllers(self.tree);
            for mount in &mut mounts {
                mount.reset_virtual_feedback_budget();
            }
            self.reborrow().try_finish_with_layout(input, |frame| {
                frame.settle_layout_with_feedback(
                    input,
                    &mut mounts,
                    |_, input, tree, text| input.layout(tree, text),
                    |mounts, frame, allow_publication| {
                        let pending = mounts.iter().any(|mount| {
                            mount.has_pending_container_feedback(frame.tree, input.root)
                        });
                        if pending && allow_publication {
                            frame.store.publish_mount_layout_feedback(
                                frame.tree,
                                mounts.iter_mut().map(|mount| &mut **mount),
                                &mut (),
                            )?;
                        }
                        Ok::<_, BlueprintError>(pending)
                    },
                )?;
                for mount in &mut mounts {
                    mount.flush_scroll_progress(frame.tree, frame.store)?;
                }
                Ok(None)
            })
        })();
        self.tree.end_frame_style_reconciliation(input.root);
        result
    }

    /// Presents an admitted frame with caller layout and an optional frame-local overlay.
    /// Resolve layout through [`SurfaceFrameLayout`] before returning the overlay.
    /// Use [`Self::finish_with_context`] for a layout procedure that manages its own passes.
    /// In a split frame, admit redraw requests before publication.
    /// Mark paint dirty when the overlay changes and the draw list would otherwise be reused.
    pub fn finish<'overlay>(
        self,
        input: SurfaceFrameInput,
        layout: impl FnOnce(
            SurfaceFrameLayout<'_>,
            &mut UiTree,
            &mut TextLayoutCache,
        ) -> Option<&'overlay mut dyn PaintOverlay>,
    ) -> SurfaceFrameResult {
        self.finish_with_layout(input, |frame| {
            let mut settled = false;
            let overlay = layout(
                SurfaceFrameLayout {
                    input,
                    store: frame.store,
                    settled: &mut settled,
                },
                frame.tree,
                frame.text,
            );
            if !settled {
                // Callers can run the initial layout directly on the tree.
                frame.settle_container_metrics(input, SurfaceFrameInput::layout);
            }
            overlay
        })
    }

    /// Reuses caller measurement when an admitted container needs a layout correction.
    /// Extracts the overlay from the shared context after layout and focus settle.
    pub fn finish_with_context<'overlay, T>(
        self,
        input: SurfaceFrameInput,
        mut context: T,
        mut layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        overlay: impl FnOnce(T) -> Option<&'overlay mut dyn PaintOverlay>,
    ) -> SurfaceFrameResult {
        self.finish_with_layout(input, |frame| {
            layout(&mut context, input, frame.tree, frame.text);
            frame.settle_container_metrics(input, |input, tree, text| {
                layout(&mut context, input, tree, text);
            });
            overlay(context)
        })
    }

    /// Presents already published mounts with bounded layout feedback before paint.
    #[doc(hidden)]
    pub fn finish_with_mount_context<'overlay, T>(
        self,
        input: SurfaceFrameInput,
        mounts: &mut [&mut MountedBundle],
        mut context: T,
        layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        mut publish: impl FnMut(
            &mut T,
            &mut UiTree,
            &mut DataStore,
            &mut [&mut MountedBundle],
        ) -> Result<(), BlueprintError>,
        overlay: impl FnOnce(T) -> Option<&'overlay mut dyn PaintOverlay>,
    ) -> Result<SurfaceFrameResult, BlueprintError> {
        self.try_finish_with_layout(input, |frame| {
            for mount in &mut *mounts {
                mount.reset_virtual_feedback_budget();
            }
            frame.settle_layout_with_feedback(
                input,
                &mut context,
                layout,
                |context, frame, allow_publication| {
                    let SurfaceFrame { tree, store, .. } = frame;
                    let pending = mounts
                        .iter()
                        .any(|mount| mount.has_pending_container_feedback(tree, input.root));
                    if pending && allow_publication {
                        publish(context, tree, store, mounts)?;
                    }
                    Ok::<_, BlueprintError>(pending)
                },
            )?;
            for mount in &mut *mounts {
                mount.flush_scroll_progress(frame.tree, frame.store)?;
            }
            Ok(overlay(context))
        })
    }

    fn finish_with_layout<'overlay>(
        self,
        input: SurfaceFrameInput,
        layout: impl FnOnce(&mut Self) -> Option<&'overlay mut dyn PaintOverlay>,
    ) -> SurfaceFrameResult {
        self.try_finish_with_layout(input, |frame| Ok::<_, Infallible>(layout(frame)))
            .unwrap_or_else(|never| match never {})
    }

    #[doc(hidden)]
    pub fn try_finish_with_layout<'overlay, E>(
        self,
        input: SurfaceFrameInput,
        layout: impl FnOnce(&mut Self) -> Result<Option<&'overlay mut dyn PaintOverlay>, E>,
    ) -> Result<SurfaceFrameResult, E> {
        self.try_finish_with_scoped_overlay(input, layout, |overlay, paint| paint(overlay))
    }

    /// Let a host borrow node-local painters during frame finalization. The layout result
    /// owns the registration context and the callback invokes `paint` exactly once.
    #[doc(hidden)]
    pub fn try_finish_with_scoped_overlay<T, E>(
        mut self,
        input: SurfaceFrameInput,
        layout: impl FnOnce(&mut Self) -> Result<T, E>,
        with_overlay: impl FnOnce(
            T,
            &mut dyn FnMut(Option<&mut dyn PaintOverlay>) -> SurfaceFrameResult,
        ) -> SurfaceFrameResult,
    ) -> Result<SurfaceFrameResult, E> {
        use fret_core::FrameStage;

        self.tree.begin_style_reconciliation();
        self.store.advance_frame(self.tree, input);
        let overlay = match layout(&mut self) {
            Ok(overlay) => overlay,
            Err(err) => {
                self.tree.end_frame_style_reconciliation(input.root);
                return Err(err);
            }
        };
        // Acquire application painters at the original post-layout point on every frame.
        Ok(with_overlay(overlay, &mut |overlay| {
            self.store.sync_material_paint(self.tree);
            self.tree.end_frame_style_reconciliation(input.root);
            self.tree.reconcile_active_pointer_hover();
            let now = self.tree.frame_monotonic_ns();
            let wake = if let Some(epoch) = input.frame_epoch
                && self.tree.diagnostic_sink().is_some()
            {
                let wake = self.tree.record_surface_wake(input.root, now);
                self.tree
                    .flush_diagnostics(epoch, FrameStage::LayoutAndMotion);
                wake
            } else {
                self.tree.surface_wake_demand(input.root, now)
            };
            let surface_switched =
                self.paint_cache.last_extracted_surface() != Some((self.tree.id(), input.root));
            let repainted = self.targets_changed
                || input.force_extract
                || surface_switched
                || self.tree.has_dirty_surface_visuals(input.root)
                || self.draw_list.font_scope() != self.text.font_scope();
            if !repainted {
                self.tree.observe_frame(self.draw_list);
            } else if let Some(overlay) = overlay {
                extract_draw_list_with_overlay(
                    self.tree,
                    input.root,
                    self.text,
                    self.paint_cache,
                    input.surface.scale_factor(),
                    self.draw_list,
                    overlay,
                );
            } else {
                extract_draw_list(
                    self.tree,
                    input.root,
                    self.text,
                    self.paint_cache,
                    input.surface.scale_factor(),
                    self.draw_list,
                );
            }
            self.tree.clear_surface_visuals(input.root);
            self.tree.clear_dirty();
            if let Some(epoch) = input.frame_epoch
                && self.tree.diagnostic_sink().is_some()
            {
                self.tree
                    .flush_diagnostics(epoch, FrameStage::ProjectionAndPresent);
            }
            let damage = if !repainted {
                DamageRegion::EMPTY
            } else if self.targets_changed || input.force_extract || surface_switched {
                DamageRegion::FULL
            } else {
                self.paint_cache.damage_region()
            };
            SurfaceFrameResult::new(repainted, wake.demand()).with_damage(damage)
        }))
    }

    /// Settles proved layout dependencies, then delivers focus requests against the final geometry.
    /// Frame presentation does this before hover reconciliation and draw extraction.
    pub fn settle_container_metrics(
        &mut self,
        input: SurfaceFrameInput,
        layout: impl FnMut(SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
    ) {
        settle_container_metrics(self.tree, self.store, self.text, input, layout);
    }

    /// Settles layout with a host-provided mount group that can be borrowed between solves.
    /// `feedback` reports pending mount work and publishes it when within the pass limit.
    #[doc(hidden)]
    pub fn settle_layout_with_feedback<T, E>(
        &mut self,
        input: SurfaceFrameInput,
        context: &mut T,
        mut layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
        mut feedback: impl FnMut(&mut T, &mut SurfaceFrame<'_>, bool) -> Result<bool, E>,
    ) -> Result<(), E> {
        let Self {
            tree,
            store,
            text,
            paint_cache,
            draw_list,
            targets_changed,
        } = self;
        tree.try_with_deferred_pointer_hover(|tree| {
            layout(context, input, tree, text);
            settle_layout_feedback(
                (tree, store, text),
                input,
                context,
                layout,
                |context, tree, store, text, allow| {
                    feedback(
                        context,
                        &mut SurfaceFrame {
                            tree,
                            store,
                            text,
                            paint_cache,
                            draw_list,
                            targets_changed: *targets_changed,
                        },
                        allow,
                    )
                },
            )
        })
    }

    /// Borrows the same surface resources for a nested publication.
    pub fn reborrow(&mut self) -> SurfaceFrame<'_> {
        SurfaceFrame {
            tree: self.tree,
            store: self.store,
            text: self.text,
            paint_cache: self.paint_cache,
            draw_list: self.draw_list,
            targets_changed: self.targets_changed,
        }
    }
}

fn settle_container_metrics(
    tree: &mut UiTree,
    store: &mut DataStore,
    text: &mut TextLayoutCache,
    input: SurfaceFrameInput,
    mut layout: impl FnMut(SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
) {
    settle_layout_feedback(
        (tree, store, text),
        input,
        &mut (),
        |(), input, tree, text| layout(input, tree, text),
        |(), _, _, _, _| Ok::<_, Infallible>(false),
    )
    .unwrap_or_else(|never| match never {});
}

const BUNDLE_LAYOUT_FEEDBACK_LIMIT: usize = 4;

fn settle_layout_feedback<T, E>(
    (tree, store, text): (&mut UiTree, &mut DataStore, &mut TextLayoutCache),
    input: SurfaceFrameInput,
    context: &mut T,
    mut layout: impl FnMut(&mut T, SurfaceFrameInput, &mut UiTree, &mut TextLayoutCache),
    mut feedback: impl FnMut(
        &mut T,
        &mut UiTree,
        &mut DataStore,
        &mut TextLayoutCache,
        bool,
    ) -> Result<bool, E>,
) -> Result<(), E> {
    let mut bundle_passes = 0;
    loop {
        let allow_publication = bundle_passes < BUNDLE_LAYOUT_FEEDBACK_LIMIT;
        let pending = tree
            .with_layout_feedback(|tree| feedback(context, tree, store, text, allow_publication))?;
        let project = pending && allow_publication;
        let mut relayout = false;
        if project {
            text.prune_removed(tree);
            bundle_passes += 1;
            relayout = input.needs_layout(tree, text);
        }

        if !relayout {
            if pending && !project {
                tree.request_anim_frame(input.root);
            }
            break;
        }
        layout(context, input, tree, text);
    }
    store.settle_focus_requests(tree, Some(input.root));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{NodeStyle, WakeDemand, layout::Length};
    use fret_render::Color;

    #[test]
    fn only_continuous_wake_requires_motion_frames() {
        for (wake, busy) in [
            (WakeDemand::Parked, false),
            (WakeDemand::ContinuousFrame, true),
            (WakeDemand::OneShotDeadline { deadline_ns: 42 }, false),
        ] {
            let result = SurfaceFrameResult::new(true, wake);
            assert_eq!(result.motion_busy(), busy);
            let other = if busy {
                WakeDemand::Parked
            } else {
                WakeDemand::ContinuousFrame
            };
            assert_eq!(SurfaceFrameResult::new(true, other).with_wake(wake), result);
        }
    }

    #[test]
    fn returning_to_an_older_render_target_rebuilds_its_commands() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.);
                style.height = Length::Percent(100.);
            }),
        );
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([100., 80.]), 1., 0.);
        let mut store = DataStore::new();
        let mut text = TextLayoutCache::new();
        let (mut cache_a, mut a) = (PaintCache::new(), DrawList::new());
        let (mut cache_b, mut b) = (PaintCache::new(), DrawList::new());
        SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut cache_a, &mut a)
            .step(input, [], |_| {})
            .unwrap();
        assert!(a.commands().is_empty());
        tree.node_mut(root)
            .unwrap()
            .set_background(Color::WHITE)
            .unwrap();
        SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut cache_a, &mut a)
            .with_render_targets(&mut cache_b, &mut b)
            .step(input, [], |_| {})
            .unwrap();
        assert!(!b.commands().is_empty());
        assert_eq!(a.font_scope(), b.font_scope());
        let result = SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut cache_b, &mut b)
            .with_render_targets(&mut cache_a, &mut a)
            .step(input, [], |_| {})
            .unwrap();
        assert!(result.repainted());
        assert_eq!(a.commands(), b.commands());
        assert!(
            !SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut cache_a, &mut a)
                .step(input, [], |_| {})
                .unwrap()
                .repainted()
        );
    }

    #[test]
    fn surface_frame_reports_empty_idle_and_exact_mutated_damage() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.height = Length::Percent(100.0);
                style.background = Color::BLACK;
            }),
        );
        let badge = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(24.0);
                    style.height = Length::Px(16.0);
                    style.background = Color::WHITE;
                }),
            )
            .unwrap();
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([200.0, 100.0]), 1.0, 0.0);
        let mut store = DataStore::new();
        let mut text = TextLayoutCache::new();
        let mut cache = PaintCache::new();
        cache.enable_damage_tracking();
        let mut draw_list = DrawList::new();

        // First frame produces full damage.
        let first = SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut cache, &mut draw_list)
            .step(input, [], |_| {})
            .unwrap();
        assert!(first.repainted());
        assert!(first.damage().is_full());

        // Idle frame reuses the draw list with empty damage.
        let idle = SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut cache, &mut draw_list)
            .step(input, [], |_| {})
            .unwrap();
        assert!(!idle.repainted());
        assert!(idle.damage().is_empty());

        // Mutating one child yields bounded partial damage matching that child.
        tree.node_mut(badge)
            .unwrap()
            .set_background(Color::from_srgb8(0x10, 0xB9, 0x81, 0xFF))
            .unwrap();
        let mutated =
            SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut cache, &mut draw_list)
                .step(input, [], |_| {})
                .unwrap();
        assert!(mutated.repainted());
        assert!(!mutated.damage().is_empty());
        assert!(!mutated.damage().is_full());
        let badge_bounds = tree.bounds(badge).unwrap();
        let rects: Vec<_> = mutated.damage().iter().collect();
        assert_eq!(rects, vec![badge_bounds]);

        // Forced extraction reports full damage.
        let mut forced_input = input;
        forced_input.force_extract = true;
        let forced =
            SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut cache, &mut draw_list)
                .step(forced_input, [], |_| {})
                .unwrap();
        assert!(forced.repainted());
        assert!(forced.damage().is_full());
    }
}
