//! Composable behavior state and paint-only motion for retained trees.

pub mod edit_session;
mod focus;
pub mod history;
mod layers;
mod motion;
pub mod navigation;
mod placement;
pub mod scope;
pub mod selection;
pub mod tooltip;
pub mod wake;

pub use crate::layout::{AnchorPlacement, AnchorPlacementSpec};
pub use crate::tree::{PanelExit, PanelPresence};
pub use edit_session::{
    ControlledValue, CoreEditProposal, EditAddress, EditSession, TransactionSink,
    TransactionTargetStatus, WriterAuthority,
};
pub use focus::{
    ControllerGlyphFamily, FocusCause, FocusDirection, FocusRecovery, FocusScope, FocusStep,
    Interaction, NavContinuation, NavNeighbors, NavTarget, NavTrap, RovingFocus, SpatialNav,
};
pub use focus::{LogicalFocusRestore, LogicalFocusRow};
pub use history::{EditHistory, HistoryEntry, MergeMode, SaveTicket};
pub(crate) use layers::PortalPaintSpace;
pub use layers::{
    ChildExitPolicy, DismissAttempt, DismissReason, DomainHit, DomainHitRegistration, FloatingSpec,
    Layer, LayerKind, LayerStack, MountTimer, OpenPresentation, OpeningId, OutsidePressPolicy,
    PortalClip, PortalHost, PortalModal, PortalSpace, PortalSpec, PresentationClip,
    PresentationDestination, PresentationSeat, PresentationSource, PresentationUpdate,
};
pub(crate) use motion::TransitionSnap;
pub use motion::{
    Animation, AnimationDirection, AnimationFill, AnimationIterations, AnimationMarker, Curve,
    CurveTrack, DragSpring, DragSpring2D, DragSpringConfig, FlipState, IOS_RUBBER_BAND_CONSTANT,
    KeyframeError, KeyframeTrack, MarkerEvent, MaterialParam, MotionProperty, MotionSample,
    PaintFlip, SpringSpec, SpringState, TransitionSpec, USE_GESTURE_RUBBER_BAND_CONSTANT,
    bounce_to_damping_ratio, overdamped_freq_scale, rubber_band, rubber_band_2d,
    rubber_band_if_out_of_bounds, rubber_band_inverse,
};
pub use navigation::{
    BackDisposition, BackPolicy, DraftRevision, InvalidRoutePolicy, LeaveGuard, NavigationBudget,
    NavigationEntry, NavigationEntryId, NavigationEntryMut, NavigationError, NavigationGuardToken,
    NavigationIntent, NavigationOutcome, NavigationPreparation, NavigationRestorableState,
    NavigationRestorableStateMut, NavigationStack, PendingNavigation, PreparedNavigation,
    RouteReconcileOutcome, RouteValidity,
};
pub use placement::{
    BehindPolicy, CollisionPolicy, FallbackStrategy, FitPlan, FitStatus, FloatingEngine,
    GeometryInput, MeasurementPolicy, OffscreenPolicy, PlacedLayer, Placement,
    PlacementAdjustments, PlacementAlign, PlacementConfigError, PlacementConstraints,
    PlacementOutcome, PlacementPipeline, PlacementPolicy, PlacementSide, PlacementSize,
    PlacementStatus, PlacementStep, PlacementTarget, PlacementVisibility,
    ReferenceVisibilityPolicy, compute_placement,
};
pub(crate) use placement::{LayerGeometry, PlacementMeasure, PlacementMeasurement};
pub use scope::{
    FocusScopeBranch, InputRoutePolicy, PopupHopCredential, RoutingVerdict, ScopeExtent, ScopeId,
    ScopeKind, ScopePolicy, ScopeTree,
};
pub use selection::{
    CollectionTopology, ItemEligibility, NavDelegate, SeatSelectionCursor, SelectionCore,
    SelectionDelta,
};

pub(crate) use focus::FocusState;
pub(crate) use motion::MotionState;
pub use tooltip::{MAX_TOOLTIP_STACK_DEPTH, Tooltip, TooltipLock};

/// Host-configurable overscroll resistance and rebound parameters.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollBounceConfig {
    /// Enables visual overscroll and rebound motion.
    pub enabled: bool,
    /// Fraction of boundary residual delta retained as overscroll.
    pub resistance: f32,
    /// Maximum overscroll in logical pixels.
    pub max_overscroll_ratio: f32,
    /// Undamped angular frequency of the rebound oscillator in rad/s (default 19.0).
    pub rebound_response: f32,
    /// Rebound damping ratio.
    pub rebound_damping: f32,
}

impl Default for ScrollBounceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            resistance: 0.28,
            max_overscroll_ratio: 36.0,
            rebound_response: 19.0,
            rebound_damping: 1.0,
        }
    }
}

impl ScrollBounceConfig {
    /// Returns a disabled configuration that clamps scroll motion to its range.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// Replaces invalid values and clamps each parameter to its safe domain.
    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        Self {
            enabled: self.enabled,
            resistance: if self.resistance.is_nan() {
                defaults.resistance
            } else {
                self.resistance.clamp(0.0, 1.0)
            },
            max_overscroll_ratio: if self.max_overscroll_ratio.is_nan() {
                defaults.max_overscroll_ratio
            } else {
                self.max_overscroll_ratio.clamp(0.0, f32::MAX)
            },
            rebound_response: if self.rebound_response.is_nan() {
                defaults.rebound_response
            } else {
                self.rebound_response.clamp(0.0001, f32::MAX)
            },
            rebound_damping: if self.rebound_damping.is_nan() {
                defaults.rebound_damping
            } else {
                self.rebound_damping.clamp(0.0001, f32::MAX)
            },
        }
    }

    /// Tightens overscroll resistance and its maximum by a nonnegative factor.
    pub fn tighten(self, factor: f32) -> Self {
        let factor = if factor.is_nan() {
            0.0
        } else {
            factor.clamp(0.0, 1.0)
        };
        let mut config = self.sanitized();
        config.resistance *= factor;
        config.max_overscroll_ratio *= factor;
        config
    }

    /// Sets whether overscroll is enabled.
    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Sets the overscroll resistance.
    pub const fn with_resistance(mut self, resistance: f32) -> Self {
        self.resistance = resistance;
        self
    }

    /// Sets the maximum overscroll cap.
    pub const fn with_max_overscroll_ratio(mut self, value: f32) -> Self {
        self.max_overscroll_ratio = value;
        self
    }

    /// Sets the undamped rebound angular frequency in rad/s.
    pub const fn with_rebound_response(mut self, response: f32) -> Self {
        self.rebound_response = response;
        self
    }

    /// Sets the rebound damping ratio.
    pub const fn with_rebound_damping(mut self, damping: f32) -> Self {
        self.rebound_damping = damping;
        self
    }
}

use fret_render::Rect;
use smol_str::SmolStr;

use crate::tree::{accessors, records};

records! {
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Retention policy for an inactive tab panel.
    pub enum KeepLifecycle {
        /// Keep the panel mounted with its bindings active.
        #[default]
        Keep,
        /// Retain the panel while suspending inactive bindings.
        Release,
        /// Unmount an inactive panel and rebuild it on demand.
        Destroy,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Number of items a collection permits in its selection.
    pub enum SelectionMode {
        /// At most one item can be selected.
        #[default]
        Single,
        /// More than one item can be selected.
        Multiple,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    /// Requested change to the selection of a collection.
    pub enum SelectionOp {
        /// Select the target in place of the current selection.
        Replace,
        /// Invert whether the target is selected.
        Toggle,
        /// Select an ordered range from the seat's selection anchor to the target.
        Extend,
    }
}

/// Stable logical key of a row, independent of its retained node or current index.
pub type RowKey = SmolStr;

accessors! {
    fn rect_axes(rect: Rect) -> [[f32; 2]; 2] = [[rect.x, rect.width], [rect.y, rect.height]];
    fn axis_overflow([origin, extent]: [f32; 2], [start, len]: [f32; 2]) -> [f32; 2] =
        [origin - start, start + len - origin - extent].map(|gap| gap.max(0.0));
    fn finite(value: f32) -> f32 = if value.is_finite() { value } else { 0.0 };
}
