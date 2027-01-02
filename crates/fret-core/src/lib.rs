//! Hostless SoA retained UI tree, dirty-flag invalidation, input routing, layout/text/IME,
//! composable headless behaviors, and host-neutral semantics.
//!
//! `fret-core` never owns a window, event loop, or GPU device.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

pub mod behaviors;
pub mod diagnostics;
mod eligibility;
pub mod input;
pub mod layout;
mod lifecycle;
pub mod machine;
#[path = "behaviors/motion/api.rs"]
mod motion_api;
pub mod observe;
#[path = "."]
mod extraction {
    pub mod paint;
}
mod debug_origin;
#[path = "paint/api.rs"]
pub mod paint;
mod removals;
mod resource;
pub mod runtime;
pub mod semantics;
pub use debug_origin::{NodeDebugOrigin, NodeSourceMap};
pub use semantics::SemanticsActions;
mod spatial;
mod state;
pub mod surface;
pub mod text;
pub mod tree;
pub mod value;

pub use behaviors::wake::{WakeLease, WakeLeaseId, WakeLeaseSnapshot, WakeReason, WakeRegistry};
pub use behaviors::{
    BackDisposition, BackPolicy, CollectionTopology, ControlledValue, CoreEditProposal,
    DraftRevision, EditAddress, EditHistory, EditSession, FloatingSpec, FocusScopeBranch,
    InputRoutePolicy, InvalidRoutePolicy, ItemEligibility, LeaveGuard, NavContinuation,
    NavDelegate, NavigationBudget, NavigationEntry, NavigationEntryId, NavigationEntryMut,
    NavigationError, NavigationGuardToken, NavigationIntent, NavigationOutcome,
    NavigationPreparation, NavigationRestorableState, NavigationRestorableStateMut,
    NavigationStack, OpenPresentation, OpeningId, PendingNavigation, PlacementStatus,
    PopupHopCredential, PreparedNavigation, PresentationDestination, PresentationSeat,
    PresentationSource, PresentationUpdate, RouteReconcileOutcome, RouteValidity, RoutingVerdict,
    ScopeExtent, ScopeId, ScopeKind, ScopePolicy, ScopeTree, SeatSelectionCursor, SelectionCore,
    SelectionDelta, TransactionSink, TransactionTargetStatus, WriterAuthority,
};
pub use eligibility::{NodeEligibility, TextCapabilities};
pub use fret_render::{Rect, SurfaceMapping};
pub use input::{
    ActionId, ActionInterner, ActiveInputDevice, ActiveTransferDrag, ArenaCandidateId,
    AuthoredEvent, AxisLockConfig, AxisSettings, CandidateState, CaptureIntercept, CaptureRule,
    ChangeReason, ChangeSource, ChordFeedback, ChordMissPolicy, ChordPolicy, ClipboardIntent,
    ClipboardRequest, CommandAvailability, CommandContext, CommandDescriptor, CommandProjection,
    CommandProjectionBuffers, CommandRegistry, CommandRoute, CommitPolicy, ContextDomain,
    ContextFallback, ContextKey, ContextLookup, ContextOrigin, ContextSlotValue, ContextTag, CueId,
    CueTrigger, CursorIcon, CursorResolver, DetailedShortcutConflict, DispatchOptions, DragAxis,
    DragEffect, DragHandles, DragPreview, DragPreviewContent, DropDestination, EditMode, EditPhase,
    EventKind, ExternalDragOffer, FallbackLayerId, FocusOnPointer, GamepadAxis,
    GamepadRepeatSettings, GestureAdmissionError, GestureArena, GestureCollection,
    GestureCollector, GestureDelivery, GestureEvent, GestureEvents, GestureId, GestureRegistration,
    GestureSlop, GestureSpec, HapticKind, HitFilter, InputContext, InputDeviceId, InputEvent,
    InputOrigin, InputResponse, InputRoutingVerdict, InputSample, KeyBinding, KeyChord, KeyCode,
    KeyRoutePolicy, KeyStroke, Keymap, KeymapBindingToken, KeymapOwnerId, LockOwner, LockedAxis,
    MenuEntryKind, MenuNode, MenuPlacement, MenuRegistry, MenuSurfaceId, MenuSurfaceKind,
    Modifiers, NavDirection, OwnerStamp, PINCH_SCALE_ANGLE_RATIO_DEG, PINCH_WHEEL_RATIO,
    PendingKeyChord, PhysicalKey, PhysicalSequenceId, PinchAngleUnwrapper, PinchAxis,
    PointerButton, PointerDispatchOptions, PointerId, PointerSequenceKey, ProjectedMenu,
    ProjectedMenuItem, Ray3, RoutingEvent, RoutingOutcome, RoutingReason, RoutingTrace,
    RoutingTraceEntry, RoutingTraceSubscription, ScrollCandidate, ScrollDecision, ScrollInputKind,
    ScrollPhase, ScrollSample, ScrollSessionState, ScrollSourceId, ScrollWriteLease, SeatId,
    SeatStamp, SequencePhase, ShortcutCatalog, ShortcutConflict, ShortcutConflictKind,
    ShortcutEntry, ShortcutOwner, ShortcutPlatform, ShortcutStroke, SkippedHit, SpringLoad,
    SpringLoadEvent, SurfaceOrigin, TransactionId, TransferDragHandoff, TransferDropValidator,
    UiAction, UiCue, UndoPolicy, ValueEdit, WheelBubbleOutcome, WheelDeltaUnit,
    WheelInertiaTracker, WheelNormalizationConfig, WhenCompileError, WhenExpr, WhenExprId,
    WhenOperand, WorldPointerRouter, WorldPointerTarget, WorldUiFace, WorldUiHit, WorldUiPanel,
    WorldUiQuad, WriteBinding, classify_wheel_input, cursor_anchored_zoom, normalize_wheel_delta,
    pinch_magnification_factor, restrict_to_locked_axis, select_locked_axis, select_pinch_axis,
    wheel_pinch_magnification_factor,
};
pub use input::{
    AlphaHitMask, AlphaMaskHitFilter, ExternalDropHandoff, ExternalDropOutcome, OverlayHostScope,
    PointerVerdict,
};
pub use layout::Direction;
pub use layout::scroll::{OverscanPrewarmBudget, project_fling_snap_target};
pub use motion_api::{ClockDomain, FlipMode, MotionSampleLease, ValueSmoother};
pub use paint::EditorPaintContext;
pub use removals::{RemovalCursor, RemovalLagged};
pub use resource::{
    AtlasRegion, MaterialPaintLease, ResourceStatus, TextureResolution, TextureResource,
};
pub use spatial::SharedElementKey;
pub use state::{
    AttrChannel, EffectiveWakeSource, FrameClockSample, FrameDiagnosticRecord, FrameDiagnosticSink,
    FrameStage, OccupantEpoch, OccupantId, SurfaceWakeDemand, SurfaceWakeSnapshot, WakeDemand,
};
pub use surface::{UiScalePolicy, UiScaleSnap};
pub use text::{
    DocumentSelection, DocumentTextPoint, HoldAction, ImePurpose, ImeQuery, InlayDecoration,
    LineDecoration, MarkDecoration, MirrorPolicy, RichSpan, RichSpanHit, RichToken, RichTokenPaint,
    RichTokenVisual, TextDecorationOverlay, TextDecorationStyle, TextModifierRange,
    TextModifierUnit, TextOrientation, Utf16Range, WritingMode,
};
pub use text::{
    PendingTextEdit, TextEditReceipt, TextEditSeq, TextInputStamp, TextReadSource,
    TextSettlementStatus, TextValueOrigin,
};
pub use tree::{
    ClipPath, CornerRadiusMode, DirtyFlags, FocusMode, HitMode, ModFrameDiagnostic, ModFrameUsage,
    ModRuntimeId, NodeId, NodeKind, NodeMut, NodeStyle, PointerFilter, PseudoChange, PseudoState,
    TextColorSpec, ThemedBackground, Transform2d, TreeError, TreeId, UiTree,
};
pub use value::{PathId, UiValue};

/// Per-node extension state keyed by the full, generational [`NodeId`].
/// Use one map per [`UiTree`] and prune it with that tree's [`RemovalCursor`].
///
/// ```compile_fail,E0308
/// use fret_core::{NodeId, NodeStateMap};
/// let _: slotmap::SecondaryMap<NodeId, u8> = NodeStateMap::new();
/// ```
#[derive(Debug, Clone)]
pub struct NodeStateMap<T>(slotmap::SecondaryMap<NodeId, T>);

impl<T> Default for NodeStateMap<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> NodeStateMap<T> {
    /// Creates an empty map.
    pub fn new() -> Self {
        Self(slotmap::SecondaryMap::new())
    }

    /// Reserves storage for the given number of node slots.
    pub fn with_capacity(capacity: usize) -> Self {
        Self(slotmap::SecondaryMap::with_capacity(capacity))
    }

    /// Returns whether the map holds any node state.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the number of stored entries.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Removes all entries, keeping the existing allocation.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Checks for an entry with this exact node generation.
    pub fn contains_key(&self, node: NodeId) -> bool {
        self.0.contains_key(node)
    }

    /// Borrows the state for this node if it is present.
    pub fn get(&self, node: NodeId) -> Option<&T> {
        self.0.get(node)
    }

    /// Mutably borrows the state for this node if it is present.
    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut T> {
        self.0.get_mut(node)
    }

    /// Stores state for a node and returns the previous value for the same key, if any.
    pub fn insert(&mut self, node: NodeId, value: T) -> Option<T> {
        self.0.insert(node, value)
    }

    /// Removes and returns the state for this node if it is present.
    pub fn remove(&mut self, node: NodeId) -> Option<T> {
        self.0.remove(node)
    }

    /// Keeps entries for which the predicate returns `true`.
    pub fn retain(&mut self, keep: impl FnMut(NodeId, &mut T) -> bool) {
        self.0.retain(keep);
    }

    /// Iterates over node IDs and shared references to their state.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (NodeId, &T)> + '_ {
        self.0.iter()
    }

    /// Iterates over node IDs and mutable references to their state.
    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = (NodeId, &mut T)> + '_ {
        self.0.iter_mut()
    }

    /// Iterates over the node IDs that have stored state.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = NodeId> + '_ {
        self.0.keys()
    }

    /// Iterates over shared references to the stored state.
    pub fn values(&self) -> impl ExactSizeIterator<Item = &T> + '_ {
        self.0.values()
    }

    /// Iterates over mutable references to the stored state.
    pub fn values_mut(&mut self) -> impl ExactSizeIterator<Item = &mut T> + '_ {
        self.0.values_mut()
    }
}

impl<T> std::ops::Index<NodeId> for NodeStateMap<T> {
    type Output = T;

    fn index(&self, node: NodeId) -> &Self::Output {
        &self.0[node]
    }
}

impl<T> std::ops::IndexMut<NodeId> for NodeStateMap<T> {
    fn index_mut(&mut self, node: NodeId) -> &mut Self::Output {
        &mut self.0[node]
    }
}

#[doc(hidden)]
mod public_boundary_contracts {
    //! The tree and gesture API expose node identities and sequence observations.
    //!
    //! ```compile_fail,E0603
    //! use fret_core::tree::DenseColumn;
    //! ```
    //!
    //! ```compile_fail,E0603
    //! use fret_core::input::arena::SequenceSlot;
    //! ```
    //!
    //! ```compile_fail,E0624
    //! let _ = fret_core::GestureArena::MAX_SEQUENCES;
    //! ```
    //!
    //! ```compile_fail,E0616
    //! let tree = fret_core::UiTree::new();
    //! let _ = tree.kinds;
    //! ```
    //!
    //! ```compile_fail,E0616
    //! let style = fret_core::NodeStyle::default();
    //! let _ = style.calcs;
    //! ```
    //!
    //! ```compile_fail,E0616
    //! let semantics = fret_core::semantics::SemanticsNode::default();
    //! let _ = semantics.additional_labels;
    //! ```
}
