use std::time::{Duration, Instant};

use fret_core::{InputEvent, KeyCode, NavDirection, SeatId, input::GamepadAxis};

const DPAD_PRIORITY: [NavDirection; 4] = [
    NavDirection::Up,
    NavDirection::Right,
    NavDirection::Down,
    NavDirection::Left,
];

#[derive(Default)]
pub(super) struct NativeGamepadSource {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    source: Option<gilrs::Gilrs>,
    #[cfg(target_os = "linux")]
    source: Option<std::fs::File>,
    #[cfg(target_os = "linux")]
    retry: Option<Instant>,
    reset: Option<std::array::IntoIter<InputEvent, 7>>,
    dpad: [bool; DPAD_PRIORITY.len()],
    unfocused: bool,
}

impl NativeGamepadSource {
    pub(super) fn new() -> Self {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        return Self {
            source: gilrs::Gilrs::new().ok(),
            ..Self::default()
        };
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        Self::default()
    }

    pub(super) fn poll_deadline(&self, now: Instant) -> Option<Instant> {
        let active = now + Duration::from_millis(8);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        return self.source.as_ref().map(|_| active);
        #[cfg(target_os = "linux")]
        return Some(self.retry.unwrap_or(active));
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        None
    }

    pub(super) fn focus(&mut self, focused: bool) {
        self.unfocused = !focused;
        if !focused {
            self.dpad.fill(false);
            self.reset = None;
        }
    }

    fn dpad_direction(&self) -> Option<NavDirection> {
        DPAD_PRIORITY
            .into_iter()
            .zip(self.dpad)
            .find_map(|(direction, pressed)| pressed.then_some(direction))
    }

    fn update_dpad(
        &mut self,
        updates: impl IntoIterator<Item = (NavDirection, bool)>,
    ) -> Option<InputEvent> {
        if self.unfocused {
            return None;
        }
        let previous = self.dpad_direction();
        for (direction, pressed) in updates {
            if let Some(index) = DPAD_PRIORITY
                .iter()
                .position(|&candidate| candidate == direction)
            {
                self.dpad[index] = pressed;
            }
        }
        let current = self.dpad_direction();
        (previous != current).then(|| direction(current))
    }

    fn reset_navigation(&mut self) -> Option<InputEvent> {
        let held = self.dpad_direction().is_some();
        self.dpad.fill(false);
        self.reset = Some(
            [
                axis(GamepadAxis::LeftStickX, 0.0),
                axis(GamepadAxis::LeftStickY, 0.0),
                axis(GamepadAxis::RightStickX, 0.0),
                axis(GamepadAxis::RightStickY, 0.0),
                button_event(KeyCode::GamepadSouth, false),
                button_event(KeyCode::GamepadEast, false),
                button_event(KeyCode::GamepadStart, false),
            ]
            .into_iter(),
        );
        if held {
            Some(direction(None))
        } else {
            self.reset.as_mut()?.next()
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) fn next_input(&mut self) -> Option<InputEvent> {
        use gilrs::{Axis, Button, EventType};
        if let Some(input) = self.reset.as_mut().and_then(Iterator::next) {
            return Some(input);
        }
        while let Some(event) = self.source.as_mut()?.next_event() {
            let input = match event.event {
                EventType::ButtonPressed(button, _) | EventType::ButtonReleased(button, _) => {
                    let pressed = matches!(event.event, EventType::ButtonPressed(..));
                    let dpad = match button {
                        Button::DPadUp => Some(NavDirection::Up),
                        Button::DPadDown => Some(NavDirection::Down),
                        Button::DPadLeft => Some(NavDirection::Left),
                        Button::DPadRight => Some(NavDirection::Right),
                        _ => None,
                    };
                    if let Some(direction) = dpad {
                        if let Some(input) = self.update_dpad([(direction, pressed)]) {
                            return Some(input);
                        }
                        continue;
                    }
                    let code = match button {
                        Button::South => KeyCode::GamepadSouth,
                        Button::East => KeyCode::GamepadEast,
                        Button::Start => KeyCode::GamepadStart,
                        _ => continue,
                    };
                    button_event(code, pressed)
                }
                EventType::AxisChanged(Axis::RightStickX, value, _) => {
                    axis(GamepadAxis::RightStickX, value)
                }
                EventType::AxisChanged(Axis::RightStickY, value, _) => {
                    axis(GamepadAxis::RightStickY, -value)
                }
                EventType::Disconnected => return self.reset_navigation(),
                EventType::AxisChanged(Axis::LeftStickX, value, _) => {
                    axis(GamepadAxis::LeftStickX, value)
                }
                EventType::AxisChanged(Axis::LeftStickY, value, _) => {
                    axis(GamepadAxis::LeftStickY, -value)
                }
                _ => continue,
            };
            return Some(input);
        }
        None
    }

    #[cfg(target_os = "linux")]
    pub(super) fn next_input(&mut self) -> Option<InputEvent> {
        use std::{
            fs::OpenOptions,
            io::{ErrorKind, Read},
            os::unix::fs::OpenOptionsExt,
        };
        if let Some(input) = self.reset.as_mut().and_then(Iterator::next) {
            return Some(input);
        }
        if self.source.is_none() {
            let now = Instant::now();
            if self.retry.is_some_and(|retry| now < retry) {
                return None;
            }
            // Nonblocking reads leave the event loop available when the controller is idle.
            const O_NONBLOCK: i32 = 0x800;
            self.source = OpenOptions::new()
                .read(true)
                .custom_flags(O_NONBLOCK)
                .open("/dev/input/js0")
                .ok();
            self.retry = self
                .source
                .is_none()
                .then(|| now + Duration::from_millis(500));
        }
        for _ in 0..32 {
            let mut event = [0; 8];
            match self.source.as_mut()?.read(&mut event) {
                Ok(8) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => return None,
                _ => {
                    self.source = None;
                    self.retry = Some(Instant::now() + Duration::from_millis(500));
                    return self.reset_navigation();
                }
            }
            let value = i16::from_ne_bytes([event[4], event[5]]);
            let normalized = (f32::from(value) / f32::from(i16::MAX)).max(-1.0);
            // Ignore initialization packets. Map the standard joystick axes and buttons.
            if let Some([negative, positive]) = match (event[6], event[7]) {
                (2, 6) => Some([NavDirection::Left, NavDirection::Right]),
                (2, 7) => Some([NavDirection::Up, NavDirection::Down]),
                _ => None,
            } {
                if let Some(input) =
                    self.update_dpad([(negative, value < 0), (positive, value > 0)])
                {
                    return Some(input);
                }
                continue;
            }
            let input = match (event[6], event[7]) {
                (1, 0) => button_event(KeyCode::GamepadSouth, value != 0),
                (1, 1) => button_event(KeyCode::GamepadEast, value != 0),
                (1, 7) => button_event(KeyCode::GamepadStart, value != 0),
                (2, 0) => axis(GamepadAxis::LeftStickX, normalized),
                (2, 1) => axis(GamepadAxis::LeftStickY, normalized),
                (2, 3) => axis(GamepadAxis::RightStickX, normalized),
                (2, 4) => axis(GamepadAxis::RightStickY, normalized),
                _ => continue,
            };
            return Some(input);
        }
        None
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    pub(super) fn next_input(&mut self) -> Option<InputEvent> {
        None
    }
}

fn button_event(button: KeyCode, pressed: bool) -> InputEvent {
    InputEvent::GamepadButton {
        seat: SeatId::PRIMARY,
        button,
        pressed,
        repeat: false,
    }
}

fn direction(direction: Option<NavDirection>) -> InputEvent {
    InputEvent::GamepadNavigationHold {
        seat: SeatId::PRIMARY,
        direction,
    }
}

#[test]
fn dpad_overlap_emits_only_effective_direction_changes() {
    use NavDirection::{Right, Up};
    let mut source = NativeGamepadSource::default();
    assert_eq!(source.update_dpad([(Up, true)]), Some(direction(Some(Up))));
    assert_eq!(source.update_dpad([(Right, true)]), None);
    assert_eq!(source.update_dpad([(Up, true)]), None);
    assert_eq!(
        source.update_dpad([(Up, false)]),
        Some(direction(Some(Right)))
    );
    assert_eq!(source.update_dpad([(Up, false)]), None);
    assert_eq!(source.update_dpad([(Right, false)]), Some(direction(None)));
}

#[test]
fn dpad_disconnect_and_window_blur_clear_held_directions() {
    use NavDirection::{Right, Up};
    let mut source = NativeGamepadSource::default();
    assert_eq!(
        source.update_dpad([(Up, true), (Right, true)]),
        Some(direction(Some(Up)))
    );
    assert_eq!(source.reset_navigation(), Some(direction(None)));
    assert_eq!(source.update_dpad([(Up, false)]), None);
    assert_eq!(
        source.update_dpad([(Right, true)]),
        Some(direction(Some(Right)))
    );
    source.focus(false);
    assert_eq!(source.update_dpad([(Up, true)]), None);
    source.focus(true);
    assert_eq!(source.update_dpad([(Right, false)]), None);
    assert_eq!(source.update_dpad([(Up, true)]), Some(direction(Some(Up))));
}

fn axis(axis: GamepadAxis, value: f32) -> InputEvent {
    InputEvent::GamepadAxis {
        seat: SeatId::PRIMARY,
        axis,
        value,
    }
}
