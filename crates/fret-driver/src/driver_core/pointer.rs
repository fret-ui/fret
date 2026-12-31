use std::{collections::HashMap, time::Duration};

use fret_core::input::{InputDeviceId, PhysicalSequenceId, PointerSequenceKey};
use fret_core::{PointerButton, PointerId};

use super::Instant;
use crate::HostWindowId;

/// Adapter identifier before the host assigns an input device ID.
pub type PlatformDevice = Option<i64>;

/// Device, pointer, button, and sequence identifying a single press lifetime.
pub type PhysicalPress = PointerSequenceKey;

/// Press origin retained so release can be reconciled across native callbacks.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct NativePress<Position> {
    /// Unique sequence for this button press.
    pub id: PhysicalPress,
    /// Window in which the press began.
    pub window: HostWindowId,
    /// Cursor position at press time when known and inside the window.
    pub position: Option<Position>,
}

impl<Position> NativePress<Position> {
    /// Captures the physical press and its optional in-window position.
    pub fn new(id: PhysicalPress, window: HostWindowId, position: Option<Position>) -> Self {
        Self {
            id,
            window,
            position,
        }
    }
}

/// Session-local device identities, active presses, cursor baselines, and deferred releases.
#[derive(Debug, Default)]
pub struct PointerSequences<Position> {
    devices: HashMap<PlatformDevice, InputDeviceId>,
    presses: HashMap<(InputDeviceId, PointerId, PointerButton), NativePress<Position>>,
    cursors: HashMap<(HostWindowId, InputDeviceId), NativeCursor<Position>>,
    cursor_windows: HashMap<InputDeviceId, HostWindowId>,
    last_cursor: Option<(HostWindowId, InputDeviceId)>,
    releases: Vec<NativePress<Position>>,
    serial: u64,
    epoch: Option<Instant>,
}

/// Last cursor observation for a window and device pair.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct NativeCursor<Position> {
    /// Most recent native position, if observed.
    pub position: Option<Position>,
    /// Whether the cursor has left the window since the last entry.
    pub outside: bool,
}

impl<Position> Default for NativeCursor<Position> {
    /// Starts without a cursor observation, even for position types without a default.
    fn default() -> Self {
        Self {
            position: None,
            outside: false,
        }
    }
}

impl<Position: Copy + Default> PointerSequences<Position> {
    /// Interns a native device identifier, using the default device for anonymous input.
    pub fn device(&mut self, device: PlatformDevice) -> InputDeviceId {
        if device.is_none() {
            return InputDeviceId::DEFAULT;
        }
        let index = self.devices.len() as u64 + 1;
        *self.devices.entry(device).or_insert(InputDeviceId(index))
    }

    /// Allocates the next physical sequence shared by presses and scroll gestures.
    pub fn sequence(&mut self) -> PhysicalSequenceId {
        self.serial += 1;
        PhysicalSequenceId(self.serial)
    }

    /// Measures saturated nanoseconds from the first supplied instant.
    pub fn time_ns(&mut self, now: Instant) -> u64 {
        let epoch = *self.epoch.get_or_insert(now);
        u64::try_from(now.saturating_duration_since(epoch).as_nanos()).unwrap_or(u64::MAX)
    }

    /// Converts an input timestamp back to an instant if the epoch and sum are available.
    pub fn instant_at(&self, time_ns: u64) -> Option<Instant> {
        self.epoch?.checked_add(Duration::from_nanos(time_ns))
    }

    /// Starts a fresh sequence and captures the window's current in-bounds cursor position.
    pub fn begin_press(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
        window: HostWindowId,
    ) -> NativePress<Position> {
        let id = PhysicalPress {
            device,
            pointer,
            button,
            sequence: self.sequence(),
        };
        let cursor = self.cursor(window, device);
        let press = NativePress {
            id,
            window,
            position: cursor.position.filter(|_| !cursor.outside),
        };
        self.presses.insert((device, pointer, button), press);
        press
    }

    /// Looks up the device's active primary mouse press.
    pub fn primary_press(&self, device: InputDeviceId) -> Option<NativePress<Position>> {
        self.press(device, PointerId::Mouse, PointerButton::Primary)
    }

    /// Returns the current press for a specific device, pointer, and button.
    pub fn press(
        &self,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
    ) -> Option<NativePress<Position>> {
        self.presses.get(&(device, pointer, button)).copied()
    }

    /// Removes and returns the matching active press, if any.
    pub fn end_press(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        button: PointerButton,
    ) -> Option<NativePress<Position>> {
        self.presses.remove(&(device, pointer, button))
    }

    /// Queues the current primary press once for deferred release reconciliation.
    pub fn note_primary_release(&mut self, device: InputDeviceId) {
        if let Some(press) = self.primary_press(device)
            && !self.releases.iter().any(|pending| pending.id == press.id)
        {
            self.releases.push(press);
        }
    }

    /// Drains raw releases for comparison with native window events.
    pub fn take_releases(&mut self) -> Vec<NativePress<Position>> {
        std::mem::take(&mut self.releases)
    }

    /// A native window release or a subsequent press can supersede a raw release.
    pub fn reconcile_release(
        &mut self,
        released: NativePress<Position>,
    ) -> Option<NativePress<Position>> {
        let press = released.id;
        let key = (press.device, press.pointer, press.button);
        if self.presses.get(&key)?.id != press {
            return None;
        }
        self.presses.remove(&key)
    }

    /// Drops all presses, queued releases, and cursor observations for a retired window.
    pub fn forget_window(&mut self, window: HostWindowId) {
        self.presses.retain(|_, press| press.window != window);
        self.releases.retain(|press| press.window != window);
        self.cursors.retain(|&(id, _), _| id != window);
        self.cursor_windows.retain(|_, id| *id != window);
        if self.last_cursor.is_some_and(|(id, _)| id == window) {
            self.last_cursor = None;
        }
    }

    /// Drops presses in the window unless the caller confirms their capture is retained.
    pub fn forget_uncaptured_presses(
        &mut self,
        window: HostWindowId,
        retained: impl Fn(PhysicalPress) -> bool,
    ) {
        self.presses
            .retain(|_, press| press.window != window || retained(press.id));
    }

    /// Reads a window's cursor state, defaulting to an unknown position.
    pub fn cursor(&self, window: HostWindowId, device: InputDeviceId) -> NativeCursor<Position> {
        self.cursors
            .get(&(window, device))
            .copied()
            .unwrap_or_default()
    }

    /// Borrows or creates a cursor baseline for this window and device.
    pub fn cursor_mut(
        &mut self,
        window: HostWindowId,
        device: InputDeviceId,
    ) -> &mut NativeCursor<Position> {
        self.cursors.entry((window, device)).or_default()
    }

    /// Records the latest cursor source globally and for this device.
    pub fn note_cursor(&mut self, window: HostWindowId, device: InputDeviceId) {
        self.cursor_windows.insert(device, window);
        self.last_cursor = Some((window, device));
    }

    /// Checks whether this pair supplied the session's most recent cursor observation.
    pub fn has_cursor_from(&self, window: HostWindowId, device: InputDeviceId) -> bool {
        self.last_cursor == Some((window, device))
    }

    /// Returns the last window reporting cursor activity for the device.
    pub fn cursor_window(&self, device: InputDeviceId) -> Option<HostWindowId> {
        self.cursor_windows.get(&device).copied()
    }
}
