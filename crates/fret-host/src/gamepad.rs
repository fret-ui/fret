//! Desktop gamepad polling and translation to per-seat Fret input.
//!
//! Attach a backend with [crate::HostSession::with_gamepad_backend]. Custom event loops
//! can call [NativeGamepadBackend::focus] on window focus changes and
//! [NativeGamepadBackend::poll_into] at the indicated poll deadline.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use fret_core::{
    GamepadAxis, InputEvent, NavDirection, NodeId, SeatId, UiTree, behaviors::ControllerGlyphFamily,
};

/// Controller layout inferred from the USB vendor or device name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GamepadFamily {
    /// Microsoft Xbox layout.
    Xbox,
    /// Sony PlayStation layout.
    PlayStation,
    /// Nintendo Switch layout.
    Nintendo,
    /// Unknown or unbranded controller.
    Generic,
}

impl GamepadFamily {
    /// Core uses Xbox prompts for gamepads without a known layout.
    pub fn glyphs(self) -> ControllerGlyphFamily {
        match self {
            Self::PlayStation => ControllerGlyphFamily::PlayStation,
            Self::Nintendo => ControllerGlyphFamily::Nintendo,
            Self::Xbox | Self::Generic => ControllerGlyphFamily::Xbox,
        }
    }
}

/// Identity supplied by a source at connection time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamepadDeviceInfo {
    id: usize,
    name: String,
    vendor: Option<u16>,
}

impl GamepadDeviceInfo {
    /// The source must keep the ID stable until disconnection.
    pub fn new(id: usize, name: impl Into<String>, vendor: Option<u16>) -> Self {
        Self {
            id,
            name: name.into(),
            vendor,
        }
    }

    /// Source-local device identifier.
    pub fn id(&self) -> usize {
        self.id
    }

    /// Human-readable name reported by the platform.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// USB vendor ID when supplied by the platform.
    pub fn vendor_id(&self) -> Option<u16> {
        self.vendor
    }

    /// Prefer known vendor IDs to names from compatibility drivers.
    pub fn family(&self) -> GamepadFamily {
        match self.vendor {
            Some(0x054c) => return GamepadFamily::PlayStation,
            Some(0x057e) => return GamepadFamily::Nintendo,
            Some(0x045e) => return GamepadFamily::Xbox,
            _ => {}
        }
        let name = self.name.to_ascii_lowercase();
        let contains = |aliases: &[&str]| aliases.iter().any(|&alias| name.contains(alias));
        if contains(&[
            "dualsense",
            "dualshock",
            "dual shock",
            "playstation",
            "sony",
        ]) {
            GamepadFamily::PlayStation
        } else if contains(&["nintendo", "switch pro", "joy-con", "joycon"]) {
            GamepadFamily::Nintendo
        } else if contains(&["xbox", "x-box", "microsoft"]) {
            GamepadFamily::Xbox
        } else {
            GamepadFamily::Generic
        }
    }
}

/// One device transition. Button numbers follow the standard Gamepad layout.
#[derive(Debug, Clone, PartialEq)]
pub enum GamepadHardwareEvent {
    /// Register a device before reporting its controls.
    Connected(GamepadDeviceInfo),
    /// Release the device's controls and free its seat.
    Disconnected(usize),
    /// Digital transition, including D-pad buttons.
    Button {
        /// Source-local device ID.
        device: usize,
        /// South, east, west, north, L1, R1, L2, R2, select, start, L3, R3,
        /// D-pad up, down, left, right (indices 0 through 15).
        button: u8,
        /// Current state.
        pressed: bool,
    },
    /// Normalized sample. Positive Y points down, triggers range from zero to one.
    Axis {
        /// Source-local device ID.
        device: usize,
        /// Logical control.
        axis: GamepadAxis,
        /// Absolute axis position.
        value: f32,
    },
}

/// A nonblocking source. Emit a bounded batch in hardware order, including hotplug events.
pub trait GamepadSource {
    /// Poll available events, including devices already connected on the first call.
    fn poll(&mut self, emit: &mut dyn FnMut(GamepadHardwareEvent));

    /// Return the next desired wakeup for an event-driven host.
    fn poll_deadline(&self, now: Instant) -> Option<Instant> {
        Some(now + Duration::from_millis(8))
    }
}

/// Seat lifecycle and input in dispatch order. Releases precede seat retirement.
#[derive(Debug, Clone, PartialEq)]
pub enum GamepadEvent {
    /// Set the seat's glyph family before delivering its first input.
    Connected(SeatId, GamepadFamily),
    /// Dispatch through the host's normal input path.
    Input(InputEvent),
    /// Retire the seat before an incoming device reuses its number.
    Disconnected(SeatId),
}

impl GamepadEvent {
    /// Applies lifecycle state in event order and returns input for normal dispatch.
    pub fn apply_to(&self, tree: &mut UiTree, _root: NodeId) -> Option<InputEvent> {
        match self {
            Self::Connected(seat, family) => {
                tree.set_controller_glyph_family_for_seat(*seat, family.glyphs())
            }
            Self::Input(input) => return Some(input.clone()),
            Self::Disconnected(seat) => tree.disconnect_gamepad_seat(*seat),
        }
        None
    }

    fn keep_on_blur(&self) -> bool {
        match self {
            Self::Input(InputEvent::GamepadButton { pressed, .. }) => !pressed,
            Self::Input(InputEvent::GamepadNavigationHold { direction, .. }) => direction.is_none(),
            Self::Input(InputEvent::GamepadAxis { value, .. }) => *value == 0.0,
            _ => true,
        }
    }
}

const AXES: [GamepadAxis; 6] = [
    GamepadAxis::LeftStickX,
    GamepadAxis::LeftStickY,
    GamepadAxis::RightStickX,
    GamepadAxis::RightStickY,
    GamepadAxis::L2,
    GamepadAxis::R2,
];

#[derive(Debug)]
struct Controller {
    device: GamepadDeviceInfo,
    seat: SeatId,
    buttons: [bool; 16],
    axes: [f32; AXES.len()],
}

impl Controller {
    fn direction(&self) -> Option<NavDirection> {
        use NavDirection::{Down, Left, Right, Up};
        [(12, Up), (15, Right), (13, Down), (14, Left)]
            .into_iter()
            .find_map(|(button, direction)| self.buttons[button].then_some(direction))
    }

    fn button(&mut self, button: u8, pressed: bool) -> Option<InputEvent> {
        let previous = self.direction();
        let state = self.buttons.get_mut(usize::from(button))?;
        if *state == pressed {
            return None;
        }
        *state = pressed;
        if let Some(button) = crate::gamepad_button_key(button) {
            return Some(InputEvent::GamepadButton {
                seat: self.seat,
                button,
                pressed,
                repeat: false,
            });
        }
        let direction = self.direction();
        (previous != direction).then_some(InputEvent::GamepadNavigationHold {
            seat: self.seat,
            direction,
        })
    }

    fn axis(&mut self, axis: GamepadAxis, value: f32) -> Option<InputEvent> {
        let value = axis.sanitize(value);
        let previous = std::mem::replace(&mut self.axes[axis as usize], value);
        (previous != value).then_some(InputEvent::GamepadAxis {
            seat: self.seat,
            axis,
            value,
        })
    }

    fn reset(&mut self, events: &mut VecDeque<GamepadEvent>) {
        if self.direction().is_some() {
            self.buttons[12..].fill(false);
            events.push_back(GamepadEvent::Input(InputEvent::GamepadNavigationHold {
                seat: self.seat,
                direction: None,
            }));
        }
        for axis in AXES {
            if let Some(input) = self.axis(axis, 0.0) {
                events.push_back(GamepadEvent::Input(input));
            }
        }
        for button in 0..12 {
            if let Some(input) = self.button(button, false) {
                events.push_back(GamepadEvent::Input(input));
            }
        }
    }
}

/// Stable device assignments, in seat order. New devices take the lowest vacant seat.
#[derive(Debug, Default)]
pub struct GamepadSeatMap {
    slots: Vec<Option<Controller>>,
}

impl GamepadSeatMap {
    /// Look up a connected device's seat.
    pub fn seat(&self, device: usize) -> Option<SeatId> {
        self.slots
            .iter()
            .flatten()
            .find(|pad| pad.device.id == device)
            .map(|pad| pad.seat)
    }

    /// Look up the device currently assigned to a seat.
    pub fn device(&self, seat: SeatId) -> Option<&GamepadDeviceInfo> {
        Some(&self.slots.get(seat.0 as usize)?.as_ref()?.device)
    }

    fn controller(&mut self, device: usize) -> Option<&mut Controller> {
        self.slots
            .iter_mut()
            .flatten()
            .find(|pad| pad.device.id == device)
    }

    fn translate(
        &mut self,
        event: GamepadHardwareEvent,
        focused: bool,
        events: &mut VecDeque<GamepadEvent>,
    ) {
        let input = match event {
            GamepadHardwareEvent::Connected(device) => {
                if self.seat(device.id).is_some() {
                    return;
                }
                let index = self
                    .slots
                    .iter()
                    .position(Option::is_none)
                    .unwrap_or(self.slots.len());
                let Ok(number) = u32::try_from(index) else {
                    return;
                };
                let seat = SeatId(number);
                if index == self.slots.len() {
                    self.slots.push(None);
                }
                events.push_back(GamepadEvent::Connected(seat, device.family()));
                self.slots[index] = Some(Controller {
                    device,
                    seat,
                    buttons: [false; 16],
                    axes: [0.0; AXES.len()],
                });
                return;
            }
            GamepadHardwareEvent::Disconnected(device) => {
                if let Some(seat) = self.seat(device)
                    && let Some(mut pad) = self.slots[seat.0 as usize].take()
                {
                    pad.reset(events);
                    events.push_back(GamepadEvent::Disconnected(seat));
                }
                return;
            }
            _ if !focused => return,
            GamepadHardwareEvent::Button {
                device,
                button,
                pressed,
            } => self
                .controller(device)
                .and_then(|pad| pad.button(button, pressed)),
            GamepadHardwareEvent::Axis {
                device,
                axis,
                value,
            } => self
                .controller(device)
                .and_then(|pad| pad.axis(axis, value)),
        };
        if let Some(input) = input {
            events.push_back(GamepadEvent::Input(input));
        }
    }
}

/// Desktop gamepad adapter. Native polling is opt-in and can be replaced by a custom source.
pub struct NativeGamepadBackend {
    source: Option<Box<dyn GamepadSource>>,
    seats: GamepadSeatMap,
    pending: VecDeque<GamepadEvent>,
    focused: bool,
}

impl std::fmt::Debug for NativeGamepadBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeGamepadBackend")
            .field("seats", &self.seats)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl Default for NativeGamepadBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeGamepadBackend {
    /// Use Linux joystick devices or the optional Windows/macOS gamepad feature.
    /// Returns an idle backend when the platform source is unavailable.
    pub fn new() -> Self {
        #[cfg(target_os = "linux")]
        let source = Some(Box::<linux::Joysticks>::default() as Box<dyn GamepadSource>);
        #[cfg(all(feature = "gamepad", any(target_os = "macos", target_os = "windows")))]
        let source = gilrs_source::open();
        #[cfg(not(any(
            target_os = "linux",
            all(feature = "gamepad", any(target_os = "macos", target_os = "windows"))
        )))]
        let source = None;
        Self::from_source(source)
    }

    /// Attach a synthetic or engine-owned source instead of polling native hardware.
    pub fn with_source(source: impl GamepadSource + 'static) -> Self {
        Self::from_source(Some(Box::new(source)))
    }

    fn from_source(source: Option<Box<dyn GamepadSource>>) -> Self {
        Self {
            source,
            seats: GamepadSeatMap::default(),
            pending: VecDeque::new(),
            focused: true,
        }
    }

    /// Current seat assignments.
    pub fn seats(&self) -> &GamepadSeatMap {
        &self.seats
    }

    /// Queue releases on blur. Continue tracking connections while suppressing controls.
    pub fn focus(&mut self, focused: bool) {
        if self.focused == focused {
            return;
        }
        if focused {
            // Discard hardware samples queued while a background window was asleep.
            while self.pump() != 0 {}
        } else {
            self.pending.retain(GamepadEvent::keep_on_blur);
            for pad in self.seats.slots.iter_mut().flatten() {
                pad.reset(&mut self.pending);
            }
        }
        self.focused = focused;
    }

    /// Earliest requested wakeup. Pending releases are immediately available.
    pub fn poll_deadline(&self, now: Instant) -> Option<Instant> {
        if !self.pending.is_empty() {
            return Some(now);
        }
        self.source.as_ref()?.poll_deadline(now)
    }

    fn pump(&mut self) -> usize {
        let mut count = 0;
        if let Some(source) = &mut self.source {
            source.poll(&mut |event| {
                count += 1;
                self.seats.translate(event, self.focused, &mut self.pending);
            });
        }
        count
    }

    /// Deliver one batch, including ordered lifecycle notifications for custom routing.
    pub fn poll(&mut self, mut emit: impl FnMut(GamepadEvent)) {
        let _ = self.pump();
        for event in self.pending.drain(..) {
            emit(event);
        }
    }

    /// Poll one tree, applying glyphs and retiring disconnected seats in hardware order.
    /// The callback routes input through the application's usual dispatch path.
    pub fn poll_into(
        &mut self,
        tree: &mut UiTree,
        mut dispatch: impl FnMut(&mut UiTree, InputEvent),
    ) {
        self.poll(|event| {
            if let Some(input) = event.apply_to(tree, NodeId::default()) {
                dispatch(tree, input);
            }
        });
    }

    /// Pull input only for hosts managing their own seat lifecycle.
    pub fn next_input(&mut self) -> Option<InputEvent> {
        if self.pending.is_empty() {
            self.pump();
        }
        while let Some(event) = self.pending.pop_front() {
            if let GamepadEvent::Input(input) = event {
                return Some(input);
            }
        }
        None
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{
        Duration, GamepadAxis, GamepadDeviceInfo, GamepadHardwareEvent, GamepadSource, Instant,
    };
    use std::{
        fs::{self, File, OpenOptions},
        io::{ErrorKind, Read},
        os::unix::fs::OpenOptionsExt,
    };

    #[derive(Default)]
    pub(super) struct Joysticks {
        devices: Vec<Joystick>,
        retry: Option<Instant>,
    }

    struct Joystick {
        device: usize,
        file: File,
        axes: Vec<u16>,
        keys: Vec<u16>,
    }

    // Joydev numbers controls by their position in the supported event codes.
    // Sysfs prints the most significant word first, omitting leading zeros.
    fn capabilities(path: &str, kind: &str) -> Vec<u16> {
        let Ok(bits) = fs::read_to_string(format!("{path}/capabilities/{kind}")) else {
            return Vec::new();
        };
        let mut codes = Vec::new();
        for (word, hex) in bits.split_whitespace().rev().enumerate() {
            let Ok(mask) = usize::from_str_radix(hex, 16) else {
                return Vec::new();
            };
            for bit in 0..usize::BITS {
                if mask & (1 << bit) != 0 {
                    codes.push((word * usize::BITS as usize + bit as usize) as u16);
                }
            }
        }
        codes
    }

    const MAX_JOYSTICKS: usize = 32;

    fn enumerate_devices() -> Vec<usize> {
        let mut devices = fs::read_dir("/dev/input")
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name();
                let name = name.to_str()?;
                let suffix = name.strip_prefix("js")?;
                (!suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()))
                    .then(|| suffix.parse().ok())
                    .flatten()
            })
            .collect::<Vec<_>>();
        devices.sort_unstable();
        devices.dedup();
        devices.truncate(MAX_JOYSTICKS);
        devices
    }

    impl Joystick {
        fn open(device: usize, emit: &mut dyn FnMut(GamepadHardwareEvent)) -> Option<Self> {
            #[cfg(any(
                target_arch = "mips",
                target_arch = "mips32r6",
                target_arch = "mips64",
                target_arch = "mips64r6"
            ))]
            const O_NONBLOCK: i32 = 0x80;
            #[cfg(any(target_arch = "sparc", target_arch = "sparc64"))]
            const O_NONBLOCK: i32 = 0x4000;
            #[cfg(not(any(
                target_arch = "mips",
                target_arch = "mips32r6",
                target_arch = "mips64",
                target_arch = "mips64r6",
                target_arch = "sparc",
                target_arch = "sparc64"
            )))]
            const O_NONBLOCK: i32 = 0x800;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(O_NONBLOCK)
                .open(format!("/dev/input/js{device}"))
                .ok()?;
            let path = format!("/sys/class/input/js{device}/device");
            let name = fs::read_to_string(format!("{path}/name")).unwrap_or_default();
            let vendor = fs::read_to_string(format!("{path}/id/vendor"))
                .ok()
                .and_then(|hex| u16::from_str_radix(hex.trim(), 16).ok());
            let mut keys = capabilities(&path, "key");
            keys.retain(|&code| code >= 0x120);
            if keys.is_empty() {
                keys = vec![
                    0x130, 0x131, 0x133, 0x134, 0x136, 0x137, 0x13a, 0x13b, 0x13c, 0x13d, 0x13e,
                ];
            }
            let mut axes = capabilities(&path, "abs");
            if axes.is_empty() {
                axes = vec![0, 1, 2, 3, 4, 5, 16, 17];
            }
            emit(GamepadHardwareEvent::Connected(GamepadDeviceInfo::new(
                device,
                name.trim(),
                vendor,
            )));
            Some(Self {
                device,
                file,
                axes,
                keys,
            })
        }

        fn read(&mut self, device: usize, emit: &mut dyn FnMut(GamepadHardwareEvent)) -> bool {
            for _ in 0..32 {
                let mut packet = [0; 8];
                match self.file.read(&mut packet) {
                    Ok(8) => {}
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    _ => return false,
                }
                let value = i16::from_ne_bytes([packet[4], packet[5]]);
                let index = usize::from(packet[7]);
                match packet[6] {
                    1 => {
                        if let Some(button) =
                            self.keys.get(index).copied().and_then(standard_button)
                        {
                            emit(GamepadHardwareEvent::Button {
                                device,
                                button,
                                pressed: value != 0,
                            });
                        }
                    }
                    2 => {
                        if let Some(&code) = self.axes.get(index) {
                            axis_sample(device, code, value, emit);
                        }
                    }
                    // Ignore initial snapshots to avoid activating controls on hotplug.
                    _ => {}
                }
            }
            true
        }
    }

    fn standard_button(code: u16) -> Option<u8> {
        Some(match code {
            0x130 => 0, // BTN_SOUTH
            0x131 => 1,
            0x133 => 2, // X / square on the common joydev layout
            0x134 => 3,
            0x136..=0x13b => (code - 0x136) as u8 + 4,
            0x13d => 10,
            0x13e => 11,
            0x220..=0x223 => (code - 0x220) as u8 + 12,
            _ => return None,
        })
    }

    fn axis_sample(device: usize, code: u16, raw: i16, emit: &mut dyn FnMut(GamepadHardwareEvent)) {
        let value = (f32::from(raw) / f32::from(i16::MAX)).max(-1.0);
        let axis = match code {
            0 => GamepadAxis::LeftStickX,
            1 => GamepadAxis::LeftStickY,
            2 => return super::trigger(device, GamepadAxis::L2, value, emit),
            3 => GamepadAxis::RightStickX,
            4 => GamepadAxis::RightStickY,
            5 => return super::trigger(device, GamepadAxis::R2, value, emit),
            16 | 17 => {
                let negative = if code == 16 { 14 } else { 12 };
                for (button, pressed) in [(negative, raw < 0), (negative + 1, raw > 0)] {
                    emit(GamepadHardwareEvent::Button {
                        device,
                        button,
                        pressed,
                    });
                }
                return;
            }
            _ => return,
        };
        emit(GamepadHardwareEvent::Axis {
            device,
            axis,
            value,
        });
    }

    impl GamepadSource for Joysticks {
        fn poll(&mut self, emit: &mut dyn FnMut(GamepadHardwareEvent)) {
            let now = Instant::now();
            let scan = self.retry.is_none_or(|retry| now >= retry);
            if scan {
                self.retry = Some(now + Duration::from_millis(500));
                let available = enumerate_devices();
                self.devices.retain(|pad| {
                    if available.binary_search(&pad.device).is_ok() {
                        true
                    } else {
                        emit(GamepadHardwareEvent::Disconnected(pad.device));
                        false
                    }
                });
                for device in available {
                    if self.devices.iter().any(|pad| pad.device == device) {
                        continue;
                    }
                    if let Some(pad) = Joystick::open(device, emit) {
                        self.devices.push(pad);
                    }
                }
                self.devices.sort_unstable_by_key(|pad| pad.device);
            }
            self.devices.retain_mut(|pad| {
                if pad.read(pad.device, emit) {
                    true
                } else {
                    emit(GamepadHardwareEvent::Disconnected(pad.device));
                    false
                }
            });
        }

        fn poll_deadline(&self, now: Instant) -> Option<Instant> {
            if !self.devices.is_empty() {
                Some(now + Duration::from_millis(8))
            } else {
                Some(self.retry.unwrap_or(now))
            }
        }
    }
}

#[cfg(all(feature = "gamepad", any(target_os = "macos", target_os = "windows")))]
mod gilrs_source {
    use super::{GamepadAxis, GamepadDeviceInfo, GamepadHardwareEvent, GamepadSource};
    use gilrs::{Axis, Button, EventType, Gilrs};

    struct Source {
        gilrs: Gilrs,
        enumerate: bool,
    }

    pub(super) fn open() -> Option<Box<dyn GamepadSource>> {
        Some(Box::new(Source {
            gilrs: Gilrs::new().ok()?,
            enumerate: true,
        }))
    }

    fn standard_button(button: Button) -> Option<u8> {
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

    impl GamepadSource for Source {
        fn poll(&mut self, emit: &mut dyn FnMut(GamepadHardwareEvent)) {
            use GamepadHardwareEvent::{Connected, Disconnected};
            if std::mem::take(&mut self.enumerate) {
                for (id, pad) in self.gilrs.gamepads() {
                    emit(Connected(GamepadDeviceInfo::new(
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
                        emit(Connected(GamepadDeviceInfo::new(
                            device,
                            pad.name(),
                            pad.vendor_id(),
                        )));
                    }
                    EventType::Disconnected => emit(Disconnected(device)),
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
                        Axis::LeftZ => super::trigger(device, GamepadAxis::L2, value, emit),
                        Axis::RightZ => super::trigger(device, GamepadAxis::R2, value, emit),
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
    }
}

#[cfg(any(
    target_os = "linux",
    all(feature = "gamepad", any(target_os = "macos", target_os = "windows"))
))]
fn trigger(
    device: usize,
    axis: GamepadAxis,
    signed: f32,
    emit: &mut dyn FnMut(GamepadHardwareEvent),
) {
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
