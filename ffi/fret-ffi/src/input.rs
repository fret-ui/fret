//! Batched and direct host input decoding and atomic pre-validation.

use std::mem;

use fret_core::{
    ActiveInputDevice, GamepadAxis, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection,
    PhysicalKey, PointerButton, PointerId, SeatId, Utf16Range, input::PointerPhase,
};

use crate::{abi::*, no_chain, sync::FretTapeRange};

pub const FRET_INPUT_POINTER: u32 = 1;
pub const FRET_INPUT_WHEEL: u32 = 2;
pub const FRET_INPUT_NAVIGATE: u32 = 3;
pub const FRET_INPUT_TEXT: u32 = 4;
pub const FRET_INPUT_KEY: u32 = 5;
pub const FRET_INPUT_TOUCH: u32 = 6;
pub const FRET_INPUT_GAMEPAD_BUTTON: u32 = 7;
pub const FRET_INPUT_GAMEPAD_AXIS: u32 = 8;
pub const FRET_INPUT_IME_PREEDIT: u32 = 9;

pub const FRET_KEY_DOWN: u32 = 0;
pub const FRET_KEY_UP: u32 = 1;

pub const FRET_TOUCH_START: u32 = 0;
pub const FRET_TOUCH_MOVE: u32 = 1;
pub const FRET_TOUCH_END: u32 = 2;
pub const FRET_TOUCH_CANCEL: u32 = 3;

pub const FRET_POINTER_BUTTON_PRIMARY: u32 = 0;
pub const FRET_POINTER_BUTTON_SECONDARY: u32 = 1;
pub const FRET_POINTER_BUTTON_MIDDLE: u32 = 2;
pub const FRET_POINTER_BUTTON_BACK: u32 = 3;
pub const FRET_POINTER_BUTTON_FORWARD: u32 = 4;

pub const FRET_INPUT_DEVICE_GAMEPAD: u32 = 0;
pub const FRET_INPUT_DEVICE_KEYBOARD: u32 = 1;
pub const FRET_INPUT_DEVICE_MOUSE: u32 = 2;
pub const FRET_INPUT_DEVICE_TOUCH: u32 = 3;
pub const FRET_INPUT_DEVICE_STYLUS: u32 = 4;
pub const FRET_INPUT_DEVICE_RAY_3D: u32 = 5;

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

pub const FRET_KEY_UNIDENTIFIED: u32 = 0;
pub const FRET_KEY_CHARACTER: u32 = 1;
pub const FRET_KEY_TAB: u32 = 2;
pub const FRET_KEY_ENTER: u32 = 3;
pub const FRET_KEY_ESCAPE: u32 = 4;
pub const FRET_KEY_SPACE: u32 = 5;
pub const FRET_KEY_BACKSPACE: u32 = 6;
pub const FRET_KEY_DELETE: u32 = 7;
pub const FRET_KEY_HOME: u32 = 8;
pub const FRET_KEY_END: u32 = 9;
pub const FRET_KEY_PAGE_UP: u32 = 10;
pub const FRET_KEY_PAGE_DOWN: u32 = 11;
pub const FRET_KEY_ARROW_UP: u32 = 12;
pub const FRET_KEY_ARROW_DOWN: u32 = 13;
pub const FRET_KEY_ARROW_LEFT: u32 = 14;
pub const FRET_KEY_ARROW_RIGHT: u32 = 15;
pub const FRET_KEY_CONTEXT_MENU: u32 = 16;
pub const FRET_KEY_MODIFIER: u32 = 17;
pub const FRET_KEY_CAPS_LOCK: u32 = 18;
pub const FRET_KEY_NUM_LOCK: u32 = 19;
pub const FRET_KEY_INSERT: u32 = 20;
pub const FRET_KEY_PRINT_SCREEN: u32 = 21;
pub const FRET_KEY_F1: u32 = 22;
pub const FRET_KEY_F2: u32 = 23;
pub const FRET_KEY_F3: u32 = 24;
pub const FRET_KEY_F4: u32 = 25;
pub const FRET_KEY_F5: u32 = 26;
pub const FRET_KEY_F6: u32 = 27;
pub const FRET_KEY_F7: u32 = 28;
pub const FRET_KEY_F8: u32 = 29;
pub const FRET_KEY_F9: u32 = 30;
pub const FRET_KEY_F10: u32 = 31;
pub const FRET_KEY_F11: u32 = 32;
pub const FRET_KEY_F12: u32 = 33;
pub const FRET_KEY_F13: u32 = 34;
pub const FRET_KEY_F14: u32 = 35;
pub const FRET_KEY_F15: u32 = 36;
pub const FRET_KEY_F16: u32 = 37;
pub const FRET_KEY_F17: u32 = 38;
pub const FRET_KEY_F18: u32 = 39;
pub const FRET_KEY_F19: u32 = 40;
pub const FRET_KEY_F20: u32 = 41;
pub const FRET_KEY_F21: u32 = 42;
pub const FRET_KEY_F22: u32 = 43;
pub const FRET_KEY_F23: u32 = 44;
pub const FRET_KEY_F24: u32 = 45;
pub const FRET_KEY_NUMPAD_0: u32 = 46;
pub const FRET_KEY_NUMPAD_1: u32 = 47;
pub const FRET_KEY_NUMPAD_2: u32 = 48;
pub const FRET_KEY_NUMPAD_3: u32 = 49;
pub const FRET_KEY_NUMPAD_4: u32 = 50;
pub const FRET_KEY_NUMPAD_5: u32 = 51;
pub const FRET_KEY_NUMPAD_6: u32 = 52;
pub const FRET_KEY_NUMPAD_7: u32 = 53;
pub const FRET_KEY_NUMPAD_8: u32 = 54;
pub const FRET_KEY_NUMPAD_9: u32 = 55;
pub const FRET_KEY_NUMPAD_ADD: u32 = 56;
pub const FRET_KEY_NUMPAD_SUBTRACT: u32 = 57;
pub const FRET_KEY_NUMPAD_MULTIPLY: u32 = 58;
pub const FRET_KEY_NUMPAD_DIVIDE: u32 = 59;
pub const FRET_KEY_NUMPAD_DECIMAL: u32 = 60;
pub const FRET_KEY_NUMPAD_ENTER: u32 = 61;
pub const FRET_KEY_MEDIA_PLAY_PAUSE: u32 = 62;
pub const FRET_KEY_MEDIA_STOP: u32 = 63;
pub const FRET_KEY_MEDIA_NEXT: u32 = 64;
pub const FRET_KEY_MEDIA_PREV: u32 = 65;
pub const FRET_KEY_VOLUME_UP: u32 = 66;
pub const FRET_KEY_VOLUME_DOWN: u32 = 67;
pub const FRET_KEY_VOLUME_MUTE: u32 = 68;
pub const FRET_KEY_GAMEPAD_SOUTH: u32 = 69;
pub const FRET_KEY_GAMEPAD_EAST: u32 = 70;
pub const FRET_KEY_GAMEPAD_WEST: u32 = 71;
pub const FRET_KEY_GAMEPAD_NORTH: u32 = 72;
pub const FRET_KEY_GAMEPAD_L1: u32 = 73;
pub const FRET_KEY_GAMEPAD_R1: u32 = 74;
pub const FRET_KEY_GAMEPAD_L2: u32 = 75;
pub const FRET_KEY_GAMEPAD_R2: u32 = 76;
pub const FRET_KEY_GAMEPAD_START: u32 = 77;
pub const FRET_KEY_GAMEPAD_SELECT: u32 = 78;
pub const FRET_KEY_GAMEPAD_L3: u32 = 79;
pub const FRET_KEY_GAMEPAD_R3: u32 = 80;

pub const FRET_GAMEPAD_BUTTON_SOUTH: u32 = 1;
pub const FRET_GAMEPAD_BUTTON_EAST: u32 = 2;
pub const FRET_GAMEPAD_BUTTON_WEST: u32 = 3;
pub const FRET_GAMEPAD_BUTTON_NORTH: u32 = 4;
pub const FRET_GAMEPAD_BUTTON_L1: u32 = 5;
pub const FRET_GAMEPAD_BUTTON_R1: u32 = 6;
pub const FRET_GAMEPAD_BUTTON_L2: u32 = 7;
pub const FRET_GAMEPAD_BUTTON_R2: u32 = 8;
pub const FRET_GAMEPAD_BUTTON_START: u32 = 9;
pub const FRET_GAMEPAD_BUTTON_SELECT: u32 = 10;
pub const FRET_GAMEPAD_BUTTON_L3: u32 = 11;
pub const FRET_GAMEPAD_BUTTON_R3: u32 = 12;

pub const FRET_GAMEPAD_AXIS_LEFT_X: u32 = 0;
pub const FRET_GAMEPAD_AXIS_LEFT_Y: u32 = 1;
pub const FRET_GAMEPAD_AXIS_RIGHT_X: u32 = 2;
pub const FRET_GAMEPAD_AXIS_RIGHT_Y: u32 = 3;
pub const FRET_GAMEPAD_AXIS_L2: u32 = 4;
pub const FRET_GAMEPAD_AXIS_R2: u32 = 5;

/// Typed keyboard event for `fret_session_key`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FretKeyEvent {
    pub phase: u32,
    pub key_code: u32,
    pub physical_key: u32,
    pub modifiers: u32,
    pub repeat: u32,
    pub reserved: u32,
    pub text: FretBytes,
}

/// Typed touch contact event for `fret_session_touch`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FretTouchEvent {
    pub touch_id: u64,
    pub phase: u32,
    pub modifiers: u32,
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
}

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

/// Decoded event paired with optional per-event pointer modifiers and seat routing metadata.
pub(crate) struct DecodedInput {
    pub(crate) event: InputEvent,
    pub(crate) pointer_modifiers: Option<Modifiers>,
    pub(crate) pointer_seat: Option<SeatId>,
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

pub(crate) fn pointer_button(code: u32) -> FretResult<PointerButton> {
    match code {
        FRET_POINTER_BUTTON_PRIMARY => Ok(PointerButton::Primary),
        FRET_POINTER_BUTTON_SECONDARY => Ok(PointerButton::Secondary),
        FRET_POINTER_BUTTON_MIDDLE => Ok(PointerButton::Middle),
        FRET_POINTER_BUTTON_BACK => Ok(PointerButton::Back),
        FRET_POINTER_BUTTON_FORWARD => Ok(PointerButton::Forward),
        _ => Err(FRET_ERR_INVALID_ARGUMENT),
    }
}

pub(crate) fn modifiers_from_bits(bits: u32) -> FretResult<Modifiers> {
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

pub(crate) fn active_device_code(device: ActiveInputDevice) -> u32 {
    match device {
        ActiveInputDevice::Gamepad => FRET_INPUT_DEVICE_GAMEPAD,
        ActiveInputDevice::Keyboard => FRET_INPUT_DEVICE_KEYBOARD,
        ActiveInputDevice::Mouse => FRET_INPUT_DEVICE_MOUSE,
        ActiveInputDevice::Touch => FRET_INPUT_DEVICE_TOUCH,
        ActiveInputDevice::Stylus => FRET_INPUT_DEVICE_STYLUS,
        ActiveInputDevice::Ray3D => FRET_INPUT_DEVICE_RAY_3D,
    }
}

pub(crate) fn key_code_from_abi(code: u32, text: Option<&str>) -> FretResult<KeyCode> {
    let key = match code {
        FRET_KEY_UNIDENTIFIED => KeyCode::Unidentified,
        FRET_KEY_CHARACTER => {
            let text = text
                .filter(|s| !s.is_empty())
                .ok_or(FRET_ERR_INVALID_ARGUMENT)?;
            return Ok(KeyCode::Character(text.into()));
        }
        FRET_KEY_TAB => KeyCode::Tab,
        FRET_KEY_ENTER => KeyCode::Enter,
        FRET_KEY_ESCAPE => KeyCode::Escape,
        FRET_KEY_SPACE => KeyCode::Space,
        FRET_KEY_BACKSPACE => KeyCode::Backspace,
        FRET_KEY_DELETE => KeyCode::Delete,
        FRET_KEY_HOME => KeyCode::Home,
        FRET_KEY_END => KeyCode::End,
        FRET_KEY_PAGE_UP => KeyCode::PageUp,
        FRET_KEY_PAGE_DOWN => KeyCode::PageDown,
        FRET_KEY_ARROW_UP => KeyCode::Arrow(NavDirection::Up),
        FRET_KEY_ARROW_DOWN => KeyCode::Arrow(NavDirection::Down),
        FRET_KEY_ARROW_LEFT => KeyCode::Arrow(NavDirection::Left),
        FRET_KEY_ARROW_RIGHT => KeyCode::Arrow(NavDirection::Right),
        FRET_KEY_CONTEXT_MENU => KeyCode::ContextMenu,
        FRET_KEY_MODIFIER => KeyCode::Modifier,
        FRET_KEY_CAPS_LOCK => KeyCode::CapsLock,
        FRET_KEY_NUM_LOCK => KeyCode::NumLock,
        FRET_KEY_INSERT => KeyCode::Insert,
        FRET_KEY_PRINT_SCREEN => KeyCode::PrintScreen,
        FRET_KEY_F1..=FRET_KEY_F24 => KeyCode::Function((code - FRET_KEY_F1 + 1) as u8),
        FRET_KEY_NUMPAD_0 => KeyCode::Numpad0,
        FRET_KEY_NUMPAD_1 => KeyCode::Numpad1,
        FRET_KEY_NUMPAD_2 => KeyCode::Numpad2,
        FRET_KEY_NUMPAD_3 => KeyCode::Numpad3,
        FRET_KEY_NUMPAD_4 => KeyCode::Numpad4,
        FRET_KEY_NUMPAD_5 => KeyCode::Numpad5,
        FRET_KEY_NUMPAD_6 => KeyCode::Numpad6,
        FRET_KEY_NUMPAD_7 => KeyCode::Numpad7,
        FRET_KEY_NUMPAD_8 => KeyCode::Numpad8,
        FRET_KEY_NUMPAD_9 => KeyCode::Numpad9,
        FRET_KEY_NUMPAD_ADD => KeyCode::NumpadAdd,
        FRET_KEY_NUMPAD_SUBTRACT => KeyCode::NumpadSubtract,
        FRET_KEY_NUMPAD_MULTIPLY => KeyCode::NumpadMultiply,
        FRET_KEY_NUMPAD_DIVIDE => KeyCode::NumpadDivide,
        FRET_KEY_NUMPAD_DECIMAL => KeyCode::NumpadDecimal,
        FRET_KEY_NUMPAD_ENTER => KeyCode::NumpadEnter,
        FRET_KEY_MEDIA_PLAY_PAUSE => KeyCode::MediaPlayPause,
        FRET_KEY_MEDIA_STOP => KeyCode::MediaStop,
        FRET_KEY_MEDIA_NEXT => KeyCode::MediaNext,
        FRET_KEY_MEDIA_PREV => KeyCode::MediaPrev,
        FRET_KEY_VOLUME_UP => KeyCode::VolumeUp,
        FRET_KEY_VOLUME_DOWN => KeyCode::VolumeDown,
        FRET_KEY_VOLUME_MUTE => KeyCode::VolumeMute,
        FRET_KEY_GAMEPAD_SOUTH => KeyCode::GamepadSouth,
        FRET_KEY_GAMEPAD_EAST => KeyCode::GamepadEast,
        FRET_KEY_GAMEPAD_WEST => KeyCode::GamepadWest,
        FRET_KEY_GAMEPAD_NORTH => KeyCode::GamepadNorth,
        FRET_KEY_GAMEPAD_L1 => KeyCode::GamepadL1,
        FRET_KEY_GAMEPAD_R1 => KeyCode::GamepadR1,
        FRET_KEY_GAMEPAD_L2 => KeyCode::GamepadL2,
        FRET_KEY_GAMEPAD_R2 => KeyCode::GamepadR2,
        FRET_KEY_GAMEPAD_START => KeyCode::GamepadStart,
        FRET_KEY_GAMEPAD_SELECT => KeyCode::GamepadSelect,
        FRET_KEY_GAMEPAD_L3 => KeyCode::GamepadL3,
        FRET_KEY_GAMEPAD_R3 => KeyCode::GamepadR3,
        _ => return Err(FRET_ERR_INVALID_ARGUMENT),
    };
    if text.is_some_and(|s| !s.is_empty()) {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    Ok(key)
}

pub(crate) fn physical_key_from_abi(code: u32) -> FretResult<Option<PhysicalKey>> {
    if code == 0 {
        return Ok(None);
    }
    let usage = u16::try_from(code).map_err(|_| FRET_ERR_INVALID_ARGUMENT)?;
    Ok(Some(PhysicalKey(usage)))
}

pub(crate) fn gamepad_button_from_abi(code: u32) -> FretResult<KeyCode> {
    match code {
        FRET_GAMEPAD_BUTTON_SOUTH => Ok(KeyCode::GamepadSouth),
        FRET_GAMEPAD_BUTTON_EAST => Ok(KeyCode::GamepadEast),
        FRET_GAMEPAD_BUTTON_WEST => Ok(KeyCode::GamepadWest),
        FRET_GAMEPAD_BUTTON_NORTH => Ok(KeyCode::GamepadNorth),
        FRET_GAMEPAD_BUTTON_L1 => Ok(KeyCode::GamepadL1),
        FRET_GAMEPAD_BUTTON_R1 => Ok(KeyCode::GamepadR1),
        FRET_GAMEPAD_BUTTON_L2 => Ok(KeyCode::GamepadL2),
        FRET_GAMEPAD_BUTTON_R2 => Ok(KeyCode::GamepadR2),
        FRET_GAMEPAD_BUTTON_START => Ok(KeyCode::GamepadStart),
        FRET_GAMEPAD_BUTTON_SELECT => Ok(KeyCode::GamepadSelect),
        FRET_GAMEPAD_BUTTON_L3 => Ok(KeyCode::GamepadL3),
        FRET_GAMEPAD_BUTTON_R3 => Ok(KeyCode::GamepadR3),
        _ => Err(FRET_ERR_INVALID_ARGUMENT),
    }
}

pub(crate) fn gamepad_axis_from_abi(code: u32) -> FretResult<GamepadAxis> {
    match code {
        FRET_GAMEPAD_AXIS_LEFT_X => Ok(GamepadAxis::LeftStickX),
        FRET_GAMEPAD_AXIS_LEFT_Y => Ok(GamepadAxis::LeftStickY),
        FRET_GAMEPAD_AXIS_RIGHT_X => Ok(GamepadAxis::RightStickX),
        FRET_GAMEPAD_AXIS_RIGHT_Y => Ok(GamepadAxis::RightStickY),
        FRET_GAMEPAD_AXIS_L2 => Ok(GamepadAxis::L2),
        FRET_GAMEPAD_AXIS_R2 => Ok(GamepadAxis::R2),
        _ => Err(FRET_ERR_INVALID_ARGUMENT),
    }
}

pub(crate) fn decode_key_event(event: FretKeyEvent, max_asset: usize) -> FretResult<InputEvent> {
    if event.reserved != 0 || event.repeat > 1 {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    if event.text.len > max_asset {
        return Err(FRET_ERR_CAPACITY);
    }
    // SAFETY: Caller promises readable UTF-8 text span for the duration of the FFI call.
    let text = unsafe { event.text.utf8()? };
    let key = key_code_from_abi(event.key_code, (!text.is_empty()).then_some(text))?;
    let physical_key = physical_key_from_abi(event.physical_key)?;
    let modifiers = modifiers_from_bits(event.modifiers)?;
    let stroke = KeyStroke {
        key,
        modifiers,
        physical_key,
    };
    match event.phase {
        FRET_KEY_DOWN => Ok(InputEvent::KeyDown {
            stroke,
            repeat: event.repeat != 0,
        }),
        FRET_KEY_UP => {
            if event.repeat != 0 {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            Ok(InputEvent::KeyUp { stroke })
        }
        _ => Err(FRET_ERR_INVALID_ARGUMENT),
    }
}

pub(crate) fn decode_touch_event(event: FretTouchEvent) -> FretResult<DecodedInput> {
    if !(event.x.is_finite() && event.y.is_finite() && event.dx.is_finite() && event.dy.is_finite())
    {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    let modifiers = modifiers_from_bits(event.modifiers)?;
    let id = PointerId::Touch(event.touch_id);
    let core_event = match event.phase {
        FRET_TOUCH_START => {
            if event.dx != 0.0 || event.dy != 0.0 {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            PointerPhase::Down(PointerButton::Primary).at(id, [event.x, event.y])
        }
        FRET_TOUCH_MOVE => PointerPhase::Move([event.dx, event.dy]).at(id, [event.x, event.y]),
        FRET_TOUCH_END => {
            if event.dx != 0.0 || event.dy != 0.0 {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            PointerPhase::Up(PointerButton::Primary).at(id, [event.x, event.y])
        }
        FRET_TOUCH_CANCEL => {
            if event.x != 0.0 || event.y != 0.0 || event.dx != 0.0 || event.dy != 0.0 {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            InputEvent::PointerCancel { id }
        }
        _ => return Err(FRET_ERR_INVALID_ARGUMENT),
    };
    Ok(DecodedInput {
        event: core_event,
        pointer_modifiers: Some(modifiers),
        pointer_seat: None,
    })
}

pub(crate) fn validate_ime_preedit(
    text: &str,
    has_selection: u32,
    start: u32,
    end: u32,
) -> FretResult<Option<Utf16Range>> {
    if has_selection > 1 {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    if has_selection == 0 {
        if start != 0 || end != 0 {
            return Err(FRET_ERR_INVALID_ARGUMENT);
        }
        return Ok(None);
    }
    if start > end {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    let start = start as usize;
    let end = end as usize;
    let mut utf16 = 0usize;
    let mut start_ok = start == 0;
    let mut end_ok = end == 0;
    for ch in text.chars() {
        utf16 += ch.len_utf16();
        if utf16 == start {
            start_ok = true;
        }
        if utf16 == end {
            end_ok = true;
        }
    }
    if !start_ok || !end_ok {
        return Err(FRET_ERR_INVALID_ARGUMENT);
    }
    Ok(Some(Utf16Range::new(start, end)))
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
            if event.navigation != 0 || event.device != 0 || event.text != FretTapeRange::default()
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let _ = modifiers_from_bits(event.modifiers)?;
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
        FRET_INPUT_KEY => {
            if event.seat != 0
                || event.device > 1
                || event.x != 0.0
                || event.y != 0.0
                || event.dx != 0.0
                || event.dy != 0.0
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            if event.phase == FRET_KEY_UP && event.device != 0 {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            if !matches!(event.phase, FRET_KEY_DOWN | FRET_KEY_UP) {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let text = text_slice(event.text, text_tape)?;
            let _ = key_code_from_abi(event.button, (!text.is_empty()).then_some(text))?;
            let _ = physical_key_from_abi(event.navigation)?;
            let _ = modifiers_from_bits(event.modifiers)?;
            Ok(())
        }
        FRET_INPUT_TOUCH => {
            if event.button != 0 || event.text != FretTapeRange::default() {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let _ = modifiers_from_bits(event.modifiers)?;
            match event.phase {
                FRET_TOUCH_START | FRET_TOUCH_END => {
                    if event.dx != 0.0 || event.dy != 0.0 {
                        return Err(FRET_ERR_INVALID_ARGUMENT);
                    }
                }
                FRET_TOUCH_MOVE => {}
                FRET_TOUCH_CANCEL => {
                    if event.x != 0.0 || event.y != 0.0 || event.dx != 0.0 || event.dy != 0.0 {
                        return Err(FRET_ERR_INVALID_ARGUMENT);
                    }
                }
                _ => return Err(FRET_ERR_INVALID_ARGUMENT),
            }
            Ok(())
        }
        FRET_INPUT_GAMEPAD_BUTTON => {
            if !matches!(event.phase, FRET_KEY_DOWN | FRET_KEY_UP)
                || event.navigation != 0
                || event.device > 1
                || (event.phase == FRET_KEY_UP && event.device != 0)
                || event.modifiers != 0
                || event.x != 0.0
                || event.y != 0.0
                || event.dx != 0.0
                || event.dy != 0.0
                || event.text != FretTapeRange::default()
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let _ = gamepad_button_from_abi(event.button)?;
            Ok(())
        }
        FRET_INPUT_GAMEPAD_AXIS => {
            if event.phase != 0
                || event.navigation != 0
                || event.device != 0
                || event.modifiers != 0
                || event.y != 0.0
                || event.dx != 0.0
                || event.dy != 0.0
                || event.text != FretTapeRange::default()
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let _ = gamepad_axis_from_abi(event.button)?;
            Ok(())
        }
        FRET_INPUT_IME_PREEDIT => {
            if event.button != 0
                || event.navigation != 0
                || event.modifiers != 0
                || event.x != 0.0
                || event.y != 0.0
                || event.dx != 0.0
                || event.dy != 0.0
            {
                return Err(FRET_ERR_INVALID_ARGUMENT);
            }
            let text = text_slice(event.text, text_tape)?;
            let _ = validate_ime_preedit(text, event.phase, event.device, event.seat)?;
            Ok(())
        }
        _ => Err(FRET_ERR_INVALID_ARGUMENT),
    }
}

/// Converts a pre-validated [`FretInputEvent`] into its core [`InputEvent`] and routing metadata.
pub(crate) fn decode_validated_event(event: &FretInputEvent, text_tape: &[u8]) -> DecodedInput {
    match event.kind {
        FRET_INPUT_POINTER => {
            let id = PointerId::Mouse;
            let modifiers =
                modifiers_from_bits(event.modifiers).expect("pre-validated pointer modifiers");
            let core_event = match event.phase {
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
            };
            DecodedInput {
                event: core_event,
                pointer_modifiers: Some(modifiers),
                pointer_seat: (event.seat != 0).then_some(SeatId(event.seat)),
            }
        }
        FRET_INPUT_WHEEL => DecodedInput {
            event: PointerPhase::Wheel(
                [event.dx, event.dy],
                modifiers_from_bits(event.modifiers).expect("pre-validated wheel modifiers"),
            )
            .at(PointerId::Mouse, [event.x, event.y]),
            pointer_modifiers: None,
            pointer_seat: (event.seat != 0).then_some(SeatId(event.seat)),
        },
        FRET_INPUT_NAVIGATE => {
            let seat = SeatId(event.seat);
            let device = input_device(event.device).expect("pre-validated input device");
            let core_event = match event.navigation {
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
            };
            DecodedInput {
                event: core_event,
                pointer_modifiers: None,
                pointer_seat: None,
            }
        }
        FRET_INPUT_TEXT => {
            let text = text_slice(event.text, text_tape).expect("pre-validated UTF-8 text range");
            DecodedInput {
                event: InputEvent::TextCommit(text.into()),
                pointer_modifiers: None,
                pointer_seat: None,
            }
        }
        FRET_INPUT_KEY => {
            let text = text_slice(event.text, text_tape).expect("pre-validated UTF-8 key text");
            let key = key_code_from_abi(event.button, (!text.is_empty()).then_some(text))
                .expect("pre-validated key code");
            let physical_key =
                physical_key_from_abi(event.navigation).expect("pre-validated physical key");
            let modifiers =
                modifiers_from_bits(event.modifiers).expect("pre-validated key modifiers");
            let stroke = KeyStroke {
                key,
                modifiers,
                physical_key,
            };
            let core_event = match event.phase {
                FRET_KEY_DOWN => InputEvent::KeyDown {
                    stroke,
                    repeat: event.device != 0,
                },
                FRET_KEY_UP => InputEvent::KeyUp { stroke },
                _ => unreachable!("pre-validated key phase"),
            };
            DecodedInput {
                event: core_event,
                pointer_modifiers: None,
                pointer_seat: None,
            }
        }
        FRET_INPUT_TOUCH => {
            let touch_id = u64::from(event.navigation) | (u64::from(event.device) << 32);
            let id = PointerId::Touch(touch_id);
            let modifiers =
                modifiers_from_bits(event.modifiers).expect("pre-validated touch modifiers");
            let core_event = match event.phase {
                FRET_TOUCH_START => {
                    PointerPhase::Down(PointerButton::Primary).at(id, [event.x, event.y])
                }
                FRET_TOUCH_MOVE => {
                    PointerPhase::Move([event.dx, event.dy]).at(id, [event.x, event.y])
                }
                FRET_TOUCH_END => {
                    PointerPhase::Up(PointerButton::Primary).at(id, [event.x, event.y])
                }
                FRET_TOUCH_CANCEL => InputEvent::PointerCancel { id },
                _ => unreachable!("pre-validated touch phase"),
            };
            DecodedInput {
                event: core_event,
                pointer_modifiers: Some(modifiers),
                pointer_seat: (event.seat != 0).then_some(SeatId(event.seat)),
            }
        }
        FRET_INPUT_GAMEPAD_BUTTON => DecodedInput {
            event: InputEvent::GamepadButton {
                seat: SeatId(event.seat),
                button: gamepad_button_from_abi(event.button)
                    .expect("pre-validated gamepad button"),
                pressed: event.phase == FRET_KEY_DOWN,
                repeat: event.device != 0,
            },
            pointer_modifiers: None,
            pointer_seat: None,
        },
        FRET_INPUT_GAMEPAD_AXIS => DecodedInput {
            event: InputEvent::GamepadAxis {
                seat: SeatId(event.seat),
                axis: gamepad_axis_from_abi(event.button).expect("pre-validated gamepad axis"),
                value: event.x,
            },
            pointer_modifiers: None,
            pointer_seat: None,
        },
        FRET_INPUT_IME_PREEDIT => {
            let text =
                text_slice(event.text, text_tape).expect("pre-validated UTF-8 preedit range");
            let selection_utf16 = (event.phase != 0)
                .then_some(Utf16Range::new(event.device as usize, event.seat as usize));
            DecodedInput {
                event: InputEvent::ImePreedit {
                    text: text.into(),
                    selection_utf16,
                },
                pointer_modifiers: None,
                pointer_seat: None,
            }
        }
        _ => unreachable!("pre-validated input event kind"),
    }
}

/// Whether dispatching this event consults surface layout or hit geometry.
pub(crate) fn uses_layout_geometry(event: &FretInputEvent) -> bool {
    matches!(
        event.kind,
        FRET_INPUT_POINTER | FRET_INPUT_WHEEL | FRET_INPUT_NAVIGATE | FRET_INPUT_TOUCH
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
