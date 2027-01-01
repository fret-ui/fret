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

#[test]
fn secret_editor_value_flows_to_public_sinks() {
    for (sink, count) in [
        ("text(password)", 1),
        ("text(copy)", 1),
        ("text(flag ? copy : public)", 1),
        (r#"text(f"{password}")"#, 1),
        ("row(a11y_label: password)", 1),
        ("text_input(value <=> password)", 1),
        ("text_input(value <=> password, secret: true)", 0),
        ("text(public)", 0),
    ] {
        assert_lint_count(
            &format!(
                r#"export component Login(inout password: String, flag: Bool, public: String) {{
            let copy = password
            col {{ text_input(value <=> password, secret: true); {sink} }}
        }}"#
            ),
            "secret_value_exposed",
            count,
        );
    }
}

#[test]
fn lookup_limit_distinguishes_mutable_and_bounded_lists() {
    for (expr, count) in [("items", 1), ("fixed", 0), ("[1,2]", 0)] {
        expect_warnings(
            &format!(
                r#"const fixed: List<Int> = [1,2]
        export component Demo(items: List<Int>) {{ text(contains({expr}, 1) ? "yes" : "no") }}"#
            ),
            "unbounded_list_lookup",
            count,
        );
    }
}

#[test]
fn secret_state_flows_through_computed_values_and_action_arguments() {
    expect_warnings(
        r#"action send(value: String) = "send"
    export component Login() {
        state password: String = ""
        computed copy: String = password
        col {
            text_input(value <=> password, secret: true)
            text(copy)
            row { on click => emit send(value: password) }
        }
    }"#,
        "secret_value_exposed",
        2,
    );
}

#[test]
fn dynamic_key_search_and_the_exact_lookup_cliff() {
    expect_warnings(
        r#"struct Item { id: Int; label: String }
    export component Demo(items: List<Item>) { text(find_key(items,.id,1)?.label ?? "missing") }"#,
        "unbounded_list_lookup",
        1,
    );
    for n in [256, 257] {
        let items = vec!["1"; n].join(",");
        let source = format!(
            r#"const keys: List<Int> = [{items}]
        export component Demo() {{ text(contains(keys,1) ? "yes" : "no") }}"#
        );
        let output = check(&source, "");
        // The independent DAG instruction ceiling can reject large literals
        // after the HIR lint pass. Check the lookup diagnostic separately.
        assert_diagnostic_count(
            &source,
            &output,
            "unbounded_list_lookup",
            usize::from(n > 256),
        );
        assert!(output.fretb.is_some() || output.diagnostics.iter().any(|d| d.code == "E611"));
    }
}

#[test]
fn secret_aliases_wrappers_and_predicates() {
    for (sink, count) in [
        ("text(content: password)", 1),
        ("row(aria_label: password)", 1),
        ("row(a11y_description: password)", 1),
        ("row(aria_valuetext: password)", 1),
        (
            "row { on click => emit checked(ok: password == confirm) }",
            0,
        ),
        (r#"text(password == confirm ? "ok" : "no")"#, 0),
        ("PasswordEditor(value <=> password)", 0),
    ] {
        expect_warnings(
            &format!(
                r#"action checked(ok: Bool) = "checked"
component PasswordEditor(inout value: String) {{ text_input(value <=> value, secret: true) }}
component PasswordInput(inout credential: String) {{ PasswordEditor(value <=> credential) }}
export component Login(inout password: String, confirm: String) {{
    col {{ PasswordInput(credential <=> password); {sink} }}
}}"#
            ),
            "secret_value_exposed",
            count,
        );
    }
}

#[test]
fn secret_record_aliases_keep_the_field_and_lexical_binding() {
    expect_warnings(
        r#"struct Credentials { password: String; title: String }
export component Login(inout creds: Credentials) {
    col {
        text_input(value: creds.password, secret: true)
        row { let copy = creds; text(copy.password); text(copy.title) }
        row { let copy = "safe"; text(copy) }
    }
}"#,
        "secret_value_exposed",
        1,
    );
}

#[test]
fn lookup_bounds_expand_spreads_and_distinguish_sibling_bindings() {
    for (suffix, count) in [("", 0), (",1", 1)] {
        let source = format!(
            r#"export component Main(dynamic: List<Int>) {{
            let base = [{}]
            let twice = [...base, ...base]
            col {{
                row {{ let items = [...twice, ...twice{suffix}]; text(contains(items,1) ? "yes" : "no") }}
                row {{ let items = [...dynamic]; text(contains(items,1) ? "yes" : "no") }}
            }}
        }}"#,
            vec!["1"; 64].join(",")
        );
        // Reject at the lint gate before large expanded expressions reach ROM encoding.
        let output = check(&source, "unbounded_list_lookup = 'deny'");
        let errors: Vec<_> = output
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert_eq!(errors.len(), count + 1, "{errors:?}");
        assert!(
            errors.iter().all(|d| d.code == "unbounded_list_lookup"),
            "{errors:?}"
        );
    }
}

#[test]
fn secret_public_ports_and_placeholders_are_transitive() {
    for (sink, count) in [
        ("text_input(placeholder: password)", 1),
        ("PublicLabel(value: password)", 1),
        ("Wrapper(title: password)", 1),
        ("Masked(value: password)", 0),
    ] {
        expect_warnings(
            &format!(
                r#"
component PublicLabel(value: String) {{ text(value) }}
component Wrapper(title: String) {{ PublicLabel(value: title) }}
component Masked(value: String) {{ text(value == "" ? "empty" : "masked") }}
export component Login(inout password: String) {{
    col {{ text_input(value <=> password, secret: true); {sink} }}
}}"#
            ),
            "secret_value_exposed",
            count,
        );
    }
}

#[test]
fn secret_record_spreads_only_trace_the_last_writer_of_the_read_field() {
    for (expr, field, count) in [
        ("{ ...creds, password: \"masked\" }", "password", 0),
        ("{ ...creds, password: \"masked\" }", "title", 0),
        ("{ ...creds, ...safe }", "password", 0),
        ("{ ...safe, ...creds }", "title", 0),
        ("{ ...safe, ...creds }", "password", 1),
        ("{ ...creds, title: \"public\" }", "password", 1),
    ] {
        expect_warnings(
            &format!(
                r#"struct Credentials {{ password: String; title: String }}
export component Login(creds: Credentials, safe: Credentials) {{
    let copy: Credentials = {expr}
    col {{ text_input(value: creds.password, secret: true); text(copy.{field}) }}
}}"#
            ),
            "secret_value_exposed",
            count,
        );
    }
}
