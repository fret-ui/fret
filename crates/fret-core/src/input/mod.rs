//! Host-agnostic input events, change provenance, `UiAction` queue, and 3D raycast projection.

mod actions;
pub mod arena;
mod capture;
mod clipboard;
mod commands;
mod control;
mod dispatch;
mod drag;
pub mod edge_scroll;
mod edits;
mod events;
mod files;
mod gamepad;
mod gestures;
mod hit;
mod hover;
mod keyboard;
mod keymap;
mod keys;
pub mod lease;
mod node_config;
mod pen;
mod pointer;
mod submenu;
mod trace;
mod types;
mod world;

pub use crate::behaviors::RoutingVerdict as InputRoutingVerdict;
pub use actions::{
    ActionInterner, CommitPolicy, CueSpec, CueTrigger, DragEffect, DragPayload, DropAllowed,
    DropDestination, DropTarget, DropZone, DropZones, EditMode, EditPhase, HapticKind, UiAction,
    UiCue, ValueEdit, WriteBinding,
};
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
pub use dispatch::{
    DispatchOptions, GestureCollection, InputContext, InputResponse, PointerDispatchOptions,
};
pub use drag::{
    ActiveTransferDrag, DragHandles, DragPreview, DragPreviewContent, DragSession, DropReceipt,
    ExternalDropHandoff, ExternalDropOutcome, SpringLoad, SpringLoadEvent, TransferDropValidator,
};
pub use edge_scroll::{
    CaptureEdgeScrollOverride, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED, edge_scroll_velocity,
};
#[doc(hidden)]
pub use edits::PublishedInput;
pub use edits::{
    AuthoredActionStamp, AuthoredEvent, AuthoredEventInput, AuthoredInputRoute, CompletionStamps,
    EditReceiptDependency, InputRoleBinding,
};
pub use events::{EventKind, InputEvent, InputSample, PointerPhase};
pub use files::{ExternalDragOffer, FileMetadata};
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
pub use types::{
    ActionId, ActiveInputDevice, ChangeReason, ChangeSource, ContextTag, CueId, CursorIcon,
    DragKindId, GestureSlop, InputDeviceId, InputOrigin, KeyStroke, LockOwner, Modifiers,
    NavDirection, PhysicalSequenceId, PointerButton, PointerCapture, PointerId, PointerLockCursor,
    ScrollPhase, ScrollSample, ScrollSessionState, ScrollSourceId, ScrollWriteLease, SeatId,
    SeatStamp, SurfaceOrigin, TouchAction, TransactionId,
};
pub use world::{
    CylinderFacing, OverlayHostScope, PointerVerdict, Ray3, WorldPointerRouter, WorldPointerTarget,
    WorldUiCylinder, WorldUiFace, WorldUiGeometry, WorldUiHit, WorldUiPanel, WorldUiQuad,
    WorldUiSurface, ray_depth_occluded,
};

use std::sync::Arc;

use rustc_hash::FxHashMap;
use slotmap::SparseSecondaryMap;
use smallvec::SmallVec;

use actions::DropHit;
use dispatch::{
    ActionOrigin, HoverTracking, InputFilters, ReconcileScope, ReleasedPointerCapture,
    suppressed_input,
};
use events::PointerInput;
use node_config::{ContextMenuOpening, NodeInput};

use crate::{NodeId, tree::records};

type InputPath = SmallVec<[NodeId; 16]>;

records! {
    #[derive(Clone, Copy)]
    struct Press { point: [f32; 2], owner: NodeId, count: u8, modifiers: Modifiers }
    #[derive(Clone, Copy)]
    struct Capture { spec: PointerCapture, device: InputDeviceId, sequence: PhysicalSequenceId, seat: SeatStamp, surface: NodeId, press: Option<Press>, visual_press: Option<crate::OccupantId>, touch_scroll: Option<capture::TouchScroll>, mode: CaptureMode, lock_cursor: PointerLockCursor, point: Option<[f32; 2]>, token: Option<TransactionId>, edge_scroll: Option<edge_scroll::ResolvedCaptureEdgeScroll> }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CaptureMode { Pointer, ExplicitPointer, ControllerPointer, BoundEdit, ControllerEdit, GestureEdit(GestureId, ArenaCandidateId) }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ButtonState { Held, Suppressed, Reclaimable { token: TransactionId, visual_press: Option<crate::OccupantId> }, AwaitRelease, }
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

fn take_by<A: smallvec::Array>(
    values: &mut SmallVec<A>,
    test: impl FnMut(&A::Item) -> bool,
) -> Option<A::Item> {
    let index = values.iter().position(test)?;
    Some(values.swap_remove(index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, NodeStyle, UiTree};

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
