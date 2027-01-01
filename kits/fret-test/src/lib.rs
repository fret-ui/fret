#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Deterministic input, semantics, output, and frame budgets for testing retained Fret UIs.
//!
//! GPU captures are opt-in through the `golden` feature.

use std::{
    iter::successors,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use fret_base::{BaseRuntime, UiSurfaceRuntime};
use fret_core::{
    FrameClockSample, InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NodeId,
    PointerButton, PointerId, SeatId, UiAction, UiTree,
    input::{PointerPhase, UiCue},
    layout::{LayoutPass, ViewportMetrics},
    observe::{CoreFrameStats, SnapshotMode, UiObserver, UiSnapshot},
    paint::{PaintCache, extract_draw_list_unobserved},
    semantics::{SemanticActionRequest, SemanticsActions},
    text::{Blob, GlyphFont, TextLayoutCache},
};
use fret_data::{
    BlueprintError, DataStore, SurfaceEnvironment, UiBlueprint,
    frame::{
        ConfirmationRequest, FrameEnvironment, PublishedBatch, SurfaceFrame, SurfaceFrameInput,
    },
    patch::{CompiledModule, CustomTagSpec, EnvironmentScope, MountDelta, MountOptions},
    runtime::MountedBundle,
};
use fret_render::DrawList;
use thiserror::Error;

#[cfg(feature = "surface-audit")]
mod driver;
#[cfg(feature = "cpu-golden")]
pub mod golden;
#[cfg(feature = "surface-audit")]
mod invariants;
mod layout_anomalies;
#[cfg(feature = "surface-audit")]
pub mod matrix;
mod preview_stability;
mod reports;
mod semantics;
#[cfg(any(feature = "stateful", all(test, feature = "surface-audit")))]
pub mod stateful;
#[cfg(feature = "cpu-golden")]
mod tape;
#[doc(hidden)]
pub mod test_support;
pub mod ux_oracles;

impl std::fmt::Debug for test_support::drag_number::CapturedInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Move { point, delta } => f
                .debug_struct("Move")
                .field("point", point)
                .field("delta", delta)
                .finish(),
            Self::Release(point) => f.debug_tuple("Release").field(point).finish(),
            Self::Cancel => f.write_str("Cancel"),
            Self::Other => f.write_str("Other"),
        }
    }
}

impl std::fmt::Debug for test_support::drag_number::DragNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DragNumber").finish_non_exhaustive()
    }
}

#[cfg(feature = "surface-audit")]
impl std::fmt::Debug for test_support::live_access::LiveAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveAccess").finish_non_exhaustive()
    }
}

#[cfg(all(feature = "surface-audit", feature = "cpu-golden"))]
pub use driver::SurfaceState;
#[cfg(feature = "surface-audit")]
pub use driver::{
    CaptureId, CapturedInput, ElementToken, MotionSettlement, Role, Selector, SemanticAction,
    SemanticLocator, SemanticValue, SurfaceElement, SurfaceTree,
};
#[cfg(feature = "surface-audit")]
pub use invariants::{
    assert_mount_invariants, assert_retained_topology, assert_virtual_pool_bounds,
};
pub use layout_anomalies::{LayoutAnomaly, LayoutAnomalyKind};
pub use reports::{Dt, FrameSteps, JUnitCase, WorkCounts, write_junit, write_junit_if_requested};
pub use semantics::{Finder, check_a11y_invariants};
#[cfg(feature = "surface-audit")]
pub use semantics::{VisualRange, check_range_ratio_parity};
#[cfg(feature = "cpu-golden")]
pub use tape::{DeterministicTape, TapeDelta, TapeEntry, TapeError, TapeRecorder, TapeReplay};
pub use ux_oracles::{
    AppearanceColorSample, AppearanceSnapReport, DEFAULT_FRACTIONAL_DPI_SCALES,
    DEFAULT_MAX_SNAP_CHANNEL_DELTA, DEFAULT_MIN_OVERLAY_OPACITY, DEFAULT_TEMPORAL_SAMPLES_MS,
    FlushClipReport, FlushClipViolation, FocusRingHit, FocusRingKind, InteractiveStorySweep,
    OpacitySample, OpaqueOverlayReport, ScrollOracleAxis, SeatFocusSnapshot, SingleFocusOracle,
    SingleFocusReport, SpuriousScrollReport, SpuriousScrollViolation, StoryControlInventory,
    StorySweepConfig, StorySweepReport, SweepDefect, SweepDefectKind, TemporalCraftOracle,
    TextContrastViolation, ZeroFlushClipOracle, ZeroSpuriousScrollOracle,
    assert_atomic_appearance_snap, assert_atomic_appearance_snap_against_reference,
    assert_opaque_overlay_enter, effective_node_opacity, effective_visible_rect,
};
#[cfg(feature = "allocations")]
pub use ux_oracles::{
    measure_warmed_interaction_allocations, measure_warmed_paint_allocations,
    measure_warmed_pump_allocations,
};

type MountReceiver<'a> = dyn FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta) + 'a;

/// Failure while driving, observing or checking a headless surface.
#[derive(Debug, Error)]
pub enum TestError {
    /// Blueprint mounting or evaluation failed.
    #[error(transparent)]
    Blueprint(#[from] BlueprintError),
    /// A finder did not identify exactly one node.
    #[error("{finder} matched {matches} nodes, expected one")]
    Ambiguous {
        /// Description of the node query.
        finder: String,
        /// Number of nodes it matched.
        matches: usize,
    },
    /// Hit testing the intended gesture point missed the target.
    #[error("{node:?} missed at {point:?}, hit {hit:?}")]
    Missed {
        /// Node selected by the finder.
        node: NodeId,
        /// Attempted logical surface coordinates.
        point: [f32; 2],
        /// Actual hit target, if any.
        hit: Option<NodeId>,
    },
    /// Reload requested before a blueprint was mounted.
    #[error("mount a blueprint before reloading")]
    Unmounted,
    /// A settling step or frame limit was zero.
    #[error("the test clock needs a positive step and frame limit")]
    Clock,
    /// Requested scale was nonpositive or nonfinite.
    #[error("expected a finite positive scale factor, got {0}")]
    ScaleFactor(f32),
    /// Motion persisted through the supplied frame budget.
    #[error("UI motion did not settle within {0} frames")]
    Unsettled(usize),
    /// Retained paint differs from a fresh extraction.
    #[error("retained and freshly extracted draw lists differ")]
    StalePaint,
    /// Capture lease has expired or was consumed.
    #[error("the capture expired or has already been used")]
    StaleCapture,
    /// No further capture epoch can be issued.
    #[error("surface capture epochs exhausted")]
    CaptureExhausted,
    /// Surface did not publish the required full semantic tree.
    #[error("the surface did not publish a full semantic projection")]
    SemanticProjection,
    /// A selector segment could not be parsed.
    #[error("invalid selector segment {0:?}")]
    MalformedSelector(String),
    /// A semantic query did not identify exactly one element.
    #[error("{selector} matched {matches} elements, expected one\n{sample}")]
    SelectorMatch {
        /// Query that required a unique result.
        selector: String,
        /// Number of matching elements.
        matches: usize,
        /// Diagnostic excerpt of the surface tree.
        sample: String,
    },
    /// The target rejected the named accessibility operation.
    #[error("the exposed element rejected {0}")]
    SemanticAction(&'static str),
    /// Coordinates or deltas are invalid for the captured surface.
    #[error("input has invalid surface coordinates or deltas")]
    InvalidInput,
    /// Layout differs from the snapshot at the given path.
    #[error("layout snapshot differs at {0}")]
    LayoutSnapshot(PathBuf),
    /// Reading or writing a test artifact failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Rendering or comparing a captured frame failed.
    #[cfg(feature = "cpu-golden")]
    #[error(transparent)]
    Golden(#[from] golden::GoldenError),
    /// A measured counter exceeded its configured ceiling.
    #[error("{metric} used {actual} with a limit of {limit}")]
    Budget {
        /// Name of the resource being checked.
        metric: &'static str,
        /// Observed usage in the metric’s units.
        actual: u64,
        /// Inclusive maximum permitted usage.
        limit: u64,
    },
}

/// Pointer settings and hit-test policy for a synthetic click.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct ClickOptions {
    /// Button pressed and released, primary by default.
    pub button: PointerButton,
    /// Temporary keyboard modifiers held during the click.
    pub modifiers: Modifiers,
    /// Whether a missed hit target should fail the gesture.
    pub warn_if_missed: bool,
}

impl Default for ClickOptions {
    fn default() -> Self {
        Self {
            button: PointerButton::Primary,
            modifiers: Modifiers::default(),
            warn_if_missed: true,
        }
    }
}

impl ClickOptions {
    /// Selects the pointer button for the gesture.
    pub fn with_button(mut self, button: PointerButton) -> Self {
        self.button = button;
        self
    }

    /// Sets modifiers for the duration of the click.
    pub fn with_modifiers(mut self, modifiers: Modifiers) -> Self {
        self.modifiers = modifiers;
        self
    }
}

/// Timing and work observed after a frame pump.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    elapsed: Duration,
    stats: CoreFrameStats,
    repainted: bool,
    motion_busy: bool,
    wake: fret_core::WakeDemand,
}

impl Frame {
    /// Records the outcome of one virtual frame pump.
    pub fn new(
        elapsed: Duration,
        stats: CoreFrameStats,
        repainted: bool,
        motion_busy: bool,
        wake: fret_core::WakeDemand,
    ) -> Self {
        Self {
            elapsed,
            stats,
            repainted,
            motion_busy,
            wake,
        }
    }

    /// Elapsed time on the injected test clock.
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }

    /// Core work counters for this frame.
    pub fn stats(&self) -> &CoreFrameStats {
        &self.stats
    }

    /// Whether this pump extracted a new draw list.
    pub fn repainted(&self) -> bool {
        self.repainted
    }

    /// Whether motion is still active after the pump.
    pub fn motion_busy(&self) -> bool {
        self.motion_busy
    }

    /// Scheduling demand published by the surface.
    pub fn wake(&self) -> fret_core::WakeDemand {
        self.wake
    }
}

/// Host-facing messages collected between drains.
#[derive(Debug, Default)]
pub struct Output {
    actions: Vec<UiAction>,
    cues: Vec<UiCue>,
    confirmations: Vec<ConfirmationRequest>,
}

impl Output {
    /// Groups the messages collected during one drain interval.
    pub fn new(
        actions: Vec<UiAction>,
        cues: Vec<UiCue>,
        confirmations: Vec<ConfirmationRequest>,
    ) -> Self {
        Self {
            actions,
            cues,
            confirmations,
        }
    }

    /// Dispatched application actions.
    pub fn actions(&self) -> &[UiAction] {
        &self.actions
    }

    /// Takes ownership of the actions.
    pub fn into_actions(self) -> Vec<UiAction> {
        self.actions
    }

    /// Feedback cues requested by the UI.
    pub fn cues(&self) -> &[UiCue] {
        &self.cues
    }

    /// Takes ownership of the cues.
    pub fn into_cues(self) -> Vec<UiCue> {
        self.cues
    }

    /// Requests awaiting confirmation from the host.
    pub fn confirmations(&self) -> &[ConfirmationRequest] {
        &self.confirmations
    }

    /// Takes ownership of the confirmations.
    pub fn into_confirmations(self) -> Vec<ConfirmationRequest> {
        self.confirmations
    }

    /// Takes all three message queues without copying their contents.
    pub fn into_parts(self) -> (Vec<UiAction>, Vec<UiCue>, Vec<ConfirmationRequest>) {
        (self.actions, self.cues, self.confirmations)
    }
}

#[derive(Debug)]
struct Observer(Arc<Mutex<CoreFrameStats>>);

impl UiObserver for Observer {
    fn on_frame(&self, stats: CoreFrameStats) {
        *self.0.lock().expect("test observer") = stats;
    }

    fn wants_semantics_fingerprint(&self) -> bool {
        true
    }
}

/// Owns a retained tree and drives host-neutral input, layout, and paint.
#[derive(Debug)]
pub struct FretTester {
    /// Retained nodes and interaction state under test.
    pub tree: UiTree,
    /// Data bindings and host values used by the surface.
    pub store: DataStore,
    /// Headless controller runtime for the test surface.
    pub base: BaseRuntime,
    root: NodeId,
    environment: SurfaceEnvironment,
    explicit_environment: bool,
    screen_overlay: bool,
    elapsed: Duration,
    input_time_origin: f64,
    monotonic_origin: u64,
    frame_epoch: u64,
    step_phase: (Dt, u32),
    text: TextLayoutCache,
    anomaly_text: layout_anomalies::AnomalyText,
    reshape_sample: Option<ReshapeSample>,
    paint_cache: PaintCache,
    list: DrawList,
    observed: Arc<Mutex<CoreFrameStats>>,
    mounted: Option<MountedBundle>,
    mount_delta: Option<MountDelta>,
    output: Output,
    force_extract: bool,
    framed_store_revision: u64,
    #[cfg(feature = "surface-audit")]
    capture: Option<driver::CaptureLease>,
    #[cfg(feature = "surface-audit")]
    capture_epoch: u64,
    #[cfg(feature = "surface-audit")]
    surface_audit: Option<Box<invariants::SurfaceAudit>>,
    #[cfg(any(feature = "stateful", all(test, feature = "surface-audit")))]
    replay_audit: Option<invariants::ReplayAudit>,
}

#[derive(Debug)]
struct ReshapeSample {
    nodes: Vec<NodeId>,
    overflowed: bool,
}

impl FretTester {
    /// Wraps an existing tree and data store at a logical viewport size.
    pub fn new(tree: UiTree, mut store: DataStore, root: NodeId, size: (f32, f32)) -> Self {
        let viewport = ViewportMetrics::new(size.into());
        store.set_surface_metrics(&tree, root, SurfaceEnvironment::new(viewport, 1.0, 1.0));
        Self::from_parts(tree, store, root, viewport)
    }

    fn from_parts(
        mut tree: UiTree,
        store: DataStore,
        root: NodeId,
        viewport: ViewportMetrics,
    ) -> Self {
        let observed = Arc::new(Mutex::new(CoreFrameStats::default()));
        tree.set_observer(Some(Arc::new(Observer(Arc::clone(&observed)))));
        tree.set_cue_capacity(256);
        let text = bundled_text_cache();
        let anomaly_text = layout_anomalies::AnomalyText::new(text.font_scope());
        let input_time_origin = tree.input_time();
        let monotonic_origin = tree.frame_monotonic_ns();
        let frame_epoch = tree.animation_frame_epoch().unwrap_or_default();
        let framed_store_revision = store.value_revision();
        Self {
            tree,
            store,
            base: BaseRuntime::default(),
            root,
            environment: SurfaceEnvironment::new(viewport, 1.0, 1.0),
            explicit_environment: false,
            screen_overlay: false,
            elapsed: Duration::ZERO,
            input_time_origin,
            monotonic_origin,
            frame_epoch,
            step_phase: (Dt::Fixed(Duration::ZERO), 0),
            text,
            anomaly_text,
            reshape_sample: None,
            paint_cache: PaintCache::new(),
            list: DrawList::new(),
            observed,
            mounted: None,
            mount_delta: None,
            output: Output::default(),
            force_extract: true,
            framed_store_revision,
            #[cfg(feature = "surface-audit")]
            capture: None,
            #[cfg(feature = "surface-audit")]
            capture_epoch: 0,
            #[cfg(feature = "surface-audit")]
            surface_audit: None,
            #[cfg(any(feature = "stateful", all(test, feature = "surface-audit")))]
            replay_audit: None,
        }
    }

    /// Mounts the named template with a fresh data store and the supplied tag registrations.
    pub fn mount(
        blueprint: UiBlueprint,
        template: &str,
        size: (f32, f32),
        tags: &[CustomTagSpec],
    ) -> Result<Self, TestError> {
        Self::mount_with_store(blueprint, template, size, tags, DataStore::new())
    }

    /// Mounts with preconfigured host paths, asset handles, and locale metadata.
    pub fn mount_with_store(
        blueprint: UiBlueprint,
        template: &str,
        size: (f32, f32),
        tags: &[CustomTagSpec],
        store: DataStore,
    ) -> Result<Self, TestError> {
        Self::mount_with_options(
            blueprint,
            template,
            size,
            tags,
            store,
            MountOptions::default(),
        )
    }

    /// Mounts with explicit options and enables change tracking for control attachment.
    pub fn mount_with_options(
        blueprint: UiBlueprint,
        template: &str,
        size: (f32, f32),
        tags: &[CustomTagSpec],
        store: DataStore,
        options: MountOptions,
    ) -> Result<Self, TestError> {
        Self::mount_compiled(blueprint.compile(tags)?, template, size, store, options)
    }

    /// Mounts with explicit options and virtual window adapters, attaching `BaseRuntime`.
    pub fn mount_with_virtual_adapters(
        blueprint: UiBlueprint,
        template: &str,
        size: (f32, f32),
        tags: &[CustomTagSpec],
        store: DataStore,
        mut options: MountOptions,
        adapters: fret_data::patch::VirtualAdapters,
    ) -> Result<Self, TestError> {
        options.virtual_adapters = Some(adapters);
        Self::mount_compiled(blueprint.compile(tags)?, template, size, store, options)
    }

    /// Mounts the admitted executable used by compiled assets and the deterministic tape.
    pub fn mount_compiled(
        module: Arc<CompiledModule>,
        template: &str,
        size: (f32, f32),
        store: DataStore,
        options: MountOptions,
    ) -> Result<Self, TestError> {
        let mut admission = fret_data::patch::MountAdmissionOptions::default();
        admission.mount = options;
        Self::mount_compiled_with_admission(module, template, size, store, admission)
    }

    /// Mounts a compiled module with explicit admission options such as material bindings.
    pub fn mount_compiled_with_admission(
        module: Arc<CompiledModule>,
        template: &str,
        size: (f32, f32),
        mut store: DataStore,
        mut options: fret_data::patch::MountAdmissionOptions,
    ) -> Result<Self, TestError> {
        let viewport = ViewportMetrics::new(size.into());
        let mut tree = UiTree::new();
        let environment = options.mount.environment;
        if options.mount.environment == EnvironmentScope::Surface {
            options.mount.environment =
                EnvironmentScope::Initial(SurfaceEnvironment::new(viewport, 1.0, 1.0));
        }
        if matches!(environment, EnvironmentScope::Initial(_)) {
            // Resolve the configured language before expanding the initial tree.
            store.flush(&mut tree);
        }
        let track_changes = options.mount.track_changes;
        options.mount.track_changes = true;
        let mounted = module.mount_with_admission(&mut tree, &mut store, template, options)?;
        let mut tester = Self::from_parts(tree, store, mounted.root(), viewport);
        if let EnvironmentScope::Initial(surface) = environment {
            tester.environment = surface;
            tester.explicit_environment = true;
        }
        tester
            .base
            .attach(&mut tester.tree, &mut tester.store, &mounted)?;
        // Base has seen the initial nodes. Start tracking their subsequent changes separately.
        let initial_delta = mounted.take_delta(&mut tester.store);
        tester.mounted = Some(mounted);
        tester.mount_delta = track_changes.then_some(initial_delta);
        Ok(tester)
    }

    /// Patches the mount in place and reconciles Base before returning.
    pub fn reload(&mut self, blueprint: UiBlueprint) -> Result<(), TestError> {
        self.invalidate_capture();
        let mounted = self.mounted.as_mut().ok_or(TestError::Unmounted)?;
        let pending = &mut self.mount_delta;
        self.base.reload_with_mount_deltas(
            &mut self.tree,
            &mut self.store,
            mounted,
            blueprint,
            |_, _, _, delta| {
                if let Some(pending) = pending {
                    merge_mount_delta(pending, delta);
                }
            },
        )?;
        self.root = mounted.root();
        Ok(())
    }

    /// Returns the current surface root ID.
    pub fn root(&self) -> NodeId {
        self.root
    }
    /// Time advanced by `pump`, suitable for timing gestures deterministically.
    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }
    /// Borrows the live blueprint mount when one exists.
    pub fn mounted(&self) -> Option<&MountedBundle> {
        self.mounted.as_ref()
    }

    /// Configures the mounted surface and its controllers together.
    pub fn with_mount<R>(
        &mut self,
        configure: impl FnOnce(&mut UiTree, &mut DataStore, &mut BaseRuntime, &mut MountedBundle) -> R,
    ) -> Result<R, TestError> {
        self.invalidate_capture();
        let mount = self.mounted.as_mut().ok_or(TestError::Unmounted)?;
        Ok(configure(
            &mut self.tree,
            &mut self.store,
            &mut self.base,
            mount,
        ))
    }

    /// Delivers a host receipt for a Base write. Returns false for actions without a pending receipt.
    pub fn acknowledge_base_write(
        &mut self,
        action: &UiAction,
        outcome: fret_base::WriteOutcome,
    ) -> bool {
        self.base.edit_key_for_action(action).is_some_and(|key| {
            self.base
                .acknowledge_write(&mut self.tree, &mut self.store, key, outcome)
        })
    }

    /// Reconciles Base and returns the pending authored mount changes.
    pub fn take_delta(&mut self) -> Option<MountDelta> {
        let mount = self.mounted.as_mut()?;
        let delta = if [mount.root(), mount.presenting_surface()]
            .into_iter()
            .any(|node| node != NodeId::default() && self.tree.kind(node).is_none())
        {
            mount.unmount(&mut self.tree, &mut self.store)
        } else {
            mount.take_delta(&mut self.store)
        };
        self.base
            .reconcile(&mut self.tree, &mut self.store, mount, &delta);
        Some(
            self.mount_delta
                .as_mut()
                .map_or_else(MountDelta::default, |pending| {
                    merge_mount_delta(pending, &delta);
                    std::mem::take(pending)
                }),
        )
    }

    /// Passes current mount changes to an external controller without exposing the harness internals.
    pub fn sync_mount<R>(
        &mut self,
        sync: impl FnOnce(&mut UiTree, &DataStore, &MountedBundle, MountDelta) -> R,
    ) -> Result<R, TestError> {
        let delta = self.take_delta().ok_or(TestError::Unmounted)?;
        let mounted = self.mounted.as_ref().ok_or(TestError::Unmounted)?;
        Ok(sync(&mut self.tree, &self.store, mounted, delta))
    }
    /// Queries the focused editor for input method state.
    pub fn ime_query(&mut self) -> Option<fret_core::ImeQuery> {
        self.tree.ime_query(self.root, &mut self.text)
    }

    /// Resolves geometry without advancing time or reporting a frame.
    pub fn layout(&mut self) {
        self.anomaly_text.sync_fonts(&mut self.text);
        self.tree.layout(
            LayoutPass::new(self.environment.viewport)
                .for_surface(self.surface())
                .with_text(&mut self.text, self.environment.scale),
        );
    }

    /// Borrows the text layout cache used by the tester.
    pub fn text_cache(&mut self) -> &mut TextLayoutCache {
        self.force_extract = true;
        &mut self.text
    }

    /// Borrows the tree and its text cache together for layout inspection.
    pub fn tree_and_text_cache(&mut self) -> (&UiTree, &mut TextLayoutCache) {
        self.force_extract = true;
        (&self.tree, &mut self.text)
    }

    pub(crate) fn tree_text_and_draw_list(&mut self) -> (&UiTree, &mut TextLayoutCache, &DrawList) {
        (&self.tree, &mut self.text, &self.list)
    }

    pub(crate) fn environment(&self) -> SurfaceEnvironment {
        self.environment
    }

    pub(crate) fn mounted_part(&self, node: NodeId) -> Option<&str> {
        self.mounted.as_ref().and_then(|mounted| mounted.part(node))
    }

    #[cfg(feature = "allocations")]
    pub(crate) fn with_test_observer_disabled<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.tree.set_observer(None);
        struct Restore<'a>(&'a mut FretTester);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0
                    .tree
                    .set_observer(Some(Arc::new(Observer(Arc::clone(&self.0.observed)))));
            }
        }
        let guard = Restore(self);
        f(guard.0)
    }
    /// Overrides the initial geometry, safe area and root font size while preserving host preferences.
    /// Updates the logical viewport and its `$env` dimensions, insets, and breakpoint.
    pub fn set_viewport(&mut self, viewport: ViewportMetrics) {
        if self.environment.viewport != viewport {
            self.environment.viewport = viewport;
            self.sync_surface_metrics();
            self.force_extract = true;
        }
    }

    /// Replaces the simulated host preferences and geometry together.
    pub fn set_environment(&mut self, environment: SurfaceEnvironment) {
        self.environment = environment;
        self.explicit_environment = true;
        self.store
            .set_surface_environment(&self.tree, self.root, environment);
    }
    /// Returns the number of physical pixels per logical unit.
    pub fn scale_factor(&self) -> f32 {
        self.environment.scale
    }

    /// Returns the viewport metrics used by the test surface.
    pub fn viewport(&self) -> ViewportMetrics {
        self.environment.viewport
    }

    /// Presents the next frame as a screen overlay, enabling pixel snapping and screen glass.
    /// The default presents to an offscreen texture.
    /// Returns whether screen-overlay pixel snapping is enabled for layout and paint.
    pub fn screen_overlay(&self) -> bool {
        self.screen_overlay
    }

    /// Switches screen presentation and requests fresh paint when the mode changes.
    pub fn set_screen_overlay(&mut self, enabled: bool) {
        self.force_extract |= self.screen_overlay != enabled;
        self.screen_overlay = enabled;
    }

    fn surface(&self) -> fret_render::UiSurface {
        use fret_render::UiSurface;

        let [width, height] = self.environment.viewport.size();
        let scale_factor = self.environment.scale;
        if self.screen_overlay {
            UiSurface::ScreenOverlay {
                width,
                height,
                scale_factor,
            }
        } else {
            UiSurface::Offscreen {
                width,
                height,
                scale_factor,
            }
        }
    }

    /// Updates raster scale and `$env.scale` without changing logical geometry or input coordinates.
    pub fn set_scale_factor(&mut self, scale_factor: f32) -> Result<(), TestError> {
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(TestError::ScaleFactor(scale_factor));
        }
        if self.environment.scale != scale_factor {
            self.environment.scale = scale_factor;
            if !self.explicit_environment {
                self.environment.dpi = scale_factor;
            }
            self.sync_surface_metrics();
            self.force_extract = true;
        }
        Ok(())
    }

    fn sync_surface_metrics(&mut self) {
        self.store
            .set_surface_metrics(&self.tree, self.root, self.environment);
    }

    /// Captures the public projection of the retained UI tree.
    pub fn snapshot(&self) -> UiSnapshot {
        self.tree.snapshot(SnapshotMode::Public)
    }
    /// Borrows the most recently extracted paint commands.
    pub fn draw_list(&self) -> &DrawList {
        &self.list
    }

    /// Resolves a font ID from the current DrawList without invalidating retained paint.
    pub fn glyph_font(&self, font_id: u32) -> Option<&GlyphFont> {
        self.text.font(font_id)
    }

    /// Opts into tracing Parley shapes with storage reserved for `capacity` entries per pump.
    pub fn track_text_reshapes(&mut self, capacity: usize) {
        self.text.track_reshapes(capacity);
        self.reshape_sample = Some(ReshapeSample {
            nodes: Vec::with_capacity(capacity),
            overflowed: false,
        });
    }

    /// Recorded shapes through the last pump, in execution order. Repeated entries indicate
    /// repeated shaping of that node. Returns an empty slice when tracking is disabled.
    pub fn reshaped_nodes(&self) -> &[NodeId] {
        self.reshape_sample
            .as_ref()
            .map_or(&[], |sample| &sample.nodes)
    }

    /// Reports whether more shapes occurred through the last pump than the trace could store.
    pub fn reshape_tracking_overflowed(&self) -> bool {
        self.reshape_sample
            .as_ref()
            .is_some_and(|sample| sample.overflowed)
    }

    /// Reports whether the retained frame needs a pump before it can be presented.
    pub fn needs_paint(&self) -> bool {
        self.force_extract
            || self.tree.has_dirty_visuals()
            || self.framed_store_revision != self.store.value_revision()
    }

    /// Drains actions, cues and confirmation requests accumulated by the tester.
    pub fn take_output(&mut self) -> Output {
        self.collect_output();
        std::mem::take(&mut self.output)
    }

    fn collect_output(&mut self) {
        if self.store.has_pending_publication(&self.tree) {
            let (mut runtime, mounted, pending) = self.surface_runtime();
            let batch = Self::publish_runtime(&mut runtime, mounted, pending, None)
                .expect("test input publication");
            self.collect_batch(batch);
        } else {
            self.output.cues.extend(self.tree.drain_cues());
        }
    }

    fn collect_batch(&mut self, batch: PublishedBatch) {
        #[cfg(any(feature = "stateful", all(test, feature = "surface-audit")))]
        if let Some(audit) = &mut self.replay_audit {
            for item in batch.actions() {
                audit.observe_edit(&self.tree, &self.base, &item.action);
            }
        }
        let (_, actions, confirmations, _) = batch.into_parts();
        self.output.confirmations.extend(confirmations);
        self.output
            .actions
            .extend(actions.into_iter().map(|item| item.action));
        self.output.cues.extend(self.tree.drain_cues());
    }

    /// Feeds any core input including mouse, touch, gamepad, IME, or projected 3D ray coordinates.
    pub fn dispatch(&mut self, event: InputEvent) -> InputResponse {
        let response = self.dispatch_raw(event);
        self.collect_output();
        response
    }

    /// Runs the normal input dispatch once, then lets external controllers handle the resolved event.
    /// Controller actions, cues, and pointer lock requests are collected before returning.
    pub fn dispatch_with(
        &mut self,
        event: InputEvent,
        route: impl FnOnce(&mut UiTree, &InputEvent, &mut InputResponse),
    ) -> InputResponse {
        let mut response = self.dispatch_raw(event.clone());
        route(&mut self.tree, &event, &mut response);
        response.pointer_lock = self
            .tree
            .take_pointer_lock_request()
            .or(response.pointer_lock);
        self.collect_output();
        response
    }

    /// Dispatches through the normal input pipeline without routing or draining actions or cues.
    /// A later [`Self::take_output`] or [`Self::pump`] collects anything not drained by the caller.
    pub fn dispatch_raw(&mut self, event: InputEvent) -> InputResponse {
        self.invalidate_capture();
        let mut response = self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            self.root,
            event,
            Default::default(),
        );
        let attempts = self.tree.take_matching_dismiss_attempts(|attempt| {
            self.base
                .part_owner(attempt.root)
                .is_some_and(|owner| self.base.collection(owner.control()).is_some())
        });
        for attempt in attempts {
            response.consumed |=
                self.base
                    .resolve_collection_dismissal(&mut self.tree, &self.store, attempt, true);
        }
        response.pointer_lock = self
            .tree
            .take_pointer_lock_request()
            .or(response.pointer_lock);
        response
    }

    /// Routes a controller-owned accessibility request and collects the resulting output.
    pub fn run_semantic_action(&mut self, request: SemanticActionRequest) -> bool {
        self.invalidate_capture();
        let routed = self.base.dispatch_semantic_detailed(
            &mut self.tree,
            &mut self.store,
            self.root,
            SeatId::PRIMARY,
            request,
        );
        let clicked = request.action() == SemanticsActions::ACTIVATE
            && !routed.consumed_activate
            && request.semantics_id() == self.tree.semantics_id(request.target())
            && self.tree.activate_semantic(self.root, request.target());
        self.collect_output();
        clicked || routed.handled
    }

    /// Moves the mouse to the center of a matched node, without pressing a button.
    pub fn hover(&mut self, finder: &Finder<'_>, warn_if_missed: bool) -> Result<(), TestError> {
        let point = self.gesture_point(finder, warn_if_missed)?;
        self.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));
        Ok(())
    }

    /// Clicks a unique match with the current primary seat modifiers.
    pub fn click(&mut self, finder: &Finder<'_>, warn_if_missed: bool) -> Result<(), TestError> {
        let root = self.root();
        self.click_with_options(
            finder,
            ClickOptions {
                warn_if_missed,
                modifiers: self.tree.input_modifiers_for_seat(root, SeatId::PRIMARY),
                ..ClickOptions::default()
            },
        )
    }

    /// Returns matching node IDs in visual reading order.
    pub fn find_all(&self, finder: &Finder<'_>) -> Vec<NodeId> {
        finder.find_all(&self.snapshot())
    }

    /// Clicks a unique match using the supplied button and hit-test policy.
    pub fn click_with_options(
        &mut self,
        finder: &Finder<'_>,
        options: ClickOptions,
    ) -> Result<(), TestError> {
        let point = self.gesture_point(finder, options.warn_if_missed)?;
        self.click_at(point, options);
        Ok(())
    }

    fn click_at(&mut self, point: [f32; 2], options: ClickOptions) {
        let root = self.root();
        let previous = self.tree.input_modifiers_for_seat(root, SeatId::PRIMARY);
        let set_modifiers = |this: &mut Self, modifiers| {
            this.dispatch(InputEvent::KeyUp {
                stroke: KeyStroke::logical(KeyCode::Modifier, modifiers),
            });
        };
        if options.modifiers != previous {
            set_modifiers(self, options.modifiers);
        }
        for phase in [
            PointerPhase::Move([0.0, 0.0]),
            PointerPhase::Down(options.button),
            PointerPhase::Up(options.button),
        ] {
            self.dispatch(phase.at(PointerId::Mouse, point));
        }
        if options.modifiers != previous {
            set_modifiers(self, previous);
        }
    }

    /// Drags a unique match by one logical displacement.
    pub fn drag(
        &mut self,
        finder: &Finder<'_>,
        delta: [f32; 2],
        warn_if_missed: bool,
    ) -> Result<(), TestError> {
        self.drag_steps(finder, &[delta], warn_if_missed)
    }

    /// Hovers over the target, presses once, follows relative logical deltas, then releases.
    /// Steps do not advance time; use dispatch and pump directly for timed gestures.
    pub fn drag_steps(
        &mut self,
        finder: &Finder<'_>,
        steps: &[[f32; 2]],
        warn_if_missed: bool,
    ) -> Result<(), TestError> {
        let point = self.gesture_point(finder, warn_if_missed)?;
        self.drag_at(point, steps);
        Ok(())
    }

    fn drag_at(&mut self, mut point: [f32; 2], steps: &[[f32; 2]]) {
        let mouse = PointerId::Mouse;
        let button = PointerButton::Primary;
        self.dispatch(PointerPhase::Move([0.0, 0.0]).at(mouse, point));
        self.dispatch(PointerPhase::Down(button).at(mouse, point));
        for &[dx, dy] in steps {
            point = [point[0] + dx, point[1] + dy];
            self.dispatch(PointerPhase::Move([dx, dy]).at(mouse, point));
        }
        self.dispatch(PointerPhase::Up(button).at(mouse, point));
    }

    fn gesture_point(&self, finder: &Finder<'_>, check: bool) -> Result<[f32; 2], TestError> {
        let snapshot = self.snapshot();
        let matches = finder.find_all(&snapshot);
        let [target] = matches.as_slice() else {
            let visible = semantics::visible_paths(
                &snapshot,
                &self.tree,
                self.environment.viewport.size(),
                &matches,
            );
            return Err(TestError::Ambiguous {
                finder: format!("{visible}\n{finder:?}"),
                matches: matches.len(),
            });
        };
        self.gesture_point_for_node(*target, PointerId::Mouse, check)
    }

    fn gesture_point_for_node(
        &self,
        target: NodeId,
        pointer: PointerId,
        check: bool,
    ) -> Result<[f32; 2], TestError> {
        let bounds = self.tree.visual_bounds(target).unwrap_or_default();
        let [x, y] = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        let start = [x, y];
        if !semantics::has_area(bounds) || !start.into_iter().all(f32::is_finite) {
            return Err(TestError::Missed {
                node: target,
                point: start,
                hit: None,
            });
        }
        // An active drag keeps routing pointer events after it releases pointer capture.
        if self
            .tree
            .drag_session()
            .is_some_and(|drag| drag.pointer() == pointer)
        {
            return Err(TestError::Missed {
                node: target,
                point: start,
                hit: self.tree.drag_over().map(|(node, _)| node),
            });
        }
        // A new press cannot take over an existing gesture, even on the same node.
        if let Some(capture) = self.tree.pointer_capture(pointer) {
            return Err(TestError::Missed {
                node: target,
                point: start,
                hit: Some(capture.target()),
            });
        }
        if check {
            let [width, height] = self.environment.viewport.size();
            let hit = ((0.0..width).contains(&x) && (0.0..height).contains(&y))
                .then(|| self.tree.hit_test(self.root, [x, y]))
                .flatten();
            let hits_target = successors(hit, |&id| {
                self.tree
                    .parent(id)
                    .filter(|_| id != self.root && !self.tree.layers().is_layer_root(id))
            })
            .any(|id| id == target);
            if !hits_target {
                return Err(TestError::Missed {
                    node: target,
                    point: start,
                    hit,
                });
            }
        }
        Ok(start)
    }

    /// Rounds each `f32` caret tick toward the absolute `f64` target, avoiding clock drift.
    fn sync_input_clock(&mut self) {
        let target = self.input_time_origin + self.elapsed.as_secs_f64();
        let mut now = self.tree.input_time();
        while now < target {
            let mut step = (target - now) as f32;
            if now + f64::from(step) > target {
                step = step.next_down();
            }
            if now + f64::from(step) <= now {
                break;
            }
            let _ = self.tree.tick_caret(step);
            now = self.tree.input_time();
        }
    }

    /// Applies pending updates, advances virtual time, and presents the retained draw list.
    pub fn pump(&mut self, dt: Duration) -> Result<Frame, TestError> {
        self.pump_frame(dt, None)
    }

    /// Fans out mount deltas while stepping a frame, before layout or paint.
    pub fn pump_with_mount_deltas(
        &mut self,
        dt: Duration,
        mut receive: impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta),
    ) -> Result<Frame, TestError> {
        self.pump_frame(dt, Some(&mut receive))
    }

    fn pump_frame(
        &mut self,
        dt: Duration,
        mut receive: Option<&mut MountReceiver<'_>>,
    ) -> Result<Frame, TestError> {
        self.invalidate_capture();
        self.anomaly_text.sync_fonts(&mut self.text);
        self.elapsed = self.elapsed.saturating_add(dt);
        self.frame_epoch = self.frame_epoch.saturating_add(1);
        self.sync_input_clock();
        let elapsed_ns = u64::try_from(self.elapsed.as_nanos()).unwrap_or(u64::MAX);
        let clock = FrameClockSample {
            frame_epoch: self.frame_epoch,
            monotonic_ns: self.monotonic_origin.saturating_add(elapsed_ns),
            dt_seconds: dt.as_secs_f32(),
        };
        let mut input = SurfaceFrameInput::new(
            self.root,
            self.environment.viewport,
            self.environment.scale,
            dt.as_secs_f32(),
        )
        .for_surface(self.surface())
        .with_clock(clock)
        .preserve_system_locale();
        input.force_extract = self.force_extract;
        let surface = self.explicit_environment.then_some(self.environment);
        let (mut runtime, mounted, pending) = self.surface_runtime();
        runtime.frame.tree.admit_anim_frame_requests(input.root);
        runtime.set_frame_metrics(input);
        if let Some(surface) = surface {
            runtime.set_frame_environment(FrameEnvironment {
                root: input.root,
                surface,
                system_locale: None,
            });
        }
        runtime.advance(dt);
        let batch = Self::publish_runtime(&mut runtime, mounted, pending, receive.as_deref_mut())?;
        let result = runtime.finish_with_layout_feedback(
            input,
            (mounted, pending, receive),
            |_, input, tree, text| input.layout(tree, text),
            |(mounted, pending, receive), runtime| -> Result<(), BlueprintError> {
                Self::flush_feedback_runtime(runtime, mounted, pending, receive.as_deref_mut())
            },
            |_, _| Ok(None),
        );
        self.collect_batch(batch);
        let result = result?;
        let _ = self.base.take_delta();
        self.force_extract = false;
        self.framed_store_revision = self.store.value_revision();
        if let Some(sample) = &mut self.reshape_sample {
            let (entries, overflowed) = self.text.drain_reshapes();
            let tree = self.tree.id();
            sample.nodes.clear();
            sample
                .nodes
                .extend(entries.filter_map(|(owner, node)| (owner == tree).then_some(node)));
            sample.overflowed = overflowed;
        }
        let stats = *self.observed.lock().expect("test observer");
        Ok(Frame::new(
            self.elapsed,
            stats,
            result.repainted,
            result.motion_busy,
            result.wake,
        ))
    }

    fn invalidate_capture(&mut self) {
        #[cfg(feature = "surface-audit")]
        {
            self.capture = None;
        }
    }

    fn surface_runtime(
        &mut self,
    ) -> (
        UiSurfaceRuntime<'_>,
        &mut Option<MountedBundle>,
        &mut Option<MountDelta>,
    ) {
        let frame = SurfaceFrame {
            tree: &mut self.tree,
            store: &mut self.store,
            text: &mut self.text,
            paint_cache: &mut self.paint_cache,
            draw_list: &mut self.list,
        };
        (
            UiSurfaceRuntime::new(frame, &mut self.base),
            &mut self.mounted,
            &mut self.mount_delta,
        )
    }

    fn publish_runtime(
        runtime: &mut UiSurfaceRuntime<'_>,
        mounted: &mut Option<MountedBundle>,
        pending: &mut Option<MountDelta>,
        receive: Option<&mut MountReceiver<'_>>,
    ) -> Result<PublishedBatch, BlueprintError> {
        let Some(pending) = pending else {
            return runtime.publish(mounted.iter_mut(), |_, _, _, _| {});
        };
        let batch = runtime.publish(mounted.iter_mut(), |_, _, _, delta| {
            merge_mount_delta(pending, delta);
        })?;
        if let (Some(receive), Some(mount)) = (receive, mounted.as_ref())
            && *pending != MountDelta::default()
        {
            receive(
                runtime.frame.tree,
                runtime.frame.store,
                mount,
                &std::mem::take(pending),
            );
        }
        Ok(batch)
    }

    fn flush_feedback_runtime(
        runtime: &mut UiSurfaceRuntime<'_>,
        mounted: &mut Option<MountedBundle>,
        pending: &mut Option<MountDelta>,
        receive: Option<&mut MountReceiver<'_>>,
    ) -> Result<(), BlueprintError> {
        let Some(pending) = pending else {
            return runtime.flush_with_mount_deltas(mounted.iter_mut(), |_, _, _, _| {});
        };
        runtime.flush_with_mount_deltas(mounted.iter_mut(), |_, _, _, delta| {
            merge_mount_delta(pending, delta);
        })?;
        if let (Some(receive), Some(mount)) = (receive, mounted.as_ref())
            && *pending != MountDelta::default()
        {
            receive(
                runtime.frame.tree,
                runtime.frame.store,
                mount,
                &std::mem::take(pending),
            );
        }
        Ok(())
    }

    /// Advances at 60 Hz for up to ten seconds of virtual time.
    pub fn pump_until_settled(&mut self) -> Result<Frame, TestError> {
        self.settle(Duration::from_secs_f64(1.0 / 60.0), 600)
    }

    /// Pumps positive time steps until motion settles or the frame budget is exhausted.
    pub fn settle(&mut self, step: Duration, max_frames: usize) -> Result<Frame, TestError> {
        if step.is_zero() || max_frames == 0 {
            return Err(TestError::Clock);
        }
        for _ in 0..max_frames {
            let frame = self.pump(step)?;
            let pending_motion = match frame.wake {
                fret_core::WakeDemand::Parked => false,
                fret_core::WakeDemand::ContinuousFrame => true,
                fret_core::WakeDemand::OneShotDeadline { .. } => self
                    .tree
                    .surface_wake_snapshot(self.root, self.tree.frame_monotonic_ns())
                    .is_some_and(|snapshot| {
                        snapshot.sources.iter().any(|source| {
                            matches!(
                                source.reason,
                                fret_core::WakeReason::Animation
                                    | fret_core::WakeReason::Transition
                                    | fret_core::WakeReason::Entrance
                                    | fret_core::WakeReason::Exit
                                    | fret_core::WakeReason::Flip
                                    | fret_core::WakeReason::Scroll
                            )
                        })
                    }),
            };
            if !frame.motion_busy && !pending_motion {
                return Ok(frame);
            }
        }
        Err(TestError::Unsettled(max_frames))
    }

    /// Re-extracts the current UI to catch a stale retained paint stream after a pump.
    pub fn check_retained_paint(&mut self) -> Result<(), TestError> {
        let mut fresh = DrawList::new();
        extract_draw_list_unobserved(
            &self.tree,
            self.root,
            &mut self.text,
            &mut self.paint_cache,
            self.environment.scale,
            &mut fresh,
        );
        (fresh.fingerprint() == self.list.fingerprint())
            .then_some(())
            .ok_or(TestError::StalePaint)
    }
}

// Base drains the underlying mount tracker. Preserve removals for external
// controllers, which can acquire a host container before draining its spawn.
fn merge_mount_delta(pending: &mut MountDelta, delta: &MountDelta) {
    pending.removed.extend(&delta.removed);
    for (nodes, incoming) in [
        (&mut pending.spawned, &delta.spawned),
        (&mut pending.props_changed, &delta.props_changed),
        (&mut pending.sessions_reset, &delta.sessions_reset),
        (&mut pending.parts_changed, &delta.parts_changed),
        (&mut pending.reordered, &delta.reordered),
        (&mut pending.dirty_parents, &delta.dirty_parents),
    ] {
        nodes.retain(|node| delta.removed.binary_search(node).is_err());
        nodes.extend(incoming);
        nodes.sort_unstable();
        nodes.dedup();
    }
    pending.removed.sort_unstable();
    pending.removed.dedup();
    pending
        .props_changed
        .retain(|node| pending.spawned.binary_search(node).is_err());
    pending
        .parts_changed
        .retain(|node| pending.spawned.binary_search(node).is_err());
}

fn bundled_text_cache() -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    text.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    text
}

/// Checks a measured phase, including CPU-only work and independently captured GPU counters.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Budget {
    /// Maximum nodes created during the frame.
    pub spawned: Option<usize>,
    /// Maximum layout passes during the frame.
    pub layout_passes: Option<usize>,
    /// Maximum measured heap allocation count.
    pub allocations: Option<u64>,
    /// Maximum submitted GPU draw calls.
    pub draw_calls: Option<u32>,
    /// Maximum bytes uploaded to the GPU.
    pub uploaded_bytes: Option<u64>,
}

impl Budget {
    /// Sets the maximum nodes created during the frame.
    #[must_use]
    pub fn with_spawned(mut self, spawned: usize) -> Self {
        self.spawned = Some(spawned);
        self
    }

    /// Sets the maximum layout passes during the frame.
    #[must_use]
    pub fn with_layout_passes(mut self, layout_passes: usize) -> Self {
        self.layout_passes = Some(layout_passes);
        self
    }

    /// Sets the maximum measured heap allocation count.
    #[must_use]
    pub fn with_allocations(mut self, allocations: u64) -> Self {
        self.allocations = Some(allocations);
        self
    }

    /// Sets the maximum submitted GPU draw calls.
    #[must_use]
    pub fn with_draw_calls(mut self, draw_calls: u32) -> Self {
        self.draw_calls = Some(draw_calls);
        self
    }

    /// Sets the maximum bytes uploaded to the GPU.
    #[must_use]
    pub fn with_uploaded_bytes(mut self, uploaded_bytes: u64) -> Self {
        self.uploaded_bytes = Some(uploaded_bytes);
        self
    }

    /// Checks enabled ceilings and reports the first exceeded metric.
    pub fn check(
        self,
        frame: Frame,
        allocations: u64,
        draws: u32,
        uploaded: u64,
    ) -> Result<(), TestError> {
        for (metric, actual, limit) in [
            (
                "spawned nodes",
                frame.stats.spawned as u64,
                self.spawned.map(|n| n as u64),
            ),
            (
                "layout passes",
                frame.stats.layout_passes as u64,
                self.layout_passes.map(|n| n as u64),
            ),
            ("heap allocations", allocations, self.allocations),
            (
                "GPU draw calls",
                u64::from(draws),
                self.draw_calls.map(u64::from),
            ),
            ("uploaded bytes", uploaded, self.uploaded_bytes),
        ] {
            if let Some(limit) = limit.filter(|&limit| actual > limit) {
                return Err(TestError::Budget {
                    metric,
                    actual,
                    limit,
                });
            }
        }
        Ok(())
    }
}

/// Counts Rust allocations on the current thread, using the optional instrumented allocator.
#[cfg(feature = "allocations")]
pub fn measure_allocations<T>(operation: impl FnOnce() -> T) -> (T, u64) {
    let mut output = None;
    let allocation = allocation_counter::measure(|| output = Some(operation()));
    (
        output.expect("the allocator measurement ran its operation"),
        allocation.count_total,
    )
}

/// Minimizes a failing sequence without reordering it, trying partitions and their complements.
pub fn ddmin<T: Clone>(input: &[T], mut fails: impl FnMut(&[T]) -> bool) -> Option<Vec<T>> {
    if !fails(input) {
        return None;
    }
    if fails(&[]) {
        return Some(Vec::new());
    }
    let mut current = input.to_vec();
    let mut granularity = 2;
    while current.len() > 1 {
        let chunk = current.len() / granularity;
        let remainder = current.len() % granularity;
        let partitions = (0..granularity).map(|index| {
            let start = index * chunk + index.min(remainder);
            start..start + chunk + usize::from(index < remainder)
        });
        if let Some(range) = partitions
            .clone()
            .find(|range| fails(&current[range.start..range.end]))
        {
            current = current[range].to_vec();
            granularity = 2;
            continue;
        }
        if granularity > 2
            && let Some(candidate) = partitions
                .map(|range| {
                    current[..range.start]
                        .iter()
                        .chain(&current[range.end..])
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .find(|candidate| fails(candidate))
        {
            current = candidate;
            granularity -= 1;
        } else if granularity >= current.len() {
            break;
        } else {
            granularity = granularity.saturating_mul(2).min(current.len());
        }
    }
    Some(current)
}
