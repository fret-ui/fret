#[test]
fn gpu_app_modal_scrim_composites_in_linear_light() {
    for theme in ["light", "dark", "high-contrast"] {
        let mut store = DataStore::new();
        let open = store.path("open");
        assert!(store.set(open, false.into()));
        let mut ui = mount_with_declarations(
            "app",
            theme,
            &["Dialog"],
            r#"extern overlay_open: Bool = "open""#,
            r#"
frame(w: 128px, h: 128px, bg: #A0A0A0)
Dialog(open <=> overlay_open, title: "Export settings")
"#,
            store,
        );
        settle(&mut ui);
        // A flat, nonblack patch stays measurable in every palette, even with backdrop blur.
        let point = [64.0, 64.0];
        let before = pixels::at(&pixels::capture(&ui), point);
        pixels::assert_color(before, [160, 160, 160, 255]);
        assert!(ui.store.set(open, true.into()));
        settle(&mut ui);
        let layer = ui.tree.surface_layers(ui.root()).next().unwrap();
        assert_eq!(layer.kind, LayerKind::Modal);
        assert_eq!(
            layer.scrim_color,
            registry_palette("app", theme)("$scrim.modal")
        );
        let after = pixels::at(&pixels::capture(&ui), point);
        assert!(after[0] < before[0], "{theme}: {before:?} -> {after:?}");
        pixels::assert_color(
            after,
            pixels::srgb(composite_over(layer.scrim_color, pixels::linear(before))),
        );
    }
}

#[test]
fn gpu_app_popup_chrome_in_all_palettes_and_rtl() {
    use fret_core::behaviors::PlacementSide;

    const TOOLTIPS: &str = r#"
TooltipProvider(delay_ms: 80) {
    Tooltip(message: "Save your draft", attached: true, show_arrow: true, align: .Center) {
        fill trigger { Button(key: "save", label: "Save draft") }
    }
    Tooltip(message: "Send for review", attached: true, show_arrow: true, align: .Center) {
        fill trigger { Button(key: "send", label: "Send draft") }
    }
}
"#;
    const POPOVER: &str = r#"
Popover(show_arrow: true, trigger_label: "Export settings", title: "Export settings",
    description: "Apply these settings to future exports.") {
    fill body { text("Color profile: sRGB", color: $AppTokens.text.primary, selectable: false) }
}
"#;
    const MENU: &str = r#"
Menu(show_arrow: true, safe_corridor: true, trigger_label: "Actions", items: [
    { id: 1u64, label: "Rename", shortcut: "F2" },
    { id: 2u64, label: "Show grid", kind: .Checkbox, default_checked: true },
    { id: 3u64, label: "Compact", kind: .Radio, group: "density", default_checked: true },
    { id: 4u64, label: "Export", kind: .Submenu, items: [
        { id: 5u64, label: "PNG image" },
        { id: 6u64, label: "PDF document" },
    ] },
])
"#;

    for (theme, direction, name) in [
        ("light", "ltr", "light"),
        ("dark", "ltr", "dark"),
        ("high-contrast", "ltr", "high-contrast"),
        ("light", "rtl", "rtl"),
    ] {
        for (kind, source, symbols, label) in [
            (
                "tooltip",
                TOOLTIPS,
                &["TooltipProvider", "Tooltip", "Button"][..],
                "Send for review",
            ),
            ("popover", POPOVER, &["Popover"][..], "Color profile: sRGB"),
            ("menu", MENU, &["Menu"][..], "PNG image"),
        ] {
            let top = if kind == "tooltip" { 64 } else { 20 };
            let body = format!(
                "row(w: 100%, gap: 20dp, direction: .{direction}, pad: 20dp, pad_top: {top}dp) {{ {source} }}"
            );
            let mut ui = mount("app", theme, symbols, &body, DataStore::new());
            // Keep desktop layout density while rasterizing at 2x.
            ui.set_environment(fret_data::SurfaceEnvironment::new(
                ui.viewport(),
                SCALE,
                SCALE,
            ));
            settle(&mut ui);
            match kind {
                "tooltip" => {
                    ui.hover(&Finder::Key("save"), true).unwrap();
                    ui.pump(Duration::from_millis(80)).unwrap();
                    ui.hover(&Finder::Key("send"), true).unwrap();
                }
                "popover" => ui
                    .click(
                        &Finder::Label("Export settings").and(Finder::Role(SemanticsRole::Button)),
                        true,
                    )
                    .unwrap(),
                _ => {
                    click(&mut ui, "menu_trigger");
                    settle(&mut ui);
                    ui.click(
                        &Finder::Label("Export").and(Finder::Role(SemanticsRole::MenuItem)),
                        true,
                    )
                    .unwrap();
                }
            }
            settle(&mut ui);
            let layers: Vec<_> = ui.tree.surface_layers(ui.root()).collect();
            let capture = pixels::capture(&ui);
            crate::craft_harness::save_fixture_capture(
                &capture.image,
                &format!("{kind}-{name}.png"),
            );
            assert_eq!(
                layers.len(),
                if kind == "menu" { 2 } else { 1 },
                "{kind}-{name}"
            );
            assert!(capture.stats.glyph_instances > 0);
            eprintln!(
                "{kind}-{name}: {} ({:?}, {:?})",
                capture.adapter.name, capture.adapter.backend, capture.adapter.device_type
            );
            let fill = registry_palette("app", theme)(if kind == "tooltip" {
                "$text.primary"
            } else {
                "$surface.overlay"
            });
            for layer in layers {
                let placed = ui.tree.layer_placement(layer.root).unwrap();
                let arrow = placed.arrow.expect("resolved arrow");
                let arrow_center = center(visual(&ui, layer.arrow.expect("arrow part")));
                let panel = visual(&ui, layer.root);
                if kind == "tooltip" {
                    let text = crate::craft_harness::required_text(&ui, label);
                    let text = visual(&ui, text);
                    assert!(
                        text.height < 20.0 && panel.height - text.height <= 15.0,
                        "{kind}-{name}: expected one line with tight padding, panel {panel:?}, text {text:?}"
                    );
                } else if kind == "popover" {
                    let text = crate::craft_harness::required_text(&ui, label);
                    let text = visual(&ui, text);
                    assert!(
                        panel.y + panel.height - text.y - text.height <= 18.0,
                        "{kind}-{name}: extra space below the last line, panel {panel:?}, text {text:?}"
                    );
                }
                let (axis, edge, offset) = match arrow.edge() {
                    PlacementSide::Above => (1, panel.y, -2.0),
                    PlacementSide::Below => (1, panel.y + panel.height, 2.0),
                    PlacementSide::Left => (0, panel.x, -2.0),
                    PlacementSide::Right => (0, panel.x + panel.width, 2.0),
                };
                assert!(
                    (arrow_center[axis] - edge).abs() < 1.0,
                    "{kind}-{name}: {arrow_center:?} at {edge}"
                );
                let mut outside = arrow_center;
                outside[axis] = edge + offset;
                pixels::assert_color(pixels::at(&capture, outside), pixels::srgb(fill));
                let mut inside = arrow_center;
                inside[axis] = edge - offset.signum() * 0.5;
                pixels::assert_color(pixels::at(&capture, inside), pixels::srgb(fill));
                if layer.parent_layer.is_some() {
                    assert!(layer.safe_corridor);
                    assert_eq!(
                        placed.side,
                        if direction == "rtl" {
                            PlacementSide::Left
                        } else {
                            PlacementSide::Right
                        }
                    );
                }
            }
            crate::craft_harness::assert_drawlist_text_contrast_with_required(
                &mut ui,
                super::SIZE,
                kind,
                theme == "high-contrast",
                16.0,
                &[label],
            );
        }
    }
}
