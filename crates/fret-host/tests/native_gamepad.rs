#![cfg(not(target_arch = "wasm32"))]

use fret_core::{
    GamepadAxis, InputEvent, KeyCode, NavDirection, NodeKind, NodeStyle, SeatId, UiTree,
    behaviors::ControllerGlyphFamily,
};
use fret_host::gamepad::{
    GamepadDeviceInfo, GamepadEvent, GamepadFamily, GamepadHardwareEvent as Hardware,
    GamepadSource, NativeGamepadBackend,
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Default)]
struct Mock(Rc<RefCell<Vec<Hardware>>>);

impl GamepadSource for Mock {
    fn poll(&mut self, emit: &mut dyn FnMut(Hardware)) {
        for event in self.0.borrow_mut().drain(..) {
            emit(event);
        }
    }
}

impl Mock {
    fn send(&self, events: impl IntoIterator<Item = Hardware>) {
        self.0.borrow_mut().extend(events);
    }
}

fn batch(backend: &mut NativeGamepadBackend) -> Vec<GamepadEvent> {
    let mut events = Vec::new();
    backend.poll(|event| events.push(event));
    events
}

fn connected(id: usize) -> Hardware {
    Hardware::Connected(GamepadDeviceInfo::new(id, "Xbox", None))
}

fn button(device: usize, button: u8, pressed: bool) -> Hardware {
    Hardware::Button {
        device,
        button,
        pressed,
    }
}

fn axis(device: usize, axis: GamepadAxis, value: f32) -> Hardware {
    Hardware::Axis {
        device,
        axis,
        value,
    }
}

fn key(seat: SeatId, button: KeyCode, pressed: bool) -> GamepadEvent {
    GamepadEvent::Input(InputEvent::GamepadButton {
        seat,
        button,
        pressed,
        repeat: false,
    })
}

fn sample(seat: SeatId, axis: GamepadAxis, value: f32) -> GamepadEvent {
    GamepadEvent::Input(InputEvent::GamepadAxis { seat, axis, value })
}

fn hold(seat: SeatId, direction: Option<NavDirection>) -> GamepadEvent {
    GamepadEvent::Input(InputEvent::GamepadNavigationHold { seat, direction })
}

#[test]
fn disconnect_releases_only_its_seat_before_reuse() {
    use GamepadAxis::LeftStickY;
    use KeyCode::GamepadSouth;
    let source = Mock::default();
    let mut backend = NativeGamepadBackend::with_source(source.clone());
    let devices = [91, 6, 8, 14];
    source.send(devices.map(connected));
    let seats = [SeatId::PRIMARY, SeatId(1), SeatId(2), SeatId(3)];
    assert_eq!(
        batch(&mut backend),
        seats.map(|seat| GamepadEvent::Connected(seat, GamepadFamily::Xbox))
    );
    assert_eq!(devices.map(|id| backend.seats().seat(id)), seats.map(Some));
    let [first, second, ..] = seats;
    source.send([
        connected(6),
        button(91, 0, true),
        button(6, 0, true),
        axis(6, LeftStickY, -0.7),
        axis(91, LeftStickY, 0.9),
        button(91, 12, true),
        button(6, 15, true),
    ]);
    assert_eq!(
        batch(&mut backend),
        [
            key(first, GamepadSouth, true),
            key(second, GamepadSouth, true),
            sample(second, LeftStickY, -0.7),
            sample(first, LeftStickY, 0.9),
            hold(first, Some(NavDirection::Up)),
            hold(second, Some(NavDirection::Right))
        ]
    );
    source.send([
        Hardware::Disconnected(6),
        Hardware::Disconnected(6),
        button(6, 0, true),
        connected(20),
        button(20, 0, true),
        button(91, 0, false),
        button(91, 12, false),
    ]);
    assert_eq!(
        batch(&mut backend),
        [
            hold(second, None),
            sample(second, LeftStickY, 0.0),
            key(second, GamepadSouth, false),
            GamepadEvent::Disconnected(second),
            GamepadEvent::Connected(second, GamepadFamily::Xbox),
            key(second, GamepadSouth, true),
            key(first, GamepadSouth, false),
            hold(first, None)
        ]
    );
    assert_eq!(backend.seats().seat(6), None);
    assert_eq!(backend.seats().device(second).unwrap().id(), 20);
    source.send([Hardware::Disconnected(91), connected(91)]);
    assert_eq!(
        batch(&mut backend),
        [
            sample(first, LeftStickY, 0.0),
            GamepadEvent::Disconnected(first),
            GamepadEvent::Connected(first, GamepadFamily::Xbox)
        ]
    );
}

#[test]
fn standard_buttons_axes_and_overlapping_dpad_are_translated_in_order() {
    use GamepadAxis::*;
    use KeyCode::*;
    use NavDirection::{Down, Left, Right, Up};
    let source = Mock::default();
    let mut backend = NativeGamepadBackend::with_source(source.clone());
    let seat = SeatId::PRIMARY;
    source.send([connected(7), button(7, 255, true)]);
    assert_eq!(batch(&mut backend).len(), 1);
    for (index, code) in [
        GamepadSouth,
        GamepadEast,
        GamepadWest,
        GamepadNorth,
        GamepadL1,
        GamepadR1,
        GamepadL2,
        GamepadR2,
        GamepadSelect,
        GamepadStart,
        GamepadL3,
        GamepadR3,
    ]
    .into_iter()
    .enumerate()
    {
        let index = index as u8;
        source.send([
            button(7, index, true),
            button(7, index, true),
            button(7, index, false),
        ]);
        assert_eq!(
            batch(&mut backend),
            [key(seat, code.clone(), true), key(seat, code, false)]
        );
    }
    for control in [LeftStickX, LeftStickY, RightStickX, RightStickY, L2, R2] {
        let value = if matches!(control, L2 | R2) {
            0.25
        } else {
            -0.75
        };
        source.send([
            axis(7, control, value),
            axis(7, control, 1.2),
            axis(7, control, f32::NAN),
        ]);
        assert_eq!(
            batch(&mut backend),
            [
                sample(seat, control, value),
                sample(seat, control, 1.0),
                sample(seat, control, 0.0)
            ]
        );
    }
    source.send([12, 15, 14, 13, 12].map(|index| button(7, index, true)));
    source.send([12, 15, 13, 14].map(|index| button(7, index, false)));
    assert_eq!(
        batch(&mut backend),
        [Some(Up), Some(Right), Some(Down), Some(Left), None]
            .map(|direction| hold(seat, direction))
    );
}

#[test]
fn blur_suppresses_samples_and_preserves_connections() {
    let source = Mock::default();
    let mut backend = NativeGamepadBackend::with_source(source.clone());
    let seat = SeatId::PRIMARY;
    source.send([
        connected(4),
        button(4, 12, true),
        button(4, 15, true),
        button(4, 6, true),
        axis(4, GamepadAxis::L2, 0.8),
    ]);
    assert_eq!(batch(&mut backend).len(), 4);
    backend.focus(false);
    backend.focus(false);
    source.send([
        button(4, 1, true),
        axis(4, GamepadAxis::R2, 1.0),
        button(4, 15, true),
    ]);
    assert_eq!(
        batch(&mut backend),
        [
            hold(seat, None),
            sample(seat, GamepadAxis::L2, 0.0),
            key(seat, KeyCode::GamepadL2, false)
        ]
    );
    source.send([button(4, 0, true), connected(8)]);
    backend.focus(true);
    source.send([
        button(4, 15, false),
        button(4, 15, true),
        button(8, 0, true),
    ]);
    assert_eq!(
        batch(&mut backend),
        [
            GamepadEvent::Connected(SeatId(1), GamepadFamily::Xbox),
            hold(seat, Some(NavDirection::Right)),
            key(SeatId(1), KeyCode::GamepadSouth, true)
        ]
    );
    assert_eq!(backend.seats().seat(4), Some(seat));
}

#[test]
fn focus_recovery_drains_large_background_backlog() {
    let source = Mock::default();
    let mut backend = NativeGamepadBackend::with_source(source.clone());
    source.send([connected(4)]);
    assert_eq!(batch(&mut backend).len(), 1);

    backend.focus(false);
    source.send((0..256).map(|index| button(4, 0, index % 2 == 0)));
    backend.focus(true);

    assert!(batch(&mut backend).iter().all(|event| {
        !matches!(
            event,
            GamepadEvent::Input(InputEvent::GamepadButton { pressed: true, .. })
        )
    }));
}

#[test]
fn vendors_override_names_and_unknown_devices_use_core_default_prompts() {
    use GamepadFamily::*;
    for (name, vendor, expected) in [
        ("Xbox", Some(0x054c), PlayStation),
        ("generic", Some(0x057e), Nintendo),
        ("generic", Some(0x045e), Xbox),
        ("DualSense", None, PlayStation),
        ("DUALSHOCK 4", None, PlayStation),
        ("Sony", None, PlayStation),
        ("Nintendo", None, Nintendo),
        ("Switch Pro", None, Nintendo),
        ("Joy-Con", None, Nintendo),
        ("Microsoft", None, Xbox),
        ("Xbox One", None, Xbox),
        ("USB pad", Some(1), Generic),
    ] {
        assert_eq!(GamepadDeviceInfo::new(1, name, vendor).family(), expected);
    }
    assert_eq!(Generic.glyphs(), ControllerGlyphFamily::Xbox);
    assert_eq!(Nintendo.glyphs(), ControllerGlyphFamily::Nintendo);
    let source = Mock::default();
    let mut backend = NativeGamepadBackend::with_source(source.clone());
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let dispatch = |tree: &mut UiTree, event| {
        let _ = tree.dispatch(root, event, Default::default());
    };
    source.send([
        Hardware::Connected(GamepadDeviceInfo::new(4, "Sony", None)),
        button(4, 0, true),
    ]);
    backend.poll_into(&mut tree, dispatch);
    assert_eq!(
        tree.controller_glyph_family_for_seat(SeatId::PRIMARY),
        ControllerGlyphFamily::PlayStation
    );
    source.send([Hardware::Disconnected(4)]);
    backend.poll_into(&mut tree, dispatch);
    assert_eq!(
        tree.controller_glyph_family_for_seat(SeatId::PRIMARY),
        ControllerGlyphFamily::Kbm
    );
}
