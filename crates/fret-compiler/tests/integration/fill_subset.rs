use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};

fn compile(payload: &str, call: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'editor'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
    );
    fs.insert_text(
        "main.fret",
        format!(
            "@fret(1)\ncomponent Field() {{ frame {{ slot editor(anchor: true, {payload}) }} }}\n\
             component Plain() {{ frame }}\n\
             component PartField() {{ frame {{ slot editor(part: content, {payload}) }} }}\n\
             export component App() {{ {call} }}\n"
        ),
    );
    compile_package(&fs, "", None, &CompileOptions::default())
}

const PAYLOAD: &str = "label: \"Name\", count: 1";

#[test]
fn zero_and_named_subset_fills_survive_payload_additions_and_reordering() {
    for payload in [
        PAYLOAD,
        "label: \"Name\", count: 1, active: true",
        "count: 1, active: true, label: \"Name\"",
    ] {
        for fill in [
            "fill editor { text(\"Static\") }",
            "fill editor(label: caption) { text(caption) }",
        ] {
            let output = compile(payload, &format!("Field() {{ {fill} }}"));
            assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
        }
    }
}

#[test]
fn registry_evolution_preserves_property_row_fill_callers() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'editor'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text(
        "src/main.fret",
        r#"@fret(1)
import { PropertyRow } from "./property_row.fret"
export component App() {
    col {
        PropertyRow(label: "Position") { fill control { text("X") } }
        PropertyRow(label: "Rotation") {
            fill control(field_label: field_label) { text(field_label) }
        }
    }
}
"#,
    );
    for payload in [
        "field_label: label, field_reason: \"\", field_disabled: false, field_readonly: false",
        "field_label: label, field_reason: \"\", field_disabled: false, field_readonly: false, field_required: true",
        "field_readonly: false, field_required: true, field_reason: \"\", field_label: label, field_disabled: false",
    ] {
        fs.insert_text(
            "src/property_row.fret",
            format!(
                "@fret(1)\nexport component PropertyRow(label: String) {{ row {{ slot control({payload}) }} }}\n"
            ),
        );
        let output = compile_package(&fs, "", None, &CompileOptions::default());
        assert!(
            output.diagnostics.is_empty(),
            "{payload}: {:#?}",
            output.diagnostics
        );
        assert!(output.fretb.is_some(), "{payload}");
    }
}

#[test]
fn invalid_fill_binders_are_rejected() {
    for (binders, code) in [
        ("(lable: _)", "E410"),
        ("(label: _, label: _)", "E410"),
        ("(_)", "E410"),
        ("()", "E410"),
        ("( /* no binders */ )", "E410"),
        ("(label: _, _)", "E101"),
        ("(label: _, relay: true)", "E101"),
        ("(relay: true)", "E101"),
    ] {
        let output = compile(
            PAYLOAD,
            &format!("Field() {{ fill editor{binders} {{ frame }} }}"),
        );
        assert!(output.fretb.is_none(), "{binders}");
        assert!(
            output
                .diagnostics
                .iter()
                .any(|item| item.severity == Severity::Error && item.code == code),
            "{binders}: {:#?}",
            output.diagnostics
        );
    }
}

#[test]
fn full_positional_and_relay_binders_are_accepted() {
    for binders in ["(_, _)", "(label: _, count: _) => slot editor"] {
        let output = compile(
            PAYLOAD,
            &format!("Field() {{ fill editor{binders} {{ frame }} }}"),
        );
        assert!(
            output.fretb.is_some(),
            "{binders}: {:#?}",
            output.diagnostics
        );
    }
}

#[test]
fn positional_fill_lint_follows_the_resolved_package_and_preserves_relay_arity() {
    let rule = "positional_slot_fill_cross_package";
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("library/fret.toml", "[package]\nname='fields'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/index.fret'\n");
    fs.insert_text(
        "library/src/index.fret",
        "@fret(1)\nexport { Field as Control } from \"./field.fret\"\n",
    );
    fs.insert_text(
        "library/src/field.fret",
        format!("@fret(1)\nexport component Field() {{ row {{ slot editor({PAYLOAD}) }} }}\n"),
    );
    for (binders, level, expected, error) in [
        ("(caption, _)", "warn", Some(Severity::Warning), false),
        ("(caption, _)", "deny", Some(Severity::Error), true),
        ("(caption, _)", "allow", None, false),
        ("(label: caption)", "deny", None, false),
        (
            "(label: caption, count: _) => slot editor",
            "deny",
            None,
            false,
        ),
        ("(missing: caption) => slot editor", "deny", None, true),
        ("(label: caption) => slot editor", "deny", None, true),
        (
            "(caption, _) => slot editor",
            "warn",
            Some(Severity::Warning),
            false,
        ),
    ] {
        fs.insert_text("client/fret.toml", format!("[package]\nname='client'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[dependencies]\nfields={{path='../library'}}\n[lints]\n{rule}='{level}'\n"));
        fs.insert_text("client/main.fret", format!("@fret(1)\nimport {{ Control }} from \"fields\"\nexport component Main() {{ Control() {{ fill editor{binders} {{ text(caption) }} }} }}\n"));
        let output = compile_package(&fs, "client", None, &Default::default());
        let listed = output.diagnostics.iter().find(|item| item.code == rule);
        assert_eq!(
            listed.map(|item| item.severity),
            expected,
            "{binders}: {:?}",
            output.diagnostics
        );
        if let Some(item) = listed {
            assert_eq!(item.path, "client/main.fret");
            assert!(item.message.contains("label: local"));
        }
        assert_eq!(
            output.fretb.is_none(),
            error,
            "{binders}: {:?}",
            output.diagnostics
        );
        if error && expected.is_none() {
            assert!(output.diagnostics.iter().any(|item| item.code == "E410"));
        }
    }
    let local = compile(
        PAYLOAD,
        "Field() { fill editor(caption, _) { text(caption) } }",
    );
    assert!(local.diagnostics.is_empty(), "{:?}", local.diagnostics);
}

#[test]
fn zero_binding_preserves_required_fills_cardinality_and_part_capabilities() {
    for (call, code, message) in [
        ("Field()", "E410", "requires a fill"),
        (
            "Field() { fill editor {} }",
            "E410",
            "exactly one flow root",
        ),
        (
            "Field() { fill editor { row; col } }",
            "E410",
            "exactly one flow root",
        ),
        ("PartField() { fill editor { Plain() } }", "E412", ""),
    ] {
        let output = compile(PAYLOAD, call);
        assert!(output.fretb.is_none(), "{call}");
        assert!(
            output
                .diagnostics
                .iter()
                .any(|item| item.severity == Severity::Error
                    && item.code == code
                    && item.message.contains(message)),
            "{call}: {:#?}",
            output.diagnostics
        );
    }
}

#[test]
fn one_positional_binder_already_depends_on_the_arity_of_an_external_slot() {
    let rule = "positional_slot_fill_cross_package";
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("library/fret.toml", "[package]\nname='fields'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/index.fret'\n");
    fs.insert_text(
        "library/src/index.fret",
        "@fret(1)\nexport component Field() { row { slot editor(label: \"Active\") } }\n",
    );
    for (body, level, expected) in [
        (
            "(caption) { text(caption) }",
            "warn",
            Some(Severity::Warning),
        ),
        ("(caption) { text(caption) }", "deny", Some(Severity::Error)),
        ("(caption) { text(caption) }", "allow", None),
        ("(label: caption) { text(caption) }", "deny", None),
        (
            "(label: caption) => slot editor(label: caption) { text(caption) }",
            "deny",
            None,
        ),
        (" { frame }", "deny", None),
    ] {
        fs.insert_text("client/fret.toml", format!("[package]\nname='client'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[dependencies]\nfields={{path='../library'}}\n[lints]\n{rule}='{level}'\n"));
        fs.insert_text("client/main.fret", format!("@fret(1)\nimport {{ Field }} from \"fields\"\nexport component Main() {{ Field() {{ fill editor{body} }} }}\n"));
        let out = compile_package(&fs, "client", None, &Default::default());
        let lint = out.diagnostics.iter().find(|d| d.code == rule);
        assert_eq!(
            lint.map(|d| d.severity),
            expected,
            "{body}: {:?}",
            out.diagnostics
        );
        assert_eq!(
            out.fretb.is_none(),
            expected == Some(Severity::Error),
            "{body}: {:?}",
            out.diagnostics
        );
    }
    let local = compile(
        "label: \"Active\"",
        "Field() { fill editor(caption) { text(caption) } }",
    );
    assert!(local.diagnostics.is_empty(), "{:?}", local.diagnostics);
}
