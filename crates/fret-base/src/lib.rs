#![forbid(unsafe_code)]
#![warn(missing_docs)]
//! Headless controls and retained surface sessions for Fret.
//!
//! Use [`UiSession`] for one owned surface or [`UiSurfaceRuntime`] to drive
//! a surface from state your application already owns.

mod controls;
mod fuzzy;
pub(crate) mod hover;
mod label;
use fret_core::layout::logical_axis;
mod mounted_parts;
pub mod navigation;
pub use navigation::{
    BackDisposition, BackPolicy, PendingLeaveReceipt, RestorePolicy, RouteBranches, RouteHost,
    RouteLimitError, RouteLimits, RouteOutlet, RouteView, ScrollRestore,
};
mod overlay;
pub(crate) mod pending_intent;
mod port;
mod projector;
mod registry;
mod row_key;
mod runtime;
mod session;
mod spec;
mod step;
mod surface;
mod typeahead;
mod virtual_axis;
mod write;

pub use controls::{CollectionTopology, NavDelegate, SelectionCore};
pub use fret_core::behaviors::selection::{GridNavDelegate, GridTopology, LinearNavDelegate};
pub use fret_core::input::{
    ArenaCandidateId, DragAxis, GestureAdmissionError, GestureDelivery, GestureEvent,
    GestureEvents, GestureId, GestureSpec, PointerSequenceKey,
};
pub use fret_core::semantics::SemanticsActions;
pub use fret_core::{
    ChangeReason, ControlledValue, CoreEditProposal, EditSession, FrameClockSample, FrameStage,
    ItemEligibility, OccupantEpoch, OccupantId, RoutingVerdict, SeatSelectionCursor,
    SelectionDelta, SurfaceWakeDemand, WakeDemand, WakeLease, WakeLeaseId, WakeLeaseSnapshot,
    WakeReason, WakeRegistry,
};
pub use fret_data::WriterAuthority;
pub use fret_data::patch::{
    GuardedRowAction, GuardedVirtualDrop, KeyedVecAdapter, RowPoolTemplate, SlotId, SlotToken,
    VirtualAdapterError, VirtualAdapterSnapshot, VirtualAdapters, VirtualAxis as VirtualWindowAxis,
    VirtualAxisSize, VirtualAxisWindow, VirtualCell, VirtualFieldSource, VirtualItemKey,
    VirtualKeyLease, VirtualKeyOracle, VirtualReadingAnchor, VirtualRegion, VirtualRevision,
    VirtualRowLease, VirtualRowPool, VirtualRowPoolError, VirtualRowSize, VirtualViewportSummary,
    VirtualWindowItem, VirtualWindowSnapshot, VirtualWriteScope,
};
pub use fret_data::schema::{ControlAttachError, ControlAttachErrorKind};
pub use fuzzy::{CommandMatcher, DefaultCommandMatcher, FuzzyMatch, fuzzy_match};
pub use label::split_label_suffix;
pub use mounted_parts::MountedParts;
pub use overlay::{
    AnchorSource, DismissAttempt, DismissReason, OverlayExitCompleted, OverlayExitObserver,
    OverlayExitReason, OverlayOpenState,
};
pub use port::{LocalSlotId, PortDelta, PortMode, ReadPort, ValuePort};
pub use projector::{ControlProjector, Projection};
pub use registry::{
    CONTROL_SPECS, CONTROL_TAGS, ControlId, PartBinding, PartDelta, PartOwner,
    builtin_descriptor_catalog,
};
pub use row_key::RowKey;
pub use runtime::collection::{
    CachedEligibility, Collection, CollectionAnnouncement, CollectionItem, CommandMatch,
    VirtualFocusAnchor,
};
pub use runtime::form::{
    CrossFieldRuleId, CrossFieldViolation, FieldValidationState, FormValidationContext,
    ValidationKey,
};
pub use runtime::slot_transfer::SlotTransferCopy;
pub use runtime::sortable::SortableCopy;
pub use runtime::toasts::{Toast, ToastId, ToastOutcome, ToastPresentation, ToastTimer};
pub use runtime::tree_view::{
    IndentGuideSpan, IndentGuides, StickyParent, TreeDelta, TreeDeltaStats, TreeRow, TreeRowFlags,
    TreeRowInfo, TreeView, TreeViewError, TreeViewSkin,
};
pub use runtime::{
    BaseDelta, BaseRuntime, ControlEvent, ControlInput, ControlInputSnapshot, ControlState,
    ControlledPort, SemanticDispatch,
};
pub use session::{UiSession, UnmountBundleError};
pub use spec::{
    AUTOCOMPLETE_OPTIONS_ADAPTER, COMBOBOX_OPTIONS_ADAPTER, COMMAND_PALETTE_OPTIONS_ADAPTER,
    ControlKind, ControlMetadata, ControlPartSpec, ControlPortSpec, ControlSpec,
    LISTBOX_OPTIONS_ADAPTER, PartCardinality, PartId, PartPlacement, PortKind, PortPhase,
    ProjectionSpec, SELECT_OPTIONS_ADAPTER, VIRTUAL_ROW_RESET,
};
pub use step::{ControlReadView, EditOrigin, EditProposal, EffectOp, StepOutput};
pub use surface::UiSurfaceRuntime;
pub use typeahead::Typeahead;
pub use virtual_axis::{
    BandInsert, NodePool, NodeSlotToken, PoolChange, ReadingAnchor, ScrollAlign, ScrollAnchor,
    ScrollFrame, SegmentTree, SizeModel, StickyHeader, VirtualAxis, VirtualAxisError, VirtualFocus,
    VirtualFocusRequest, VirtualPlan,
};
pub use write::{DraftPhase, EditKey, WriteIssue, WriteOutcome, WriteRejection};

#[doc(hidden)]
mod public_boundary_contracts {
    //! Controller operations enter through [`crate::BaseRuntime`].
    //!
    //! ```compile_fail,E0603
    //! use fret_base::controls::Behavior;
    //! ```
    //!
    //! ```compile_fail,E0603
    //! use fret_base::write::Draft;
    //! ```
    //!
    //! ```compile_fail,E0616
    //! fn mutate(control: &mut fret_base::ControlState) {
    //!     control.root = Default::default();
    //! }
    //! ```
}

pub use runtime::drag_number::{NumberFormatOptions, NumberParseStatus, NumberSyntax};

/// Receives the owner, active target, nominal role, optional route and input value.
pub type WireHandler = fn(
    &mut fret_core::UiTree,
    &mut fret_data::DataStore,
    fret_core::NodeId,
    fret_core::NodeId,
    &str,
    Option<fret_data::runtime::WireEdgeKind>,
    &fret_data::UiValue,
);
