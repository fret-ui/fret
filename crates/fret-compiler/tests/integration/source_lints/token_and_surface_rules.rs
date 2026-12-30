use super::*;

#[test]
fn narrow_single_line_text_checks_height_and_resolved_leaf_styles() {
    let rule = "narrow_single_line_text";
    assert_lint_levels(
        rule,
        "export component App(title: String) { row(h: 40dp) { text(title) } }",
        Some(Severity::Warning),
    );
    expect_warnings(
        r#"
        skin Single { max_lines: 1 }
        skin Short { truncate: true }
        export component App(title: String) {
            col {
                row(h: clamp(10dp, .fit, 36dp)) { text(f"{title}") }
                row(h: 41dp) { text(title) }
                row(h: 32dp) {
                    text("static")
                    text(title, skin: Single)
                    text(title, skin: Short)
                    text(title, truncate: true)
                    text(title, max_lines: 1, overflow_wrap: .anywhere)
                }
            }
        }"#,
        rule,
        1,
    );
}

#[test]
fn overlay_in_pane_surface_respects_portals_and_overlay_roots() {
    let rule = "overlay_in_pane_surface";
    expect_warnings(
        "component Modal() { stack {} } export component Panel() { stack { Modal() } }",
        rule,
        1,
    );
    assert_lint_levels(
        rule,
        "export component DockPane(open: Bool) { col { dialog(open: open) { row @wire(headless::Dialog::Content) } } }",
        Some(Severity::Warning),
    );
    expect_warnings(
        r#"export component Pane(open: Bool) {
        stack &host @portal_host(space: .surface, clip: .surface, modal: .surface) {
            row { dialog(open: open) { row @wire(headless::Dialog::Content) } }
            box(open: open) @portal(to: &host) { dialog(open: open) { row @wire(headless::Dialog::Content) } }
        }
    }"#,
        rule,
        0,
    );
    expect_warnings(
        "export component App(open: Bool) { dialog(open: open) { row @wire(headless::Dialog::Content) } }",
        rule,
        0,
    );
    expect_warnings(
        r#"export component DockPane() {
        event dismiss()
        stack { frame(w: .fill, h: .fill, bg: #0000) { on press => emit self::dismiss() } }
    }"#,
        rule,
        1,
    );
}

#[test]
fn for_missing_stable_key_checks_the_index_binder_and_format_holes() {
    let rule = "for_missing_stable_key";
    assert_lint_levels(
        rule,
        "export component App(items: List<String>) { for item, idx in items key idx { frame } }",
        Some(Severity::Warning),
    );
    expect_warnings(
        r#"export component App(items: List<String>) { for item, idx in items key f"{idx}" { frame } }"#,
        rule,
        1,
    );
    expect_warnings(
        r#"export component App(items: List<String>) { for item, idx in items key f"{item}#{idx}" { frame } }"#,
        rule,
        0,
    );
    expect_warnings(
        "export component App(items: List<String>) { for item, idx in items key item { frame } }",
        rule,
        0,
    );
    assert!(
        !fret_syntax::parse(
            "@fret(1)\nexport component App(items: List<String>) { for item in items { frame } }"
        )
        .is_ok()
    );
}

#[test]
fn unbounded_scroll_for_loop_checks_direct_inputs_and_virtual_identity() {
    let rule = "unbounded_scroll_for_loop";
    let library = check_package(
        "export component ListPanel(items: List<String>) { scroll_view(h: 80dp) { for item in items key item { frame } } }",
        "",
        "library",
        false,
    );
    assert_eq!(lint(&library, rule), Some(Severity::Warning));
    assert_lint_levels(
        rule,
        "export component App(items: List<String>) { scroll_view(h: 80dp) { for item in items key item { frame } } }",
        Some(Severity::Warning),
    );
    expect_warnings(
        r#"extern readonly items: List<String> = "items"
        export component App() { scroll_view(h: 80dp) { col { for item in items key item { frame } } } }"#,
        rule,
        1,
    );
    for source in [
        "export component App(items: VirtualAdapter<String>) { scroll_view(h: 80dp) { for item in @virtual(items, extent: 24dp) { frame } } }",
        "export component App() { scroll_view(h: 80dp) { for item in [1, 2, 3] key item { frame } } }",
        "export component App(items: List<String>) { for item in items key item { frame } }",
    ] {
        expect_warnings(source, rule, 0);
        expect_warnings(source, "for_missing_stable_key", 0);
    }
}

#[test]
fn design_token_rules_warn_by_default_for_nodes_and_skins() {
    for (rule, property) in [
        ("no_raw_color", "color: #ff0"),
        ("no_raw_font_size", "font_size: 14dp"),
        ("no_raw_radius", "radius: 4dp"),
    ] {
        for source in [
            format!("export component App() {{ row({property}) }}"),
            format!("skin Raw {{ {property} }} export component App() {{ row(skin: Raw) }}"),
        ] {
            assert_lint_levels(rule, &source, Some(Severity::Warning));
        }
    }
    let clean = check(
        r#"
        tokens Palette as palette { paint: Color = #fff; curve: Length = 4dp; size: Length = 12dp }
        theme other for Palette { paint = #000; curve = 3dp; size = 16dp }
        skin Clean { radius: $palette.curve; font_size: $palette.size; color: $palette.paint }
        export component App() {
            col(skin: Clean) {
                row(bg: #0000, radius: 0)
                row(bg: #ffffff00, radius: 0dp)
                row(bg: srgba(1.0, 0.0, 0.0, 0.0), radius: 0px)
            }
        }"#,
        "",
    );
    assert!(clean.fretb.is_some(), "{:#?}", clean.diagnostics);
    for rule in ["no_raw_color", "no_raw_radius", "no_raw_font_size"] {
        assert_eq!(lint(&clean, rule), None);
    }
    for paint in [
        "#000",
        "#ff0000",
        "#ffffff10",
        "srgba(1.0, 0.0, 0.0, 1.0)",
        "oklch(0.5, 0.1, 20deg)",
    ] {
        let output = check(
            &format!("export component App() {{ frame(bg: {paint}) }}"),
            "",
        );
        assert!(output.fretb.is_some(), "{paint} {:#?}", output.diagnostics);
        assert_eq!(
            lint(&output, "no_raw_color"),
            Some(Severity::Warning),
            "{paint}"
        );
    }
}

#[test]
fn icon_only_control_checks_concrete_calls_and_forwarded_labels() {
    let rule = "icon_only_control_missing_a11y_label";
    expect_warnings(
        "export component App() { toggle { frame @wire(headless::Toggle::Trigger) } }",
        rule,
        1,
    );
    assert_lint_levels(
        rule,
        r#"export component App() { button { icon(path: "M0 0H1", view_box: (0.0, 0.0, 1.0, 1.0)) } }"#,
        Some(Severity::Warning),
    );
    expect_warnings("export component App() { button {} }", rule, 1);
    expect_warnings(
        r#"component IconButton(...root: Props<A11y>) { button(...root) { frame } }
        export component App() { col { IconButton() ; IconButton(a11y_label: "Close") } }"#,
        rule,
        1,
    );
    for source in [
        r#"export component App() { button(a11y_label: "Close") { frame } }"#,
        r#"export component App() { button { text("Close") } }"#,
        r#"export component App() { button { slot content } }"#,
        r#"component IconButton(label: String, ...root: Props<A11y>) { button(...root, a11y_label: label) { frame } } export component App() { IconButton(label: "Close") }"#,
    ] {
        expect_warnings(source, rule, 0);
    }
}

#[test]
fn loop_keys_traces_extern_fields_let_aliases_and_ternary_index_keys() {
    // A-P2-9: Expr::Field on extern struct and local `let` aliases trigger unbounded_scroll_for_loop.
    let field_and_let = r#"
    struct Model { items: List<String> }
    extern readonly model: Model = "host.model"
    export component App(direct: List<String>, view: Model) {
        let rows = model.items
        let direct_alias = direct
        scroll_view(h: 80dp) {
            col {
                for item in model.items key item { frame }
                for item in rows key item { frame }
                for item in direct_alias key item { frame }
                for item in view.items key item { frame }
            }
        }
    }"#;
    expect_warnings(field_and_let, "unbounded_scroll_for_loop", 3);

    // Bounded local literal alias must not trigger.
    expect_warnings(
        r#"export component App() {
            let fixed = ["a", "b"]
            scroll_view(h: 80dp) { for item in fixed key item { frame } }
        }"#,
        "unbounded_scroll_for_loop",
        0,
    );

    // A-P2-10: Ternary where ALL branches depend on loop index still triggers for_missing_stable_key.
    expect_warnings(
        r#"export component App(flag: Bool, items: List<String>) {
            for item, idx in items key (flag ? idx : idx + 1) { frame }
        }"#,
        "for_missing_stable_key",
        1,
    );
    // Stable ID with index fallback (log_console pattern) remains allowed.
    expect_warnings(
        r#"struct Row { id: u64 }
        export component App(rows: List<Row>) {
            for row, idx in rows key (row.id == 0u64 ? f"index-{idx}" : f"id-{row.id}") { frame }
        }"#,
        "for_missing_stable_key",
        0,
    );
}

#[test]
fn design_tokens_handles_signed_colors_shadowed_fns_business_params_and_defaults() {
    let config = "no_raw_color = 'warn'\nno_raw_radius = 'warn'\nno_raw_font_size = 'warn'";

    // A-P2-11: signed and grouped channel literals in oklch().
    for paint in [
        "oklch(0.5, 0.1, -20deg)",
        "oklch((0.5), (0.1), (-20deg))",
        "linear_rgba(0.2, 0.4, 0.6, 1.0)",
    ] {
        let output = check(
            &format!("export component App() {{ frame(bg: {paint}) }}"),
            config,
        );
        assert!(output.fretb.is_some(), "{paint} {:#?}", output.diagnostics);
        assert_eq!(
            lint(&output, "no_raw_color"),
            Some(Severity::Warning),
            "{paint}"
        );
    }

    // A-P2-12: local helper function named `rgba` or shadowing `oklch` is not a raw color constructor.
    let shadowed_fn = check(
        r#"tokens Palette as palette { ink: Color = #fff }
        fn rgba(r: Number, g: Number, b: Number, a: Number) -> Color { $palette.ink }
        fn oklch(l: Number, c: Number, h: Angle) -> Color { $palette.ink }
        export component App() {
            col {
                frame(bg: rgba(1.0, 0.0, 0.0, 1.0))
                frame(bg: oklch(0.5, 0.1, 20deg))
            }
        }"#,
        config,
    );
    assert!(
        shadowed_fn.fretb.is_some(),
        "{:#?}",
        shadowed_fn.diagnostics
    );
    assert_eq!(lint(&shadowed_fn, "no_raw_color"), None);

    // A-P2-13: business component parameters named `radius` or `font_size` are not raw style properties.
    let business_params = check(
        r#"component Gauge(radius: Length, font_size: Length) {
            frame(w: radius, h: font_size)
        }
        component Forwarded(...root: Props<Paint, Layout, Typography>) {
            col(...root) { text("hi") }
        }
        export component App() {
            col {
                Gauge(radius: 12dp, font_size: 14dp)
                Forwarded(radius: 8dp, font_size: 16dp)
            }
        }"#,
        config,
    );
    assert!(
        business_params.fretb.is_some(),
        "{:#?}",
        business_params.diagnostics
    );
    assert_eq!(
        business_params
            .diagnostics
            .iter()
            .filter(|d| d.code == "no_raw_radius")
            .count(),
        1,
        "{:#?}",
        business_params.diagnostics
    );
    assert_eq!(
        business_params
            .diagnostics
            .iter()
            .filter(|d| d.code == "no_raw_font_size")
            .count(),
        1,
        "{:#?}",
        business_params.diagnostics
    );

    // A-P2-14: component and skin parameter defaults flowing into style properties are checked
    // (while `tokens` and `theme` declarations remain exempt).
    let defaults = check(
        r#"tokens Palette as p { ink: Color = #112233; rad: Length = 8dp; body: Length = 14dp }
        theme dark for Palette { ink = #445566; rad = 10dp; body = 16dp }
        component Badge(
            tint: Color = #ff0000,
            corner: Length = 8dp,
            text_sz: Length = 14dp,
            ignored_len: Length = 24dp,
        ) {
            let corner_alias = corner
            col(bg: tint, radius: corner_alias) {
                text("hi", font_size: text_sz)
                frame(w: ignored_len)
            }
        }
        export component App() {
            col { Badge() }
        }"#,
        config,
    );
    assert!(defaults.fretb.is_some(), "{:#?}", defaults.diagnostics);
    for rule in ["no_raw_color", "no_raw_radius", "no_raw_font_size"] {
        assert_eq!(
            defaults
                .diagnostics
                .iter()
                .filter(|d| d.code == rule)
                .count(),
            1,
            "{rule}: {:#?}",
            defaults.diagnostics
        );
    }

    // Skin parameter defaults that flow into paint/radius/typography properties are also checked.
    let skin_defaults = check(
        r#"skin Pill(
            surface_bg: Color = oklch(0.5, 0.1, -15deg),
            r: Length = 6dp,
            fs: Length = 13dp,
        ) {
            bg: surface_bg
            radius: r
            font_size: fs
        }
        export component App() {
            col(skin: Pill())
        }"#,
        config,
    );
    for rule in ["no_raw_color", "no_raw_radius", "no_raw_font_size"] {
        assert_eq!(
            skin_defaults
                .diagnostics
                .iter()
                .filter(|d| d.code == rule)
                .count(),
            1,
            "{rule}: {:#?}",
            skin_defaults.diagnostics
        );
    }
}

#[test]
fn surfaces_and_narrow_bar_handle_multi_hop_wrappers_tokens_size_shorthand_and_renamed_imports() {
    // A-P2-15 & A-P2-16: multi-hop wrapper chains and rejecting empty/hidden/decorative text labels.
    expect_warnings(
        r#"component BaseBtn(...root: Props<A11y>) { button(...root) { frame } }
        component ToolbarBtn(...root: Props<A11y>) { BaseBtn(...root) }
        component EmptyTextBtn(...root: Props<A11y>) { button(...root) { text("") } }
        component HiddenTextBtn(...root: Props<A11y>) { button(...root) { text("Close", visible: false) } }
        component DecorTextBtn(...root: Props<A11y>) { button(...root) { text("Close", a11y: .decorative) } }
        export component App() {
            col {
                ToolbarBtn()
                ToolbarBtn(a11y_label: "Save")
                EmptyTextBtn()
                HiddenTextBtn()
                DecorTextBtn()
            }
        }"#,
        "icon_only_control_missing_a11y_label",
        4,
    );

    // A-P2-17: LengthTokens ($m.bar) and size: shorthand in narrow_single_line_text.
    expect_warnings(
        r#"tokens Metrics as m { bar: Length = 32dp; tall: Length = 64dp }
        export component App(title: String) {
            col {
                row(h: $m.bar) { text(title) }
                row(size: $m.bar) { text(title) }
                row(size: 32dp, h: $m.tall) { text(title) }
            }
        }"#,
        "narrow_single_line_text",
        2,
    );

    // A-P2-18: size: .fill in full-bleed dismiss backdrop detection.
    expect_warnings(
        r#"export component DockPane() {
            event dismiss()
            stack {
                frame(size: .fill, bg: #0000) {
                    on press => emit self::dismiss()
                }
            }
        }"#,
        "overlay_in_pane_surface",
        1,
    );

    // A-P2-19: renamed import `import { Modal as Popup }` resolved via target definition/controller.
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'renamed_overlay'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text(
        "app/src/modal.fret",
        "@fret(1)\nexport component Modal() { stack {} }\n",
    );
    fs.insert_text(
        "app/src/main.fret",
        "@fret(1)\nimport { Modal as Popup } from \"./modal.fret\"\nexport component Panel() { stack { Popup() } }\n",
    );
    let output = compile_package(&fs, "app", None, &CompileOptions::default());
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|d| d.code == "overlay_in_pane_surface")
            .count(),
        1,
        "{:#?}",
        output.diagnostics
    );

    for (trigger, content, call, warnings) in [
        ("slot trigger", "", "", 1),
        (r#"button(label: "Open") as export part trigger"#, "", "", 1),
        (
            "",
            "slot trigger",
            " { fill trigger { button(label: \"Open\") } }",
            1,
        ),
        (
            "button(label: \"Open\") @wire(headless::CommandPalette::Trigger) as export part trigger",
            "",
            "",
            0,
        ),
    ] {
        expect_warnings(
            &format!(
                r#"component CommandDialog() wraps headless::CommandPalette {{
            col {{
                {trigger}
                col @wire(headless::CommandPalette::Content) as export part content {{
                    {content}
                    text_input @wire(headless::CommandPalette::Input) as export part input
                }}
            }}
        }}
        export component HeaderBar() {{ row {{ CommandDialog(){call} }} }}"#
            ),
            "overlay_in_pane_surface",
            warnings,
        );
    }
    expect_warnings(
        r#"component CommandDialog() wraps headless::CommandPalette {
            col {
                slot trigger
                col @wire(headless::CommandPalette::Content) as export part content {
                    text_input @wire(headless::CommandPalette::Input) as export part input
                }
            }
        }
        export component HeaderBar() {
            row {
                CommandDialog() {
                    fill trigger {
                        button(label: "Open") @wire(headless::CommandPalette::Trigger) as part trigger
                    }
                }
            }
        }"#,
        "overlay_in_pane_surface",
        0,
    );
}
