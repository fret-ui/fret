use std::collections::BTreeMap;

use fret_core::{
    GamepadAxis, InputEvent, KeyCode, NavDirection, SeatId, behaviors::ControllerGlyphFamily,
};

/// One W3C gamepad slot. Buttons retain their original indices and analog values.
#[derive(Debug, Default, Clone, PartialEq)]
#[non_exhaustive]
pub struct BrowserGamepadSnapshot {
    pub index: u32,
    pub id: String,
    pub connected: bool,
    pub standard_mapping: bool,
    pub buttons: Vec<(bool, f32)>,
    pub axes: Vec<f32>,
}

impl BrowserGamepadSnapshot {
    /// A connected standard-layout controller, initially at rest.
    pub fn standard(index: u32, id: impl Into<String>) -> Self {
        Self {
            index,
            id: id.into(),
            connected: true,
            standard_mapping: true,
            ..Self::default()
        }
    }
}

/// Unknown hardware uses the core's default gamepad prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserGamepadFamily {
    Generic,
    PlayStation,
    Nintendo,
    Xbox,
}

impl BrowserGamepadFamily {
    pub fn from_id(id: &str) -> Self {
        let id = id.to_ascii_lowercase();
        let matches = |names: &[&str]| names.iter().any(|name| id.contains(*name));
        if matches(&["dualsense", "dualshock", "playstation", "054c"]) {
            Self::PlayStation
        } else if matches(&["nintendo", "switch", "057e"]) {
            Self::Nintendo
        } else if matches(&["xbox", "xinput", "045e"]) {
            Self::Xbox
        } else {
            Self::Generic
        }
    }

    pub fn glyphs(self) -> ControllerGlyphFamily {
        match self {
            Self::Generic | Self::Xbox => ControllerGlyphFamily::Xbox,
            Self::PlayStation => ControllerGlyphFamily::PlayStation,
            Self::Nintendo => ControllerGlyphFamily::Nintendo,
        }
    }
}

// The system and vendor buttons beyond the D-pad have no core key codes.
const BUTTON_COUNT: usize = 12;
const BUTTONS: [KeyCode; BUTTON_COUNT] = [
    KeyCode::GamepadSouth,
    KeyCode::GamepadEast,
    KeyCode::GamepadWest,
    KeyCode::GamepadNorth,
    KeyCode::GamepadL1,
    KeyCode::GamepadR1,
    KeyCode::GamepadL2,
    KeyCode::GamepadR2,
    KeyCode::GamepadSelect,
    KeyCode::GamepadStart,
    KeyCode::GamepadL3,
    KeyCode::GamepadR3,
];
const AXES: [GamepadAxis; 6] = [
    GamepadAxis::LeftStickX,
    GamepadAxis::LeftStickY,
    GamepadAxis::RightStickX,
    GamepadAxis::RightStickY,
    GamepadAxis::L2,
    GamepadAxis::R2,
];

#[derive(Debug, Default)]
struct Controls {
    pressed: [bool; BUTTON_COUNT],
    direction: Option<NavDirection>,
    axes: [f32; AXES.len()],
}

impl Controls {
    fn sample(pad: &BrowserGamepadSnapshot) -> Self {
        let pressed = |i: usize| pad.buttons.get(i).is_some_and(|button| button.0);
        let horizontal = i8::from(pressed(15)) - i8::from(pressed(14));
        let vertical = i8::from(pressed(13)) - i8::from(pressed(12));
        use NavDirection::*;
        let direction = match (horizontal, vertical) {
            (-1, -1) => Some(UpLeft),
            (0, -1) => Some(Up),
            (1, -1) => Some(UpRight),
            (-1, 0) => Some(Left),
            (1, 0) => Some(Right),
            (-1, 1) => Some(DownLeft),
            (0, 1) => Some(Down),
            (1, 1) => Some(DownRight),
            _ => None,
        };
        let axes = std::array::from_fn(|i| {
            let value = if i < 4 {
                pad.axes.get(i).copied().unwrap_or_default()
            } else {
                pad.buttons.get(i + 2).map_or(0.0, |button| button.1)
            };
            AXES[i].sanitize(value)
        });
        Self {
            pressed: std::array::from_fn(pressed),
            direction,
            axes,
        }
    }

    fn update(&mut self, seat: SeatId, next: Self, events: &mut Vec<InputEvent>) {
        for (index, button) in BUTTONS.into_iter().enumerate() {
            let pressed = next.pressed[index];
            if self.pressed[index] != pressed {
                events.push(InputEvent::GamepadButton {
                    seat,
                    button,
                    pressed,
                    repeat: false,
                });
            }
        }
        if self.direction != next.direction {
            events.push(InputEvent::GamepadNavigationHold {
                seat,
                direction: next.direction,
            });
        }
        for (index, axis) in AXES.into_iter().enumerate() {
            let value = next.axes[index];
            if self.axes[index] != value {
                events.push(InputEvent::GamepadAxis { seat, axis, value });
            }
        }
        *self = next;
    }
}

#[derive(Debug)]
struct Pad {
    id: String,
    seat: SeatId,
    family: BrowserGamepadFamily,
    controls: Controls,
}

/// Poll complete frames. Connected slots keep their seats when another pad disappears.
#[derive(Debug, Default)]
pub struct BrowserGamepadPoller {
    pads: BTreeMap<u32, Pad>,
}

impl BrowserGamepadPoller {
    pub fn seat(&self, index: u32) -> Option<SeatId> {
        self.pads.get(&index).map(|pad| pad.seat)
    }

    /// Prompt metadata for the host to apply with UiTree::set_controller_glyph_family_for_seat.
    pub fn glyphs(&self) -> impl Iterator<Item = (SeatId, ControllerGlyphFamily)> + '_ {
        self.pads
            .values()
            .map(|pad| (pad.seat, pad.family.glyphs()))
    }

    /// Release missing, replaced and unmapped devices before assigning vacant seats by index.
    pub fn poll(&mut self, snapshots: &[BrowserGamepadSnapshot]) -> Vec<InputEvent> {
        let mut events = Vec::new();
        let active = || {
            snapshots
                .iter()
                .filter(|pad| pad.connected && pad.standard_mapping)
        };
        self.pads.retain(|&index, pad| {
            let keep = active().any(|sample| sample.index == index && sample.id == pad.id);
            if !keep {
                pad.controls
                    .update(pad.seat, Controls::default(), &mut events);
            }
            keep
        });
        while let Some(sample) = active()
            .filter(|pad| !self.pads.contains_key(&pad.index))
            .min_by_key(|pad| pad.index)
        {
            let mut seat = SeatId::PRIMARY;
            while self.pads.values().any(|pad| pad.seat == seat) {
                seat.0 += 1;
            }
            self.pads.insert(
                sample.index,
                Pad {
                    id: sample.id.clone(),
                    seat,
                    family: BrowserGamepadFamily::from_id(&sample.id),
                    controls: Controls::default(),
                },
            );
        }
        for (&index, pad) in &mut self.pads {
            if let Some(sample) = active().find(|sample| sample.index == index) {
                pad.controls
                    .update(pad.seat, Controls::sample(sample), &mut events);
            }
        }
        events
    }

    /// Release all controls on blur or visibility loss. Resume polling when visible and focused.
    pub fn reset(&mut self) -> Vec<InputEvent> {
        let mut events = Vec::new();
        for pad in self.pads.values_mut() {
            pad.controls
                .update(pad.seat, Controls::default(), &mut events);
        }
        events
    }

    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    pub fn poll_navigator(&mut self, navigator: &web_sys::Navigator) -> Vec<InputEvent> {
        use wasm_bindgen::JsCast;
        use web_sys::{Gamepad, GamepadButton, GamepadMappingType};

        let Ok(slots) = navigator.get_gamepads() else {
            return self.poll(&[]);
        };
        let mut snapshots = Vec::new();
        for slot in slots.iter() {
            let Ok(pad) = slot.dyn_into::<Gamepad>() else {
                continue;
            };
            if !pad.connected() || pad.mapping() != GamepadMappingType::Standard {
                continue;
            }
            let buttons: js_sys::Array = pad.buttons();
            snapshots.push(BrowserGamepadSnapshot {
                buttons: buttons
                    .iter()
                    .take(16)
                    .map(|button| {
                        button
                            .dyn_into::<GamepadButton>()
                            .map_or((false, 0.0), |button| {
                                (button.pressed(), button.value() as f32)
                            })
                    })
                    .collect(),
                axes: pad
                    .axes()
                    .iter()
                    .take(4)
                    .map(|axis| axis.as_f64().unwrap_or_default() as f32)
                    .collect(),
                ..BrowserGamepadSnapshot::standard(pad.index(), pad.id())
            });
        }
        self.poll(&snapshots)
    }
}
