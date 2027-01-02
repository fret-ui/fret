use super::*;

#[test]
fn slider_range_fill_always_spans_the_outer_thumb_centers() {
    for (axis, direction, index, reversed) in [
        ("horizontal", "ltr", 0, false),
        ("horizontal", "rtl", 0, true),
        ("vertical", "ltr", 1, true),
    ] {
        let source = SLIDER
            .replace("@COLLISION@", "none")
            .replace(
                "slider &beam(",
                &format!("slider &beam(direction: .{direction}, orientation: .{axis},"),
            )
            .replace("w: 300px, h: 24px", "w: 300px, h: 100px")
            .replace(
                r#"key: "peg-c", w: 12px, h: 18px"#,
                r#"key: "peg-c", w: 24px, h: 24px"#,
            );
        let ui = Surface::new(&source, &[("channels", values(&[5.0, 25.0, 45.0]))]);
        let first = ui.center("peg-a")[index];
        let middle = ui.center("peg-b")[index];
        let last = ui.center("peg-c")[index];
        assert_eq!(first > middle, reversed);
        assert_eq!(middle > last, reversed);
        let fill = ui.tree.visual_bounds(ui.node("band")).unwrap();
        let [start, end] = if index == 0 {
            [fill.x, fill.x + fill.width]
        } else {
            [fill.y, fill.y + fill.height]
        };
        near(f64::from(start), f64::from(first.min(last)));
        near(f64::from(end), f64::from(first.max(last)));
    }
}

#[test]
fn vertical_single_thumb_fill_starts_at_the_low_track_edge_and_ends_at_the_thumb_center() {
    let vertical = r#"
@fret(1)
export component Orrery() {
    slider &beam(
        key: "beam",
        orientation: .vertical,
        default_value: 75,
        min: 0,
        max: 100,
        step: 5,
        w: 24px,
        h: 100px,
    ) {
        row &groove(key: "groove", w: 10px, h: 100px) @wire(headless::Slider::Track) as export part track {
            row &band(key: "band", hit: .none) @wire(headless::Slider::Fill) as export part fill
        }
        row(key: "peg-a", w: 12px, h: 10px, anchor: .top_start) @wire(headless::Slider::Thumb) as export part thumb
    }
}
"#;
    let mut ui = Surface::new(vertical, &[]);
    let rail = ui.tree.bounds(ui.node("groove")).unwrap();
    let band = ui.tree.bounds(ui.node("band")).unwrap();
    near(f64::from(band.y), f64::from(ui.center("peg-a")[1]));
    near(
        f64::from(band.y + band.height),
        f64::from(rail.y + rail.height),
    );
    assert_eq!(
        ui.tree.semantic_node(ui.node("peg-a")).unwrap().orientation,
        Some(Orientation::Vertical)
    );
    ui.focus("peg-a");
    assert!(ui.key(KeyCode::Arrow(NavDirection::Up), Modifiers::default()));
    near(ui.state("beam").accepted_value().as_f64().unwrap(), 80.0);
}

#[test]
fn touch_sliders_yield_cross_axis_motion_and_claim_aligned_motion_after_slop() {
    let source = |maximum| {
        format!(
            r#"@fret(1)
export component Orrery() {{
    scroll_view &shelf(key: "shelf", axis: .y, w: 300px, h: 160px) {{
        row(h: 500px, pad_top: 50px) {{
            slider &beam(
                key: "beam",
                min: 0,
                max: {maximum},
                default_value: 50.0,
                step: 1,
                w: 280px,
                h: 30px,
            ) {{
                row &groove(key: "groove", w: 280px, h: 30px) @wire(headless::Slider::Track) as export part track {{
                    row(key: "peg-a", w: 20px, h: 20px) @wire(headless::Slider::Thumb) as export part thumb
                }}
            }}
        }}
    }}
}}"#
        )
    };
    let id = PointerId::Touch(1);
    let down = |point| InputEvent::PointerDown {
        id,
        point,
        button: PointerButton::Primary,
    };
    let up = |point| InputEvent::PointerUp {
        id,
        point,
        button: PointerButton::Primary,
    };
    let movement = |from: [f32; 2], to: [f32; 2]| InputEvent::PointerMove {
        id,
        point: to,
        delta: [to[0] - from[0], to[1] - from[1]],
    };
    for (maximum, orientation, hit_thumb) in [
        (100, "horizontal", false),
        (100, "horizontal", true),
        (0, "horizontal", false),
        (0, "horizontal", true),
        (0, "vertical", false),
        (0, "vertical", true),
    ] {
        let source = source(maximum).replace(
            "default_value: 50.0",
            &format!("default_value: 50.0, orientation: .{orientation}"),
        );
        let mut ui = Surface::new(&source, &[]);
        let viewport = ui.node("shelf");
        let accepted = ui.state("beam").accepted_value().clone();
        let mut point = ui.center("peg-a");
        if !hit_thumb {
            point[0] += 45.0;
        }
        ui.dispatch(down(point));
        assert_eq!(ui.tree.controller_capture_token(id), None);
        let past_slop = [point[0] + 2.0, point[1] - 35.0];
        ui.dispatch(movement(point, past_slop));
        assert_eq!(ui.tree.pointer_capture(id).unwrap().target(), viewport);
        assert_eq!(ui.tree.scroll_offset(viewport)[1], 35.0);
        ui.dispatch(up(past_slop));
        assert_eq!(ui.state("beam").accepted_value(), &accepted);
        assert!(ui.state("beam").draft_value().is_none());
    }
    for hit_thumb in [false, true] {
        let mut ui = Surface::new(&source(100), &[]);
        let viewport = ui.node("shelf");
        let thumb = ui.node("peg-a");
        let mut point = ui.center("peg-a");
        if !hit_thumb {
            point[0] += 45.0;
        }
        ui.dispatch(down(point));
        let below_slop = [point[0] + 1.0, point[1] - 1.0];
        ui.dispatch(movement(point, below_slop));
        assert_eq!(ui.tree.controller_capture_token(id), None);
        assert!(ui.state("beam").draft_value().is_none());
        let past_slop = [point[0] + 45.0, point[1] - 5.0];
        ui.dispatch(movement(below_slop, past_slop));
        assert!(ui.tree.controller_capture_token(id).is_some());
        assert_eq!(ui.tree.pointer_capture(id).unwrap().target(), thumb);
        assert_eq!(ui.tree.scroll_offset(viewport)[1], 0.0);
        ui.dispatch(up(past_slop));
        assert!(ui.state("beam").accepted_value().as_f64().unwrap() > 50.0);
    }
    let mut ui = Surface::new(&source(100), &[]);
    let mut track = ui.center("peg-a");
    track[0] += 45.0;
    ui.dispatch(down(track));
    assert_eq!(ui.state("beam").accepted_value().as_f64(), Some(50.0));
    ui.dispatch(InputEvent::PointerCancel { id });
    ui.dispatch(up(track));
    assert_eq!(ui.state("beam").accepted_value().as_f64(), Some(50.0));
    ui.dispatch(down(track));
    ui.dispatch(up(track));
    assert_eq!(ui.state("beam").accepted_value().as_f64(), Some(67.0));

    let vertical = source(100)
        .replace("axis: .y", "axis: .x")
        .replace("h: 500px", "w: 600px, h: 160px")
        .replace("pad_top: 50px", "pad_start: 60px")
        .replace("key: \"beam\"", "key: \"beam\", orientation: .vertical")
        .replace("w: 280px", "w: 30px")
        .replace("h: 30px", "h: 110px");
    let mut ui = Surface::new(&vertical, &[]);
    let viewport = ui.node("shelf");
    let thumb = ui.node("peg-a");
    let point = ui.center("peg-a");
    ui.dispatch(down(point));
    assert_eq!(ui.tree.controller_capture_token(id), None);
    let pan = [point[0] - 35.0, point[1]];
    ui.dispatch(movement(point, pan));
    assert_eq!(ui.tree.pointer_capture(id).unwrap().target(), viewport);
    assert_eq!(ui.tree.scroll_offset(viewport)[0], 35.0);
    ui.dispatch(up(pan));
    assert_eq!(ui.state("beam").accepted_value().as_f64(), Some(50.0));
    assert!(ui.state("beam").draft_value().is_none());

    assert!(ui.tree.set_scroll_offset(viewport, [0.0; 2]));
    ui.layout();
    ui.dispatch(down(point));
    let drag = [point[0], point[1] - 35.0];
    ui.dispatch(movement(point, drag));
    assert_eq!(ui.tree.pointer_capture(id).unwrap().target(), thumb);
    assert!(ui.tree.controller_capture_token(id).is_some());
    ui.dispatch(up(drag));
    assert!(ui.state("beam").accepted_value().as_f64().unwrap() > 50.0);
    assert_eq!(ui.tree.scroll_offset(viewport), [0.0; 2]);
}

#[test]
fn a_failed_dynamic_part_reload_keeps_the_slider_dragging() {
    let source = r#"
@fret(1)
extern volume: Number
component Track() {
    row(w: 100px, h: 24px) @wire(headless::Slider::Track) as export part track {
        slot thumb
    }
}
export component Main() {
    slider &volume(key: "volume", w: 100px, h: 24px, value <=> volume) {
        Track {
            fill thumb {
                row &grip(key: "grip", w: 12px, h: 24px) @wire(headless::Slider::Thumb) as export part thumb
            }
        }
        slider &nested(display: .none) {
            row @wire(headless::Slider::Track) as export part track
            row @wire(headless::Slider::Thumb) as export part thumb
        }
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let value = store.path("volume");
    let valid_part = store.path("thumb_part");
    let invalid_part = store.path("replacement_part");
    assert!(store.set(value, UiValue::F64(0.25)));
    assert!(store.set(valid_part, "thumb".into()));
    assert!(store.set(invalid_part, "handle".into()));
    let mounted = parse_blueprint(source)
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions::default().with(|options| options.track_changes = true),
        )
        .unwrap();
    let root = mounted.root();
    let slider = find_by_key(&tree, &store, &mounted, root, "volume").unwrap();
    let grip = find_by_key(&tree, &store, &mounted, slider, "grip").unwrap();
    let mut controls = BaseRuntime::default();
    controls.attach(&mut tree, &mut store, &mounted).unwrap();
    let _ = mounted.take_delta(&mut store);
    let id = controls.control(slider).unwrap();
    assert_eq!(
        controls.state(id).unwrap().part(PartId("thumb")),
        Some(grip)
    );
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 240.0])));
    controls.sync_range_layout(&mut tree);
    let bounds = tree.visual_bounds(grip).unwrap();
    let point = [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height / 2.0,
    ];
    assert!(
        controls
            .dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    button: PointerButton::Primary,
                    point,
                },
                Default::default(),
            )
            .consumed
    );
    let candidate = source.replace(
        "@wire(headless::Slider::Thumb) as export part thumb\n",
        "as export part replacement\n",
    );
    let error =
        parse_blueprint(&candidate.replace("@fret(1)", "@fret(1)\nstate discarded: Int = 1"))
            .unwrap_err();
    assert!(error.message.starts_with("E205:"));
    assert!(error.message.contains("requires part `thumb`"), "{error}");
    assert_eq!(
        find_by_key(&tree, &store, &mounted, slider, "grip"),
        Some(grip)
    );
    assert_eq!(mounted.part(grip), Some("thumb"));
    assert!(
        store
            .find_path(&mounted.namespace().unwrap().qualify("discarded"))
            .is_none()
    );
    assert!(mounted.take_delta(&mut store).sessions_reset.is_empty());

    let end = [point[0] + 35.0, point[1]];
    for event in [
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: end,
            delta: [35.0, 0.0],
        },
        InputEvent::PointerUp {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            point: end,
        },
    ] {
        assert!(
            controls
                .dispatch(&mut tree, &mut store, root, event, Default::default())
                .consumed
        );
    }
    assert!(tree.drain_actions().any(|action| matches!(
        action,
        UiAction::SetPath { source, path, phase: EditPhase::Commit, .. }
            if source == slider && path == value
    )));
}

#[test]
fn slider_fill_preserves_authored_cross_axis_bounds() {
    let horizontal = r#"
@fret(1)
export component Orrery() {
    slider &beam(
        key: "beam",
        default_value: 100,
        min: 0,
        max: 100,
        step: 1,
        w: 200px,
        h: 36px,
    ) {
        stack &groove(key: "groove", w: 200px, h: 36px) @wire(headless::Slider::Track) as export part track {
            frame &band(key: "band", h: 6px, offset_block: 15px, hit: .none) @wire(headless::Slider::Fill) as export part fill
            frame(key: "peg", w: 12px, h: 20px) @wire(headless::Slider::Thumb) as export part thumb
        }
    }
}
"#;
    let ui = Surface::new(horizontal, &[]);
    let rail = ui.tree.bounds(ui.node("groove")).unwrap();
    let band = ui.tree.bounds(ui.node("band")).unwrap();
    near(f64::from(band.height), 6.0);
    near(f64::from(band.y), f64::from(rail.y + 15.0));
    near(f64::from(band.x), f64::from(rail.x));
    near(
        f64::from(band.x + band.width),
        f64::from(ui.center("peg")[0]),
    );

    let vertical = r#"
@fret(1)
export component Orrery() {
    slider &beam(
        key: "beam",
        orientation: .vertical,
        default_value: 75,
        min: 0,
        max: 100,
        step: 1,
        w: 36px,
        h: 200px,
    ) {
        stack &groove(key: "groove", w: 36px, h: 200px) @wire(headless::Slider::Track) as export part track {
            frame &band(key: "band", w: 6px, offset_inline: 15px, hit: .none) @wire(headless::Slider::Fill) as export part fill
            frame(key: "peg", w: 20px, h: 12px) @wire(headless::Slider::Thumb) as export part thumb
        }
    }
}
"#;
    let ui = Surface::new(vertical, &[]);
    let rail = ui.tree.bounds(ui.node("groove")).unwrap();
    let band = ui.tree.bounds(ui.node("band")).unwrap();
    near(f64::from(band.width), 6.0);
    near(f64::from(band.x), f64::from(rail.x + 15.0));
    near(f64::from(band.y), f64::from(ui.center("peg")[1]));
    near(
        f64::from(band.y + band.height),
        f64::from(rail.y + rail.height),
    );
}

#[test]
fn slider_track_respects_border_and_padding_for_placement_and_drag() {
    let source = r#"
@fret(1)
export component Orrery() {
    slider &beam(
        key: "beam",
        default_value: 100,
        min: 0,
        max: 100,
        step: 1,
        w: 220px,
        h: 36px,
    ) {
        stack &groove(
            key: "groove",
            w: 220px,
            h: 36px,
            border: { width: 2px, color: #223344 },
            pad_x: 8px,
            pad_y: 4px,
        ) @wire(headless::Slider::Track) as export part track {
            frame &band(key: "band", h: 6px, offset_block: 9px, hit: .none) @wire(headless::Slider::Fill) as export part fill
            frame(key: "peg", w: 20px, h: 16px) @wire(headless::Slider::Thumb) as export part thumb
        }
    }
}
"#;
    let mut ui = Surface::new(source, &[]);
    let content = ui
        .tree
        .layout_box_model(ui.node("groove"))
        .unwrap()
        .content();
    let peg = ui.tree.bounds(ui.node("peg")).unwrap();
    let band = ui.tree.bounds(ui.node("band")).unwrap();

    // At 100%, thumb and fill stay strictly inside track's content box (border 2px + pad_x 8px).
    near(f64::from(content.width), 200.0);
    near(f64::from(content.height), 24.0);
    near(f64::from(peg.x), f64::from(content.x + 180.0));
    near(f64::from(peg.x + peg.width), f64::from(content.x + 200.0));
    near(f64::from(peg.y), f64::from(content.y + 4.0));
    near(f64::from(band.x), f64::from(content.x));
    near(
        f64::from(band.x + band.width),
        f64::from(peg.x + peg.width * 0.5),
    );
    near(f64::from(band.height), 6.0);

    // Clicking the left half-thumb of content-box sets value to 0, and center sets value to 50.
    let y = content.y + content.height * 0.5;
    let start_x = content.x + peg.width * 0.5;
    let mid_x = content.x + content.width * 0.5;
    let mouse_down = |point: [f32; 2]| InputEvent::PointerDown {
        id: PointerId::Mouse,
        point,
        button: PointerButton::Primary,
    };
    let mouse_up = |point: [f32; 2]| InputEvent::PointerUp {
        id: PointerId::Mouse,
        point,
        button: PointerButton::Primary,
    };

    ui.dispatch(mouse_down([mid_x, y]));
    ui.dispatch(mouse_up([mid_x, y]));
    near(ui.state("beam").accepted_value().as_f64().unwrap(), 50.0);

    ui.dispatch(mouse_down([start_x, y]));
    ui.dispatch(mouse_up([start_x, y]));
    near(ui.state("beam").accepted_value().as_f64().unwrap(), 0.0);
    let peg_zero = ui.tree.bounds(ui.node("peg")).unwrap();
    near(f64::from(peg_zero.x), f64::from(content.x));
}
