use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use super::{KeyCode, PhysicalKey};
use crate::{
    NodeId, TreeId,
    tree::{accessors, records},
};

records! {
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash, Default)]
    /// Interned action identifier scoped to an [`ActionInterner`](super::ActionInterner).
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
        /// Seat retirement generation captured from
        /// [`UiTree::input_seat_generation`](crate::UiTree::input_seat_generation).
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
        pub(super) SmolStr
    );
    #[derive(Clone, PartialEq, Serialize, Deserialize, Copy, Eq, Hash)]
    /// Token used to match a drag payload to accepting targets.
    pub struct DragKindId(
        /// Host-defined kind number, with reserved values for built-in transfers.
        pub u32
    );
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
    #[derive(Clone, PartialEq, Eq, Hash)]
    /// Name used by the host to resolve a feedback cue.
    pub struct CueId(
        /// Cue name shared by the authoring asset and presenter.
        pub SmolStr
    );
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
        owner: super::OwnerStamp,
    }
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

impl ScrollWriteLease {
    /// Records exclusive ownership after the axis has been acquired.
    pub(crate) fn new(node: NodeId, axis: u8, owner: super::OwnerStamp) -> Self {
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
    pub fn owner(&self) -> super::OwnerStamp {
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

impl Default for GestureSlop {
    fn default() -> Self {
        Self {
            mouse: 4.0,
            touch: 8.0,
        }
    }
}

impl PhysicalSequenceId {
    pub(super) const SYNTHETIC_START: u64 = 1 << 63;
    pub(super) fn is_synthetic(self) -> bool {
        self.0 >= Self::SYNTHETIC_START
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

impl SeatId {
    /// The seat for the system pointer, keyboard, IME, and accessibility focus.
    pub const PRIMARY: Self = Self(0);
}

impl TransactionId {
    /// Allocates an ID for a controller transaction that spans multiple input events.
    pub fn allocate() -> Self {
        Self(crate::tree::next_identity())
    }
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

    pub(super) fn pan_axes(self) -> [bool; 2] {
        match self {
            Self::Auto | Self::Manipulation => [true, true],
            Self::None => [false, false],
            Self::PanX => [true, false],
            Self::PanY => [false, true],
        }
    }
}
