use fret_a11y::accesskit::Action;
use fret_core::{
    InputEvent, KeyCode, KeyStroke, NavDirection, NodeId, PointerButton, PointerId, SeatId,
    input::PointerPhase,
};

use super::{activate, confirm, focus, key, navigate, pointer, press, release};
use crate::matrix::{MatrixSession, Modality, StepError};

pub(in crate::matrix) struct RadialDriver {
    pub root: &'static str,
    pub item: &'static str,
}

impl RadialDriver {
    pub fn aim(
        &self,
        session: &mut MatrixSession<'_>,
    ) -> Result<Option<(PointerId, [f32; 2])>, StepError> {
        if let Some(pointer) = pointer(session.modality()) {
            let origin = press(session, self.root, pointer)?;
            let end = [origin[0] + 48.0, origin[1]];
            session.dispatch(
                "aim at east sector",
                PointerPhase::Move([48.0, 0.0]).at(pointer, end),
            )?;
            return Ok(Some((pointer, end)));
        }
        focus(session, self.root)?;
        match session.modality() {
            Modality::Keyboard => key(session, KeyCode::Arrow(NavDirection::Right))?,
            Modality::Gamepad(seat) => navigate(session, seat, NavDirection::Right)?,
            _ => (),
        }
        Ok(None)
    }

    pub fn select(
        &self,
        session: &mut MatrixSession<'_>,
        contact: Option<(PointerId, [f32; 2])>,
    ) -> Result<(), StepError> {
        if let Some((pointer, point)) = contact {
            return release(session, self.root, pointer, point);
        }
        match session.modality() {
            Modality::Keyboard => key(session, KeyCode::Enter),
            Modality::AccessKit => session.accesskit_action(
                "select east sector",
                session.node(self.item)?,
                Action::Click,
                None,
            ),
            modality => confirm(session, modality.seat()),
        }
    }
}

/// Sends input to either seat using the same gamepad routing as a single-seat session.
#[derive(Clone, Copy, Debug)]
pub struct MultiSeatDriver {
    primary: SeatId,
    secondary: SeatId,
}

impl MultiSeatDriver {
    /// Routes gamepad input for the specified pair of seats.
    pub fn new(primary: SeatId, secondary: SeatId) -> Self {
        Self { primary, secondary }
    }

    /// First independent gamepad input seat.
    pub fn primary(&self) -> SeatId {
        self.primary
    }

    /// Second independent gamepad input seat.
    pub fn secondary(&self) -> SeatId {
        self.secondary
    }

    /// Extracts the two seat IDs from a multi-seat session.
    pub fn for_session(session: &MatrixSession<'_>) -> Result<Self, StepError> {
        if let Modality::MultiSeat { primary, secondary } = session.modality() {
            Ok(Self::new(primary, secondary))
        } else {
            Err(StepError::contract(
                "seat focus contract requires MultiSeat input",
            ))
        }
    }

    /// Sends a directional navigation command for one seat.
    pub fn navigate(
        self,
        session: &mut MatrixSession<'_>,
        seat: SeatId,
        direction: NavDirection,
    ) -> Result<(), StepError> {
        navigate(session, seat, direction)
    }

    /// Sends a gamepad confirmation for one seat.
    pub fn confirm(self, session: &mut MatrixSession<'_>, seat: SeatId) -> Result<(), StepError> {
        confirm(session, seat)
    }

    /// Returns focused nodes in primary, secondary order.
    pub fn focus(self, session: &MatrixSession<'_>) -> [Option<NodeId>; 2] {
        [self.primary, self.secondary].map(|seat| session.tester().tree.focused_for_seat(seat))
    }
}

/// Drives unified `slot_transfer` pickup, move, and drop across pointer, keyboard, and gamepad.
#[derive(Clone, Copy, Debug)]
pub struct SlotTransferDriver<'a> {
    source: &'a str,
    dest: &'a str,
}

impl<'a> SlotTransferDriver<'a> {
    /// Creates a driver for the specified fixture endpoints.
    pub fn new(source: &'a str, dest: &'a str) -> Self {
        Self { source, dest }
    }

    /// Inventory endpoint to pick up from.
    pub fn source(&self) -> &'a str {
        self.source
    }

    /// Inventory endpoint receiving the transfer.
    pub fn dest(&self) -> &'a str {
        self.dest
    }

    /// Starts pickup using the active input route.
    pub fn begin_transfer(
        self,
        session: &mut MatrixSession<'_>,
    ) -> Result<Option<(PointerId, [f32; 2])>, StepError> {
        let modality = session.modality();
        if let Some(pointer) = pointer(modality) {
            let _ = press(session, self.source, pointer)?;
            let dest = session.node(self.dest)?;
            let bounds = session
                .tester()
                .tree
                .visual_bounds(dest)
                .ok_or_else(|| StepError::contract("transfer destination has no bounds"))?;
            let point = [
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            ];
            session.dispatch(
                "drag over destination slot",
                PointerPhase::Move([12.0, 0.0]).at(pointer, point),
            )?;
            Ok(Some((pointer, point)))
        } else {
            focus(session, self.source)?;
            if modality == Modality::Keyboard {
                key(session, KeyCode::Enter)?;
            } else {
                confirm(session, modality.seat())?;
            }
            Ok(None)
        }
    }

    /// Finishes the transfer at the destination slot.
    pub fn complete_transfer(
        self,
        session: &mut MatrixSession<'_>,
        drag: Option<(PointerId, [f32; 2])>,
    ) -> Result<(), StepError> {
        if let Some((pointer, point)) = drag {
            return release(session, self.dest, pointer, point);
        }
        let modality = session.modality();
        if modality == Modality::Keyboard {
            key(session, KeyCode::Arrow(NavDirection::Right))?;
            key(session, KeyCode::Enter)
        } else {
            navigate(session, modality.seat(), NavDirection::Right)?;
            confirm(session, modality.seat())
        }
    }
}

/// Drives `input_capture` arming and chord/button/gamepad capture interception.
#[derive(Clone, Copy, Debug)]
pub struct InputCaptureDriver<'a> {
    trigger: &'a str,
}

impl<'a> InputCaptureDriver<'a> {
    /// Creates a driver for the specified fixture endpoint.
    pub fn new(trigger: &'a str) -> Self {
        Self { trigger }
    }

    /// Endpoint that arms input capture.
    pub fn trigger(&self) -> &'a str {
        self.trigger
    }

    /// Activates the control to begin listening for a binding.
    pub fn arm(self, session: &mut MatrixSession<'_>) -> Result<(), StepError> {
        activate(session, self.trigger)
    }

    /// Sends a modality-specific binding and returns its expected spelling.
    pub fn send_binding(self, session: &mut MatrixSession<'_>) -> Result<&'static str, StepError> {
        match session.modality() {
            Modality::Mouse | Modality::Touch => {
                let target = session.node(self.trigger)?;
                let bounds = session
                    .tester()
                    .tree
                    .visual_bounds(target)
                    .ok_or_else(|| StepError::contract("capture trigger has no bounds"))?;
                let point = [
                    bounds.x + bounds.width * 0.5,
                    bounds.y + bounds.height * 0.5,
                ];
                let pointer = pointer(session.modality()).unwrap_or(PointerId::Mouse);
                session.dispatch(
                    "capture secondary button",
                    PointerPhase::Down(PointerButton::Secondary).at(pointer, point),
                )?;
                session.dispatch(
                    "release secondary button",
                    PointerPhase::Up(PointerButton::Secondary).at(pointer, point),
                )?;
                Ok("Mouse(Secondary)")
            }
            Modality::Keyboard => {
                let stroke = KeyStroke::logical(KeyCode::Character("k".into()), Default::default());
                session.dispatch(
                    "capture key K",
                    InputEvent::KeyDown {
                        stroke: stroke.clone(),
                        repeat: false,
                    },
                )?;
                session.dispatch("release key K", InputEvent::KeyUp { stroke })?;
                Ok("Key(K)")
            }
            modality => {
                navigate(session, modality.seat(), NavDirection::Right)?;
                Ok("Nav(Right)")
            }
        }
    }
}

/// Drives `typewriter` fast-complete and dialogue advance across modalities.
#[derive(Clone, Copy, Debug)]
pub struct TypewriterDriver<'a> {
    advance: &'a str,
}

impl<'a> TypewriterDriver<'a> {
    /// Creates a driver for the specified fixture endpoint.
    pub fn new(advance: &'a str) -> Self {
        Self { advance }
    }

    /// Endpoint for fast completion or dialogue advance.
    pub fn advance(&self) -> &'a str {
        self.advance
    }

    /// Activates the typewriter’s advance control.
    pub fn trigger(self, session: &mut MatrixSession<'_>) -> Result<(), StepError> {
        activate(session, self.advance)
    }
}
