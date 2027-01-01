use super::*;

const SCROLL: &str = r#"
@fret(1)
export component Orrery() {
    col &case(key: "case", w: 320px, h: 220px) {
        scroll_area &porthole(key: "porthole", w: 280px, h: 140px, min_thumb_length: 20) {
            scroll_view &shelf(key: "shelf", axis: .both, w: 280px, h: 140px) @wire(headless::ScrollArea::Viewport) as export part viewport {
                row &chart(key: "chart", w: 560px, h: 420px)
            }
            row &longitude(key: "longitude", h: 12px) @wire(headless::ScrollArea::HorizontalTrack) as export part horizontal_track {
                row(key: "longitude-grip", h: 8px, a11y_label: "Longitude") @wire(headless::ScrollArea::HorizontalThumb) as export part horizontal_thumb
            }
            row &latitude(key: "latitude", w: 12px) @wire(headless::ScrollArea::VerticalTrack) as export part vertical_track {
                row(key: "latitude-grip", w: 8px, a11y_label: "Latitude") @wire(headless::ScrollArea::VerticalThumb) as export part vertical_thumb
            }
        }
        scroll_bar &strip(
            key: "strip",
            default_value: 40,
            content_size: 500,
            viewport_size: 100,
            orientation: .horizontal,
            w: 250px,
            h: 24px,
        ) {
            row &rail(key: "rail", w: 250px, h: 16px) @wire(headless::ScrollBar::Track) as export part track {
                row &carriage(key: "carriage", h: 12px, a11y_label: "Virtual offset") @wire(headless::ScrollBar::Thumb) as export part thumb
            }
        }
    }
}
"#;

#[test]
fn scroll_area_uses_the_viewport_offset_for_wheel_drag_keys_and_semantics() {
    let mut ui = Surface::new(SCROLL, &[]);
    let viewport = ui.node("shelf");
    let area = ui.node("porthole");
    let horizontal = ui.node("longitude-grip");
    let vertical = ui.node("latitude-grip");
    let limit = ui.tree.scroll_limit(viewport);
    assert!(limit[0] > 0.0 && limit[1] > 0.0);
    let pinned = ui.tree.visual_bounds(ui.node("latitude")).unwrap();
    assert_eq!(ui.tree.state_attr(area, "data-overflow-start"), None);
    assert_eq!(ui.tree.state_attr(area, "data-overflow-end"), Some("true"));
    assert!(ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [40.0, 45.0],
        delta: [20.0, 30.0],
        modifiers: Modifiers::default()
    }));
    assert_eq!(ui.tree.scroll_offset(viewport), [20.0, 30.0]);
    assert_eq!(
        ui.tree.state_attr(area, "data-overflow-start"),
        Some("true")
    );
    assert_eq!(ui.tree.visual_bounds(ui.node("latitude")), Some(pinned));
    let from = ui.center("latitude-grip");
    let to = [from[0], from[1] + pinned.height];
    assert!(ui.pointer(PointerButton::Primary, from, true));
    assert!(ui.motion(from, to));
    assert!(ui.pointer(PointerButton::Primary, to, false));
    assert_eq!(ui.tree.scroll_offset(viewport), [20.0, limit[1]]);
    let numeric = ui.tree.semantic_node(vertical).unwrap();
    assert_eq!(numeric.role, SemanticsRole::ScrollBar);
    assert_eq!(numeric.controls, [viewport]);
    near(numeric.numeric.unwrap().value(), f64::from(limit[1]));
    assert_eq!(ui.tree.state_attr(vertical, "data-overflow-end"), None);
    ui.focus("longitude-grip");
    assert!(ui.key(KeyCode::End, Modifiers::default()));
    assert_eq!(ui.tree.scroll_offset(viewport), limit);
    assert_eq!(ui.tree.state_attr(area, "data-overflow-end"), None);
    assert!(ui.semantic("longitude-grip", SemanticsActions::SET_VALUE, Some(0.0)));
    assert_eq!(ui.tree.scroll_offset(viewport), [0.0, limit[1]]);
    assert_eq!(ui.tree.state_attr(horizontal, "data-overflow-start"), None);
    assert!(ui.actions().is_empty());
}

#[test]
fn scroll_area_overlay_visibility_preserves_native_scrolling_and_fades() {
    for visibility in ["always", "hover", "scrolling", "never"] {
        let source = SCROLL.replace(
            "min_thumb_length: 20",
            &format!("min_thumb_length: 20, visibility: .{visibility}"),
        );
        let mut ui = Surface::new(&source, &[]);
        let track = ui.node("latitude");
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            f32::from(visibility == "always")
        );
        ui.motion([40.0, 175.0], [40.0, 45.0]);
        ui.layout();
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            f32::from(matches!(visibility, "always" | "hover"))
        );
        assert!(ui.dispatch(InputEvent::Wheel {
            id: PointerId::Mouse,
            point: [40.0, 45.0],
            delta: [0.0, 30.0],
            modifiers: Modifiers::default(),
        }));
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            f32::from(visibility != "never")
        );
        if visibility == "never" {
            assert_eq!(
                ui.tree.style(track).unwrap().pointer_filter,
                fret_core::PointerFilter::IgnoreTree
            );
            assert!(ui.tree.scroll_offset(ui.node("shelf"))[1] > 0.0);
        }
        ui.motion([40.0, 45.0], [40.0, 215.0]);
        ui.layout();
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 1, Duration::from_millis(700));
        near(
            f64::from(ui.tree.style(track).unwrap().opacity),
            match visibility {
                "always" => 1.0,
                "never" => 0.0,
                _ => 0.5,
            },
        );
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 2, Duration::from_millis(100));
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            f32::from(visibility == "always")
        );
    }
}

#[test]
fn scroll_area_high_contrast_forces_discoverable_scrollbars_except_never() {
    for visibility in ["hover", "scrolling", "never"] {
        let source = SCROLL.replace(
            "min_thumb_length: 20",
            &format!("min_thumb_length: 20, visibility: .{visibility}"),
        );
        let mut ui = Surface::new(&source, &[]);
        let track = ui.node("latitude");
        assert_eq!(ui.tree.style(track).unwrap().opacity, 0.0, "{visibility}");

        let mut hc_env =
            fret_data::SurfaceEnvironment::new(ViewportMetrics::new([320.0, 220.0]), 1.0, 1.0);
        hc_env.high_contrast = true;
        ui.store
            .set_surface_environment(&ui.tree, ui.mount.root(), hc_env);
        ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
        ui.runtime
            .reconcile_bundle(&mut ui.tree, &mut ui.store, &mut ui.mount);
        ui.layout();
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            f32::from(visibility != "never"),
            "hc on: {visibility}"
        );

        let mut normal_env =
            fret_data::SurfaceEnvironment::new(ViewportMetrics::new([320.0, 220.0]), 1.0, 1.0);
        normal_env.high_contrast = false;
        ui.store
            .set_surface_environment(&ui.tree, ui.mount.root(), normal_env);
        ui.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
        ui.runtime
            .reconcile_bundle(&mut ui.tree, &mut ui.store, &mut ui.mount);
        ui.layout();
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 1, Duration::from_millis(900));
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            0.0,
            "hc off restored: {visibility}"
        );
    }
}

#[test]
fn scrolling_scroll_area_restores_opacity_on_track_or_thumb_hover_and_restarts_idle() {
    let source = SCROLL.replace(
        "min_thumb_length: 20",
        "min_thumb_length: 20, visibility: .scrolling",
    );
    for hover_thumb in [false, true] {
        let mut ui = Surface::new(&source, &[]);
        let track = ui.node("latitude");
        let rail = ui.tree.visual_bounds(track).unwrap();
        let away = [40.0, 45.0];
        assert!(ui.dispatch(InputEvent::Wheel {
            id: PointerId::Mouse,
            point: away,
            delta: [0.0, 30.0],
            modifiers: Modifiers::default(),
        }));
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 1, Duration::from_millis(700));
        assert_eq!(ui.tree.style(track).unwrap().opacity, 0.5);
        let hover = if hover_thumb {
            ui.center("latitude-grip")
        } else {
            [rail.x + rail.width * 0.5, rail.y + rail.height - 2.0]
        };
        assert_eq!(
            ui.tree.hit_test(ui.mount.root(), hover),
            Some(if hover_thumb {
                ui.node("latitude-grip")
            } else {
                track
            })
        );
        ui.motion(away, hover);
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            1.0,
            "hover thumb: {hover_thumb}"
        );
        ui.layout();
        ui.tree.reconcile_active_pointer_hover();
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 2, Duration::from_secs(2));
        assert_eq!(ui.tree.style(track).unwrap().opacity, 1.0);
        ui.motion(hover, away);
        ui.layout();
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 3, Duration::from_millis(590));
        assert_eq!(ui.tree.style(track).unwrap().opacity, 1.0);
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 4, Duration::from_millis(110));
        assert_eq!(ui.tree.style(track).unwrap().opacity, 0.5);
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 5, Duration::from_millis(100));
        assert_eq!(ui.tree.style(track).unwrap().opacity, 0.0);
    }
}

#[test]
fn scroll_area_reserves_the_rtl_left_corner_for_the_vertical_bar() {
    for (direction, rtl) in [("ltr", false), ("rtl", true)] {
        let source = SCROLL.replace(
            "min_thumb_length: 20",
            &format!("min_thumb_length: 20, direction: .{direction}"),
        );
        let ui = Surface::new(&source, &[]);
        let viewport = ui.tree.visual_bounds(ui.node("shelf")).unwrap();
        let vertical = ui.tree.visual_bounds(ui.node("latitude")).unwrap();
        let horizontal = ui.tree.visual_bounds(ui.node("longitude")).unwrap();
        assert_eq!(vertical.y, viewport.y);
        assert_eq!(
            horizontal.y + horizontal.height,
            viewport.y + viewport.height
        );
        assert_eq!(vertical.y + vertical.height, horizontal.y);
        if rtl {
            assert_eq!(vertical.x, viewport.x);
            assert_eq!(horizontal.x, vertical.x + vertical.width);
            assert_eq!(horizontal.x + horizontal.width, viewport.x + viewport.width);
        } else {
            assert_eq!(vertical.x + vertical.width, viewport.x + viewport.width);
            assert_eq!(horizontal.x, viewport.x);
            assert_eq!(horizontal.x + horizontal.width, vertical.x);
        }
    }
}

#[test]
fn viewport_scrollbar_overlays_the_viewport_and_shares_visibility_behavior() {
    for visibility in ["always", "hover", "scrolling"] {
        let source = format!(
            r#"
@fret(1)
export component Orrery() {{
    row(w: 320px, h: 220px) {{
        scroll_bar(visibility: .{visibility}, w: 280px, h: 140px) {{
            scroll_view &shelf(key: "shelf", axis: .y, w: 280px, h: 140px) @wire(headless::ScrollBar::Viewport) as export part viewport {{
                row &chart(key: "chart", w: 280px, h: 420px)
            }}
            row &latitude(key: "latitude", w: 12px) @wire(headless::ScrollBar::Track) as export part track {{
                row(key: "latitude-grip", w: 8px) @wire(headless::ScrollBar::Thumb) as export part thumb
            }}
        }}
    }}
}}
"#
        );
        let mut ui = Surface::new(&source, &[]);
        let viewport = ui.node("shelf");
        let track = ui.node("latitude");
        let thumb = ui.node("latitude-grip");
        let bounds = ui.tree.bounds(viewport).unwrap();
        let rail = ui.tree.bounds(track).unwrap();
        near(
            f64::from(rail.x + rail.width),
            f64::from(bounds.x + bounds.width),
        );
        near(f64::from(rail.height), f64::from(bounds.height));
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            f32::from(visibility == "always")
        );

        ui.motion([40.0, 175.0], [40.0, 45.0]);
        ui.layout();
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            f32::from(visibility != "scrolling")
        );
        let wheel = |point| InputEvent::Wheel {
            id: PointerId::Mouse,
            point,
            delta: [0.0, 30.0],
            modifiers: Modifiers::default(),
        };
        assert!(ui.dispatch(wheel([40.0, 45.0])));
        assert_eq!(ui.tree.style(track).unwrap().opacity, 1.0);
        assert!(ui.dispatch(wheel(ui.center("latitude-grip"))));
        assert_eq!(ui.tree.scroll_offset(viewport)[1], 60.0);
        assert!(ui.semantic("latitude-grip", SemanticsActions::SET_VALUE, Some(100.0)));
        assert_eq!(ui.tree.scroll_offset(viewport)[1], 100.0);
        assert!(ui.actions().is_empty());

        ui.motion([40.0, 45.0], [40.0, 215.0]);
        ui.layout();
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 1, Duration::from_millis(700));
        near(
            f64::from(ui.tree.style(track).unwrap().opacity),
            if visibility == "always" { 1.0 } else { 0.5 },
        );
        ui.runtime
            .advance(&mut ui.tree, &mut ui.store, 2, Duration::from_millis(100));
        assert_eq!(
            ui.tree.style(track).unwrap().opacity,
            f32::from(visibility == "always")
        );

        let _ = ui
            .tree
            .node_mut(ui.node("chart"))
            .unwrap()
            .edit_style(|style| {
                style.h = Some(AxisSizing::Length(Length::Px(70.0)));
            });
        ui.layout();
        assert_eq!(ui.tree.scroll_limit(viewport)[1], 0.0);
        assert_eq!(ui.tree.style(track).unwrap().opacity, 0.0);
        assert_eq!(ui.tree.focus_mode(thumb), fret_core::FocusMode::None);
    }
}

#[test]
fn horizontal_scrollbar_preserves_vertical_fling_and_rolls_back_only_its_lease() {
    let mut ui = Surface::new(SCROLL, &[]);
    let viewport = ui.node("shelf");
    let surface = ui.mount.root();
    assert!(ui.tree.set_scroll_offset(viewport, [25.0, 0.0]));
    let touch = PointerId::Touch(1);
    let button = PointerButton::Primary;
    ui.dispatch(PointerPhase::Down(button).at(touch, [40.0, 105.0]));
    for y in [90.0, 75.0] {
        let _ = ui.tree.tick_caret(0.016);
        ui.dispatch(PointerPhase::Move([0.0, -15.0]).at(touch, [40.0, y]));
    }
    ui.dispatch(PointerPhase::Up(button).at(touch, [40.0, 75.0]));
    let vertical = ui.tree.scroll_write_lease(viewport, 1).unwrap();
    ui.layout();

    let start = ui.center("longitude-grip");
    let end = [start[0] + 30.0, start[1]];
    assert!(ui.pointer(button, start, true));
    assert!(ui.motion(start, end));
    assert!(ui.tree.scroll_offset(viewport)[0] > 25.0);
    assert_eq!(ui.tree.scroll_write_lease(viewport, 1), Some(vertical));
    let before_fling = ui.tree.scroll_offset(viewport)[1];
    assert!(ui.tree.tick_animations(0.02));
    let after_fling = ui.tree.scroll_offset(viewport)[1];
    assert!(after_fling > before_fling);
    ui.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    assert_eq!(ui.tree.scroll_offset(viewport), [25.0, after_fling]);
    assert_eq!(ui.tree.scroll_write_lease(viewport, 0), None);

    assert!(ui.pointer(button, start, true));
    assert!(ui.motion(start, end));
    let newer = ui
        .tree
        .acquire_scroll_write_lease(surface, viewport, 0)
        .unwrap();
    assert!(ui.tree.write_leased_scroll(newer, 110.0));
    ui.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    assert_eq!(ui.tree.scroll_offset(viewport), [110.0, after_fling]);
    assert_eq!(ui.tree.scroll_write_lease(viewport, 0), Some(newer));
    assert_eq!(ui.tree.scroll_write_lease(viewport, 1), Some(vertical));
}

#[test]
fn standalone_scrollbar_uses_virtual_metrics_and_nonoverflowing_axes_are_not_tabbable() {
    let source = SCROLL.replace("h: 420px", "h: 70px");
    let mut ui = Surface::new(&source, &[]);
    let track = ui.tree.bounds(ui.node("rail")).unwrap();
    let thumb = ui.tree.bounds(ui.node("carriage")).unwrap();
    near(f64::from(thumb.width / track.width), 0.2);
    assert!(
        !ui.tree
            .semantic_node(ui.node("latitude-grip"))
            .unwrap()
            .actions
            .contains(SemanticsActions::SET_VALUE)
    );
    assert_eq!(
        ui.tree.focus_mode(ui.node("latitude-grip")),
        fret_core::FocusMode::None
    );
    ui.focus("carriage");
    assert!(ui.key(KeyCode::PageDown, Modifiers::default()));
    assert_eq!(ui.state("strip").accepted_value(), &UiValue::F64(140.0));
    assert!(ui.semantic("carriage", SemanticsActions::DECREMENT, None));
    assert_eq!(ui.state("strip").accepted_value(), &UiValue::F64(100.0));
}

#[test]
fn scroll_area_viewport_enters_tab_order_only_with_overflow_on_an_active_axis() {
    let mut ui = Surface::new(
        r#"
@fret(1)
export component Orrery() {
    col {
        button(key: "before", value: "Before")
        scroll_area &area(w: 160px, h: 80px) {
            scroll_view(key: "viewport", axis: .both, w: 160px, h: 80px) @wire(headless::ScrollArea::Viewport) as export part viewport {
                row(key: "content", w: 80px, h: 40px)
            }
        }
        button(key: "after", value: "After")
    }
}
"#,
        &[],
    );
    let viewport = ui.node("viewport");
    let content = ui.node("content");
    for (axis, [width, height], overflow) in [
        ("both", [80.0, 40.0], false),
        ("both", [240.0, 40.0], true),
        ("vertical", [240.0, 40.0], false),
        ("vertical", [240.0, 120.0], true),
        ("both", [80.0, 40.0], false),
    ] {
        let _ = ui
            .tree
            .node_mut(viewport)
            .unwrap()
            .apply_property("scroll-axis", &axis.into());
        assert_eq!(ui.tree.scroll_axes(viewport), [axis == "both", true]);
        ui.tree
            .node_mut(content)
            .unwrap()
            .edit_style(|style| {
                style.w = Some(AxisSizing::Length(Length::Px(width)));
                style.h = Some(AxisSizing::Length(Length::Px(height)));
            })
            .unwrap();
        ui.layout();
        assert_eq!(
            ui.tree.focus_mode(viewport),
            if overflow {
                fret_core::FocusMode::All
            } else {
                fret_core::FocusMode::None
            },
        );
        if !overflow {
            assert_ne!(
                ui.tree.focused(),
                Some(viewport),
                "focus must leave the viewport when overflow ends"
            );
        }
        ui.focus("before");
        assert!(ui.key(KeyCode::Tab, Modifiers::default()));
        assert_eq!(
            ui.tree.focused(),
            Some(if overflow { viewport } else { ui.node("after") })
        );
    }
}

#[test]
fn scroll_area_without_authored_bars_retains_its_core_scrolling() {
    let mut ui = Surface::new(
        r#"
@fret(1)
export component Orrery() {
    scroll_area &porthole(key: "porthole", w: 160px, h: 80px) {
        scroll_view &shelf(key: "shelf", axis: .y, w: 160px, h: 80px) @wire(headless::ScrollArea::Viewport) as export part viewport {
            row &chart(key: "chart", w: 160px, h: 200px)
        }
    }
}
"#,
        &[],
    );
    let viewport = ui.node("shelf");
    let area = ui.node("porthole");
    assert_eq!(ui.tree.state_attr(area, "data-overflow-end"), Some("true"));
    assert!(ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [30.0, 30.0],
        delta: [0.0, 50.0],
        modifiers: Modifiers::default()
    }));
    assert_eq!(ui.tree.scroll_offset(viewport), [0.0, 50.0]);
    assert_eq!(
        ui.tree.state_attr(area, "data-overflow-start"),
        Some("true")
    );
}

#[test]
fn scrollbar_lease_follows_the_dispatch_seat_and_device() {
    use fret_core::InputRoutePolicy;

    let mut ui = Surface::new(SCROLL, &[]);
    let viewport = ui.node("shelf");
    let surface = ui.mount.root();
    let a = SeatId::PRIMARY;
    let b = SeatId(2);
    let device = InputDeviceId(21);
    let start = ui.center("longitude-grip");
    let end = [start[0] + 30.0, start[1]];
    let drag = |ui: &mut Surface| {
        for (phase, point) in [
            (PointerPhase::Down(PointerButton::Primary), start),
            (PointerPhase::Move([30.0, 0.0]), end),
        ] {
            assert!(
                ui.runtime
                    .dispatch_for_pointer(
                        &mut ui.tree,
                        &mut ui.store,
                        surface,
                        phase.at(PointerId::Mouse, point),
                        Default::default(),
                        (Some(device), None),
                    )
                    .consumed
            );
        }
        ui.tree.scroll_write_lease(viewport, 0).unwrap()
    };
    ui.tree.set_pointer_device_seat(device, b);
    ui.tree
        .set_active_stack_scope(surface, Some(InputRoutePolicy::UiThenEngine));
    assert!(ui.tree.set_active_stack_policy_for_seat(
        surface,
        a,
        Some(InputRoutePolicy::EngineOnly)
    ));
    assert!(
        ui.tree
            .acquire_scroll_write_lease_for_seat(surface, viewport, 0, a, None)
            .is_none()
    );
    assert!(
        ui.tree
            .acquire_scroll_write_lease_for_seat(surface, viewport, 0, a, Some(device))
            .is_none()
    );
    let lease = drag(&mut ui);
    ui.tree.retire_input_seat(a);
    assert_eq!(ui.tree.scroll_write_lease(viewport, 0), Some(lease));
    ui.tree.set_pointer_device_seat(device, a);
    assert!(!ui.tree.write_leased_scroll(lease, 50.0));
    let _ = ui.runtime.dispatch_for_pointer(
        &mut ui.tree,
        &mut ui.store,
        surface,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end),
        Default::default(),
        (Some(device), None),
    );
    assert!(ui.tree.set_scroll_offset(viewport, [0.0, 0.0]));
    ui.layout();

    ui.tree.set_pointer_device_seat(device, b);
    let lease = drag(&mut ui);
    ui.tree.retire_input_seat(b);
    assert!(!ui.tree.write_leased_scroll(lease, 50.0));
}

#[test]
fn continuous_wheel_and_thumb_drag_publish_new_offsets_without_allocations() {
    let mut ui = Surface::new(SCROLL, &[]);
    let viewport = ui.node("shelf");
    let thumb = ui.node("latitude-grip");
    for frame in 0..16 {
        let before = ui.tree.scroll_offset(viewport)[1];
        let stats = allocation_counter::measure(|| {
            assert!(ui.dispatch(InputEvent::Wheel {
                id: PointerId::Mouse,
                point: [40.0, 45.0],
                delta: [0.0, 3.0],
                modifiers: Modifiers::default(),
            }));
        });
        let after = ui.tree.scroll_offset(viewport)[1];
        assert!(after > before);
        let projection = ui.tree.control_semantics(thumb).unwrap();
        assert_eq!(projection.controls, [viewport]);
        near(projection.numeric.unwrap().value(), after.into());
        if frame >= 2 {
            assert_eq!(stats.bytes_total, 0, "wheel frame {frame}: {stats:?}");
        }
    }
    assert_active_drag(SCROLL, "latitude-grip", "porthole", [0., 2.], Some("shelf"));
    assert_active_drag(SCROLL, "carriage", "strip", [2., 0.], None);
}

#[test]
fn cancelling_a_large_scrollbar_drag_restores_the_fractional_lease() {
    let mut ui = Surface::new(SCROLL, &[]);
    let viewport = ui.node("shelf");
    ui.tree
        .node_mut(viewport)
        .unwrap()
        .set_scroll_content_extent([560., 64_250_000.])
        .unwrap();
    ui.layout();
    let initial = 32_125_000.062_5;
    assert!(
        ui.tree
            .set_scroll_offset_for_reveal_f64(viewport, [0., initial])
    );
    ui.layout();
    assert_eq!(ui.tree.scroll_offset_f64(viewport)[1], initial);
    let from = ui.center("latitude-grip");
    assert!(ui.pointer(PointerButton::Primary, from, true));
    assert!(ui.motion(from, [from[0], from[1] + 13.]));
    assert!(ui.tree.scroll_offset_f64(viewport)[1] > initial);
    ui.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    assert_eq!(ui.tree.scroll_offset_f64(viewport)[1], initial);
}
