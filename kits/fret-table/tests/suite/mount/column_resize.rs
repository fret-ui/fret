#[test]
fn table_resize_tracks_the_device_even_with_another_mouse_press() {
    let mut ui = Fixture::new();
    set_columns(ui.tables.get_mut(ui.id).unwrap(), [("name", 40.0)]);
    layout(&mut ui.tree, [240.0, 120.0]);
    let bounds = ui.tree.bounds(ui.divider).unwrap();
    let [x, y] = [bounds.x + 2.0, bounds.y + 2.0];
    let owner = InputDeviceId(11);
    let other = InputDeviceId::DEFAULT;
    let id = PointerId::Mouse;
    let down = PointerPhase::Down(PointerButton::Primary).at(id, [x, y]);

    assert!(ui.resize_input_on(owner, down.clone(), true).consumed);
    assert_eq!(
        ui.tree
            .pointer_capture_for_device(owner, id)
            .map(|capture| capture.target),
        Some(ui.divider)
    );
    ui.resize_input_on(other, down.clone(), true);
    ui.resize_input_on(
        owner,
        PointerPhase::Move([20.0, 0.0]).at(id, [x + 20.0, y]),
        false,
    );
    assert_eq!(ui.column_width("name"), 60.0);
    for event in [
        PointerPhase::Move([60.0, 0.0]).at(id, [x + 60.0, y]),
        PointerPhase::Up(PointerButton::Primary).at(id, [x + 60.0, y]),
        InputEvent::PointerCancel { id },
    ] {
        ui.resize_input_on(other, event, false);
        assert_eq!(ui.column_width("name"), 60.0);
        assert!(ui.tree.pointer_capture_for_device(owner, id).is_some());
    }
    assert!(
        ui.resize_input_on(
            owner,
            PointerPhase::Up(PointerButton::Primary).at(id, [x + 25.0, y]),
            false
        )
        .consumed
    );
    assert_eq!(ui.column_width("name"), 65.0);
    assert!(ui.tree.pointer_capture_for_device(owner, id).is_none());

    assert!(ui.resize_input_on(owner, down, true).consumed);
    ui.resize_input_on(
        owner,
        PointerPhase::Move([30.0, 0.0]).at(id, [x + 30.0, y]),
        false,
    );
    assert_eq!(ui.column_width("name"), 95.0);
    assert!(
        ui.resize_input_on(owner, InputEvent::PointerCancel { id }, false)
            .consumed
    );
    assert_eq!(ui.column_width("name"), 65.0);
}

#[test]
fn host_column_updates_retire_a_resize_without_restoring_the_old_width() {
    for update_specification in [true, false] {
        for terminal_release in [true, false] {
            let mut ui = Fixture::new();
            set_columns(ui.tables.get_mut(ui.id).unwrap(), [("name", 40.0)]);
            layout(&mut ui.tree, [240.0, 120.0]);
            let bounds = ui.tree.bounds(ui.divider).unwrap();
            let point = [bounds.x + 2.0, bounds.y + 2.0];
            let [x, y] = point;
            let id = PointerId::Mouse;
            let primary = PointerButton::Primary;
            assert!(
                ui.resize_input(PointerPhase::Down(primary).at(id, point), true)
                    .consumed
            );
            assert!(
                ui.resize_input(PointerPhase::Move([20.0, 0.0]).at(id, [x + 20.0, y]), false)
                    .consumed
            );
            assert_eq!(ui.column_width("name"), 60.0);

            let table = &mut ui.tables.get_mut(ui.id).unwrap().table;
            if update_specification {
                table
                    .set_columns(vec![ColumnDef::new("name", 80.0)])
                    .unwrap();
                // Cancellation can be the first continuation after a specification change.
                if terminal_release {
                    ui.resize_input(PointerPhase::Move([30.0, 0.0]).at(id, [x + 50.0, y]), false);
                    assert_eq!(ui.column_width("name"), 80.0);
                }
            } else {
                assert!(table.set_column_size("name", 80.0));
            }
            let terminal = if terminal_release {
                PointerPhase::Up(primary).at(id, [x + 55.0, y])
            } else {
                InputEvent::PointerCancel { id }
            };
            ui.resize_input(terminal, false);
            assert!(ui.tree.pointer_capture(id).is_none());
            assert_eq!(ui.column_width("name"), 80.0);

            assert!(
                ui.resize_input(PointerPhase::Down(primary).at(id, point), true)
                    .consumed
            );
            ui.resize_input(PointerPhase::Up(primary).at(id, [x + 10.0, y]), false);
            assert_eq!(ui.column_width("name"), 90.0);
        }
    }
}

#[test]
fn resetting_a_mounted_table_cancels_its_rust_divider_resize() {
    let source = SOURCE.replace(" &orders", "");
    let mut ui = Fixture::from_source(&source);
    let style = ui.tree.style(ui.divider).unwrap();
    ui.divider = ui.tree.spawn(NodeKind::Box, style);
    ui.tree.append_child(ui.id, ui.divider).unwrap();
    set_columns(ui.tables.get_mut(ui.id).unwrap(), [("name", 40.0)]);
    layout(&mut ui.tree, [240.0, 120.0]);
    let bounds = ui.tree.bounds(ui.divider).unwrap();
    let point = [bounds.x + 2.0, bounds.y + 2.0];
    let pointer = PointerId::Mouse;
    let button = PointerButton::Primary;
    assert!(
        ui.resize_input(PointerPhase::Down(button).at(pointer, point), true)
            .consumed
    );
    let outside = [point[0] + 24.0, point[1]];
    ui.resize_input(PointerPhase::Move([24.0, 0.0]).at(pointer, outside), false);
    assert_eq!(ui.column_width("name"), 64.0);

    ui.reset_state();
    assert_eq!(ui.tree.children(ui.mounted.root())[0], ui.id);
    assert_eq!(ui.tree.parent(ui.divider), Some(ui.id));
    assert!(ui.tree.pointer_capture(pointer).is_none());
    assert_eq!(ui.column_width("name"), 40.0);
    assert!(
        ui.resize_input(PointerPhase::Up(button).at(pointer, outside), false)
            .consumed
    );
    assert_eq!(ui.column_width("name"), 40.0);
}

#[test]
fn divider_captures_outside_the_hit_area_clamps_and_cancels() {
    let mut ui = Fixture::new();
    let mut column = ColumnDef::new("name", 40.0);
    column.min_size = 20.0;
    column.max_size = 80.0;
    ui.tables
        .get_mut(ui.id)
        .unwrap()
        .table
        .set_columns(vec![column])
        .unwrap();
    ui.tree.layout(
        LayoutPass::new(ViewportMetrics::new([120.0, 120.0])).with_measure(&mut |_, _, _, _, _| {
            Size {
                width: 0.0,
                height: 0.0,
            }
        }),
    );
    let bounds = ui.tree.visual_bounds(ui.divider).unwrap();
    let [x, y] = [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height / 2.0,
    ];
    let mouse = PointerId::Mouse;
    let down = || PointerPhase::Down(PointerButton::Primary).at(mouse, [x, y]);
    let movement = |x| PointerPhase::Move([0.0; 2]).at(mouse, [x, y]);

    assert!(ui.resize_input(down(), true).consumed);
    let capture = ui.tree.pointer_capture(mouse).unwrap();
    assert_eq!(capture.target, ui.divider);
    assert!(capture.cancel_on_escape);
    let other = PointerPhase::Move([200.0, 0.0]).at(PointerId::Touch(1), [x + 200.0, y]);
    ui.resize_input(other, false);
    assert_eq!(ui.column_width("name"), 40.0);
    let outside = ui.resize_input(movement(x + 200.0), false);
    assert!(outside.consumed);
    assert_eq!(outside.target, Some(ui.divider));
    assert_eq!(ui.column_width("name"), 80.0);
    ui.resize_input(movement(x - 200.0), false);
    assert_eq!(ui.column_width("name"), 20.0);
    let release = PointerPhase::Up(PointerButton::Primary).at(mouse, [x + 25.5, y]);
    assert!(ui.resize_input(release, false).consumed);
    assert_eq!(ui.column_width("name"), 65.5);
    assert!(ui.tree.pointer_capture(mouse).is_none());

    ui.tables
        .get_mut(ui.id)
        .unwrap()
        .table
        .set_column_pin("name", ColumnPin::Right);
    assert!(ui.resize_input(down(), true).consumed);
    ui.resize_input(movement(x - 100.0), false);
    assert_eq!(ui.column_width("name"), 80.0);
    let escape = InputEvent::KeyDown {
        stroke: KeyStroke {
            physical_key: None,
            key: KeyCode::Escape,
            modifiers: Modifiers::default(),
        },
        repeat: false,
    };
    let mut response = ui
        .tree
        .dispatch(ui.mounted.root(), escape.clone(), Default::default());
    assert!(ui.tables.get_mut(ui.id).unwrap().handle_resize_input(
        &mut ui.tree,
        None,
        &escape,
        &mut response,
    ));
    assert_eq!(ui.column_width("name"), 65.5);
    assert!(ui.tree.pointer_capture(mouse).is_none());

    ui.resize_input(down(), true);
    ui.resize_input(movement(x - 100.0), false);
    assert_eq!(ui.column_width("name"), 80.0);
    let set_visible = |ui: &mut Fixture, visible| {
        ui.tables
            .get_mut(ui.id)
            .unwrap()
            .table
            .set_column_visible("name", visible)
    };
    assert!(set_visible(&mut ui, false));
    let other = InputEvent::Confirm {
        seat: SeatId(3),
        device: ActiveInputDevice::Gamepad,
    };
    let mut response = ui
        .tree
        .dispatch(ui.mounted.root(), other.clone(), Default::default());
    assert!(!response.consumed);
    assert!(ui.tables.get_mut(ui.id).unwrap().handle_resize_input(
        &mut ui.tree,
        None,
        &other,
        &mut response,
    ));
    assert!(!response.consumed);
    assert!(ui.tree.pointer_capture(mouse).is_none());
    assert!(set_visible(&mut ui, true));
    assert_eq!(ui.column_width("name"), 65.5);

    ui.tree
        .set_drag_source(ui.id, Some(DragPayload::new(DragKindId(1), 1)));
    ui.resize_input(down(), true);
    ui.resize_input(movement(x - 100.0), false);
    assert!(ui.tree.drag_session().is_none());
    assert!(ui.tree.pointer_capture(mouse).is_some());
    assert_eq!(ui.column_width("name"), 80.0);
    ui.reload(
        &SOURCE
            .replace(" wraps headless::DataTable", "")
            .replace("row_height: row_height, ", ""),
    );
    assert!(ui.tables.get(ui.id).is_none());
    assert!(ui.tree.pointer_capture(mouse).is_none());
    assert!(ui.tree.kind(ui.divider).is_some());
}

#[test]
fn resizing_uses_layout_pixels_under_a_transformed_table() {
    use fret_core::Transform2d;

    let mut ui = Fixture::new();
    set_columns(ui.tables.get_mut(ui.id).unwrap(), [("name", 40.0)]);
    ui.tree
        .node_mut(ui.id)
        .unwrap()
        .set_transform(Transform2d {
            scale: [2.0, 2.0],
            ..Default::default()
        })
        .unwrap();
    layout(&mut ui.tree, [300.0, 300.0]);
    let bounds = ui.tree.visual_bounds(ui.divider).unwrap();
    let point = [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height / 2.0,
    ];
    let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
    assert!(ui.resize_input(down, true).consumed);
    let release =
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [point[0] + 20.0, point[1]]);
    assert!(ui.resize_input(release, false).consumed);
    let size = ui
        .tables
        .get(ui.id)
        .unwrap()
        .table
        .column("name")
        .unwrap()
        .size;
    assert!((size - 50.0).abs() < 1e-4);
}
