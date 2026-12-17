use std::ops::{Deref, DerefMut};

#[cfg(all(
    not(feature = "gamepad"),
    any(target_os = "macos", target_os = "windows")
))]
use fret_host::gamepad::GamepadSource;
use fret_host::gamepad::NativeGamepadBackend;

#[derive(Debug)]
pub(super) struct NativeGamepadSource(NativeGamepadBackend);

impl NativeGamepadSource {
    pub(super) fn new() -> Self {
        #[cfg(feature = "gamepad")]
        let backend = NativeGamepadBackend::new();
        #[cfg(all(
            not(feature = "gamepad"),
            any(target_os = "macos", target_os = "windows")
        ))]
        let backend = GilrsExampleSource::new()
            .map_or_else(NativeGamepadBackend::new, NativeGamepadBackend::with_source);
        #[cfg(all(
            not(feature = "gamepad"),
            not(any(target_os = "macos", target_os = "windows"))
        ))]
        let backend = NativeGamepadBackend::new();
        Self(backend)
    }
}

impl Default for NativeGamepadSource {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for NativeGamepadSource {
    type Target = NativeGamepadBackend;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for NativeGamepadSource {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[cfg(all(
    not(feature = "gamepad"),
    any(target_os = "macos", target_os = "windows")
))]
#[derive(Debug)]
struct GilrsExampleSource {
    gilrs: gilrs::Gilrs,
    enumerate: bool,
}

#[cfg(all(
    not(feature = "gamepad"),
    any(target_os = "macos", target_os = "windows")
))]
impl GilrsExampleSource {
    fn new() -> Option<Self> {
        Some(Self {
            gilrs: gilrs::Gilrs::new().ok()?,
            enumerate: true,
        })
    }
}

#[cfg(all(
    not(feature = "gamepad"),
    any(target_os = "macos", target_os = "windows")
))]
impl GamepadSource for GilrsExampleSource {
    fn poll(&mut self, emit: &mut dyn FnMut(fret_host::gamepad::GamepadHardwareEvent)) {
        use fret_core::input::GamepadAxis;
        use fret_host::gamepad::{GamepadDeviceInfo, GamepadHardwareEvent};
        use gilrs::{Axis, Button, EventType};

        if std::mem::take(&mut self.enumerate) {
            for (id, pad) in self.gilrs.gamepads() {
                emit(GamepadHardwareEvent::Connected(GamepadDeviceInfo::new(
                    id.into(),
                    pad.name(),
                    pad.vendor_id(),
                )));
            }
        }
        for _ in 0..128 {
            let Some(event) = self.gilrs.next_event() else {
                break;
            };
            let device = usize::from(event.id);
            let sample = |axis, value| GamepadHardwareEvent::Axis {
                device,
                axis,
                value,
            };
            match event.event {
                EventType::Connected => {
                    let pad = self.gilrs.gamepad(event.id);
                    emit(GamepadHardwareEvent::Connected(GamepadDeviceInfo::new(
                        device,
                        pad.name(),
                        pad.vendor_id(),
                    )));
                }
                EventType::Disconnected => emit(GamepadHardwareEvent::Disconnected(device)),
                EventType::ButtonPressed(button, _) | EventType::ButtonReleased(button, _) => {
                    if let Some(button) = standard_button(button) {
                        let pressed = matches!(event.event, EventType::ButtonPressed(..));
                        emit(GamepadHardwareEvent::Button {
                            device,
                            button,
                            pressed,
                        });
                    }
                }
                EventType::ButtonChanged(Button::LeftTrigger2, value, _) => {
                    emit(sample(GamepadAxis::L2, value))
                }
                EventType::ButtonChanged(Button::RightTrigger2, value, _) => {
                    emit(sample(GamepadAxis::R2, value))
                }
                EventType::AxisChanged(axis, value, _) => match axis {
                    Axis::LeftStickX => emit(sample(GamepadAxis::LeftStickX, value)),
                    Axis::LeftStickY => emit(sample(GamepadAxis::LeftStickY, -value)),
                    Axis::RightStickX => emit(sample(GamepadAxis::RightStickX, value)),
                    Axis::RightStickY => emit(sample(GamepadAxis::RightStickY, -value)),
                    Axis::LeftZ => emit_trigger(device, GamepadAxis::L2, value, emit),
                    Axis::RightZ => emit_trigger(device, GamepadAxis::R2, value, emit),
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

#[cfg(all(
    not(feature = "gamepad"),
    any(target_os = "macos", target_os = "windows")
))]
fn standard_button(button: gilrs::Button) -> Option<u8> {
    use gilrs::Button;

    Some(match button {
        Button::South => 0,
        Button::East => 1,
        Button::West => 2,
        Button::North => 3,
        Button::LeftTrigger => 4,
        Button::RightTrigger => 5,
        Button::LeftTrigger2 => 6,
        Button::RightTrigger2 => 7,
        Button::Select => 8,
        Button::Start => 9,
        Button::LeftThumb => 10,
        Button::RightThumb => 11,
        Button::DPadUp => 12,
        Button::DPadDown => 13,
        Button::DPadLeft => 14,
        Button::DPadRight => 15,
        _ => return None,
    })
}

#[cfg(all(
    not(feature = "gamepad"),
    any(target_os = "macos", target_os = "windows")
))]
fn emit_trigger(
    device: usize,
    axis: fret_core::input::GamepadAxis,
    signed: f32,
    emit: &mut dyn FnMut(fret_host::gamepad::GamepadHardwareEvent),
) {
    use fret_core::input::GamepadAxis;
    use fret_host::gamepad::GamepadHardwareEvent;

    let value = (signed + 1.0) * 0.5;
    emit(GamepadHardwareEvent::Axis {
        device,
        axis,
        value,
    });
    emit(GamepadHardwareEvent::Button {
        device,
        button: if axis == GamepadAxis::L2 { 6 } else { 7 },
        pressed: value >= 0.5,
    });
}
