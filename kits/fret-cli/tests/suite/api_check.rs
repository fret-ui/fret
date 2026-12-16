use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use serde_json::{Value, json};

const FROZEN_CONSUMER: &str = include_str!("fixtures/api_check/consumer.fret");
const BASE_FIELDS: &str = "label: \"Name\", reason: \"Locked\"";

fn fret(command: &str, root: &Path) -> Command {
    let mut fret = Command::new(env!("CARGO_BIN_EXE_fret"));
    fret.current_dir(root).arg(command);
    fret
}

fn library(root: &Path, fields: &str, fallback: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("fret.toml"), "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/index.fret'\n").unwrap();
    fs::write(
        root.join("src/index.fret"),
        "@fret(1)\nexport { Field as FieldRow } from \"./field.fret\"\n",
    )
    .unwrap();
    fs::write(root.join("src/field.fret"), format!("@fret(1)\nexport component Field() {{ row {{ slot control(anchor: true, {fields}) {fallback} }} }}\n")).unwrap();
}

fn json_output(output: Output, success: bool) -> Value {
    assert_eq!(
        output.status.success(),
        success,
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn api_check_round_trips_deep_types_in_a_json_baseline() {
    use std::fmt::Write as _;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let package = root.join("widgets");
    library(&package, BASE_FIELDS, "{ text(\"Default\") }");
    let facade = package.join("src/index.fret");
    let mut source =
        "@fret(1)\nstruct Cell<T> { value: T }\ntype Pair0 = (Cell<String>, Int)\n".to_owned();
    for depth in 1..=15 {
        let inner = depth - 1;
        writeln!(source, "type Pair{depth} = (Pair{inner}, Pair{inner})").unwrap();
    }
    source.push_str("export component Panel(data: List<Pair15>?) { frame }\n");
    fs::write(&facade, &source).unwrap();
    let output = fret("api-check", root)
        .args([
            "widgets",
            "--write-baseline",
            "baseline.json",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(json_output(output, true), json!([]));
    let json = fs::read_to_string(root.join("baseline.json")).unwrap();
    let snapshot = fret_tooling::project::LibraryApiSnapshot::from_json(&json).unwrap();
    let json_again = serde_json::to_string(&snapshot).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&json).unwrap(),
        serde_json::from_str::<Value>(&json_again).unwrap()
    );
    assert!(snapshot.type_graph.get("String").is_some());

    let check = || {
        fret("api-check", root)
            .args(["widgets", "--baseline", "baseline.json", "--format", "json"])
            .output()
            .unwrap()
    };
    assert_eq!(json_output(check(), true), json!([]));
    fs::write(&facade, source.replace("Cell<String>", "Cell<Bool>")).unwrap();
    let diagnostics = json_output(check(), false);
    let [diagnostic] = diagnostics.as_array().unwrap().as_slice() else {
        panic!("{diagnostics:?}");
    };
    assert_eq!(diagnostic["code"], "library_breaking_signature");
    assert!(
        diagnostic["message"]
            .as_str()
            .unwrap()
            .contains("parameter `data` changed type")
    );
}

#[test]
fn library_source_gate_and_frozen_consumer_agree_on_slot_evolution() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let candidate = root.join("candidate");
    let fallback = "{ text(\"Default\") }";
    library(&root.join("released"), BASE_FIELDS, fallback);
    fs::create_dir(root.join("consumer")).unwrap();
    fs::write(root.join("consumer/fret.toml"), "[package]\nname='consumer'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[dependencies]\nwidgets={path='../candidate'}\n").unwrap();
    fs::write(root.join("consumer/main.fret"), FROZEN_CONSUMER).unwrap();

    let snapshot = json_output(
        fret("api-check", root)
            .args(["released/src/index.fret", "--emit-snapshot"])
            .output()
            .unwrap(),
        true,
    );
    let field = &snapshot["exports"]["."]["FieldRow"];
    assert_eq!(field["slots"]["control"]["fields"][0]["name"], "label");
    assert_eq!(field["slots"]["control"]["has_fallback"], true);
    assert_eq!(
        json_output(
            fret("api-check", root)
                .args([
                    "released/fret.toml",
                    "--write-baseline",
                    "baseline.json",
                    "--format",
                    "json"
                ])
                .output()
                .unwrap(),
            true
        ),
        json!([])
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(root.join("baseline.json")).unwrap()).unwrap(),
        snapshot
    );

    let check = || {
        fret("api-check", root)
            .args([
                "candidate",
                "--baseline",
                "baseline.json",
                "--format",
                "json",
            ])
            .output()
            .unwrap()
    };
    let consumer = || {
        fret("check", root)
            .args(["consumer", "--format", "json"])
            .output()
            .unwrap()
    };
    library(
        &candidate,
        &format!("{BASE_FIELDS}, mixed: false"),
        fallback,
    );
    assert_eq!(json_output(check(), true), json!([]));
    assert_eq!(json_output(consumer(), true), json!([]));
    assert_eq!(
        json_output(
            fret("api-check", root)
                .args(["released", "candidate", "--format", "json"])
                .output()
                .unwrap(),
            true
        ),
        json!([])
    );

    library(&candidate, "reason: \"Locked\", label: \"Name\"", fallback);
    let warning = json_output(check(), true);
    assert_eq!(warning.as_array().unwrap().len(), 1);
    assert_eq!(warning[0]["code"], "library_slot_field_reordered");
    assert_eq!(warning[0]["severity"], "warning");
    assert_eq!(json_output(consumer(), true), json!([]));
    for (format, stdout) in [("human", false), ("compact", true)] {
        let output = fret("api-check", root)
            .args(["released", "candidate", "--format", format])
            .output()
            .unwrap();
        assert!(output.status.success());
        let diagnostics = if stdout { output.stdout } else { output.stderr };
        assert!(
            String::from_utf8(diagnostics)
                .unwrap()
                .contains("library_slot_field_reordered")
        );
    }

    library(&candidate, BASE_FIELDS, "");
    let breaking = json_output(check(), false);
    assert!(breaking.as_array().unwrap().iter().any(|item| {
        item["code"] == "library_breaking_slot"
            && item["severity"] == "error"
            && item["message"]
                .as_str()
                .unwrap()
                .contains("lost its fallback")
    }));
    let broken_consumer = json_output(consumer(), false);
    assert!(broken_consumer.as_array().unwrap().iter().any(|item| {
        item["code"] == "E410"
            && item["message"]
                .as_str()
                .unwrap()
                .contains("requires a fill")
    }));
    assert_eq!(
        fs::read_to_string(root.join("consumer/main.fret")).unwrap(),
        FROZEN_CONSUMER
    );
}

#[test]
fn source_and_abi_commands_point_to_the_command_for_the_package_role() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    library(&root.join("library"), BASE_FIELDS, "{ text(\"Default\") }");
    fs::create_dir(root.join("app")).unwrap();
    fs::write(
        root.join("app/fret.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
    )
    .unwrap();
    fs::write(
        root.join("app/main.fret"),
        "@fret(1)\nexport component Main() { frame }\n",
    )
    .unwrap();
    for (command, package, hint) in [
        ("api-check", "app", "fret semver-check"),
        ("semver-check", "library", "fret api-check"),
    ] {
        let errors = json_output(
            fret(command, root)
                .args([package, "--emit-snapshot", "--format", "json"])
                .output()
                .unwrap(),
            false,
        );
        assert_eq!(errors.as_array().unwrap().len(), 1);
        assert!(
            errors[0]["message"].as_str().unwrap().contains(hint),
            "{errors}"
        );
    }
    let help = fret("api-check", root).arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("--format human|compact|json")
    );
}

#[test]
fn api_check_rejects_duplicate_keys_in_a_saved_baseline() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    library(&root.join("library"), BASE_FIELDS, "{ text(\"Default\") }");
    fs::write(
        root.join("duplicate.json"),
        r#"{"package":"widgets","exports":{".":{},".":{}},"namespaces":{},"nominal_types":{}}"#,
    )
    .unwrap();
    let diagnostics = json_output(
        fret("api-check", root)
            .args([
                "library",
                "--baseline",
                "duplicate.json",
                "--format",
                "json",
            ])
            .output()
            .unwrap(),
        false,
    );
    assert_eq!(diagnostics.as_array().unwrap().len(), 1);
    assert_eq!(diagnostics[0]["code"], "E608");
    let message = diagnostics[0]["message"].as_str().unwrap();
    assert!(
        message.contains("duplicate JSON object member"),
        "{message}"
    );
}

#[test]
fn facade_relocation_and_alias_retargeting_match_the_saved_graph() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (package, file, alias) in [
        ("old", "row", "Data"),
        ("moved", "renamed", "Data"),
        ("split", "row", "Other"),
    ] {
        let dir = root.join(package);
        library(&dir, BASE_FIELDS, "");
        fs::write(
            dir.join("src/index.fret"),
            format!("@fret(1)\nexport {{ {alias} as ViewData, Panel }} from \"./{file}.fret\"\n"),
        )
        .unwrap();
        fs::write(dir.join(format!("src/{file}.fret")),"@fret(1)\nexport struct Data { count: Int }\nexport struct Other { count: Int }\nexport component Panel(data: Data) { frame }\n").unwrap();
    }
    let mut baseline = json_output(
        fret("api-check", root)
            .args(["old", "--emit-snapshot"])
            .output()
            .unwrap(),
        true,
    );
    let path = root.join("api.json");
    fs::write(&path, baseline.to_string()).unwrap();
    let compare = |pkg| {
        fret("api-check", root)
            .args([pkg, "--baseline", "api.json", "--format", "json"])
            .output()
            .unwrap()
    };
    assert_eq!(json_output(compare("moved"), true), json!([]));
    let split = json_output(compare("split"), false);
    assert_eq!(split[0]["code"], "library_breaking_signature");
    for usage in ["ViewData", "Panel"] {
        assert!(split[0]["message"].as_str().unwrap().contains(usage));
    }
    baseline.as_object_mut().unwrap().remove("schema_version");
    fs::write(path, baseline.to_string()).unwrap();
    let failure = compare("moved");
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stdout).contains("library_snapshot_incomplete"));
}

#[test]
fn dependency_index_round_trips_private_types_aliases_and_truncation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (name, deps, source) in [
        (
            "model",
            "",
            "enum Kind { Human, Robot }\nexport struct Actor<T> { kind: Kind; value: T }\nexport type Item = Actor<Int>",
        ),
        (
            "widgets",
            "[dependencies]\nmodel = { path = '../model' }",
            "import { Item } from \"model\"\nexport component Panel(value: Item) { frame }",
        ),
    ] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("fret.toml"), format!("[package]\nname = '{name}'\nrole = 'library'\nversion = '1.0.0'\n[exports]\n'.' = 'index.fret'\n{deps}\n")).unwrap();
        fs::write(
            root.join(name).join("index.fret"),
            format!("@fret(1)\n{source}\n"),
        )
        .unwrap();
    }
    let mut snapshot = json_output(
        fret("api-check", root)
            .args(["widgets", "--emit-snapshot"])
            .output()
            .unwrap(),
        true,
    );
    let compare = |snapshot: &Value, success| {
        fs::write(root.join("api.json"), snapshot.to_string()).unwrap();
        json_output(
            fret("api-check", root)
                .args(["widgets", "--baseline", "api.json", "--format", "json"])
                .output()
                .unwrap(),
            success,
        )
    };
    assert_eq!(compare(&snapshot, true), json!([]));
    snapshot["truncated_dependency_exports"] = json!(true);
    snapshot
        .as_object_mut()
        .unwrap()
        .remove("dependency_packages");
    let report = compare(&snapshot, false);
    assert!(
        report[0]["message"]
            .as_str()
            .unwrap()
            .contains("dependency facade expansion exceeded"),
        "{report}"
    );
}
