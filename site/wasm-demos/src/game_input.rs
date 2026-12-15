use fret_core::{InputEvent, input::PointerPhase};

#[path = "input.rs"]
mod input;

pub(crate) use input::keyboard;

pub(crate) fn pointer(
    phase: &str,
    kind: &str,
    id: u32,
    button: i16,
    xy: &[f32],
    delta: &[f32],
) -> Option<InputEvent> {
    let id = input::pointer_id(kind, id);
    let button = input::pointer_button(button);
    Some(match (phase, xy, delta) {
        ("pointercancel", _, _) => InputEvent::PointerCancel { id },
        ("pointerleave", _, _) => InputEvent::PointerLeave { id },
        ("pointerdown", &[x, y], _) => PointerPhase::Down(button).at(id, [x, y]),
        ("pointerup", &[x, y], _) => PointerPhase::Up(button).at(id, [x, y]),
        ("pointermove", &[x, y], &[dx, dy]) => PointerPhase::Move([dx, dy]).at(id, [x, y]),
        _ => return None,
    })
}

pub(super) fn dpr() -> f32 {
    web_sys::window()
        .map_or(1.0, |window| window.device_pixel_ratio() as f32)
        .clamp(0.5, 4.0)
}

pub(super) fn pixels(size: [u32; 2], scale: f32) -> [u32; 2] {
    size.map(|extent| (extent as f32 * scale).round() as u32)
}

pub(super) fn announce(
    canvas: &web_sys::HtmlCanvasElement,
    label: &str,
) -> Result<(), wasm_bindgen::JsError> {
    if canvas.get_attribute("aria-label").as_deref() != Some(label) {
        for (key, value) in [
            ("role", "application"),
            ("aria-live", "polite"),
            ("aria-label", label),
        ] {
            canvas
                .set_attribute(key, value)
                .map_err(|_| wasm_bindgen::JsError::new("Canvas accessibility update failed"))?;
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Gamepad {
    focused: bool,
    axes: [f32; 4],
    buttons: [bool; 3],
    direction: Option<fret_core::NavDirection>,
}
impl Gamepad {
    pub fn focus(&mut self, focused: bool) {
        *self = Self {
            focused,
            ..Self::default()
        };
    }
    pub fn poll(
        &mut self,
        mut send: impl FnMut(InputEvent) -> Result<(), wasm_bindgen::JsError>,
    ) -> Result<(), wasm_bindgen::JsError> {
        use fret_core::{KeyCode, NavDirection, SeatId, input::GamepadAxis};
        use wasm_bindgen::JsCast;
        if !self.focused {
            return Ok(());
        }
        let pad = web_sys::window()
            .and_then(|w| w.navigator().get_gamepads().ok())
            .and_then(|pads| {
                pads.iter()
                    .find_map(|p| p.dyn_into::<web_sys::Gamepad>().ok())
            });
        let buttons = pad.as_ref().map(web_sys::Gamepad::buttons);
        let held = |index| {
            buttons
                .as_ref()
                .and_then(|b| b.get(index).dyn_into::<web_sys::GamepadButton>().ok())
                .is_some_and(|b| b.pressed())
        };
        let seat = SeatId::PRIMARY;
        let direction = [
            NavDirection::Up,
            NavDirection::Down,
            NavDirection::Left,
            NavDirection::Right,
        ]
        .into_iter()
        .enumerate()
        .find_map(|(i, d)| held(12 + i as u32).then_some(d));
        if self.direction != direction {
            send(InputEvent::GamepadNavigationHold { seat, direction })?;
            self.direction = direction;
        }
        let axes = pad.as_ref().map(web_sys::Gamepad::axes);
        for (i, axis) in [
            GamepadAxis::LeftStickX,
            GamepadAxis::LeftStickY,
            GamepadAxis::RightStickX,
            GamepadAxis::RightStickY,
        ]
        .into_iter()
        .enumerate()
        {
            let value = axes
                .as_ref()
                .and_then(|a| a.get(i as u32).as_f64())
                .unwrap_or_default() as f32;
            if self.axes[i] != value {
                send(InputEvent::GamepadAxis { seat, axis, value })?;
                self.axes[i] = value;
            }
        }
        for (i, (index, button)) in [
            (0, KeyCode::GamepadSouth),
            (1, KeyCode::GamepadEast),
            (9, KeyCode::GamepadStart),
        ]
        .into_iter()
        .enumerate()
        {
            let pressed = held(index);
            if self.buttons[i] != pressed {
                send(InputEvent::GamepadButton {
                    seat,
                    button,
                    pressed,
                    repeat: false,
                })?;
                self.buttons[i] = pressed;
            }
        }
        Ok(())
    }
}
