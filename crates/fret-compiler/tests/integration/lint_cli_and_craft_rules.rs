use fret_compiler::{
    CompileOptions, LintLevel, MemoryPackageFs, ResolvedLintConfig, Severity, compile_package,
    parse_manifest,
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
        ("no_raw_duration".into(), LintLevel::Allow),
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

fn check(rule: &str, source: &str, expected: usize) {
    for level in ["allow", "warn", "deny"] {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("fret.toml", format!("[package]\nname = 'demo'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/demo.fret'\n[lints]\n{rule} = '{level}'\n"));
        fs.insert_text("src/demo.fret", format!("@fret(1)\n{source}"));
        let output = compile_package(&fs, "", None, &CompileOptions::default());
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
            if level == "allow" { 0 } else { expected },
            "{source}\n{diagnostics:#?}"
        );
        for hit in hits {
            assert!(hit.span.is_some());
            assert_eq!(
                hit.severity,
                if level == "warn" {
                    Severity::Warning
                } else {
                    Severity::Error
                }
            );
        }
    }
}

#[test]
fn transition_literals_exclude_zero_and_tokens() {
    check(
        "no_raw_duration",
        r#"
        tokens Motion { fast: Duration = 80ms }
        export skin Hover {
            @transition(prop: .bg, duration: 120ms)
            when .pressed { @transition(prop: .bg, duration: 0ms) }
        }
        export component Card() { row() @transition(prop: .bg, duration: $Motion.fast) }
    "#,
        1,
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
                Button()
                frame()
            }
        }
    "#,
        2,
    );
}

#[test]
fn public_copy_excludes_technical_values_and_private_components() {
    check(
        "no_hardcoded_builtin_copy",
        r#"
        component Private() { text("Local only") }
        export component Card(title: String = "Save changes", key_name: String = "app.save") {
            col(a11y_label: "Settings") {
                text("Cancel")
                text(title)
                text("123")
                text("×")
                text("")
                text("assets/file.png")
                Private()
            }
        }
    "#,
        3,
    );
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
