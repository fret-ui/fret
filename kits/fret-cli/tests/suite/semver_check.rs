use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use serde_json::{Value, json};

const SOURCE: &str = r#"@fret(1)
export tokens Palette { ink: Color = #fff }
export component App() {
    col as export part surface: Skin<Paint, Typography> {
        text("Sample") as export part caption: Skin<Typography>
        host_slot(key: "sidebar")
    }
}
"#;

fn fret() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fret"));
    command.arg("semver-check");
    command
}

fn write_app(root: &Path, source: &str, lints: &str) {
    write_app_entry(root, "main.fret", source, lints);
}

fn write_app_entry(root: &Path, entry: &str, source: &str, lints: &str) {
    let entry_path = root.join(entry);
    fs::create_dir_all(entry_path.parent().unwrap()).unwrap();
    fs::write(entry_path, source).unwrap();
    fs::write(
        root.join("fret.toml"),
        format!(
            "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = '{entry}'\n{lints}"
        ),
    )
    .unwrap();
}

fn json_output(output: &Output, success: bool) -> Value {
    assert_eq!(
        output.status.success(),
        success,
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn semver_check_help_lists_baseline_and_snapshot_modes() {
    let output = fret().arg("--help").output().unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for example in [
        "fret semver-check",
        "<old> <new>",
        "--baseline",
        "--write-baseline",
        "--emit-snapshot",
        "--format compact|json",
    ] {
        assert!(help.contains(example), "{help}");
    }
}

#[test]
fn zero_port_entry_rename_fails_and_a_public_alias_preserves_the_contract() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    let entry = "src/main.fret";
    write_app_entry(
        &old,
        entry,
        "@fret(1)\nexport component Main() { frame }\n",
        "",
    );
    write_app_entry(
        &new,
        entry,
        "@fret(1)\nexport component Details() { frame }\n",
        "",
    );
    let check = || {
        fret()
            .args([&old, &new])
            .args(["--format", "json"])
            .output()
            .unwrap()
    };
    let breaking = json_output(&check(), false);
    let [item] = breaking.as_array().unwrap().as_slice() else {
        panic!("{breaking}");
    };
    assert_eq!(item["code"], "app_breaking_entry_removed");
    assert_eq!(item["severity"], "error");
    assert!(item["message"].as_str().unwrap().contains("`Main`"));

    fs::rename(new.join(entry), new.join("src/details.fret")).unwrap();
    write_app_entry(
        &new,
        entry,
        "@fret(1)\nexport { Details as Main } from \"./details.fret\"\n",
        "",
    );
    assert_eq!(json_output(&check(), true), json!([]));
    write_app_entry(
        &new,
        entry,
        "@fret(1)\nexport { Details as Main } from \"./details.fret\"\nexport component More() { frame }\n",
        "",
    );
    assert_eq!(json_output(&check(), true), json!([]));
    let emitted = json_output(
        &fret().arg(&new).arg("--emit-snapshot").output().unwrap(),
        true,
    );
    assert_eq!(emitted["public_entries"], json!(["Main", "More"]));
}

#[test]
fn removing_a_zero_port_app_subpath_entry_fails_semver_check() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    for (root, panels) in [
        (&old, "@fret(1)\nexport component QuickView() { frame }\n"),
        (&new, "@fret(1)\ncomponent PrivatePanel() { frame }\n"),
    ] {
        write_app(
            root,
            "@fret(1)\nexport component Main() { frame }\n",
            "[exports]\n'./panels' = 'panels.fret'\n",
        );
        fs::write(root.join("panels.fret"), panels).unwrap();
    }
    let emitted = json_output(
        &fret().arg(&old).arg("--emit-snapshot").output().unwrap(),
        true,
    );
    assert_eq!(emitted["public_entries"], json!(["Main", "QuickView"]));
    let breaking = json_output(
        &fret()
            .args([&old, &new])
            .args(["--format", "json"])
            .output()
            .unwrap(),
        false,
    );
    let [item] = breaking.as_array().unwrap().as_slice() else {
        panic!("{breaking}");
    };
    assert_eq!(item["code"], "app_breaking_entry_removed");
    assert_eq!(item["severity"], "error");
    assert!(item["message"].as_str().unwrap().contains("`QuickView`"));
}

#[test]
fn renaming_app_namespace_exports_breaks_qualified_component_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let baseline = temp.path().join("baseline.json");
    let main = "@fret(1)\nexport component Main() { frame }\n";
    let row = "@fret(1)\nexport component Row(label: String = \"Row\") { text(label) }\n";
    for (old_alias, new_alias, path, manifest_tail) in [
        ("controls::Row", "widgets::Row", ".", ""),
        (
            "outer::controls::Row",
            "outer::widgets::Row",
            "./panels",
            "[exports]\n'./panels' = 'src/panels.fret'\n",
        ),
        (
            "controls::Row",
            "widgets::Row",
            ".",
            "[exports]\n'.' = 'src/panels.fret'\n",
        ),
    ] {
        let multi_hop = path != ".";
        let row = if multi_hop {
            row.replace("Row(", "Row<T>(data: T, ")
        } else {
            row.to_owned()
        };
        let contract = if multi_hop {
            json!({})
        } else {
            json!({"label": false})
        };
        let binding = |alias| format!("export import \"./row.fret\" as {alias}\n");
        let write = |alias| {
            if multi_hop {
                write_app_entry(&app, "src/main.fret", main, manifest_tail);
                fs::write(
                    app.join("src/panels.fret"),
                    "@fret(1)\nexport import \"./nested.fret\" as outer\n",
                )
                .unwrap();
                fs::write(
                    app.join("src/nested.fret"),
                    format!("@fret(1)\n{}{}", binding(alias), binding("shared")),
                )
                .unwrap();
            } else {
                write_app_entry(
                    &app,
                    "src/main.fret",
                    &format!("{main}{}{}", binding(alias), binding("shared")),
                    manifest_tail,
                );
                fs::write(app.join("src/panels.fret"), "@fret(1)\n").unwrap();
            }
            fs::write(app.join("src/row.fret"), &row).unwrap();
        };
        write("controls");
        let saved = json_output(
            &fret()
                .arg(&app)
                .arg("--write-baseline")
                .arg(&baseline)
                .arg("--emit-snapshot")
                .output()
                .unwrap(),
            true,
        );
        assert_eq!(saved["public_entries"], json!(["Main"]));
        let aliases = if multi_hop {
            &saved["entry_facades"][path]
        } else {
            if !manifest_tail.is_empty() {
                assert_eq!(saved["entry_facades"][path], json!({}));
            }
            &saved["app_entry_facade"]
        };
        assert_eq!(aliases[old_alias], contract);
        let shared = if multi_hop {
            "outer::shared::Row"
        } else {
            "shared::Row"
        };
        assert_eq!(aliases[shared], contract);

        write("widgets");
        let output = fret()
            .arg(&app)
            .arg("--baseline")
            .arg(&baseline)
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert_failure(
            &output,
            "json",
            "app_breaking_entry_removed",
            &format!("`{path}` entry `{old_alias}`"),
        );
        let current = json_output(
            &fret().arg(&app).arg("--emit-snapshot").output().unwrap(),
            true,
        );
        let aliases = if multi_hop {
            &current["entry_facades"][path]
        } else {
            &current["app_entry_facade"]
        };
        assert_eq!(aliases[new_alias], contract);
    }
}

#[test]
fn removing_the_explicit_root_export_keeps_mounts_but_breaks_imports() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let baseline = temp.path().join("baseline.json");
    write_app(&app, SOURCE, "[exports]\n'.' = 'main.fret'\n");
    let before = json_output(
        &fret()
            .arg(&app)
            .arg("--write-baseline")
            .arg(&baseline)
            .arg("--emit-snapshot")
            .output()
            .unwrap(),
        true,
    );
    assert_eq!(before["entry_facades"]["."]["App"], json!({}));

    write_app(&app, SOURCE, "");
    let after = json_output(
        &fret().arg(&app).arg("--emit-snapshot").output().unwrap(),
        true,
    );
    assert_eq!(after["public_entries"], before["public_entries"]);
    assert_eq!(after["entry_facades"], json!({}));
    let report = json_output(
        &fret()
            .arg(&app)
            .arg("--baseline")
            .arg(&baseline)
            .args(["--format", "json"])
            .output()
            .unwrap(),
        false,
    );
    let [diagnostic] = report.as_array().unwrap().as_slice() else {
        panic!("{report}");
    };
    assert_eq!(diagnostic["code"], "app_breaking_entry_removed");
    assert_eq!(diagnostic["severity"], "error");
    assert!(
        diagnostic["message"]
            .as_str()
            .unwrap()
            .contains("public export `.` entry `App`")
    );
}

#[test]
fn legacy_entry_snapshot_warns_and_reports_a_known_host_slot_break() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    write_app(&old, SOURCE, "");
    write_app(&new, &SOURCE.replace("sidebar", "details"), "");
    let mut snapshot = json_output(
        &fret().arg(&old).arg("--emit-snapshot").output().unwrap(),
        true,
    );
    let fields = snapshot.as_object_mut().unwrap();
    fields.remove("public_entries");
    fields.remove("materials");
    let baseline = temp.path().join("old.json");
    fs::write(&baseline, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    let check = || {
        fret()
            .arg(&new)
            .arg("--baseline")
            .arg(&baseline)
            .args(["--format", "json"])
            .output()
            .unwrap()
    };
    let output = json_output(&check(), false);
    let [legacy, attachment] = output.as_array().unwrap().as_slice() else {
        panic!("{output}");
    };
    assert_eq!(legacy["code"], "app_entry_snapshot_incomplete");
    assert_eq!(legacy["severity"], "warning");
    assert_eq!(attachment["code"], "app_breaking_host_slot_removed");
    assert_eq!(attachment["severity"], "error");
    write_app(&new, SOURCE, "");
    assert_eq!(json_output(&check(), true), json!([legacy]));
}

#[test]
fn omitting_entry_facades_warns_while_recording_an_empty_map_does_not() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let baseline = temp.path().join("baseline.json");
    write_app(&app, SOURCE, "");
    let mut snapshot = json_output(
        &fret().arg(&app).arg("--emit-snapshot").output().unwrap(),
        true,
    );
    assert!(
        snapshot
            .as_object_mut()
            .unwrap()
            .remove("entry_facades")
            .is_some()
    );
    let check = |snapshot: &Value, success| {
        fs::write(&baseline, serde_json::to_vec(snapshot).unwrap()).unwrap();
        json_output(
            &fret()
                .arg(&app)
                .arg("--baseline")
                .arg(&baseline)
                .args(["--format", "json"])
                .output()
                .unwrap(),
            success,
        )
    };
    let report = check(&snapshot, true);
    let [incomplete] = report.as_array().unwrap().as_slice() else {
        panic!("{report}");
    };
    assert_eq!(incomplete["code"], "app_entry_snapshot_incomplete");
    assert_eq!(incomplete["severity"], "warning");
    assert!(incomplete["message"].as_str().unwrap().contains("facade"));

    write_app(&app, &SOURCE.replace("sidebar", "details"), "");
    let report = check(&snapshot, false);
    let [warning, breaking] = report.as_array().unwrap().as_slice() else {
        panic!("{report}");
    };
    assert_eq!(warning, incomplete);
    assert_eq!(breaking["code"], "app_breaking_host_slot_removed");
    assert_eq!(breaking["severity"], "error");

    write_app(&app, SOURCE, "");
    snapshot["entry_facades"] = json!({});
    assert_eq!(check(&snapshot, true), json!([]));
}

#[test]
fn semver_check_round_trips_snapshots_and_accepts_additions() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old.json");
    let new = temp.path().join("new");
    let baseline = temp.path().join("baseline.json");
    write_app(&old, SOURCE, "");
    write_app(
        &new,
        &SOURCE.replace(
            "host_slot(key: \"sidebar\")",
            "host_slot(key: \"sidebar\"); host_slot(key: \"toast\")",
        ),
        "",
    );

    let emitted = json_output(
        &fret()
            .arg(old.join("fret.toml"))
            .arg("--emit-snapshot")
            .output()
            .unwrap(),
        true,
    );
    assert_eq!(
        emitted["host_slots"],
        json!([[["App", "sidebar"], "unconditional"]])
    );
    assert_eq!(
        emitted["export_parts"],
        json!([[["App", "caption"], 8], [["App", "surface"], 10]])
    );
    assert!(emitted["exported_tokens"]["Palette.ink"].is_object());
    let output = fret()
        .arg(&old)
        .arg("--write-baseline")
        .arg(&baseline)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&baseline).unwrap()).unwrap(),
        emitted
    );

    let check = || {
        fret()
            .arg(new.join("main.fret"))
            .arg("--baseline")
            .arg(&baseline)
            .args(["--format", "json"])
            .output()
            .unwrap()
    };
    assert_eq!(json_output(&check(), true), json!([]));
    let mut original = emitted;
    original.as_object_mut().unwrap().remove("host_slots");
    fs::write(&baseline, serde_json::to_vec(&original).unwrap()).unwrap();
    assert_eq!(json_output(&check(), true), json!([]));

    assert_eq!(
        json_output(
            &fret()
                .arg(&old)
                .arg(&new)
                .args(["--format", "json"])
                .output()
                .unwrap(),
            true
        ),
        json!([])
    );
}

#[test]
fn semver_check_resolves_relative_paths_only_from_the_explicit_root() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    let scoped = cwd.join("scoped");
    write_app(cwd, SOURCE, "");
    write_app(&cwd.join("other"), SOURCE, "");
    write_app(&scoped.join("candidate"), SOURCE, "");
    let snapshot = json_output(
        &fret()
            .current_dir(cwd)
            .args(["fret.toml", "--emit-snapshot"])
            .output()
            .unwrap(),
        true,
    );
    fs::write(cwd.join("baseline.json"), snapshot.to_string()).unwrap();

    let check = |args: &[&str], success| {
        json_output(
            &fret()
                .current_dir(cwd)
                .args(["--root", "scoped", "--format", "json"])
                .args(args)
                .output()
                .unwrap(),
            success,
        )
    };
    for (args, path, code) in [
        (&["fret.toml", "--emit-snapshot"][..], "fret.toml", "E601"),
        (&["other", "--emit-snapshot"], "other", "E601"),
        (
            &["candidate", "--baseline", "fret.toml"],
            "fret.toml",
            "E601",
        ),
        (&["other", "candidate"], "other", "E601"),
        (
            &["candidate", "--baseline", "baseline.json"],
            "baseline.json",
            "E608",
        ),
    ] {
        let diagnostics = check(args, false);
        let [item] = diagnostics.as_array().unwrap().as_slice() else {
            panic!("{args:?}: {diagnostics}");
        };
        assert_eq!(item["severity"], "error");
        assert_eq!(item["code"], code);
        assert_eq!(
            item["uri"],
            Path::new("scoped").join(path).to_string_lossy().as_ref()
        );
    }

    assert_eq!(
        check(
            &["candidate/main.fret", "--write-baseline", "baseline.json"],
            true
        ),
        json!([])
    );
    let rooted = fs::read(scoped.join("baseline.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&rooted).unwrap(), snapshot);
    assert_eq!(
        fs::read_to_string(cwd.join("baseline.json")).unwrap(),
        snapshot.to_string()
    );
    assert_eq!(
        check(&["candidate", "--baseline", "baseline.json"], true),
        json!([])
    );
}

#[test]
fn semver_check_renders_argument_errors_in_the_requested_format() {
    for format in ["json", "compact"] {
        let format_flag = format!("--format={format}");
        for (args, message) in [
            (
                &["candidate", "--baseline"][..],
                "expected a value after \"--baseline\"",
            ),
            (
                &["candidate", "--baseline="],
                "expected a value after \"--baseline\"",
            ),
            (
                &["candidate", "--package", "missing-mapping"],
                "expected --package @org/pkg=<dir>",
            ),
            (
                &["candidate", "--package", "invalid=."],
                "invalid package root `invalid`",
            ),
            (
                &["candidate", "--baseline", "old", "--baseline", "another"],
                "duplicate --baseline",
            ),
            (&["candidate", "--format", "compact"], "duplicate --format"),
            (
                &["old", "candidate", "--baseline", "another"],
                "invalid input combination",
            ),
        ] {
            for trailing in [false, true] {
                let mut command = fret();
                if trailing {
                    command.args(args).arg(&format_flag);
                } else {
                    command.arg(&format_flag).args(args);
                }
                let output = command.output().unwrap();
                assert!(!output.status.success(), "{args:?}");
                assert!(output.stderr.is_empty(), "{output:?}");
                if format == "json" {
                    let diagnostics = json_output(&output, false);
                    let [item] = diagnostics.as_array().unwrap().as_slice() else {
                        panic!("{diagnostics}");
                    };
                    assert_eq!(item["code"], "cli.invalid-arguments");
                    assert_eq!(item["severity"], "error");
                    assert!(
                        item["message"].as_str().unwrap().contains(message),
                        "{item}"
                    );
                } else {
                    let text = String::from_utf8(output.stdout).unwrap();
                    assert!(text.contains("[cli.invalid-arguments]"), "{text}");
                    assert!(text.contains(message), "{text}");
                }
            }
        }
    }
}

#[test]
fn semver_check_reports_breaking_parts_capabilities_tokens_and_host_slots() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    write_app(&old, SOURCE, "");
    write_app(
        &new,
        &SOURCE
            .replace(" as export part caption: Skin<Typography>", "")
            .replace("Skin<Paint, Typography>", "Skin<Paint>")
            .replace("ink: Color = #fff", "ink: Length = 8dp")
            .replace("sidebar", "drawer"),
        "[lints]\nmod_breaking_part_removed = 'deny'\n",
    );

    let run = |format| {
        fret()
            .arg(&old)
            .arg(&new)
            .args(["--format", format])
            .output()
            .unwrap()
    };
    let diagnostics = json_output(&run("json"), false);
    let diagnostics = diagnostics.as_array().unwrap();
    assert_eq!(diagnostics.len(), 4, "{diagnostics:#?}");
    let plain = run("compact");
    assert!(!plain.status.success());
    let plain = String::from_utf8(plain.stdout).unwrap();
    for (rule, affected) in [
        ("mod_breaking_part_removed", "App.caption"),
        ("mod_breaking_cap_narrowed", "App.surface"),
        ("mod_breaking_token_abi", "Palette.ink"),
        ("app_breaking_host_slot_removed", "sidebar"),
    ] {
        let item = diagnostics
            .iter()
            .find(|item| item["code"] == rule)
            .unwrap();
        assert_eq!(item["severity"], "error");
        assert!(
            item["message"].as_str().unwrap().contains(affected),
            "{item}"
        );
        assert!(plain.contains(rule), "{plain}");
    }
}

#[test]
fn semver_check_uses_candidate_workspace_lints_for_exit_status() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let workspace = temp.path().join("workspace");
    let new = workspace.join("new");
    write_app(
        &old,
        SOURCE,
        "[lints]\napp_breaking_host_slot_removed = 'forbid'\n",
    );
    write_app(
        &new,
        &SOURCE.replace("sidebar", "drawer"),
        "[lints]\nworkspace = true\n",
    );
    let compare = || {
        fret()
            .arg(&old)
            .arg(&new)
            .args(["--format", "json"])
            .output()
            .unwrap()
    };
    for (level, severity) in [
        ("allow", None),
        ("warn", Some("warning")),
        ("deny", Some("error")),
        ("forbid", Some("error")),
    ] {
        fs::write(workspace.join("fret.toml"), format!("[workspace]\nmembers = ['new']\n[workspace.lints]\napp_breaking_host_slot_removed = '{level}'\n")).unwrap();
        let diagnostics = json_output(&compare(), severity != Some("error"));
        let items = diagnostics.as_array().unwrap();
        if let Some(severity) = severity {
            assert_eq!(items.len(), 1, "{diagnostics}");
            assert_eq!(items[0]["code"], "app_breaking_host_slot_removed");
            assert_eq!(items[0]["severity"], severity);
        } else {
            assert!(items.is_empty(), "{diagnostics}");
        }
    }
}

#[test]
fn semver_check_rejects_invalid_inherited_workspace_lints_before_saving() {
    let temp = tempfile::tempdir().unwrap();
    let workspace_manifest = temp.path().join("fret.toml");
    let app = temp.path().join("app");
    let snapshot = temp.path().join("baseline.json");
    write_app(&app, SOURCE, "[lints]\nworkspace = true\n");
    for (lint, code, message) in [
        (
            "unknown_lint = 'deny'\napp_breaking_host_solt_removed = 'deny'",
            "unknown_lint",
            "unknown lint or lint group `app_breaking_host_solt_removed`",
        ),
        (
            "app_breaking_host_slot_removed = 'warning'",
            "E608",
            "app_breaking_host_slot_removed",
        ),
        ("E410 = 'allow'", "E608", "hard error code `E410`"),
    ] {
        fs::write(
            &workspace_manifest,
            format!("[workspace]\nmembers = ['app']\n[workspace.lints]\n{lint}\n"),
        )
        .unwrap();
        let output = fret()
            .arg(&app)
            .arg("--write-baseline")
            .arg(&snapshot)
            .args(["--format", "json"])
            .output()
            .unwrap();
        let diagnostics = json_output(&output, false);
        let [item] = diagnostics.as_array().unwrap().as_slice() else {
            panic!("{diagnostics:#?}");
        };
        assert_eq!(item["code"], code);
        assert!(
            item["uri"].as_str().unwrap().ends_with(
                &workspace_manifest
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            )
        );
        assert!(
            !item["uri"].as_str().unwrap().ends_with("app/fret.toml"),
            "{item}"
        );
        assert!(
            item["message"].as_str().unwrap().contains(message),
            "{item}"
        );
        assert!(!snapshot.exists());
    }
}

#[test]
fn semver_check_never_substitutes_a_parent_app_for_an_explicit_input() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let snapshot = temp.path().join("baseline.json");
    write_app(&app, SOURCE, "");
    fs::create_dir(app.join("nested")).unwrap();
    fs::write(app.join("other.fret"), SOURCE).unwrap();
    for (path, code, message) in [
        ("missing/fret.toml", "E601", "could not read App input"),
        ("nested/fret.toml", "E601", "could not read App input"),
        ("nested", "E601", "must contain its own fret.toml"),
        ("missing", "E601", "could not read App input"),
        ("missing.fret", "E601", "could not read App input"),
        ("other.fret", "E601", "its declared entry"),
        ("missing.json", "E608", "could not read ABI snapshot"),
    ] {
        let invalid = app.join(path);
        for is_baseline in [false, true] {
            let (candidate, baseline) = if is_baseline {
                (&app, &invalid)
            } else {
                (&invalid, &app)
            };
            let output = fret()
                .arg(candidate)
                .arg("--baseline")
                .arg(baseline)
                .arg("--write-baseline")
                .arg(&snapshot)
                .args(["--format", "json"])
                .output()
                .unwrap();
            assert_failure(
                &output,
                "json",
                if !is_baseline && path.ends_with(".json") {
                    "E601"
                } else {
                    code
                },
                if !is_baseline && path.ends_with(".json") {
                    "could not read App input"
                } else {
                    message
                },
            );
            assert!(!snapshot.exists(), "{path}");
        }
    }
}

fn assert_failure(output: &Output, format: &str, code: &str, message: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    if format == "json" {
        let diagnostics = json_output(output, false);
        let [item] = diagnostics.as_array().unwrap().as_slice() else {
            panic!("{diagnostics:#?}");
        };
        assert_eq!(item["code"], code);
        assert_eq!(item["severity"], "error");
        assert!(
            item["message"].as_str().unwrap().contains(message),
            "{item}"
        );
    } else {
        let text = str::from_utf8(&output.stdout).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains(code) && text.contains(message), "{text}");
    }
}

#[test]
fn semver_check_reports_snapshot_io_and_type_errors_in_both_formats() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let baseline = app.join("baseline.json");
    let destination = app.join("missing-directory/output.json");
    write_app(&app, SOURCE, "");
    for format in ["json", "compact"] {
        for (contents, message) in [
            (None, "could not read ABI snapshot"),
            (Some("{"), "invalid ABI snapshot"),
            (Some("false"), "invalid type: boolean"),
        ] {
            if let Some(contents) = contents {
                fs::write(&baseline, contents).unwrap();
            }
            let output = fret()
                .arg(&app)
                .arg("--baseline")
                .arg(&baseline)
                .args(["--format", format])
                .output()
                .unwrap();
            assert_failure(&output, format, "E608", message);
        }
        fs::remove_file(&baseline).unwrap();
        let output = fret()
            .arg(&app)
            .arg("--write-baseline")
            .arg(&destination)
            .args(["--format", format, "--emit-snapshot"])
            .output()
            .unwrap();
        assert_failure(&output, format, "E608", "could not write ABI snapshot");
        assert!(!destination.exists());
    }
}

#[test]
fn semver_check_rejects_duplicate_snapshot_contract_keys() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let baseline = temp.path().join("baseline.json");
    write_app(&app, SOURCE, "");
    let snapshot = json_output(
        &fret().arg(&app).arg("--emit-snapshot").output().unwrap(),
        true,
    );
    for (field, duplicates, path) in [
        (
            "entry_parameter_types",
            r#"{"roots":[],"shapes":{"42":{"kind":1,"members":[]},"42":{"kind":2,"members":[]}}}"#,
            "42",
        ),
        (
            "exported_tokens",
            r#"{"Palette.ink":{"slot_type_tag":1,"type_abi_hash":0},"Palette.ink":{"slot_type_tag":2,"type_abi_hash":0}}"#,
            "Palette.ink",
        ),
        (
            "export_parts",
            r#"[[["App","caption"],1],[["App","caption"],2]]"#,
            "App.caption",
        ),
        (
            "host_slots",
            r#"[[["App","sidebar"],"unconditional"],[["App","sidebar"],"conditional"]]"#,
            "App.sidebar",
        ),
        (
            "materials",
            r#"{"glow":{"param_schema_hash":1,"byte_size":8},"glow":{"param_schema_hash":2,"byte_size":16}}"#,
            "glow",
        ),
        (
            "entry_facades",
            r#"{"./panels":{},"./panels":{}}"#,
            "./panels",
        ),
        (
            "entry_facades",
            r#"{".":{"controls::Row":{},"controls::Row":{}}}"#,
            "controls::Row",
        ),
        (
            "entry_facades",
            r#"{".":{"App":{"title":true,"title":false}}}"#,
            "title",
        ),
    ] {
        let mut incomplete = snapshot.clone();
        incomplete.as_object_mut().unwrap().remove(field).unwrap();
        let prefix = serde_json::to_string(&incomplete).unwrap();
        let prefix = prefix.strip_suffix('}').unwrap();
        fs::write(&baseline, format!(r#"{prefix},"{field}":{duplicates}}}"#)).unwrap();
        let output = fret()
            .arg(&app)
            .arg("--baseline")
            .arg(&baseline)
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert_failure(&output, "json", "E608", "duplicate");
        assert!(str::from_utf8(&output.stdout).unwrap().contains(path));
    }
}

#[test]
fn losing_an_entry_default_fails_without_strict_host_schema_hashes() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    write_app(
        &old,
        "@fret(1)\nexport component Main(title: String = \"Inspector\") { text(title) }\n",
        "",
    );
    write_app(
        &new,
        "@fret(1)\nexport component Main(title: String) { text(title) }\n",
        "",
    );
    let result = fret()
        .args([&old, &new])
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(
        json_output(&result, false)
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "app_breaking_entry_param_required")
    );
}

#[test]
fn snapshot_rejects_removed_and_narrowed_optional_mount_inputs() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let baseline = temp.path().join("baseline.json");
    let write = |params: &str| {
        write_app(
            &app,
            &format!("@fret(1)\nexport component Main({params}) {{ frame }}\n"),
            "",
        )
    };
    write("title: String = \"Info\"");
    let saved = fret()
        .arg(&app)
        .arg("--write-baseline")
        .arg(&baseline)
        .output()
        .unwrap();
    assert!(saved.status.success(), "{saved:?}");
    for (params, code) in [
        ("", "app_breaking_entry_param_removed"),
        (
            "caption: String = \"Info\"",
            "app_breaking_entry_param_removed",
        ),
        ("title: Int = 1", "app_breaking_entry_param_type_changed"),
    ] {
        write(params);
        let result = fret()
            .arg(&app)
            .arg("--baseline")
            .arg(&baseline)
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        let diagnostics = json_output(&result, false);
        assert!(
            diagnostics
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == code && d["message"].as_str().unwrap().contains("title")),
            "{diagnostics}"
        );
    }
}

#[test]
fn snapshot_round_trips_nested_entry_type_metadata_and_warns_when_absent() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let baseline = temp.path().join("baseline.json");
    let source = "@fret(1)\nenum Item { Empty, Label(String) }\nexport component Main(rows: List<Item>) { frame }\n";
    write_app(&app, source, "");
    let mut snapshot = json_output(
        &fret().arg(&app).arg("--emit-snapshot").output().unwrap(),
        true,
    );
    let compare = |snapshot: &Value, success| {
        fs::write(&baseline, serde_json::to_vec(snapshot).unwrap()).unwrap();
        let result = fret()
            .arg(&app)
            .arg("--baseline")
            .arg(&baseline)
            .args(["--format", "json"])
            .output()
            .unwrap();
        json_output(&result, success)
    };
    assert_eq!(compare(&snapshot, true), json!([]));
    write_app(&app, &source.replace("Label(String)", "Label(Int)"), "");
    let report = compare(&snapshot, false);
    assert!(
        report
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "app_breaking_entry_param_type_changed"
                && d["severity"] == "error"),
        "{report}"
    );
    snapshot
        .as_object_mut()
        .unwrap()
        .remove("entry_parameter_types")
        .unwrap();
    let report = compare(&snapshot, true);
    assert!(
        report
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "app_entry_snapshot_incomplete" && d["severity"] == "warning"),
        "{report}"
    );
}
