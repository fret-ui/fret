#![warn(missing_docs)]

use std::time::{Duration, Instant};

use super::TitlebarPlatform;
use crate::{ClientTitlebarConfig, HostCommand, HostConfig, HostWindowId, ResizeDirection};
use fret_core::{CursorIcon, InputDeviceId, PointerButton};
use winit::dpi::PhysicalPosition;
use winit::event::{ButtonSource, DeviceId, MouseButton, PointerKind, PointerSource, WindowEvent};

pub(in crate::session) use crate::driver_core::PlatformDevice;

/// Hit-test a half-open logical client rectangle. Overlapping opposing borders
/// split at the midpoint so small windows retain all four corners.
pub fn frameless_resize_direction(
    [x, y]: [f32; 2],
    [width, height]: [f32; 2],
    border_width: f32,
) -> Option<ResizeDirection> {
    use ResizeDirection::*;
    if ![x, y, width, height, border_width]
        .into_iter()
        .all(f32::is_finite)
        || border_width <= 0.
        || !(0.0..width).contains(&x)
        || !(0.0..height).contains(&y)
    {
        return None;
    }
    let edge = |p: f32, extent: f32| {
        let band = border_width.min(extent * 0.5);
        if p < band {
            -1
        } else if p >= extent - band {
            1
        } else {
            0
        }
    };
    Some(match (edge(x, width), edge(y, height)) {
        (-1, -1) => NorthWest,
        (1, -1) => NorthEast,
        (-1, 1) => SouthWest,
        (1, 1) => SouthEast,
        (0, -1) => North,
        (0, 1) => South,
        (-1, 0) => West,
        (1, 0) => East,
        _ => return None,
    })
}

/// Cursor shared by the two ends of each native resize axis.
pub fn resize_direction_cursor(direction: ResizeDirection) -> CursorIcon {
    use ResizeDirection::*;
    match direction {
        NorthWest | SouthEast => CursorIcon::NwseResize,
        NorthEast | SouthWest => CursorIcon::NeswResize,
        North | South => CursorIcon::NsResize,
        West | East => CursorIcon::EwResize,
    }
}

#[derive(Clone, Copy, Debug)]
struct EmptyPress {
    device: InputDeviceId,
    at: Instant,
    point: [f32; 2],
    generation: u64,
    size: [f32; 2],
}

/// Per-window titlebar input state. Native windows sample the OS before input.
/// Headless hosts can supply the same state and their own monotonic timestamps.
#[derive(Clone, Copy, Debug)]
pub struct TitlebarState {
    pub(in crate::session) window: HostWindowId,
    pub(in crate::session) enabled: bool,
    pub(in crate::session) size: [f32; 2],
    platform: TitlebarPlatform,
    maximized: bool,
    fullscreen: bool,
    resizable: bool,
    cursor: Option<CursorIcon>,
    previous: Option<EmptyPress>,
    claimed: Option<InputDeviceId>,
}

impl TitlebarState {
    /// Start a window lifetime with its logical client size and frame policy.
    pub fn new(window: HostWindowId, config: &HostConfig) -> Self {
        Self::from_frame(
            window,
            config.client_titlebar,
            config.resizable,
            [config.width as f32, config.height as f32],
        )
    }

    pub(super) fn from_frame(
        window: HostWindowId,
        enabled: bool,
        resizable: bool,
        size: [f32; 2],
    ) -> Self {
        Self {
            window,
            enabled,
            size,
            platform: TitlebarPlatform::current(),
            maximized: false,
            fullscreen: false,
            resizable,
            cursor: None,
            previous: None,
            claimed: None,
        }
    }

    /// Select a frame convention for a headless host. Defaults to the current platform.
    #[must_use]
    pub fn with_platform(mut self, platform: TitlebarPlatform) -> Self {
        self.reset();
        self.platform = platform;
        self
    }

    /// Update observed window flags, including changes made outside the host.
    pub fn set_window_state(&mut self, maximized: bool, fullscreen: bool, resizable: bool) {
        if (self.maximized, self.fullscreen, self.resizable) != (maximized, fullscreen, resizable) {
            self.reset();
            self.maximized = maximized;
            self.fullscreen = fullscreen;
            self.resizable = resizable;
        }
    }

    pub(in crate::session) fn observe_geometry(&mut self, event: &WindowEvent) {
        if matches!(
            event,
            WindowEvent::Moved(_)
                | WindowEvent::SurfaceResized(_)
                | WindowEvent::ScaleFactorChanged { .. }
        ) {
            self.reset();
        }
    }

    /// Forget click history and cursor on focus loss, geometry, modal or slot changes.
    pub fn reset(&mut self) {
        self.previous = None;
        self.cursor = None;
        self.claimed = None;
    }

    /// The current resize cursor override, if the last hit was an eligible border.
    pub fn resize_cursor(&self) -> Option<CursorIcon> {
        self.cursor
    }

    pub(in crate::session) fn clear_cursor(&mut self) {
        self.cursor = None;
    }

    pub(in crate::session) fn awaiting_second_press(&self) -> bool {
        self.previous.is_some()
    }

    pub(in crate::session) fn claim_press(&mut self, device: InputDeviceId) {
        self.claimed = Some(device);
    }

    pub(in crate::session) fn take_release(&mut self, device: InputDeviceId) -> bool {
        self.claimed.take_if(|owner| *owner == device).is_some()
    }

    /// Classify a point in native logical coordinates using the current window
    /// size, platform and maximize eligibility, including fullscreen transitions.
    pub fn popout_hit_zone(
        &self,
        bar: &super::PopoutTitlebar,
        dpi: f64,
        point: [f32; 2],
    ) -> super::TitlebarHitZone {
        bar.window_zone(
            self.platform,
            self.size,
            dpi,
            point,
            super::PopoutWindowState {
                fullscreen: self.fullscreen,
                maximized: self.maximized,
                resizable: self.resizable,
                resize_border: Some(if self.enabled {
                    bar.policy().resize_border_width()
                } else {
                    0.
                }),
            },
        )
    }

    pub(in crate::session) fn maximize_button(&self) -> Option<HostCommand> {
        (self.resizable && !self.fullscreen).then_some(HostCommand::SetMaximized {
            window: self.window,
            maximized: !self.maximized,
        })
    }

    pub(in crate::session) fn resize_hit(
        &self,
        point: [f32; 2],
        width: f32,
    ) -> Option<ResizeDirection> {
        if !self.enabled
            || !self.platform.supports_client_resize()
            || !self.resizable
            || self.fullscreen
            || self.maximized
        {
            return None;
        }
        frameless_resize_direction(point, self.size, width)
    }

    pub(in crate::session) fn show_resize_cursor(&mut self, direction: ResizeDirection) {
        self.cursor = Some(resize_direction_cursor(direction));
    }

    pub(in crate::session) fn empty_press(
        &mut self,
        device: InputDeviceId,
        point: [f32; 2],
        at: Instant,
        (config, generation): (ClientTitlebarConfig, u64),
    ) -> Option<HostCommand> {
        let window = self.window;
        let can_toggle = config.double_click_maximize() && self.resizable && !self.fullscreen;
        if can_toggle
            && self.previous.take().is_some_and(|last| {
                last.device == device
                    && last.generation == generation
                    && last.size == self.size
                    && at.checked_duration_since(last.at).is_some_and(|elapsed| {
                        elapsed
                            <= Duration::from_millis(config.double_click_max_interval_ms().into())
                    })
                    && (point[0] - last.point[0]).hypot(point[1] - last.point[1])
                        <= config.double_click_max_distance()
            })
        {
            self.maximized = !self.maximized;
            return Some(HostCommand::SetMaximized {
                window,
                maximized: self.maximized,
            });
        }
        self.previous = can_toggle.then_some(EmptyPress {
            device,
            at,
            point,
            generation,
            size: self.size,
        });
        config
            .drag_empty_top_chrome()
            .then_some(HostCommand::DragWindow { window })
    }
}

pub(in crate::session) fn platform_device(device: Option<DeviceId>) -> PlatformDevice {
    device.map(DeviceId::into_raw)
}

#[derive(Debug, Clone, Copy)]
pub(in crate::session) struct TouchSample {
    pub device_id: PlatformDevice,
    pub id: u64,
    pub phase: ContactPhase,
    pub location: PhysicalPosition<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::session) enum ContactPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

#[derive(Clone, Copy)]
pub(in crate::session) enum MouseSample {
    Moved {
        position: PhysicalPosition<f64>,
    },
    Left,
    Button {
        position: PhysicalPosition<f64>,
        button: PointerButton,
        pressed: bool,
    },
}

pub(in crate::session) enum PlatformPointer {
    Mouse(PlatformDevice, MouseSample),
    Touch(TouchSample),
}

impl PlatformPointer {
    pub(in crate::session) fn from_winit(event: &WindowEvent) -> Option<Self> {
        use WindowEvent::{PointerButton as Button, PointerEntered, PointerLeft, PointerMoved};

        let mouse = |id, sample| Some(Self::Mouse(platform_device(id), sample));
        let touch = |id, finger: winit::event::FingerId, phase, location| {
            Some(Self::Touch(TouchSample {
                device_id: platform_device(id),
                id: finger.into_raw() as u64,
                phase,
                location,
            }))
        };
        match event {
            PointerEntered {
                device_id,
                position,
                kind: PointerKind::Mouse | PointerKind::Unknown,
                ..
            } => mouse(
                *device_id,
                MouseSample::Moved {
                    position: *position,
                },
            ),
            PointerMoved {
                device_id,
                position,
                source: PointerSource::Mouse | PointerSource::Unknown,
                ..
            } => mouse(
                *device_id,
                MouseSample::Moved {
                    position: *position,
                },
            ),
            PointerLeft {
                device_id,
                kind: PointerKind::Mouse | PointerKind::Unknown,
                ..
            } => mouse(*device_id, MouseSample::Left),
            Button {
                device_id,
                position,
                button: ButtonSource::Mouse(button),
                state,
                ..
            } => mouse(
                *device_id,
                MouseSample::Button {
                    position: *position,
                    button: mouse_button(*button),
                    pressed: state.is_pressed(),
                },
            ),
            Button {
                device_id,
                position,
                button: ButtonSource::Unknown(code),
                state,
                ..
            } => mouse(
                *device_id,
                MouseSample::Button {
                    position: *position,
                    button: PointerButton::Other(*code),
                    pressed: state.is_pressed(),
                },
            ),
            // Touch enters before its press. A leave without a release cancels that contact.
            Button {
                device_id,
                position,
                button: ButtonSource::Touch { finger_id, .. },
                state,
                ..
            } => {
                let phase = if state.is_pressed() {
                    ContactPhase::Started
                } else {
                    ContactPhase::Ended
                };
                touch(*device_id, *finger_id, phase, *position)
            }
            PointerMoved {
                device_id,
                position,
                source: PointerSource::Touch { finger_id, .. },
                ..
            } => touch(*device_id, *finger_id, ContactPhase::Moved, *position),
            PointerLeft {
                device_id,
                position,
                kind: PointerKind::Touch(finger_id),
                ..
            } => touch(
                *device_id,
                *finger_id,
                ContactPhase::Cancelled,
                position.unwrap_or_default(),
            ),
            _ => None,
        }
    }
}

pub(in crate::session) fn mouse_button(button: MouseButton) -> PointerButton {
    match button {
        MouseButton::Left => PointerButton::Primary,
        MouseButton::Right => PointerButton::Secondary,
        MouseButton::Middle => PointerButton::Middle,
        MouseButton::Back => PointerButton::Back,
        MouseButton::Forward => PointerButton::Forward,
        other => PointerButton::Other(u16::from(other as u8) + 1),
    }
}

#[test]
fn native_navigation_buttons_keep_their_identity() {
    assert_eq!(mouse_button(MouseButton::Back), PointerButton::Back);
    assert_eq!(mouse_button(MouseButton::Forward), PointerButton::Forward);
}
