use std::cell::{Cell, RefCell};

use fret_core::{
    ActionId, InputEvent, NodeKind, NodeStyle, PointerButton, PointerId, UiTree,
    input::{InputDeviceId, PointerPhase},
};
use fret_render::Rect;
use winit::event::{ButtonSource, DeviceId, ElementState, FingerId, PointerSource, WindowEvent};

use super::*;
use crate::session::input::{NativeInput, TouchPositions, surface_input};

#[derive(Default)]
pub(in crate::session::window) struct FakeWindow {
    geometry: Option<([u32; 2], f64)>,
    redraws: Cell<usize>,
    focused: Cell<bool>,
    visible_cursor: Cell<bool>,
    grabs: RefCell<Vec<CursorGrab>>,
    release_succeeds: Cell<bool>,
    warp_succeeds: Cell<bool>,
    warps: RefCell<Vec<PhysicalPosition<f64>>>,
    pub fail_ime_enable: Cell<bool>,
    pub ime: RefCell<Vec<ImeUpdate>>,
}

impl FakeWindow {
    pub(in crate::session::window) fn with_geometry(pixels: [u32; 2], dpi: f64) -> Self {
        Self {
            geometry: Some((pixels, dpi)),
            ..Self::default()
        }
    }
}

impl PlatformWindowSeam for FakeWindow {
    type Event = WindowEvent;
    type EventLoop = ();

    fn coordinates(&self, zoom: f64) -> SurfaceCoordinates {
        let (pixels, dpi) = self.geometry.unwrap_or(([240, 80], 2.0));
        SurfaceCoordinates::new(pixels, dpi, zoom)
    }

    fn pointer_event(&self, event: &WindowEvent) -> Option<PlatformPointer> {
        PlatformPointer::from_winit(event)
    }

    fn file_drag_event(&self, _: &(), _: &mut FileDrag, _: WindowEvent, _: bool) {
        unreachable!("this fake does not have a native transfer source");
    }

    fn redraw(&self) {
        self.redraws.set(self.redraws.get() + 1);
    }

    fn focused(&self) -> bool {
        self.focused.get()
    }

    fn activate(&self) {
        self.focused.set(true);
    }

    fn cursor(&self, _: CursorIcon) {}

    fn grab(&self, mode: CursorGrab) -> bool {
        self.grabs.borrow_mut().push(mode);
        mode != CursorGrab::Release || self.release_succeeds.get()
    }

    fn cursor_visible(&self, visible: bool) {
        self.visible_cursor.set(visible);
    }

    fn warp_cursor(&self, position: PhysicalPosition<f64>) -> bool {
        self.warps.borrow_mut().push(position);
        self.warp_succeeds.get()
    }

    fn supports_surrounding_text(&self) -> bool {
        true
    }

    fn ime_update(&self, update: ImeUpdate) -> bool {
        let succeeded = !matches!(update, ImeUpdate::Enable(_)) || !self.fail_ime_enable.get();
        self.ime.borrow_mut().push(update);
        succeeded
    }
}

#[test]
fn due_deadlines_become_redraws_and_future_deadlines_are_preserved() {
    let platform = FakeWindow::default();
    let now = Instant::now();
    let interval = Duration::from_millis(16);
    let future = now + interval;
    assert_eq!(platform.redraw_before(now, None), None);
    assert_eq!(platform.redraw_before(now, Some(future)), Some(future));
    assert_eq!(platform.redraws.get(), 0);
    for deadline in [now, now - interval] {
        assert_eq!(platform.redraw_before(now, Some(deadline)), None);
    }
    assert_eq!(platform.redraws.get(), 2);
}

#[test]
fn pointer_translation_preserves_device_and_sequence_across_scaled_motion() {
    let platform = FakeWindow::default();
    let mapping = platform.coordinates(1.5).mapping();
    let mut native = NativeInput::default();
    let mut touches = TouchPositions::default();
    let now = Instant::now();
    let finger_id = FingerId::from_raw(8);
    let devices = [None, Some(DeviceId::from_raw(7))];
    let mut translate = |event| {
        let Some(PlatformPointer::Touch(touch)) = platform.pointer_event(&event) else {
            panic!("expected a touch sample");
        };
        let device = native.device(touch.device_id);
        touches
            .route(&mut native, device, mapping, touch, now)
            .unwrap()
    };
    let [first, second] = devices.map(|device_id| {
        let (event, press) = translate(WindowEvent::PointerButton {
            device_id,
            state: ElementState::Pressed,
            position: PhysicalPosition::new(30.0, 45.0),
            primary: true,
            button: ButtonSource::Touch {
                finger_id,
                force: None,
            },
            is_macos_activation_click: false,
        });
        assert_eq!(
            event,
            PointerPhase::Down(PointerButton::Primary).at(press.pointer, [10.0, 15.0])
        );
        press
    });
    assert_eq!(first.device, InputDeviceId::DEFAULT);
    assert_ne!(first.device, second.device);
    assert_ne!(first.sequence, second.sequence);
    let (event, moved) = translate(WindowEvent::PointerMoved {
        device_id: devices[1],
        position: PhysicalPosition::new(36.0, 42.0),
        primary: true,
        source: PointerSource::Touch {
            finger_id,
            force: None,
        },
    });
    assert_eq!(moved, second);
    assert_eq!(
        event,
        PointerPhase::Move([2.0, -1.0]).at(second.pointer, [12.0, 14.0])
    );
}

#[test]
fn blur_releases_native_and_retained_pointer_capture() {
    let platform = FakeWindow::default();
    platform.activate();
    assert!(platform.focused());
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 80.0, 40.0))
        .unwrap();
    tree.set_click_action(root, Some(ActionId(1)));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, [10.0, 12.0]);
    assert_eq!(surface_input(&mut ui, &down, |_| None).target, Some(root));
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_some());

    let mut owner = LockOwner::FretWidget;
    platform.focused.set(false);
    assert!(!platform.release_pointer_capture(&mut owner, true));
    surface_input(
        &mut ui,
        &InputEvent::WindowFocus(platform.focused()),
        |_| None,
    );
    assert_eq!(owner, LockOwner::None);
    assert_eq!(*platform.grabs.borrow(), [CursorGrab::Release]);
    assert!(platform.visible_cursor.get());
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert!(!ui.tree.window_has_focus(root));
}

#[test]
fn continuous_capture_retries_on_blur_and_invalidates_a_failed_restore() {
    use super::super::ContinuousGrab;
    use crate::{HostSessionDriver, PlatformEffect};

    let platform = FakeWindow::default();
    platform.activate();
    let origin = PhysicalPosition::new(22.0, 30.0);
    let mut cursor = Some(origin);
    let mut grab = ContinuousGrab::new();
    let mut owner = LockOwner::FretWidget;
    grab.begin(
        Some(origin.into()),
        [240.0, 80.0],
        |mode| platform.grab(mode),
        |_| unreachable!(),
    );
    assert!(!grab.release_pointer_capture(&platform, &mut owner, &mut cursor, false));
    assert_eq!(owner, LockOwner::None);
    assert!(platform.visible_cursor.get());
    assert!(grab.release_pending());
    assert!(grab.on_device_motion([1.0, 0.0]).is_none());
    assert!(platform.warps.borrow().is_empty());
    assert_eq!(cursor, None);
    assert_eq!(
        grab.begin(None, [240.0, 80.0], |_| unreachable!(), |_| unreachable!()),
        super::super::ContinuousGrabMode::Inactive
    );

    platform.focused.set(false);
    platform.release_succeeds.set(true);
    for effect in HostSessionDriver::platform_effects(None, None, false, !platform.focused()) {
        if matches!(effect, PlatformEffect::ReleasePointerCapture) {
            assert!(grab.end_in_window(&platform, &mut cursor));
        }
    }
    assert!(!grab.needs_release());
    assert_eq!(
        *platform.grabs.borrow(),
        [CursorGrab::Lock, CursorGrab::Release, CursorGrab::Release]
    );
    assert_eq!(*platform.warps.borrow(), [origin]);
    assert_eq!(cursor, None);
}
