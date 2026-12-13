use super::helpers::{SOURCE, Ui};
use fret_core::{
    InputEvent, PointerButton, PointerId, PseudoState, SeatId, behaviors::FocusScope,
    behaviors::Interaction,
};
use fret_data::UiValue;

#[test]
fn radial_aim_holds_the_current_sector_near_the_boundary() {
    let mut ui = Ui::new(SOURCE);
    let surface = ui.root();
    let dial = ui.base.control(ui.node("dial")).unwrap();
    for (degrees, expected) in [
        (40.0_f32, "east"),
        (47.0, "east"),
        (50.0, "south"),
        (43.0, "south"),
        (40.0, "east"),
    ] {
        let (y, x) = degrees.to_radians().sin_cos();
        assert_eq!(
            ui.base
                .aim_radial_menu(&mut ui.tree, surface, SeatId::PRIMARY, dial, [x, y], 0.0),
            Some(ui.node(expected)),
            "direction {degrees} degrees"
        );
    }
}

#[test]
fn pointer_only_capture_loss_on_up_clears_radial_without_committing() {
    let mut ui = Ui::new(SOURCE);
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let root = ui.root();
    let dial = ui.node("dial");
    let east = ui.node("east");
    let scope = ui.node("before");
    let [x, y] = ui.center("dial");
    let point = [x + 60.0, y];
    ui.dispatch(InputEvent::PointerDown { id, button, point });
    assert_eq!(
        ui.tree.pointer_capture(id).map(|capture| capture.target),
        Some(dial)
    );
    assert!(ui.tree.pseudo_state(east).contains(PseudoState::SELECTED));
    let up = InputEvent::PointerUp { id, button, point };
    let snapshot = ui.base.capture_input(&ui.tree, &up);
    ui.tree.set_focus_scope(
        scope,
        Some(FocusScope {
            trap_pointer: true,
            ..Default::default()
        }),
    );
    assert!(ui.tree.set_focus_in(root, scope));
    assert!(!ui.tree.can_interact_in(root, dial, Interaction::Pointer));
    assert!(ui.tree.can_interact_in(root, east, Interaction::Activate));
    let mut response = ui.tree.dispatch(root, up.clone(), Default::default());
    ui.base.route_input(
        &mut ui.tree,
        &mut ui.store,
        root,
        &up,
        snapshot,
        &mut response,
    );
    assert!(ui.tree.pointer_capture(id).is_none());
    assert!(!ui.tree.pseudo_state(east).contains(PseudoState::SELECTED));
    assert_ne!(ui.value("dial").as_str(), Some("east"));
    assert!(
        ui.store
            .publish_frame(&mut ui.tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
}

#[test]
fn radial_cancel_uses_explicit_seat_and_window_blur_clears_the_surface() {
    let mut ui = Ui::new(SOURCE);
    let root = ui.root();
    let dial = ui.base.control(ui.node("dial")).unwrap();
    let east = ui.node("east");
    let west = ui.node("west");
    let alternate = SeatId(7);
    assert_eq!(ui.tree.focused_for_seat(alternate), None);
    for (seat, direction, sector) in [(SeatId::PRIMARY, 1.0, east), (alternate, -1.0, west)] {
        assert_eq!(
            ui.base
                .aim_radial_menu(&mut ui.tree, root, seat, dial, [direction, 0.0], 0.1),
            Some(sector)
        );
    }
    ui.dispatch(InputEvent::Cancel {
        seat: alternate,
        device: fret_core::input::ActiveInputDevice::Gamepad,
    });
    assert!(ui.tree.pseudo_state(east).contains(PseudoState::SELECTED));
    assert!(!ui.tree.pseudo_state(west).contains(PseudoState::SELECTED));
    assert_eq!(
        ui.base
            .aim_radial_menu(&mut ui.tree, root, alternate, dial, [-1.0, 0.0], 0.1),
        Some(west)
    );
    ui.dispatch(InputEvent::WindowFocus(false));
    for sector in [east, west] {
        assert!(!ui.tree.pseudo_state(sector).contains(PseudoState::SELECTED));
    }
}

#[test]
fn radial_release_does_not_reelect_a_filtered_sector_by_angle() {
    for explicit in [true, false] {
        let mut ui = Ui::new(SOURCE);
        let root = ui.root();
        let east = ui.node("east");
        let [x, y] = ui.center("dial");
        let point = if explicit {
            ui.center("east")
        } else {
            [x + 60.0, y]
        };
        if explicit {
            assert_eq!(ui.tree.hit_test(root, point), Some(east));
        }
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        ui.dispatch(InputEvent::PointerDown { id, button, point });
        assert!(ui.tree.pointer_capture(id).is_some());
        let filter = |node, _| node != east;
        ui.base.dispatch(
            &mut ui.tree,
            &mut ui.store,
            root,
            InputEvent::PointerUp { id, button, point },
            fret_core::input::DispatchOptions {
                hit_filter: Some(&filter),
                ..Default::default()
            },
        );
        assert_eq!(ui.value("dial"), &UiValue::Null);
        assert!(ui.tree.pointer_capture(id).is_none());
    }
}
