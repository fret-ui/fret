use std::{path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use super::{
    ActiveInputDevice, GamepadAxis, InputOrigin, KeyCode, KeyStroke, Modifiers, NavDirection,
    PenInput, PointerButton, PointerId, ScrollPhase, ScrollSample, SeatId,
};
use crate::{Utf16Range, tree::records};

records! {
    #[derive(Clone, PartialEq)]
    /// Event paired with the adapter's delivery provenance.
    pub struct InputSample {
        pub(super) event: InputEvent,
        pub(super) origin: InputOrigin,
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

impl From<InputEvent> for InputSample {
    fn from(event: InputEvent) -> Self {
        event.with_origin(InputOrigin::Real)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PointerInput<'a> {
    pub(super) id: PointerId,
    pub(super) point: [f32; 2],
    pub(super) phase: PointerPhase,
    pub(super) pen: Option<&'a Arc<PenInput>>,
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
            pub(super) fn event(self) -> EventKind {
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

            pub(super) fn pointer(&self) -> Option<PointerInput<'_>> {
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
    /// Wraps the event with explicit provenance before dispatch.
    #[must_use]
    pub fn with_origin(self, origin: InputOrigin) -> InputSample {
        InputSample::new(self, origin)
    }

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
    /// Use [`UiTree::seat_for_input`](crate::UiTree::seat_for_input) to resolve the effective seat
    /// for arbitrary events.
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
