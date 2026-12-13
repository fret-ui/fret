#[test]
fn gpu_app_modal_scrim_composites_in_linear_light() {
    for theme in ["light", "dark", "high-contrast"] {
        let mut store = DataStore::new();
        let open = store.path("open");
        assert!(store.set(open, false.into()));
        let mut ui = mount_with_declarations(
            "app",
            theme,
            &["dialog"],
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
