//! Batched host input decoding and atomic pre-validation.

use std::mem;

use fret_core::{
    ActiveInputDevice, InputEvent, Modifiers, NavDirection, PointerButton, PointerId, SeatId,
    input::PointerPhase,
};

use crate::{abi::*, no_chain, sync::FretTapeRange};

pub const FRET_INPUT_POINTER: u32 = 1;
pub const FRET_INPUT_WHEEL: u32 = 2;
pub const FRET_INPUT_NAVIGATE: u32 = 3;
pub const FRET_INPUT_TEXT: u32 = 4;

pub const FRET_POINTER_BUTTON_PRIMARY: u32 = 0;
pub const FRET_POINTER_BUTTON_SECONDARY: u32 = 1;
pub const FRET_POINTER_BUTTON_MIDDLE: u32 = 2;
pub const FRET_POINTER_BUTTON_BACK: u32 = 3;
pub const FRET_POINTER_BUTTON_FORWARD: u32 = 4;

pub const FRET_INPUT_DEVICE_GAMEPAD: u32 = 0;
pub const FRET_INPUT_DEVICE_KEYBOARD: u32 = 1;

pub const FRET_MOD_SHIFT: u32 = 1 << 0;
pub const FRET_MOD_CTRL: u32 = 1 << 1;
pub const FRET_MOD_ALT: u32 = 1 << 2;
pub const FRET_MOD_META: u32 = 1 << 3;
pub const FRET_MOD_CAPS_LOCK: u32 = 1 << 4;
pub const FRET_MOD_NUM_LOCK: u32 = 1 << 5;

const FRET_MOD_MASK: u32 = FRET_MOD_SHIFT
    | FRET_MOD_CTRL
    | FRET_MOD_ALT
    | FRET_MOD_META
    | FRET_MOD_CAPS_LOCK
    | FRET_MOD_NUM_LOCK;

/// One host input sample inside a [`FretInputBatch`].
///
/// Unused fields for a given `kind` (and `phase`) must be zero-initialized.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretInputEvent {
    pub kind: u32,
    pub phase: u32,
    pub button: u32,
    pub navigation: u32,
    pub device: u32,
    pub seat: u32,
    pub modifiers: u32,
    pub reserved: u32,
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
    pub text: FretTapeRange,
}

/// Ordered sequence of host input events sharing one UTF-8 text tape.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretInputBatch {
    pub next_in_chain: *const FretChainedStruct,
    pub events: *const FretInputEvent,
    pub count: usize,
    pub text_tape: FretBytes,
}

/// Progress summary written by `fret_session_dispatch_input_batch`.
///
/// On pre-validation failure (invalid arguments, malformed UTF-8 or tape ranges, capacity
/// limits, unsupported descriptor chains, or `FRET_ERR_BUSY` while suspended), zero events
/// are dispatched and `out_result` is left untouched. On dispatch-time failure (such as
/// `FRET_ERR_REJECTED` or `FRET_ERR_OUT_OF_MEMORY` during publication), `out_result` is
/// still written with the exact prefix already dispatched so the host can resume from
/// `events[processed..]`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FretInputBatchResult {
    pub processed: usize,
    pub consumed: usize,
}

pub(crate) struct ValidatedBatch<'a> {
    pub(crate) events: &'a [FretInputEvent],
    pub(crate) text_tape: &'a [u8],
}

impl<'a> ValidatedBatch<'a> {
    /// Validates every pointer, budget, enum tag, finite coordinate, unused-field zero invariant,
    /// and UTF-8 range before any session state is mutated.
    ///
    /// # Safety
    /// The caller promises that `batch` and its nonempty `events` and `text_tape` spans
    /// remain readable throughout the returned borrow.
    pub(crate) unsafe fn validate(
        batch: *const FretInputBatch,
        max_asset: usize,
    ) -> FretResult<Self> {
        // SAFETY: The caller supplies a null or readable batch descriptor.
        let desc = unsafe { descriptor(batch)? };
        no_chain(desc.next_in_chain)?;
        if desc.text_tape.len > max_asset {
            return Err(FRET_ERR_CAPACITY);
        }
        let events_bytes = desc
            .count
            .checked_mul(mem::size_of::<FretInputEvent>())
            .ok_or(FRET_ERR_CAPACITY)?;
        if events_bytes > max_asset {
            return Err(FRET_ERR_CAPACITY);
        }
        // SAFETY: Both slices live for the duration of this ABI call.
        let events = unsafe { read_slice(desc.events, desc.count)? };
        let text_tape = unsafe { desc.text_tape.read()? };
        for event in events {
            validate_event(event, text_tape)?;
        }
        Ok(Self { events, text_tape })
    }
}

fn finite4(event: &FretInputEvent) -> FretResult<()> {
    if event.x.is_finite() && event.y.is_finite() && event.dx.is_finite() && event.dy.is_finite() {
        Ok(())
    } else {
        Err(FRET_ERR_INVALID_ARGUMENT)
    }
}

fn pointer_button(code: u32) -> FretResult<PointerButton> {
    match code {
        FRET_POINTER_BUTTON_PRIMARY => Ok(PointerButton::Primary),
        FRET_POINTER_BUTTON_SECONDARY => Ok(PointerButton::Secondary),
        FRET_POINTER_BUTTON_MIDDLE => Ok(PointerButton::Middle),
        FRET_POINTER_BUTTON_BACK => Ok(PointerButton::Back),
        FRET_POINTER_BUTTON_FORWARD => Ok(PointerButton::Forward),
        _ => Err(FRET_ERR_INVALID_ARGUMENT),
    }
}

fn modifiers_from_bits(bits: u32) -> FretResult<Modifiers> {
    if bits & !FRET_MOD_MASK != 0 {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    Ok(Modifiers {
        shift: bits & FRET_MOD_SHIFT != 0,
        ctrl: bits & FRET_MOD_CTRL != 0,
        alt: bits & FRET_MOD_ALT != 0,
        meta: bits & FRET_MOD_META != 0,
        caps_lock: bits & FRET_MOD_CAPS_LOCK != 0,
        num_lock: bits & FRET_MOD_NUM_LOCK != 0,
    })
}

fn input_device(code: u32) -> FretResult<ActiveInputDevice> {
    match code {
        FRET_INPUT_DEVICE_GAMEPAD => Ok(ActiveInputDevice::Gamepad),
        FRET_INPUT_DEVICE_KEYBOARD => Ok(ActiveInputDevice::Keyboard),
        _ => Err(FRET_ERR_INVALID_ARGUMENT),
    }
}

fn text_slice(range: FretTapeRange, tape: &[u8]) -> FretResult<&str> {
    let start = range.offset as usize;
    let end = start
        .checked_add(range.len as usize)
        .filter(|&end| end <= tape.len())
        .ok_or(FRET_ERR_INVALID_ARGUMENT)?;
    simdutf8::basic::from_utf8(&tape[start..end]).map_err(|_| FRET_ERR_INVALID_ARGUMENT)
}

fn validate_event(event: &FretInputEvent, text_tape: &[u8]) -> FretResult<()> {
    if event.reserved != 0 {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    finite4(event)?;
    match event.kind {
        FRET_INPUT_POINTER => {
            if event.navigation != 0
                || event.device != 0
                || event.seat != 0
                || event.modifiers != 0
                || event.text != FretTapeRange::default()
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            match event.phase {
                FRET_POINTER_MOVE => {
                    if event.button != 0 {
                        return Err(FRET_ERR_INVALID_ARGUMENT);
                    }
                }
                FRET_POINTER_DOWN | FRET_POINTER_UP => {
                    let _ = pointer_button(event.button)?;
                    if event.dx != 0.0 || event.dy != 0.0 {
                        return Err(FRET_ERR_INVALID_ARGUMENT);
                    }
                }
                FRET_POINTER_CANCEL | FRET_POINTER_LEAVE => {
                    if event.button != 0
                        || event.x != 0.0
                        || event.y != 0.0
                        || event.dx != 0.0
                        || event.dy != 0.0
                    {
                        return Err(FRET_ERR_INVALID_ARGUMENT);
                    }
                }
                _ => return Err(FRET_ERR_INVALID_ARGUMENT),
            }
            Ok(())
        }
        FRET_INPUT_WHEEL => {
            if event.phase != 0
                || event.button != 0
                || event.navigation != 0
                || event.device != 0
                || event.seat != 0
                || event.text != FretTapeRange::default()
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let _ = modifiers_from_bits(event.modifiers)?;
            Ok(())
        }
        FRET_INPUT_NAVIGATE => {
            if event.phase != 0
                || event.button != 0
                || event.modifiers != 0
                || event.x != 0.0
                || event.y != 0.0
                || event.dx != 0.0
                || event.dy != 0.0
                || event.text != FretTapeRange::default()
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            if !matches!(
                event.navigation,
                FRET_NAV_UP
                    | FRET_NAV_DOWN
                    | FRET_NAV_LEFT
                    | FRET_NAV_RIGHT
                    | FRET_NAV_CONFIRM
                    | FRET_NAV_CANCEL
            ) {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let _ = input_device(event.device)?;
            Ok(())
        }
        FRET_INPUT_TEXT => {
            if event.phase != 0
                || event.button != 0
                || event.navigation != 0
                || event.device != 0
                || event.seat != 0
                || event.modifiers != 0
                || event.x != 0.0
                || event.y != 0.0
                || event.dx != 0.0
                || event.dy != 0.0
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let _ = text_slice(event.text, text_tape)?;
            Ok(())
        }
        _ => Err(FRET_ERR_INVALID_ARGUMENT),
    }
}

/// Converts a pre-validated [`FretInputEvent`] into its core [`InputEvent`].
pub(crate) fn decode_validated_event(event: &FretInputEvent, text_tape: &[u8]) -> InputEvent {
    match event.kind {
        FRET_INPUT_POINTER => {
            let id = PointerId::Mouse;
            match event.phase {
                FRET_POINTER_MOVE => {
                    PointerPhase::Move([event.dx, event.dy]).at(id, [event.x, event.y])
                }
                FRET_POINTER_DOWN => PointerPhase::Down(
                    pointer_button(event.button).expect("pre-validated pointer button"),
                )
                .at(id, [event.x, event.y]),
                FRET_POINTER_UP => PointerPhase::Up(
                    pointer_button(event.button).expect("pre-validated pointer button"),
                )
                .at(id, [event.x, event.y]),
                FRET_POINTER_CANCEL => InputEvent::PointerCancel { id },
                FRET_POINTER_LEAVE => InputEvent::PointerLeave { id },
                _ => unreachable!("pre-validated pointer phase"),
            }
        }
        FRET_INPUT_WHEEL => PointerPhase::Wheel(
            [event.dx, event.dy],
            modifiers_from_bits(event.modifiers).expect("pre-validated wheel modifiers"),
        )
        .at(PointerId::Mouse, [event.x, event.y]),
        FRET_INPUT_NAVIGATE => {
            let seat = SeatId(event.seat);
            let device = input_device(event.device).expect("pre-validated input device");
            match event.navigation {
                FRET_NAV_UP => InputEvent::Navigate {
                    direction: NavDirection::Up,
                    device,
                    seat,
                },
                FRET_NAV_DOWN => InputEvent::Navigate {
                    direction: NavDirection::Down,
                    device,
                    seat,
                },
                FRET_NAV_LEFT => InputEvent::Navigate {
                    direction: NavDirection::Left,
                    device,
                    seat,
                },
                FRET_NAV_RIGHT => InputEvent::Navigate {
                    direction: NavDirection::Right,
                    device,
                    seat,
                },
                FRET_NAV_CONFIRM => InputEvent::Confirm { device, seat },
                FRET_NAV_CANCEL => InputEvent::Cancel { device, seat },
                _ => unreachable!("pre-validated navigation code"),
            }
        }
        FRET_INPUT_TEXT => {
            let text = text_slice(event.text, text_tape).expect("pre-validated UTF-8 text range");
            InputEvent::TextCommit(text.into())
        }
        _ => unreachable!("pre-validated input event kind"),
    }
}

/// Whether dispatching this event consults surface layout or hit geometry.
pub(crate) fn uses_layout_geometry(event: &FretInputEvent) -> bool {
    matches!(
        event.kind,
        FRET_INPUT_POINTER | FRET_INPUT_WHEEL | FRET_INPUT_NAVIGATE
    )
}

/// Whether `event` is a continuation routed directly to an active mouse pointer capture.
pub(crate) fn is_captured_mouse_continuation(event: &FretInputEvent) -> bool {
    matches!(
        (event.kind, event.phase),
        (
            FRET_INPUT_POINTER,
            FRET_POINTER_MOVE | FRET_POINTER_UP | FRET_POINTER_CANCEL
        )
    )
}
