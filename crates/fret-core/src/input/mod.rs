//! Host-agnostic input events, change provenance, `UiAction` queue, and 3D raycast projection.

pub mod arena;
mod capture;
mod clipboard;
mod commands;
mod control;
mod drag;
pub mod edge_scroll;
mod files;
use crate::tree::NodeCapabilities as Caps;
pub use files::{ExternalDragOffer, FileMetadata};
mod gamepad;
mod gestures;
mod hit;
mod hover;
mod keyboard;
mod keymap;
mod keys;
pub mod lease;
mod pen;
mod pointer;
mod submenu;
mod trace;
mod world;

pub use crate::behaviors::RoutingVerdict as InputRoutingVerdict;
pub use arena::{
    ArenaCandidateId, CandidateState, DragAxis, GestureAdmissionError, GestureArena,
    GestureDelivery, GestureEvent, GestureEvents, GestureId, GestureRegistration, GestureSpec,
    OwnerStamp, PointerSequenceKey, SequencePhase, TransferDragHandoff, TransferDragIdentity,
};
pub use capture::{CaptureIntercept, CaptureRule};
pub use clipboard::{ClipboardIntent, ClipboardRequest};
pub use commands::{
    CommandAvailability, CommandContext, CommandDescriptor, CommandProjection,
    CommandProjectionBuffers, CommandRegistry, CommandRoute, ContextDomain, ContextFallback,
    ContextKey, ContextLookup, ContextOrigin, ContextSlotValue, FallbackLayerId, MenuEntryKind,
    MenuNode, MenuPlacement, MenuRegistry, MenuSurfaceId, MenuSurfaceKind, ProjectedMenu,
    ProjectedMenuItem, UndoPolicy,
};
pub use control::ControlKeys;
pub use drag::{
    ActiveTransferDrag, DragHandles, DragPreview, DragPreviewContent, DragSession, DropReceipt,
    ExternalDropHandoff, ExternalDropOutcome, SpringLoad, SpringLoadEvent, TransferDropValidator,
};
pub use edge_scroll::{
    CaptureEdgeScrollOverride, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED, edge_scroll_velocity,
};
pub use gamepad::{AxisSettings, GamepadAxis, GamepadRepeatSettings};
pub use gestures::{
    AxisLockConfig, GestureCollector, LockedAxis, PINCH_SCALE_ANGLE_RATIO_DEG, PINCH_WHEEL_RATIO,
    PinchAngleUnwrapper, PinchAxis, ScrollInputKind, WheelDeltaUnit, WheelInertiaTracker,
    WheelNormalizationConfig, classify_wheel_input, cursor_anchored_zoom, normalize_wheel_delta,
    pinch_magnification_factor, restrict_to_locked_axis, select_locked_axis, select_pinch_axis,
    wheel_pinch_magnification_factor,
};
pub use hit::{AlphaHitMask, AlphaMaskHitFilter, HitFilter};
pub use hover::CursorResolver;
pub use keymap::{
    ChordFeedback, ChordMissPolicy, ChordPolicy, DetailedShortcutConflict, KeyBinding, KeyChord,
    KeyRoutePolicy, Keymap, KeymapBindingToken, KeymapOwnerId, PendingKeyChord, ShortcutCatalog,
    ShortcutConflict, ShortcutConflictKind, ShortcutEntry, ShortcutOwner, ShortcutStroke,
    WhenCompileError, WhenExpr, WhenExprId, WhenOperand,
};
pub use keys::{KeyCode, PhysicalKey, ShortcutPlatform};
pub use lease::{KeyPressLease, PointerLease, PointerRoute, SlopDragLease};
pub use pen::{PenDynamics, PenInput, PenPhase, PenSample};
pub use pointer::{CaptureKind, CaptureRequest, FocusOnPointer, WheelBubbleOutcome};
pub use submenu::{FloatingHoverRest, SafeCorridor};
pub use trace::{
    RoutingEvent, RoutingOutcome, RoutingReason, RoutingTrace, RoutingTraceEntry,
    RoutingTraceSubscription, ScrollCandidate, ScrollDecision, SkippedHit,
};
pub use world::{
    CylinderFacing, OverlayHostScope, PointerVerdict, Ray3, WorldPointerRouter, WorldPointerTarget,
    WorldUiCylinder, WorldUiFace, WorldUiGeometry, WorldUiHit, WorldUiPanel, WorldUiQuad,
    WorldUiSurface, ray_depth_occluded,
};

use std::{iter::successors, path::PathBuf, sync::Arc};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use slotmap::SparseSecondaryMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    NodeId, NodeKind, OccupantId, PathId, TreeId, UiTree, UiValue, Utf16Range,
    behaviors::Interaction,
    tree::{accessors, records},
    value::VectorChannel,
};

mod edits;
#[doc(hidden)]
pub use edits::PublishedInput;
pub use edits::{
    AuthoredActionStamp, AuthoredEvent, AuthoredEventInput, AuthoredInputRoute, CompletionStamps,
    EditReceiptDependency, InputRoleBinding,
};

records! {
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash, Default)]
    /// Interned action identifier scoped to an [`ActionInterner`].
    pub struct ActionId(
        /// Index in the interner that assigned the name.
        pub u32
    );
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
    #[serde(transparent)]
    /// Identifies one player or controller's navigation context in a tree.
    pub struct SeatId(
        /// Host-assigned seat number. Zero denotes [`SeatId::PRIMARY`].
        pub u32
    );
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    /// Pairs a [`SeatId`] with its retirement generation so stateful sessions cannot survive
    /// seat retirement and ID reuse.
    pub struct SeatStamp {
        /// Owning seat identifier.
        pub seat: SeatId,
        /// Seat retirement generation captured from [`UiTree::input_seat_generation`].
        pub generation: u64,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[serde(transparent)]
    /// Identifies an input gesture or an atomic group of actions.
    pub struct TransactionId(
        /// Serial used to correlate actions belonging to the same edit or input sequence.
        pub u64
    );
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    /// The logical surface that produced an action, independent of window presentation.
    pub struct SurfaceOrigin {
        pub(crate) tree: TreeId,
        pub(crate) root: NodeId,
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash)]
    /// Spatial navigation in surface coordinates, with positive y pointing down.
    pub enum NavDirection {
        /// Negative y.
        Up,
        /// Positive y.
        Down,
        /// Negative x.
        Left,
        /// Positive x.
        Right,
        /// Negative x and y.
        UpLeft,
        /// Positive x and negative y.
        UpRight,
        /// Negative x and positive y.
        DownLeft,
        /// Positive x and y.
        DownRight,
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash, Default)]
    /// Causality source tagging UI actions and mutations (supports Undo/telemetry/modality).
    pub enum ChangeSource {
        /// Mouse or mouse-style pointing device.
        Mouse,
        /// Direct finger contact.
        Touch,
        /// Pen or stylus input.
        Pen,
        /// Ray projected onto a world UI panel.
        Ray3D,
        /// Gamepad input.
        Gamepad,
        /// Keyboard input.
        Keyboard,
        /// Application or runtime code initiated the change.
        #[default]
        Programmatic,
        /// An automation agent initiated the change.
        Agent,
    }

    #[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    #[non_exhaustive]
    /// Interaction intent independently of the device that initiated the edit.
    pub enum ChangeReason {
        /// The user pressed Escape or issued an equivalent cancel.
        Escape,
        /// A press landed outside the active control or overlay.
        OutsidePress,
        /// The control's opening trigger was activated again.
        TriggerToggle,
        /// Application or runtime code requested the change directly.
        #[default]
        Programmatic,
        /// A continuous pointer gesture produced the change.
        Drag,
        /// A text editing operation produced the change.
        Typing,
        /// The input method committed composed text.
        ImeCommit,
        /// A key requested a discrete step.
        StepKey,
        /// Wheel input requested a change.
        Wheel,
        /// The editor lost focus.
        Blur,
        /// The interaction lost the capture required to continue.
        CaptureLost,
        /// The change originated outside the current editing interaction.
        External,
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash, Default)]
    /// Edit lifecycle enabling Undo/Redo coalescing across continuous drags (`ADR-0011`).
    pub enum EditPhase {
        /// Opens the transaction and captures the accepted baseline.
        Begin,
        /// Proposes an intermediate value within the existing transaction.
        Live,
        /// Settles the final value, either once or as the end of a transaction.
        #[default]
        Commit,
        /// Abandons the transaction and restores its baseline on the host.
        Cancel,
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize)]
    /// Value or numeric change carried by a path edit.
    pub enum EditMode {
        /// Replaces the target value directly.
        Absolute(UiValue),
        /// Cumulative change from each target's value at `Begin`. `Cancel` restores those values.
        RelativeDelta(f64),
        /// Cumulative multiplier of each target's value at `Begin`.
        ScaleRatio(f64),
    }

    #[derive(Clone, PartialEq, Copy, Eq, Default)]
    /// When a two-way property sends its committed value to the store.
    pub enum CommitPolicy {
        /// Commit on a change.
        #[default]
        Change,
        /// Commit when the editor loses focus.
        Blur,
        /// Commit on explicit Enter submission.
        Enter,
        /// Publishes live updates as one undoable edit until blur, Enter, or cancel.
        Session,
    }
    #[derive(Clone, PartialEq, Copy, Eq)]
    /// Route from an editable node property to a host-owned data path.
    pub struct WriteBinding {
        pub(crate) path: PathId,
        pub(crate) commit: CommitPolicy,
    }
    #[derive(Clone, PartialEq)]
    /// A controller's proposed change to a two-way property.
    pub struct ValueEdit {
        pub(crate) mode: EditMode,
        pub(crate) phase: EditPhase,
        pub(crate) trigger: CommitPolicy,
        pub(crate) source_kind: ChangeSource,
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash, Default)]
    /// Modifier and lock state sampled with the event by the host.
    pub struct Modifiers {
        /// Shift is held.
        pub shift: bool,
        /// Control is held.
        pub ctrl: bool,
        /// Alt or Option is held.
        pub alt: bool,
        /// Meta is held, such as Command on macOS.
        pub meta: bool,
        /// Caps Lock is latched.
        #[serde(default)]
        pub caps_lock: bool,
        /// Num Lock is latched.
        #[serde(default)]
        pub num_lock: bool,
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, Eq, Hash)]
    /// Single key event with its logical meaning and optional hardware position.
    pub struct KeyStroke {
        /// Logical key after the host has applied the keyboard layout.
        pub key: KeyCode,
        /// Modifier state at the time of the event.
        pub modifiers: Modifiers,
        /// Physical position for layout-independent bindings, when available.
        pub physical_key: Option<PhysicalKey>,
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, Eq, Hash)]
    /// Named marker contributed by a command context.
    pub struct ContextTag(
        /// Case-sensitive name used for route lookup.
        SmolStr
    );
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash)]
    /// Token used to match a drag payload to accepting targets.
    pub struct DragKindId(
        /// Host-defined kind number, with reserved values for built-in transfers.
        pub u32
    );
    #[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    /// Operation requested when the host accepts a drop.
    pub enum DragEffect {
        /// Transfer the objects from the source to the destination.
        #[default]
        Move,
        /// Duplicate the objects at the destination.
        Copy,
        /// Reference the original objects from the destination.
        Link,
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, Eq)]
    /// Opaque host object handles and optional text carried by a drag.
    pub struct DragPayload {
        kind: DragKindId,
        handles: DragHandles,
        #[serde(default)]
        effect: DragEffect,
        text: Option<SmolStr>,
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
    /// Target-relative placement requested by a drop.
    pub enum DropZone {
        /// Onto or into the target itself.
        Inside,
        /// Before the target in its ordering.
        Before,
        /// After the target in its ordering.
        After,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Partition of a drop target's bounds into placement zones.
    pub enum DropZones {
        /// Use the entire target as a single inside zone.
        #[default] Inside,
        /// Three equal zones along the x axis.
        Horizontal,
        /// Three equal zones along the y axis.
        Vertical,
        /// Two equal zones, Before and After, along the y axis.
        VerticalSplit,
        /// Outer quarters for Before and After, and the middle half for Inside.
        VerticalInset,
    }
    #[derive(Clone, PartialEq, Eq, Default)]
    /// Admission and placement policy registered on a potential drop target.
    #[non_exhaustive]
    pub struct DropTarget {
        /// Payload kinds the target will consider. An empty list accepts no kinds.
        pub accepts: SmallVec<[DragKindId; 2]>,
        /// Geometry used to select the zone under the pointer.
        pub zones: DropZones,
        /// The host validates the model hierarchy. Core still rejects dropping onto the source itself.
        pub allow_ui_descendant: bool,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    /// Receiving surface, node, and placement of an accepted drop.
    pub struct DropDestination {
        surface: SurfaceOrigin,
        target: NodeId,
        target_identity: u64,
        zone: DropZone,
    }

    #[derive(Clone, PartialEq, Serialize, Deserialize)]
    /// Action emitted by UI interaction for the host engine to consume at a deterministic frame point.
    #[non_exhaustive]
    pub enum UiAction {
        /// Invokes an authored or controller-provided host action.
        Trigger {
            /// Node from which the action was emitted.
            source: NodeId,
            /// Name resolved by the host's action interner.
            action: ActionId,
            /// Optional argument. `None` is distinct from `Some(UiValue::Null)`.
            payload: Option<UiValue>,
            /// Device or application source of the action.
            source_kind: ChangeSource,
            /// Seat on whose behalf the action was routed.
            seat: SeatId,
            /// Presenting surface at emission time.
            surface: SurfaceOrigin,
            /// Serial correlating actions from the same input dispatch.
            tx: TransactionId,
            /// Surface-local opening point for a context menu request.
            point: Option<[f32; 2]>,
            /// Opening route carried by commands and context menu requests.
            #[serde(default)]
            command_context: Option<Arc<CommandContext>>,
        },
        /// Proposes an edit for the host to settle against its own data and undo history.
        SetPath {
            /// Node that proposed the edit.
            source: NodeId,
            /// Destination in the host's path table.
            path: PathId,
            /// Replacement value or change relative to the captured baseline.
            mode: EditMode,
            /// Baseline capture, intermediate update, commit, or rollback.
            phase: EditPhase,
            /// Device or application source of the edit.
            source_kind: ChangeSource,
            /// Cause of the edit phase, required in serialized actions.
            reason: ChangeReason,
            /// Seat that owns the edit interaction.
            seat: SeatId,
            /// Presenting surface at emission time.
            surface: SurfaceOrigin,
            /// Serial shared by the phases of this edit.
            tx: TransactionId,
            /// A scalar edit of one component in the canonical vector path.
            channel: Option<VectorChannel>,
        },
        /// Delivers an accepted application drag to its receiving surface.
        DragDrop {
            /// Local source when present. Foreign transfers carry their identity in the payload.
            source: Option<NodeId>,
            /// Node that accepted the payload.
            target: NodeId,
            /// Dropped objects and requested effect.
            payload: DragPayload,
            /// Placement requested relative to the target.
            zone: DropZone,
            /// Input modality of the transfer.
            source_kind: ChangeSource,
            /// Receiving surface.
            surface: SurfaceOrigin,
        },
        /// One terminal action on the source surface after an accepted drop.
        DragEnd {
            /// Node that started the drag.
            source: NodeId,
            /// Objects and final effect delivered to the destination.
            payload: DragPayload,
            /// Credential for the target that accepted the drop.
            destination: DropDestination,
            /// Input modality of the transfer.
            source_kind: ChangeSource,
            /// Source surface.
            surface: SurfaceOrigin,
        },
        /// One terminal action on the source surface when no drop was accepted.
        DragCancel {
            /// Node that started the drag.
            source: NodeId,
            /// Objects originally offered for transfer.
            payload: DragPayload,
            /// Input modality of the transfer.
            source_kind: ChangeSource,
            /// Source surface.
            surface: SurfaceOrigin,
        },
        /// Delivers file paths from a platform file drag to an accepting target.
        ExternalFileDrop {
            /// Node that accepted the paths.
            target: NodeId,
            /// Paths supplied by the platform. The host handles any file I/O.
            #[serde(with = "files::paths")]
            paths: Vec<PathBuf>,
            /// Receiving surface.
            surface: SurfaceOrigin,
        },
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash)]
    /// Pointer identity within one input device. Pair it with [`InputDeviceId`] across devices.
    pub enum PointerId {
        /// The device's mouse pointer.
        Mouse,
        /// A platform contact ID for one finger.
        Touch(u64),
        /// A platform pointer ID for a pen.
        Pen(u64),
        /// A host ID for a projected world-space pointer.
        Ray(u32),
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Delivery provenance used to distinguish physical sequences from synthesized input.
    pub enum InputOrigin {
        /// A platform sample from a physical device.
        #[default]
        Real,
        /// A mouse-like event synthesized by the platform from touch.
        TouchEmulated,
        /// An event synthesized by the application.
        Programmatic,
    }
    #[derive(Clone, PartialEq)]
    /// Event paired with the adapter's delivery provenance.
    pub struct InputSample {
        event: InputEvent,
        origin: InputOrigin,
    }
    #[derive(Clone, PartialEq, Copy, Eq, Hash)]
    /// Button identity after the host has applied the device's button mapping.
    pub enum PointerButton {
        /// Main activation button or equivalent contact.
        Primary,
        /// Secondary button, generally used for context menus.
        Secondary,
        /// Center button or wheel click.
        Middle,
        /// First side button, conventionally assigned to Back.
        Back,
        /// Second side button, conventionally assigned to Forward.
        Forward,
        /// Additional device-specific button number.
        Other(u16),
    }
    #[derive(Clone, PartialEq, Copy, Eq, Default)]
    /// Cursor requested from the presenter after hover or capture resolution.
    pub enum CursorIcon {
        /// Platform's normal cursor.
        #[default]
        Default,
        /// Hide the cursor.
        None,
        /// Activatable target, commonly displayed as a pointing hand.
        Pointer,
        /// Text selection caret.
        Text,
        /// Precise two-axis pointing.
        Crosshair,
        /// An object can be grabbed.
        Grab,
        /// An object is being held.
        Grabbing,
        /// Resize along the horizontal axis.
        EwResize,
        /// Resize along the vertical axis.
        NsResize,
        /// Resize along the northeast–southwest diagonal.
        NeswResize,
        /// Resize along the northwest–southeast diagonal.
        NwseResize,
        /// Adjust the width of a column.
        ColResize,
        /// Adjust the height of a row.
        RowResize,
        /// Reposition an object.
        Move,
        /// Resize from the upper-left corner.
        NwResize,
        /// Resize from the upper-right corner.
        NeResize,
        /// Resize from the lower-left corner.
        SwResize,
        /// Resize from the lower-right corner.
        SeResize,
        /// Resize from the top edge.
        NResize,
        /// Resize from the bottom edge.
        SResize,
        /// Resize from the right edge.
        EResize,
        /// Resize from the left edge.
        WResize,
        /// Operation is unavailable.
        NotAllowed,
        /// User input is waiting on work to finish.
        Wait,
        /// Work continues while the user can still interact.
        Progress,
        /// Contextual help is available.
        Help,
        /// Select a cell or cell range.
        Cell,
        /// Create a reference to the dragged item.
        Alias,
        /// Copy the dragged item.
        Copy,
        /// The current location cannot accept the drop.
        NoDrop,
        /// A context menu is available.
        ContextMenu,
        /// Pan or scroll in any direction.
        AllScroll,
        /// Increase magnification.
        ZoomIn,
        /// Decrease magnification.
        ZoomOut,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Owner reported by a host that arbitrates cursor locking between UI and scene input.
    pub enum LockOwner {
        /// The pointer is unlocked.
        #[default]
        None,
        /// A scene controller owns relative look input.
        EngineFpsLook,
        /// A scene controller owns orbit input.
        EngineCameraOrbit,
        /// A widget capture owns the lock.
        FretWidget,
    }
    #[derive(Clone, PartialEq, Copy, Default)]
    /// Routing result and platform follow-up requests from one input dispatch.
    #[non_exhaustive]
    pub struct InputResponse {
        /// The routing outcome for this event, including cleanup that did not execute a UI action.
        pub verdict: InputRoutingVerdict,
        /// The seat resolved by the input router, including the physical pointer's owner.
        pub seat: SeatId,
        /// The physical device of a pointer event. Unstamped pointers use the default device.
        pub pointer_device: InputDeviceId,
        /// The event was handled or blocked. The host should withhold it from underlying input.
        pub consumed: bool,
        /// A focused editor received the key and can accept its native text as a follow-up event.
        pub accepts_text: bool,
        /// An IME session claimed the key or text delivery.
        pub ime_owned: bool,
        /// An interactive owner handled Cancel or Escape. Route policy, focus traps,
        /// device feedback and cues alone do not claim a Back gesture.
        pub cancel_claimed: bool,
        /// Routing filtered out the sample, for example after touch emulation.
        pub suppressed: bool,
        /// Node selected by routing, when one was identified.
        pub target: Option<NodeId>,
        /// Interactive viewport and point mapped into its content coordinates, when hit.
        pub viewport_hit: Option<(NodeId, [f32; 2])>,
        /// Requests lock (`Some(true)`) or release (`Some(false)`) from the platform.
        pub pointer_lock: Option<bool>,
        /// An opted-in editor requested paste from the host's primary selection.
        pub primary_paste: Option<NodeId>,
        /// A text editor requested standard clipboard I/O from the presenter.
        pub clipboard: Option<ClipboardRequest>,
        pub(crate) controller_delta: Option<[f32; 2]>,
        pub(crate) released_capture: Option<ReleasedPointerCapture>,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) struct ReleasedPointerCapture {
        spec: PointerCapture,
        token: Option<TransactionId>,
        gesture: Option<GestureId>,
    }
    #[derive(Clone, PartialEq, Copy, Eq)]
    /// Routes subsequent events from a pointer sequence to a specific node.
    pub struct PointerCapture {
        pub(crate) id: PointerId,
        pub(crate) button: PointerButton,
        pub(crate) target: NodeId,
        pub(crate) pointer_lock: bool,
        pub(crate) cancel_on_escape: bool,
    }
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    /// Cursor visibility requested for a widget-owned pointer lock.
    pub enum PointerLockCursor {
        /// Hide the cursor while locked.
        #[default]
        Hidden,
        /// Keep the cursor visible while locked.
        Visible,
    }
    #[derive(Clone, Copy, PartialEq)]
    /// Maximum tap excursion in surface-local logical pixels.
    #[non_exhaustive]
    pub struct GestureSlop {
        /// Tolerance for mouse-like devices, four pixels by default.
        pub mouse: f32,
        /// Tolerance for touch input, eight pixels by default.
        pub touch: f32,
    }
    #[derive(Clone, PartialEq, Copy, Eq)]
    #[non_exhaustive]
    /// Interaction or motion event that can dispatch a sensory cue.
    pub enum CueTrigger {
        /// Pointer entered the cue target.
        Hover,
        /// Focus moved to the cue target.
        Focus,
        /// A click activated the target.
        Click,
        /// Activation reached a disabled target.
        Disabled,
        /// The control's value changed.
        ValueChange,
        /// A control or overlay opened.
        Open,
        /// A control or overlay closed.
        Close,
        /// A drag began.
        DragStart,
        /// A drop was accepted.
        Drop,
        /// An interaction reached its boundary.
        Boundary,
        /// Navigation moved the active item.
        Navigate,
        /// The interaction was confirmed.
        Confirm,
        /// The interaction was cancelled.
        Cancel,
        /// The control reported an invalid operation or value.
        Invalid,
        /// An admitted animation started.
        AnimationStart,
        /// An animation was cancelled.
        AnimationCancel,
        /// Playback crossed a configured timeline marker.
        AnimationMarker,
    }
    #[derive(Clone, PartialEq, Eq, Hash)]
    /// Name used by the host to resolve a feedback cue.
    pub struct CueId(
        /// Cue name shared by the authoring asset and presenter.
        pub SmolStr
    );
    #[derive(Clone, PartialEq, Copy, Eq, Default)]
    /// Device-independent haptic request. The host chooses its platform equivalent.
    pub enum HapticKind {
        /// No tactile effect requested.
        #[default]
        None,
        /// Light impact.
        Light,
        /// Medium impact.
        Medium,
        /// Heavy impact.
        Heavy,
        /// Selection moved.
        Selection,
        /// Operation succeeded.
        Success,
        /// Operation requires attention.
        Warning,
        /// Operation failed.
        Error,
    }
    #[derive(Clone, PartialEq)]
    /// Feedback registered for a node and trigger.
    pub struct CueSpec {
        cue: CueId,
        haptic: HapticKind,
        param: Option<f32>,
    }

    #[derive(Clone, PartialEq)]
    /// Feedback notification to drain separately from domain actions.
    pub struct UiCue {
        source: NodeId,
        trigger: CueTrigger,
        cue: CueId,
        haptic: HapticKind,
        source_kind: ChangeSource,
        seat: SeatId,
        screen_pos: [f32; 2],
        param: Option<f32>,
        subframe_offset_s: f32,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    /// Native phase of a continuous scroll or trackpad gesture sequence.
    pub enum ScrollPhase {
        /// A sequence has started.
        Started,
        /// A sample continues the active sequence.
        Moved,
        /// The sequence ended normally.
        Ended,
        /// The platform or router cancelled the sequence.
        Cancelled,
    }

    #[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[serde(transparent)]
    /// Host-issued identity of an input device across dispatches.
    pub struct InputDeviceId(
        /// Adapter serial. Zero is the default device for unstamped input.
        pub u64
    );
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[serde(transparent)]
    /// Serial of one physical sequence on the input device. Ordinary dispatch reserves the
    /// upper half of the serial space for presses without an adapter-issued identity.
    pub struct PhysicalSequenceId(
        /// Value to retain for the lifetime of the physical sequence.
        pub u64
    );
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    /// Key used to maintain scroll ownership across samples of a physical sequence.
    pub struct ScrollSourceId {
        pub(crate) device: InputDeviceId,
        pub(crate) pointer: PointerId,
        pub(crate) sequence: PhysicalSequenceId,
    }
    #[derive(Clone, Copy, PartialEq)]
    /// A scroll sample in surface-local logical pixels with a caller-supplied timestamp.
    pub struct ScrollSample {
        pub(crate) source: ScrollSourceId,
        pub(crate) phase: ScrollPhase,
        pub(crate) delta: [f32; 2],
        pub(crate) point: [f32; 2],
        pub(crate) time_ns: u64,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    /// Current ownership phase of a retained scroll session.
    pub enum ScrollSessionState {
        /// Physical contact directly drives the scroll.
        Direct,
        /// Contact ended and routing is waiting for a native momentum phase.
        AwaitMomentum,
        /// The platform supplies momentum samples.
        NativeMomentum,
        /// Core advances a synthetic fling on frame ticks.
        Fling,
        /// Ownership retired and trailing samples are suppressed.
        RetiredTail,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    /// Exclusive write ownership of one scroll axis within the owning tree.
    pub struct ScrollWriteLease {
        node: NodeId,
        axis: u8,
        owner: OwnerStamp,
    }

    #[derive(Clone, Default)]
    /// Interns action names into stable identifiers.
    pub struct ActionInterner { ids: FxHashMap<SmolStr, ActionId>, names: Vec<SmolStr> }
}

impl ContextTag {
    /// Wraps the case-sensitive name without copying it.
    pub const fn new(name: SmolStr) -> Self {
        Self(name)
    }

    /// Borrows the name used for lookup.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Returns the owned name.
    pub fn into_inner(self) -> SmolStr {
        self.0
    }
}

impl CueSpec {
    /// Selects a cue without a haptic effect or numeric parameter.
    pub const fn new(cue: CueId) -> Self {
        Self {
            cue,
            haptic: HapticKind::None,
            param: None,
        }
    }

    /// Selects the tactile feedback to accompany the cue.
    #[must_use]
    pub const fn with_haptic(mut self, haptic: HapticKind) -> Self {
        self.haptic = haptic;
        self
    }

    /// Supplies a numeric parameter to the cue presenter.
    #[must_use]
    pub const fn with_param(mut self, param: Option<f32>) -> Self {
        self.param = param;
        self
    }

    /// Identifier resolved by the host's cue system.
    pub const fn cue(&self) -> &CueId {
        &self.cue
    }

    /// Optional tactile effect expressed as a platform-independent kind.
    pub const fn haptic(&self) -> HapticKind {
        self.haptic
    }

    /// Cue-specific numeric parameter interpreted by the host.
    pub const fn param(&self) -> Option<f32> {
        self.param
    }
}

impl DropDestination {
    /// Records an accepted drop and the receiving tree's occupancy credential.
    pub const fn new(
        surface: SurfaceOrigin,
        target: NodeId,
        target_identity: u64,
        zone: DropZone,
    ) -> Self {
        Self {
            surface,
            target,
            target_identity,
            zone,
        }
    }

    /// Surface that accepted the drop.
    pub const fn surface(&self) -> SurfaceOrigin {
        self.surface
    }

    /// Node in the receiving surface's tree.
    pub const fn target(&self) -> NodeId {
        self.target
    }

    /// Opaque drop credential issued by the receiving tree for the current target occupancy.
    pub const fn target_identity(&self) -> u64 {
        self.target_identity
    }

    /// Placement relative to the target.
    pub const fn zone(&self) -> DropZone {
        self.zone
    }
}

impl InputSample {
    /// Allows an input filter to edit the event while preserving its provenance.
    pub fn event_mut(&mut self) -> &mut InputEvent {
        &mut self.event
    }

    /// Pairs an event with its delivery provenance.
    pub const fn new(event: InputEvent, origin: InputOrigin) -> Self {
        Self { event, origin }
    }

    /// Moves the event out together with its provenance.
    pub fn into_parts(self) -> (InputEvent, InputOrigin) {
        let Self { event, origin } = self;
        (event, origin)
    }

    /// Surface-local event to dispatch.
    pub const fn event(&self) -> &InputEvent {
        &self.event
    }

    /// Whether the event represents physical or synthesized input.
    pub const fn origin(&self) -> InputOrigin {
        self.origin
    }
}

impl PointerCapture {
    /// Captures a press without locking the pointer or requesting escape cancellation.
    pub const fn new(id: PointerId, button: PointerButton, target: NodeId) -> Self {
        Self {
            id,
            button,
            target,
            pointer_lock: false,
            cancel_on_escape: false,
        }
    }

    /// Selects the pointer whose press is captured.
    #[must_use]
    pub const fn with_id(mut self, id: PointerId) -> Self {
        self.id = id;
        self
    }

    /// Redirects the captured events to this node.
    #[must_use]
    pub const fn with_target(mut self, target: NodeId) -> Self {
        self.target = target;
        self
    }

    /// Requests platform pointer lock for the duration of the capture.
    #[must_use]
    pub const fn with_pointer_lock(mut self, pointer_lock: bool) -> Self {
        self.pointer_lock = pointer_lock;
        self
    }

    /// Controls cancellation by Escape or a secondary press.
    #[must_use]
    pub const fn with_cancel_on_escape(mut self, cancel_on_escape: bool) -> Self {
        self.cancel_on_escape = cancel_on_escape;
        self
    }

    /// Pointer whose events are captured.
    pub const fn id(&self) -> PointerId {
        self.id
    }

    /// Pressed button whose release ends capture.
    pub const fn button(&self) -> PointerButton {
        self.button
    }

    /// Node that receives captured input.
    pub const fn target(&self) -> NodeId {
        self.target
    }

    /// Requests platform pointer lock while the capture is active.
    pub const fn pointer_lock(&self) -> bool {
        self.pointer_lock
    }

    /// Escape and a secondary press cancel an edit or gesture with this flag.
    pub const fn cancel_on_escape(&self) -> bool {
        self.cancel_on_escape
    }
}

impl ScrollSample {
    /// Records one timestamped displacement in surface-local logical pixels.
    pub const fn new(
        source: ScrollSourceId,
        phase: ScrollPhase,
        delta: [f32; 2],
        point: [f32; 2],
        time_ns: u64,
    ) -> Self {
        Self {
            source,
            phase,
            delta,
            point,
            time_ns,
        }
    }

    /// Associates this sample with a physical scroll sequence.
    #[must_use]
    pub const fn with_source(mut self, source: ScrollSourceId) -> Self {
        self.source = source;
        self
    }

    /// Changes the scroll lifecycle phase.
    #[must_use]
    pub const fn with_phase(mut self, phase: ScrollPhase) -> Self {
        self.phase = phase;
        self
    }

    /// Replaces the displacement in logical pixels.
    #[must_use]
    pub const fn with_delta(mut self, delta: [f32; 2]) -> Self {
        self.delta = delta;
        self
    }

    /// Replaces the surface-local position in logical pixels.
    #[must_use]
    pub const fn with_point(mut self, point: [f32; 2]) -> Self {
        self.point = point;
        self
    }

    /// Replaces the monotonic timestamp in nanoseconds.
    #[must_use]
    pub const fn with_time_ns(mut self, time_ns: u64) -> Self {
        self.time_ns = time_ns;
        self
    }

    /// Physical sequence whose current scroll target is reused.
    pub const fn source(&self) -> ScrollSourceId {
        self.source
    }

    /// Lifecycle transition for the sequence.
    pub const fn phase(&self) -> ScrollPhase {
        self.phase
    }

    /// Requested displacement on the x and y axes, in logical pixels.
    pub const fn delta(&self) -> [f32; 2] {
        self.delta
    }

    /// Surface-local point used for initial hit testing.
    pub const fn point(&self) -> [f32; 2] {
        self.point
    }

    /// Monotonic adapter time in nanoseconds.
    pub const fn time_ns(&self) -> u64 {
        self.time_ns
    }
}

impl ScrollSourceId {
    /// Identifies a scroll sequence on a particular device and pointer.
    pub const fn new(
        device: InputDeviceId,
        pointer: PointerId,
        sequence: PhysicalSequenceId,
    ) -> Self {
        Self {
            device,
            pointer,
            sequence,
        }
    }

    /// Selects a new sequence on the same device and pointer.
    #[must_use]
    pub const fn with_sequence(mut self, sequence: PhysicalSequenceId) -> Self {
        self.sequence = sequence;
        self
    }

    /// Physical device issuing the samples.
    pub const fn device(&self) -> InputDeviceId {
        self.device
    }

    /// Pointer on the issuing device.
    pub const fn pointer(&self) -> PointerId {
        self.pointer
    }

    /// Stable serial for the scroll sequence and its momentum tail.
    pub const fn sequence(&self) -> PhysicalSequenceId {
        self.sequence
    }
}

impl SurfaceOrigin {
    /// Identifies a presenting root in its owning tree.
    pub const fn new(tree: TreeId, root: NodeId) -> Self {
        Self { tree, root }
    }

    /// Tree that owns the root and interprets its node IDs.
    pub const fn tree(&self) -> TreeId {
        self.tree
    }

    /// Root at which the action was routed or presented.
    pub const fn root(&self) -> NodeId {
        self.root
    }
}

impl ValueEdit {
    /// Proposes a change at the given phase and commit trigger.
    pub const fn new(
        mode: EditMode,
        phase: EditPhase,
        trigger: CommitPolicy,
        source_kind: ChangeSource,
    ) -> Self {
        Self {
            mode,
            phase,
            trigger,
            source_kind,
        }
    }

    /// Proposed replacement, delta, or ratio.
    pub const fn mode(&self) -> &EditMode {
        &self.mode
    }

    /// Position within the edit transaction.
    pub const fn phase(&self) -> EditPhase {
        self.phase
    }

    /// Trigger to match against the binding's commit policy. Cancel always bypasses this match.
    pub const fn trigger(&self) -> CommitPolicy {
        self.trigger
    }

    /// Input or application source to attach to the resulting action.
    pub const fn source_kind(&self) -> ChangeSource {
        self.source_kind
    }
}

impl WriteBinding {
    /// Binds a host path to its publication trigger.
    pub const fn new(path: PathId, commit: CommitPolicy) -> Self {
        Self { path, commit }
    }

    /// Destination in the host's path table.
    pub const fn path(&self) -> PathId {
        self.path
    }

    /// Trigger the property accepts for publishing edits.
    pub const fn commit(&self) -> CommitPolicy {
        self.commit
    }
}

impl ScrollWriteLease {
    /// Records exclusive ownership after the axis has been acquired.
    pub(crate) fn new(node: NodeId, axis: u8, owner: OwnerStamp) -> Self {
        Self { node, axis, owner }
    }

    /// Node whose scroll offset the lease may write.
    pub fn node(&self) -> NodeId {
        self.node
    }

    /// Horizontal is 0 and vertical is 1.
    pub fn axis(&self) -> u8 {
        self.axis
    }

    /// Gesture owner and occupancy that authorize writes.
    pub fn owner(&self) -> OwnerStamp {
        self.owner
    }
}

impl GestureSlop {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

impl PhysicalSequenceId {
    pub(super) const SYNTHETIC_START: u64 = 1 << 63;
    pub(super) fn is_synthetic(self) -> bool {
        self.0 >= Self::SYNTHETIC_START
    }
}

impl UiAction {
    /// Physical identity for a live drag delivery or completion.
    pub const fn transfer_identity(&self) -> Option<TransferDragIdentity> {
        match self {
            Self::DragDrop { payload, .. }
            | Self::DragEnd { payload, .. }
            | Self::DragCancel { payload, .. } => payload.transfer_identity(),
            _ => None,
        }
    }

    /// Returns the presenting surface recorded when the action was queued.
    pub const fn surface(&self) -> SurfaceOrigin {
        match self {
            Self::Trigger { surface, .. }
            | Self::SetPath { surface, .. }
            | Self::DragDrop { surface, .. }
            | Self::DragEnd { surface, .. }
            | Self::DragCancel { surface, .. }
            | Self::ExternalFileDrop { surface, .. } => *surface,
        }
    }
}

impl Default for GestureSlop {
    fn default() -> Self {
        Self {
            mouse: 4.0,
            touch: 8.0,
        }
    }
}

impl UiCue {
    /// Moves the cue identifier out of a drained notification.
    pub fn into_cue(self) -> CueId {
        self.cue
    }

    /// Node that emitted the cue.
    pub const fn source(&self) -> NodeId {
        self.source
    }

    /// Event that selected the cue.
    pub const fn trigger(&self) -> CueTrigger {
        self.trigger
    }

    /// Name to resolve through the host's feedback assets.
    pub const fn cue(&self) -> &CueId {
        &self.cue
    }

    /// Tactile effect requested on the originating seat.
    pub const fn haptic(&self) -> HapticKind {
        self.haptic
    }

    /// Input or application source that produced the feedback.
    pub const fn source_kind(&self) -> ChangeSource {
        self.source_kind
    }

    /// Seat to which the host should direct feedback.
    pub const fn seat(&self) -> SeatId {
        self.seat
    }

    /// Logical point supplied by the emitter on the presenting surface.
    pub const fn screen_pos(&self) -> [f32; 2] {
        self.screen_pos
    }

    /// Cue-specific parameter forwarded to the host.
    pub const fn param(&self) -> Option<f32> {
        self.param
    }

    /// Real seconds from the start of the host frame. Immediate cues use zero.
    pub const fn subframe_offset_s(&self) -> f32 {
        self.subframe_offset_s
    }

    /// Creates a notification from the registered feedback and clamps invalid offsets to zero.
    pub fn from_spec(
        source: NodeId,
        trigger: CueTrigger,
        source_kind: ChangeSource,
        seat: SeatId,
        screen_pos: [f32; 2],
        spec: &CueSpec,
        subframe_offset_s: f32,
    ) -> Self {
        let subframe_offset_s = if subframe_offset_s.is_finite() {
            subframe_offset_s.max(0.0)
        } else {
            0.0
        };
        Self {
            source,
            trigger,
            cue: spec.cue.clone(),
            haptic: spec.haptic,
            source_kind,
            seat,
            screen_pos,
            param: spec.param,
            subframe_offset_s,
        }
    }
}

impl ActionInterner {
    /// Returns the existing ID for a name, or assigns a new ID in insertion order.
    pub fn intern(&mut self, name: &str) -> ActionId {
        self.ids.get(name).copied().unwrap_or_else(|| {
            let id = ActionId(self.names.len() as u32);
            let name = SmolStr::new(name);
            self.ids.insert(name.clone(), id);
            self.names.push(name);
            id
        })
    }
    accessors! {
        /// Returns the ID of a name already admitted to this interner.
        pub fn lookup(&self, name: &str) -> Option<ActionId> = self.ids.get(name).copied();
        /// Looks up an ID in this interner, returning `None` for an unassigned index.
        pub fn resolve(&self, id: ActionId) -> Option<&str> = self.names.get(id.0 as usize).map(SmolStr::as_str);
        /// Records the current interner length for a prospective batch of additions.
        pub fn checkpoint(&self) -> usize = self.names.len();
        /// Discards names added after the checkpoint. Discarded IDs may be reused.
        pub fn rollback(&mut self, checkpoint: usize) -> () = {
            for name in self.names.drain(checkpoint.min(self.names.len())..) { self.ids.remove(&name); }
        };
    }
}

impl PointerId {
    accessors! {
        /// Returns the input modality represented by this pointer.
        pub fn device(self) -> ActiveInputDevice = match self {
            Self::Mouse => ActiveInputDevice::Mouse,
            Self::Touch(_) => ActiveInputDevice::Touch,
            Self::Pen(_) => ActiveInputDevice::Stylus,
            Self::Ray(_) => ActiveInputDevice::Ray3D,
        };
        /// Returns the device provenance to attach to actions from this pointer.
        pub fn source(self) -> ChangeSource = self.device().source();
    }
}

impl UiTree {
    /// Captures a revision-bound clipboard request from a platform clipboard event or menu.
    pub fn request_clipboard(
        &mut self,
        root: NodeId,
        intent: ClipboardIntent,
    ) -> Option<ClipboardRequest> {
        self.request_clipboard_for_seat(root, SeatId::PRIMARY, intent)
    }

    /// Captures a revision-bound clipboard request for the focused editor owned by `seat`.
    pub fn request_clipboard_for_seat(
        &mut self,
        root: NodeId,
        seat: SeatId,
        intent: ClipboardIntent,
    ) -> Option<ClipboardRequest> {
        let target = self.focused_for_seat(seat)?;
        let key = match intent {
            ClipboardIntent::Copy => "c",
            ClipboardIntent::Cut => "x",
            ClipboardIntent::Paste => "v",
        };
        let stroke = KeyStroke::logical(
            KeyCode::Character(key.into()),
            self.shortcut_platform().primary_modifiers(),
        );
        self.with_input_origin(root, seat, |tree| {
            tree.clipboard_key(root, target, &stroke, false)?.clipboard
        })
    }
}

impl EditMode {
    /// Resolves the value to apply on `Live` or `Commit` using the caller's baseline.
    /// Integer deltas round to the nearest integer and saturate for `I64` and `U64`.
    pub fn apply_to(&self, baseline: &UiValue) -> Option<UiValue> {
        let delta = match self {
            Self::Absolute(value) => return Some(value.clone()),
            Self::RelativeDelta(delta) => *delta,
            Self::ScaleRatio(ratio) => {
                if !ratio.is_finite() {
                    return None;
                }
                return match baseline {
                    UiValue::I64(_) | UiValue::U64(_) if *ratio == 1.0 => Some(baseline.clone()),
                    UiValue::I64(base) => {
                        let value = *base as f64 * ratio;
                        value
                            .is_finite()
                            .then_some(UiValue::I64(value.round() as i64))
                    }
                    UiValue::U64(base) => {
                        let value = *base as f64 * ratio;
                        value
                            .is_finite()
                            .then_some(UiValue::U64(value.round() as u64))
                    }
                    UiValue::F64(base) => {
                        let value = base * ratio;
                        value.is_finite().then_some(UiValue::F64(value))
                    }
                    _ => None,
                };
            }
        };
        if !delta.is_finite() {
            return None;
        }
        match baseline {
            UiValue::I64(base) => {
                let value = i128::from(*base).saturating_add(delta.round() as i128);
                Some(UiValue::I64(
                    value.clamp(i64::MIN.into(), i64::MAX.into()) as i64
                ))
            }
            UiValue::U64(base) => {
                let value = i128::from(*base).saturating_add(delta.round() as i128);
                Some(UiValue::U64(value.clamp(0, u64::MAX.into()) as u64))
            }
            UiValue::F64(base) => {
                let value = base + delta;
                value.is_finite().then_some(UiValue::F64(value))
            }
            _ => None,
        }
    }

    /// Applies a channel edit onto the latest whole value. A cancel should merge the
    /// channel from the captured `Begin` value onto the latest value using `VectorChannel::merge`.
    pub fn apply_channel(
        &self,
        channel: VectorChannel,
        baseline: &UiValue,
        latest: &UiValue,
    ) -> Option<UiValue> {
        let component = self.apply_to(&channel.project(baseline)?)?;
        channel.merge(latest, &component)
    }
}

impl InputDeviceId {
    /// Device identity used by dispatch adapters that omit a physical device ID.
    pub const DEFAULT: Self = Self(0);
}

impl DragKindId {
    /// Reserved payload kind for docking transfers.
    pub const DOCK: Self = Self(u32::MAX);
    /// A drop target can accept paths supplied by the platform's file drag service.
    pub const EXTERNAL_FILES: Self = Self(u32::MAX - 1);
}

impl DragPayload {
    /// Moves the handles out without copying any shared storage.
    pub fn into_handles(self) -> DragHandles {
        self.handles
    }

    /// Appends a host object to the offered handles.
    #[must_use]
    pub fn with_handle(mut self, handle: u64) -> Self {
        self.handles.push(handle);
        self
    }

    /// Moves the optional text out of the transfer.
    pub fn into_text(self) -> Option<SmolStr> {
        self.text
    }

    /// Takes ownership of an existing handle list for a move operation.
    pub const fn from_handles(kind: DragKindId, handles: DragHandles) -> Self {
        Self {
            kind,
            handles,
            effect: DragEffect::Move,
            text: None,
        }
    }

    /// Changes the requested drop operation.
    #[must_use]
    pub const fn with_effect(mut self, effect: DragEffect) -> Self {
        self.effect = effect;
        self
    }

    /// Supplies an optional text representation of the payload.
    #[must_use]
    pub fn with_text(mut self, text: Option<SmolStr>) -> Self {
        self.text = text;
        self
    }

    /// Type of objects offered to drop targets.
    pub const fn kind(&self) -> DragKindId {
        self.kind
    }

    /// Object identities interpreted by the host.
    pub const fn handles(&self) -> &DragHandles {
        &self.handles
    }

    /// Requested operation, defaulting to move on the wire.
    pub const fn effect(&self) -> DragEffect {
        self.effect
    }

    /// Optional text representation for a consumer that accepts it.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    /// Identifies the in-process transfer that delivered this payload. The stamp is transient
    /// and independent of payload equality and serialization.
    pub const fn transfer_identity(&self) -> Option<TransferDragIdentity> {
        self.handles.transfer_identity()
    }

    /// Creates a move payload containing one host object handle.
    pub fn new(kind: DragKindId, handle: u64) -> Self {
        Self::with_handles(kind, [handle])
    }

    /// Creates a move payload, retaining the handles in iteration order.
    #[must_use]
    pub fn with_handles(kind: DragKindId, handles: impl IntoIterator<Item = u64>) -> Self {
        Self::from_handles(kind, handles.into_iter().collect())
    }

    /// Returns the first offered handle, when the payload contains one.
    pub fn first_handle(&self) -> Option<u64> {
        self.handles.first().copied()
    }
}

impl DropTarget {
    /// Accepts the supplied kinds over the entire target.
    pub const fn from_kinds(accepts: SmallVec<[DragKindId; 2]>) -> Self {
        Self {
            accepts,
            zones: DropZones::Inside,
            allow_ui_descendant: false,
        }
    }

    /// Selects how pointer positions map to drop zones.
    #[must_use]
    pub const fn with_zones(mut self, zones: DropZones) -> Self {
        self.zones = zones;
        self
    }

    /// Allows a descendant of the source when the host validates the hierarchy.
    #[must_use]
    pub const fn with_allow_ui_descendant(mut self, allow_ui_descendant: bool) -> Self {
        self.allow_ui_descendant = allow_ui_descendant;
        self
    }

    /// Accepts one payload kind anywhere inside the target bounds.
    pub fn new(kind: DragKindId) -> Self {
        Self::from_kinds(smallvec::smallvec![kind])
    }
}

impl SeatId {
    /// The seat for the system pointer, keyboard, IME, and accessibility focus.
    pub const PRIMARY: Self = Self(0);
}

macro_rules! devices {
    ($($(#[$attr:meta])* $variant:ident: $name:literal => $source:ident,)*) => {
        /// Most recently used input modality for a seat's focus and device projections.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub enum ActiveInputDevice { $($(#[$attr])* $variant,)* }

        impl ActiveInputDevice {
            /// Returns the canonical token used in device projections.
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $name,)* }
            }
            /// Returns the action provenance corresponding to this modality.
            pub fn source(self) -> ChangeSource {
                match self { $(Self::$variant => ChangeSource::$source,)* }
            }
            pub(crate) fn focus_visible(self) -> bool {
                matches!(self, Self::Keyboard | Self::Gamepad)
            }
        }
    };
}

devices! {
    /// Mouse or equivalent desktop pointer.
    #[default]
    Mouse: "mouse" => Mouse,
    /// Direct touch input.
    Touch: "touch" => Touch,
    /// Pen input, with or without analog dynamics.
    Stylus: "stylus" => Pen,
    /// Keyboard navigation or editing.
    Keyboard: "keyboard" => Keyboard,
    /// Gamepad buttons or analog navigation.
    Gamepad: "gamepad" => Gamepad,
    /// Ray projected into a three-dimensional UI surface.
    Ray3D: "ray3d" => Ray3D,
}

impl ActiveInputDevice {
    /// Alias for the stylus modality used by existing Rust integrations.
    #[expect(
        non_upper_case_globals,
        reason = "The public alias retains its existing name"
    )]
    pub const Pen: Self = Self::Stylus;
}

/// Direct finger panning admitted by this node along the hit route.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    /// Allows ancestor scrolling on both axes subject to normal arbitration.
    #[default]
    Auto,
    /// Disallows direct touch panning along the route.
    None,
    /// Admits horizontal panning only.
    PanX,
    /// Admits vertical panning only.
    PanY,
    /// Admits both pan axes, with the same routing behavior as `Auto`.
    Manipulation,
}

impl TouchAction {
    /// Accepted `touch-action` property spellings, in declaration order.
    pub const AUTHORED_NAMES: &'static [&'static str] =
        &["auto", "none", "pan-x", "pan-y", "manipulation"];

    fn pan_axes(self) -> [bool; 2] {
        match self {
            Self::Auto | Self::Manipulation => [true, true],
            Self::None => [false, false],
            Self::PanX => [true, false],
            Self::PanY => [false, true],
        }
    }
}

macro_rules! input_events {
    (pointer { $($(#[$doc:meta])* $event:ident => $phase:ident($($(#[$arg_doc:meta])* $arg:ident: $ty:ty),+),)* }
     other { $($other:tt)* }) => {
        /// Surface-local input. Hosts map platform events before dispatch.
        #[derive(Debug, Clone, PartialEq)]
        #[non_exhaustive]
        pub enum InputEvent {
            $(
                $(#[$doc])*
                $event {
                    /// Pointer on the adapter's input device.
                    id: PointerId,
                    /// Position in surface-local logical pixels.
                    point: [f32; 2],
                    $($(#[$arg_doc])* $arg: $ty),+
                },
            )*
            $($other)*
        }

        /// Pointer event details before the adapter attaches an ID and a surface position.
        #[derive(Debug, Clone, Copy)]
        pub enum PointerPhase {
            $($(#[$doc])* $phase($($(#[$arg_doc])* $ty),+),)*
            /// Incremental magnification, positive when zooming in.
            Pinch(f64, ScrollPhase),
            /// Incremental rotation in degrees, positive counterclockwise.
            Rotate(f32, ScrollPhase),
            /// Native double-tap gesture.
            DoubleTap,
        }
        impl PointerPhase {
            fn event(self) -> EventKind {
                match self {
                    $(Self::$phase(..) => input_events!(@kind $event),)*
                    Self::Pinch(..) => EventKind::Pinch,
                    Self::Rotate(..) => EventKind::Rotate,
                    Self::DoubleTap => EventKind::DoubleTap,
                }
            }
            /// Attaches a pointer ID and a surface-local logical point for dispatch.
            pub fn at(self, id: PointerId, point: [f32; 2]) -> InputEvent {
                match self {
                    $(Self::$phase($($arg),+) => InputEvent::$event { id, point, $($arg),+ },)*
                    Self::Pinch(delta, phase) => InputEvent::Pinch { pointer: id, position: point, delta, phase },
                    Self::Rotate(delta, phase) => InputEvent::Rotate { pointer: id, position: point, delta, phase },
                    Self::DoubleTap => InputEvent::DoubleTap { pointer: id, position: point },
                }
            }
        }
        impl InputEvent {
            /// Returns the associated pointer, including leave and cancellation events.
            pub fn pointer_id(&self) -> Option<PointerId> {
                self.pointer().map(|pointer| pointer.id).or_else(|| match *self {
                    Self::PointerLeave { id } | Self::PointerCancel { id } | Self::KeyedScrollCancel { id, .. } => Some(id),
                    _ => None,
                })
            }

            fn pointer(&self) -> Option<PointerInput<'_>> {
                Some(match *self {
                    $(Self::$event { id, point, $($arg),+ } => PointerInput { id, point, phase: PointerPhase::$phase($($arg),+), pen: None },)*
                    Self::Pinch { pointer, position, delta, phase } => PointerInput { id: pointer, point: position, phase: PointerPhase::Pinch(delta, phase), pen: None },
                    Self::Rotate { pointer, position, delta, phase } => PointerInput { id: pointer, point: position, phase: PointerPhase::Rotate(delta, phase), pen: None },
                    Self::DoubleTap { pointer, position } => PointerInput { id: pointer, point: position, phase: PointerPhase::DoubleTap, pen: None },
                    Self::Pen(ref pen) => PointerInput { id: pen.pointer_id(), point: pen.sample.point, phase: pen.phase.into(), pen: Some(pen) },
                    _ => return None,
                })
            }
        }
    };
    (@kind TrackpadScroll) => { EventKind::Wheel };
    (@kind $event:ident) => { EventKind::$event };
}

macro_rules! event_kinds {
    ($($(#[$doc:meta])* $variant:ident => $name:literal),+ $(,)?) => {
        /// An action route attached to a node.
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[non_exhaustive]
        pub enum EventKind {
            $($(#[$doc])* $variant,)+
            /// Named event outside the built-in route catalog.
            Custom(SmolStr),
        }

        impl EventKind {
            /// Parses an exact authored spelling, preserving an unknown name as `Custom`.
            pub fn named(name: &str) -> Self {
                match name { $($name => Self::$variant,)+ _ => Self::Custom(name.into()) }
            }

            /// Returns the authored route spelling.
            pub fn as_str(&self) -> &str {
                match self { $(Self::$variant => $name,)+ Self::Custom(name) => name.as_str() }
            }

            /// Reports whether this event is routed through geometric pointer hit-testing.
            pub const fn is_pointer_event(&self) -> bool {
                matches!(
                    self,
                    Self::Click
                        | Self::DoubleClick
                        | Self::PointerDown
                        | Self::PointerUp
                        | Self::PointerMove
                        | Self::PointerEnter
                        | Self::PointerLeave
                        | Self::Wheel
                        | Self::ContextMenu
                        | Self::Pinch
                        | Self::Rotate
                        | Self::DoubleTap
                        | Self::DragStart
                        | Self::DragEnd
                        | Self::DragCancel
                        | Self::Drop
                )
            }
        }
    };
}

event_kinds! {
    /// Primary activation, including activation routed from non-pointer input.
    Click => "click",
    /// A second qualifying click in the configured interval.
    DoubleClick => "double_click",
    /// A pointer button or contact was pressed.
    PointerDown => "pointer_down",
    /// A pointer button or contact was released.
    PointerUp => "pointer_up",
    /// A pointer position changed.
    PointerMove => "pointer_move",
    /// A hovering pointer entered the node.
    PointerEnter => "pointer_enter",
    /// A hovering pointer left the node.
    PointerLeave => "pointer_leave",
    /// Wheel or trackpad scroll input.
    Wheel => "wheel",
    /// Request to open contextual actions from a pointer, key, or semantic action.
    ContextMenu => "context_menu",
    /// Native magnification gesture.
    Pinch => "pinch",
    /// Native rotation gesture.
    Rotate => "rotate",
    /// Native double-tap gesture.
    DoubleTap => "double_tap",
    /// Key press, including host auto-repeat.
    KeyDown => "key_down",
    /// Key release.
    KeyUp => "key_up",
    /// Request to cancel the active interaction.
    Cancel => "cancel",
    /// Request to dismiss a layer.
    Dismiss => "dismiss",
    /// Request to expand a control.
    Expand => "expand",
    /// Request to collapse a control.
    Collapse => "collapse",
    /// Playback of a named animation began.
    AnimationStart => "animation_start",
    /// A named animation was cancelled before completing.
    AnimationCancel => "animation_cancel",
    /// A named animation reached its natural end.
    AnimationEnd => "animation_end",
    /// An implicit property transition reached its target.
    TransitionEnd => "transition_end",
    /// A drag was admitted at its source.
    DragStart => "drag_start",
    /// A drag completed after a drop was accepted.
    DragEnd => "drag_end",
    /// A drag ended without an accepted destination.
    DragCancel => "drag_cancel",
    /// A target accepted a drag payload.
    Drop => "drop",
    /// Request to submit the current editor or form.
    Submit => "submit",
    /// Focus moved away from the node.
    Blur => "blur",
}

input_events! {
    pointer {
        /// Move a pointer or continue its active contact.
        PointerMove => Move(
            /// Relative displacement in logical pixels since the previous sample.
            delta: [f32; 2]
        ),
        /// Press a pointer button or start contact.
        PointerDown => Down(
            /// Button whose press begins the sequence.
            button: PointerButton
        ),
        /// Release a pointer button or end contact.
        PointerUp => Up(
            /// Button whose release ends the sequence.
            button: PointerButton
        ),
        /// Discrete wheel input.
        Wheel => Wheel(
            /// Requested scroll displacement in logical pixels.
            delta: [f32; 2],
            /// Modifiers sampled with the wheel event.
            modifiers: Modifiers
        ),
        /// Phase-aware scroll input from a trackpad.
        TrackpadScroll => TrackpadScroll(
            /// Requested scroll displacement in logical pixels.
            delta: [f32; 2],
            /// Modifiers sampled with the scroll event.
            modifiers: Modifiers,
            /// Position in the platform scroll sequence.
            phase: ScrollPhase
        ),
    }
    other {
        /// Incremental magnification, positive when zooming in.
        Pinch {
            /// Pointer associated with the gesture.
            pointer: PointerId,
            /// Gesture center in surface-local logical pixels.
            position: [f32; 2],
            /// Incremental magnification since the previous sample.
            delta: f64,
            /// Position in the native gesture sequence.
            phase: ScrollPhase,
        },
        /// Incremental rotation in degrees, positive counterclockwise.
        Rotate {
            /// Pointer associated with the gesture.
            pointer: PointerId,
            /// Gesture center in surface-local logical pixels.
            position: [f32; 2],
            /// Angular change since the previous sample, in degrees.
            delta: f32,
            /// Position in the native gesture sequence.
            phase: ScrollPhase,
        },
        /// Double tap recognized by the platform.
        DoubleTap {
            /// Pointer associated with the gesture.
            pointer: PointerId,
            /// Tap position in surface-local logical pixels.
            position: [f32; 2],
        },
        /// Stylus down, move or up with optional analog channels and coalesced samples.
        Pen(Arc<PenInput>),
        /// A pointer left the presenting surface.
        PointerLeave {
            /// Pointer whose hover state should be cleared.
            id: PointerId,
        },
        /// Ends an interrupted pointer sequence and retires its capture.
        PointerCancel {
            /// Pointer whose current interaction should be cancelled.
            id: PointerId,
        },
        /// Cancels one world-routed physical scroll source while preserving its identity.
        /// This internal delivery is converted back into a keyed cancelled scroll sample at
        /// the receiving surface and does not invoke an authored event handler directly.
        KeyedScrollCancel {
            /// Pointer routed to the receiving surface.
            id: PointerId,
            /// Cancel sample retaining the physical scroll source.
            sample: ScrollSample,
        },
        /// Update the target of a platform file drag.
        ExternalFileHover {
            /// Paths currently offered by the platform.
            paths: Vec<PathBuf>,
            /// Drag position in surface-local logical pixels.
            point: [f32; 2],
        },
        /// Deliver a platform file drop at the requested point.
        ExternalFileDrop {
            /// Paths committed by the platform.
            paths: Vec<PathBuf>,
            /// Drop position in surface-local logical pixels.
            point: [f32; 2],
        },
        /// Clear hover for a platform file drag that left or was cancelled.
        ExternalFileLeave,
        /// Reports whether the presenting window has platform focus.
        WindowFocus(bool),
        /// Dispatch a key press to the primary seat.
        KeyDown {
            /// Logical key, optional physical key, and modifiers.
            stroke: KeyStroke,
            /// Whether the host delivered this press as auto-repeat.
            repeat: bool,
        },
        /// Dispatch a key release to the primary seat.
        KeyUp {
            /// Logical key, optional physical key, and modifiers.
            stroke: KeyStroke,
        },
        /// Updates the input method's provisional text in the focused editor.
        ImePreedit {
            /// Current composition text. An empty buffer ends preedit.
            text: SmolStr,
            /// Optional selection within `text`, measured in UTF-16 code units.
            selection_utf16: Option<Utf16Range>,
        },
        /// Inserts committed platform text, including a completed IME composition.
        TextCommit(SmolStr),
        /// Requests spatial navigation for a particular seat.
        Navigate {
            /// Direction in surface coordinates.
            direction: NavDirection,
            /// Modality to apply to navigation and focus visibility.
            device: ActiveInputDevice,
            /// Seat whose focus should move.
            seat: SeatId,
        },
        /// Samples a normalized analog axis. Frame ticks coalesce left-stick updates into navigation.
        GamepadAxis {
            /// Seat to which this controller belongs.
            seat: SeatId,
            /// Axis sampled by the adapter.
            axis: GamepadAxis,
            /// Normalized axis value using the axis's signed or trigger range.
            value: f32,
        },
        /// Sets a digital direction hold, or releases it with `None`.
        GamepadNavigationHold {
            /// Seat whose navigation repeat state changes.
            seat: SeatId,
            /// Held direction, or `None` to release it.
            direction: Option<NavDirection>,
        },
        /// Dispatches a digital gamepad button press or release for a specific seat.
        GamepadButton {
            /// Seat to which this controller belongs.
            seat: SeatId,
            /// Mapped gamepad button (`KeyCode::is_gamepad()`).
            button: KeyCode,
            /// Whether the button was pressed (`true`) or released (`false`).
            pressed: bool,
            /// Whether the host delivered this press as auto-repeat.
            repeat: bool,
        },
        /// Requests activation through a seat's focus.
        Confirm {
            /// Modality that produced the activation.
            device: ActiveInputDevice,
            /// Seat requesting activation.
            seat: SeatId,
        },
        /// Requests cancellation through a seat's active interaction route.
        Cancel {
            /// Modality that produced the cancellation.
            device: ActiveInputDevice,
            /// Seat requesting cancellation.
            seat: SeatId,
        },
    }
}

impl InputEvent {
    /// Returns the stylus packet on events that opt into pen dynamics.
    pub fn pen_input(&self) -> Option<&PenInput> {
        match self {
            Self::Pen(pen) => Some(pen),
            _ => None,
        }
    }

    /// Returns a finite, nonzero scroll delta in the surface's logical pixels.
    pub fn scroll_delta(&self) -> Option<[f32; 2]> {
        let delta = match *self {
            Self::Wheel { delta, .. } => delta,
            Self::TrackpadScroll { delta, phase, .. } if phase != ScrollPhase::Cancelled => delta,
            _ => return None,
        };
        let delta = delta.map(|axis| if axis.is_finite() { axis } else { 0.0 });
        (delta != [0.0; 2]).then_some(delta)
    }

    /// Returns the seat explicitly carried by a non-pointer event (`Navigate`, `Confirm`,
    /// `Cancel`, `GamepadAxis`, `GamepadNavigationHold`, or `GamepadButton`), or `None` for
    /// pointer, keyboard, IME, and window events whose seat depends on physical device bindings.
    ///
    /// Use [`UiTree::seat_for_input`] to resolve the effective seat for arbitrary events.
    pub fn explicit_seat(&self) -> Option<SeatId> {
        match *self {
            Self::Navigate { seat, .. }
            | Self::GamepadAxis { seat, .. }
            | Self::GamepadNavigationHold { seat, .. }
            | Self::GamepadButton { seat, .. }
            | Self::Confirm { seat, .. }
            | Self::Cancel { seat, .. } => Some(seat),
            _ => None,
        }
    }
}

type InputPath = SmallVec<[NodeId; 16]>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReconcileScope {
    RoutePolicy,
    Unavailable,
    Target { root: NodeId, subtree: bool },
}

impl ReconcileScope {
    fn targets(self, tree: &UiTree, node: NodeId) -> bool {
        matches!(self, Self::Target { root, subtree } if node == root || subtree && tree.is_within(node, root))
    }

    fn rejects_pointer(self, tree: &UiTree, surface: NodeId, seat: SeatId, node: NodeId) -> bool {
        match self {
            Self::Target { .. } => self.targets(tree, node),
            Self::RoutePolicy | Self::Unavailable => {
                !tree
                    .input_route_policy_for_seat(surface, seat, node)
                    .allows_ui()
                    || self == Self::Unavailable
                        && !tree.can_interact_for_seat(surface, seat, node, Interaction::Pointer)
            }
        }
    }
}

const MAX_PENDING_CUES: usize = 1024;
type DropHit = (NodeId, DropZone);
/// A dispatch-time veto over a proposed drop, given source, target, payload, and zone.
/// The source is absent for an external drag.
pub type DropAllowed<'a> =
    dyn Fn(&UiTree, Option<NodeId>, NodeId, &DragPayload, DropZone) -> bool + 'a;

struct InputFilters<'a, 'b> {
    files: &'a [FileMetadata],
    drop: Option<&'a DropAllowed<'a>>,
    hit: Option<&'a HitFilter<'a>>,
    hover: HoverTracking,
    pointer: PointerDispatchOptions<'b>,
    press: Option<PointerSequenceKey>,
}

/// Host hook for registering custom candidates while the press route is being collected.
pub type GestureCollection<'a> = dyn FnMut(&mut GestureCollector<'_>) + 'a;

/// Pointer adapter credentials and an optional collection hook for this dispatch.
#[derive(Default)]
#[non_exhaustive]
pub struct PointerDispatchOptions<'a> {
    /// Identifies the input device. For keyboard and IME input, an explicit
    /// non-default device routes to the seat registered for that device.
    pub device: Option<InputDeviceId>,
    /// Invoked on a UI-owned primary press after built-in registrations and before the arena seals.
    pub collect_gestures: Option<&'a mut GestureCollection<'a>>,
}

impl<'a> PointerDispatchOptions<'a> {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

impl std::fmt::Debug for PointerDispatchOptions<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PointerDispatchOptions")
            .field("device", &self.device)
            .field("collect_gestures", &self.collect_gestures.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverTracking {
    Surface,
    Candidate,
    Preserve,
}

/// Caller policies used together for the duration of one input dispatch.
#[derive(Clone, Copy, Default)]
#[non_exhaustive]
pub struct DispatchOptions<'a> {
    /// Host observations in the same order as the external file paths.
    pub files: &'a [FileMetadata],
    /// Optional host validation of the model-level drop policy after core hit testing.
    pub drop_allowed: Option<&'a DropAllowed<'a>>,
    /// Optional additional admission filter for pointer hits.
    pub hit_filter: Option<&'a HitFilter<'a>>,
}

impl<'a> DispatchOptions<'a> {
    /// Attaches host file observations to this dispatch only.
    #[must_use]
    pub fn with_file_metadata(mut self, files: &'a [FileMetadata]) -> Self {
        self.files = files;
        self
    }

    /// Adds host validation for model-level drop destinations.
    #[must_use]
    pub fn with_drop_allowed(mut self, drop_allowed: &'a DropAllowed<'a>) -> Self {
        self.drop_allowed = Some(drop_allowed);
        self
    }

    /// Adds a host admission filter for pointer hits.
    #[must_use]
    pub fn with_hit_filter(mut self, hit_filter: &'a HitFilter<'a>) -> Self {
        self.hit_filter = Some(hit_filter);
        self
    }
}

fn find_write_binding(
    bindings: &[(SmolStr, WriteBinding)],
    property: &str,
) -> Option<WriteBinding> {
    bindings
        .iter()
        .find_map(|(name, binding)| (name == property).then_some(*binding))
}

impl std::fmt::Debug for DispatchOptions<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DispatchOptions")
            .field("drop_allowed", &self.drop_allowed.is_some())
            .field("hit_filter", &self.hit_filter.is_some())
            .finish()
    }
}

/// Routing identity and hit policy resolved once for a surface-local input event.
#[derive(Clone, Copy)]
pub struct InputContext<'a> {
    pub(crate) surface: NodeId,
    pub(crate) seat: SeatId,
    pub(crate) device: InputDeviceId,
    pub(crate) hit_filter: Option<&'a HitFilter<'a>>,
}

impl<'a> InputContext<'a> {
    /// Routes the event on behalf of the given logical seat.
    #[must_use]
    pub const fn with_seat(mut self, seat: SeatId) -> Self {
        self.seat = seat;
        self
    }

    /// Routes input without an additional hit filter.
    pub const fn new(surface: NodeId, seat: SeatId, device: InputDeviceId) -> Self {
        Self {
            surface,
            seat,
            device,
            hit_filter: None,
        }
    }

    /// Routes the event to another presenting root.
    #[must_use]
    pub const fn with_surface(mut self, surface: NodeId) -> Self {
        self.surface = surface;
        self
    }

    /// Applies an additional hit admission policy.
    #[must_use]
    pub const fn with_hit_filter(mut self, hit_filter: Option<&'a HitFilter<'a>>) -> Self {
        self.hit_filter = hit_filter;
        self
    }

    /// Surface receiving the event, in its local coordinates.
    pub const fn surface(&self) -> NodeId {
        self.surface
    }

    /// Logical seat receiving the event.
    pub const fn seat(&self) -> SeatId {
        self.seat
    }

    /// Physical device supplying the event.
    pub const fn device(&self) -> InputDeviceId {
        self.device
    }

    /// Additional hit admission policy supplied for the event.
    pub const fn hit_filter(&self) -> Option<&'a HitFilter<'a>> {
        self.hit_filter
    }
}

impl std::fmt::Debug for InputContext<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InputContext")
            .field("surface", &self.surface)
            .field("seat", &self.seat)
            .field("device", &self.device)
            .field("hit_filter", &self.hit_filter.is_some())
            .finish()
    }
}

impl InputContext<'_> {
    /// Repeats a hit test with this event's seat and hit policy.
    pub fn hit_at(self, tree: &UiTree, point: [f32; 2]) -> Option<NodeId> {
        tree.layer_hit::<false>(self.surface, self.seat, point, self.hit_filter)
            .0
    }

    /// Returns explicit key modifiers or the seat's current modifiers for other samples.
    pub fn modifiers(self, tree: &UiTree, event: &InputEvent) -> Modifiers {
        match event {
            InputEvent::KeyDown { stroke, .. } | InputEvent::KeyUp { stroke } => stroke.modifiers,
            InputEvent::GamepadButton { .. } => Modifiers::default(),
            _ => tree.input_modifiers_for_seat(self.surface, self.seat),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ActionOrigin {
    surface: NodeId,
    seat: SeatId,
    pointer: Option<(InputDeviceId, PointerId)>,
    tx: Option<TransactionId>,
}

records! {
    #[derive(Default)]
    struct NodeInput {
        cues: SmallVec<[(CueTrigger, CueSpec); 2]>,
        actions: SmallVec<[(EventKind, ActionId); 2]>, bindings: SmallVec<[(SmolStr, WriteBinding); 1]>,
        open_binding_generation: u64,
        event_argument: Option<Box<UiValue>>,
        capture: SmallVec<[CaptureRule; 1]>,
        owns_activation: bool, control_hit_target: bool, touch_drag: bool, control_keys: ControlKeys, action_string_limit: Option<usize>,
    }
    #[derive(Clone, Copy)]
    struct Press { point: [f32; 2], owner: NodeId, count: u8, modifiers: Modifiers }
    #[derive(Clone, Copy)]
    struct Capture { spec: PointerCapture, device: InputDeviceId, sequence: PhysicalSequenceId, seat: SeatStamp, surface: NodeId, press: Option<Press>, visual_press: Option<OccupantId>, touch_scroll: Option<capture::TouchScroll>, mode: CaptureMode, lock_cursor: PointerLockCursor, point: Option<[f32; 2]>, token: Option<TransactionId>, edge_scroll: Option<edge_scroll::ResolvedCaptureEdgeScroll> }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CaptureMode { Pointer, ExplicitPointer, ControllerPointer, BoundEdit, ControllerEdit, GestureEdit(GestureId, ArenaCandidateId) }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ButtonState { Held, Suppressed, Reclaimable { token: TransactionId, visual_press: Option<OccupantId> }, AwaitRelease, }
    #[derive(Clone, Copy)]
    struct ButtonPress { key: (PointerId, PointerButton), device: InputDeviceId, sequence: Option<PhysicalSequenceId>, state: ButtonState, surface: Option<NodeId> }
    #[derive(Clone, Copy)]
    struct PointerPosition { root: NodeId, id: PointerId, device: InputDeviceId, point: [f32; 2], filtered: bool, hit: Option<NodeId>, corridor: Option<submenu::HoverCorridor> }
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct HoverKey { root: NodeId, device: InputDeviceId, id: PointerId }
    #[derive(Default)]
    pub(crate) struct InputState {
        captures: SmallVec<[edits::RetainedCapture; 4]>, hovers: SmallVec<[(HoverKey, InputPath); 4]>, hover_path: InputPath,
        pinch_sessions: SmallVec<[pointer::PinchSession; 2]>,
        pointer_positions: SmallVec<[PointerPosition; 4]>, hover_dirty: bool, hover_reconcile_defer_depth: u32,
        deferred_hover_hits: SmallVec<[hover::DeferredHoverHit; 4]>, deferred_file_hover: Option<files::DeferredFileHover>,
        gesture_slop: GestureSlop,
        gestures: gestures::GestureClock,
        arena: GestureArena,
        buttons: SmallVec<[ButtonPress; 4]>, ancestor_path: InputPath,
        outside_presses: SmallVec<[pointer::OutsidePress; 2]>,
        nodes: SparseSecondaryMap<NodeId, NodeInput>,
        control_pointer_focus: SparseSecondaryMap<NodeId, FocusOnPointer>,
        pub(crate) control_focus_modes: SparseSecondaryMap<NodeId, crate::FocusMode>,
        drag_sources: FxHashMap<NodeId, drag::DragSource>,
        drop_targets: FxHashMap<NodeId, drag::DropRegistration>,
        pending_drop_targets: FxHashMap<NodeId, drag::DropStamp>,
        drag_completions: Option<Arc<drag::DragCompletions>>,
        file_hover: Option<files::FileHover>,
        cues: Vec<UiCue>, cue_capacity: usize, actions: Vec<UiAction>, keymap: Keymap,
        shortcut_availability: Option<CommandAvailability>, keymap_claimed: bool,
        routing_trace: Option<RoutingTrace>,
        trace_subscribers: Vec<trace::TraceSubscriber>,
        trace_dispatch: trace::TraceDispatch,
        edits: edits::Edits, handlers: edits::Handlers,
        action_origin: Option<ActionOrigin>,
        cue_origin: Option<(ChangeSource, SeatId)>,
        keyboard_platform: Option<ShortcutPlatform>,
        gamepads: gamepad::Gamepads,
        dismiss_keys: SmallVec<[(NodeId, SeatId, Option<PhysicalKey>); 1]>,
        ime: keyboard::ImeOwnership,
        last_real_touch: Option<f64>, emulated_buttons: SmallVec<[pointer::EmulatedPress; 2]>,
        context_points: SparseSecondaryMap<NodeId, ContextMenuOpening>, context_menu_revision: u64,
        context_menu_sources: [Option<NodeId>; 32],
        pub(crate) activity: u64, pub(crate) root: Option<NodeId>,
        pointer_drift: FxHashMap<SeatId, pointer::PointerDrift>,
        pointer_seats: FxHashMap<InputDeviceId, SeatId>,
        safe_corridor_stall: Option<std::time::Duration>,
        floating_hover_elapsed: u64,
        spring_load_targets: FxHashMap<NodeId, drag::SpringLoad>,
        device_projections: SparseSecondaryMap<NodeId, SmallVec<[(SeatId, ActiveInputDevice); 2]>>,
        seat_generations: FxHashMap<SeatId, u64>,
        activation: Option<NodeId>, control_key: Option<NodeId>, navigation: Option<NavDirection>, pointer_lock: Option<bool>,
    }
}

impl Capture {
    fn sequence_key(self) -> PointerSequenceKey {
        PointerSequenceKey {
            device: self.device,
            pointer: self.spec.id,
            button: self.spec.button,
            sequence: self.sequence,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PointerInput<'a> {
    id: PointerId,
    point: [f32; 2],
    phase: PointerPhase,
    pen: Option<&'a Arc<PenInput>>,
}

#[derive(Debug)]
struct ContextMenuOpening {
    surface: NodeId,
    occupant: OccupantId,
    revision: u64,
    point: [f32; 2],
    context: Option<Arc<CommandContext>>,
}

impl From<InputEvent> for InputSample {
    fn from(event: InputEvent) -> Self {
        event.with_origin(InputOrigin::Real)
    }
}

impl InputEvent {
    /// Wraps the event with explicit provenance before dispatch.
    #[must_use]
    pub fn with_origin(self, origin: InputOrigin) -> InputSample {
        InputSample::new(self, origin)
    }
}

impl InputResponse {
    /// Normalized remainder for the selected wheel controller after descendants scrolled.
    pub fn controller_delta(&self) -> Option<[f32; 2]> {
        self.controller_delta
    }

    /// Continue this dispatch at the next controller, preserving device and seat.
    pub fn resume_wheel(&mut self, bubble: WheelBubbleOutcome) {
        if let WheelBubbleOutcome::Controller { node, remaining } = bubble {
            self.target = Some(node);
            self.controller_delta = Some(remaining);
        }
    }
    /// Configures a routing response synthesized by a host or an extension.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// The capture Core removed while routing this pointer release.
    pub fn released_pointer_capture(&self) -> Option<PointerCapture> {
        self.released_capture.map(|capture| capture.spec)
    }

    accessors! {
        fn routed(target: Option<NodeId>, blocked: bool) -> Self =
            Self { target, consumed: blocked || target.is_some(), ..Self::default() };
    }

    fn with_verdict(mut self, verdict: InputRoutingVerdict) -> Self {
        self.verdict = verdict;
        self
    }

    fn with_route_policy(mut self, policy: crate::InputRoutePolicy) -> Self {
        if policy == crate::InputRoutePolicy::UiOnly {
            self.consumed = true;
            if self.verdict == InputRoutingVerdict::PassToEngine {
                self.verdict = InputRoutingVerdict::ConsumedByUi;
            }
        }
        self
    }
}

fn take_by<A: smallvec::Array>(
    values: &mut SmallVec<A>,
    test: impl FnMut(&A::Item) -> bool,
) -> Option<A::Item> {
    let index = values.iter().position(test)?;
    Some(values.swap_remove(index))
}

impl UiTree {
    /// Borrows the arena for inspecting gestures and candidate state after dispatch.
    pub fn gesture_arena(&self) -> &GestureArena {
        &self.input.arena
    }

    /// Queues a path proposal with its captured occupant while preserving the `SetPath` wire form.
    /// Set `began_session` when a Begin was already queued for this transaction. Retirement
    /// replaces an undelivered Commit for that session with a Cancel.
    pub fn queue_path_proposal(
        &mut self,
        writer: crate::OccupantId,
        path: PathId,
        channel: Option<VectorChannel>,
        source_kind: ChangeSource,
        proposal: crate::CoreEditProposal,
        began_session: bool,
    ) -> bool {
        let surface_occupant = self.occupant_id(proposal.surface().root);
        let cancel = proposal.phase() == EditPhase::Cancel;
        if writer.tree != self.id()
            || proposal.surface().tree != self.id()
            || !cancel
                && (!writer.is_live_in(self)
                    || surface_occupant.is_none()
                    || proposal
                        .occupant()
                        .is_none_or(|owner| !owner.is_live_in(self)))
        {
            return false;
        }
        let action = UiAction::SetPath {
            source: writer.node,
            path,
            mode: proposal.mode().clone(),
            phase: proposal.phase(),
            source_kind,
            reason: proposal.reason(),
            seat: proposal.seat(),
            surface: proposal.surface(),
            tx: proposal.tx(),
            channel,
        };
        if !self.accepts_action(&action) {
            return false;
        }
        self.resolve_action_queue_with_provenance(|_, mut actions, mut stamps| {
            stamps.push(edits::AuthoredActionStamp {
                offset: actions.len(),
                node: writer.node,
                transition_epoch: None,
                occupant: Some(writer),
                origin_occupant: proposal.occupant(),
                surface_occupant,
                tx: Some(proposal.tx()),
                dependency: None,
                text: None,
                session_commit: began_session && proposal.phase() == EditPhase::Commit,
                edit: Some(proposal),
            });
            actions.push(action);
            (actions, stamps)
        });
        true
    }

    pub(crate) fn has_surface_pointer_work(&self, root: NodeId) -> bool {
        (self.captures().any(|capture| capture.surface == root)
            || self
                .input
                .arena
                .transfers()
                .any(|(_, transfer)| transfer.root == root))
            && self.has_edge_scroll_work_on(root)
            || self.has_gamepad_work_on(root)
    }

    pub(crate) fn committed_write_bindings(&self, id: NodeId) -> &[(SmolStr, WriteBinding)] {
        self.input
            .nodes
            .get(id)
            .map_or(&[], |node| node.bindings.as_slice())
    }

    fn editor_bindings(&self, id: NodeId) -> &[(SmolStr, WriteBinding)] {
        self.staged_editor_bindings(id)
            .unwrap_or_else(|| self.committed_write_bindings(id))
    }

    #[cfg(debug_assertions)]
    pub(crate) fn input_retired(&self, id: NodeId) -> bool {
        !self.input.context_points.contains_key(id)
            && !self.input.nodes.contains_key(id)
            && !self.input.device_projections.contains_key(id)
            && !self.input.control_pointer_focus.contains_key(id)
            && !self.input.control_focus_modes.contains_key(id)
            && !self.input.drag_sources.contains_key(&id)
            && !self.input.drop_targets.contains_key(&id)
            && !self.input.spring_load_targets.contains_key(&id)
            && !self.input.pending_drop_targets.contains_key(&id)
            && self.input.gestures.retired(id)
            && self.input.ime.retired(id)
            && self.input.keymap.retired(id)
            && self.gamepad_retired(id)
            && self.tooltip_retired(id)
            && self.authored_input_retired(id)
            && self.input.root != Some(id)
            && !self
                .input
                .pointer_positions
                .iter()
                .any(|pointer| pointer.root == id)
    }

    pub(crate) fn has_pending_chords(&self) -> bool {
        self.input.keymap.has_pending_chords()
    }
    fn input_node(&mut self, id: NodeId, create: bool) -> Option<&mut NodeInput> {
        if create {
            self.kind(id)?;
            self.note(id, Caps::INPUT);
            Some(self.input.nodes.entry(id)?.or_default())
        } else {
            self.input.nodes.get_mut(id)
        }
    }
    fn prune_input_node(&mut self, id: NodeId) {
        if self.input.nodes.get(id).is_some_and(|node| {
            node.cues.is_empty()
                && node.actions.is_empty()
                && node.event_argument.is_none()
                && node.bindings.is_empty()
                && node.capture.is_empty()
                && !node.owns_activation
                && !node.control_hit_target
                && !node.touch_drag
                && node.control_keys.is_empty()
                && node.action_string_limit.is_none()
        }) {
            self.input.nodes.remove(id);
        }
    }
    accessors! {
        /// Associates feedback with a node's trigger. Passing `None` clears it.
        pub fn set_cue(&mut self, id: NodeId, trigger: CueTrigger, cue: Option<CueSpec>) -> () = {
            if let Some(node) = self.input_node(id, cue.is_some()) {
                node.cues.retain(|(kind, _)| *kind != trigger);
                node.cues.extend(cue.map(|cue| (trigger, cue)));
            }
            self.prune_input_node(id);
        };
        /// Enables collection of up to `capacity` pending cues. Zero disables collection.
        /// Capacity is capped at 1024. Timeline markers retry when the queue is full.
        /// Other new cues are dropped when the queue is full.
        pub fn set_cue_capacity(&mut self, capacity: usize) -> () = {
            self.input.cue_capacity = capacity.min(MAX_PENDING_CUES);
            if capacity == 0 { self.input.cues = Vec::new(); }
            else { self.input.cues.truncate(self.input.cue_capacity); }
            if self.input.cue_capacity == 0 || self.input.cues.len() < self.input.cue_capacity {
                self.resume_motion_cues();
            }
        };
        /// Attempts to queue the node's cue and reports whether one was configured.
        #[must_use]
        pub fn emit_cue(&mut self, source: NodeId, trigger: CueTrigger, source_kind: ChangeSource, seat: SeatId, screen_pos: [f32; 2]) -> bool = {
            let cue = self.input.nodes.get(source).and_then(|node| node.cues.iter().find(|(kind, _)| *kind == trigger));
            let Some((_, cue)) = cue else { return false };
            if self.input.cues.len() < self.input.cue_capacity {
                self.input.cues.push(UiCue::from_spec(source, trigger, source_kind, seat, screen_pos, cue, 0.0));
            }
            true
        };
        pub(crate) fn try_emit_cue_spec(&mut self, source: NodeId, trigger: CueTrigger, (source_kind, seat): (ChangeSource, SeatId),
            screen_pos: [f32; 2], cue: &CueSpec, subframe_offset_s: f32) -> bool = {
            if self.input.cues.len() < self.input.cue_capacity {
                self.input.cues.push(UiCue::from_spec(source, trigger, source_kind, seat, screen_pos, cue, subframe_offset_s));
                return true;
            }
            self.input.cue_capacity == 0
        };
        /// Drains the sensory feedback queue in emission order.
        pub fn drain_cues(&mut self) -> std::vec::Drain<'_, UiCue> = {
            self.resume_motion_cues();
            self.input.cues.drain(..)
        };
        /// Checks whether a queued action meets the source node's output constraints.
        pub fn accepts_action(&self, action: &UiAction) -> bool = {
            // Check on admission so a queued write stays bounded after its source is removed.
            if let UiAction::SetPath { source, mode, .. } = action {
                if self.is_text_input(*source) && self.text_presentation(*source).is_masked() { return false; }
                match mode {
                    EditMode::Absolute(value) if self.input.nodes.get(*source).and_then(|node| node.action_string_limit)
                        .is_some_and(|max| !value.strings_fit(max)) => return false,
                    EditMode::RelativeDelta(delta) | EditMode::ScaleRatio(delta) if !delta.is_finite() => return false,
                    _ => {}
                }
            }
            if let UiAction::Trigger { source, payload, .. } = action {
                return self.accepts_trigger_payload(*source, payload.as_ref());
            }
            true
        };
        fn accepts_trigger_payload(&self, source: NodeId, payload: Option<&UiValue>) -> bool =
            payload.is_none_or(|value| self.input.nodes.get(source).and_then(|node| node.action_string_limit)
                .is_none_or(|max| value.strings_fit(max)));
        /// The result of the shortcut claimed by the most recent dispatch, if any.
        pub fn last_shortcut_availability(&self) -> Option<&CommandAvailability> = self.input.shortcut_availability.as_ref();
        /// Whether the latest input dispatch was claimed by a keymap binding or chord.
        pub fn input_keymap_claimed(&self) -> bool = self.input.keymap_claimed;
        /// Queues an action if it satisfies the source's output constraints.
        pub fn emit_action(&mut self, action: UiAction) -> () = {
            self.try_emit_action(action);
        };
        /// Queues an action and returns whether [`UiTree::accepts_action`] admitted it.
        pub fn try_emit_action(&mut self, action: UiAction) -> bool = {
            if !self.accepts_action(&action) { return false; }
            self.input.actions.push(action);
            true
        };
        /// Flushes pending drag output and drains the host action queue in order.
        /// Use the stamped drain when source occupancy or deferred edit validation is required.
        pub fn drain_actions(&mut self) -> std::vec::Drain<'_, UiAction> = {
            self.flush_drag_events();
            self.clear_completion_stamps();
            self.input.actions.drain(..)
        };
        /// Filters queued actions and their associated completion stamps in place.
        pub fn retain_actions(&mut self, mut keep: impl FnMut(&UiAction) -> bool) -> () =
            self.input.handlers.retain_actions(&mut self.input.actions, |action, _| keep(action));
        /// Borrows the current action queue without flushing pending drag output.
        pub fn pending_actions(&self) -> &[UiAction] = &self.input.actions;
        /// Reports pending actions, authored events, cues, dismiss attempts, or drag output.
        pub fn has_input_output(&self) -> bool = !self.input.actions.is_empty() || !self.input.handlers.pending.is_empty()
            || !self.input.cues.is_empty() || self.has_dismiss_attempts() || self.has_pending_drag_events();
        /// The enabled node activated by the most recent input dispatch.
        pub fn input_activation(&self) -> Option<NodeId> = self.input.activation;
        /// Controller that claimed the current key or directional navigation event.
        pub fn input_control_key(&self) -> Option<NodeId> = self.input.control_key;
        /// The navigation direction remaining after keymap and IME interception.
        pub fn input_navigation(&self) -> Option<NavDirection> = self.input.navigation;
        /// Takes the pending platform request to acquire (`true`) or release (`false`) pointer lock.
        pub fn take_pointer_lock_request(&mut self) -> Option<bool> = self.input.pointer_lock.take();
        /// Replaces this node's two-way property bindings.
        pub fn set_write_bindings(&mut self, id: NodeId, bindings: &[(SmolStr, WriteBinding)]) -> () = {
            let current = self.editor_bindings(id);
            if current == bindings {
                return;
            }
            let next = find_write_binding(bindings, "value");
            let changed = find_write_binding(current, "value") != next;
            if self.stage_editor_bindings(id, bindings) {
                return;
            }
            if changed {
                self.rebind_text_value(id, next);
            }
            if let Some(node) = self.input_node(id, !bindings.is_empty()) {
                if find_write_binding(&node.bindings, "open") != find_write_binding(bindings, "open") {
                    node.open_binding_generation = crate::tree::next_identity();
                }
                node.bindings.clear();
                node.bindings.extend(bindings.iter().cloned());
            }
            self.prune_input_node(id);
        };
        /// Inserts, replaces, or removes a single named two-way property binding,
        /// preserving any unrelated bindings on the node.
        pub fn set_write_binding(&mut self, id: NodeId, name: &str, binding: Option<WriteBinding>) -> () = {
            let current = self.editor_bindings(id);
            if find_write_binding(current, name) == binding
                && current.iter().filter(|(k, _)| k == name).count() <= usize::from(binding.is_some())
            {
                return;
            }
            let mut next: SmallVec<[(SmolStr, WriteBinding); 2]> = current
                .iter()
                .filter(|(k, _)| k != name)
                .cloned()
                .collect();
            if let Some(binding) = binding {
                next.push((SmolStr::new(name), binding));
            }
            self.set_write_bindings(id, &next);
        };
        /// Supplies the value copied into events emitted by this node's authored actions.
        pub fn set_event_argument(&mut self, id: NodeId, payload: Option<UiValue>) -> () = {
            if let Some(node) = self.input_node(id, payload.is_some()) {
                if node.event_argument.as_deref() == payload.as_ref() { return; }
                node.event_argument = payload.map(Box::new);
            }
            self.prune_input_node(id);
        };
        /// Sets the byte limit for strings in SetPath actions emitted by this node.
        pub fn set_action_string_limit(&mut self, id: NodeId, limit: Option<usize>) -> () = {
            if let Some(node) = self.input_node(id, limit.is_some()) { node.action_string_limit = limit; }
            self.prune_input_node(id);
        };
        /// Sets or clears the click route, preserving other event routes on the node.
        pub fn set_click_action(&mut self, id: NodeId, action: Option<ActionId>) -> () = {
            if self.event_action(id, &EventKind::Click) != action
                && let Some(node) = self.input_node(id, action.is_some()) {
                node.actions.retain(|(name, _)| *name != EventKind::Click);
                node.actions.extend(action.map(|action| (EventKind::Click, action)));
                self.mark_semantics(id);
                if self.hit_mode(id) == crate::HitMode::Auto {
                    self.invalidate_pointer_geometry();
                }
                self.prune_input_node(id);
            }
        };
    }
    /// Replaces the node's action routes and refreshes advertised semantic activation if needed.
    pub fn set_event_actions(&mut self, id: NodeId, actions: &[(EventKind, ActionId)]) {
        let advertised = [EventKind::Click, EventKind::ContextMenu];
        let before = advertised
            .each_ref()
            .map(|event| self.event_action(id, event).is_some());
        let had_pointer =
            self.hit_mode(id) == crate::HitMode::Auto && self.has_pointer_event_handler(id);
        self.set_node_list(id, actions, |node| &mut node.actions);
        if before
            != advertised
                .each_ref()
                .map(|event| self.event_action(id, event).is_some())
        {
            self.mark_semantics(id);
        }
        if self.hit_mode(id) == crate::HitMode::Auto
            && had_pointer != self.has_pointer_event_handler(id)
        {
            self.invalidate_pointer_geometry();
        }
    }

    pub(crate) fn invalidate_auto_hit(&mut self, id: NodeId) {
        if self.hit_mode(id) == crate::HitMode::Auto {
            self.invalidate_pointer_geometry();
        }
    }

    /// Reports whether `id` has any live pointer-routed handler, action, capture, or drag/drop binding.
    pub fn has_pointer_event_handler(&self, id: NodeId) -> bool {
        if self.drag_source(id).is_some()
            || self.has_drop_target(id)
            || self.text_clear_target(id).is_some()
        {
            return true;
        }
        if let Some(node) = self.input.nodes.get(id)
            && (node.control_hit_target
                || node.owns_activation
                || node.capture.iter().any(|rule| {
                    rule.events
                        .intersects(CaptureIntercept::POINTER | CaptureIntercept::WHEEL)
                })
                || node.actions.iter().any(|(kind, _)| kind.is_pointer_event()))
        {
            return true;
        }
        self.input.handlers.has_live_pointer_handler(id)
    }
    fn set_node_list<A: smallvec::Array>(
        &mut self,
        id: NodeId,
        items: &[A::Item],
        column: fn(&mut NodeInput) -> &mut SmallVec<A>,
    ) where
        A::Item: Clone,
    {
        if let Some(node) = self.input_node(id, !items.is_empty()) {
            let list = column(node);
            list.clear();
            list.extend(items.iter().cloned());
        }
        self.prune_input_node(id);
    }
    accessors! {
        pub(crate) fn event_action(&self, id: NodeId, event: &EventKind) -> Option<ActionId> =
            Some(self.input.nodes.get(id)?.actions.iter().find(|(name, _)| name == event)?.1);
        pub(crate) fn write_binding(&self, id: NodeId, property: &str) -> Option<WriteBinding> =
            find_write_binding(self.editor_bindings(id), property);
        pub(crate) fn open_binding_with_generation(&self, id: NodeId) -> Option<(WriteBinding, u64)> = {
            let node = self.input.nodes.get(id)?;
            Some((find_write_binding(&node.bindings, "open")?, node.open_binding_generation))
        };
        /// Invokes a configured node event using the current dispatch seat.
        #[must_use]
        pub fn trigger(&mut self, source: NodeId, event: &EventKind, source_kind: ChangeSource) -> bool =
            self.trigger_for_seat(source, event, source_kind, self.event_seat());
        /// Invokes a node event on behalf of `seat`. Returns whether the route handled it.
        #[must_use]
        pub fn trigger_for_seat(&mut self, source: NodeId, event: &EventKind, source_kind: ChangeSource, seat: SeatId) -> bool = {
            self.trigger_routed(source, event, source_kind, seat, None)
        };
        fn trigger_id(&mut self, source: NodeId, action: ActionId, source_kind: ChangeSource) -> () =
            self.emit_trigger(source, action, None, source_kind, self.event_seat());
        /// Originating seat while handling an input event, or the primary seat outside dispatch.
        pub fn event_seat(&self) -> SeatId = self.current_input_seat().unwrap_or(SeatId::PRIMARY);
        pub(crate) fn cue_origin(&self) -> (ChangeSource, SeatId) = self.input.cue_origin.unwrap_or_else(|| self.input.action_origin.map_or(
            (ChangeSource::Programmatic, SeatId::PRIMARY), |origin| (self.active_input_device_for_seat(origin.seat).source(), origin.seat)));
        /// Returns a recorded menu opening point while its source occupancy remains live.
        pub fn context_menu_point(&self, surface: NodeId, source: NodeId) -> Option<[f32; 2]> = {
            Some(self.context_menu_opening(surface, source)?.point)
        };
        /// Returns the captured command route for that menu opening, when available.
        pub fn context_menu_command_context(&self, surface: NodeId, source: NodeId) -> Option<Arc<CommandContext>> =
            self.context_menu_opening(surface, source)?.context.clone();
        /// Returns the publication serial of the latest live context-menu invocation at this source.
        pub fn context_menu_revision(&self, surface: NodeId, source: NodeId) -> Option<u64> =
            Some(self.context_menu_opening(surface, source)?.revision);
        /// Returns the latest context-menu publication serial on this tree.
        pub fn context_menu_publication_revision(&self) -> u64 = self.input.context_menu_revision;
        fn context_menu_opening(&self, surface: NodeId, source: NodeId) -> Option<&ContextMenuOpening> = {
            self.input.context_points.get(source).filter(|opening| {
                opening.surface == surface && opening.occupant.is_live_in(self)
            })
        };
        pub(crate) fn pointer_point_in_for_device(&self, root: NodeId, device: InputDeviceId, id: PointerId) -> Option<[f32; 2]> = self.pointer_point_for(HoverKey { root, device, id });
        fn pointer_point_for(&self, key: HoverKey) -> Option<[f32; 2]> = self.input.pointer_positions.iter()
            .find(|position| position.key() == key).map(|position| position.point);
    }

    /// Visits sources published after `revision`, or returns `None` if history expired.
    pub fn context_menu_sources_since(
        &self,
        revision: u64,
    ) -> Option<impl Iterator<Item = NodeId> + '_> {
        let sources = &self.input.context_menu_sources;
        let count = self
            .context_menu_publication_revision()
            .wrapping_sub(revision);
        (count <= sources.len() as u64).then(|| {
            (1..=count).filter_map(move |offset| {
                let slot = revision.wrapping_add(offset) % sources.len() as u64;
                sources[slot as usize]
            })
        })
    }

    fn admits_routed_event(&self, source: NodeId, event: &EventKind) -> bool {
        event.allowed_during_exit()
            || (!self.is_exiting_snapshot(source)
                && !self.layers.is_closed(self.routed_root(source)))
    }

    fn trigger_routed(
        &mut self,
        source: NodeId,
        event: &EventKind,
        source_kind: ChangeSource,
        seat: SeatId,
        pen: Option<&Arc<PenInput>>,
    ) -> bool {
        if !self.admits_routed_event(source, event) {
            return false;
        }
        let cleared = *event == EventKind::Click
            && seat == SeatId::PRIMARY
            && self.clear_linked_text(source, source_kind);
        self.queue_routed_authored_event(source, event, source_kind, seat, pen)
            || self.event_action(source, event).is_some_and(|action| {
                let payload = self
                    .input
                    .nodes
                    .get(source)
                    .and_then(|node| node.event_argument.as_deref())
                    .cloned();
                self.emit_trigger(source, action, payload, source_kind, seat);
                true
            })
            || cleared
    }

    /// Queues a named action with an explicit seat and the current dispatch transaction.
    /// Outside dispatch, the source's surface and a fresh transaction are used.
    pub fn emit_trigger(
        &mut self,
        source: NodeId,
        action: ActionId,
        payload: Option<UiValue>,
        source_kind: ChangeSource,
        seat: SeatId,
    ) {
        let (surface, tx) = self.trigger_origin(source);
        self.emit_action(UiAction::Trigger {
            source,
            action,
            payload,
            source_kind,
            seat,
            surface,
            tx,
            point: None,
            command_context: self.layer_selection_context(source, seat),
        });
    }

    /// Pairs a presenting root with the identity of the tree that owns it.
    pub fn surface_origin(&self, root: NodeId) -> SurfaceOrigin {
        SurfaceOrigin {
            tree: self.id(),
            root,
        }
    }

    pub(crate) fn trigger_origin(&mut self, source: NodeId) -> (SurfaceOrigin, TransactionId) {
        let new_tx = TransactionId::allocate;
        let (root, tx) = if let Some(origin) = &mut self.input.action_origin {
            (origin.surface, *origin.tx.get_or_insert_with(new_tx))
        } else {
            (self.interaction_root(source), new_tx())
        };
        (self.surface_origin(root), tx)
    }

    /// Shares the input origin with controllers that continue handling the event after dispatch.
    pub fn with_input_origin<T>(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let pointer = self.input.action_origin.and_then(|origin| {
            (origin.seat == seat && origin.surface == surface)
                .then_some(origin.pointer)
                .flatten()
        });
        self.with_action_origin(surface, seat, pointer, run)
    }

    /// Continues a dispatched pointer event in a controller, preserving which capture owns an edit.
    pub fn with_pointer_input_origin<T>(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        device: InputDeviceId,
        pointer: PointerId,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.with_action_origin(surface, seat, Some((device, pointer)), run)
    }

    fn with_action_origin<T>(
        &mut self,
        surface: NodeId,
        seat: SeatId,
        pointer: Option<(InputDeviceId, PointerId)>,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        if self.input.action_origin.is_some_and(|active| {
            (active.surface, active.seat, active.pointer) == (surface, seat, pointer)
        }) {
            return run(self);
        }
        let previous = self.input.action_origin.replace(ActionOrigin {
            surface,
            seat,
            pointer,
            tx: None,
        });
        let result = run(self);
        self.input.action_origin = previous;
        result
    }

    /// Applies deferred state changes with their original input source and seat.
    pub fn with_cue_origin<T>(
        &mut self,
        origin: (ChangeSource, SeatId),
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = self.input.cue_origin.replace(origin);
        let result = run(self);
        self.input.cue_origin = previous;
        result
    }

    /// Routes a context menu invocation with its opening point in the presenting surface.
    #[must_use]
    pub fn trigger_context_menu(
        &mut self,
        source: NodeId,
        source_kind: ChangeSource,
        pointer_point: Option<[f32; 2]>,
    ) -> bool {
        self.trigger_context_menu_for_target(source, source, source_kind, pointer_point)
    }

    pub(crate) fn trigger_context_menu_for_target(
        &mut self,
        source: NodeId,
        target: NodeId,
        source_kind: ChangeSource,
        pointer_point: Option<[f32; 2]>,
    ) -> bool {
        self.trigger_routed_context_menu(source, target, source_kind, pointer_point, None)
    }

    fn trigger_routed_context_menu(
        &mut self,
        source: NodeId,
        target: NodeId,
        source_kind: ChangeSource,
        pointer_point: Option<[f32; 2]>,
        pen: Option<&Arc<PenInput>>,
    ) -> bool {
        if !self.admits_routed_event(source, &EventKind::ContextMenu)
            || !self.admits_routed_event(target, &EventKind::ContextMenu)
            || !self.has_node_event(source, &EventKind::ContextMenu)
        {
            return false;
        }
        let (surface, tx) = self.trigger_origin(source);
        let Some(point) = pointer_point
            .or_else(|| self.resolve_context_anchor(surface.root, target))
            .filter(|point| point.iter().all(|value| value.is_finite()))
        else {
            return false;
        };
        let Some(occupant) = self.occupant_id(source) else {
            return false;
        };
        let seat = self.event_seat();
        let command_context = self
            .capture_command_context(surface.root, seat, Some(target))
            .map(Arc::new);
        self.input.context_menu_revision = self.input.context_menu_revision.wrapping_add(1);
        let slot = self.input.context_menu_revision % self.input.context_menu_sources.len() as u64;
        self.input.context_menu_sources[slot as usize] = Some(source);
        self.note(source, Caps::INPUT);
        self.input.context_points.insert(
            source,
            ContextMenuOpening {
                surface: surface.root,
                occupant,
                revision: self.input.context_menu_revision,
                point,
                context: command_context.clone(),
            },
        );
        if self.queue_authored_event(
            source,
            &EventKind::ContextMenu,
            AuthoredEventInput {
                source_kind,
                seat,
                surface,
                tx,
                point: Some(point),
                command_context: command_context.clone(),
                payload: None,
            },
            pen,
        ) {
            return true;
        }
        let Some(action) = self.event_action(source, &EventKind::ContextMenu) else {
            return false;
        };
        let payload = self
            .input
            .nodes
            .get(source)
            .and_then(|node| node.event_argument.as_deref())
            .cloned();
        self.emit_action(UiAction::Trigger {
            source,
            action,
            payload,
            source_kind,
            seat,
            surface,
            tx,
            point: Some(point),
            command_context,
        });
        true
    }

    /// Resolves a keyboard or accessibility context-menu point at the visible inline-start edge.
    pub fn resolve_context_anchor(&self, surface: NodeId, target: NodeId) -> Option<[f32; 2]> {
        let bounds = self.overlay_anchor_bounds(surface, target)?;
        let inline_start = if self.resolved_layout_direction(target).is_rtl() {
            bounds.x + bounds.width
        } else {
            bounds.x
        };
        Some([inline_start, bounds.y + bounds.height])
    }
    /// Emits a two-way update when the authoring policy accepts the edit.
    #[must_use]
    pub fn edit_bound_value(&mut self, source: NodeId, property: &str, edit: ValueEdit) -> bool {
        let Some(binding) = self.write_binding(source, property) else {
            return false;
        };
        if edit.phase != EditPhase::Cancel && binding.commit != edit.trigger {
            return false;
        }
        self.emit_path_edit(
            source,
            binding.path,
            edit.mode,
            edit.phase,
            edit.source_kind,
        );
        true
    }
    accessors! {
        /// Returns the wrapping activity serial advanced by input dispatch.
        pub fn input_activity(&self) -> u64 = self.input.activity;
        /// Gives a control first claim on activation and pointer gestures over its ancestors.
        pub fn set_control_activation(&mut self, id: NodeId, enabled: bool) -> () = {
            if let Some(node) = self.input_node(id, enabled) && node.owns_activation != enabled {
                node.owns_activation = enabled;
                self.invalidate_auto_hit(id);
            }
            if !enabled { self.prune_input_node(id); }
        };
        /// Includes a controller part in pointer picking when its style ignores only itself.
        /// The override follows the control and preserves a filter on the entire branch.
        pub fn set_control_hit_target(&mut self, id: NodeId, enabled: bool) -> () = {
            if let Some(node) = self.input_node(id, enabled) && node.control_hit_target != enabled {
                node.control_hit_target = enabled;
                self.invalidate_pointer_geometry();
            }
            if !enabled { self.prune_input_node(id); }
        };
        pub(crate) fn control_hit_target(&self, id: NodeId) -> bool =
            self.input.nodes.get(id).is_some_and(|node| node.control_hit_target);
        /// Reserves touch motion for a control's drag before ancestor scrolling.
        pub fn set_touch_drag(&mut self, id: NodeId, enabled: bool) -> () = {
            if let Some(node) = self.input_node(id, enabled) { node.touch_drag = enabled; }
            if !enabled { self.prune_input_node(id); }
        };
        fn owns_activation(&self, id: NodeId) -> bool = self.is_text_input(id) || self.is_text_selectable(id)
            || self.input.nodes.get(id).is_some_and(|node| node.owns_activation);
        pub(crate) fn remove_input_node(&mut self, id: NodeId) -> () = {
            if self.input.root == Some(id) { self.input.root = None; }
            if self.has_gamepad_axis_state() { self.clear_gamepad_axes(id); }
            self.input.pointer_positions.retain(|pointer| pointer.root != id);
            self.input.gestures.remove_node(id);
            self.input.ime.remove_node(id);
            self.remove_tooltip(id);
            self.input.context_points.remove(id);
            self.retire_keymap_node(id);
            self.remove_wheel_scroll_target(id);
            self.input.nodes.remove(id);
            self.input.device_projections.remove(id);
            self.input.control_pointer_focus.remove(id);
            self.input.control_focus_modes.remove(id);
            self.retire_authored_input(id);
            self.input.drag_sources.remove(&id);
            self.input.drop_targets.remove(&id);
            self.input.spring_load_targets.remove(&id);
            self.invalidate_drop_destination(id);
        };
    }
    /// The device observed on this live presenting surface for the selected seat.
    pub fn input_device_on(&self, surface: NodeId, seat: SeatId) -> ActiveInputDevice {
        self.input
            .device_projections
            .get(surface)
            .and_then(|entries| entries.iter().find(|(id, _)| *id == seat))
            .map_or_else(ActiveInputDevice::default, |(_, device)| *device)
    }

    /// Retires a disconnected seat's input, focus, and owned layer state.
    /// Advances the seat generation so deferred deliveries can detect the retired session.
    pub fn retire_input_seat(&mut self, seat: SeatId) {
        self.cancel_text_sessions_for_seat(seat);
        self.retire_text_proposals(seat);
        self.retire_ime_seat(seat);
        let generation = self.input.seat_generations.entry(seat).or_default();
        *generation = generation.wrapping_add(1);
        self.clear_seat_pointer_hovers(seat);
        self.retire_seat_pointers(seat);
        self.retire_seat_scroll(seat);
        self.input.gestures.forget_seat_modifiers(seat);
        self.input.pointer_drift.remove(&seat);
        self.input.pointer_seats.retain(|_, owner| *owner != seat);
        self.scope_tree.forget_seat(seat);
        self.forget_gamepad_axes(seat);
        self.retire_keymap_seat(seat);
        self.clear_space_press_where(|_, _, press_seat, _| press_seat.seat == seat);
        self.retire_focus_seat(seat);
        self.retire_seat_layers(seat);
        for (_, entries) in &mut self.input.device_projections {
            entries.retain(|(id, _)| *id != seat);
        }
    }

    pub(crate) fn current_input_seat(&self) -> Option<SeatId> {
        self.input.action_origin.map(|origin| origin.seat)
    }

    /// Returns the seat's retirement serial, initially zero.
    pub fn input_seat_generation(&self, seat: SeatId) -> u64 {
        self.input
            .seat_generations
            .get(&seat)
            .copied()
            .unwrap_or_default()
    }

    /// Captures a seat together with its current retirement generation.
    pub fn seat_stamp(&self, seat: SeatId) -> SeatStamp {
        SeatStamp {
            seat,
            generation: self.input_seat_generation(seat),
        }
    }

    /// Returns whether a captured [`SeatStamp`] still belongs to the live seat generation.
    pub fn is_seat_stamp_live(&self, stamp: SeatStamp) -> bool {
        self.input_seat_generation(stamp.seat) == stamp.generation
    }

    fn switch_device(&mut self, seat: SeatId, device: ActiveInputDevice) {
        self.switch_device_with_focus(seat, device, false);
    }

    fn switch_device_with_focus(
        &mut self,
        seat: SeatId,
        device: ActiveInputDevice,
        preserve_focus_visible: bool,
    ) {
        if let Some(ActionOrigin { surface, .. }) = self.input.action_origin
            && self.kind(surface).is_some()
            && let Some(entry) = self.input.device_projections.entry(surface)
        {
            self.links[surface].note(Caps::INPUT);
            let entries = entry.or_default();
            if let Some((_, current)) = entries.iter_mut().find(|(id, _)| *id == seat) {
                *current = device;
            } else {
                entries.push((seat, device));
            }
        }
        if seat == SeatId::PRIMARY {
            self.input.activity = crate::tree::next_identity();
        }
        let now = self.input_clock().now();
        if device != self.active_input_device_for_seat(seat) || device == ActiveInputDevice::Gamepad
        {
            self.input.pointer_drift.entry(seat).or_default().reset(now);
        }
        if self.set_seat_device(seat, device, preserve_focus_visible) {
            self.clear_seat_pointer_hovers(seat);
            if device != ActiveInputDevice::Gamepad {
                self.cancel_gamepad_hold(seat);
            }
        }
    }

    accessors! {
        fn routed_ancestors(&self, root: NodeId, target: NodeId) -> impl Iterator<Item = NodeId> + '_ =
            successors(Some(target), move |&id| if id == root { None } else { self.route_parent(id) });
        fn route(&self, root: NodeId, target: NodeId, path: &mut InputPath) -> () =
            path.extend(self.routed_ancestors(root, target));
        fn disabled_in(&self, path: &[NodeId]) -> Option<NodeId> =
            path.iter().copied().find(|&id| self.locally_disabled(id));
        pub(crate) fn interactive_viewport(&self, id: NodeId) -> bool =
            matches!(self.kind(id), Some(NodeKind::Viewport { interactive: true, .. }));
        fn blur_pointer_focus(&mut self, root: NodeId, pointer_target: Option<NodeId>) -> () = {
            let seat = self.event_seat();
            if self.focused_for_seat(seat).is_some_and(|id| self.can_interact_for_seat(root, seat, id, Interaction::Pointer)) {
                self.blur_for_pointer_hit(root, seat, pointer_target);
            } else if self.focused_for_seat(seat).is_none() {
                self.cancel_parked_logical_focus_on_pointer_blur(root, seat);
            }
        };
        fn activation_owner(&self, path: &[NodeId]) -> Option<NodeId> = path.iter().copied()
            .find(|&id| self.owns_activation(id) || self.has_node_event(id, &EventKind::Click)
                || self.has_node_event(id, &EventKind::DoubleClick));
    }

    fn bubble<const TRACE: bool>(
        &mut self,
        path: &[NodeId],
        event: &EventKind,
        source: ChangeSource,
        pen: Option<&Arc<PenInput>>,
    ) -> bool {
        let seat = self.event_seat();
        let handler = path
            .iter()
            .copied()
            .find(|&id| self.trigger_routed(id, event, source, seat, pen));
        if TRACE && let Some(handler) = handler {
            self.trace_handler(handler);
        }
        handler.is_some()
    }

    fn activate(
        &mut self,
        root: NodeId,
        path: &[NodeId],
        source: ChangeSource,
        seat: SeatId,
        point: [f32; 2],
        pen: Option<&Arc<PenInput>>,
    ) -> bool {
        let owner = self.activation_owner(path);
        self.input.activation = owner.or(path.first().copied());
        let editing = self.input.activation.is_some_and(|id| {
            self.focused_for_seat(seat) == Some(id) && self.focus_text_for_seat(root, seat, id)
        });
        let cue = path
            .iter()
            .any(|&id| self.emit_cue(id, CueTrigger::Click, source, seat, point));
        owner.is_some_and(|id| {
            self.trigger_routed(id, &EventKind::Click, source, seat, pen)
                || self.owns_activation(id)
        }) || cue
            || editing
    }
    /// Routes one surface-local input with the caller's current hit and drop policies.
    #[must_use]
    pub fn dispatch(
        &mut self,
        root: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.dispatch_with_pointer_options(root, event, options, PointerDispatchOptions::default())
    }

    /// Routes an input with physical pointer identity and pre-seal gesture collection.
    #[must_use]
    pub fn dispatch_with_pointer_options(
        &mut self,
        root: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
        pointer: PointerDispatchOptions<'_>,
    ) -> InputResponse {
        let sample = event.into();
        let context = self.input_context(
            root,
            &sample.event,
            pointer.device.unwrap_or_default(),
            options.hit_filter,
        );
        self.dispatch_input_with_options(context, sample, options, pointer.collect_gestures, None)
    }

    /// Routes an adapter-stamped press through ordinary input and gesture collection.
    #[must_use]
    pub fn dispatch_with_pointer_sequence(
        &mut self,
        root: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
        pointer: PointerDispatchOptions<'_>,
        key: PointerSequenceKey,
    ) -> InputResponse {
        let sample = event.into();
        let context = self.input_context(root, &sample.event, key.device, options.hit_filter);
        self.dispatch_input_with_options(
            context,
            sample,
            options,
            pointer.collect_gestures,
            Some(key),
        )
    }

    /// Routes a sample using the same context used by controller preprocessing.
    /// The context must be resolved for this event and any adapter-issued press key.
    #[must_use]
    pub fn dispatch_input_with_context<'a>(
        &mut self,
        context: InputContext<'_>,
        sample: InputSample,
        drop_allowed: Option<&DropAllowed<'_>>,
        collect_gestures: Option<&'a mut GestureCollection<'a>>,
        key: Option<PointerSequenceKey>,
    ) -> InputResponse {
        self.dispatch_input_with_options(
            context,
            sample,
            DispatchOptions {
                drop_allowed,
                ..Default::default()
            },
            collect_gestures,
            key,
        )
    }

    /// Routes a preclassified sample using the context's hit filter and the supplied drop policies.
    #[must_use]
    pub fn dispatch_input_with_options<'a>(
        &mut self,
        context: InputContext<'_>,
        sample: InputSample,
        options: DispatchOptions<'_>,
        collect_gestures: Option<&'a mut GestureCollection<'a>>,
        key: Option<PointerSequenceKey>,
    ) -> InputResponse {
        let InputContext {
            surface,
            seat,
            device,
            hit_filter,
        } = context;
        self.input.keymap_claimed = false;
        if key.is_some_and(|key| {
            key.device != device || !self.accepts_pointer_sequence(surface, &sample.event, key)
        }) || self.suppress_emulated_input(&sample.event, sample.origin)
        {
            self.start_number_wheel_dispatch();
            let mut response = suppressed_input();
            response.pointer_device = device;
            return self.finish_input_dispatch(surface, seat, response);
        }
        self.dispatch_classified_input_with(
            context,
            sample.event,
            InputFilters {
                files: options.files,
                drop: options.drop_allowed,
                hit: hit_filter,
                hover: HoverTracking::Surface,
                pointer: PointerDispatchOptions {
                    device: Some(device),
                    collect_gestures,
                },
                press: key,
            },
        )
    }

    /// Resolves the routing identity for a sample before input or controller preprocessing.
    pub fn input_context<'a>(
        &self,
        surface: NodeId,
        event: &InputEvent,
        device: InputDeviceId,
        hit_filter: Option<&'a HitFilter<'a>>,
    ) -> InputContext<'a> {
        InputContext {
            surface,
            seat: self.seat_for_input(event, device),
            device,
            hit_filter,
        }
    }

    /// Resolves an event's seat with the same physical-device mapping as dispatch.
    /// Callers capturing pre-dispatch state should supply the device they will dispatch with.
    pub fn seat_for_input(&self, event: &InputEvent, device: InputDeviceId) -> SeatId {
        if let Some(seat) = event.explicit_seat() {
            return seat;
        }
        if event.pointer_id().is_some()
            || device != InputDeviceId::DEFAULT
                && matches!(
                    event,
                    InputEvent::KeyDown { .. }
                        | InputEvent::KeyUp { .. }
                        | InputEvent::ImePreedit { .. }
                        | InputEvent::TextCommit(_)
                )
        {
            return self.pointer_device_seat(device);
        }
        SeatId::PRIMARY
    }

    pub(crate) fn end_input_frame(&mut self) {
        let now = self.input_time();
        self.input.ime.next_frame(now);
    }

    fn dispatch_classified_input(
        &mut self,
        root: NodeId,
        event: InputEvent,
        options: DispatchOptions<'_>,
        hover: HoverTracking,
    ) -> InputResponse {
        let context = self.input_context(root, &event, InputDeviceId::DEFAULT, options.hit_filter);
        self.dispatch_classified_input_with(
            context,
            event,
            InputFilters {
                files: options.files,
                drop: options.drop_allowed,
                hit: context.hit_filter,
                hover,
                pointer: PointerDispatchOptions::default(),
                press: None,
            },
        )
    }

    fn dispatch_classified_input_with(
        &mut self,
        context: InputContext<'_>,
        event: InputEvent,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        // A dismissed owner can hand off its press only before the next routed input.
        for press in &mut self.input.buttons {
            if matches!(press.state, ButtonState::Reclaimable { .. }) {
                press.state = ButtonState::Suppressed;
            }
        }
        let InputContext {
            surface: root,
            seat,
            device,
            hit_filter,
        } = context;
        self.start_number_wheel_dispatch();
        if let InputEvent::KeyedScrollCancel { mut sample, .. } = event {
            sample.phase = ScrollPhase::Cancelled;
            sample.delta = [0.0; 2];
            return self.dispatch_scroll_sample_with_options(
                root,
                sample,
                Modifiers::default(),
                DispatchOptions {
                    files: filters.files,
                    drop_allowed: filters.drop,
                    hit_filter,
                },
            );
        }
        self.reap_mount_interaction_scopes();
        self.reap_portals();
        if event.pointer_id().is_none() {
            self.note_seat_surface(root, seat);
        }
        let previous_device = self.set_wheel_device(device);
        let pointer = event.pointer_id().map(|id| (device, id));
        let mut response = self.with_action_origin(root, seat, pointer, |tree| {
            if tree.is_routing_trace_enabled(root)
                && let Some(kind) = RoutingEvent::of(&event)
            {
                return tree.trace_dispatch(root, kind, seat, |tree| {
                    tree.route_input::<true>(root, event, filters)
                });
            }
            tree.route_input::<false>(root, event, filters)
        });
        self.set_wheel_device(previous_device);
        response.pointer_device = device;
        self.finish_input_dispatch(root, seat, response)
    }

    pub(crate) fn finish_input_dispatch(
        &mut self,
        root: NodeId,
        seat: SeatId,
        mut response: InputResponse,
    ) -> InputResponse {
        self.finish_number_wheel_dispatch();
        response.seat = seat;
        if response.verdict == InputRoutingVerdict::PassToEngine && response.consumed {
            response.verdict = InputRoutingVerdict::ConsumedByUi;
        }
        self.input.keymap.last_routing_verdict = Some((root, seat, response.verdict));
        self.record_diagnostic(crate::FrameDiagnosticRecord::RoutingVerdict {
            surface_root: root,
            seat,
            verdict: response.verdict,
        });
        response
    }

    fn route_input<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: InputEvent,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        self.refresh_hit_bands();
        let hit_filter = filters.hit;
        let device = filters.pointer.device.unwrap_or_default();
        self.track_observation(|stats| stats.input_events += 1);
        let seat = self.event_seat();
        let primary = seat == SeatId::PRIMARY;
        let physical_pointer = event.pointer_id().is_some();
        self.note(root, Caps::INPUT);
        if primary {
            self.input.root = self.kind(root).is_some().then_some(root);
        }
        self.sync_focus_surface(root, seat);
        self.input.activation = None;
        self.input.control_key = None;
        self.input.navigation = None;
        self.input.shortcut_availability = None;
        self.reconcile_active_pointer_hover();
        self.refresh_affines();
        let mut path = std::mem::take(&mut self.input.ancestor_path);
        path.clear();
        let pointer = event.pointer();
        let has_pointer = pointer.is_some();
        let window_blurred = matches!(event, InputEvent::WindowFocus(false));
        let window_refocused =
            matches!(event, InputEvent::WindowFocus(true)) && !self.window_has_focus(root);
        let pressed_pointer = pointer.and_then(|pointer| {
            matches!(pointer.phase, PointerPhase::Down(_)).then_some(pointer.id)
        });
        let keyboard = matches!(event, InputEvent::KeyDown { .. });
        let previous_focus = self.focused_for_seat(seat);
        let cancel_tooltip = pressed_pointer.is_some()
            || event.scroll_delta().is_some()
            || matches!(
                event,
                InputEvent::ExternalFileHover { .. }
                    | InputEvent::ExternalFileDrop { .. }
                    | InputEvent::KeyDown { .. }
                    | InputEvent::GamepadButton { pressed: true, .. }
                    | InputEvent::Cancel { .. }
            );
        if pressed_pointer.is_some() {
            self.finish_ime_key_sequence_for_seat(root, seat);
        }
        let mut response = if let Some(pointer) = pointer {
            self.pointer::<TRACE>(root, pointer, &mut path, filters)
        } else if let (InputEvent::PointerCancel { .. }, Some(press)) = (&event, filters.press) {
            self.cancel_dispatched_press(root, press)
        } else {
            match event {
                InputEvent::PointerCancel { id } => {
                    self.forget_pointer_in_for_device(root, device, id);
                    let scrolled = self.cancel_smooth_wheel(root, id);
                    let cancelled = self.cancel_sequences_where(|tree, _, sequence| {
                        !tree.is_dispatched_sequence(sequence)
                            && sequence.surface == root
                            && sequence.key.device == device
                            && sequence.key.pointer == id
                    }) != 0;
                    if self.pointer_owned_elsewhere_for(root, device, id)
                        || self.input.buttons.iter().any(|press| {
                            press.device == device
                                && press.key.0 == id
                                && press.state != ButtonState::AwaitRelease
                                && press.surface.is_some_and(|surface| surface != root)
                        })
                    {
                        InputResponse::routed(None, scrolled || cancelled)
                            .with_verdict(InputRoutingVerdict::CleanupOnly)
                    } else {
                        self.break_pointer_clicks(root, device, id, None);
                        let mut response =
                            self.cancel_pointer_for(device, id, ChangeReason::CaptureLost);
                        self.release_buttons_for(device, id);
                        response.consumed |= scrolled || cancelled;
                        response.with_verdict(InputRoutingVerdict::CleanupOnly)
                    }
                }
                InputEvent::PointerLeave { id } => {
                    let ui_hover = self
                        .pointer_hit_in_for_device(root, device, id)
                        .is_some_and(|target| {
                            self.input_route_policy_for_seat(
                                root,
                                self.pointer_device_seat(device),
                                target,
                            ) != crate::InputRoutePolicy::EngineOnly
                        });
                    let mut cleared = false;
                    for index in 0..self.input.captures.len() {
                        let capture = &mut self.input.captures[index].route;
                        if capture.surface != root
                            || capture.spec.id != id
                            || capture.device != device
                        {
                            continue;
                        }
                        capture.point = None;
                        let capture = *capture;
                        self.retire_edge_scroll_capture(capture);
                        self.refresh_press_path(capture);
                        cleared = true;
                    }
                    self.forget_pointer_in_for_device(root, device, id);
                    cleared |= self.leave_transfer_pointer(root, device, id);
                    InputResponse::default().with_verdict(if cleared {
                        InputRoutingVerdict::CleanupOnly
                    } else if ui_hover && self.pointer_hit_in_for_device(root, device, id).is_none()
                    {
                        InputRoutingVerdict::ControlDefault
                    } else {
                        InputRoutingVerdict::PassToEngine
                    })
                }
                InputEvent::ExternalFileHover {
                    paths,
                    point: [x, y],
                } => self.hover_external_files(root, [x, y], &paths, filters.files, filters.hit),
                InputEvent::ExternalFileDrop {
                    paths,
                    point: [x, y],
                } => self.drop_external_files(root, [x, y], paths, filters.files, filters.hit),
                InputEvent::ExternalFileLeave => self.leave_external_files(root),
                InputEvent::GamepadAxis { seat, axis, value } => {
                    self.route_gamepad_axis(root, seat, axis, value)
                }
                InputEvent::GamepadNavigationHold { seat, direction } => {
                    self.route_gamepad_hold(root, seat, direction)
                }
                event => self.dispatch_keys::<TRACE>(root, event, &mut path, hit_filter, device),
            }
        };
        self.input.ancestor_path = path;
        if let Some(filter) = hit_filter {
            self.reconcile_pointer_hover_with_hit_filter(root, Some(filter));
        } else {
            self.reconcile_active_pointer_hover();
        }
        if window_refocused {
            self.suppress_restored_tooltips(root);
        } else if cancel_tooltip && !response.ime_owned {
            let new_focus = self
                .focused_for_seat(seat)
                .filter(|&id| keyboard && Some(id) != previous_focus);
            if !pressed_pointer.is_some_and(|pointer| {
                self.interactive_tooltip_contains_press(
                    root,
                    device,
                    pointer,
                    seat,
                    response.target,
                )
            }) {
                self.cancel_tooltip_for_target(
                    root,
                    response.target.or(previous_focus),
                    new_focus,
                    seat,
                );
            }
            if new_focus.is_some() {
                let _ = self.tick_tooltips(root, 0.0);
            }
        } else if !window_blurred && (has_pointer || self.has_tooltip_work()) {
            let _ = self.tick_tooltips(root, 0.0);
        }
        if primary || physical_pointer {
            response.pointer_lock = self.take_pointer_lock_request();
        }
        response
    }
}

fn suppressed_input() -> InputResponse {
    InputResponse {
        verdict: InputRoutingVerdict::CleanupOnly,
        consumed: true,
        suppressed: true,
        ..InputResponse::default()
    }
}

impl TransactionId {
    /// Allocates an ID for a controller transaction that spans multiple input events.
    pub fn allocate() -> Self {
        Self(crate::tree::next_identity())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, NodeStyle};

    #[test]
    fn clearing_input_configuration_releases_the_last_sparse_entry() {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_key_context(node, None);
        tree.set_control_keys(node, ControlKeys::empty());
        assert!(tree.input.nodes.get(node).is_none());

        tree.set_key_context(node, Some(ContextTag("panel".into())));
        tree.set_control_keys(node, ControlKeys::EDGES);
        tree.set_key_context(node, None);
        assert!(tree.has_control_keys(node));
        tree.set_control_keys(node, ControlKeys::empty());
        assert!(tree.input.nodes.get(node).is_none());

        tree.set_key_context(node, Some(ContextTag("panel".into())));
        assert!(tree.key_context(node).is_some());
        tree.set_key_context(node, None);
        assert!(tree.key_context(node).is_none());
        assert!(tree.input.nodes.get(node).is_none());
    }
}
