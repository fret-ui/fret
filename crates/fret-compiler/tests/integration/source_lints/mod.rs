use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};

fn check(source: &str, lints: &str) -> CompileOutput {
    check_package(source, lints, "app", true)
}

fn check_package(source: &str, lints: &str, role: &str, rtl_locale: bool) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/src/keys.fret",
        "@fret(1)\nexport type EntityKey = RowKey\n",
    );
    let i18n = if rtl_locale {
        "[i18n]\ncanonical = 'locales/en-US.ftl'\nlocales = ['en-US', 'az-Arab']\n"
    } else {
        ""
    };
    fs.insert_text(
        "ui/fret.toml",
        format!(
            r#"
[package]
name = 'ui'
version = '1.0.0'
role = '{role}'
entry = 'src/main.fret'
{i18n}
[lints]
{lints}
"#
        ),
    );
    if rtl_locale {
        fs.insert_text("ui/locales/en-US.ftl", "");
        fs.insert_text("ui/locales/az-Arab.ftl", "");
    }
    let source = format!("@fret(1)\n{source}");
    let parsed = fret_syntax::parse(&source);
    assert!(parsed.is_ok(), "{source}\n{:#?}", parsed.diagnostics());
    fs.insert_text("ui/src/main.fret", &source);
    compile_package(&fs, "ui", None, &CompileOptions::default())
}

fn lint(output: &CompileOutput, rule: &str) -> Option<Severity> {
    output
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == rule)
        .map(|diagnostic| {
            assert_eq!(diagnostic.path, "ui/src/main.fret");
            assert!(diagnostic.span.is_some());
            diagnostic.severity
        })
}

fn expect_warnings(source: &str, rule: &str, expected: usize) {
    let output = check(source, "");
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let warnings = output
        .diagnostics
        .iter()
        .filter(|diag| diag.code == rule)
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), expected, "{warnings:#?}");
    assert!(
        warnings
            .iter()
            .all(|diag| diag.severity == Severity::Warning && diag.span.is_some())
    );
}

fn assert_lint_count(source: &str, rule: &str, count: usize) {
    assert_output_lint_count(source, &check(source, ""), rule, count);
}

fn assert_output_lint_count(source: &str, output: &CompileOutput, rule: &str, count: usize) {
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    assert_diagnostic_count(source, output, rule, count);
}

fn assert_diagnostic_count(source: &str, output: &CompileOutput, rule: &str, count: usize) {
    assert_eq!(lint(output, rule), (count > 0).then_some(Severity::Warning));
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|item| item.code == rule)
            .count(),
        count,
        "{source}\n{:#?}",
        output.diagnostics,
    );
}

mod craft;
mod inout_shadow_state;

fn assert_lint_levels(rule: &str, source: &str, default: Option<Severity>) {
    for (level, expected) in [
        ("", default),
        ("allow", None),
        ("warn", Some(Severity::Warning)),
        ("deny", Some(Severity::Error)),
    ] {
        let config = if level.is_empty() {
            String::new()
        } else {
            format!("{rule} = '{level}'")
        };
        let output = check(source, &config);
        assert_eq!(
            lint(&output, rule),
            expected,
            "{rule} {level}: {:#?}",
            output.diagnostics
        );
        assert_eq!(
            output.fretb.is_some(),
            expected != Some(Severity::Error),
            "{rule} {level}: {:#?}",
            output.diagnostics
        );
    }
}

mod control_rules;
mod layout_rules;
mod precision;
mod structure;
mod token_and_surface_rules;
