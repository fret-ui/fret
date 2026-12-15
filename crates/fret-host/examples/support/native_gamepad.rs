use std::time::{Duration, Instant};

use fret_core::{InputEvent, KeyCode, NavDirection, SeatId, input::GamepadAxis};

#[derive(Default)]
pub(super) struct NativeGamepadSource {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    source: Option<gilrs::Gilrs>,
    #[cfg(target_os = "linux")]
    source: Option<std::fs::File>,
    #[cfg(target_os = "linux")]
    retry: Option<Instant>,
    reset: Option<std::array::IntoIter<InputEvent, 8>>,
}

impl NativeGamepadSource {
    pub(super) fn new() -> Self {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        return Self {
            source: gilrs::Gilrs::new().ok(),
            reset: None,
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

    fn reset_navigation(&mut self) -> Option<InputEvent> {
        self.reset = Some(
            [
                direction(NavDirection::Up, false),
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
        self.reset.as_mut()?.next()
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub(super) fn next_input(&mut self) -> Option<InputEvent> {
        use gilrs::{Axis, Button, EventType};
        if let Some(input) = self.reset.as_mut().and_then(Iterator::next) {
            return Some(input);
        }
        let source = self.source.as_mut()?;
        while let Some(event) = source.next_event() {
            let input = match event.event {
                EventType::ButtonPressed(button, _) | EventType::ButtonReleased(button, _) => {
                    let pressed = matches!(event.event, EventType::ButtonPressed(..));
                    let code = match button {
                        Button::South => KeyCode::GamepadSouth,
                        Button::East => KeyCode::GamepadEast,
                        Button::Start => KeyCode::GamepadStart,
                        Button::DPadUp => return Some(direction(NavDirection::Up, pressed)),
                        Button::DPadDown => return Some(direction(NavDirection::Down, pressed)),
                        Button::DPadLeft => return Some(direction(NavDirection::Left, pressed)),
                        Button::DPadRight => return Some(direction(NavDirection::Right, pressed)),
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
        let source = self.source.as_mut()?;
        for _ in 0..32 {
            let mut event = [0; 8];
            match source.read(&mut event) {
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
            let input = match (event[6], event[7]) {
                (1, 0) => button_event(KeyCode::GamepadSouth, value != 0),
                (1, 1) => button_event(KeyCode::GamepadEast, value != 0),
                (1, 7) => button_event(KeyCode::GamepadStart, value != 0),
                (2, 0) => axis(GamepadAxis::LeftStickX, normalized),
                (2, 1) => axis(GamepadAxis::LeftStickY, normalized),
                (2, 3) => axis(GamepadAxis::RightStickX, normalized),
                (2, 4) => axis(GamepadAxis::RightStickY, normalized),
                (2, 6) => direction(
                    if value < 0 {
                        NavDirection::Left
                    } else {
                        NavDirection::Right
                    },
                    value != 0,
                ),
                (2, 7) => direction(
                    if value < 0 {
                        NavDirection::Up
                    } else {
                        NavDirection::Down
                    },
                    value != 0,
                ),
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

fn direction(direction: NavDirection, pressed: bool) -> InputEvent {
    InputEvent::GamepadNavigationHold {
        seat: SeatId::PRIMARY,
        direction: pressed.then_some(direction),
    }
}

fn axis(axis: GamepadAxis, value: f32) -> InputEvent {
    InputEvent::GamepadAxis {
        seat: SeatId::PRIMARY,
        axis,
        value,
    }
}
