use fret_compiler::{
    CompileOptions, CompileOutput, LintLevel, MemoryPackageFs, ResolvedLintConfig, Severity,
    compile_package, parse_manifest,
};

#[test]
fn overrides_respect_order_priority_and_forbid() {
    use LintLevel::*;
    let mut config = ResolvedLintConfig::default();
    let flags = [
        ("craft".into(), Deny),
        ("no-raw-duration".into(), Allow),
        ("craft".into(), Warn),
        ("no_raw_duration".into(), Forbid),
        ("craft".into(), Allow),
        ("no-raw-duration".into(), Deny),
    ];
    let diagnostics = config.apply_overrides(&flags, "cli");
    assert_eq!(diagnostics.len(), 2);
    assert!(
        diagnostics
            .iter()
            .all(|d| d.severity == Severity::Error && d.message.contains("forbidden"))
    );
    assert_eq!(config.effective_level("no-raw-duration"), Some(Forbid));
    let mut config = ResolvedLintConfig::default();
    assert!(config.apply_overrides(&flags[..3], "cli").is_empty());
    assert_eq!(config.effective_level("no_raw_duration"), Some(Warn));
}

#[test]
fn meta_lints_apply_to_flags_and_manifest_tables() {
    let mut config = ResolvedLintConfig::default();
    let flags = [
        ("useless-lint-override".into(), LintLevel::Warn),
        ("no_raw_duration".into(), LintLevel::Warn),
        ("no-raw-duraton".into(), LintLevel::Deny),
    ];
    let diagnostics = config.apply_overrides(&flags, "cli");
    assert_eq!(diagnostics[0].code, "useless_lint_override");
    assert_eq!(diagnostics[1].code, "unknown_lint");
    assert!(diagnostics[1].message.contains("no_raw_duration"));
    for header in [
        "[workspace]\nmembers = []\n[workspace.lints]",
        "[package]\nname = 'demo'\nversion = '1.0.0'\nrole = 'library'\n[lints]",
    ] {
        let text = format!("{header}\nno-raw-duraton = 'warn'\nunknown_lint = 'deny'\n");
        let (_, _, diagnostics) = parse_manifest(&MemoryPackageFs::new(), "", &text, None);
        assert!(diagnostics.iter().any(|d| d.code == "unknown_lint"
            && d.severity == Severity::Error
            && d.message.contains("no_raw_duration")));
    }
}

fn compile(source: &str, lints: &str, role: &str, localized: bool) -> CompileOutput {
    compile_with_catalog(source, lints, role, localized.then_some(""))
}

fn compile_with_catalog(
    source: &str,
    lints: &str,
    role: &str,
    canonical: Option<&str>,
) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    let entry = if role == "app" {
        "entry = 'src/demo.fret'"
    } else {
        "[exports]\n'.' = 'src/demo.fret'"
    };
    let i18n = if let Some(canonical) = canonical {
        fs.insert_text("locales/en.ftl", canonical);
        "[i18n]\ncanonical = 'locales/en.ftl'"
    } else {
        ""
    };
    fs.insert_text(
        "fret.toml",
        format!("[package]\nname = 'demo'\nversion = '1.0.0'\nrole = '{role}'\n{entry}\n{i18n}\n[lints]\n{lints}\n"),
    );
    fs.insert_text("src/demo.fret", format!("@fret(1)\n{source}"));
    compile_package(&fs, "", None, &CompileOptions::default())
}

fn check(rule: &str, source: &str, expected: usize) {
    for (level, severity) in [
        ("", Some(Severity::Warning)),
        ("allow", None),
        ("warn", Some(Severity::Warning)),
        ("deny", Some(Severity::Error)),
    ] {
        let lints = if level.is_empty() {
            String::new()
        } else {
            format!("{rule} = '{level}'")
        };
        let output = compile(source, &lints, "library", true);
        let diagnostics = &output.diagnostics;
        assert!(
            diagnostics
                .iter()
                .all(|d| d.severity != Severity::Error || d.code == rule),
            "{source}\n{diagnostics:#?}"
        );
        let hits: Vec<_> = diagnostics.iter().filter(|d| d.code == rule).collect();
        assert_eq!(
            hits.len(),
            if severity.is_some() { expected } else { 0 },
            "{source}\n{diagnostics:#?}"
        );
        for hit in hits {
            assert!(hit.span.is_some());
            assert_eq!(Some(hit.severity), severity);
        }
    }
}

#[test]
fn transition_and_animation_literals_exclude_zero_and_tokens() {
    check(
        "no_raw_duration",
        r#"
        tokens Motion { fast: Duration = 80ms }
        theme slow for Motion { fast = 180ms }
        keyframes reveal { from { opacity: 0.0 } to { opacity: 1.0 } }
        export skin Hover {
            @transition(prop: .bg, duration: 120ms)
            @animation(frames: reveal, track: "hover", duration: 100ms)
            when .pressed { @transition(prop: .bg, duration: 0ms) }
        }
        export component Card(custom_dur: Duration = $Motion.fast) {
            col() @theme(apply: slow) {
                row() @transition(prop: .bg, duration: $Motion.fast)
                row() @transition(prop: .bg, duration: $Motion.fast * 2)
                row() @transition(prop: .bg, duration: custom_dur)
                row() @transition(prop: .bg, duration: 40ms + 40ms)
                row() @transition(prop: .bg, duration: 40ms - 40ms)
                row() @animation(frames: reveal, track: "token", duration: $Motion.fast)
                row() @animation(frames: reveal, track: "instant", duration: 0ms)
                row() @animation(frames: reveal, track: "raw", duration: 0.2s)
                row() @animation(frames: reveal, track: "arith", duration: 2 * 30ms)
            }
        }
    "#,
        5,
    );

    // Mod static durations follow E613 and remain exempt from no_raw_duration.
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'host_app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text(
        "app/src/main.fret",
        "@fret(1)\nexport component Main() { row() as export part surface: Skin<Paint, Motion> }\n",
    );
    fs.insert_text(
        "mod/fret.toml",
        "[package]\nname = 'mod_motion'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/mod.fret'\n[mod]\ntarget = 'host_app'\ntarget_version = '>=1.0.0, <2.0.0'\n[dependencies]\nhost_app = { path = '../app' }\n[lints]\nno_raw_duration = 'deny'\n",
    );
    fs.insert_text(
        "mod/src/mod.fret",
        "@fret(1)\nmod override Main {\n    part surface {\n        @transition(prop: .bg, duration: 80ms)\n    }\n}\n",
    );
    let mod_out = compile_package(&fs, "mod", None, &CompileOptions::default());
    assert!(
        mod_out
            .diagnostics
            .iter()
            .all(|d| d.code != "no_raw_duration"),
        "{:#?}",
        mod_out.diagnostics
    );
}

#[test]
fn raw_shells_exclude_controller_primitives() {
    check(
        "no_raw_interactive_shell",
        r#"
        component Button() wraps headless::Button { row() }
        component TriggerBtn() wraps headless::Button {
            event activate()
            row { on click => emit self::activate() }
        }
        component ArbitraryTrigger() {
            event activate()
            row { on click => emit self::activate() }
        }
        component SliderWithBypass() wraps headless::Slider {
            event activate()
            row {
                frame() @wire(headless::Slider::Track)
                frame() @wire(headless::Slider::Thumb) as part thumb { on click => emit self::activate() }
                button()
                row { on click => emit self::activate() }
            }
        }
        export component Card() {
            event activate()
            col {
                row { on click => emit self::activate() }
                button()
                button() as export part close: Skin<Paint>
                row as part option { on click => emit self::activate() }
                Button()
                TriggerBtn()
                ArbitraryTrigger()
                SliderWithBypass()
                frame()
            }
        }
    "#,
        5,
    );
}

#[test]
fn app_allows_raw_button_without_button_component_but_flags_when_button_is_in_scope() {
    let without_button = compile(
        r#"
        export component App() {
            event activate()
            col {
                button()
                row as part option { on click => emit self::activate() }
            }
        }
        "#,
        "",
        "app",
        false,
    );
    assert!(
        without_button
            .diagnostics
            .iter()
            .all(|d| d.code != "no_raw_interactive_shell"),
        "{:#?}",
        without_button.diagnostics
    );

    let with_button = compile(
        r#"
        component Button() wraps headless::Button { row() }
        export component App() {
            event activate()
            col {
                button()
                button() as export part close: Skin<Paint>
                row { on click => emit self::activate() }
                row as part option { on click => emit self::activate() }
                Button()
            }
        }
        "#,
        "",
        "app",
        false,
    );
    let hits: Vec<_> = with_button
        .diagnostics
        .iter()
        .filter(|d| d.code == "no_raw_interactive_shell")
        .collect();
    assert_eq!(hits.len(), 2, "{:#?}", with_button.diagnostics);
}

#[test]
fn component_color_params_check_paint_flow_and_allow_data_or_picker_values() {
    let paint_flow = compile(
        r##"
        component PaintCard(shade: Color) {
            row(bg: shade)
        }
        component PaintWrapper(tint: Color) {
            PaintCard(shade: tint)
        }
        export component Palette() {
            col {
                PaintCard(shade: #abc)
                PaintWrapper(tint: #123456)
            }
        }
        "##,
        "no_raw_color = 'deny'",
        "app",
        false,
    );
    let hits: Vec<_> = paint_flow
        .diagnostics
        .iter()
        .filter(|d| d.code == "no_raw_color")
        .collect();
    assert_eq!(hits.len(), 2, "{:#?}", paint_flow.diagnostics);

    let data_and_picker = compile(
        r##"
        struct SwatchData { color: Color }
        component DataEmitter(color: Color, swatch: SwatchData) {
            event pick(c: Color)
            button { on click => emit self::pick(color) }
        }
        component ColorPickerBox(color: Color) {
            event commit(color: Color)
            frame(bg: color, a11y: .decorative)
        }
        component SwatchInspector(model: SwatchData) {
            frame(bg: model.color, a11y: .decorative)
        }
        export component Palette() {
            col {
                DataEmitter(color: #6dc9e0, swatch: { color: #336699 })
                ColorPickerBox(color: #6dc9e0)
                SwatchInspector(model: { color: #336699 })
            }
        }
        "##,
        "no_raw_color = 'deny'",
        "app",
        false,
    );
    assert!(
        data_and_picker
            .diagnostics
            .iter()
            .all(|d| d.code != "no_raw_color"),
        "{:#?}",
        data_and_picker.diagnostics
    );
}

#[test]
fn public_copy_excludes_technical_values_and_private_components() {
    check(
        "no_hardcoded_builtin_copy",
        r#"
        component Private() { text("Local only") }
        export(package) component PackagePrivate() { text("Package only") }
        component ActionButton(
            label: String = "",
            placeholder: String = "",
            tooltip: String = "",
            aria_description: String = "",
        ) {
            row { text(label) }
        }
        export component Card(title: String = "Save changes", key_name: String = "app.save") {
            col(a11y_label: "Settings", a11y_description: "Configure preferences") {
                text("Cancel")
                text(title)
                text("123")
                text("×")
                text("")
                text("assets/file.png")
                ActionButton(
                    label: "Save changes",
                    placeholder: "Search...",
                    tooltip: "Open menu",
                    aria_description: "Open actions",
                )
                ActionButton(label: "HSV", placeholder: "OKLab", tooltip: "sRGB")
                ActionButton(label: "EV", placeholder: "mm", tooltip: "app.save")
                Private()
                PackagePrivate()
            }
        }
    "#,
        8,
    );
}

#[test]
fn hardcoded_copy_is_out_of_scope_without_both_library_role_and_i18n() {
    for (role, localized) in [("library", false), ("app", true)] {
        let output = compile(
            r#"export component Card(label: String = "Save changes") { text("Cancel", a11y_label: label) }"#,
            "no_hardcoded_builtin_copy = 'deny'",
            role,
            localized,
        );
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    }
}

#[test]
fn conditional_builtin_copy_traces_text_and_accessibility_value_paths() {
    check(
        "conditional_builtin_copy",
        r#"
        fn display(flag: Bool, input: String) -> String {
            let result = flag ? input : "From helper"
            result
        }
        fn forward(value: String) -> String { value }
        export component Card(flag: Bool, mode: String, label: String) {
            let caption = flag ? "Fallback" : label
            col(a11y_label: match mode { "Technical selector" => "Waiting for input", _ => label }) {
                text(caption)
                text(display(flag, label))
                text(forward(value: "Caller fallback"))
            }
        }
        "#,
        4,
    );
}

#[test]
fn conditional_builtin_copy_preserves_symbols_format_tokens_and_translated_values() {
    let output = compile_with_catalog(
        r#"
        fn symbol(mode: String, value: String) -> String {
            match mode { "Shown only as a selector" => "▲", _ => value }
        }
        export component Card(flag: Bool, mode: String, value: Number) {
            col(a11y_label: flag ? t("test-label") : "") {
                text(flag ? f"{value:.1}" : symbol(mode, ""))
                text(flag ? "{value}" : "%02d")
                text(false ? "Unreachable text" : "/")
                text(mode == "Only compared" ? ":" : "")
                text(flag ? "Hex · SDR" : "Hex")
            }
        }
        "#,
        "conditional_builtin_copy = 'deny'",
        "library",
        Some("test-label = Localized label\n"),
    );
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
}

#[test]
fn conditional_builtin_copy_requires_library_localization() {
    for (role, localized) in [("library", false), ("app", true)] {
        let output = compile(
            r#"export component Card(show: Bool) { text(show ? "Try again" : "") }"#,
            "conditional_builtin_copy = 'deny'",
            role,
            localized,
        );
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    }
}

#[test]
fn contrast_params_are_checked_on_components_and_skins() {
    check(
        "redundant_high_contrast_param",
        r#"
        export skin Surface(high_contrast: Bool = false) { bg: #fff }
        export component Card(high_contrast: Bool, contrast: Bool) { row() }
        export component Other(high_contrast: String) { row() }
    "#,
        2,
    );
}

#[test]
fn check_icon_button_dimensions_on_primitives_and_components() {
    check(
        "non_square_icon_button",
        r#"
        component IconButton(...root: Props<Layout>) { button(...root) }
        enum SizeKind { Icon, Regular }
        component Button(size: SizeKind, ...root: Props<Layout>) { button(...root) }
        skin AuditWidthOnly { w: 32dp }
        skin AuditHeightOnly { h: 32dp }
        skin AuditBoth { w: 32dp; h: 32dp }
        skin AuditSquare { size: 32dp }
        export component Card() {
            col {
                button(h: 32dp, a11y_label: "Close") { frame() }
                button(w: 48dp) { text("Save") }
                IconButton(w: 32dp)
                IconButton(w: 32dp, h: 32dp)
                IconButton()
                Button(size: .Icon, h: 24dp)
                Button(size: .Regular, h: 24dp)
                Button(size: .Icon, skin: AuditWidthOnly)
                IconButton(skin: AuditHeightOnly)
                Button(size: .Icon, skin: AuditBoth)
                IconButton(skin: AuditSquare)
                Button(size: .Icon, skin: AuditWidthOnly, h: 32dp)
                Button(size: .Regular, skin: AuditWidthOnly)
            }
        }
    "#,
        5,
    );
}

#[test]
fn workspace_diagnostics_obey_scoped_flags_without_leaking_to_other_checks() {
    use fret_compiler::parse_manifest_with_options;
    let fs = MemoryPackageFs::new();
    let text = "[workspace]\nmembers = []\n[workspace.lints]\nno_raw_duraton = 'warn'\n";
    let severity = |opts: &CompileOptions| {
        parse_manifest_with_options(&fs, "", text, None, opts).2[0].severity
    };
    let deny =
        CompileOptions::default().with_lint_overrides(vec![("warnings".into(), LintLevel::Deny)]);
    assert_eq!(severity(&deny), Severity::Error);
    assert_eq!(severity(&CompileOptions::default()), Severity::Warning);
    assert_eq!(severity(&deny), Severity::Error);
}
