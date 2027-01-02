#[test]
fn resize_double_click_requires_the_same_live_seat_generation() {
    for retire in [false, true] {
        let mut ui = Fixture::new();
        set_columns(ui.tables.get_mut(ui.id).unwrap(), [("name", 40.0)]);
        layout(&mut ui.tree, [240.0, 120.0]);
        let bounds = ui.tree.bounds(ui.divider).unwrap();
        let point = [bounds.x + 2.0, bounds.y + 2.0];
        let device = InputDeviceId(11);
        let seat = SeatId(7);
        ui.tree.set_pointer_device_seat(device, seat);
        let click = |ui: &mut Fixture| {
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                assert!(
                    ui.resize_input_on(
                        device,
                        phase.at(PointerId::Mouse, point),
                        matches!(phase, PointerPhase::Down(_))
                    )
                    .consumed
                );
            }
            ui.tables.get_mut(ui.id).unwrap().take_auto_fit_request()
        };
        assert!(click(&mut ui).is_none());
        if retire {
            ui.tree.retire_input_seat(seat);
            ui.tree.set_pointer_device_seat(device, seat);
        } else {
            ui.tree.set_pointer_device_seat(device, SeatId(8));
        }
        assert!(click(&mut ui).is_none());
        assert!(click(&mut ui).is_some());
    }
}

#[test]
fn same_width_manual_override_invalidates_queued_auto_fit() {
    let mut ui = Fixture::new();
    set_columns(ui.tables.get_mut(ui.id).unwrap(), [("name", 40.0)]);
    layout(&mut ui.tree, [240.0, 120.0]);
    let bounds = ui.tree.bounds(ui.divider).unwrap();
    let point = [bounds.x + 2.0, bounds.y + 2.0];
    for _ in 0..2 {
        let primary = PointerButton::Primary;
        ui.resize_input(
            PointerPhase::Down(primary).at(PointerId::Mouse, point),
            true,
        );
        ui.resize_input(PointerPhase::Up(primary).at(PointerId::Mouse, point), false);
    }
    let mounted = ui.tables.get_mut(ui.id).unwrap();
    let fit = mounted.take_auto_fit_request().unwrap();
    let table = &mut mounted.table;
    let col = table.engine().columns()[0].id;
    let width = table.column("name").unwrap().size();
    assert!(!table.set_column_size("name", f64::from(width)));
    let manual = table.engine().manual_width(col).unwrap();
    let mut text = fret_core::text::TextLayoutCache::new();
    assert!(!fit.apply(table, &mut text, 1.0, 16.0));
    assert_eq!(table.engine().manual_width(col), Some(manual));
    assert_eq!(table.engine().measured_column_width(col), None);
}

#[test]
fn divider_auto_fit_keeps_a_measurement_separate_from_manual_widths() {
    use fret_core::text::{Blob, TextLayoutCache};
    use fret_table::gridloom_core::SubPx;

    let mut ui = Fixture::new();
    let table = &mut ui.tables.get_mut(ui.id).unwrap().table;
    table
        .set_columns(vec![ColumnDef::new("name", 40.0)])
        .unwrap();
    assert!(table.set_column_size("name", 200.0));
    let mut sample = Row::new("a");
    sample.set_cell("name".into(), "A measured cell".into());
    table.set_rows(vec![sample]).unwrap();
    let col = table.engine().columns()[0].id;
    layout(&mut ui.tree, [240.0, 120.0]);
    let bounds = ui.tree.bounds(ui.divider).unwrap();
    let point = [bounds.x + 2.0, bounds.y + 2.0];
    let id = PointerId::Mouse;
    let primary = PointerButton::Primary;
    for _ in 0..2 {
        ui.resize_input(PointerPhase::Down(primary).at(id, point), true);
        ui.resize_input(PointerPhase::Up(primary).at(id, point), false);
    }
    let mounted = ui.tables.get_mut(ui.id).unwrap();
    let fit = mounted.take_auto_fit_request().unwrap();
    let mut text = TextLayoutCache::new();
    let font: &[u8] = include_bytes!("../../../../fret-test/tests/fixtures/FiraMono-subset.ttf");
    text.register_font_blob(Blob::new(Arc::new(font)));
    assert!(fit.apply(&mut mounted.table, &mut text, 1.0, 16.0));
    let engine = mounted.table.engine();
    let measured = engine.measured_column_width(col).unwrap();
    assert_eq!(engine.manual_width(col), None);
    let fitted = SubPx(u64::from(measured)).to_logical_f64() as f32;
    assert_eq!(ui.column_width("name"), fitted);

    ui.resize_input(PointerPhase::Down(primary).at(id, point), true);
    ui.resize_input(
        PointerPhase::Move([20.0, 0.0]).at(id, [point[0] + 20.0, point[1]]),
        false,
    );
    assert_eq!(ui.column_width("name"), fitted + 20.0);
    ui.resize_input(InputEvent::PointerCancel { id }, false);
    assert_eq!(ui.column_width("name"), fitted);
    let table = &mut ui.tables.get_mut(ui.id).unwrap().table;
    assert_eq!(table.engine().manual_width(col), None);
    assert!(table.set_column_size("name", 200.0));
    assert_eq!(table.engine().measured_column_width(col), Some(measured));
    assert!(table.clear_measured_column_width("name"));
    assert_eq!(table.engine().measured_column_width(col), None);
    assert!(table.engine().manual_width(col).is_some());
    assert_eq!(table.column("name").unwrap().size(), 200.0);
}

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
            .map(|capture| capture.target()),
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
fn resize_rolls_back_when_capture_returns_with_a_different_token() {
    let mut ui = Fixture::new();
    set_columns(ui.tables.get_mut(ui.id).unwrap(), [("name", 40.0)]);
    layout(&mut ui.tree, [240.0, 120.0]);
    let bounds = ui.tree.bounds(ui.divider).unwrap();
    let [x, y] = [bounds.x + 2.0, bounds.y + 2.0];
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    assert!(
        ui.resize_input(PointerPhase::Down(button).at(id, [x, y]), true)
            .consumed
    );
    assert!(
        ui.resize_input(PointerPhase::Move([20.0, 0.0]).at(id, [x + 20.0, y]), false)
            .consumed
    );
    assert_eq!(ui.column_width("name"), 60.0);

    let token = ui.tree.controller_capture_token(id).unwrap();
    assert!(ui.tree.transfer_pointer_capture(id, ui.id));
    assert!(ui.tree.transfer_pointer_capture(id, ui.divider));
    let rotated = ui.tree.controller_capture_token(id).unwrap();
    assert_ne!(rotated, token);

    let response = ui.resize_input(PointerPhase::Up(button).at(id, [x + 30.0, y]), false);
    assert_eq!(response.target, Some(ui.divider));
    assert_eq!(ui.column_width("name"), 40.0);
    assert!(ui.tree.pointer_capture(id).is_none());
}

#[test]
fn resize_ignores_stale_terminations_and_continues_outside_the_window() {
    use fret_core::input::{InputRoutingVerdict, PhysicalSequenceId, PointerSequenceKey};

    let mut ui = Fixture::new();
    set_columns(ui.tables.get_mut(ui.id).unwrap(), [("name", 40.0)]);
    layout(&mut ui.tree, [240.0, 120.0]);
    let bounds = ui.tree.bounds(ui.divider).unwrap();
    let [x, y] = [bounds.x + 2.0, bounds.y + 2.0];
    let id = PointerId::Mouse;
    let button = PointerButton::Primary;
    let [old, live] = [1, 2].map(|serial| PointerSequenceKey {
        device: InputDeviceId::DEFAULT,
        pointer: id,
        button,
        sequence: PhysicalSequenceId(serial),
    });
    let mut send = |event: InputEvent, sequence| {
        let mut response = ui.tree.dispatch_with_pointer_sequence(
            ui.mounted.root(),
            event.clone(),
            Default::default(),
            Default::default(),
            sequence,
        );
        let start = matches!(event, InputEvent::PointerDown { .. });
        let handled = ui.tables.get_mut(ui.id).unwrap().handle_resize_input(
            &mut ui.tree,
            start.then_some((ui.divider, "name")),
            &event,
            &mut response,
        );
        (
            handled,
            response,
            ui.column_width("name"),
            ui.tree.controller_capture_token(id),
        )
    };

    assert!(send(PointerPhase::Down(button).at(id, [x, y]), old).0);
    assert!(send(InputEvent::PointerCancel { id }, old).0);
    assert!(send(PointerPhase::Down(button).at(id, [x, y]), live).0);
    let (handled, _, width, token) =
        send(PointerPhase::Move([20.0, 0.0]).at(id, [x + 20.0, y]), live);
    assert!(handled && token.is_some());
    assert_eq!(width, 60.0);

    for end in [
        PointerPhase::Up(button).at(id, [x, y]),
        InputEvent::PointerCancel { id },
    ] {
        let (handled, response, width, capture) = send(end, old);
        assert!(response.suppressed);
        assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
        assert!(!handled);
        assert_eq!(width, 60.0);
        assert_eq!(capture, token);
    }
    let (handled, _, width, capture) = send(InputEvent::PointerLeave { id }, live);
    assert!(!handled);
    assert_eq!(width, 60.0);
    assert_eq!(capture, token);
    let outside = x + 260.0;
    let (handled, _, width, capture) =
        send(PointerPhase::Move([240.0, 0.0]).at(id, [outside, y]), live);
    assert!(handled);
    assert_eq!(width, 300.0);
    assert_eq!(capture, token);
    let (handled, _, width, capture) =
        send(PointerPhase::Up(button).at(id, [outside + 10.0, y]), live);
    assert!(handled);
    assert_eq!(width, 310.0);
    assert!(capture.is_none());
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
    column.set_min_size(20.0);
    column.set_max_size(80.0);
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
    assert_eq!(capture.target(), ui.divider);
    assert!(capture.cancel_on_escape());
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
        .size();
    assert!((size - 50.0).abs() < 1e-4);
}

#[test]
fn header_divider_and_clip_height_resolve_rem_and_viewport_units_with_text_scale() {
    use fret_core::{
        layout::{LayoutPass, Length, ViewportMetrics},
        runtime::AxisSizing,
    };

    const HEADER_SOURCE: &str = r#"@fret(1)
export component Main() {
    col(key: "table_root", role: .table, w: 240px, h: 200px) {
        row(key: "header_row", role: .row, w: 100%) {
            row(key: "clip_name", overflow: .clip, w: 1fr, h: 2rem) {
                text("Name", key: "col_name", role: .columnheader, item_key: "name")
                frame(key: "data_table_resize", w: 0.75rem, h: 100%, hit: .opaque)
            }
        }
        data_table(key: "viewport", role: .box, w: 100%, h: 120px, row_height: 28px)
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mounted = fret_data::blueprint::parse_blueprint_with_tags(HEADER_SOURCE, &[DATA_TABLE_TAG])
        .unwrap()
        .compile(&[DATA_TABLE_TAG])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            fret_data::patch::MountOptions::default().with(|options| options.track_changes = true),
        )
        .unwrap();
    let mut tables = fret_table::Tables::default();
    let delta = mounted.take_delta(&mut store);
    tables.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});

    let root = mounted.root();
    let header = tree.find_by_key(root, "header_row").unwrap();
    let clip = tree.find_by_key(root, "clip_name").unwrap();
    let divider = tree.find_by_key(root, "data_table_resize").unwrap();
    let viewport = tree.find_by_key(root, "viewport").unwrap();

    set_columns(tables.get_mut(viewport).unwrap(), [("name", 120.0)]);

    // At 1x text scale (root_font_size = 16): 0.75rem = 12px, 2rem = 32px.
    let v1 = ViewportMetrics::new([240.0, 200.0]).with_root_font_size(16.0);
    tree.layout(LayoutPass::new(v1));
    let table = tables.get_mut(viewport).unwrap();
    let window = table.window(&tree, WindowRequest::new([240.0, 120.0]));
    table.reconcile_nodes(&mut tree, &window, |_, _| {}).unwrap();
    tree.layout(LayoutPass::new(v1));
    assert!((tree.bounds(divider).unwrap().width - 12.0).abs() < 1e-3);
    assert_eq!(
        tree.style(header).unwrap().h,
        Some(AxisSizing::BoundedFit {
            min: Length::Px(32.0),
            max: None,
        })
    );

    // At 2x text scale (root_font_size = 32): 0.75rem = 24px, 2rem = 64px.
    let v2 = ViewportMetrics::new([240.0, 200.0]).with_root_font_size(32.0);
    tree.layout(LayoutPass::new(v2));
    let table = tables.get_mut(viewport).unwrap();
    let window = table.window(&tree, WindowRequest::new([240.0, 120.0]));
    table.reconcile_nodes(&mut tree, &window, |_, _| {}).unwrap();
    tree.layout(LayoutPass::new(v2));
    assert!((tree.bounds(divider).unwrap().width - 24.0).abs() < 1e-3);
    assert_eq!(
        tree.style(header).unwrap().h,
        Some(AxisSizing::BoundedFit {
            min: Length::Px(64.0),
            max: None,
        })
    );

    // Viewport-relative clip height (10vh of 200px = 20px) also resolves cleanly.
    tree.node_mut(clip)
        .unwrap()
        .edit_style(|style| {
            style.h = Some(AxisSizing::Length(Length::Vh(10.0)));
            style.height = Length::Vh(10.0);
        })
        .unwrap();
    let v3 = ViewportMetrics::new([240.0, 200.0]).with_root_font_size(16.0);
    tree.layout(LayoutPass::new(v3));
    let table = tables.get_mut(viewport).unwrap();
    let window = table.window(&tree, WindowRequest::new([240.0, 120.0]));
    table.reconcile_nodes(&mut tree, &window, |_, _| {}).unwrap();
    assert_eq!(
        tree.style(header).unwrap().h,
        Some(AxisSizing::BoundedFit {
            min: Length::Px(20.0),
            max: None,
        })
    );
}
