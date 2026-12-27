use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(args: &[&str]) -> Output {
    run_at(
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/l10n")),
        args,
    )
}

fn run_at(directory: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(directory)
        .arg("l10n")
        .args(args)
        .output()
        .unwrap()
}

fn successful(directory: &Path, args: &[&str]) -> String {
    let output = run_at(directory, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn checks_imported_and_nested_calls_against_values_and_attributes() {
    for source in ["valid/src/main.fret", "valid/src"] {
        let output = run(&[source, "valid/en"]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn extracts_calls_from_both_branches_of_a_component_port_read() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("main.fret");
    let catalog = dir.path().join("en.ftl");
    std::fs::write(
        &source,
        "@fret(1)\nexport component Entry(inout active: Bool = state(false)) {\n    text(active ? t(\"active\") : t(\"idle\"))\n}\n",
    )
    .unwrap();
    std::fs::write(&catalog, "active = Active\nidle = Idle\n").unwrap();
    let output = run(&[source.to_str().unwrap(), catalog.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn reports_missing_unused_and_mismatched_parameters_with_source_locations() {
    let output = run(&["invalid/src/ui.fret", "invalid/en.ftl"]);
    assert!(!output.status.success());
    let diagnostics = String::from_utf8(output.stderr).unwrap();
    for expected in [
        "ui.fret:5:14",
        "missing key `missing`",
        "missing key `menu.wrong`",
        "missing key `menu.unknown`",
        "parameter mismatch for `greeting`",
        "missing $name",
        "unexpected $user",
        "parameter mismatch for `plain`",
        "unexpected $extra",
        "invalid/en.ftl:5",
        "unused key `unused`",
        "unused key `menu.label`",
        "invalid/en.ftl:6: missing Fluent reference `missing-message`",
    ] {
        assert!(diagnostics.contains(expected), "{expected}: {diagnostics}");
    }
}

#[test]
fn reports_reachable_fluent_reference_cycles() {
    let output = run(&["cycles/src/ui.fret", "cycles/en.ftl"]);
    let diagnostics = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success(), "{diagnostics}");
    assert!(
        diagnostics.contains("cycles/en.ftl:2: cyclic Fluent reference: a -> b -> a"),
        "{diagnostics}"
    );
    assert!(
        diagnostics
            .contains("cycles/en.ftl:5: cyclic Fluent reference: -first -> -second -> -first"),
        "{diagnostics}"
    );
}

#[test]
fn allows_a_fluent_reference_cycle_that_depends_on_a_select_branch() {
    let output = run(&["cycles/src/conditional.fret", "cycles/conditional.ftl"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn each_catalog_must_cover_the_source_and_malformed_fluent_fails() {
    let output = run(&["valid/src/main.fret", "valid/en", "invalid/en.ftl"]);
    assert!(!output.status.success());
    let diagnostics = String::from_utf8(output.stderr).unwrap();
    assert!(diagnostics.contains("missing key `title` in invalid/en.ftl"));
    assert!(!diagnostics.contains("missing key `title` in valid/en"));

    let malformed = run(&["invalid/src/ui.fret", "invalid/malformed.ftl"]);
    assert!(!malformed.status.success());
    let diagnostics = String::from_utf8(malformed.stderr).unwrap();
    assert!(diagnostics.contains("invalid/malformed.ftl:1"));
    assert!(diagnostics.contains("invalid Fluent"));
}

#[test]
fn directory_extraction_keeps_the_input_package_when_omitting_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join("packages/lib");
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir_all(library.join("src")).unwrap();
    fs::write(
        root.join("fret.toml"),
        "[package]\nname = '@sample/app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[dependencies]\n'@sample/lib' = { path = 'packages/lib' }\n[i18n]\ncanonical = 'en.ftl'\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.fret"),
        r#"@fret(1)
import { Library } from "@sample/lib"
export component App() {
    col {
        text(t("app-title"))
        Library()
    }
}
"#,
    )
    .unwrap();
    fs::write(root.join("en.ftl"), "app-title = Application\n").unwrap();
    fs::write(
        library.join("fret.toml"),
        "[package]\nname = '@sample/lib'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/lib.fret'\n[i18n]\ncanonical = 'en.ftl'\n",
    )
    .unwrap();
    fs::write(
        library.join("src/lib.fret"),
        "@fret(1)\nexport component Library() { text(t(\"lib-title\")) }\n",
    )
    .unwrap();
    fs::write(library.join("en.ftl"), "lib-title = Library\n").unwrap();

    let with_package = |args: &[&str]| {
        successful(
            root,
            &[args, &["--package", "@sample/lib=packages/lib"]].concat(),
        )
    };
    let all = with_package(&["extract", "."]);
    let all: Vec<serde_json::Value> = serde_json::from_str(&all).unwrap();
    assert_eq!(all.len(), 2);

    let json = with_package(&["extract", ".", "--no-deps", "--format", "json"]);
    let messages: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["domain"], "@sample/app");
    assert_eq!(messages[0]["key"], "app-title");

    let ftl = with_package(&["extract", ".", "--no-deps", "--format", "ftl"]);
    assert!(ftl.contains("app-title = Application"), "{ftl}");
    assert!(!ftl.contains("lib-title"), "{ftl}");
    fs::write(root.join("extracted.ftl"), ftl).unwrap();
    with_package(&[".", "extracted.ftl"]);
}

#[test]
fn extraction_preserves_indented_hash_lines_in_canonical_patterns() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("fret.toml"),
        "[package]\nname = 'sample'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[i18n]\ncanonical = 'en.ftl'\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.fret"),
        "@fret(1)\nexport component App() { text(t(\"notice\")) }\n",
    )
    .unwrap();
    let pattern = "notice =\n    #1 choice\n    Continue\n";
    fs::write(root.join("en.ftl"), format!("# Note\n{pattern}# End\n")).unwrap();

    let json = successful(root, &["extract", "src/main.fret", "--format", "json"]);
    let messages: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["default"], "#1 choice\n    Continue");

    let ftl = successful(root, &["extract", "src/main.fret", "--format", "ftl"]);
    assert!(ftl.contains(pattern), "{ftl}");
    fs::write(root.join("extracted.ftl"), ftl).unwrap();
    successful(root, &["src/main.fret", "extracted.ftl"]);
}

#[test]
fn extraction_and_validation_resolve_constant_keys_and_lexical_record_shapes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/keys.fret"),
        r#"@fret(1)
export const label_key: String = "aliased"
export struct GreetingArgs {
    name: String
    title: String = "Dr."
}
export type NameArgs = GreetingArgs
export struct CountArgs {
    count: Int
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("src/main.fret"),
        r#"@fret(1)
import { label_key as imported_key, NameArgs } from "./keys.fret"
import "./keys.fret" as keys
const message_key: String = (imported_key)
export component App() {
    let a: NameArgs = { name: "Ada" }
    let greeting = a
    col {
        text(t(message_key))
        text(t(("grouped")))
        text(t("hello", args: (greeting)))
        col {
            let a: keys::CountArgs = { count: 7 }
            text(t("items", args: a))
        }
        text(t("hello", args: a))
    }
}
"#,
    )
    .unwrap();

    let json = successful(root, &["extract", "src/main.fret", "--format", "json"]);
    let messages: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
    let signatures: Vec<_> = messages
        .iter()
        .map(|message| (message["key"].as_str().unwrap(), message["args"].clone()))
        .collect();
    assert_eq!(
        signatures,
        [
            ("aliased", serde_json::json!([])),
            ("grouped", serde_json::json!([])),
            ("hello", serde_json::json!(["name", "title"])),
            ("items", serde_json::json!(["count"])),
        ]
    );
    assert_eq!(messages[2]["locations"].as_array().unwrap().len(), 2);

    let ftl = successful(root, &["extract", "src/main.fret", "--format", "ftl"]);
    assert!(ftl.contains("hello = hello { $name } { $title }"), "{ftl}");
    assert!(ftl.contains("items = items { $count }"), "{ftl}");
    fs::write(root.join("en.ftl"), ftl).unwrap();
    successful(root, &["src/main.fret", "en.ftl"]);

    fs::write(
        root.join("fret.toml"),
        "[package]\nname = 'sample'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[i18n]\ncanonical = 'en.ftl'\n",
    )
    .unwrap();
    let checked = Command::new(env!("CARGO_BIN_EXE_fret"))
        .current_dir(root)
        .args(["check", "src/main.fret"])
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}{}",
        String::from_utf8_lossy(&checked.stderr),
        String::from_utf8_lossy(&checked.stdout)
    );
}

#[test]
fn reports_the_call_location_for_a_parameter_shadowing_a_constant_key() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("main.fret"),
        "@fret(1)\nconst key: String = \"title\"\nexport component App(key: String) {\n    text(t(key))\n}\n",
    )
    .unwrap();

    let output = run_at(root, &["extract", "main.fret"]);
    assert!(!output.status.success());
    let diagnostics = String::from_utf8(output.stderr).unwrap();
    assert!(
        diagnostics.contains("main.fret:4:10: expected a constant string localization key"),
        "{diagnostics}"
    );
}
