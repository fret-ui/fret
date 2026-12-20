#[test]
fn gpu_app_empty_input_placeholder_glyphs_meet_contrast_targets() {
    for theme in APP_THEMES {
        let minimum = if theme == "high-contrast" { 7.0 } else { 4.5 };
        let mut store = DataStore::new();
        let value = store.path("empty_value");
        let placeholder = store.path("hint");
        assert!(store.set(value, text("")));
        assert!(store.set(placeholder, text("")));
        let mut ui = mount_with_declarations(
            "app",
            theme,
            &["Input", "SearchInput"],
            "extern readonly empty_value: String\nextern readonly hint: String",
            r#"
Input(value: empty_value, placeholder: hint, w: 260px)
SearchInput(query: empty_value, placeholder: hint, w: 260px)
"#,
            store,
        );
        settle(&mut ui);
        let keys = ["input", "search_input"];
        let areas = keys.map(|key| content(&ui, keyed(&ui, key)));
        let blank = pixels::capture(&ui);
        assert!(ui.store.set(placeholder, text("Search previews")));
        settle(&mut ui);
        let painted = pixels::capture(&ui);
        for (key, area) in keys.into_iter().zip(areas) {
            assert_eq!(content(&ui, keyed(&ui, key)), area);
            let peak = pixels::region(&painted, area)
                .zip(pixels::region(&blank, area))
                .map(|(ink, background)| pixels::contrast_ratio(ink, background))
                .fold(1.0, f32::max);
            assert!(
                peak >= minimum,
                "{theme} {key}: placeholder contrast {peak:.2}:1"
            );
        }
    }
}
