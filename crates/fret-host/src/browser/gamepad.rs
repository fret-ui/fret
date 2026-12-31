use std::collections::BTreeMap;

use fret_core::{
    GamepadAxis, InputEvent, KeyCode, NavDirection, NodeId, SeatId, UiTree,
    behaviors::ControllerGlyphFamily,
};

/// One W3C gamepad slot. Buttons retain their original indices and analog values.
#[derive(Debug, Default, Clone, PartialEq)]
#[non_exhaustive]
pub struct BrowserGamepadSnapshot {
    /// Browser gamepad slot.
    pub index: u32,
    /// Device identification string.
    pub id: String,
    /// Whether the device is currently connected.
    pub connected: bool,
    /// Whether the browser uses the standard button and axis layout.
    pub standard_mapping: bool,
    /// Pressed state and analog value for each button.
    pub buttons: Vec<(bool, f32)>,
    /// Signed analog axis values.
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
    /// Fallback button labels.
    Generic,
    /// PlayStation button labels.
    PlayStation,
    /// Nintendo button labels.
    Nintendo,
    /// Xbox button labels.
    Xbox,
}

impl BrowserGamepadFamily {
    /// Infer a controller family from the reported identifier.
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

    /// Resolve the controller's button glyph set.
    pub fn glyphs(self) -> ControllerGlyphFamily {
        match self {
            Self::Generic | Self::Xbox => ControllerGlyphFamily::Xbox,
            Self::PlayStation => ControllerGlyphFamily::PlayStation,
            Self::Nintendo => ControllerGlyphFamily::Nintendo,
        }
    }
}

/// A complete browser gamepad lifecycle event in dispatch order.
#[derive(Debug, Clone, PartialEq)]
pub enum BrowserGamepadEvent {
    /// Assign glyphs before delivering the device's first input.
    Connected {
        /// Input seat allocated to the controller.
        seat: SeatId,
        /// Labels to display in input prompts.
        glyph_family: ControllerGlyphFamily,
    },
    /// Route one normalized input through the retained tree.
    Input(InputEvent),
    /// Retire the seat after all neutral releases for the device.
    Disconnected {
        /// Seat released by the disconnected controller.
        seat: SeatId,
    },
}

impl BrowserGamepadEvent {
    /// Applies this lifecycle event to a retained tree.
    pub fn apply_to(&self, tree: &mut UiTree, root: NodeId) -> bool {
        match self {
            Self::Connected { seat, glyph_family } => {
                tree.set_controller_glyph_family_for_seat(*seat, *glyph_family);
                false
            }
            Self::Input(input) => {
                tree.dispatch(root, input.clone(), Default::default())
                    .consumed
            }
            Self::Disconnected { seat } => {
                tree.disconnect_gamepad_seat(*seat);
                false
            }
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

    fn update(&mut self, seat: SeatId, next: Self, events: &mut Vec<BrowserGamepadEvent>) {
        for (index, button) in BUTTONS.into_iter().enumerate() {
            let pressed = next.pressed[index];
            if self.pressed[index] != pressed {
                events.push(BrowserGamepadEvent::Input(InputEvent::GamepadButton {
                    seat,
                    button,
                    pressed,
                    repeat: false,
                }));
            }
        }
        if self.direction != next.direction {
            events.push(BrowserGamepadEvent::Input(
                InputEvent::GamepadNavigationHold {
                    seat,
                    direction: next.direction,
                },
            ));
        }
        for (index, axis) in AXES.into_iter().enumerate() {
            let value = next.axes[index];
            if self.axes[index] != value {
                events.push(BrowserGamepadEvent::Input(InputEvent::GamepadAxis {
                    seat,
                    axis,
                    value,
                }));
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
    events: Vec<BrowserGamepadEvent>,
    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    snapshots: Vec<BrowserGamepadSnapshot>,
    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    navigator_identities: Vec<wasm_bindgen::JsValue>,
    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    navigator_count: usize,
    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    navigator_buttons: [(bool, f32); 16],
    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    navigator_axes: [f32; 4],
}

impl BrowserGamepadPoller {
    /// Look up the current seat for a browser slot.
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
        self.poll_events(snapshots)
            .iter()
            .filter_map(|event| match event {
                BrowserGamepadEvent::Input(input) => Some(input.clone()),
                BrowserGamepadEvent::Connected { .. }
                | BrowserGamepadEvent::Disconnected { .. } => None,
            })
            .collect()
    }

    /// Polls one complete frame and returns lifecycle events in dispatch order.
    pub fn poll_events(&mut self, snapshots: &[BrowserGamepadSnapshot]) -> &[BrowserGamepadEvent] {
        self.events.clear();
        let active = || {
            snapshots
                .iter()
                .filter(|pad| pad.connected && pad.standard_mapping)
        };
        let mut disconnected = Vec::new();
        self.pads.retain(|&index, pad| {
            let keep = active().any(|sample| sample.index == index && sample.id == pad.id);
            if !keep {
                pad.controls
                    .update(pad.seat, Controls::default(), &mut self.events);
                disconnected.push(pad.seat);
            }
            keep
        });
        for seat in disconnected {
            self.events.push(BrowserGamepadEvent::Disconnected { seat });
        }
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
            let pad = self.pads.get(&sample.index).expect("inserted gamepad");
            self.events.push(BrowserGamepadEvent::Connected {
                seat: pad.seat,
                glyph_family: pad.family.glyphs(),
            });
        }
        for (&index, pad) in &mut self.pads {
            if let Some(sample) = active().find(|sample| sample.index == index) {
                pad.controls
                    .update(pad.seat, Controls::sample(sample), &mut self.events);
            }
        }
        &self.events
    }

    /// Release all controls on blur or visibility loss. Resume polling when visible and focused.
    pub fn reset(&mut self) -> Vec<InputEvent> {
        let mut events = Vec::new();
        for pad in self.pads.values_mut() {
            let mut lifecycle = Vec::new();
            pad.controls
                .update(pad.seat, Controls::default(), &mut lifecycle);
            events.extend(lifecycle.into_iter().filter_map(|event| match event {
                BrowserGamepadEvent::Input(input) => Some(input),
                BrowserGamepadEvent::Connected { .. }
                | BrowserGamepadEvent::Disconnected { .. } => None,
            }));
        }
        events
    }

    #[cfg(all(
        target_arch = "wasm32",
        any(feature = "backend-cpu", feature = "backend-wgpu")
    ))]
    /// Read navigator gamepads and emit changes since the last poll.
    pub fn poll_navigator(&mut self, navigator: &web_sys::Navigator) -> Vec<InputEvent> {
        use wasm_bindgen::JsCast;
        use web_sys::{Gamepad, GamepadButton, GamepadMappingType};

        let Ok(slots) = navigator.get_gamepads() else {
            return self.poll(&[]);
        };
        self.navigator_count = 0;
        for slot in slots.iter() {
            let Ok(pad) = slot.dyn_into::<Gamepad>() else {
                continue;
            };
            if !pad.connected() || pad.mapping() != GamepadMappingType::Standard {
                continue;
            }
            let buttons: js_sys::Array = pad.buttons();
            self.navigator_buttons.fill((false, 0.0));
            for (index, button) in buttons.iter().take(16).enumerate() {
                self.navigator_buttons[index] = button
                    .dyn_into::<GamepadButton>()
                    .map_or((false, 0.0), |button| {
                        (button.pressed(), button.value() as f32)
                    });
            }
            self.navigator_axes.fill(0.0);
            for (index, axis) in pad.axes().iter().take(4).enumerate() {
                self.navigator_axes[index] = axis.as_f64().unwrap_or_default() as f32;
            }
            let index = pad.index();
            let slot_index = self.navigator_count;
            self.navigator_count += 1;
            if slot_index == self.snapshots.len() {
                self.snapshots
                    .push(BrowserGamepadSnapshot::standard(index, ""));
                self.navigator_identities.push(wasm_bindgen::JsValue::NULL);
            }
            if self.navigator_identities[slot_index].is_null()
                || !js_sys::Object::is(&self.navigator_identities[slot_index], pad.as_ref())
            {
                self.snapshots[slot_index].id = pad.id();
                self.navigator_identities[slot_index] = wasm_bindgen::JsValue::from(pad.clone());
            }
            let snapshot = &mut self.snapshots[slot_index];
            snapshot.index = index;
            snapshot.connected = true;
            snapshot.standard_mapping = true;
            snapshot.buttons.clear();
            snapshot.buttons.extend(self.navigator_buttons);
            snapshot.axes.clear();
            snapshot.axes.extend(self.navigator_axes);
        }
        let snapshots = std::mem::take(&mut self.snapshots);
        let count = self.navigator_count;
        self.navigator_count = 0;
        let events = self.poll(&snapshots[..count]);
        self.snapshots = snapshots;
        events
    }
}
