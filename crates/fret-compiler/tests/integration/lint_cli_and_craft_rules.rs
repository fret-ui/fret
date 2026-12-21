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
    let mut fs = MemoryPackageFs::new();
    let entry = if role == "app" {
        "entry = 'src/demo.fret'"
    } else {
        "[exports]\n'.' = 'src/demo.fret'"
    };
    let i18n = if localized {
        fs.insert_text("locales/en.ftl", "");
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
        export component Card() {
            col() @theme(apply: slow) {
                row() @transition(prop: .bg, duration: $Motion.fast)
                row() @animation(frames: reveal, track: "token", duration: $Motion.fast)
                row() @animation(frames: reveal, track: "instant", duration: 0ms)
                row() @animation(frames: reveal, track: "raw", duration: 0.2s)
            }
        }
    "#,
        3,
    );
}

#[test]
fn raw_shells_exclude_controller_primitives() {
    check(
        "no_raw_interactive_shell",
        r#"
        component Button() wraps headless::Button { row() }
        export component Card() {
            event activate()
            col {
                row { on click => emit self::activate() }
                button()
                button() as export part close: Skin<Paint>
                row as part option { on click => emit self::activate() }
                Button()
                frame()
            }
        }
    "#,
        2,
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
fn component_business_color_param_is_not_flagged_by_no_raw_color() {
    let output = compile(
        r##"
        component ColorSwatch(color: Color) {
            frame(bg: color)
        }
        export component Palette() {
            ColorSwatch(color: #6dc9e0)
        }
        "##,
        "no_raw_color = 'deny'",
        "app",
        false,
    );
    assert!(
        output.diagnostics.iter().all(|d| d.code != "no_raw_color"),
        "{:#?}",
        output.diagnostics
    );
}

#[test]
fn public_copy_excludes_technical_values_and_private_components() {
    check(
        "no_hardcoded_builtin_copy",
        r#"
        component Private() { text("Local only") }
        export(package) component PackagePrivate() { text("Package only") }
        export component Card(title: String = "Save changes", key_name: String = "app.save") {
            col(a11y_label: "Settings") {
                text("Cancel")
                text(title)
                text("123")
                text("×")
                text("")
                text("assets/file.png")
                Private()
                PackagePrivate()
            }
        }
    "#,
        3,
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
        export component Card() {
            col {
                button(h: 32dp, a11y_label: "Close") { frame() }
                button(w: 48dp) { text("Save") }
                IconButton(w: 32dp)
                IconButton(w: 32dp, h: 32dp)
                IconButton()
                Button(size: .Icon, h: 24dp)
                Button(size: .Regular, h: 24dp)
            }
        }
    "#,
        3,
    );
}

#[test]
fn workspace_diagnostics_obey_scoped_flags_without_leaking_to_other_checks() {
    use fret_compiler::manifest::with_check_lints;
    let fs = MemoryPackageFs::new();
    let text = "[workspace]\nmembers = []\n[workspace.lints]\nno_raw_duraton = 'warn'\n";
    let severity = || parse_manifest(&fs, "", text, None).2[0].severity;
    with_check_lints(&[("warnings".into(), LintLevel::Deny)], || {
        assert_eq!(severity(), Severity::Error);
        with_check_lints(&[], || assert_eq!(severity(), Severity::Warning));
        assert_eq!(severity(), Severity::Error);
    });
    assert_eq!(severity(), Severity::Warning);
}
